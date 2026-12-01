use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use savesync_core::Sha256;

use super::files::{self, TargetState};
use super::plan::{RACY_WINDOW, hash_with_cache};
use super::safety::{self, Header, Pending, Record, SafetyCause, SavedFile, Touched};
use super::{Blocker, RestoreError, UndoReport, registry_writes};
use crate::engine::prepare::{copy_and_hash, is_racy};
use crate::registry::{RegistryAccess, refresh_links};
use crate::state::LocalState;

#[derive(Debug)]
pub(crate) struct StagedWrite {
    pub target: PathBuf,
    pub temp: PathBuf,
    pub sha256: Sha256,
    pub size: u64,
    pub expect: TargetState,
}

#[derive(Debug)]
pub(crate) struct StagedRemove {
    pub target: PathBuf,
    pub expect: TargetState,
}

#[derive(Debug, Default)]
pub(crate) struct Staged {
    pub writes: Vec<StagedWrite>,
    pub removes: Vec<StagedRemove>,
    pub created_dirs: Vec<PathBuf>,
}

impl Staged {
    pub fn discard(&self) {
        for write in &self.writes {
            let _ = fs::remove_file(&write.temp);
        }
        files::remove_dirs(&self.created_dirs);
    }
}

pub(crate) type Hook<'a> = &'a (dyn Fn(usize) -> io::Result<()> + Sync);

pub(crate) fn no_hook(_: usize) -> io::Result<()> {
    Ok(())
}

#[derive(Default)]
struct Progress {
    writes: usize,
    removes: usize,
}

/// Rien n'est renommé avant que tout soit téléchargé : un échec ici remet l'état d'avant depuis la copie de sécurité.
pub(crate) fn commit(staged: &Staged, safety: &Pending, hook: Hook<'_>) -> Result<(), RestoreError> {
    let mut progress = Progress::default();
    let Err(cause) = run(staged, hook, &mut progress) else {
        return Ok(());
    };
    match rollback(staged, &progress, safety) {
        Ok(()) => Err(RestoreError::RolledBack(Box::new(cause))),
        Err(_) => Err(RestoreError::RollbackFailed {
            cause: Box::new(cause),
            safety_copy: safety.dir.clone(),
        }),
    }
}

fn run(staged: &Staged, hook: Hook<'_>, progress: &mut Progress) -> Result<(), RestoreError> {
    for (index, write) in staged.writes.iter().enumerate() {
        hook(index).map_err(io_error(format!("écriture de {}", write.target.display())))?;
        expect(&write.target, write.expect)?;
        fs::rename(&write.temp, &write.target).map_err(io_error(format!("écriture de {}", write.target.display())))?;
        progress.writes += 1;
    }
    for remove in &staged.removes {
        expect(&remove.target, remove.expect)?;
        match fs::remove_file(&remove.target) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => {
                return Err(io_error(format!("retrait de {}", remove.target.display()))(error));
            }
            _ => progress.removes += 1,
        }
    }
    let mut dirs: Vec<&Path> = staged
        .writes
        .iter()
        .map(|w| &w.target)
        .chain(staged.removes.iter().map(|r| &r.target))
        .filter_map(|p| p.parent())
        .collect();
    dirs.sort();
    dirs.dedup();
    for dir in dirs {
        files::sync_dir(dir);
    }
    for write in &staged.writes {
        match files::hash_file(&write.target) {
            Ok((sha256, size)) if sha256 == write.sha256 && size == write.size => {}
            _ => return Err(RestoreError::Integrity(write.target.clone())),
        }
    }
    Ok(())
}

fn expect(target: &Path, expected: TargetState) -> Result<(), RestoreError> {
    match files::current_state(target) {
        Ok(state) if state == expected => Ok(()),
        _ => Err(RestoreError::Changed(target.to_path_buf())),
    }
}

fn rollback(staged: &Staged, progress: &Progress, safety: &Pending) -> Result<(), ()> {
    let mut ok = true;
    let restore = |target: &Path, expected: TargetState| -> bool {
        match expected {
            TargetState::Absent => match fs::remove_file(target) {
                Ok(()) => true,
                Err(error) => error.kind() == io::ErrorKind::NotFound,
            },
            TargetState::File { .. } => safety
                .saved_for(target)
                .is_some_and(|saved| put_back(&safety.dir, saved).is_ok()),
        }
    };
    for remove in staged.removes[..progress.removes].iter().rev() {
        ok &= restore(&remove.target, remove.expect);
    }
    for write in staged.writes[..progress.writes].iter().rev() {
        ok &= restore(&write.target, write.expect);
    }
    staged.discard();
    if ok { Ok(()) } else { Err(()) }
}

