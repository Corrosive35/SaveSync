use std::fs::{self, File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use savesync_core::{Sha256, Sha256Hasher};

use super::Blocker;
use crate::state::mtime_ns;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TargetState {
    Absent,
    File { size: u64, mtime_ns: i64 },
}

pub(crate) fn hash_file(path: &Path) -> io::Result<(Sha256, u64)> {
    let mut input = File::open(path)?;
    let mut hasher = Sha256Hasher::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => hasher.update(&buffer[..read]),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    let size = hasher.bytes_hashed();
    Ok((hasher.finalize(), size))
}

pub(crate) fn metadata_mtime_ns(metadata: &Metadata) -> io::Result<i64> {
    metadata.modified().map(mtime_ns)
}

pub(crate) fn time_from_ns(ns: i64) -> Option<SystemTime> {
    let offset = Duration::from_nanos(ns.unsigned_abs());
    if ns >= 0 {
        UNIX_EPOCH.checked_add(offset)
    } else {
        UNIX_EPOCH.checked_sub(offset)
    }
}

pub(crate) fn temp_path(dir: &Path) -> PathBuf {
    let id = uuid::Uuid::new_v4().simple().to_string();
    dir.join(format!(".savesync-{}.tmp", &id[..12]))
}

/// Ouvert en écriture : sous Windows, `sync_all` refuse un fichier ouvert en lecture seule.
pub(crate) fn set_mtime_and_sync(path: &Path, mtime: Option<SystemTime>) -> io::Result<()> {
    let file = File::options().write(true).open(path)?;
    if let Some(mtime) = mtime {
        file.set_modified(mtime)?;
    }
    file.sync_all()
}

pub(crate) fn sync_dir(dir: &Path) {
    #[cfg(unix)]
    {
        if let Ok(file) = File::open(dir) {
            let _ = file.sync_all();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
    }
}

/// Dans un prefix Proton, aucun lien symbolique n'est suivi (`dosdevices/z:` pointe vers `/`).
pub(crate) fn inspect_target(target: &Path, jail: Option<&Path>) -> Result<TargetState, Blocker> {
    let parent = target.parent().ok_or_else(|| Blocker::NotAFile(target.to_path_buf()))?;
    check_ancestors(parent, jail)?;
    match fs::symlink_metadata(target) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(Blocker::Symlink(target.to_path_buf())),
        Ok(metadata) if metadata.is_file() => Ok(TargetState::File {
            size: metadata.len(),
            mtime_ns: metadata_mtime_ns(&metadata).map_err(|e| unreadable(target, &e))?,
        }),
        Ok(_) => Err(Blocker::NotAFile(target.to_path_buf())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(TargetState::Absent),
        Err(error) => Err(unreadable(target, &error)),
    }
}

fn unreadable(path: &Path, error: &io::Error) -> Blocker {
    Blocker::Unreadable {
        path: path.to_path_buf(),
        error: error.to_string(),
    }
}

fn check_ancestors(dir: &Path, jail: Option<&Path>) -> Result<(), Blocker> {
    let jail = jail.filter(|jail| dir.starts_with(jail));
    if let Some(jail) = jail {
        let rel = dir.strip_prefix(jail).unwrap_or(Path::new(""));
        let mut current = jail.to_path_buf();
        check_real_dir(&current)?;
        for component in rel.components() {
            current.push(component);
            match fs::symlink_metadata(&current) {
                Ok(_) => check_real_dir(&current)?,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(unreadable(&current, &error)),
            }
        }
        return Ok(());
    }
    let mut current = dir;
    loop {
        match fs::metadata(current) {
            Ok(metadata) if metadata.is_dir() => return Ok(()),
            Ok(_) => return Err(Blocker::NotAFile(current.to_path_buf())),
            Err(error) if error.kind() == io::ErrorKind::NotFound => match current.parent() {
                Some(parent) => current = parent,
                None => return Ok(()),
            },
            Err(error) => return Err(unreadable(current, &error)),
        }
    }
}

fn check_real_dir(path: &Path) -> Result<(), Blocker> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(Blocker::Symlink(path.to_path_buf())),
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(Blocker::NotAFile(path.to_path_buf())),
        Err(error) => Err(unreadable(path, &error)),
    }
}

/// Crée les dossiers manquants un par un pour pouvoir les retirer en cas d'échec.
pub(crate) fn ensure_dir(dir: &Path, jail: Option<&Path>, created: &mut Vec<PathBuf>) -> io::Result<()> {
    check_ancestors(dir, jail).map_err(|blocker| io::Error::other(blocker.to_string()))?;
    let mut missing = Vec::new();
    let mut current = dir;
    while fs::symlink_metadata(current).is_err() {
        missing.push(current.to_path_buf());
        current = match current.parent() {
            Some(parent) => parent,
            None => break,
        };
    }
    for dir in missing.into_iter().rev() {
        match fs::create_dir(&dir) {
            Ok(()) => created.push(dir),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    check_ancestors(dir, jail).map_err(|blocker| io::Error::other(blocker.to_string()))
}

pub(crate) fn remove_dirs(created: &[PathBuf]) {
    for dir in created.iter().rev() {
        let _ = fs::remove_dir(dir);
    }
}

pub(crate) fn current_state(path: &Path) -> io::Result<TargetState> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(TargetState::File {
            size: metadata.len(),
            mtime_ns: metadata_mtime_ns(&metadata)?,
        }),
        Ok(_) => Err(io::Error::other(format!(
            "{} n'est pas un fichier ordinaire",
            path.display()
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(TargetState::Absent),
        Err(error) => Err(error),
    }
}
