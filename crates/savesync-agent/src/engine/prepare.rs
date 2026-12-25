use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use savesync_core::snapshot::{Entry, sort_entries, validate_entries};
use savesync_core::{Sha256, Sha256Hasher, SnapshotReason, UnixMillis};

use super::EngineError;
use crate::detect::DetectedGame;
use crate::state::{BlobSource, LocalState, PreparedVersion, remove_staging};

#[derive(Debug, Clone)]
pub struct PrepareOptions {
    pub attempts: u32,
    pub retry_delay: Duration,
    /// Un fichier modifié il y a moins longtemps pourrait encore changer sans que sa date bouge : pas de cache.
    pub racy_window: Duration,
}

impl Default for PrepareOptions {
    fn default() -> Self {
        Self {
            attempts: 4,
            retry_delay: Duration::from_millis(750),
            racy_window: Duration::from_secs(2),
        }
    }
}

#[derive(Debug)]
pub enum Preparation {
    Unchanged,
    Ready(PreparedVersion),
}

pub(crate) type CopyHook<'a> = &'a (dyn Fn(&Path, u32) + Sync);

pub(crate) fn no_hook(_: &Path, _: u32) {}

#[derive(Debug)]
pub(crate) struct Copied {
    pub temp: PathBuf,
    pub hash: Sha256,
    pub size: u64,
    pub modified: SystemTime,
}

/// Tout ce que le serveur n'a pas déjà est figé : une version en file reste complète si le jeu réécrit ses saves.
pub(crate) fn prepare(
    state: &LocalState,
    game: &DetectedGame,
    reason: SnapshotReason,
    options: &PrepareOptions,
    hook: CopyHook<'_>,
) -> Result<Preparation, EngineError> {
    let head = state.head(&game.key)?;
    let baseline = match state.queued_for(&game.key)?.pop() {
        Some(queued) => queued.version.entries,
        None => head.as_ref().map(|h| h.entries.clone()).unwrap_or_default(),
    };
    let on_server: BTreeSet<Sha256> = head.iter().flat_map(|h| h.entries.iter().map(|e| e.sha256)).collect();

    let staging = state.staging_root().join(uuid::Uuid::new_v4().to_string());
    let result = collect(state, game, options, hook, &staging, &on_server);
    let (mut entries, sources) = match result {
        Ok(found) => found,
        Err(error) => {
            remove_staging(&staging);
            return Err(error);
        }
    };
    if let Some(head) = &head {
        game.classes.carry(&mut entries, |_| true, &head.entries);
    }
    let unchanged = if reason == SnapshotReason::Manual {
        same_content(&entries, &baseline)
    } else if game.classes.same_saves(&entries, &baseline) {
        game.steam_cloud || !device_local_due(state, game, &entries, &baseline)?
    } else {
        false
    };
    if unchanged {
        remove_staging(&staging);
        return Ok(Preparation::Unchanged);
    }
    Ok(Preparation::Ready(PreparedVersion {
        game: game.key.clone(),
        game_name: game.name.clone(),
        reason,
        captured_at_ms: UnixMillis::now(),
        staging,
        entries,
        sources,
    }))
}

const DEVICE_LOCAL_EVERY: Duration = Duration::from_secs(24 * 3600);

/// Un réglage propre à l'appareil, seul changé, part au plus une fois par jour, et seulement si rien n'attend en file.
fn device_local_due(
    state: &LocalState,
    game: &DetectedGame,
    entries: &[Entry],
    baseline: &[Entry],
) -> Result<bool, EngineError> {
    if !game.classes.device_local_news(entries, baseline) || !state.queued_for(&game.key)?.is_empty() {
        return Ok(false);
    }
    let key = format!("sync.device_local_sent.{}", game.key);
    let now = UnixMillis::now();
    let last = state.setting(&key)?.and_then(|v| v.parse::<i64>().ok());
    let every = DEVICE_LOCAL_EVERY.as_millis() as i64;
    if last.is_some_and(|last| (0..every).contains(&(now.0 - last))) {
        return Ok(false);
    }
    state.set_setting(&key, &now.0.to_string())?;
    Ok(true)
}

