use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as SyncMutex, PoisonError};
use std::time::Instant;

use savesync_core::api::{CreateSnapshotRequest, ErrorCode, SnapshotSummary};
use savesync_core::snapshot::Entry;
use savesync_core::{GameKey, Sha256, SnapshotReason, UnixMillis};
use thiserror::Error;
use tokio::sync::Mutex;

use crate::client::{ClientError, ServerClient};
use crate::detect::DetectedGame;
use crate::retry::RetryBook;
use crate::state::{BRIEF_LOCK_WAIT, GameLock, KnownHead, LocalState, QueuedVersion, StateError, remove_staging};

mod aliases;
pub(crate) mod prepare;
mod resumable;
pub mod watch;

pub use prepare::{Preparation, PrepareOptions};
pub use resumable::UploadTuning;

#[derive(Debug, Error)]
pub enum EngineError {
    #[error(transparent)]
    State(#[from] StateError),
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error("{} change sans arrêt : le jeu est peut-être encore ouvert, nouvel essai plus tard", .0.display())]
    FileBusy(PathBuf),
    #[error("{} a changé avant l'envoi : la sauvegarde sera préparée à nouveau", .0.display())]
    SourceChanged(PathBuf),
    #[error("fichiers de sauvegarde incohérents : {0}")]
    InvalidSaves(String),
    #[error("{context} : {source}")]
    Io {
        context: String,
        #[source]
        source: io::Error,
    },
    #[error("tâche interrompue : {0}")]
    Task(String),
}

