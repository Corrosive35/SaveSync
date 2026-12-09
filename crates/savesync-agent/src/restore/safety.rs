use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use savesync_core::snapshot::Entry;
use savesync_core::{GameKey, LogicalPath, Sha256, SnapshotId, UnixMillis};
use serde::{Deserialize, Serialize};

use super::RestoreError;
use super::files::{self, TargetState};
use crate::engine::prepare::copy_and_hash;
use crate::registry::Link;
use crate::state::{LocalState, game_dir_name};

pub const RECORD_FILE: &str = "record.json";
const FILES_DIR: &str = "files";
const RECORD_FORMAT: u32 = 1;
/// Aucune copie ne date d'avant l'app (novembre 2026) : une date antérieure vient d'une horloge remise à zéro.
pub const PLAUSIBLE_SINCE: UnixMillis = UnixMillis(1_793_491_200_000);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SafetyCause {
    Restore {
        version_id: SnapshotId,
        version_seq: u64,
    },
    Undo,
    SetAside {
        version_id: SnapshotId,
        version_seq: u64,
        aside_id: SnapshotId,
        aside_seq: u64,
        until_ms: i64,
        #[serde(default)]
        taken: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SavedFile {
    pub path: PathBuf,
    pub logical: LogicalPath,
    pub stored: String,
    pub sha256: Sha256,
    pub size: u64,
    pub mtime_ns: i64,
    #[serde(default)]
    pub jail: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct CreatedFile {
    pub path: PathBuf,
    pub logical: LogicalPath,
    pub sha256: Sha256,
    #[serde(default)]
    pub jail: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Record {
    pub format: u32,
    pub game: GameKey,
    pub game_name: String,
    #[serde(default)]
    pub steam_appid: Option<u32>,
    pub created_at_ms: UnixMillis,
    pub cause: SafetyCause,
    pub finished: bool,
    pub saved: Vec<SavedFile>,
    pub created: Vec<CreatedFile>,
    #[serde(default)]
    pub created_dirs: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub registry: Vec<Link>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SafetyCopy {
    pub dir: PathBuf,
    pub game: GameKey,
    pub game_name: String,
    pub created_at_ms: UnixMillis,
    pub cause: SafetyCause,
    pub finished: bool,
    pub saved_files: usize,
    pub created_files: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct Touched {
    pub path: PathBuf,
    pub logical: LogicalPath,
    pub jail: Option<PathBuf>,
    pub state: TargetState,
    pub new_sha256: Option<Sha256>,
}

#[derive(Debug)]
pub(crate) struct Pending {
    pub dir: PathBuf,
    pub record: Record,
}

pub(crate) struct Header {
    pub game: GameKey,
    pub game_name: String,
    pub steam_appid: Option<u32>,
    pub cause: SafetyCause,
}

pub(crate) fn create(state: &LocalState, header: Header, touched: &[Touched]) -> Result<Pending, RestoreError> {
    let root = match header.cause {
        SafetyCause::SetAside { .. } => state.kept_root(),
        _ => state.safety_root(),
    };
    let game_dir = root.join(game_dir_name(&header.game));
    let now = UnixMillis::now();
    let dir = unique_dir(&game_dir, &stamp(now))?;
    let mut record = Record {
        format: RECORD_FORMAT,
        game: header.game,
        game_name: header.game_name,
        steam_appid: header.steam_appid,
        created_at_ms: now,
        cause: header.cause,
        finished: false,
        saved: Vec::new(),
        created: Vec::new(),
        created_dirs: Vec::new(),
        registry: Vec::new(),
    };
    let result = fill(&dir, &mut record, touched);
    if let Err(error) = result {
        let _ = fs::remove_dir_all(&dir);
        return Err(error);
    }
    Ok(Pending { dir, record })
}

fn fill(dir: &Path, record: &mut Record, touched: &[Touched]) -> Result<(), RestoreError> {
    for item in touched {
        match item.state {
            TargetState::Absent => {
                if let Some(sha256) = item.new_sha256 {
                    record.created.push(CreatedFile {
                        path: item.path.clone(),
                        logical: item.logical.clone(),
                        sha256,
                        jail: item.jail.clone(),
                    });
                }
            }
            TargetState::File { size, mtime_ns } => {
                let stored = stored_name(&item.logical);
                let dest = dir.join(&stored);
                let parent = dest.parent().unwrap_or(dir);
                fs::create_dir_all(parent).map_err(io_error(format!("création de {}", parent.display())))?;
                let (sha256, copied) =
                    copy_and_hash(&item.path, &dest).map_err(io_error(format!("copie de {}", item.path.display())))?;
                if copied != size || files::current_state(&item.path).ok() != Some(item.state) {
                    return Err(RestoreError::Changed(item.path.clone()));
                }
                record.saved.push(SavedFile {
                    path: item.path.clone(),
                    logical: item.logical.clone(),
                    stored,
                    sha256,
                    size,
                    mtime_ns,
                    jail: item.jail.clone(),
                });
            }
        }
    }
    Ok(())
}

impl Pending {
    pub fn write(&self) -> Result<(), RestoreError> {
        write_record(&self.dir, &self.record)
    }

    pub fn finish(&mut self) -> Result<(), RestoreError> {
        self.record.finished = true;
        self.write()
    }

    pub fn discard(self) {
        let _ = fs::remove_dir_all(&self.dir);
    }

    pub fn saved_for(&self, path: &Path) -> Option<&SavedFile> {
        self.record.saved.iter().find(|s| s.path == path)
    }

    pub fn info(&self) -> SafetyCopy {
        info(&self.dir, &self.record)
    }
}

/// Le nom garde le chemin logique, pour qu'une copie se retrouve aussi à la main.
fn stored_name(logical: &LogicalPath) -> String {
    format!("{FILES_DIR}/{}/{}", logical.root().name(), logical.rel())
}

fn write_record(dir: &Path, record: &Record) -> Result<(), RestoreError> {
    let bytes = serde_json::to_vec_pretty(record).map_err(|e| RestoreError::Io {
        context: "copie de sécurité".into(),
        source: io::Error::other(e),
    })?;
    let path = dir.join(RECORD_FILE);
    let temp = dir.join(format!("{RECORD_FILE}.part"));
    let context = || format!("écriture de {}", path.display());
    fs::write(&temp, &bytes).map_err(io_error(context()))?;
    files::set_mtime_and_sync(&temp, None).map_err(io_error(context()))?;
    fs::rename(&temp, &path).map_err(io_error(context()))?;
    files::sync_dir(dir);
    Ok(())
}

fn unique_dir(game_dir: &Path, name: &str) -> Result<PathBuf, RestoreError> {
    fs::create_dir_all(game_dir).map_err(io_error(format!("création de {}", game_dir.display())))?;
    for attempt in 0..100 {
        let candidate = if attempt == 0 {
            game_dir.join(name)
        } else {
            game_dir.join(format!("{name}-{attempt}"))
        };
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(io_error(format!("création de {}", candidate.display()))(error)),
        }
    }
    Err(RestoreError::Io {
        context: format!("création d'une copie de sécurité dans {}", game_dir.display()),
        source: io::Error::from(io::ErrorKind::AlreadyExists),
    })
}

pub(crate) fn read(dir: &Path) -> Option<Record> {
    let bytes = fs::read(dir.join(RECORD_FILE)).ok()?;
    serde_json::from_slice::<Record>(&bytes)
        .ok()
        .filter(|r| r.format <= RECORD_FORMAT)
}

pub(crate) fn info(dir: &Path, record: &Record) -> SafetyCopy {
    SafetyCopy {
        dir: dir.to_path_buf(),
        game: record.game.clone(),
        game_name: record.game_name.clone(),
        created_at_ms: record.created_at_ms,
        cause: record.cause.clone(),
        finished: record.finished,
        saved_files: record.saved.len(),
        created_files: record.created.len(),
    }
}

fn game_dirs(state: &LocalState) -> impl Iterator<Item = fs::DirEntry> {
    [state.safety_root(), state.kept_root()]
        .into_iter()
        .filter_map(|root| fs::read_dir(root).ok())
        .flat_map(|games| games.flatten())
}

pub(crate) fn all(state: &LocalState) -> Vec<(PathBuf, Record)> {
    let mut found = Vec::new();
    for game in game_dirs(state) {
        let Ok(copies) = fs::read_dir(game.path()) else {
            continue;
        };
        for copy in copies.flatten() {
            let dir = copy.path();
            if let Some(record) = read(&dir) {
                found.push((dir, record));
            }
        }
    }
    found.sort_by(|a, b| (a.1.created_at_ms, &a.0).cmp(&(b.1.created_at_ms, &b.0)));
    found
}

pub(crate) fn latest(state: &LocalState, game: &GameKey) -> Option<(PathBuf, Record)> {
    all(state).into_iter().rev().find(|(_, record)| &record.game == game)
}

pub(crate) fn purge(state: &LocalState, retention: Duration) -> usize {
    purge_at(state, retention, UnixMillis::now())
}

/// Une copie sans `record.json` vient d'une opération interrompue avant toute écriture : sa date de dossier fait foi.
/// Une copie de mise de côté n'expire qu'à l'heure du serveur aussi, inconnue après un changement de serveur.
pub(crate) fn purge_at(state: &LocalState, retention: Duration, now: UnixMillis) -> usize {
    if now < PLAUSIBLE_SINCE {
        return 0;
    }
    let retention = super::millis(retention);
    let limit = now.0.saturating_sub(retention);
    let aside_now = state.server_time().ok().flatten().map(|server| server.min(now));
    let mut removed = 0;
    for game in game_dirs(state) {
        let game_dir = game.path();
        let Ok(copies) = fs::read_dir(&game_dir) else {
            continue;
        };
        for copy in copies.flatten() {
            let dir = copy.path();
            let expired = match read(&dir) {
                Some(mut record) if record.created_at_ms < PLAUSIBLE_SINCE => {
                    restamp(&mut record, now);
                    let _ = write_record(&dir, &record);
                    false
                }
                Some(record) => match record.cause {
                    SafetyCause::SetAside {
                        until_ms, taken: false, ..
                    } => aside_now.is_some_and(|aside_now| until_ms < aside_now.0),
                    _ => record.created_at_ms.0 < limit,
                },
                None => copy
                    .metadata()
                    .and_then(|m| m.modified())
                    .map(UnixMillis::from_system_time)
                    .is_ok_and(|modified| modified >= PLAUSIBLE_SINCE && modified.0 < limit),
            };
            if expired && fs::remove_dir_all(&dir).is_ok() {
                removed += 1;
            }
        }
        let _ = fs::remove_dir(&game_dir);
    }
    removed
}

fn restamp(record: &mut Record, now: UnixMillis) {
    if let SafetyCause::SetAside { until_ms, .. } = &mut record.cause {
        *until_ms = until_ms.saturating_add(now.0.saturating_sub(record.created_at_ms.0));
    }
    record.created_at_ms = now;
}

/// Après « Reprendre », la copie suit la règle des 30 jours.
pub(crate) fn mark_taken(dir: &Path) -> Result<(), RestoreError> {
    let Some(mut record) = read(dir) else {
        return Ok(());
    };
    if let SafetyCause::SetAside { taken, .. } = &mut record.cause {
        *taken = true;
        write_record(dir, &record)?;
    }
    Ok(())
}

pub fn aside_entries(dir: &Path) -> Option<Vec<(Entry, PathBuf)>> {
    let record = read(dir)?;
    if !matches!(record.cause, SafetyCause::SetAside { .. }) {
        return None;
    }
    Some(
        record
            .saved
            .iter()
            .map(|saved| {
                (
                    Entry {
                        path: saved.logical.clone(),
                        sha256: saved.sha256,
                        size: saved.size,
                        mtime_ms: UnixMillis(saved.mtime_ns.div_euclid(1_000_000)),
                    },
                    dir.join(&saved.stored),
                )
            })
            .collect(),
    )
}

/// Seulement une copie de mise de côté : « Ne plus les garder » n'efface jamais une autre copie de sécurité.
pub fn forget_copy(dir: &Path) -> std::io::Result<bool> {
    match read(dir) {
        Some(record) if matches!(record.cause, SafetyCause::SetAside { .. }) => fs::remove_dir_all(dir).map(|()| true),
        _ => Ok(false),
    }
}

pub(crate) fn stamp(time: UnixMillis) -> String {
    let millis = time.0.rem_euclid(1000);
    let seconds = time.0.div_euclid(1000);
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}_{:02}-{:02}-{:02}-{millis:03}",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}

/// Algorithme de Howard Hinnant (calendrier grégorien proleptique).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn io_error(context: String) -> impl FnOnce(io::Error) -> RestoreError {
    move |source| RestoreError::Io { context, source }
}
