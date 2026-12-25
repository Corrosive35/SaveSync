use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use savesync_core::api::{
    CreateSnapshotRequest, GameSummary, ListSnapshotsQuery, SnapshotSummary, UpdateGameRequest, UpdateSnapshotRequest,
};
use savesync_core::snapshot::Entry;
use savesync_core::{GameKey, Sha256, SnapshotId, SnapshotReason, UnixMillis};

use crate::detect::{DetectedGame, FileClass, Host, SCAN_LOG_FILE};
use crate::engine::watch::GameProbe;
use crate::engine::{BackupOutcome, Engine, is_archive_version};
use crate::launch::Log;
use crate::restore::plan::hash_with_cache;
use crate::restore::{
    ASIDE_RETENTION, Blocker, PreparedRestore, RestoreError, RestoreOptions, RestoreReport, Restorer, SafetyCause,
    VersionChoice, millis,
};
use crate::state::{AsideKind, BRIEF_LOCK_WAIT, FreshFile, KnownHead, LocalState, Retrieval, SetAside, StateError};

pub mod aside;
mod check;
pub mod decide;
pub mod live;
pub mod prefill;
pub mod review;
#[cfg(test)]
mod tests;

pub use check::{CheckReport, Checker};
pub use decide::{Decision, Guards, Hold, LocalSide, ServerSide};

pub const CHECK_INTERVAL: Duration = Duration::from_secs(120);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncMode {
    Background {
        running: bool,
        reinstalled: bool,
    },
    BeforeLaunch {
        reinstalled: bool,
    },
    /// Geste de l'utilisateur dans l'app (dossier tout juste choisi) : comme `Background`, sans exiger de voir le jeu.
    Requested,
    /// Réponse « Celles du serveur » donnée dans l'app : la table s'applique, sans exiger de voir le jeu.
    Answered,
    Manual,
}

impl SyncMode {
    /// Seules les décisions prises sans geste de l'utilisateur examinent l'origine des fichiers.
    fn automatic(self) -> bool {
        matches!(
            self,
            Self::Background { .. } | Self::BeforeLaunch { .. } | Self::Answered
        )
    }

    fn reinstalled(self) -> bool {
        matches!(
            self,
            Self::Background { reinstalled: true, .. } | Self::BeforeLaunch { reinstalled: true }
        )
    }
}

/// Le jeu, ou un outil, s'en sert peut-être encore. SaveSync remet les dates d'origine : ce qu'il écrit paraît ancien.
pub const RECENT_WRITE: Duration = Duration::from_secs(120);

fn recently_written(game: &DetectedGame, now: SystemTime, data_dir: &Path) -> bool {
    let mut recent = false;
    for file in game
        .files
        .iter()
        .filter(|f| game.classes.class(&f.logical) == FileClass::Save)
    {
        let Some(modified) = file.modified else {
            continue;
        };
        match now.duration_since(modified) {
            Ok(age) => recent |= age < RECENT_WRITE,
            // Horloge décalée ou archive : une date à venir ne retient rien.
            Err(_) => {
                static LOGGED: std::sync::Mutex<BTreeSet<PathBuf>> = std::sync::Mutex::new(BTreeSet::new());
                let first = LOGGED
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(file.path.clone());
                if first {
                    Log::named(data_dir, SCAN_LOG_FILE).write(&format!(
                        "« {} » : {} est daté dans le futur, compté comme ancien",
                        game.name,
                        file.path.display()
                    ));
                }
            }
        }
    }
    recent
}

#[cfg(windows)]
fn locked_save(game: &DetectedGame) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    const ERROR_SHARING_VIOLATION: i32 = 32;
    game.files
        .iter()
        .filter(|f| game.classes.class(&f.logical) == FileClass::Save)
        .any(|f| {
            std::fs::OpenOptions::new()
                .read(true)
                .share_mode(0)
                .open(&f.path)
                .is_err_and(|e| e.raw_os_error() == Some(ERROR_SHARING_VIOLATION))
        })
}

#[cfg(not(windows))]
fn locked_save(_game: &DetectedGame) -> bool {
    false
}

/// Ouvrir une save sans partage gênerait le jeu qui démarre : seulement juste avant d'écrire.
pub(crate) fn probes_lock(decision: Decision, hold: Option<Hold>, mode: SyncMode) -> bool {
    hold.is_none()
        && matches!(decision, Decision::Retrieve | Decision::Recover | Decision::SetAside)
        && matches!(mode, SyncMode::Background { running: false, .. } | SyncMode::Answered)
}

const MAX_CHAIN_PAGES: usize = 50;
/// Clé du réglage qui date la première retenue `RecentWrite` d'une partie non vue, par jeu.
pub const FORCED_SEND_KEY: &str = "sync.both_recent.";
pub const FORCED_SEND_EVERY: Duration = Duration::from_secs(30 * 60);

/// Jeux apparus parmi les jeux installés depuis le dernier scan noté ; la liste notée devient celle-ci.
pub fn note_installed(state: &LocalState, games: &[DetectedGame]) -> Result<BTreeSet<GameKey>, StateError> {
    let now: BTreeSet<GameKey> = games.iter().filter(|g| g.installed).map(|g| g.key.clone()).collect();
    state.note_installed(&now)
}

