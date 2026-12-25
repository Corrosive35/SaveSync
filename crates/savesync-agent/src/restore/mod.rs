use std::borrow::Cow;
use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use savesync_core::api::{GameSummary, ListSnapshotsQuery, SnapshotSummary};
use savesync_core::logical_path::{CaseCollision, WindowsIssue};
use savesync_core::save_location::{PROGRAM_EXTENSIONS, normalize_component};
use savesync_core::snapshot::{Entry, SnapshotManifest};
use savesync_core::{GameKey, LogicalPath, Sha256, SnapshotId, SnapshotReason, UnixMillis};
use thiserror::Error;

use crate::client::{ClientError, ServerClient};
use crate::detect::{DetectedGame, Host};
use crate::engine::prepare::copy_and_hash;
use crate::engine::watch::{GameProbe, ProcessHints, launched_by_steam};
use crate::engine::{BackupOutcome, Engine, EngineError, SkipReason};
use crate::registry::{Link, RegistryAccess};
use crate::state::{AsideKind, BRIEF_LOCK_WAIT, GameLock, KnownHead, LocalState, StateError};

mod apply;
mod files;
pub(crate) mod plan;
mod registry_writes;
pub(crate) mod safety;
#[cfg(test)]
mod tests;

use apply::{Staged, StagedRemove, StagedWrite, io_error};
use files::TargetState;
use safety::{Header, Touched};

pub use safety::{PLAUSIBLE_SINCE, SafetyCause, SafetyCopy, aside_entries, forget_copy};

