use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant, SystemTime};

use crate::state::{LocalState, StateError};

pub(super) const BACKUP_SUFFIX: &str = ".savesync-bak";
pub(super) const TEMP_SUFFIX: &str = ".savesync-tmp";
const LOCK_FILE: &str = "launch-options.lock";
const LOCK_WAIT: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 10_000 });

static NEXT: AtomicU32 = AtomicU32::new(0);

pub(super) fn sibling(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}

/// Nom propre à cette écriture : un autre processus ne peut pas vider le fichier qu'on s'apprête à renommer.
fn write_temp(path: &Path, bytes: &[u8], mode: Option<u32>) -> io::Result<PathBuf> {
    let tmp = sibling(
        path,
        &format!(
            ".{}-{}{TEMP_SUFFIX}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ),
    );
    let written = fs::File::create(&tmp).and_then(|mut file| {
        file.write_all(bytes)?;
        #[cfg(unix)]
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        file.sync_all()
    });
    match written {
        Ok(()) => Ok(tmp),
        Err(error) => {
            let _ = fs::remove_file(&tmp);
            Err(error)
        }
    }
}

fn replace(tmp: &Path, path: &Path) -> io::Result<()> {
    fs::rename(tmp, path).inspect_err(|_| drop(fs::remove_file(tmp)))
}

pub(super) fn write_atomic(path: &Path, bytes: &[u8], mode: Option<u32>) -> io::Result<()> {
    replace(&write_temp(path, bytes, mode)?, path)
}

pub(super) type Stamp = (u64, Option<SystemTime>);

pub(super) fn stamp(meta: &fs::Metadata) -> Stamp {
    (meta.len(), meta.modified().ok())
}

/// `false` : Steam s'est ouvert ou le fichier a changé depuis sa lecture, rien n'est écrit.
pub(super) fn write_checked(
    path: &Path,
    before: &[u8],
    seen: Stamp,
    after: &[u8],
    steam_open: &dyn Fn() -> bool,
) -> io::Result<bool> {
    // Un lien (dossier partagé, autre disque) reste un lien : c'est sa cible qui est remplacée.
    let real = if fs::symlink_metadata(path)?.is_symlink() {
        fs::canonicalize(path)?
    } else {
        path.to_path_buf()
    };
    let permissions = fs::metadata(&real)?.permissions();
    if permissions.readonly() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "fichier en lecture seule",
        ));
    }
    remove_leftovers(&real);
    let backup = sibling(&real, BACKUP_SUFFIX);
    if !backup.exists() {
        write_atomic(&backup, before, None)?;
    }
    #[cfg(unix)]
    let mode = {
        use std::os::unix::fs::PermissionsExt;
        Some(permissions.mode() & 0o7777)
    };
    #[cfg(not(unix))]
    let mode = None;
    let tmp = write_temp(&real, after, mode)?;
    if steam_open() || fs::metadata(path).map(|m| stamp(&m)).ok() != Some(seen) {
        let _ = fs::remove_file(&tmp);
        return Ok(false);
    }
    replace(&tmp, &real)?;
    Ok(true)
}

/// Sous le verrou, plus personne n'écrit ces fichiers : ils viennent d'une coupure.
fn remove_leftovers(path: &Path) {
    let Some((dir, name)) = path.parent().zip(path.file_name()) else {
        return;
    };
    let name = format!("{}.", name.to_string_lossy());
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let found = entry.file_name();
        let found = found.to_string_lossy();
        if found.starts_with(&name) && found.ends_with(TEMP_SUFFIX) {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// L'app, le désinstalleur et la ligne de commande ne modifient jamais Steam en même temps. `None` : déjà pris.
pub(super) fn lock(state: &LocalState) -> Result<Option<fs::File>, StateError> {
    let path = state.dir().join(LOCK_FILE);
    let failed = |error| StateError::io(format!("verrou de {}", path.display()))(error);
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&path)
        .map_err(failed)?;
    let deadline = Instant::now() + LOCK_WAIT;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(fs::TryLockError::WouldBlock) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(fs::TryLockError::WouldBlock) => return Ok(None),
            Err(fs::TryLockError::Error(error)) => return Err(failed(error)),
        }
    }
}
