use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use savesync_core::snapshot::Entry;
use savesync_core::{RootToken, Sha256, UnixMillis};

use crate::detect::paths::PROTON_USER_DIR;
use crate::detect::{DetectedGame, FileClass, GameSource, steam};
use crate::launch::Log;
use crate::restore::{Blocker, FileAction, RestorePlan};
use crate::state::{FreshFile, LocalState, StateError};

/// Prefix où mettre la partie du serveur avant que Proton l'ait créé, si rien ne s'y oppose.
pub(super) fn target(
    state: &LocalState,
    game: &DetectedGame,
    plan: &RestorePlan,
) -> Result<Option<PathBuf>, StateError> {
    let Some(pending) = game.pending_prefix.as_ref().filter(|_| game.proton_prefix.is_none()) else {
        return Ok(None);
    };
    // Sans prefix, les emplacements des saves restent inconnus : le plan refait avec le prefix les vérifie.
    if !plan.blockers.contains(&Blocker::PrefixNeeded)
        || !plan
            .blockers
            .iter()
            .all(|b| matches!(b, Blocker::PrefixNeeded | Blocker::UnknownLocations))
        || !state.prefill()?
        || !state.auto_retrieve()?
        || state.first_link_pending(UnixMillis::now())?
        || state.choices_pending()?.contains(&game.key)
        || game.steam_cloud
        || game.cloud.doubt
        || game.cloud.rules_cached
        || game.incomplete
        || pending.save_locations.is_empty()
        || game.classes.has_saves_in(&game.files)
        || !finished(game)
        || !placeable(game, plan.entries())
    {
        return Ok(None);
    }
    Ok(Some(pending.dir.clone()))
}

fn finished(game: &DetectedGame) -> bool {
    match (game.source, &game.install_dir, game.steam_appid) {
        (GameSource::Steam, Some(dir), Some(appid)) => steam::install_finished(dir, appid),
        (GameSource::Steam, ..) => false,
        _ => game.installed,
    }
}

/// Le registre, `Public`, `ProgramData` et `windows` n'existent qu'une fois Proton passé : ces parties attendent le
/// premier lancement.
fn placeable(game: &DetectedGame, entries: &[Entry]) -> bool {
    let wanted: Vec<&Entry> = entries
        .iter()
        .filter(|e| game.classes.class(&e.path) != FileClass::Junk)
        .collect();
    !wanted.is_empty()
        && wanted.iter().all(|e| {
            !matches!(
                e.path.root(),
                RootToken::WinRegistry
                    | RootToken::WinPublic
                    | RootToken::WinProgramData
                    | RootToken::WinDir
                    | RootToken::Other(_)
            )
        })
}

/// Seulement des fichiers absents, tous sous le dossier de l'utilisateur du prefix : le moindre fichier déjà là
/// annule tout.
pub(super) fn acceptable(plan: &RestorePlan, compat_dir: &Path) -> bool {
    let user = compat_dir.join(PROTON_USER_DIR);
    plan.blockers.is_empty()
        && plan.removals.is_empty()
        && plan.files.iter().any(|f| f.target.is_some())
        && plan.files.iter().all(|f| match &f.target {
            Some(target) => f.action == FileAction::Add && target.starts_with(&user),
            None => true,
        })
}

/// Dossiers créés ici, à retirer s'ils restent vides.
pub(super) struct Opened {
    created: Vec<PathBuf>,
}

/// Crée le prefix comme Proton le ferait : `pfx/drive_c` vide, insensible à la casse là où le système le permet.
pub(super) fn open(compat_dir: &Path, log: &Log) -> io::Result<Opened> {
    let compatdata = compat_dir
        .parent()
        .ok_or_else(|| io::Error::other("prefix sans dossier parent"))?;
    let steamapps = compatdata
        .parent()
        .ok_or_else(|| io::Error::other("prefix sans bibliothèque"))?;
    real_dir(steamapps)?;
    let pfx = compat_dir.join("pfx");
    let drive_c = pfx.join("drive_c");
    let mut created = Vec::new();
    for dir in [compatdata, compat_dir, &pfx, &drive_c] {
        match fs::create_dir(dir) {
            Ok(()) => created.push(dir.to_path_buf()),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if let Err(error) = real_dir(dir) {
                    close(Opened { created });
                    return Err(error);
                }
            }
            Err(error) => {
                close(Opened { created });
                return Err(error);
            }
        }
    }
    // Proton 9 ne marque que `drive_c`, et seulement à sa création : le reste hérite du drapeau.
    if created.last() == Some(&drive_c)
        && let Err(error) = casefold(&drive_c)
    {
        log.write(&format!(
            "Mise en place avant le premier lancement : {} reste sensible à la casse ({error})",
            drive_c.display()
        ));
    }
    Ok(Opened { created })
}

pub(super) fn close(opened: Opened) {
    for dir in opened.created.iter().rev() {
        let _ = fs::remove_dir(dir);
    }
}