#[derive(Debug, Clone)]
pub struct Evaluation {
    pub decision: Decision,
    pub hold: Option<Hold>,
    pub head: Option<SnapshotSummary>,
    local_side: LocalSide,
    head_entries: Option<Vec<Entry>>,
    recover: Option<(SnapshotSummary, Vec<Entry>)>,
    aside: Option<aside::AsidePlan>,
    /// La tête n'a changé que des fichiers que cet appareil ne suit pas : l'envoi d'ici se recale dessus, sans conflit.
    advance: bool,
    joining: Joining,
}

/// Fichiers de la version connue dont l'emplacement vient d'être suivi ici.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Joining {
    Nothing,
    /// Absents ici : la version connue sans eux.
    Missing(Vec<Entry>),
    /// Un autre contenu est déjà ici : aucune version connue ne le décrit.
    Differs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AsideDone {
    pub kind: AsideKind,
    pub version: SnapshotSummary,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Retrieved {
    pub report: RestoreReport,
    pub from_device: Option<String>,
    pub aside: Option<AsideDone>,
    /// Mise en place dans un prefix Proton que le jeu n'avait pas encore créé.
    pub prefilled: bool,
}

#[derive(Debug)]
pub enum SyncOutcome {
    UpToDate,
    Retrieved(Box<Retrieved>),
    Adopted,
    Held(Hold),
    Blocked(Vec<Blocker>),
    /// Laissé à la sauvegarde habituelle (fin de partie, rattrapage).
    NeedsSend,
    BothChanged,
    Sent(BackupOutcome),
    /// Fichiers gardés dans les versions, sans mise en place (Steam Cloud, jeu rouvert, budget dépassé…).
    SetAside {
        done: Box<AsideDone>,
        then: Box<SyncOutcome>,
    },
}

impl SyncOutcome {
    pub fn retry(&self) -> bool {
        match self {
            Self::SetAside { then, .. } => then.retry(),
            Self::Held(hold) => hold.is_temporary(),
            // Pas `LocalChanged` : la sauvegarde de ce changement fera bouger la tête, sinon ce serait un scan toutes les 2 min.
            Self::Blocked(blockers) => blockers
                .iter()
                .any(|b| matches!(b, Blocker::GameRunning | Blocker::RunningUnknown(_))),
            _ => false,
        }
    }
}

/// `Ready` : tout est téléchargé dans la zone de préparation, il ne reste que la mise en place locale.
pub enum Step {
    Done(SyncOutcome),
    Ready(Box<PreparedRestore>),
}

#[derive(Debug, Clone)]
pub struct ReviewSides {
    pub head: SnapshotSummary,
    pub other: Option<SnapshotSummary>,
    pub here: Option<SnapshotId>,
}

#[derive(Debug)]
pub struct KeepReport {
    pub kept: SnapshotSummary,
    pub created: Option<SnapshotSummary>,
    pub restored: Option<RestoreReport>,
    pub not_written: Vec<Blocker>,
}

/// App fermée pendant la désinstallation : seule la date d'installation, plus récente que les dernières saves vues,
/// distingue un jeu réinstallé d'un jeu dont les saves ont disparu.
fn reinstalled_while_away(
    state: &LocalState,
    game: &DetectedGame,
    local: &[Entry],
    base: Option<&KnownHead>,
) -> Result<bool, RestoreError> {
    let Some(base) = base else {
        return Ok(false);
    };
    if !game.installed || game.classes.has_saves(local) {
        return Ok(false);
    }
    let Some(installed) = installed_at(game) else {
        return Ok(false);
    };
    let seen = state
        .presences()?
        .get(&game.key)
        .and_then(|p| p.last_seen_ms)
        .unwrap_or(base.updated_at_ms.0);
    Ok(UnixMillis::from_system_time(installed).0 > seen)
}

fn installed_at(game: &DetectedGame) -> Option<std::time::SystemTime> {
    let dir = game.install_dir.as_deref()?;
    let manifest = game.steam_appid.and_then(|appid| {
        let steamapps = dir.parent()?.parent()?;
        Some(steamapps.join(format!("appmanifest_{appid}.acf")))
    });
    manifest
        .and_then(|path| std::fs::metadata(path).ok())
        .or_else(|| std::fs::metadata(dir).ok())
        .and_then(|m| m.modified().ok())
}

pub struct Syncer<'a> {
    engine: &'a Engine,
    restorer: Restorer<'a>,
}

impl<'a> Syncer<'a> {
    pub fn new(engine: &'a Engine, host: Host, probe: Box<dyn GameProbe>) -> Self {
        Self {
            engine,
            restorer: Restorer::new(engine, host, probe),
        }
    }

    pub fn with_lock_wait(mut self, wait: Duration) -> Self {
        self.restorer = self.restorer.with_lock_wait(wait);
        self
    }

    pub fn with_registry(mut self, registry: crate::registry::RegistryAccess) -> Self {
        self.restorer = self.restorer.with_registry(registry);
        self
    }

