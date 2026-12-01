use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::path::{Component, Path, PathBuf};

use savesync_core::{GameKey, LogicalPath};

use super::{SaveFile, ScanWarning};

/// Comme Wine : nom exact, sinon le premier égal sans la casse, sinon tel quel ; jamais `My Games` et `my games`.
pub(crate) fn resolve_in<'a>(jail: &Path, root: &Path, components: impl Iterator<Item = &'a str>) -> PathBuf {
    let Ok(rel) = root.strip_prefix(jail) else {
        let mut out = root.to_path_buf();
        out.extend(components);
        return out;
    };
    let mut out = jail.to_path_buf();
    let mut on_disk = true;
    let names = rel.components().filter_map(|c| match c {
        Component::Normal(name) => Some(name.to_os_string()),
        _ => None,
    });
    for name in names.chain(components.map(OsString::from)) {
        if on_disk {
            match existing_entry(&out, &name) {
                Some(found) => {
                    out.push(found);
                    continue;
                }
                None => on_disk = false,
            }
        }
        out.push(name);
    }
    out
}

fn existing_entry(dir: &Path, name: &OsString) -> Option<OsString> {
    if fs::symlink_metadata(dir.join(name)).is_ok() {
        return Some(name.clone());
    }
    let wanted = name.to_str()?.to_lowercase();
    let mut matching: Vec<OsString> = fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.file_name())
        .filter(|found| found.to_str().is_some_and(|f| f.to_lowercase() == wanted))
        .collect();
    matching.sort();
    matching.into_iter().next()
}

/// Deux variantes d'un même fichier dans un prefix : seule celle que le jeu a écrite en dernier entre dans la version.
pub(crate) fn keep_one_variant(
    files: BTreeMap<LogicalPath, SaveFile>,
    game: &GameKey,
    warnings: &mut Vec<ScanWarning>,
) -> Vec<SaveFile> {
    let mut groups: BTreeMap<String, Vec<SaveFile>> = BTreeMap::new();
    let mut kept = Vec::with_capacity(files.len());
    for file in files.into_values() {
        if file.env.case_insensitive() {
            groups.entry(file.logical.case_fold_key()).or_default().push(file);
        } else {
            kept.push(file);
        }
    }
    for mut group in groups.into_values() {
        group.sort_by(|a, b| {
            b.modified
                .cmp(&a.modified)
                .then_with(|| a.path.as_os_str().cmp(b.path.as_os_str()))
        });
        let mut variants = group.into_iter();
        let Some(first) = variants.next() else {
            continue;
        };
        for other in variants {
            warnings.push(ScanWarning::DuplicatePath {
                game: game.clone(),
                logical: first.logical.clone(),
                ignored: other.path,
            });
        }
        kept.push(first);
    }
    kept.sort_by(|a, b| a.logical.cmp(&b.logical));
    kept
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    use super::*;
    use crate::detect::paths::PROTON_USER_DIR;
    use crate::detect::{Confidence, EnvKind, Environment};

    fn case_sensitive(dir: &Path) -> bool {
        fs::create_dir_all(dir.join("Sonde")).unwrap();
        !dir.join("sonde").exists()
    }

    #[test]
    fn writing_in_a_prefix_follows_the_existing_case() {
        let tmp = tempfile::tempdir().unwrap();
        if !case_sensitive(tmp.path()) {
            return;
        }
        let compat = tmp.path().join("compatdata/10");
        let user = compat.join(PROTON_USER_DIR);
        fs::create_dir_all(user.join("Documents/my games/Jeu")).unwrap();
        fs::create_dir_all(user.join("appdata/roaming")).unwrap();
        let env = Environment::proton(&compat);
        let resolve = |text: &str| env.resolve(&LogicalPath::parse(text).unwrap()).unwrap();
        assert_eq!(
            resolve("<winDocuments>/My Games/Jeu/Save 1.sav"),
            user.join("Documents/my games/Jeu/Save 1.sav"),
            "jamais de second dossier « My Games »"
        );
        assert_eq!(resolve("<winDocuments>/Nouveau/x"), user.join("Documents/Nouveau/x"));
        assert_eq!(resolve("<winAppData>/Studio/x"), user.join("appdata/roaming/Studio/x"));
        fs::create_dir_all(user.join("Documents/My Games/Jeu")).unwrap();
        assert_eq!(
            resolve("<winDocuments>/My Games/Jeu/a"),
            user.join("Documents/My Games/Jeu/a"),
            "le nom exact d'abord, comme Wine"
        );
        assert_eq!(
            resolve("<winDocuments>/MY GAMES/Jeu/a"),
            user.join("Documents/My Games/Jeu/a"),
            "sinon la première variante dans l'ordre des octets"
        );
        let linux = Environment::linux_native(&crate::detect::LinuxDirs::under_home(tmp.path(), "ana"));
        let native = linux
            .resolve(&LogicalPath::parse("<home>/Documents/MY GAMES/x").unwrap())
            .unwrap();
        assert_eq!(
            native,
            tmp.path().join("Documents/MY GAMES/x"),
            "hors prefix : casse exacte"
        );
    }

    fn file(logical: &str, path: &Path, age: u64, env: EnvKind) -> SaveFile {
        SaveFile {
            logical: LogicalPath::parse(logical).unwrap(),
            path: path.to_path_buf(),
            size: 1,
            modified: Some(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000 - age)),
            origin: Confidence::Manifest,
            env,
        }
    }

    #[test]
    fn reading_keeps_the_most_recent_variant() {
        let key: GameKey = "steam:10".parse().unwrap();
        let files = [
            file(
                "<winDocuments>/My Games/x.sav",
                Path::new("/p/My Games/x.sav"),
                60,
                EnvKind::Proton,
            ),
            file(
                "<winDocuments>/my games/x.sav",
                Path::new("/p/my games/x.sav"),
                5,
                EnvKind::Proton,
            ),
            file(
                "<winDocuments>/MY GAMES/x.sav",
                Path::new("/p/MY GAMES/x.sav"),
                5,
                EnvKind::Proton,
            ),
            file(
                "<winDocuments>/My Games/y.sav",
                Path::new("/p/My Games/y.sav"),
                60,
                EnvKind::Proton,
            ),
            file("<home>/Save.dat", Path::new("/h/Save.dat"), 1, EnvKind::LinuxNative),
            file("<home>/save.dat", Path::new("/h/save.dat"), 1, EnvKind::LinuxNative),
        ];
        let map = files.into_iter().map(|f| (f.logical.clone(), f)).collect();
        let mut warnings = Vec::new();
        let kept = keep_one_variant(map, &key, &mut warnings);
        let names: Vec<&str> = kept.iter().map(|f| f.logical.as_str()).collect();
        assert_eq!(
            names,
            [
                "<home>/Save.dat",
                "<home>/save.dat",
                "<winDocuments>/MY GAMES/x.sav",
                "<winDocuments>/My Games/y.sav"
            ],
            "la plus récente ; à égalité, la première dans l'ordre des octets ; Linux natif intact"
        );
        let ignored: Vec<&Path> = warnings
            .iter()
            .map(|w| match w {
                ScanWarning::DuplicatePath { ignored, .. } => ignored.as_path(),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            ignored,
            [Path::new("/p/my games/x.sav"), Path::new("/p/My Games/x.sav")]
        );
    }
}