#[cfg(target_os = "linux")]
fn casefold(dir: &Path) -> io::Result<()> {
    use rustix::fs::{IFlags, ioctl_getflags, ioctl_setflags};
    const EXT4_CASEFOLD_FL: u32 = 0x4000_0000;
    let handle = fs::File::open(dir)?;
    let flags = ioctl_getflags(&handle)?;
    let wanted = flags | IFlags::from_bits_retain(EXT4_CASEFOLD_FL);
    if wanted != flags {
        ioctl_setflags(&handle, wanted)?;
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn casefold(_dir: &Path) -> io::Result<()> {
    Ok(())
}

fn real_dir(dir: &Path) -> io::Result<()> {
    let metadata = fs::symlink_metadata(dir)?;
    if metadata.is_dir() && !metadata.file_type().is_symlink() {
        Ok(())
    } else {
        Err(io::Error::other(format!("{} n'est pas un dossier", dir.display())))
    }
}

/// Garde-fou des installations neuves : la première partie envoyée ensuite ressemble-t-elle à une partie recommencée
/// (mauvais prefix, save remplacée par une neuve) ? Des fichiers en plus à côté des fichiers mis en place, intacts,
/// sont une partie continuée.
pub fn looks_restarted(placed: &[FreshFile], now: &[Entry]) -> bool {
    if placed.is_empty() || now.is_empty() {
        return false;
    }
    let same = |a: &Entry, b: &Entry| a.path.as_str().eq_ignore_ascii_case(b.path.as_str());
    // Mêmes chemins, autre contenu, alors que les fichiers posés n'ont pas bougé : le jeu écrit dans un autre prefix.
    let elsewhere = placed
        .iter()
        .any(|p| now.iter().any(|n| same(n, &p.entry) && n.sha256 != p.entry.sha256) && still_there(p));
    if elsewhere || !now.iter().any(|n| placed.iter().any(|p| same(n, &p.entry))) {
        return true;
    }
    let untouched = placed
        .iter()
        .all(|p| now.iter().any(|n| same(n, &p.entry) && n.sha256 == p.entry.sha256));
    if untouched {
        return false;
    }
    let size = |entries: &mut dyn Iterator<Item = &Entry>| entries.map(|e| e.size).sum::<u64>();
    size(&mut now.iter()) * 2 < size(&mut placed.iter().map(|p| &p.entry)) || now.len() * 2 < placed.len()
}

fn still_there(placed: &FreshFile) -> bool {
    fs::symlink_metadata(&placed.path).is_ok_and(|m| m.is_file() && m.len() == placed.entry.size)
        && fs::read(&placed.path).is_ok_and(|bytes| Sha256::digest(&bytes) == placed.entry.sha256)
}

#[cfg(test)]
mod tests {
    use savesync_core::{LogicalPath, Sha256};

    use super::*;

    fn entry(path: &str, content: &[u8]) -> Entry {
        Entry {
            path: LogicalPath::parse(path).unwrap(),
            sha256: Sha256::digest(content),
            size: content.len() as u64,
            mtime_ms: savesync_core::UnixMillis(0),
        }
    }

    fn placed(dir: &Path, path: &str, content: &[u8]) -> FreshFile {
        let file = dir.join(path.rsplit('/').next().unwrap());
        fs::write(&file, content).unwrap();
        FreshFile {
            entry: entry(path, content),
            path: file,
        }
    }

    #[test]
    fn a_part_restarted_after_a_prefill_is_recognised() {
        let dir = tempfile::tempdir().unwrap();
        let placed = [
            placed(dir.path(), "<winAppData>/Geo/saves/France.gsav", &[1; 4000]),
            placed(dir.path(), "<winAppData>/Geo/saves/Japon.gsav", &[2; 4000]),
        ];
        let played = [
            entry("<winAppData>/Geo/saves/France.gsav", &[3; 4100]),
            entry("<winAppData>/Geo/saves/Japon.gsav", &[2; 4000]),
        ];
        fs::write(&placed[0].path, [3; 4100]).unwrap();
        assert!(!looks_restarted(&placed, &played), "partie continuée");
        fs::write(&placed[0].path, [1; 4000]).unwrap();
        assert!(
            looks_restarted(&placed, &played),
            "fichiers posés intacts, mêmes chemins ailleurs : mauvais prefix"
        );

        let elsewhere = [entry("<winAppData>/Autre/slot.gsav", &[3; 9000])];
        assert!(looks_restarted(&placed, &elsewhere), "aucun chemin commun");
        let mut beside: Vec<Entry> = placed.iter().map(|p| p.entry.clone()).collect();
        beside.push(entry("<winAppData>/Geo/saves/Neuve.gsav", &[4; 100]));
        assert!(
            !looks_restarted(&placed, &beside),
            "intacts, une sauvegarde de plus : partie continuée"
        );
        fs::write(&placed[0].path, [5; 2000]).unwrap();
        let small = [entry("<winAppData>/Geo/saves/France.gsav", &[5; 2000])];
        assert!(looks_restarted(&placed, &small), "remplacée, moins de la moitié");
        let lighter = [
            entry("<winAppData>/Geo/saves/France.gsav", &[5; 3000]),
            entry("<winAppData>/Geo/saves/Japon.gsav", &[2; 4000]),
        ];
        fs::write(&placed[0].path, [5; 3000]).unwrap();
        assert!(
            !looks_restarted(&placed, &lighter),
            "remplacée, taille voisine : continuée"
        );
        assert!(!looks_restarted(&[], &played));
    }
}
