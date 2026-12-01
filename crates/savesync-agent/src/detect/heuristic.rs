use std::path::Path;

use savesync_core::{LogicalPath, RootToken};

use super::glob::{Collector, collect_files, component_matches};
use super::paths::PROTON_USER_DIR;

pub const EXCLUDED_NAMES: &[&str] = &[
    "temp",
    "tmp",
    "cache",
    "*cache",
    "*caches",
    "webcache*",
    "logs",
    "log",
    "crashes",
    "crashdumps",
    "crashreports",
    "crash reports",
    "crashpad",
    "minidumps",
    "dumps",
    "screenshots",
    "*.log",
    "*.dmp",
    "*.mdmp",
    "*.tmp",
    "*.etl",
    "desktop.ini",
    "thumbs.db",
];

pub const EXCLUDED_PATHS: &[&str] = &[
    "appdata/local/microsoft",
    "appdata/roaming/microsoft",
    "appdata/locallow/microsoft",
    "appdata/local/nvidia",
    "appdata/local/nvidia corporation",
    "appdata/local/amd",
    "appdata/local/steam",
    "appdata/local/unrealengine",
    "appdata/local/epicgameslauncher",
    "appdata/locallow/unity",
    "music",
    "pictures",
    "videos",
    "downloads",
];

pub fn excluded(parts: &[&str]) -> bool {
    let Some(name) = parts.last() else {
        return false;
    };
    if EXCLUDED_NAMES
        .iter()
        .any(|pattern| component_matches(pattern, name, true))
    {
        return true;
    }
    let rel = parts.join("/").to_lowercase();
    EXCLUDED_PATHS.contains(&rel.as_str())
}

pub(crate) fn proton_profile_files(compat_dir: &Path, collector: &mut Collector) {
    let profile = compat_dir.join(PROTON_USER_DIR);
    // Aucun composant entre le prefix et le profil ne doit être un lien.
    let mut current = compat_dir.to_path_buf();
    for part in PROTON_USER_DIR.split('/') {
        current.push(part);
        if !super::glob::is_real_dir(&current) {
            return;
        }
    }
    collect_files(&profile, &|parts, _is_dir| !excluded(parts), collector);
}

const STANDARD_FOLDERS: &[&str] = &[
    "appdata",
    "local",
    "locallow",
    "roaming",
    "documents",
    "my games",
    "saved games",
];