pub const SAFETY_RETENTION: Duration = Duration::from_secs(30 * 24 * 3600);
/// Copie des fichiers mis de côté à l'installation : hors de la purge de 30 jours.
pub const ASIDE_RETENTION: Duration = Duration::from_secs(365 * 24 * 3600);
pub const LOCK_WAIT: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VersionChoice {
    Latest,
    Seq(u64),
    Id(SnapshotId),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RestoreOptions {
    /// Demande explicite : un jeu suivi par Steam Cloud n'est jamais restauré sans elle.
    pub steam_cloud: bool,
    /// Jamais d'écriture sur une partie que le serveur n'a pas : exige local = dernière version connue.
    pub retrieval: bool,
    /// Ne retire que des fichiers inchangés depuis la dernière version connue.
    pub prune: bool,
    /// Sans aperçu : seulement des saves, dans les dossiers connus du jeu ici ; jamais un programme ni un raccourci.
    pub guarded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnusualReason {
    Program,
    OutsideSaves,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnusualFile {
    pub path: LogicalPath,
    pub target: PathBuf,
    pub reason: UnusualReason,
}

/// Extensions de scripts que des jeux donnent à leurs saves ou à leurs parties enregistrées.
const SCRIPT_OR_SAVE: [&str; 3] = ["rpy", "run", "wsf"];

/// Une version venue d'un autre appareil ne doit jamais déposer d'office un programme, un script ou un raccourci.
/// `x.exe::$DATA` désigne le contenu de `x.exe` sous Windows.
pub fn is_program_name(name: &str) -> bool {
    name.split(':').any(names_a_program)
}

fn names_a_program(name: &str) -> bool {
    let name = normalize_component(name);
    let mut parts = name.split('.').skip(1).peekable();
    let mut last = None;
    while let Some(part) = parts.next() {
        if part == "so" && parts.peek().is_some() {
            return true;
        }
        last = Some(part);
    }
    last.is_some_and(|ext| PROGRAM_EXTENSIONS.contains(&ext))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileAction {
    Add,
    Same,
    Replace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFile {
    pub entry: Entry,
    pub target: Option<PathBuf>,
    pub action: FileAction,
    pub(crate) existing: Option<TargetState>,
    pub(crate) jail: Option<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedRemoval {
    pub entry: Entry,
    pub target: PathBuf,
    pub(crate) existing: TargetState,
    pub(crate) jail: Option<PathBuf>,
}

impl PlannedFile {
    fn unresolved(entry: Entry) -> Self {
        Self {
            entry,
            target: None,
            action: FileAction::Add,
            existing: None,
            jail: None,
        }
    }

    /// Sans cible ni changement : ni écrit, ni compté.
    fn ignored(entry: Entry) -> Self {
        Self {
            action: FileAction::Same,
            ..Self::unresolved(entry)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blocker {
    GameRunning,
    RunningUnknown(String),
    NotInstalled,
    PrefixNeeded,
    SteamCloud,
    KeyCollision,
    Unresolvable(LogicalPath),
    WindowsName { path: LogicalPath, issue: WindowsIssue },
    CaseCollision(CaseCollision),
    SameTarget { first: LogicalPath, second: LogicalPath },
    Symlink(PathBuf),
    NotAFile(PathBuf),
    Unreadable { path: PathBuf, error: String },
    LocalChanged,
    UnusualFiles(usize),
    UnknownLocations,
}

impl Blocker {
    pub fn is_waiting(&self) -> bool {
        matches!(self, Self::NotInstalled | Self::PrefixNeeded)
    }
}

impl fmt::Display for Blocker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GameRunning => f.write_str("le jeu est ouvert : fermez-le, puis relancez la restauration"),
            Self::RunningUnknown(error) => write!(f, "impossible de vérifier que le jeu est fermé ({error})"),
            Self::NotInstalled => f.write_str("le jeu n'est pas installé sur cet appareil"),
            Self::PrefixNeeded => f.write_str("elle sera mise en place au premier lancement du jeu"),
            Self::SteamCloud => f.write_str("Steam Cloud suit déjà ce jeu et remet lui-même ses sauvegardes en place"),
            Self::KeyCollision => {
                f.write_str("deux jeux de cet appareil portent ce nom : choisissez d'abord celui à suivre")
            }
            Self::Unresolvable(path) => write!(f, "emplacement inconnu sur cet appareil : {path}"),
            Self::WindowsName { path, .. } => write!(f, "nom de fichier refusé par Windows : {path}"),
            Self::CaseCollision(collision) => write!(
                f,
                "deux fichiers ne diffèrent que par les majuscules, ce que Windows ne permet pas : {} et {}",
                collision.first, collision.second
            ),
            Self::SameTarget { first, second } => {
                write!(
                    f,
                    "deux fichiers de la version iraient au même endroit : {first} et {second}"
                )
            }
            Self::Symlink(path) => write!(
                f,
                "lien symbolique sur le chemin, restauration refusée par sécurité : {}",
                path.display()
            ),
            Self::NotAFile(path) => write!(
                f,
                "un dossier ou un autre élément occupe la place de {}",
                path.display()
            ),
            Self::Unreadable { path, error } => write!(f, "{} illisible ({error})", path.display()),
            Self::LocalChanged => {
                f.write_str("les sauvegardes de cet appareil ont changé depuis la dernière version connue")
            }
            Self::UnusualFiles(count) => write!(
                f,
                "la version contient {count} fichier(s) inhabituel(s) pour une sauvegarde (programme, raccourci ou \
                 fichier hors des dossiers de sauvegarde du jeu) : restauration manuelle seulement, après vérification"
            ),
            Self::UnknownLocations => f.write_str(
                "les dossiers de sauvegarde de ce jeu sont à confirmer sur cet appareil : restauration manuelle seulement",
            ),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalSaves {
    None,
    OnServer,
    NotOnServer,
}

#[derive(Debug, Clone)]
pub struct RestorePlan {
    pub game: GameKey,
    pub game_name: String,
    pub version: SnapshotSummary,
    pub server_head: Option<SnapshotSummary>,
    pub files: Vec<PlannedFile>,
    pub removals: Vec<PlannedRemoval>,
    pub unusual: Vec<UnusualFile>,
    /// Jamais écrits ici : clé de registre inconnue de ce jeu sur cet appareil, ou emplacement d'un format plus récent.
    pub ignored: Vec<LogicalPath>,
    /// Jamais retirées par une restauration : rien ne se perd.
    pub kept: Vec<PathBuf>,
    pub local_saves: LocalSaves,
    pub blockers: Vec<Blocker>,
    pub options: RestoreOptions,
    detected: DetectedGame,
    head_entries: Option<Vec<Entry>>,
    entries: Vec<Entry>,
    registry: Vec<Link>,
    /// Remplace la dernière version connue sans être notée : les fichiers mis de côté.
    base: Option<Vec<Entry>>,
    aside: Option<AsideInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsideInfo {
    pub version: SnapshotSummary,
    pub kind: AsideKind,
}

impl RestorePlan {
    pub fn is_ready(&self) -> bool {
        self.blockers.is_empty()
    }

    pub fn is_waiting(&self) -> bool {
        self.blockers.iter().any(Blocker::is_waiting)
    }

    pub fn count(&self, action: FileAction) -> usize {
        self.files
            .iter()
            .filter(|f| f.target.is_some() && f.action == action)
            .count()
    }

    pub fn has_changes(&self) -> bool {
        self.files.iter().any(|f| f.action != FileAction::Same) || !self.removals.is_empty()
    }

    pub fn saves_local_first(&self) -> bool {
        self.local_saves == LocalSaves::NotOnServer && self.count(FileAction::Replace) > 0
    }

    pub fn is_latest(&self) -> bool {
        self.server_head.as_ref().is_some_and(|h| h.id == self.version.id)
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn detected(&self) -> &DetectedGame {
        &self.detected
    }

    pub fn aside(&self) -> Option<&AsideInfo> {
        self.aside.as_ref()
    }

    pub(crate) fn base(&self) -> Option<&[Entry]> {
        self.base.as_deref()
    }
}

pub struct PreparedRestore {
    _lock: GameLock,
    plan: RestorePlan,
    report: RestoreReport,
    blobs: StagingDir,
    head: SnapshotSummary,
}

impl PreparedRestore {
    pub fn plan(&self) -> &RestorePlan {
        &self.plan
    }
}

struct StagingDir(PathBuf);

impl Drop for StagingDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Copie locale depuis la zone de préparation, vérifiée : aucun accès réseau pendant la mise en place.
fn stage_writes(plan: &RestorePlan, blobs: &Path, staged: &mut Staged) -> Result<(), RestoreError> {
    for file in plan.files.iter().filter(|f| f.action != FileAction::Same) {
        let Some(target) = file.target.clone() else {
            return Err(RestoreError::Blocked(vec![Blocker::Unresolvable(
                file.entry.path.clone(),
            )]));
        };
        let parent = target
            .parent()
            .ok_or_else(|| RestoreError::Blocked(vec![Blocker::NotAFile(target.clone())]))?;
        files::ensure_dir(parent, file.jail.as_deref(), &mut staged.created_dirs)
            .map_err(io_error(format!("création de {}", parent.display())))?;
        let temp = files::temp_path(parent);
        let copied = copy_and_hash(&blobs.join(file.entry.sha256.to_hex()), &temp);
        staged.writes.push(StagedWrite {
            target,
            temp: temp.clone(),
            sha256: file.entry.sha256,
            size: file.entry.size,
            expect: file.existing.unwrap_or(TargetState::Absent),
        });
        match copied {
            Ok((sha256, size)) if sha256 == file.entry.sha256 && size == file.entry.size => {}
            Ok(_) => return Err(RestoreError::Integrity(temp)),
            Err(error) => return Err(io_error(format!("écriture de {}", temp.display()))(error)),
        }
        files::set_mtime_and_sync(&temp, file.entry.mtime_ms.to_system_time())
            .map_err(io_error(format!("écriture de {}", temp.display())))?;
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    pub game: GameKey,
    pub game_name: String,
    pub version: SnapshotSummary,
    pub added: usize,
    pub replaced: usize,
    pub unchanged: usize,
    pub removed: usize,
    pub saved_first: Option<SnapshotSummary>,
    pub safety_copy: Option<SafetyCopy>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UndoReport {
    pub game: GameKey,
    pub game_name: String,
    pub from: SafetyCopy,
    pub restored_files: usize,
    pub removed_files: usize,
    pub safety_copy: Option<SafetyCopy>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverviewStatus {
    Ready,
    LocalDiffers,
    UpToDate,
    Waiting(Blocker),
    SteamCloud,
    Blocked(Vec<Blocker>),
    Unavailable(String),
}

impl OverviewStatus {
    pub fn is_restorable(&self) -> bool {
        matches!(self, Self::Ready | Self::LocalDiffers)
    }
}

#[derive(Debug, Clone)]
pub struct OverviewEntry {
    pub key: GameKey,
    pub name: String,
    pub version: SnapshotSummary,
    pub status: OverviewStatus,
    pub plan: Option<RestorePlan>,
}

#[derive(Debug, Clone, Default)]
pub struct NewDeviceOverview {
    pub games: Vec<OverviewEntry>,
}

impl NewDeviceOverview {
    pub fn count(&self, wanted: impl Fn(&OverviewStatus) -> bool) -> usize {
        self.games.iter().filter(|g| wanted(&g.status)).count()
    }

    pub fn restorable(&self) -> usize {
        self.count(OverviewStatus::is_restorable)
    }
}

#[derive(Debug, Default)]
pub struct RestoreAllReport {
    pub restored: Vec<RestoreReport>,
    pub failed: Vec<(GameKey, String, RestoreError)>,
}

#[derive(Debug, Error)]
pub enum RestoreError {
    #[error("restauration impossible : {}", list(.0))]
    Blocked(Vec<Blocker>),
    #[error("le serveur n'a encore aucune version de ce jeu")]
    NotOnServer,
    #[error("la version n° {0} n'existe pas, ou plus, sur le serveur")]
    VersionNotFound(u64),
    #[error("la liste des fichiers de la version n° {0} reçue du serveur est abîmée")]
    BadVersion(u64),
    #[error("une sauvegarde ou une restauration de ce jeu est déjà en cours : réessayez dans un instant")]
    Busy,
    #[error(
        "les sauvegardes actuelles de cet appareil n'ont pas pu être envoyées au serveur ({0}) : restauration annulée \
         pour ne rien perdre"
    )]
    NotSavedFirst(String),
    #[error(transparent)]
    Client(#[from] ClientError),
    #[error("téléchargement de {path} impossible : {source}")]
    Download {
        path: LogicalPath,
        #[source]
        source: Box<ClientError>,
    },
    #[error(transparent)]
    Engine(#[from] EngineError),
    #[error(transparent)]
    State(#[from] StateError),
    #[error("{context} : {source}")]
    Io {
        context: String,
        #[source]
        source: io::Error,
    },
    #[error("{} a changé pendant l'opération", .0.display())]
    Changed(PathBuf),
    #[error("{} : le contenu écrit ne correspond pas à la version", .0.display())]
    Integrity(PathBuf),
    #[error("{0}. Rien n'a changé : vos fichiers sont revenus à leur état d'avant")]
    RolledBack(Box<RestoreError>),
    #[error(
        "{cause}. La remise en place automatique est incomplète : vos fichiers d'avant sont gardés dans {}, et \
         l'annulation les remet en place",
        .safety_copy.display()
    )]
    RollbackFailed {
        cause: Box<RestoreError>,
        safety_copy: PathBuf,
    },
    #[error("aucune restauration à annuler pour ce jeu")]
    NothingToUndo,
    #[error("aucun fichier de ce jeu n'est mis de côté sur cet appareil")]
    NothingSetAside,
    #[error("copie de sécurité abîmée : {}", .0.display())]
    SafetyCopyDamaged(PathBuf),
    #[error("tâche interrompue : {0}")]
    Task(String),
}

struct Target {
    version: SnapshotSummary,
    server_head: Option<SnapshotSummary>,
    entries: Vec<Entry>,
    head_entries: Option<Vec<Entry>>,
}

pub(crate) fn millis(duration: Duration) -> i64 {
    i64::try_from(duration.as_millis()).unwrap_or(i64::MAX)
}

fn list(blockers: &[Blocker]) -> String {
    blockers.iter().map(Blocker::to_string).collect::<Vec<_>>().join(" ; ")
}

pub struct Restorer<'a> {
    engine: &'a Engine,
    host: Host,
    probe: Mutex<Box<dyn GameProbe>>,
    retention: Duration,
    lock_wait: Duration,
    registry: RegistryAccess,
}

impl<'a> Restorer<'a> {
    pub fn new(engine: &'a Engine, host: Host, probe: Box<dyn GameProbe>) -> Self {
        Self {
            engine,
            host,
            probe: Mutex::new(probe),
            retention: SAFETY_RETENTION,
            lock_wait: LOCK_WAIT,
            registry: RegistryAccess::system(),
        }
    }

    pub fn with_registry(mut self, registry: RegistryAccess) -> Self {
        self.registry = registry;
        self
    }

    pub fn with_lock_wait(mut self, wait: Duration) -> Self {
        self.lock_wait = wait;
        self
    }

    fn state(&self) -> &Arc<LocalState> {
        self.engine.state()
    }

    pub fn client(&self) -> &ServerClient {
        self.engine.client()
    }

    pub fn running(&self, game: &DetectedGame) -> Result<bool, String> {
        let mut probe = self.probe.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(appid) = game.steam_appid
            && probe.running().map_err(|e| e.to_string())?.contains(&appid)
        {
            return Ok(true);
        }
        if launched_by_steam(game) {
            return Ok(false);
        }
        let hints = ProcessHints::of(game, &self.host);
        probe
            .running_from(&hints.dirs, &hints.prefixes)
            .map_err(|e| e.to_string())
    }

    /// Faux quand rien ne dira si le jeu est ouvert : aucune écriture ne doit alors se faire sans l'utilisateur.
    pub fn watches(&self, game: &DetectedGame) -> bool {
        launched_by_steam(game) || {
            let probe = self.probe.lock().unwrap_or_else(PoisonError::into_inner);
            probe.sees_processes() && !ProcessHints::of(game, &self.host).is_empty()
        }
    }

    pub(crate) async fn lock(&self, game: &GameKey) -> Result<GameLock, RestoreError> {
        lock_game(self.state(), game, self.lock_wait).await
    }

    pub async fn plan_restore(
        &self,
        game: &DetectedGame,
        version: VersionChoice,
        options: RestoreOptions,
    ) -> Result<RestorePlan, RestoreError> {
        let summary = self
            .engine
            .client()
            .game(&game.key)
            .await?
            .ok_or(RestoreError::NotOnServer)?;
        self.plan_from(game, &summary, version, options).await
    }

    pub async fn plan_from(
        &self,
        game: &DetectedGame,
        summary: &GameSummary,
        choice: VersionChoice,
        options: RestoreOptions,
    ) -> Result<RestorePlan, RestoreError> {
        let client = self.engine.client();
        let head = summary.head.clone();
        let version = match choice {
            VersionChoice::Latest => head.clone().ok_or(RestoreError::NotOnServer)?,
            VersionChoice::Seq(seq) => {
                let query = ListSnapshotsQuery {
                    limit: Some(1),
                    before_seq: seq.checked_add(1),
                };
                let list = client.snapshots(&summary.key, &query).await?;
                list.snapshots
                    .into_iter()
                    .find(|s| s.seq == seq)
                    .ok_or(RestoreError::VersionNotFound(seq))?
            }
            VersionChoice::Id(id) => client.snapshot(&summary.key, &id).await?.snapshot,
        };
        let entries = self.version_entries(&version).await?;
        let head_entries = match &head {
            Some(h) if h.id == version.id => Some(entries.clone()),
            Some(h) => Some(self.version_entries(h).await?),
            None => None,
        };
        let target = Target {
            version,
            server_head: head,
            entries,
            head_entries,
        };
        let game = self.current(game, summary).into_owned();
        self.build(game, target, options, None).await
    }

    /// Emplacements arrivés avec cette liste, inconnus du scan.
    pub(crate) fn current<'g>(&self, game: &'g DetectedGame, summary: &GameSummary) -> Cow<'g, DetectedGame> {
        let mut learned = game.clone();
        if !learned.learn(&summary.save_locations, &self.host) {
            return Cow::Borrowed(game);
        }
        let unfollowed = learned.classes.unfollowed();
        let _ = self
            .state()
            .update_shared(&game.key, |shared| shared.unfollowed = unfollowed);
        Cow::Owned(learned)
    }

    /// Récupération de la tête déjà connue, pour les seuls fichiers absents de `base`.
    pub(crate) async fn plan_join(
        &self,
        game: &DetectedGame,
        summary: &GameSummary,
        base: Vec<Entry>,
    ) -> Result<RestorePlan, RestoreError> {
        let head = summary.head.clone().ok_or(RestoreError::NotOnServer)?;
        let entries = self.version_entries(&head).await?;
        let target = Target {
            version: head.clone(),
            server_head: Some(head),
            entries: entries.clone(),
            head_entries: Some(entries),
        };
        let options = RestoreOptions {
            retrieval: true,
            ..RestoreOptions::default()
        };
        self.build(game.clone(), target, options, Some(base)).await
    }

    /// Récupération de la tête comme si `base` était la dernière version connue ici, sans la noter.
    pub async fn plan_aside(
        &self,
        game: &DetectedGame,
        summary: &GameSummary,
        base: Vec<Entry>,
        aside: Option<AsideInfo>,
    ) -> Result<RestorePlan, RestoreError> {
        let head = summary.head.clone().ok_or(RestoreError::NotOnServer)?;
        let entries = self.version_entries(&head).await?;
        let options = RestoreOptions {
            retrieval: true,
            prune: true,
            guarded: true,
            ..RestoreOptions::default()
        };
        let mut plan = self
            .build(
                game.clone(),
                Target {
                    version: head.clone(),
                    server_head: Some(head),
                    entries: entries.clone(),
                    head_entries: Some(entries),
                },
                options,
                Some(base),
            )
            .await?;
        plan.aside = aside;
        Ok(plan)
    }

    /// Lu dans le blob du manifeste : son empreinte est vérifiée, la liste des fichiers aussi.
    pub(crate) async fn version_entries(&self, version: &SnapshotSummary) -> Result<Vec<Entry>, RestoreError> {
        let bytes = self.engine.client().fetch_blob(&version.manifest_sha256).await?;
        let manifest =
            SnapshotManifest::from_canonical_json(&bytes).map_err(|_| RestoreError::BadVersion(version.seq))?;
        if manifest.id != version.id {
            return Err(RestoreError::BadVersion(version.seq));
        }
        Ok(manifest.entries)
    }

    async fn build(
        &self,
        game: DetectedGame,
        target: Target,
        options: RestoreOptions,
        base: Option<Vec<Entry>>,
    ) -> Result<RestorePlan, RestoreError> {
        let Target {
            version,
            server_head,
            entries,
            head_entries,
        } = target;
        let running = self.running(&game);
        let state = Arc::clone(self.state());
        let known_head = match &base {
            Some(base) => Some(base.clone()),
            None => state.head(&game.key)?.map(|h| h.entries),
        };
        let input = plan::PlanInput {
            game,
            host: self.host.clone(),
            version,
            server_head,
            entries,
            head_entries,
            known_head,
            running,
            options,
            registry: self.registry.clone(),
        };
        let mut plan = blocking(move || plan::build(&state, input)).await?;
        plan.base = base;
        Ok(plan)
    }

    pub async fn apply(&self, plan: &RestorePlan) -> Result<RestoreReport, RestoreError> {
        let prepared = self.prepare(plan).await?;
        self.finish(prepared).await
    }

    /// Le plan est refait verrou pris (l'aperçu a pu vieillir) ; tout ce qui passe par le réseau se fait ici,
    /// dans la zone de préparation : abandonner avant `finish` ne laisse rien chez le jeu.
    pub async fn prepare(&self, plan: &RestorePlan) -> Result<PreparedRestore, RestoreError> {
        let lock = self.lock(&plan.game).await?;
        self.prepare_locked(plan, lock).await
    }

    pub(crate) async fn prepare_locked(
        &self,
        plan: &RestorePlan,
        lock: GameLock,
    ) -> Result<PreparedRestore, RestoreError> {
        let mut fresh = self
            .build(
                plan.detected.clone(),
                Target {
                    version: plan.version.clone(),
                    server_head: plan.server_head.clone(),
                    entries: plan.entries.clone(),
                    head_entries: plan.head_entries.clone(),
                },
                plan.options,
                plan.base.clone(),
            )
            .await?;
        fresh.aside = plan.aside.clone();
        if !fresh.blockers.is_empty() {
            return Err(RestoreError::Blocked(fresh.blockers));
        }
        let mut report = RestoreReport {
            game: fresh.game.clone(),
            game_name: fresh.game_name.clone(),
            version: fresh.version.clone(),
            added: fresh.count(FileAction::Add),
            replaced: fresh.count(FileAction::Replace),
            unchanged: fresh.count(FileAction::Same),
            removed: fresh.removals.len(),
            saved_first: None,
            safety_copy: None,
        };
        if fresh.saves_local_first() {
            report.saved_first = self.save_first(&fresh, &lock).await?;
        } else if let Some(error) = self.engine.flush_game_locked(&fresh.game, &lock).await? {
            return Err(RestoreError::NotSavedFirst(error.to_string()));
        }
        let blobs = StagingDir(
            self.state()
                .staging_root()
                .join(format!("restore-{}", uuid::Uuid::new_v4())),
        );
        if fresh.has_changes() {
            self.download(&fresh, &blobs.0).await?;
        }
        let head = if fresh.options.retrieval {
            fresh.version.clone()
        } else {
            match self.engine.client().game(&fresh.game).await {
                Ok(Some(game)) => game.head,
                _ => None,
            }
            .or_else(|| fresh.server_head.clone())
            .unwrap_or_else(|| fresh.version.clone())
        };
        Ok(PreparedRestore {
            _lock: lock,
            plan: fresh,
            report,
            blobs,
            head,
        })
    }

    /// Sans réseau : une fois commencée, la mise en place va au bout, ou remet tout comme avant.
    pub async fn finish(&self, prepared: PreparedRestore) -> Result<RestoreReport, RestoreError> {
        let PreparedRestore {
            _lock: lock,
            plan,
            mut report,
            blobs,
            head,
        } = prepared;
        if plan.has_changes() {
            report.safety_copy = Some(self.write_version(&plan, &blobs.0).await?);
        }
        let state = Arc::clone(self.state());
        let written: Vec<(PathBuf, Sha256, u64)> = plan
            .files
            .iter()
            .filter_map(|f| Some((f.target.clone()?, f.entry.sha256, f.entry.size)))
            .collect();
        blocking(move || apply::remember_hashes(&state, &written)).await?;
        self.state().set_head(
            &plan.game,
            &KnownHead {
                snapshot_id: head.id,
                seq: head.seq,
                entries: plan.entries.clone(),
                updated_at_ms: UnixMillis::now(),
            },
        )?;
        self.purge().await;
        drop(lock);
        drop(blobs);
        Ok(report)
    }

    async fn save_first(&self, plan: &RestorePlan, lock: &GameLock) -> Result<Option<SnapshotSummary>, RestoreError> {
        let outcome = self
            .engine
            .backup_locked(&plan.detected, SnapshotReason::PreRestore, lock)
            .await?;
        match outcome {
            BackupOutcome::Sent(sent) => Ok(Some(sent.snapshot)),
            BackupOutcome::UpToDate | BackupOutcome::Skipped(SkipReason::NoSaves) => Ok(None),
            BackupOutcome::Queued { reason, .. } => Err(RestoreError::NotSavedFirst(reason)),
            BackupOutcome::Skipped(SkipReason::TooManyFiles) => {
                Err(RestoreError::NotSavedFirst("trop de fichiers".into()))
            }
            BackupOutcome::Skipped(SkipReason::KeyCollision) => Err(RestoreError::Blocked(vec![Blocker::KeyCollision])),
            BackupOutcome::Skipped(SkipReason::Busy | SkipReason::Examining) => Err(RestoreError::Busy),
            BackupOutcome::Skipped(SkipReason::IncompleteScan) => Err(RestoreError::NotSavedFirst(
                "la recherche des sauvegardes n'a pas pu tout lire".into(),
            )),
        }
    }

    async fn write_version(&self, plan: &RestorePlan, blobs: &Path) -> Result<SafetyCopy, RestoreError> {
        // Mise de côté : la copie garde tous les fichiers trouvés, même ceux identiques à la version mise en place.
        // Trop grosse pour l'espace libre, elle n'est pas faite : la version envoyée au serveur suffit, et la mise en
        // place garde la copie de sécurité ordinaire.
        let found_size: u64 = plan.base.iter().flatten().map(|e| e.size).sum();
        let aside = plan
            .aside
            .as_ref()
            .filter(|_| fits_kept(self.state().dir(), found_size));
        let keep_all = aside.is_some();
        let touched: Vec<Touched> = plan
            .files
            .iter()
            .filter(|f| f.action != FileAction::Same || keep_all && f.existing.is_some())
            .filter_map(|f| {
                Some(Touched {
                    path: f.target.clone()?,
                    logical: f.entry.path.clone(),
                    jail: f.jail.clone(),
                    state: f.existing.unwrap_or(TargetState::Absent),
                    new_sha256: Some(f.entry.sha256),
                })
            })
            .chain(plan.removals.iter().map(|r| Touched {
                path: r.target.clone(),
                logical: r.entry.path.clone(),
                jail: r.jail.clone(),
                state: r.existing,
                new_sha256: None,
            }))
            .collect();
        let cause = match aside {
            Some(aside) => SafetyCause::SetAside {
                version_id: plan.version.id,
                version_seq: plan.version.seq,
                aside_id: aside.version.id,
                aside_seq: aside.version.seq,
                until_ms: UnixMillis::now().0.saturating_add(millis(ASIDE_RETENTION)),
                taken: false,
            },
            None => SafetyCause::Restore {
                version_id: plan.version.id,
                version_seq: plan.version.seq,
            },
        };
        let header = Header {
            game: plan.game.clone(),
            game_name: plan.game_name.clone(),
            steam_appid: plan.detected.steam_appid,
            cause,
        };
        let state = Arc::clone(self.state());
        let (plan, blobs, access) = (plan.clone(), blobs.to_path_buf(), self.registry.clone());
        blocking(move || {
            let mut pending = safety::create(&state, header, &touched)?;
            pending.record.registry = plan.registry.clone();
            let mut staged = Staged {
                removes: plan
                    .removals
                    .iter()
                    .map(|r| StagedRemove {
                        target: r.target.clone(),
                        expect: r.existing,
                    })
                    .collect(),
                ..Staged::default()
            };
            let ready = stage_writes(&plan, &blobs, &mut staged).and_then(|()| {
                pending.record.created_dirs = staged.created_dirs.clone();
                pending.write()?;
                registry_writes::changes(&plan.registry, &staged, &pending)
            });
            let keys = match ready {
                Ok(keys) => keys,
                Err(error) => {
                    staged.discard();
                    pending.discard();
                    return Err(error);
                }
            };
            commit_with_registry(&access, &keys, &staged, pending, &apply::no_hook)
        })
        .await
    }

    async fn download(&self, plan: &RestorePlan, dir: &Path) -> Result<(), RestoreError> {
        tokio::fs::create_dir_all(dir)
            .await
            .map_err(io_error(format!("création de {}", dir.display())))?;
        let client = self.engine.client();
        let mut done = BTreeSet::new();
        for file in plan.files.iter().filter(|f| f.action != FileAction::Same) {
            if file.target.is_none() {
                return Err(RestoreError::Blocked(vec![Blocker::Unresolvable(
                    file.entry.path.clone(),
                )]));
            }
            if !done.insert(file.entry.sha256) {
                continue;
            }
            let staged = dir.join(file.entry.sha256.to_hex());
            let size = client
                .download_blob(&file.entry.sha256, &staged)
                .await
                .map_err(|source| RestoreError::Download {
                    path: file.entry.path.clone(),
                    source: Box::new(source),
                })?;
            if size != file.entry.size {
                return Err(RestoreError::Integrity(staged));
            }
        }
        Ok(())
    }

    pub async fn undo_last_restore(&self, game: &GameKey) -> Result<UndoReport, RestoreError> {
        undo_with(
            self.state(),
            game,
            |appid| {
                let mut probe = self.probe.lock().unwrap_or_else(PoisonError::into_inner);
                steam_running(probe.as_mut(), appid)
            },
            self.lock_wait,
            self.retention,
            &self.registry,
        )
        .await
    }

    pub fn safety_copies(&self) -> Vec<SafetyCopy> {
        safety_copies(self.state())
    }

    pub async fn new_device_overview(&self, games: &[DetectedGame]) -> Result<NewDeviceOverview, RestoreError> {
        let list = self.engine.client().games().await?;
        let mut overview = NewDeviceOverview::default();
        for summary in list.games {
            let Some(version) = summary.head.clone() else {
                continue;
            };
            // « Tout restaurer » n'affiche pas l'aperçu de chaque jeu : mêmes garde-fous que sans aperçu.
            let options = RestoreOptions {
                guarded: true,
                ..RestoreOptions::default()
            };
            let (status, plan) = match local_game(games, &summary) {
                None => (OverviewStatus::Waiting(Blocker::NotInstalled), None),
                Some(game) => match self.plan_from(game, &summary, VersionChoice::Latest, options).await {
                    Ok(plan) => (status_of(&plan), Some(plan)),
                    Err(RestoreError::Client(error)) if error.is_unreachable() || error.needs_user() => {
                        return Err(error.into());
                    }
                    Err(error) => (OverviewStatus::Unavailable(error.to_string()), None),
                },
            };
            overview.games.push(OverviewEntry {
                key: summary.key,
                name: summary.name,
                version,
                status,
                plan,
            });
        }
        overview
            .games
            .sort_by(|a, b| (a.name.to_lowercase(), &a.key).cmp(&(b.name.to_lowercase(), &b.key)));
        Ok(overview)
    }

    pub async fn restore_all(
        &self,
        overview: &NewDeviceOverview,
        mut on_done: impl FnMut(&OverviewEntry, &Result<RestoreReport, RestoreError>),
    ) -> RestoreAllReport {
        let mut report = RestoreAllReport::default();
        for entry in &overview.games {
            let Some(plan) = entry.plan.as_ref().filter(|_| entry.status.is_restorable()) else {
                continue;
            };
            let result = self.apply(plan).await;
            on_done(entry, &result);
            match result {
                Ok(done) => report.restored.push(done),
                Err(error) => report.failed.push((entry.key.clone(), entry.name.clone(), error)),
            }
        }
        report
    }

    async fn purge(&self) {
        purge(self.state(), self.retention).await;
    }
}

/// L'état actuel est gardé à son tour : l'annulation s'annule aussi.
pub async fn undo_last_restore(
    state: &Arc<LocalState>,
    game: &GameKey,
    probe: &mut dyn GameProbe,
) -> Result<UndoReport, RestoreError> {
    let running = |appid: Option<u32>| steam_running(probe, appid);
    undo_with(
        state,
        game,
        running,
        LOCK_WAIT,
        SAFETY_RETENTION,
        &RegistryAccess::system(),
    )
    .await
}

fn steam_running(probe: &mut dyn GameProbe, appid: Option<u32>) -> Result<bool, String> {
    match appid {
        Some(appid) => probe
            .running()
            .map(|running| running.contains(&appid))
            .map_err(|e| e.to_string()),
        None => Ok(false),
    }
}

async fn undo_with(
    state: &Arc<LocalState>,
    game: &GameKey,
    running: impl FnOnce(Option<u32>) -> Result<bool, String>,
    lock_wait: Duration,
    retention: Duration,
    registry: &RegistryAccess,
) -> Result<UndoReport, RestoreError> {
    let _lock = lock_game(state, game, lock_wait).await?;
    let (shared, key) = (Arc::clone(state), game.clone());
    let (dir, record) = blocking(move || Ok(safety::latest(&shared, &key)))
        .await?
        .ok_or(RestoreError::NothingToUndo)?;
    match running(record.steam_appid) {
        Ok(false) => {}
        Ok(true) => return Err(RestoreError::Blocked(vec![Blocker::GameRunning])),
        Err(error) => return Err(RestoreError::Blocked(vec![Blocker::RunningUnknown(error)])),
    }
    let (shared, access) = (Arc::clone(state), registry.clone());
    let report = blocking(move || apply::undo(&shared, &dir, record, &apply::no_hook, &access)).await?;
    purge(state, retention).await;
    Ok(report)
}

/// Le registre est écrit d'abord : s'il refuse, aucun fichier n'a bougé ; si les fichiers échouent, il est remis.
fn commit_with_registry(
    access: &RegistryAccess,
    keys: &[registry_writes::Change],
    staged: &Staged,
    mut pending: safety::Pending,
    hook: apply::Hook<'_>,
) -> Result<SafetyCopy, RestoreError> {
    if let Err(error) = registry_writes::apply(access, keys, &pending.dir) {
        staged.discard();
        if !matches!(error, RestoreError::RollbackFailed { .. }) {
            pending.discard();
        }
        return Err(error);
    }
    match apply::commit(staged, &pending, hook) {
        Ok(()) => {
            let _ = pending.finish();
            Ok(pending.info())
        }
        Err(error) if !registry_writes::revert(access, keys) => Err(RestoreError::RollbackFailed {
            safety_copy: pending.dir.clone(),
            cause: Box::new(match error {
                RestoreError::RolledBack(cause) => *cause,
                other => other,
            }),
        }),
        Err(error @ RestoreError::RolledBack(_)) => {
            pending.discard();
            Err(error)
        }
        Err(error) => Err(error),
    }
}

async fn lock_game(state: &LocalState, game: &GameKey, wait: Duration) -> Result<GameLock, RestoreError> {
    state
        .lock_game_within(game, wait.max(BRIEF_LOCK_WAIT))
        .await?
        .ok_or(RestoreError::Busy)
}

async fn purge(state: &Arc<LocalState>, retention: Duration) {
    let state = Arc::clone(state);
    let _ = blocking(move || Ok(safety::purge(&state, retention))).await;
}

pub fn safety_copies(state: &LocalState) -> Vec<SafetyCopy> {
    safety::all(state)
        .iter()
        .map(|(dir, record)| safety::info(dir, record))
        .collect()
}

pub(crate) fn local_game<'g>(games: &'g [DetectedGame], summary: &GameSummary) -> Option<&'g DetectedGame> {
    let matching: Vec<&DetectedGame> = games
        .iter()
        .filter(|g| g.key == summary.key || summary.aliases.contains(&g.key) || g.aliases.contains(&summary.key))
        .collect();
    matching
        .iter()
        .find(|g| g.installed)
        .or_else(|| matching.first())
        .copied()
}

fn status_of(plan: &RestorePlan) -> OverviewStatus {
    if plan.blockers.contains(&Blocker::SteamCloud) {
        return OverviewStatus::SteamCloud;
    }
    if let Some(waiting) = plan.blockers.iter().find(|b| b.is_waiting()) {
        return OverviewStatus::Waiting(waiting.clone());
    }
    if !plan.blockers.is_empty() {
        return OverviewStatus::Blocked(plan.blockers.clone());
    }
    if !plan.has_changes() {
        OverviewStatus::UpToDate
    } else if plan.saves_local_first() {
        OverviewStatus::LocalDiffers
    } else {
        OverviewStatus::Ready
    }
}

async fn blocking<T: Send + 'static>(
    task: impl FnOnce() -> Result<T, RestoreError> + Send + 'static,
) -> Result<T, RestoreError> {
    tokio::task::spawn_blocking(task)
        .await
        .map_err(|e| RestoreError::Task(e.to_string()))?
}

/// Part de l'espace libre que la copie d'une mise de côté peut prendre.
const KEPT_SHARE: u64 = 10;

fn fits_kept(dir: &Path, size: u64) -> bool {
    fs4::available_space(dir).is_ok_and(|free| size <= free / KEPT_SHARE)
}
