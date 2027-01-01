use std::collections::{BTreeSet, HashMap};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as SyncMutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use savesync_core::api::{CreateSnapshotRequest, ErrorCode, SnapshotSummary, UpdateSnapshotRequest};
use savesync_core::snapshot::Entry;
use savesync_core::{GameKey, Sha256, SnapshotId, SnapshotReason, UnixMillis};
use thiserror::Error;
use tokio::sync::Mutex;

use crate::client::{ClientError, ServerClient};
use crate::detect::{DetectedGame, FileClass, FileClasses};
use crate::retry::RetryBook;
use crate::state::{BRIEF_LOCK_WAIT, GameLock, KnownHead, LocalState, QueuedVersion, StateError, remove_staging};

mod aliases;
mod locations;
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
    /// La recherche n'a pas tout lu et des saves de la base manquent : jamais une version amputée.
    IncompleteScan,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentVersion {
    pub snapshot: SnapshotSummary,
    pub needs_review: bool,
    pub blobs_sent: usize,
    pub bytes_sent: u64,
    /// Première partie après une mise en place sur une installation neuve, qui ressemble à une partie recommencée :
    /// gardée à côté de celle mise en place.
    pub restarted: bool,
    /// Lancement sans la dernière partie (hors ligne, ou récupération impossible) : le conflit a sa propre explication.
    pub session: Option<crate::state::LaunchSession>,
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
    /// Classes de fichiers du dernier scan, pour comparer à la tête du serveur après un 409.
    classes: SyncMutex<HashMap<GameKey, FileClasses>>,
    tuning: UploadTuning,
    resumable: SyncMutex<Option<(bool, Instant)>>,
    shares_locations: SyncMutex<Option<(bool, Instant)>>,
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
            classes: SyncMutex::new(HashMap::new()),
            tuning: UploadTuning::default(),
            resumable: SyncMutex::new(None),
            shares_locations: SyncMutex::new(None),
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

    pub(crate) fn remember_classes(&self, game: &DetectedGame) {
        self.classes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(game.key.clone(), game.classes.clone());
    }

    fn classes_of(&self, key: &GameKey) -> Option<FileClasses> {
        self.classes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(key)
            .cloned()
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

    /// Sans version connue ici, face à une tête du serveur, la vérification décide (table de `Syncer`) : un envoi
    /// ordinaire ferait un conflit. Une partie jouée ici, ou la récupération coupée, garde l'envoi ordinaire.
    pub async fn examining(&self, game: &DetectedGame) -> Result<bool, EngineError> {
        if game.files.is_empty() || self.state.head(&game.key)?.is_some() {
            return Ok(false);
        }
        // Steam ne ramène la partie du serveur Steam Cloud qu'au lancement : avant, ce ne sont que des restes.
        if game.steam_cloud {
            if self.state.played_here(&game.key)? {
                return Ok(false);
            }
            return Ok(match self.server_head(game).await {
                ServerHead::Present(head) => !self.is_head(game, &head).await,
                ServerHead::Absent | ServerHead::Unknown => true,
            });
        }
        if self.played_since_link(game)? {
            self.state.note_played_here(&game.key)?;
        }
        if self.state.played_here(&game.key)? || !self.state.auto_retrieve()? {
            return Ok(false);
        }
        if self.state.choices_pending()?.contains(&game.key) {
            return Ok(true);
        }
        match self.server_head(game).await {
            ServerHead::Absent => Ok(false),
            ServerHead::Unknown => Ok(true),
            // Déjà la partie du serveur (Steam Cloud, copie à la main) : l'envoi l'adopte sans nouvelle version.
            ServerHead::Present(head) => Ok(!self.is_head(game, &head).await),
        }
    }

    async fn is_head(&self, game: &DetectedGame, head: &SnapshotSummary) -> bool {
        let Ok(detail) = self.client.snapshot(&game.key, &head.id).await else {
            return false;
        };
        crate::sync::local_entries(&self.state, game)
            .await
            .is_ok_and(|local| game.classes.same_saves(&detail.manifest.entries, &local))
    }

    /// Fin d'une partie sans version connue ici : une progression faite ici, sauf au premier lancement sous Proton
    /// (le prefix créé pendant la partie), où le jeu n'a pu écrire que des fichiers neufs.
    pub async fn note_session(&self, game: &DetectedGame, started: Option<SystemTime>) -> Result<(), EngineError> {
        note_session(&self.state, game, started)?;
        Ok(())
    }

    /// Jeu sans identifiant que la sonde suit (Heroic, Lutris, ajouté à la main) : un fichier `Save` écrit après la
    /// liaison ne peut venir que d'une partie jouée ici.
    pub(crate) fn played_since_link(&self, game: &DetectedGame) -> Result<bool, EngineError> {
        if game.steam_appid.is_some() {
            return Ok(false);
        }
        let Some(link) = self.state.server_link()? else {
            return Ok(false);
        };
        Ok(game
            .files
            .iter()
            .filter(|f| game.classes.class(&f.logical) == FileClass::Save)
            .filter_map(|f| f.modified)
            .any(|at| UnixMillis::from_system_time(at).0 > link.linked_at_ms.0))
    }

    /// Rattrapage sans partie vue : un envoi `auto` seulement si la tête du serveur est la base d'ici. Serveur
    /// injoignable : la partie part en file, la seule trace d'une étape jouée hors ligne.
    pub async fn catch_up_allowed(&self, game: &DetectedGame) -> Result<bool, EngineError> {
        // Récupération coupée : aucune vérification ne prendra le relais, comme pour `examining`.
        if !self.state.auto_retrieve()? {
            return Ok(true);
        }
        let base = self.state.head(&game.key)?.map(|b| b.snapshot_id);
        Ok(match self.server_head(game).await {
            ServerHead::Present(head) => base == Some(head.id),
            ServerHead::Absent | ServerHead::Unknown => true,
        })
    }

    async fn server_head(&self, game: &DetectedGame) -> ServerHead {
        let offline = || self.offline_since.lock().unwrap_or_else(PoisonError::into_inner);
        if offline().is_some_and(|since| since.elapsed() < OFFLINE_PAUSE) {
            return ServerHead::Unknown;
        }
        match self.client.game(&game.key).await {
            Ok(summary) => {
                *offline() = None;
                match summary.and_then(|s| s.head) {
                    Some(head) => ServerHead::Present(Box::new(head)),
                    None => ServerHead::Absent,
                }
            }
            Err(error) => {
                if error.is_unreachable() {
                    *offline() = Some(Instant::now());
                }
                ServerHead::Unknown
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
        let declined = self.state.shared_of(&game.key)?.declined;
        let fresh = crate::detect::shared::without_declined(game, &declined);
        let game = fresh.as_ref().unwrap_or(game);
        if game.key_collision {
            return Ok(BackupOutcome::Skipped(SkipReason::KeyCollision));
        }
        if game.truncated {
            return Ok(BackupOutcome::Skipped(SkipReason::TooManyFiles));
        }
        if game.files.is_empty() && game.shared.joining.is_empty() {
            return Ok(BackupOutcome::Skipped(SkipReason::NoSaves));
        }
        if reason != SnapshotReason::Manual
            && !game.classes.has_saves_in(&game.files)
            && self
                .state
                .head(&game.key)?
                .is_some_and(|base| game.classes.has_saves(&base.entries))
        {
            return Ok(BackupOutcome::Skipped(SkipReason::NoSaves));
        }
        if game.incomplete
            && reason != SnapshotReason::Manual
            && let Some(base) = self.state.head(&game.key)?
        {
            let here: BTreeSet<&str> = game.files.iter().map(|f| f.logical.as_str()).collect();
            if game
                .classes
                .saves(&base.entries)
                .any(|e| !here.contains(e.path.as_str()))
            {
                return Ok(BackupOutcome::Skipped(SkipReason::IncompleteScan));
            }
        }
        let joined = self.take_joining(game, reason)?;
        let game = joined.as_ref().unwrap_or(game);
        if game.files.is_empty() {
            return Ok(BackupOutcome::Skipped(SkipReason::NoSaves));
        }
        self.remember_aliases(game);
        self.remember_classes(game);
        let known_there = self.state.head(&game.key)?.is_some();
        if known_there {
            self.publish_locations(game).await;
        }
        set_archive(&self.state, &game.key, game.steam_cloud)?;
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
                GameFlush::Sent(sent) => {
                    if !known_there {
                        self.publish_locations(game).await;
                    }
                    return Ok(BackupOutcome::Sent(sent));
                }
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
        let mut classes = self.classes_of(&version.game);
        let mut entries = version.entries.clone();
        if let (Some(classes), Some(head)) = (&classes, &head) {
            classes.carry(&mut entries, |e| version.owns(e), &head.entries);
        }
        let hashes: Vec<Sha256> = entries
            .iter()
            .map(|e| e.sha256)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let linked = self.link_aliases(&version.game).await?;
        let mut missing = self.client.missing_blobs(&hashes).await?;
        self.drop_lost(version, classes.as_ref(), &mut entries, &mut missing);
        let (mut blobs_sent, mut bytes_sent) = self.upload(queued, &missing).await?;

        let archive = matches!(version.reason, SnapshotReason::Auto | SnapshotReason::Manual)
            && is_archive(&self.state, &version.game)?;
        let mut parent = head.as_ref().map(|h| h.snapshot_id);
        if archive {
            self.label_pending(&version.game).await;
            if let Some(server_head) = self.client.game(&version.game).await?.and_then(|s| s.head) {
                if parent != Some(server_head.id) {
                    // Steam a déjà ramené la partie de la tête : la reprendre, sans nouvelle version.
                    let detail = self.client.snapshot(&version.game, &server_head.id).await?;
                    if same_part(classes.as_ref(), &detail.manifest.entries, &entries) {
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
                    if is_archive_version(&server_head)
                        && let Some(classes) = &classes
                    {
                        let own = |e: &Entry| version.owns(e);
                        classes.carry(&mut entries, own, &detail.manifest.entries);
                    }
                }
                if is_archive_version(&server_head) || parent == Some(server_head.id) {
                    parent = Some(server_head.id);
                }
            }
        }
        let restarted = !archive
            && matches!(version.reason, SnapshotReason::Auto | SnapshotReason::Manual)
            && self.state.fresh(&version.game)?.is_some_and(|placed| {
                let saves: Vec<Entry> = match &classes {
                    Some(classes) => version
                        .entries
                        .iter()
                        .filter(|e| classes.class(&e.path) == FileClass::Save)
                        .cloned()
                        .collect(),
                    None => version.entries.clone(),
                };
                crate::sync::prefill::looks_restarted(&placed, &saves)
            });
        if restarted
            && let Some(classes) = classes.as_ref().filter(|c| c.sharing.partial())
            && let Some(server_head) = self.client.game(&version.game).await?.and_then(|s| s.head)
            && parent != Some(server_head.id)
        {
            let detail = self.client.snapshot(&version.game, &server_head.id).await?;
            let own = |e: &Entry| version.owns(e);
            classes.carry(&mut entries, own, &detail.manifest.entries);
        }
        let mut archive_tries = 0;
        let mut request = CreateSnapshotRequest {
            parent,
            reason: if restarted {
                SnapshotReason::Conflict
            } else {
                version.reason
            },
            captured_at_ms: version.captured_at_ms,
            game_name: crate::client::clean_display_name(&version.game_name),
            entries,
        };
        let mut rebased = 0;
        let mut retried_missing = false;
        let response = loop {
            match self.client.create_snapshot(&version.game, &request).await {
                Ok(response) => break response,
                Err(ClientError::Api { body, .. })
                    if body.code == ErrorCode::MissingBlobs && !body.missing.is_empty() && !retried_missing =>
                {
                    retried_missing = true;
                    let mut missing = body.missing;
                    self.drop_lost(version, classes.as_ref(), &mut request.entries, &mut missing);
                    let (count, bytes) = self.upload(queued, &missing).await?;
                    blobs_sent += count;
                    bytes_sent += bytes;
                }
                Err(ClientError::HeadMoved(server_head)) if request.reason != SnapshotReason::Conflict => {
                    let detail = self.client.snapshot(&version.game, &server_head.id).await?;
                    self.learn_locations(&version.game, &mut classes, &request.entries)
                        .await;
                    let same = same_part(classes.as_ref(), &detail.manifest.entries, &request.entries);
                    let own = |e: &Entry| version.owns(e);
                    if !same
                        && !archive
                        && rebased < HEAD_RETRIES
                        && let Some(classes) = &classes
                        && self.only_elsewhere_moved(&version.game, classes, &detail.manifest.entries)?
                    {
                        rebased += 1;
                        classes.carry(&mut request.entries, own, &detail.manifest.entries);
                        request.parent = Some(server_head.id);
                        continue;
                    }
                    if archive && !same && is_archive_version(&server_head) {
                        archive_tries += 1;
                        if archive_tries > HEAD_RETRIES {
                            return Err(Failure::Refused(ClientError::HeadMoved(server_head)));
                        }
                        if let Some(classes) = &classes {
                            classes.carry(&mut request.entries, own, &detail.manifest.entries);
                        }
                        request.parent = Some(server_head.id);
                        continue;
                    }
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
                        AfterHeadMoved::Conflict => {
                            request.reason = SnapshotReason::Conflict;
                            // La part que cet appareil ne suit pas n'est pas en conflit : elle reste celle de la tête.
                            if let Some(classes) = &classes {
                                classes.carry(&mut request.entries, own, &detail.manifest.entries);
                            }
                        }
                        AfterHeadMoved::GiveUp => {
                            return Err(Failure::Drop(ClientError::HeadMoved(server_head).into()));
                        }
                    }
                }
                Err(error) => return Err(error.into()),
            }
        };
        let mut response = response;
        if archive {
            self.label_archive(&version.game, &mut response.snapshot).await;
        }
        let _ = self.state.note_server_time(response.snapshot.created_at_ms);
        let session = self.state.launch_session(&version.game)?;
        self.state.set_head(
            &version.game,
            &KnownHead {
                snapshot_id: response.snapshot.id,
                seq: response.snapshot.seq,
                entries: request.entries,
                updated_at_ms: UnixMillis::now(),
            },
        )?;
        if !linked {
            let _ = self.link_aliases(&version.game).await;
        }
        self.state.clear_fresh(&version.game)?;
        Ok(Sent::Version(Box::new(SentVersion {
            snapshot: response.snapshot,
            needs_review: response.needs_review,
            blobs_sent,
            bytes_sent,
            restarted,
            session,
        })))
    }

    /// Sans étiquette, un autre appareil sous Steam Cloud prendrait cette version pour une partie à départager.
    async fn label_archive(&self, key: &GameKey, snapshot: &mut SnapshotSummary) {
        let request = UpdateSnapshotRequest {
            pinned: None,
            label: Some(ARCHIVE_LABEL.into()),
        };
        match self.client.update_snapshot(key, &snapshot.id, &request).await {
            Ok(_) => {
                snapshot.label = Some(ARCHIVE_LABEL.into());
                let _ = self.state.set_setting(&label_pending_key(key), "");
            }
            Err(_) => {
                let _ = self
                    .state
                    .set_setting(&label_pending_key(key), &snapshot.id.to_string());
            }
        }
    }

    async fn label_pending(&self, key: &GameKey) {
        let Ok(Some(id)) = self.state.setting(&label_pending_key(key)) else {
            return;
        };
        let Ok(id) = id.parse::<SnapshotId>() else {
            return;
        };
        let request = UpdateSnapshotRequest {
            pinned: None,
            label: Some(ARCHIVE_LABEL.into()),
        };
        if self.client.update_snapshot(key, &id, &request).await.is_ok() {
            let _ = self.state.set_setting(&label_pending_key(key), "");
        }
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

pub const ARCHIVE_LABEL: &str = "Archive Steam Cloud";
const HEAD_RETRIES: u32 = 3;

pub fn is_archive_version(snapshot: &SnapshotSummary) -> bool {
    snapshot.label.as_deref() == Some(ARCHIVE_LABEL)
}

fn archive_key(key: &GameKey) -> String {
    format!("sync.archive.{key}")
}

fn label_pending_key(key: &GameKey) -> String {
    format!("sync.archive_label.{key}")
}

/// La file survit au redémarrage : la nature de la version envoyée doit la suivre.
fn set_archive(state: &LocalState, key: &GameKey, archive: bool) -> Result<(), StateError> {
    state.set_setting(&archive_key(key), if archive { "1" } else { "" })
}

fn is_archive(state: &LocalState, key: &GameKey) -> Result<bool, StateError> {
    Ok(state.setting(&archive_key(key))?.as_deref() == Some("1"))
}

fn same_part(classes: Option<&FileClasses>, a: &[Entry], b: &[Entry]) -> bool {
    match classes {
        Some(classes) => classes.same_saves(a, b),
        None => prepare::same_content(a, b),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AfterHeadMoved {
    Adopt,
    /// L'autre partie reste une version, la nôtre devient l'actuelle et le jeu passe « À vérifier ».
    Conflict,
    GiveUp,
}

enum ServerHead {
    Present(Box<SnapshotSummary>),
    Absent,
    Unknown,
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

/// Voir `Engine::note_session` : utilisable sans serveur.
pub fn note_session(state: &LocalState, game: &DetectedGame, started: Option<SystemTime>) -> Result<(), StateError> {
    if state.head(&game.key)?.is_some() {
        return Ok(());
    }
    // Un scan fait avant la partie ne voit encore que le prefix attendu.
    let prefix = game
        .proton_prefix
        .as_deref()
        .or(game.pending_prefix.as_ref().map(|p| p.dir.as_path()));
    if !game.steam_cloud
        && let (Some(started), Some(prefix)) = (started, prefix)
        && prefix_created_since(prefix, started)
    {
        return Ok(());
    }
    state.note_played_here(&game.key)
}

fn prefix_created_since(prefix: &Path, started: SystemTime) -> bool {
    // La sonde peut noter le début de la partie en retard (scan ou vérification en cours).
    let margin = Duration::from_secs(60);
    // wineserver remplace `user.reg` par un renommage et Proton complète `tracked_files` à chaque lancement : seul un
    // dossier que Proton crée une fois, et que la mise en place ne crée jamais, date le prefix. Sans date de création
    // lisible, aucune exception.
    std::fs::metadata(prefix.join("pfx/drive_c/windows"))
        .and_then(|m| m.created())
        .is_ok_and(|born| born + margin >= started)
}

#[cfg(test)]
pub(crate) mod tests;