pub(crate) fn put_back(safety_dir: &Path, saved: &SavedFile) -> io::Result<()> {
    let parent = saved
        .path
        .parent()
        .ok_or_else(|| io::Error::other("chemin sans dossier"))?;
    files::ensure_dir(parent, saved.jail.as_deref(), &mut Vec::new())?;
    let temp = files::temp_path(parent);
    let result = (|| {
        let (sha256, size) = copy_and_hash(&safety_dir.join(&saved.stored), &temp)?;
        if sha256 != saved.sha256 || size != saved.size {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "copie de sécurité abîmée"));
        }
        files::set_mtime_and_sync(&temp, files::time_from_ns(saved.mtime_ns))?;
        fs::rename(&temp, &saved.path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Une date récente peut être celle d'une écriture du jeu après la nôtre : l'empreinte ne serait plus la bonne.
pub(crate) fn remember_hashes(state: &LocalState, files: &[(PathBuf, Sha256, u64)]) -> Result<(), RestoreError> {
    for (path, sha256, size) in files {
        let Ok(metadata) = fs::metadata(path) else {
            continue;
        };
        let modified = metadata
            .modified()
            .map_err(io_error(format!("date de {}", path.display())))?;
        if metadata.len() == *size && !is_racy(modified, RACY_WINDOW) {
            state.store_hash(path, metadata.len(), modified, sha256)?;
        }
    }
    Ok(())
}

pub(crate) fn undo(
    state: &LocalState,
    dir: &Path,
    record: Record,
    hook: Hook<'_>,
    registry: &RegistryAccess,
) -> Result<UndoReport, RestoreError> {
    for saved in &record.saved {
        let stored = dir.join(&saved.stored);
        match files::hash_file(&stored) {
            Ok((sha256, size)) if sha256 == saved.sha256 && size == saved.size => {}
            _ => return Err(RestoreError::SafetyCopyDamaged(stored)),
        }
    }
    let from = safety::info(dir, &record);
    refresh_links(registry, &record.registry).map_err(|(path, error)| blocked(Blocker::Unreadable { path, error }))?;
    let mut touched = Vec::new();
    for saved in &record.saved {
        let now = files::inspect_target(&saved.path, saved.jail.as_deref()).map_err(blocked)?;
        if now != TargetState::Absent && hash_with_cache(state, &saved.path)? == Some(saved.sha256) {
            continue;
        }
        touched.push(Touched {
            path: saved.path.clone(),
            logical: saved.logical.clone(),
            jail: saved.jail.clone(),
            state: now,
            new_sha256: Some(saved.sha256),
        });
    }
    for created in &record.created {
        let now = files::inspect_target(&created.path, created.jail.as_deref()).map_err(blocked)?;
        if now == TargetState::Absent {
            continue;
        }
        touched.push(Touched {
            path: created.path.clone(),
            logical: created.logical.clone(),
            jail: created.jail.clone(),
            state: now,
            new_sha256: None,
        });
    }
    let mut report = UndoReport {
        game: record.game.clone(),
        game_name: record.game_name.clone(),
        from,
        restored_files: 0,
        removed_files: 0,
        safety_copy: None,
    };
    if touched.is_empty() {
        return Ok(report);
    }

    let header = Header {
        game: record.game.clone(),
        game_name: record.game_name.clone(),
        steam_appid: record.steam_appid,
        cause: SafetyCause::Undo,
    };
    let mut pending = safety::create(state, header, &touched)?;
    pending.record.registry = record.registry.clone();
    let mut staged = Staged::default();
    let ready = stage_from_safety(dir, &record, &touched, &mut staged).and_then(|()| {
        pending.record.created_dirs = staged.created_dirs.clone();
        pending.write()?;
        registry_writes::changes(&record.registry, &staged, &pending)
    });
    let keys = match ready {
        Ok(keys) => keys,
        Err(error) => {
            staged.discard();
            pending.discard();
            return Err(error);
        }
    };
    let safety_copy = super::commit_with_registry(registry, &keys, &staged, pending, hook)?;
    files::remove_dirs(&record.created_dirs);
    let written: Vec<(PathBuf, Sha256, u64)> = staged
        .writes
        .iter()
        .map(|w| (w.target.clone(), w.sha256, w.size))
        .collect();
    remember_hashes(state, &written)?;
    report.restored_files = staged.writes.len();
    report.removed_files = staged.removes.len();
    report.safety_copy = Some(safety_copy);
    Ok(report)
}

fn stage_from_safety(
    dir: &Path,
    record: &Record,
    touched: &[Touched],
    staged: &mut Staged,
) -> Result<(), RestoreError> {
    for item in touched {
        let Some(sha256) = item.new_sha256 else {
            staged.removes.push(StagedRemove {
                target: item.path.clone(),
                expect: item.state,
            });
            continue;
        };
        let saved = record
            .saved
            .iter()
            .find(|s| s.path == item.path)
            .ok_or_else(|| RestoreError::SafetyCopyDamaged(dir.to_path_buf()))?;
        let parent = item
            .path
            .parent()
            .ok_or_else(|| blocked(Blocker::NotAFile(item.path.clone())))?;
        files::ensure_dir(parent, item.jail.as_deref(), &mut staged.created_dirs)
            .map_err(io_error(format!("création de {}", parent.display())))?;
        let temp = files::temp_path(parent);
        let copied = copy_and_hash(&dir.join(&saved.stored), &temp);
        staged.writes.push(StagedWrite {
            target: item.path.clone(),
            temp: temp.clone(),
            sha256,
            size: saved.size,
            expect: item.state,
        });
        match copied {
            Ok((copied, _)) if copied == sha256 => {}
            _ => return Err(RestoreError::SafetyCopyDamaged(dir.join(&saved.stored))),
        }
        files::set_mtime_and_sync(&temp, files::time_from_ns(saved.mtime_ns))
            .map_err(io_error(format!("écriture de {}", temp.display())))?;
    }
    Ok(())
}

fn blocked(blocker: Blocker) -> RestoreError {
    RestoreError::Blocked(vec![blocker])
}

pub(crate) fn io_error(context: String) -> impl FnOnce(io::Error) -> RestoreError {
    move |source| RestoreError::Io { context, source }
}