    pub fn restorer(&self) -> &Restorer<'a> {
        &self.restorer
    }

    fn state(&self) -> &Arc<LocalState> {
        self.engine.state()
    }

    /// Rien n'est écrit : seulement la décision et ce qui la retient.
    pub async fn evaluate(
        &self,
        game: &DetectedGame,
        server: Option<&GameSummary>,
        mode: SyncMode,
    ) -> Result<Evaluation, RestoreError> {
        let state = Arc::clone(self.state());
        let current = server.map(|s| self.restorer.current(game, s));
        let mut game = current.as_deref().unwrap_or(game);
        let mut base = state.head(&game.key)?;
        let head = server.and_then(|s| s.head.clone());
        let mut joining = Joining::Nothing;
        if mode != SyncMode::Manual
            && !game.steam_cloud
            && let (Some(base), Some(head)) = (&base, &head)
            && base.snapshot_id == head.id
            && state.queued_for(&game.key)?.is_empty()
        {
            joining = self.joining(game, &base.entries).await?;
        }
        let joined;
        if joining == Joining::Differs {
            joined = game.joined();
            game = &joined;
            base = None;
        }
        let local = local_entries(&state, game).await?;
        let local_side = decide::local_side(&local, base.as_ref().map(|b| b.entries.as_slice()), &game.classes);
        let server_side = decide::server_side(head.as_ref().map(|h| h.id), base.as_ref().map(|b| b.snapshot_id));
        let reinstalled =
            mode.reinstalled() || mode.automatic() && reinstalled_while_away(&state, game, &local, base.as_ref())?;
        let mut decision = decide::decide(local_side, server_side, false, reinstalled);
        if decision == Decision::Nothing && matches!(joining, Joining::Missing(_)) {
            decision = Decision::Retrieve;
        }
        if mode == SyncMode::Manual
            && matches!(decision, Decision::Nothing | Decision::Adopt)
            && !game.shared.joining.is_empty()
        {
            decision = Decision::Send;
        }
        let mut advance = false;
        let mut head_entries = None;
        let (mut recover, mut set_aside, mut wait) = (None, None, None);
        if decision == Decision::BothChanged
            && let Some(head) = &head
        {
            let entries = self.restorer.version_entries(head).await?;
            let is_head = game.classes.same_saves(&entries, &local);
            decision = decide::decide(local_side, server_side, is_head, reinstalled);
            let elsewhere_only = match &base {
                Some(base) => game.classes.same_saves(&base.entries, &entries),
                None => game.classes.has_elsewhere(&entries) && !game.classes.has_saves(&entries),
            };
            if !is_head && !game.steam_cloud && elsewhere_only {
                decision = Decision::Send;
                advance = true;
            } else if !is_head
                && base.is_none()
                && !game.steam_cloud
                && mode.automatic()
                && let Some(summary) = server
            {
                match self.without_base(game, summary, &local, mode).await? {
                    aside::Found::Recover(found) => {
                        decision = Decision::Recover;
                        recover = Some(*found);
                    }
                    aside::Found::SetAside(plan) => {
                        decision = Decision::SetAside;
                        set_aside = Some(*plan);
                    }
                    aside::Found::Wait(hold) => {
                        decision = Decision::SetAside;
                        wait = Some(hold);
                    }
                    aside::Found::BothKept => {}
                }
            }
            head_entries = Some(entries);
        }
        if game.steam_cloud && decision == Decision::BothChanged {
            decision = Decision::Send;
        }
        // Une archive qui descend directement de la base ne fait rien perdre : récupération ordinaire.
        if !game.steam_cloud
            && matches!(decision, Decision::Retrieve | Decision::Recover)
            && let (Some(head), Some(base)) = (&head, &base)
            && is_archive_version(head)
            && !self.descends_from(&game.key, head, base.snapshot_id).await
            && !self.base_is_archive(&game.key, base.snapshot_id).await
        {
            decision = Decision::BothChanged;
        }
        let guards = Guards {
            auto_disabled: mode != SyncMode::Manual && !state.auto_retrieve()?,
            steam_cloud: game.steam_cloud || game.cloud.doubt,
            // Un appareil resté sur un ancêtre de la tête la prend ; celui dont la partie est l'un des deux côtés reste
            // retenu, sinon sa partie serait remplacée sans qu'il l'ait choisi.
            review: server.is_some_and(|s| s.needs_review)
                && !(local_side == decide::LocalSide::SameAsBase
                    && match (&head, &base) {
                        // Déjà la base : il ne peut manquer que des fichiers d'un emplacement tout juste suivi.
                        (Some(head), Some(base)) => {
                            head.id == base.snapshot_id || self.descends_from(&game.key, head, base.snapshot_id).await
                        }
                        _ => false,
                    }),
            running: matches!(mode, SyncMode::Background { running: true, .. }),
            queued: !state.queued_for(&game.key)?.is_empty(),
            unwatched: matches!(mode, SyncMode::Background { .. }) && !self.restorer.watches(game),
            incomplete_scan: mode != SyncMode::Manual && game.incomplete,
            missing: mode != SyncMode::Manual
                && !reinstalled
                && game.installed
                && base.is_some()
                && !game.classes.has_saves(&local),
            recent_write: matches!(mode, SyncMode::Background { .. } | SyncMode::Answered)
                && recently_written(game, SystemTime::now(), state.dir()),
        };
        if mode != SyncMode::Manual
            && matches!(decision, Decision::Retrieve | Decision::Recover | Decision::SetAside)
            && game.classes.has_saves(&local)
            && let Some(head) = &head
        {
            let entries = match head_entries.take() {
                Some(entries) => entries,
                None => self.restorer.version_entries(head).await?,
            };
            if !game.classes.has_saves(&entries) {
                wait = wait.or(Some(Hold::NoSavesInVersion));
            }
            head_entries = Some(entries);
        }
        let mut hold = if game.truncated {
            Some(Hold::TooManyFiles)
        } else {
            wait.or_else(|| decide::hold(decision, guards))
        };
        if probes_lock(decision, hold, mode) && locked_save(game) {
            hold = Some(Hold::Locked);
        }
        Ok(Evaluation {
            decision,
            hold,
            head,
            local_side,
            head_entries,
            recover,
            aside: set_aside,
            advance,
            joining,
        })
    }

    /// Chaîne coupée (version purgée, serveur injoignable) ou abîmée (boucle) : pas d'ancêtre prouvé, la retenue reste.
    async fn descends_from(&self, key: &GameKey, head: &SnapshotSummary, base: SnapshotId) -> bool {
        let mut parents: std::collections::HashMap<SnapshotId, Option<SnapshotId>> = std::collections::HashMap::new();
        let mut walked = std::collections::HashSet::from([head.id]);
        let mut before_seq = Some(head.seq);
        let mut pages = 0;
        let mut current = head.parent;
        while let Some(id) = current {
            if id == base {
                return true;
            }
            if let Some(parent) = parents.get(&id) {
                if !walked.insert(id) {
                    return false;
                }
                current = *parent;
                continue;
            }
            let Some(before) = before_seq.filter(|_| pages < MAX_CHAIN_PAGES) else {
                return false;
            };
            pages += 1;
            let query = ListSnapshotsQuery {
                limit: None,
                before_seq: Some(before),
            };
            let Ok(page) = self.engine.client().snapshots(key, &query).await else {
                return false;
            };
            before_seq = page.snapshots.iter().map(|s| s.seq).min();
            parents.extend(page.snapshots.iter().map(|s| (s.id, s.parent)));
            if before_seq.is_none() && !parents.contains_key(&id) {
                return false;
            }
        }
        false
    }

    /// Partie que rien d'autre n'enverra, avec les précautions d'une récupération : jeu fermé, fichiers libres
    /// et stables. Un fichier réécrit sans arrêt part quand même, au plus une fois par période et par jeu, pour que deux
    /// appareils ne se répondent pas en boucle.
    async fn send_unseen(&self, game: &DetectedGame) -> Result<SyncOutcome, RestoreError> {
        match self.restorer.running(game) {
            Ok(false) => {}
            Ok(true) => return Ok(SyncOutcome::Held(Hold::Running)),
            Err(error) => return Ok(SyncOutcome::Blocked(vec![Blocker::RunningUnknown(error)])),
        }
        if locked_save(game) {
            return Ok(SyncOutcome::Held(Hold::Locked));
        }
        let state = self.state();
        let key = format!("{FORCED_SEND_KEY}{}", game.key);
        if recently_written(game, SystemTime::now(), state.dir()) {
            let now = UnixMillis::now().0;
            let since = state.setting(&key)?.and_then(|text| text.parse::<i64>().ok());
            if since.is_some_and(|since| now - since < FORCED_SEND_EVERY.as_millis() as i64) {
                return Ok(SyncOutcome::Held(Hold::RecentWrite));
            }
            state.set_setting(&key, &now.to_string())?;
            if since.is_none() {
                return Ok(SyncOutcome::Held(Hold::RecentWrite));
            }
        } else {
            state.remove_setting(&key)?;
        }
        Ok(SyncOutcome::Sent(self.engine.backup(game, SnapshotReason::Auto).await?))
    }

    async fn base_is_archive(&self, key: &GameKey, base: SnapshotId) -> bool {
        self.engine
            .client()
            .snapshot(key, &base)
            .await
            .is_ok_and(|detail| is_archive_version(&detail.snapshot))
    }

    pub async fn sync_game(
        &self,
        game: &DetectedGame,
        server: Option<&GameSummary>,
        mode: SyncMode,
    ) -> Result<SyncOutcome, RestoreError> {
        if game.key_collision {
            return Ok(SyncOutcome::Blocked(vec![Blocker::KeyCollision]));
        }
        let evaluation = self.evaluate(game, server, mode).await?;
        self.act(game, server, evaluation, mode).await
    }

    pub async fn act(
        &self,
        game: &DetectedGame,
        server: Option<&GameSummary>,
        evaluation: Evaluation,
        mode: SyncMode,
    ) -> Result<SyncOutcome, RestoreError> {
        match self.prepare_act(game, server, evaluation, mode).await? {
            Step::Done(outcome) => Ok(outcome),
            Step::Ready(prepared) => self.finish(game, *prepared).await,
        }
    }

    /// Une récupération retenue un moment n'est jamais oubliée ; elle tombe quand la base rejoint la tête.
    fn track_pending(&self, game: &DetectedGame, evaluation: &Evaluation, mode: SyncMode) -> Result<(), StateError> {
        // Rien de joué depuis la base, jeu fermé : un lancement hors ligne ou sans la dernière partie ne compte plus.
        if evaluation.local_side != LocalSide::Changed && !matches!(mode, SyncMode::Background { running: true, .. }) {
            self.state().clear_launch_session(&game.key)?;
        }
        let base = self.state().head(&game.key)?.map(|b| b.snapshot_id);
        let Some(head) = &evaluation.head else {
            return self.state().clear_pending_pull(&game.key);
        };
        if base == Some(head.id) {
            return self.state().clear_pending_pull(&game.key);
        }
        let waiting = matches!(evaluation.decision, Decision::Retrieve | Decision::Recover)
            && evaluation.hold.is_some_and(|hold| {
                hold.is_temporary() && !matches!(hold, Hold::Disabled | Hold::FirstLinkPending | Hold::Busy)
            });
        if let Some(hold) = evaluation.hold.filter(|_| waiting) {
            self.state()
                .note_pending_pull(&game.key, head.id, head.seq, crate::launch::hold_text(hold))?;
        }
        Ok(())
    }

    /// Les deux parties restent : la partie d'ici partira en conflit au lieu d'attendre une mise de côté qui ne
    /// viendra pas.
    fn keep_both(&self, game: &DetectedGame) -> Result<(), StateError> {
        self.state().note_played_here(&game.key)
    }

    pub async fn prepare_act(
        &self,
        game: &DetectedGame,
        server: Option<&GameSummary>,
        evaluation: Evaluation,
        mode: SyncMode,
    ) -> Result<Step, RestoreError> {
        let current = server.map(|s| self.restorer.current(game, s));
        let mut game = current.as_deref().unwrap_or(game);
        let joined;
        if evaluation.joining == Joining::Differs {
            let Some(_lock) = self.state().lock_game_within(&game.key, BRIEF_LOCK_WAIT).await? else {
                return Ok(Step::Done(SyncOutcome::Held(Hold::Busy)));
            };
            self.engine.forget_head(game)?;
            self.forget_joining(game)?;
            joined = game.joined();
            game = &joined;
        }
        if let Some((version, entries)) = &evaluation.recover {
            let Some(_lock) = self.state().lock_game_within(&game.key, BRIEF_LOCK_WAIT).await? else {
                return Ok(Step::Done(SyncOutcome::Held(Hold::Busy)));
            };
            self.state().set_head(
                &game.key,
                &KnownHead {
                    snapshot_id: version.id,
                    seq: version.seq,
                    entries: entries.clone(),
                    updated_at_ms: UnixMillis::now(),
                },
            )?;
        }
        self.track_pending(game, &evaluation, mode)?;
        // Un jeu désinstallé ne peut pas être joué : son installation lèvera l'attente.
        let without_base =
            mode.automatic() && game.installed && !game.steam_cloud && self.state().head(&game.key)?.is_none();
        let both_kept = match (evaluation.decision, evaluation.hold) {
            (Decision::BothChanged, _) => true,
            (Decision::Send, _) => evaluation.advance,
            (Decision::SetAside, Some(hold)) => hold.never_lifts(),
            _ => false,
        };
        if without_base && both_kept {
            self.keep_both(game)?;
        }
        if let Some(hold) = evaluation.hold {
            return Ok(Step::Done(SyncOutcome::Held(hold)));
        }
        let outcome = match evaluation.decision {
            Decision::Nothing => SyncOutcome::UpToDate,
            Decision::Adopt => self.adopt(game, evaluation).await?,
            Decision::Retrieve | Decision::Recover => match (server, &evaluation.head) {
                (Some(summary), Some(_)) => {
                    return match evaluation.joining {
                        Joining::Missing(base) => self.prepare_join(&game.joined(), summary, base).await,
                        _ => self.prepare_retrieval(game, summary).await,
                    };
                }
                _ => SyncOutcome::UpToDate,
            },
            Decision::SetAside => match (server, evaluation.aside) {
                (Some(summary), Some(plan)) => {
                    let step = self.prepare_aside(game, summary, plan).await?;
                    if without_base
                        && let Step::Done(SyncOutcome::Blocked(blockers)) = &step
                        && !SyncOutcome::Blocked(blockers.clone()).retry()
                        && !blockers.iter().all(Blocker::is_waiting)
                    {
                        self.keep_both(game)?;
                    }
                    return Ok(step);
                }
                _ => SyncOutcome::UpToDate,
            },
            Decision::Send | Decision::BothChanged if mode == SyncMode::Manual => {
                SyncOutcome::Sent(self.engine.backup(game, SnapshotReason::Manual).await?)
            }
            // Jeu fermé, rien en file : rien d'autre n'enverra cette partie (fin de partie non vue, jeu hors Steam). Les
            // deux sont gardées en conflit, sauf si l'envoi peut se recaler sur la tête ; la base devient la partie d'ici,
            // l'examen suivant ne renvoie rien.
            Decision::BothChanged | Decision::Send
                if (evaluation.decision == Decision::BothChanged || evaluation.advance)
                    && matches!(mode, SyncMode::Background { running: false, .. } | SyncMode::Answered)
                    && self.state().queued_for(&game.key)?.is_empty() =>
            {
                self.send_unseen(game).await?
            }
            Decision::Send => SyncOutcome::NeedsSend,
            Decision::BothChanged => SyncOutcome::BothChanged,
        };
        Ok(Step::Done(outcome))
    }

    /// Le jeu a pu être relancé pendant les téléchargements : sonde juste avant d'écrire, sinon rien n'est écrit.
    pub async fn finish(&self, game: &DetectedGame, prepared: PreparedRestore) -> Result<SyncOutcome, RestoreError> {
        let done = prepared.plan().aside().map(|a| AsideDone {
            kind: a.kind,
            version: a.version.clone(),
        });
        let newest = prepared.plan().base().and_then(aside::newest);
        let prefilled = game.proton_prefix.is_none()
            && game.pending_prefix.as_ref().is_some_and(|pending| {
                prepared
                    .plan()
                    .files
                    .iter()
                    .any(|f| f.target.as_ref().is_some_and(|t| t.starts_with(&pending.dir)))
            });
        let fresh: Option<Vec<FreshFile>> = (done.is_some() || !game.classes.has_saves_in(&game.files)).then(|| {
            prepared
                .plan()
                .files
                .iter()
                .filter(|f| game.classes.class(&f.entry.path) == FileClass::Save)
                .filter_map(|f| {
                    Some(FreshFile {
                        entry: f.entry.clone(),
                        path: f.target.clone()?,
                    })
                })
                .collect()
        });
        let wrap = |then: SyncOutcome| match &done {
            Some(done) => SyncOutcome::SetAside {
                done: Box::new(done.clone()),
                then: Box::new(then),
            },
            None => then,
        };
        match self.restorer.running(game) {
            Ok(false) => {}
            Ok(true) => return Ok(wrap(SyncOutcome::Held(Hold::Running))),
            Err(error) => return Ok(wrap(SyncOutcome::Blocked(vec![Blocker::RunningUnknown(error)]))),
        }
        let joins = prepared.plan().base().is_some() && done.is_none();
        let report = self.restorer.finish(prepared).await?;
        if joins {
            self.forget_joining(game)?;
        }
        let from_device = report.version.device_name.clone();
        let now = UnixMillis::now();
        // Une récupération ordinaire remplace la partie mise en place : le garde-fou ne vaut plus.
        match fresh.filter(|s| !s.is_empty()) {
            Some(saves) => self.state().set_fresh(&game.key, &saves)?,
            None => self.state().clear_fresh(&game.key)?,
        }
        self.state().clear_pending_pull(&game.key)?;
        self.state().record_retrieval(
            &game.key,
            &Retrieval {
                snapshot_id: report.version.id,
                seq: report.version.seq,
                device_name: from_device.clone(),
                at_ms: now,
            },
        )?;
        if let Some(done) = &done {
            let until_ms = match report.safety_copy.as_ref().map(|c| &c.cause) {
                Some(SafetyCause::SetAside { until_ms, .. }) => *until_ms,
                _ => now.0.saturating_add(millis(ASIDE_RETENTION)),
            };
            let copy = report
                .safety_copy
                .as_ref()
                .filter(|c| matches!(c.cause, SafetyCause::SetAside { .. }));
            self.state().record_set_aside(
                &game.key,
                &SetAside {
                    snapshot_id: Some(done.version.id),
                    seq: done.version.seq,
                    kind: done.kind,
                    copy: copy.map(|c| c.dir.clone()),
                    files_modified_ms: newest,
                    until_ms,
                    at_ms: now.0,
                    from_device: from_device.clone(),
                },
            )?;
        }
        Ok(SyncOutcome::Retrieved(Box::new(Retrieved {
            report,
            from_device,
            aside: done,
            prefilled,
        })))
    }

    async fn joining(&self, game: &DetectedGame, base: &[Entry]) -> Result<Joining, RestoreError> {
        let expected: Vec<&Entry> = base
            .iter()
            .filter(|e| game.classes.sharing.joining.contains(e.path.as_str()))
            .collect();
        if expected.is_empty() {
            return Ok(Joining::Nothing);
        }
        let mut held = game.clone();
        held.files = game.shared.joining.clone();
        let here = local_entries(self.state(), &held).await?;
        let mut missing = BTreeSet::new();
        for entry in expected {
            match here.iter().find(|e| e.path == entry.path) {
                Some(found) if found.sha256 == entry.sha256 => {}
                Some(_) => return Ok(Joining::Differs),
                None => {
                    missing.insert(entry.path.as_str());
                }
            }
        }
        if missing.is_empty() {
            return Ok(Joining::Nothing);
        }
        Ok(Joining::Missing(
            base.iter()
                .filter(|e| !missing.contains(e.path.as_str()))
                .cloned()
                .collect(),
        ))
    }

    fn forget_joining(&self, game: &DetectedGame) -> Result<(), StateError> {
        self.state().update_shared(&game.key, |shared| {
            shared.unfollowed.joining.clear();
            shared.recheck = false;
        })
    }

    /// Aucun fichier d'ici n'est remplacé ni retiré : seulement ceux qui manquent à l'emplacement tout juste suivi.
    async fn prepare_join(
        &self,
        game: &DetectedGame,
        summary: &GameSummary,
        base: Vec<Entry>,
    ) -> Result<Step, RestoreError> {
        let plan = self.restorer.plan_join(game, summary, base).await?;
        if !plan.blockers.is_empty() {
            return Ok(Step::Done(SyncOutcome::Blocked(plan.blockers)));
        }
        if !plan.has_changes() {
            self.forget_joining(game)?;
            return Ok(Step::Done(SyncOutcome::UpToDate));
        }
        self.ready(self.restorer.prepare(&plan).await)
    }

    fn ready(&self, prepared: Result<PreparedRestore, RestoreError>) -> Result<Step, RestoreError> {
        match prepared {
            Ok(prepared) => Ok(Step::Ready(Box::new(prepared))),
            Err(RestoreError::Blocked(blockers)) => Ok(Step::Done(SyncOutcome::Blocked(blockers))),
            Err(RestoreError::Busy) => Ok(Step::Done(SyncOutcome::Held(Hold::Busy))),
            Err(error) => Err(error),
        }
    }

    async fn adopt(&self, game: &DetectedGame, evaluation: Evaluation) -> Result<SyncOutcome, RestoreError> {
        let (Some(head), Some(entries)) = (evaluation.head, evaluation.head_entries) else {
            return Ok(SyncOutcome::UpToDate);
        };
        let Some(_lock) = self.state().lock_game_within(&game.key, BRIEF_LOCK_WAIT).await? else {
            return Ok(SyncOutcome::Held(Hold::Busy));
        };
        self.state().set_head(
            &game.key,
            &KnownHead {
                snapshot_id: head.id,
                seq: head.seq,
                entries,
                updated_at_ms: UnixMillis::now(),
            },
        )?;
        Ok(SyncOutcome::Adopted)
    }

    async fn prepare_retrieval(&self, game: &DetectedGame, summary: &GameSummary) -> Result<Step, RestoreError> {
        let options = RestoreOptions {
            retrieval: true,
            ..RestoreOptions::default()
        };
        let mut plan = self
            .restorer
            .plan_from(game, summary, VersionChoice::Latest, options)
            .await?;
        let mut opened = None;
        if let Some(dir) = prefill::target(self.state(), game, &plan)?
            && let Ok(dirs) = prefill::open(&dir, &Log::named(self.state().dir(), SCAN_LOG_FILE))
        {
            let mut ready = game.clone();
            ready.proton_prefix = Some(dir.clone());
            if let Some(pending) = &game.pending_prefix {
                ready.save_locations = pending.save_locations.clone();
            }
            match self
                .restorer
                .plan_from(&ready, summary, VersionChoice::Id(plan.version.id), options)
                .await
            {
                Ok(filled) if prefill::acceptable(&filled, &dir) => {
                    plan = filled;
                    opened = Some(dirs);
                }
                _ => prefill::close(dirs),
            }
        }
        if !plan.blockers.is_empty() {
            return Ok(Step::Done(SyncOutcome::Blocked(plan.blockers)));
        }
        if aside::touches_base_while_downloading(game, &plan) {
            return Ok(Step::Done(SyncOutcome::Held(Hold::Installing)));
        }
        if !plan.has_changes() {
            let Some(_lock) = self.state().lock_game_within(&game.key, BRIEF_LOCK_WAIT).await? else {
                return Ok(Step::Done(SyncOutcome::Held(Hold::Busy)));
            };
            self.state().set_head(
                &game.key,
                &KnownHead {
                    snapshot_id: plan.version.id,
                    seq: plan.version.seq,
                    entries: plan.entries().to_vec(),
                    updated_at_ms: UnixMillis::now(),
                },
            )?;
            return Ok(Step::Done(SyncOutcome::Adopted));
        }
        let prepared = self.restorer.prepare(&plan).await;
        if prepared.is_err()
            && let Some(dirs) = opened
        {
            prefill::close(dirs);
        }
        self.ready(prepared)
    }

    pub async fn review(&self, key: &GameKey, game: Option<&DetectedGame>) -> Result<ReviewSides, RestoreError> {
        let client = self.engine.client();
        let summary = client.game(key).await?.ok_or(RestoreError::NotOnServer)?;
        let head = summary.head.clone().ok_or(RestoreError::NotOnServer)?;
        let list = client
            .snapshots(
                &summary.key,
                &ListSnapshotsQuery {
                    limit: Some(savesync_core::api::MAX_SNAPSHOTS_PAGE),
                    before_seq: None,
                },
            )
            .await?;
        let other = review::other_side(&head, &list.snapshots).cloned();
        let mut here = None;
        if let Some(game) = game {
            let local = local_entries(self.state(), game).await?;
            if !local.is_empty() {
                for side in std::iter::once(&head).chain(other.as_ref()) {
                    if game
                        .classes
                        .same_saves(&self.restorer.version_entries(side).await?, &local)
                    {
                        here = Some(side.id);
                        break;
                    }
                }
            }
        }
        Ok(ReviewSides { head, other, here })
    }

    /// L'autre partie reste une version : seule la version actuelle change, et rien n'est supprimé.
    pub async fn keep_version(&self, game: &DetectedGame, version: SnapshotId) -> Result<KeepReport, RestoreError> {
        self.send_waiting(&game.key).await?;
        let client = self.engine.client();
        let summary = client.game(&game.key).await?.ok_or(RestoreError::NotOnServer)?;
        let head = summary.head.clone().ok_or(RestoreError::NotOnServer)?;
        let plan = self
            .restorer
            .plan_from(
                game,
                &summary,
                VersionChoice::Id(version),
                RestoreOptions {
                    // Choisir une partie, c'est demander qu'elle soit ici, même si Steam Cloud suit le jeu.
                    steam_cloud: true,
                    prune: true,
                    guarded: true,
                    ..RestoreOptions::default()
                },
            )
            .await?;
        let running: Vec<Blocker> = plan
            .blockers
            .iter()
            .filter(|b| matches!(b, Blocker::GameRunning | Blocker::RunningUnknown(_)))
            .cloned()
            .collect();
        if !running.is_empty() && plan.has_changes() {
            return Err(RestoreError::Blocked(running));
        }
        // Rien à écrire : le jeu peut rester ouvert, seule la version connue ici change.
        let in_place = plan.blockers.len() == running.len();
        let lock = if in_place && !plan.has_changes() {
            let lock = self.state().lock_game_within(&game.key, BRIEF_LOCK_WAIT).await?;
            Some(lock.ok_or(RestoreError::Busy)?)
        } else {
            None
        };
        let kept = plan.version.clone();
        let created = if kept.id == head.id {
            None
        } else {
            let request = CreateSnapshotRequest {
                parent: Some(head.id),
                reason: SnapshotReason::Manual,
                captured_at_ms: UnixMillis::now(),
                game_name: None,
                entries: plan.entries().to_vec(),
            };
            Some(client.create_snapshot(&summary.key, &request).await?.snapshot)
        };
        let (restored, not_written) = match lock {
            Some(_lock) => {
                let head = created.as_ref().unwrap_or(&plan.version);
                self.state().set_head(
                    &plan.game,
                    &KnownHead {
                        snapshot_id: head.id,
                        seq: head.seq,
                        entries: plan.entries().to_vec(),
                        updated_at_ms: UnixMillis::now(),
                    },
                )?;
                (None, Vec::new())
            }
            None if in_place => (Some(self.restorer.apply(&plan).await?), Vec::new()),
            None => (None, plan.blockers.clone()),
        };
        client
            .update_game(
                &summary.key,
                &UpdateGameRequest {
                    needs_review: Some(false),
                    ..UpdateGameRequest::default()
                },
            )
            .await?;
        Ok(KeepReport {
            kept,
            created,
            restored,
            not_written,
        })
    }

    /// Jamais par l'annulation brute d'une ancienne copie, qui retirerait des fichiers remis depuis.
    pub async fn take_aside(&self, game: &DetectedGame) -> Result<KeepReport, RestoreError> {
        let state = Arc::clone(self.state());
        let aside = state.set_aside(&game.key)?.ok_or(RestoreError::NothingSetAside)?;
        match self.restorer.running(game) {
            Ok(false) => {}
            Ok(true) => return Err(RestoreError::Blocked(vec![Blocker::GameRunning])),
            Err(error) => return Err(RestoreError::Blocked(vec![Blocker::RunningUnknown(error)])),
        }
        let client = self.engine.client();
        let copy = aside.copy.as_deref().and_then(crate::restore::aside_entries);
        let mut entries: Vec<Entry> = match &copy {
            Some(files) => files.iter().map(|(entry, _)| entry.clone()).collect(),
            None => {
                let id = aside.snapshot_id.ok_or(RestoreError::VersionNotFound(aside.seq))?;
                let device = state.server_link()?.map(|link| link.device_id);
                let detail = client.snapshot(&game.key, &id).await?;
                if !device.is_some_and(|device| aside::is_own_aside(&detail.snapshot, device)) {
                    return Err(RestoreError::VersionNotFound(aside.seq));
                }
                self.restorer.version_entries(&detail.snapshot).await?
            }
        };
        self.send_waiting(&game.key).await?;
        if let Some(files) = &copy {
            let hashes: Vec<Sha256> = entries
                .iter()
                .map(|e| e.sha256)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect();
            for hash in client.missing_blobs(&hashes).await? {
                let (_, path) = files
                    .iter()
                    .find(|(entry, _)| entry.sha256 == hash)
                    .ok_or_else(|| RestoreError::SafetyCopyDamaged(aside.copy.clone().unwrap_or_default()))?;
                client.put_blob(&hash, path).await?;
            }
        }
        let summary = client.game(&game.key).await?;
        let server_key = summary.as_ref().map_or_else(|| game.key.clone(), |s| s.key.clone());
        if let Some(summary) = &summary
            && let Some(head) = &summary.head
        {
            let head = self.restorer.version_entries(head).await?;
            self.restorer
                .current(game, summary)
                .classes
                .carry(&mut entries, |_| true, &head);
        }
        let request = CreateSnapshotRequest {
            parent: summary.and_then(|s| s.head).map(|h| h.id),
            reason: SnapshotReason::Manual,
            captured_at_ms: UnixMillis::now(),
            game_name: crate::client::clean_display_name(&game.name),
            entries,
        };
        let created = client.create_snapshot(&server_key, &request).await?.snapshot;
        let update = UpdateSnapshotRequest {
            label: Some(aside::LABEL_TAKEN.into()),
            pinned: None,
        };
        let _ = client.update_snapshot(&server_key, &created.id, &update).await;
        let mut report = self.keep_version(game, created.id).await?;
        if let Some(dir) = &aside.copy {
            let _ = crate::restore::safety::mark_taken(dir);
        }
        state.forget_set_aside(&game.key)?;
        report.created = Some(created);
        Ok(report)
    }

    /// Envoyée après le choix, une partie en attente deviendrait l'actuelle à sa place.
    async fn send_waiting(&self, key: &GameKey) -> Result<(), RestoreError> {
        if self.state().queued_for(key)?.is_empty() {
            return Ok(());
        }
        let lock = self.restorer.lock(key).await?;
        match self.engine.flush_game_locked(key, &lock).await? {
            Some(error) => Err(RestoreError::NotSavedFirst(error.to_string())),
            None => Ok(()),
        }
    }
}

pub async fn local_entries(state: &Arc<LocalState>, game: &DetectedGame) -> Result<Vec<Entry>, RestoreError> {
    let state = Arc::clone(state);
    let files: Vec<(savesync_core::LogicalPath, PathBuf)> =
        game.files.iter().map(|f| (f.logical.clone(), f.path.clone())).collect();
    tokio::task::spawn_blocking(move || {
        let mut entries = Vec::with_capacity(files.len());
        for (logical, path) in files {
            let Ok(metadata) = std::fs::metadata(&path) else {
                continue;
            };
            let Some(sha256) = hash_with_cache(&state, &path)? else {
                continue;
            };
            entries.push(Entry {
                path: logical,
                sha256,
                size: metadata.len(),
                mtime_ms: metadata
                    .modified()
                    .map(UnixMillis::from_system_time)
                    .unwrap_or_default(),
            });
        }
        Ok(entries)
    })
    .await
    .map_err(|e| RestoreError::Task(e.to_string()))?
}