pub(crate) fn collect(
    state: &LocalState,
    game: &DetectedGame,
    options: &PrepareOptions,
    hook: CopyHook<'_>,
    staging: &Path,
    on_server: &BTreeSet<Sha256>,
) -> Result<(Vec<Entry>, Vec<BlobSource>), EngineError> {
    let mut entries = Vec::with_capacity(game.files.len());
    let mut sources = Vec::new();
    let mut staged = BTreeSet::new();
    for file in &game.files {
        let metadata = match fs::metadata(&file.path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(EngineError::io(format!("lecture de {}", file.path.display()))(error)),
        };
        let modified = metadata
            .modified()
            .map_err(EngineError::io(format!("date de {}", file.path.display())))?;
        let cached = state.cached_hash(&file.path, metadata.len(), modified)?;
        if let Some(hash) = cached
            && on_server.contains(&hash)
            && file.path.to_str().is_some()
        {
            entries.push(Entry {
                path: file.logical.clone(),
                sha256: hash,
                size: metadata.len(),
                mtime_ms: UnixMillis::from_system_time(modified),
            });
            sources.push(BlobSource {
                sha256: hash,
                size: metadata.len(),
                path: file.path.clone(),
                logical: Some(file.logical.clone()),
            });
            continue;
        }
        let copied = match copy_verified(&file.path, staging, options, hook) {
            Err(EngineError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => continue,
            other => other?,
        };
        if !is_racy(copied.modified, options.racy_window) {
            state.store_hash(&file.path, copied.size, copied.modified, &copied.hash)?;
        }
        if staged.insert(copied.hash) {
            let target = staging.join(copied.hash.to_hex());
            fs::rename(&copied.temp, &target)
                .map_err(EngineError::io(format!("préparation de {}", file.path.display())))?;
        } else {
            let _ = fs::remove_file(&copied.temp);
        }
        sources.push(BlobSource {
            sha256: copied.hash,
            size: copied.size,
            path: file.path.clone(),
            logical: Some(file.logical.clone()),
        });
        entries.push(Entry {
            path: file.logical.clone(),
            sha256: copied.hash,
            size: copied.size,
            mtime_ms: UnixMillis::from_system_time(copied.modified),
        });
    }
    sort_entries(&mut entries);
    validate_entries(&entries).map_err(|e| EngineError::InvalidSaves(e.to_string()))?;
    Ok((entries, sources))
}

pub(crate) fn is_racy(modified: SystemTime, window: Duration) -> bool {
    SystemTime::now()
        .duration_since(modified)
        .map_or(true, |age| age < window)
}

/// Seuls les contenus comptent : un jeu qui réécrit des saves identiques ne crée pas de version.
pub(crate) fn same_content(a: &[Entry], b: &[Entry]) -> bool {
    let key = |entries: &[Entry]| -> BTreeSet<(String, Sha256)> {
        entries.iter().map(|e| (e.path.as_str().to_owned(), e.sha256)).collect()
    };
    a.len() == b.len() && key(a) == key(b)
}

pub(crate) fn copy_verified(
    source: &Path,
    staging: &Path,
    options: &PrepareOptions,
    hook: CopyHook<'_>,
) -> Result<Copied, EngineError> {
    fs::create_dir_all(staging).map_err(EngineError::io(format!("création de {}", staging.display())))?;
    let context = || format!("copie de {}", source.display());
    for attempt in 1..=options.attempts.max(1) {
        let before = fs::metadata(source).map_err(EngineError::io(context()))?;
        let before_modified = before.modified().map_err(EngineError::io(context()))?;
        let temp = staging.join(temp_name());
        let copied = copy_and_hash(source, &temp);
        hook(source, attempt);
        let (hash, size) = match copied {
            Ok(done) => done,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let _ = fs::remove_file(&temp);
                return Err(EngineError::io(context())(error));
            }
            Err(_) if attempt < options.attempts => {
                let _ = fs::remove_file(&temp);
                std::thread::sleep(options.retry_delay);
                continue;
            }
            Err(error) => {
                let _ = fs::remove_file(&temp);
                return Err(EngineError::io(context())(error));
            }
        };
        let after = fs::metadata(source).map_err(EngineError::io(context()))?;
        let unchanged =
            size == before.len() && after.len() == before.len() && after.modified().ok() == Some(before_modified);
        if unchanged {
            return Ok(Copied {
                temp,
                hash,
                size,
                modified: before_modified,
            });
        }
        let _ = fs::remove_file(&temp);
        if attempt < options.attempts {
            std::thread::sleep(options.retry_delay);
        }
    }
    Err(EngineError::FileBusy(source.to_path_buf()))
}

pub(crate) fn copy_and_hash(source: &Path, dest: &Path) -> io::Result<(Sha256, u64)> {
    let mut input = File::open(source)?;
    let mut output = File::create(dest)?;
    let mut hasher = Sha256Hasher::new();
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        let read = match input.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        hasher.update(&buffer[..read]);
        output.write_all(&buffer[..read])?;
    }
    output.sync_all()?;
    let size = hasher.bytes_hashed();
    Ok((hasher.finalize(), size))
}

fn temp_name() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("copie-{}.part", NEXT.fetch_add(1, Ordering::Relaxed))
}

#[cfg(test)]
mod tests;