/// Sous `LocalLow`, Unity range les saves sous l'éditeur : le libellé devient « Éditeur/Jeu ».
pub fn save_folder_labels<'a>(paths: impl IntoIterator<Item = &'a LogicalPath>, limit: usize) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for path in paths {
        if found.len() >= limit {
            break;
        }
        if *path.root() == RootToken::WinRegistry {
            if !found.iter().any(|f| f == crate::registry::LABEL) {
                found.push(crate::registry::LABEL.to_owned());
            }
            continue;
        }
        let parts: Vec<&str> = path.components().collect();
        let dirs = &parts[..parts.len().saturating_sub(1)];
        let low = *path.root() == RootToken::WinLocalAppDataLow;
        for (i, part) in dirs.iter().enumerate() {
            if STANDARD_FOLDERS.contains(&part.to_lowercase().as_str()) {
                continue;
            }
            let after_low = (low && i == 0) || (i > 0 && dirs[i - 1].eq_ignore_ascii_case("locallow"));
            let label = if after_low && i + 1 < dirs.len() {
                format!("{part}/{}", dirs[i + 1])
            } else {
                (*part).to_owned()
            };
            if !found.contains(&label) {
                found.push(label);
            }
            break;
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::fixtures::write_files;

    #[test]
    fn only_save_locations_are_kept_like_the_prototype() {
        let tmp = tempfile::tempdir().unwrap();
        let compat = tmp.path().join("compatdata/367520");
        let u = PROTON_USER_DIR;
        let saves = [
            format!("{u}/Documents/My Games/HK/save1.dat"),
            format!("{u}/AppData/LocalLow/Team Cherry/Hollow Knight/user1.dat"),
            format!("{u}/AppData/Local/HK/Saved/SaveGames/slot.sav"),
            format!("{u}/Saved Games/HK/profile.sav"),
        ];
        let junk = [
            "pfx/drive_c/windows/system32/kernel32.dll".to_owned(),
            "pfx/drive_c/Program Files (x86)/HK/data.pak".into(),
            "pfx/drive_c/ProgramData/HK/global.sav".into(),
            "pfx/user.reg".into(),
            format!("{u}/AppData/Local/HK/Saved/Logs/HK.log"),
            format!("{u}/AppData/Local/HK/Saved/Crashes/c1/minidump.dmp"),
            format!("{u}/AppData/Local/HK/ShaderCache/a.bin"),
            format!("{u}/AppData/Local/HK/Saved/webcache_4430/index"),
            format!("{u}/AppData/Local/Temp/tmp.txt"),
            format!("{u}/AppData/Local/D3DSCache/x"),
            format!("{u}/AppData/LocalLow/Unity/Caching/x"),
            format!("{u}/AppData/Roaming/Microsoft/Windows/x"),
            format!("{u}/Documents/My Games/HK/Screenshots/1.png"),
            format!("{u}/Documents/My Games/HK/debug.LOG"),
            "tracked_files".into(),
            "config_info".into(),
        ];
        let all: Vec<(&str, &[u8])> = saves.iter().chain(&junk).map(|p| (p.as_str(), &b"x"[..])).collect();
        write_files(&compat, &all);

        let mut collector = Collector::new(1000);
        proton_profile_files(&compat, &mut collector);
        let mut found: Vec<String> = collector
            .files
            .iter()
            .map(|f| {
                f.path
                    .strip_prefix(&compat)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/")
            })
            .collect();
        found.sort();
        let mut expected = saves.to_vec();
        expected.sort();
        assert_eq!(found, expected);
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_profile_is_ignored() {
        let tmp = tempfile::tempdir().unwrap();
        let compat = tmp.path().join("compatdata/1");
        let outside = tmp.path().join("outside");
        write_files(&outside, &[("Documents/perso.txt", b"x")]);
        std::fs::create_dir_all(compat.join("pfx/drive_c/users")).unwrap();
        std::os::unix::fs::symlink(&outside, compat.join(PROTON_USER_DIR)).unwrap();
        let mut collector = Collector::new(10);
        proton_profile_files(&compat, &mut collector);
        assert!(collector.files.is_empty());
    }

    #[test]
    fn folder_labels_name_what_is_inside() {
        let paths: Vec<LogicalPath> = [
            "<winLocalAppDataLow>/Team Cherry/Hollow Knight/user1.dat",
            "<winLocalAppDataLow>/Team Cherry/Hollow Knight/user2.dat",
            "<winDocuments>/My Games/Hades/Profile1.sav",
            "<home>/Saved Games/Larian/save.lsv",
            "<winDocuments>/fichier-isole.txt",
            "<home>/AppData/LocalLow/Éditeur/Jeu/s.dat",
            "<winLocalAppData>/Celeste/Saves/0.celeste",
        ]
        .iter()
        .map(|p| LogicalPath::parse(p).unwrap())
        .collect();
        assert_eq!(
            save_folder_labels(&paths, 10),
            ["Team Cherry/Hollow Knight", "Hades", "Larian", "Éditeur/Jeu", "Celeste"]
        );
        assert_eq!(save_folder_labels(&paths, 2).len(), 2);
        let registry = [
            LogicalPath::parse("<winRegistry>/HKEY_CURRENT_USER/Software/Studio/Jeu.reg").unwrap(),
            LogicalPath::parse("<winRegistry>/HKEY_CURRENT_USER/Software/Studio/Autre.reg").unwrap(),
        ];
        assert_eq!(save_folder_labels(&registry, 10), ["Registre Windows"]);
    }
}
