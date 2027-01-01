use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, params};
use savesync_core::ids::{DeviceId, ServerId};
use savesync_core::pairing::CertFingerprint;
use savesync_core::snapshot::Entry;
use savesync_core::{GameKey, LogicalPath, Sha256, SnapshotId, SnapshotReason, UnixMillis, UploadId};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::detect::Host;

mod aside;
mod known;
mod launch;
mod secret;
mod shared;

pub use aside::{AsideKind, FIRST_LINK_WAIT, FirstLinkChoice, SetAside};
pub use launch::{LaunchOptionRow, LaunchSession, OptionState, PendingPull, SessionKind};
pub use secret::{TokenLocation, TokenStore};

pub const DB_FILE: &str = "state.sqlite";
pub const STAGING_DIR: &str = "staging";
pub const LOCKS_DIR: &str = "locks";
/// Un processus lancé au même moment hérite un instant du verrou et le garde après sa libération.
pub const BRIEF_LOCK_WAIT: Duration = Duration::from_secs(1);
pub const SAFETY_DIR: &str = "safety";
/// À part des copies de sécurité : une version plus ancienne de l'app les purgerait au bout de 30 jours.
pub const KEPT_DIR: &str = "kept";
const SCHEMA_VERSION: i64 = 1;
const HASH_CACHE_TTL: Duration = Duration::from_secs(90 * 24 * 3600);
/// Un autre processus peut être en train de préparer : seul un dossier ancien est orphelin.
const ORPHAN_STAGING_AGE: Duration = Duration::from_secs(3600);
/// Le serveur abandonne une session après 24 h sans activité.
const PENDING_UPLOAD_TTL: Duration = Duration::from_secs(2 * 24 * 3600);

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS settings (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS hash_cache (
    path BLOB PRIMARY KEY,
    size INTEGER NOT NULL,
    mtime_ns INTEGER NOT NULL,
    sha256 TEXT NOT NULL,
    used_at_ms INTEGER NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS heads (
    game TEXT PRIMARY KEY,
    snapshot_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    entries TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS queue (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    game TEXT NOT NULL,
    game_name TEXT NOT NULL,
    reason TEXT NOT NULL,
    captured_at_ms INTEGER NOT NULL,
    staging TEXT NOT NULL,
    entries TEXT NOT NULL,
    sources TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    last_error TEXT,
    created_at_ms INTEGER NOT NULL
) STRICT;
CREATE INDEX IF NOT EXISTS queue_game ON queue (game, id);
CREATE TABLE IF NOT EXISTS retrievals (
    game TEXT PRIMARY KEY,
    snapshot_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    device_name TEXT,
    at_ms INTEGER NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS uploads (
    sha256 TEXT PRIMARY KEY,
    upload_id TEXT NOT NULL,
    size INTEGER NOT NULL,
    position INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS examinations (
    game TEXT PRIMARY KEY,
    data TEXT NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS asides (
    game TEXT PRIMARY KEY,
    data TEXT NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS known_locations (
    game TEXT PRIMARY KEY,
    data TEXT NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS shared_locations (
    game TEXT PRIMARY KEY,
    data TEXT NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS presence (
    game TEXT PRIMARY KEY,
    data TEXT NOT NULL
) STRICT;
CREATE TABLE IF NOT EXISTS launch_options (
    account INTEGER NOT NULL,
    appid INTEGER NOT NULL,
    original TEXT NOT NULL,
    ours TEXT NOT NULL,
    state TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (account, appid)
) STRICT;
CREATE TABLE IF NOT EXISTS pending_pulls (
    game TEXT PRIMARY KEY,
    snapshot_id TEXT NOT NULL,
    seq INTEGER NOT NULL,
    reason TEXT NOT NULL,
    since_ms INTEGER NOT NULL,
    attempts INTEGER NOT NULL
) STRICT;
";

const LINK_KEY: &str = "server_link";
const AUTO_RETRIEVE_KEY: &str = "sync.auto_retrieve";
const PREFILL_KEY: &str = "sync.prefill";
const INSTALLED_KEY: &str = "sync.installed";
const SERVER_TIME_KEY: &str = "sync.server_time";

#[derive(Debug, Error)]
pub enum StateError {
    #[error("base locale : {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("{context} : {source}")]
    Io {
        context: String,
        #[source]
        source: io::Error,
    },
    #[error("base locale abîmée : {0}")]
    Corrupt(String),
    #[error("base locale créée par une version plus récente de SaveSync (schéma {0})")]
    TooNew(i64),
}

impl StateError {
    pub(crate) fn io(context: impl Into<String>) -> impl FnOnce(io::Error) -> Self {
        let context = context.into();
        move |source| Self::Io { context, source }
    }
}

pub fn default_data_dir(host: &Host) -> PathBuf {
    match host {
        Host::Windows(dirs) => dirs.local_app_data.join("SaveSync"),
        Host::Linux(dirs) => dirs.xdg_data.join("savesync"),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerLink {
    pub url: String,
    pub fingerprint: CertFingerprint,
    pub server_id: ServerId,
    pub server_name: String,
    pub device_id: DeviceId,
    pub device_name: String,
    pub linked_at_ms: UnixMillis,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownHead {
    pub snapshot_id: SnapshotId,
    pub seq: u64,
    pub entries: Vec<Entry>,
    pub updated_at_ms: UnixMillis,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Retrieval {
    pub snapshot_id: SnapshotId,
    pub seq: u64,
    pub device_name: Option<String>,
    pub at_ms: UnixMillis,
}

/// Envoi par morceaux en cours : `position` est la dernière confirmée par le serveur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PendingUpload {
    pub id: UploadId,
    pub size: u64,
    pub position: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobSource {
    pub sha256: Sha256,
    pub size: u64,
    pub path: PathBuf,
    /// Absent des versions mises en file par une app plus ancienne.
    #[serde(default)]
    pub logical: Option<LogicalPath>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedVersion {
    pub game: GameKey,
    pub game_name: String,
    pub reason: SnapshotReason,
    pub captured_at_ms: UnixMillis,
    pub staging: PathBuf,
    pub entries: Vec<Entry>,
    pub sources: Vec<BlobSource>,
}

impl PreparedVersion {
    pub fn staged_path(&self, hash: &Sha256) -> PathBuf {
        self.staging.join(hash.to_hex())
    }

    pub fn has_source(&self, hash: &Sha256) -> bool {
        self.sources.iter().any(|s| s.sha256 == *hash) || self.staged_path(hash).is_file()
    }

    /// Fichier trouvé sur cet appareil, et non repris d'une version précédente qui aurait le même contenu ailleurs.
    pub fn owns(&self, entry: &Entry) -> bool {
        if self.sources.is_empty() || self.sources.iter().any(|s| s.logical.is_none()) {
            return self.has_source(&entry.sha256);
        }
        self.sources
            .iter()
            .any(|s| s.sha256 == entry.sha256 && s.logical.as_ref() == Some(&entry.path))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedVersion {
    pub id: i64,
    pub version: PreparedVersion,
    pub attempts: u32,
    pub last_error: Option<String>,
}

#[derive(Debug)]
pub struct LocalState {
    dir: PathBuf,
    conn: Mutex<Connection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FreshFile {
    pub entry: Entry,
    /// Où il a été posé sur cet appareil.
    pub path: PathBuf,
}

impl LocalState {
    pub fn open(dir: &Path) -> Result<Self, StateError> {
        fs::create_dir_all(dir).map_err(StateError::io(format!("création de {}", dir.display())))?;
        let conn = Connection::open(dir.join(DB_FILE))?;
        conn.busy_timeout(Duration::from_secs(10))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version > SCHEMA_VERSION {
            return Err(StateError::TooNew(version));
        }
        conn.execute_batch(SCHEMA)?;
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        aside::migrate_examinations(&conn)?;
        conn.execute("DELETE FROM settings WHERE key = 'sync.installed_at'", [])?;
        let expired = UnixMillis::now().0 - HASH_CACHE_TTL.as_millis() as i64;
        conn.execute("DELETE FROM hash_cache WHERE used_at_ms < ?1", [expired])?;
        let stale = UnixMillis::now().0 - PENDING_UPLOAD_TTL.as_millis() as i64;
        conn.execute("DELETE FROM uploads WHERE updated_at_ms < ?1", [stale])?;
        let state = Self {
            dir: dir.to_path_buf(),
            conn: Mutex::new(conn),
        };
        state.remove_orphan_staging(ORPHAN_STAGING_AGE)?;
        Ok(state)
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn staging_root(&self) -> PathBuf {
        self.dir.join(STAGING_DIR)
    }

    fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn server_link(&self) -> Result<Option<ServerLink>, StateError> {
        let text: Option<String> = self
            .conn()
            .query_row("SELECT value FROM settings WHERE key = ?1", [LINK_KEY], |row| {
                row.get(0)
            })
            .optional()?;
        text.map(|text| serde_json::from_str(&text).map_err(|e| StateError::Corrupt(e.to_string())))
            .transpose()
    }

    /// Relier un autre serveur oublie les versions connues de l'ancien : leurs identifiants n'y existent pas.
    pub fn set_server_link(&self, link: &ServerLink) -> Result<(), StateError> {
        let previous = self.server_link()?;
        let json = to_json(link)?;
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        if previous.is_some_and(|p| p.server_id != link.server_id) {
            tx.execute("DELETE FROM heads", [])?;
            tx.execute("DELETE FROM retrievals", [])?;
            tx.execute("DELETE FROM uploads", [])?;
            tx.execute("DELETE FROM known_locations", [])?;
            tx.execute("DELETE FROM shared_locations", [])?;
            tx.execute("DELETE FROM presence", [])?;
            tx.execute("DELETE FROM pending_pulls", [])?;
            aside::keep_copies(&tx)?;
            aside::forget_first_link(&tx)?;
        }
        tx.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![LINK_KEY, json],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn clear_server_link(&self) -> Result<(), StateError> {
        self.conn().execute("DELETE FROM settings WHERE key = ?1", [LINK_KEY])?;
        Ok(())
    }

    /// Les versions en file restent : ce sont des sauvegardes, elles partiront vers le prochain serveur relié.
    pub fn forget_server(&self) -> Result<(), StateError> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute("DELETE FROM settings WHERE key = ?1", [LINK_KEY])?;
        tx.execute("DELETE FROM heads", [])?;
        tx.execute("DELETE FROM retrievals", [])?;
        tx.execute("DELETE FROM uploads", [])?;
        tx.execute("DELETE FROM known_locations", [])?;
        tx.execute("DELETE FROM shared_locations", [])?;
        tx.execute("DELETE FROM presence", [])?;
        tx.execute("DELETE FROM pending_pulls", [])?;
        aside::keep_copies(&tx)?;
        aside::forget_first_link(&tx)?;
        tx.commit()?;
        Ok(())
    }

    pub fn pending_upload(&self, hash: &Sha256) -> Result<Option<PendingUpload>, StateError> {
        let row: Option<(String, i64, i64)> = self
            .conn()
            .query_row(
                "SELECT upload_id, size, position FROM uploads WHERE sha256 = ?1",
                [hash.to_hex()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?;
        row.map(|(id, size, position)| {
            Ok(PendingUpload {
                id: id.parse().map_err(|_| StateError::Corrupt(format!("envoi {id}")))?,
                size: u64::try_from(size).unwrap_or_default(),
                position: u64::try_from(position).unwrap_or_default(),
            })
        })
        .transpose()
    }

    pub fn save_pending_upload(&self, hash: &Sha256, upload: &PendingUpload) -> Result<(), StateError> {
        self.conn().execute(
            "INSERT INTO uploads (sha256, upload_id, size, position, updated_at_ms) VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT (sha256) DO UPDATE SET upload_id = excluded.upload_id, size = excluded.size, \
             position = excluded.position, updated_at_ms = excluded.updated_at_ms",
            params![
                hash.to_hex(),
                upload.id.to_string(),
                to_i64(upload.size),
                to_i64(upload.position),
                UnixMillis::now().0
            ],
        )?;
        Ok(())
    }

    pub fn forget_pending_upload(&self, hash: &Sha256) -> Result<(), StateError> {
        self.conn()
            .execute("DELETE FROM uploads WHERE sha256 = ?1", [hash.to_hex()])?;
        Ok(())
    }

    pub fn safety_root(&self) -> PathBuf {
        self.dir.join(SAFETY_DIR)
    }

    pub fn kept_root(&self) -> PathBuf {
        self.dir.join(KEPT_DIR)
    }

    /// Comme `try_lock_game`, en réessayant jusqu'à `wait`.
    pub async fn lock_game_within(&self, game: &GameKey, wait: Duration) -> Result<Option<GameLock>, StateError> {
        let deadline = std::time::Instant::now() + wait;
        loop {
            if let Some(lock) = self.try_lock_game(game)? {
                return Ok(Some(lock));
            }
            if std::time::Instant::now() >= deadline {
                return Ok(None);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// Verrou partagé entre processus (sauvegarde, restauration, surveillance) : `None` si un autre le tient.
    pub fn try_lock_game(&self, game: &GameKey) -> Result<Option<GameLock>, StateError> {
        let dir = self.dir.join(LOCKS_DIR);
        fs::create_dir_all(&dir).map_err(StateError::io(format!("création de {}", dir.display())))?;
        let path = dir.join(format!("{}.lock", game_dir_name(game)));
        let file = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(StateError::io(format!("ouverture de {}", path.display())))?;
        match file.try_lock() {
            Ok(()) => Ok(Some(GameLock { _file: file })),
            Err(fs::TryLockError::WouldBlock) => Ok(None),
            Err(fs::TryLockError::Error(error)) => {
                Err(StateError::io(format!("verrouillage de {}", path.display()))(error))
            }
        }
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>, StateError> {
        Ok(self
            .conn()
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| row.get(0))
            .optional()?)
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), StateError> {
        self.conn().execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn remove_setting(&self, key: &str) -> Result<(), StateError> {
        self.conn().execute("DELETE FROM settings WHERE key = ?1", [key])?;
        Ok(())
    }

    pub fn settings_with_prefix(&self, prefix: &str) -> Result<Vec<(String, String)>, StateError> {
        let conn = self.conn();
        let mut statement =
            conn.prepare("SELECT key, value FROM settings WHERE substr(key, 1, ?2) = ?1 ORDER BY key")?;
        let rows = statement.query_map(
            params![prefix, i64::try_from(prefix.chars().count()).unwrap_or(i64::MAX)],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn auto_retrieve(&self) -> Result<bool, StateError> {
        Ok(self.setting(AUTO_RETRIEVE_KEY)?.as_deref() != Some("false"))
    }

    pub fn set_auto_retrieve(&self, enabled: bool) -> Result<(), StateError> {
        self.set_setting(AUTO_RETRIEVE_KEY, if enabled { "true" } else { "false" })
    }

    /// Désactivé tant que les essais sur appareil (versions de Proton, carte SD) n'ont pas été faits.
    pub fn prefill(&self) -> Result<bool, StateError> {
        Ok(self.setting(PREFILL_KEY)?.as_deref() == Some("true"))
    }

    pub fn set_prefill(&self, enabled: bool) -> Result<(), StateError> {
        self.set_setting(PREFILL_KEY, if enabled { "true" } else { "false" })
    }

    /// Partie mise en place sur une installation neuve : ses fichiers `Save`, jusqu'au premier envoi ou à la
    /// récupération qui suit.
    pub fn fresh(&self, game: &GameKey) -> Result<Option<Vec<FreshFile>>, StateError> {
        match self.setting(&fresh_key(game))? {
            Some(text) if !text.is_empty() => serde_json::from_str(&text)
                .map(Some)
                .map_err(|e| StateError::Corrupt(e.to_string())),
            _ => Ok(None),
        }
    }

    pub fn set_fresh(&self, game: &GameKey, saves: &[FreshFile]) -> Result<(), StateError> {
        self.set_setting(&fresh_key(game), &to_json(&saves)?)
    }

    pub fn clear_fresh(&self, game: &GameKey) -> Result<(), StateError> {
        self.conn()
            .execute("DELETE FROM settings WHERE key = ?1", [fresh_key(game)])?;
        Ok(())
    }

    /// `None` tant qu'aucun scan n'a été noté : sans point de comparaison, aucun jeu n'est « réapparu ».
    pub fn installed_games(&self) -> Result<Option<BTreeSet<GameKey>>, StateError> {
        let Some(text) = self.setting(INSTALLED_KEY)? else {
            return Ok(None);
        };
        let keys: Vec<String> = serde_json::from_str(&text).map_err(|e| StateError::Corrupt(e.to_string()))?;
        Ok(Some(keys.iter().filter_map(|k| k.parse().ok()).collect()))
    }

    pub fn set_installed_games(&self, games: &BTreeSet<GameKey>) -> Result<(), StateError> {
        let keys: Vec<String> = games.iter().map(ToString::to_string).collect();
        self.set_setting(INSTALLED_KEY, &to_json(&keys)?)
    }

    pub fn record_retrieval(&self, game: &GameKey, retrieval: &Retrieval) -> Result<(), StateError> {
        self.conn().execute(
            "INSERT INTO retrievals (game, snapshot_id, seq, device_name, at_ms) VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT (game) DO UPDATE SET snapshot_id = excluded.snapshot_id, seq = excluded.seq, \
             device_name = excluded.device_name, at_ms = excluded.at_ms",
            params![
                game.to_string(),
                retrieval.snapshot_id.to_string(),
                to_i64(retrieval.seq),
                retrieval.device_name,
                retrieval.at_ms.0
            ],
        )?;
        Ok(())
    }

    pub fn last_retrieval(&self, game: &GameKey) -> Result<Option<Retrieval>, StateError> {
        let row: Option<(String, i64, Option<String>, i64)> = self
            .conn()
            .query_row(
                "SELECT snapshot_id, seq, device_name, at_ms FROM retrievals WHERE game = ?1",
                [game.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        row.map(|(id, seq, device_name, at)| {
            Ok(Retrieval {
                snapshot_id: id.parse().map_err(|_| StateError::Corrupt(format!("version {id}")))?,
                seq: u64::try_from(seq).unwrap_or_default(),
                device_name,
                at_ms: UnixMillis(at),
            })
        })
        .transpose()
    }

    pub fn cached_hash(&self, path: &Path, size: u64, mtime: SystemTime) -> Result<Option<Sha256>, StateError> {
        let conn = self.conn();
        let key = path.as_os_str().as_encoded_bytes();
        let found: Option<String> = conn
            .query_row(
                "SELECT sha256 FROM hash_cache WHERE path = ?1 AND size = ?2 AND mtime_ns = ?3",
                params![key, to_i64(size), mtime_ns(mtime)],
                |row| row.get(0),
            )
            .optional()?;
        let Some(text) = found else {
            return Ok(None);
        };
        conn.execute(
            "UPDATE hash_cache SET used_at_ms = ?1 WHERE path = ?2",
            params![UnixMillis::now().0, key],
        )?;
        text.parse()
            .map(Some)
            .map_err(|e| StateError::Corrupt(format!("empreinte en cache : {e}")))
    }

    pub fn store_hash(&self, path: &Path, size: u64, mtime: SystemTime, hash: &Sha256) -> Result<(), StateError> {
        self.conn().execute(
            "INSERT INTO hash_cache (path, size, mtime_ns, sha256, used_at_ms) VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT (path) DO UPDATE SET size = excluded.size, mtime_ns = excluded.mtime_ns, \
             sha256 = excluded.sha256, used_at_ms = excluded.used_at_ms",
            params![
                path.as_os_str().as_encoded_bytes(),
                to_i64(size),
                mtime_ns(mtime),
                hash.to_hex(),
                UnixMillis::now().0
            ],
        )?;
        Ok(())
    }

    pub fn head(&self, game: &GameKey) -> Result<Option<KnownHead>, StateError> {
        let row: Option<(String, i64, String, i64)> = self
            .conn()
            .query_row(
                "SELECT snapshot_id, seq, entries, updated_at_ms FROM heads WHERE game = ?1",
                [game.to_string()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .optional()?;
        row.map(|(id, seq, entries, updated)| {
            Ok(KnownHead {
                snapshot_id: id.parse().map_err(|_| StateError::Corrupt(format!("version {id}")))?,
                seq: u64::try_from(seq).unwrap_or_default(),
                entries: serde_json::from_str(&entries).map_err(|e| StateError::Corrupt(e.to_string()))?,
                updated_at_ms: UnixMillis(updated),
            })
        })
        .transpose()
    }

    pub fn set_head(&self, game: &GameKey, head: &KnownHead) -> Result<(), StateError> {
        let entries = to_json(&head.entries)?;
        self.conn().execute(
            "INSERT INTO heads (game, snapshot_id, seq, entries, updated_at_ms) VALUES (?1, ?2, ?3, ?4, ?5) \
             ON CONFLICT (game) DO UPDATE SET snapshot_id = excluded.snapshot_id, seq = excluded.seq, \
             entries = excluded.entries, updated_at_ms = excluded.updated_at_ms",
            params![
                game.to_string(),
                head.snapshot_id.to_string(),
                to_i64(head.seq),
                entries,
                head.updated_at_ms.0
            ],
        )?;
        // Nouvelle base : l'attente et l'explication d'un lancement sans la dernière partie n'ont plus d'objet.
        self.conn().execute(
            "DELETE FROM settings WHERE key IN (?1, ?2)",
            [format!("sync.played_here.{game}"), launch::session_key(game)],
        )?;
        self.conn()
            .execute("DELETE FROM pending_pulls WHERE game = ?1", [game.to_string()])?;
        // Un emplacement tout juste suivi ne se compare qu'à la dernière version : l'examen reste à faire.
        self.update_shared(game, |shared| shared.recheck |= !shared.unfollowed.joining.is_empty())
    }

    pub fn forget_head(&self, game: &GameKey) -> Result<(), StateError> {
        self.conn()
            .execute("DELETE FROM heads WHERE game = ?1", [game.to_string()])?;
        Ok(())
    }

    pub fn enqueue(&self, version: &PreparedVersion) -> Result<i64, StateError> {
        let conn = self.conn();
        conn.execute(
            "INSERT INTO queue (game, game_name, reason, captured_at_ms, staging, entries, sources, created_at_ms) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                version.game.to_string(),
                version.game_name,
                reason_text(version.reason),
                version.captured_at_ms.0,
                version.staging.to_string_lossy(),
                to_json(&version.entries)?,
                to_json(&version.sources)?,
                UnixMillis::now().0
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    pub fn queued(&self) -> Result<Vec<QueuedVersion>, StateError> {
        self.query_queue("SELECT * FROM queue ORDER BY id", [])
    }

    pub fn queued_for(&self, game: &GameKey) -> Result<Vec<QueuedVersion>, StateError> {
        self.query_queue("SELECT * FROM queue WHERE game = ?1 ORDER BY id", [game.to_string()])
    }

    pub fn queue_len(&self) -> Result<usize, StateError> {
        let count: i64 = self
            .conn()
            .query_row("SELECT COUNT(*) FROM queue", [], |row| row.get(0))?;
        Ok(usize::try_from(count).unwrap_or_default())
    }

    fn query_queue(&self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<QueuedVersion>, StateError> {
        let conn = self.conn();
        let mut statement = conn.prepare(sql)?;
        let rows = statement.query_map(params, |row| {
            Ok((
                row.get::<_, i64>("id")?,
                row.get::<_, String>("game")?,
                row.get::<_, String>("game_name")?,
                row.get::<_, String>("reason")?,
                row.get::<_, i64>("captured_at_ms")?,
                row.get::<_, String>("staging")?,
                row.get::<_, String>("entries")?,
                row.get::<_, String>("sources")?,
                row.get::<_, i64>("attempts")?,
                row.get::<_, Option<String>>("last_error")?,
            ))
        })?;
        let mut queued = Vec::new();
        for row in rows {
            let (id, game, game_name, reason, captured, staging, entries, sources, attempts, last_error) = row?;
            let corrupt = |what: &str| StateError::Corrupt(format!("file d'attente n° {id} : {what}"));
            queued.push(QueuedVersion {
                id,
                version: PreparedVersion {
                    game: game.parse().map_err(|_| corrupt("clé de jeu"))?,
                    game_name,
                    reason: serde_json::from_value(serde_json::Value::String(reason)).map_err(|_| corrupt("motif"))?,
                    captured_at_ms: UnixMillis(captured),
                    staging: PathBuf::from(staging),
                    entries: serde_json::from_str(&entries).map_err(|_| corrupt("fichiers"))?,
                    sources: serde_json::from_str(&sources).map_err(|_| corrupt("sources"))?,
                },
                attempts: u32::try_from(attempts).unwrap_or(u32::MAX),
                last_error,
            });
        }
        Ok(queued)
    }

    pub fn record_attempt(&self, id: i64, error: &str) -> Result<(), StateError> {
        self.conn().execute(
            "UPDATE queue SET attempts = attempts + 1, last_error = ?1 WHERE id = ?2",
            params![error, id],
        )?;
        Ok(())
    }

    /// La ligne disparaît avant le dossier : un dossier orphelin se nettoie, une ligne sans fichiers non.
    pub fn remove_queued(&self, queued: &QueuedVersion) -> Result<(), StateError> {
        self.conn().execute("DELETE FROM queue WHERE id = ?1", [queued.id])?;
        remove_staging(&queued.version.staging);
        Ok(())
    }

    fn remove_orphan_staging(&self, min_age: Duration) -> Result<(), StateError> {
        let root = self.staging_root();
        let Ok(entries) = fs::read_dir(&root) else {
            return Ok(());
        };
        let referenced: Vec<PathBuf> = self.queued()?.into_iter().map(|q| q.version.staging).collect();
        let now = SystemTime::now();
        for entry in entries.flatten() {
            let path = entry.path();
            let old = entry
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|modified| now.duration_since(modified).ok())
                .is_some_and(|age| age >= min_age);
            if old && !referenced.contains(&path) {
                remove_staging(&path);
            }
        }
        Ok(())
    }
}

pub(crate) fn remove_staging(dir: &Path) {
    let _ = fs::remove_dir_all(dir);
}

#[derive(Debug)]
pub struct GameLock {
    _file: fs::File,
}

/// `:` est interdit dans un nom de fichier Windows.
pub fn game_dir_name(game: &GameKey) -> String {
    game.to_string().replace(':', "_")
}

fn reason_text(reason: SnapshotReason) -> String {
    serde_json::to_value(reason)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "auto".into())
}

fn to_i64(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

pub(crate) fn mtime_ns(time: SystemTime) -> i64 {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => i64::try_from(after.as_nanos()).unwrap_or(i64::MAX),
        Err(before) => -i64::try_from(before.duration().as_nanos()).unwrap_or(i64::MAX),
    }
}

fn to_json<T: Serialize>(value: &T) -> Result<String, StateError> {
    serde_json::to_string(value).map_err(|e| StateError::Corrupt(e.to_string()))
}

fn fresh_key(game: &GameKey) -> String {
    format!("sync.fresh.{game}")
}

#[cfg(test)]
mod tests;