impl EngineError {
    pub(crate) fn io(context: impl Into<String>) -> impl FnOnce(io::Error) -> Self {
        let context = context.into();
        move |source| Self::Io { context, source }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    KeyCollision,
    NoSaves,
    /// Jamais de version partielle.
    TooManyFiles,
    Busy,
    /// Jeu apparu sans version connue ici : une vérification décide d'abord d'où viennent ses fichiers.
    Examining,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentVersion {
    pub snapshot: SnapshotSummary,
    pub needs_review: bool,
    pub blobs_sent: usize,
    pub bytes_sent: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackupOutcome {
    Sent(Box<SentVersion>),
    UpToDate,
    Queued { server_unreachable: bool, reason: String },
    Skipped(SkipReason),
}

#[derive(Debug, Default)]
pub struct FlushReport {
    pub sent: Vec<(GameKey, String, SentVersion)>,
    pub failed: Vec<(GameKey, String, EngineError)>,
    /// Refusées par le serveur : gardées en file, réessayées plus tard sans retenir les autres jeux.
    pub refused: Vec<(GameKey, String, ClientError)>,
    pub waiting: Option<ClientError>,
    pub remaining: usize,
}

enum Sent {
    Version(Box<SentVersion>),
    AlreadyThere,
}

enum Failure {
    Wait(ClientError),
    /// Refus propre à cette version (droits, contenu) : elle reste en file, les autres jeux continuent.
    Refused(ClientError),
    /// La version quitte la file ; les fichiers d'origine restent, la prochaine sauvegarde les reprendra.
    Drop(EngineError),
}

impl From<ClientError> for Failure {
    fn from(error: ClientError) -> Self {
        if error.is_temporary() || error.needs_user() {
            Self::Wait(error)
        } else if matches!(&error, ClientError::Api { body, .. }
            if !matches!(body.code, ErrorCode::HashMismatch | ErrorCode::MissingBlobs))
        {
            Self::Refused(error)
        } else {
            Self::Drop(error.into())
        }
    }
}

impl From<StateError> for Failure {
    fn from(error: StateError) -> Self {
        Self::Drop(error.into())
    }
}

enum GameFlush {
    Nothing,
    Sent(Box<SentVersion>),
    AlreadyThere,
    Waiting(ClientError),
    Refused(ClientError),
    Dropped(EngineError),
}

pub struct Engine {
    state: Arc<LocalState>,
    client: ServerClient,
    options: PrepareOptions,
    busy: Mutex<()>,
    refusals: SyncMutex<RetryBook<GameKey>>,
    linked: SyncMutex<BTreeSet<GameKey>>,
    tuning: UploadTuning,
    resumable: SyncMutex<Option<(bool, Instant)>>,
    /// Hors ligne, un seul délai d'expiration par minute : le rattrapage n'attend pas pour chaque jeu à examiner.
    offline_since: SyncMutex<Option<Instant>>,
}

impl Engine {
    pub fn new(state: Arc<LocalState>, client: ServerClient) -> Self {
        Self::with_options(state, client, PrepareOptions::default())
    }

    pub fn with_options(state: Arc<LocalState>, client: ServerClient, options: PrepareOptions) -> Self {
        Self {
            state,
            client,
            options,
            busy: Mutex::new(()),
            refusals: SyncMutex::new(RetryBook::default()),
            linked: SyncMutex::new(BTreeSet::new()),
            tuning: UploadTuning::default(),
            resumable: SyncMutex::new(None),
            offline_since: SyncMutex::new(None),
        }
    }

    pub fn with_upload_tuning(mut self, tuning: UploadTuning) -> Self {
        self.tuning = tuning;
        self
    }

    pub fn state(&self) -> &Arc<LocalState> {
        &self.state
    }

    pub fn client(&self) -> &ServerClient {
        &self.client
    }

    fn refusals(&self) -> std::sync::MutexGuard<'_, RetryBook<GameKey>> {
        self.refusals.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn linked(&self) -> std::sync::MutexGuard<'_, BTreeSet<GameKey>> {
        self.linked.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn resumable(&self) -> std::sync::MutexGuard<'_, Option<(bool, Instant)>> {
        self.resumable.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Les jeux sous Steam Cloud sont sauvegardés aussi (archive) : seule leur restauration automatique est exclue.
    pub async fn backup(&self, game: &DetectedGame, reason: SnapshotReason) -> Result<BackupOutcome, EngineError> {
        if reason == SnapshotReason::Auto && self.examining(game).await? {
            return Ok(BackupOutcome::Skipped(SkipReason::Examining));
        }
        let Some(lock) = self.state.lock_game_within(&game.key, BRIEF_LOCK_WAIT).await? else {
            return Ok(BackupOutcome::Skipped(SkipReason::Busy));
        };
        self.backup_locked(game, reason, &lock).await
    }

    /// Sans version sur le serveur, ou récupération automatique coupée, l'envoi ordinaire reprend.
    pub async fn examining(&self, game: &DetectedGame) -> Result<bool, EngineError> {
        if game.files.is_empty()
            || self.state.examination(&game.key)?.is_none()
            || self.state.head(&game.key)?.is_some()
        {
            return Ok(false);
        }
        if !self.state.auto_retrieve()? {
            self.state.forget_examination(&game.key)?;
            return Ok(false);
        }
        let offline = || self.offline_since.lock().unwrap_or_else(PoisonError::into_inner);
        if offline().is_some_and(|since| since.elapsed() < OFFLINE_PAUSE) {
            return Ok(true);
        }
        match self.client.game(&game.key).await {
            Ok(summary) => {
                *offline() = None;
                if summary.is_some_and(|s| s.head.is_some()) {
                    return Ok(true);
                }
                self.state.forget_examination(&game.key)?;
                Ok(false)
            }
            Err(error) => {
                if error.is_unreachable() {
                    *offline() = Some(Instant::now());
                }
                Ok(true)
            }
        }
    }

    /// Jamais en file : sans parent, le serveur la garde sans en faire l'actuelle ; sinon rien ne change.
    pub(crate) async fn send_aside(
        &self,
        game: &DetectedGame,
        expected: &[Entry],
        _lock: &GameLock,
    ) -> Result<Option<SnapshotSummary>, EngineError> {
        let _busy = self.busy.lock().await;
        let state = Arc::clone(&self.state);
        let (shared, options) = (game.clone(), self.options.clone());
        let staged = tokio::task::spawn_blocking(move || {
            let staging = state.staging_root().join(uuid::Uuid::new_v4().to_string());
            let found = prepare::collect(&state, &shared, &options, &prepare::no_hook, &staging, &BTreeSet::new());
            (staging, found)
        })
        .await
        .map_err(|e| EngineError::Task(e.to_string()))?;
        let (staging, found) = staged;
        let result = self.send_staged(game, expected, &staging, found).await;
        remove_staging(&staging);
        result
    }

    async fn send_staged(
        &self,
        game: &DetectedGame,
        expected: &[Entry],
        staging: &Path,
        found: Result<(Vec<Entry>, Vec<crate::state::BlobSource>), EngineError>,
    ) -> Result<Option<SnapshotSummary>, EngineError> {
        let (entries, sources) = found?;
        if entries.is_empty() || !prepare::same_content(&entries, expected) {
            return Ok(None);
        }
        let queued = QueuedVersion {
            id: -1,
            version: crate::state::PreparedVersion {
                game: game.key.clone(),
                game_name: game.name.clone(),
                reason: SnapshotReason::PreRestore,
                captured_at_ms: UnixMillis::now(),
                staging: staging.to_path_buf(),
                entries,
                sources,
            },
            attempts: 0,
            last_error: None,
        };
        let failed = |failure: Failure| match failure {
            Failure::Wait(error) | Failure::Refused(error) => EngineError::Client(error),
            Failure::Drop(error) => error,
        };
        let hashes: Vec<Sha256> = queued
            .version
            .entries
            .iter()
            .map(|e| e.sha256)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let missing = self.client.missing_blobs(&hashes).await?;
        self.upload(&queued, &missing).await.map_err(failed)?;
        let request = CreateSnapshotRequest {
            parent: None,
            reason: SnapshotReason::PreRestore,
            captured_at_ms: queued.version.captured_at_ms,
            game_name: crate::client::clean_display_name(&game.name),
            entries: queued.version.entries.clone(),
        };
        let response = match self.client.create_snapshot(&game.key, &request).await {
            Err(ClientError::Api { body, .. }) if body.code == ErrorCode::MissingBlobs && !body.missing.is_empty() => {
                self.upload(&queued, &body.missing).await.map_err(failed)?;
                self.client.create_snapshot(&game.key, &request).await?
            }
            other => other?,
        };
        let _ = self.state.note_server_time(response.snapshot.created_at_ms);
        Ok(Some(response.snapshot))
    }

    pub(crate) async fn backup_locked(
        &self,
        game: &DetectedGame,
        reason: SnapshotReason,
        _lock: &GameLock,
    ) -> Result<BackupOutcome, EngineError> {
        if game.key_collision {
            return Ok(BackupOutcome::Skipped(SkipReason::KeyCollision));
        }
        if game.truncated {
            return Ok(BackupOutcome::Skipped(SkipReason::TooManyFiles));
        }
        if game.files.is_empty() {
            return Ok(BackupOutcome::Skipped(SkipReason::NoSaves));
        }
        self.remember_aliases(game);
        let _busy = self.busy.lock().await;
        let mut last_error = None;
        // Un fichier non copié a changé juste avant l'envoi : une nouvelle préparation suffit.
        for _ in 0..2 {
            match self.prepare(game, reason).await? {
                Preparation::Unchanged if self.state.queued_for(&game.key)?.is_empty() => {
                    return Ok(BackupOutcome::UpToDate);
                }
                Preparation::Unchanged => {}
                Preparation::Ready(version) if version.entries.is_empty() => {
                    remove_staging(&version.staging);
                    return Ok(BackupOutcome::Skipped(SkipReason::NoSaves));
                }
                Preparation::Ready(version) => {
                    self.state.enqueue(&version)?;
                    self.refusals().reset(&game.key);
                }
            }
            match self.flush_game(&game.key).await? {
                GameFlush::Sent(sent) => return Ok(BackupOutcome::Sent(sent)),
                GameFlush::AlreadyThere | GameFlush::Nothing => return Ok(BackupOutcome::UpToDate),
                GameFlush::Waiting(error) | GameFlush::Refused(error) => {
                    return Ok(BackupOutcome::Queued {
                        server_unreachable: error.is_unreachable(),
                        reason: error.to_string(),
                    });
                }
                GameFlush::Dropped(error @ EngineError::SourceChanged(_)) => last_error = Some(error),
                GameFlush::Dropped(error) => return Err(error),
            }
        }
        Err(last_error.unwrap_or_else(|| EngineError::Task("préparation abandonnée".into())))
    }

    async fn prepare(&self, game: &DetectedGame, reason: SnapshotReason) -> Result<Preparation, EngineError> {
        let state = Arc::clone(&self.state);
        let game = game.clone();
        let options = self.options.clone();
        tokio::task::spawn_blocking(move || prepare::prepare(&state, &game, reason, &options, &prepare::no_hook))
            .await
            .map_err(|e| EngineError::Task(e.to_string()))?
    }

    pub async fn flush_queue(&self) -> Result<FlushReport, EngineError> {
        let _busy = self.busy.lock().await;
        let mut report = FlushReport::default();
        let mut games: Vec<(GameKey, String)> = Vec::new();
        for queued in self.state.queued()? {
            if !games.iter().any(|(key, _)| *key == queued.version.game) {
                games.push((queued.version.game, queued.version.game_name));
            }
        }
        for (key, name) in games {
            if !self.refusals().is_due(&key, Instant::now()) {
                continue;
            }
            let Some(_lock) = self.state.lock_game_within(&key, BRIEF_LOCK_WAIT).await? else {
                continue;
            };
            loop {
                match self.flush_one(&key).await? {
                    GameFlush::Nothing => break,
                    GameFlush::Sent(sent) => report.sent.push((key.clone(), name.clone(), *sent)),
                    GameFlush::AlreadyThere => {}
                    GameFlush::Dropped(error) => report.failed.push((key.clone(), name.clone(), error)),
                    GameFlush::Refused(error) => {
                        report.refused.push((key.clone(), name.clone(), error));
                        break;
                    }
                    GameFlush::Waiting(error) => {
                        report.waiting = Some(error);
                        report.remaining = self.state.queue_len()?;
                        return Ok(report);
                    }
                }
            }
        }
        report.remaining = self.state.queue_len()?;
        Ok(report)
    }

    pub(crate) async fn flush_game_locked(
        &self,
        key: &GameKey,
        _lock: &GameLock,
    ) -> Result<Option<ClientError>, EngineError> {
        let _busy = self.busy.lock().await;
        match self.flush_game(key).await? {
            GameFlush::Waiting(error) | GameFlush::Refused(error) => Ok(Some(error)),
            GameFlush::Dropped(error) => Err(error),
            _ => Ok(None),
        }
    }

    async fn flush_game(&self, key: &GameKey) -> Result<GameFlush, EngineError> {
        let mut last = GameFlush::Nothing;
        loop {
            match self.flush_one(key).await? {
                GameFlush::Nothing => return Ok(last),
                outcome @ (GameFlush::Waiting(_) | GameFlush::Refused(_) | GameFlush::Dropped(_)) => {
                    return Ok(outcome);
                }
                outcome => last = outcome,
            }
        }
    }

    async fn flush_one(&self, key: &GameKey) -> Result<GameFlush, EngineError> {
        let Some(queued) = self.state.queued_for(key)?.into_iter().next() else {
            return Ok(GameFlush::Nothing);
        };
        match self.send(&queued).await {
            Ok(sent) => {
                self.refusals().reset(key);
                self.state.remove_queued(&queued)?;
                Ok(match sent {
                    Sent::Version(version) => GameFlush::Sent(version),
                    Sent::AlreadyThere => GameFlush::AlreadyThere,
                })
            }
            Err(Failure::Wait(error)) => {
                self.state.record_attempt(queued.id, &error.to_string())?;
                Ok(GameFlush::Waiting(error))
            }
            Err(Failure::Refused(error)) => {
                self.state.record_attempt(queued.id, &error.to_string())?;
                self.refusals().failed(key, Instant::now());
                Ok(GameFlush::Refused(error))
            }
            Err(Failure::Drop(error)) => {
                self.state.remove_queued(&queued)?;
                Ok(GameFlush::Dropped(error))
            }
        }
    }

    async fn send(&self, queued: &QueuedVersion) -> Result<Sent, Failure> {
        let version = &queued.version;
        let head = self.state.head(&version.game)?;
        let hashes: Vec<Sha256> = version
            .entries
            .iter()
            .map(|e| e.sha256)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let linked = self.link_aliases(&version.game).await?;
        let missing = self.client.missing_blobs(&hashes).await?;
        let (mut blobs_sent, mut bytes_sent) = self.upload(queued, &missing).await?;

        let mut request = CreateSnapshotRequest {
            parent: head.as_ref().map(|h| h.snapshot_id),
            reason: version.reason,
            captured_at_ms: version.captured_at_ms,
            game_name: crate::client::clean_display_name(&version.game_name),
            entries: version.entries.clone(),
        };
        let mut retried_missing = false;
        let response = loop {
            match self.client.create_snapshot(&version.game, &request).await {
                Ok(response) => break response,
                Err(ClientError::Api { body, .. })
                    if body.code == ErrorCode::MissingBlobs && !body.missing.is_empty() && !retried_missing =>
                {
                    retried_missing = true;
                    let (count, bytes) = self.upload(queued, &body.missing).await?;
                    blobs_sent += count;
                    bytes_sent += bytes;
                }
                Err(ClientError::HeadMoved(server_head)) if request.reason != SnapshotReason::Conflict => {
                    let detail = self.client.snapshot(&version.game, &server_head.id).await?;
                    let same = prepare::same_content(&detail.manifest.entries, &version.entries);
                    match after_head_moved(request.reason, same) {
                        AfterHeadMoved::Adopt => {
                            self.state.set_head(
                                &version.game,
                                &KnownHead {
                                    snapshot_id: server_head.id,
                                    seq: server_head.seq,
                                    entries: detail.manifest.entries,
                                    updated_at_ms: UnixMillis::now(),
                                },
                            )?;
                            return Ok(Sent::AlreadyThere);
                        }
                        AfterHeadMoved::Conflict => request.reason = SnapshotReason::Conflict,
                        AfterHeadMoved::GiveUp => {
                            return Err(Failure::Drop(ClientError::HeadMoved(server_head).into()));
                        }
                    }
                }
                Err(error) => return Err(error.into()),
            }
        };
        let _ = self.state.note_server_time(response.snapshot.created_at_ms);
        self.state.set_head(
            &version.game,
            &KnownHead {
                snapshot_id: response.snapshot.id,
                seq: response.snapshot.seq,
                entries: version.entries.clone(),
                updated_at_ms: UnixMillis::now(),
            },
        )?;
        if !linked {
            let _ = self.link_aliases(&version.game).await;
        }
        Ok(Sent::Version(Box::new(SentVersion {
            snapshot: response.snapshot,
            needs_review: response.needs_review,
            blobs_sent,
            bytes_sent,
        })))
    }

    async fn upload(&self, queued: &QueuedVersion, missing: &[Sha256]) -> Result<(usize, u64), Failure> {
        let version = &queued.version;
        let mut bytes = 0;
        for hash in missing {
            let staged = version.staged_path(hash);
            if !staged.is_file() {
                let source = version.sources.iter().find(|s| s.sha256 == *hash).ok_or_else(|| {
                    Failure::Drop(EngineError::InvalidSaves(format!(
                        "le serveur demande un contenu inconnu ({hash})"
                    )))
                })?;
                let (path, staging, expected) = (source.path.clone(), version.staging.clone(), *hash);
                tokio::task::spawn_blocking(move || restage(&path, &staging, &expected))
                    .await
                    .map_err(|e| Failure::Drop(EngineError::Task(e.to_string())))?
                    .map_err(Failure::Drop)?;
            }
            let size = std::fs::metadata(&staged).map(|m| m.len()).unwrap_or_default();
            let mut sent = false;
            if self.wants_resumable(size).await {
                match self.send_resumable(hash, &staged, size).await {
                    Ok(_) => sent = true,
                    Err(error) if self.resumable_unavailable(&error) => {}
                    Err(error) => return Err(error.into()),
                }
            }
            if !sent {
                self.client.put_blob(hash, &staged).await?;
            }
            bytes += size;
        }
        Ok((missing.len(), bytes))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AfterHeadMoved {
    Adopt,
    /// L'autre partie reste une version, la nôtre devient l'actuelle et le jeu passe « À vérifier ».
    Conflict,
    GiveUp,
}

const OFFLINE_PAUSE: std::time::Duration = std::time::Duration::from_secs(60);

pub(crate) fn after_head_moved(reason: SnapshotReason, same_content: bool) -> AfterHeadMoved {
    match reason {
        SnapshotReason::Auto | SnapshotReason::Manual if same_content => AfterHeadMoved::Adopt,
        SnapshotReason::Auto | SnapshotReason::Manual => AfterHeadMoved::Conflict,
        _ => AfterHeadMoved::GiveUp,
    }
}

/// Le serveur a perdu un contenu non copié : la source ne sert que si elle n'a pas changé depuis la préparation.
fn restage(source: &Path, staging: &Path, expected: &Sha256) -> Result<(), EngineError> {
    std::fs::create_dir_all(staging).map_err(EngineError::io(format!("création de {}", staging.display())))?;
    let temp = staging.join(format!("{}.part", expected.to_hex()));
    let hash = match prepare::copy_and_hash(source, &temp) {
        Ok((hash, _)) => hash,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(EngineError::SourceChanged(source.to_path_buf()));
        }
        Err(error) => return Err(EngineError::io(format!("copie de {}", source.display()))(error)),
    };
    if hash != *expected {
        let _ = std::fs::remove_file(&temp);
        return Err(EngineError::SourceChanged(source.to_path_buf()));
    }
    std::fs::rename(&temp, staging.join(expected.to_hex()))
        .map_err(EngineError::io(format!("préparation de {}", source.display())))
}

#[cfg(test)]
mod tests;
