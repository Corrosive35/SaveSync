use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use savesync_core::api::{
    CreateSnapshotRequest, GameSummary, ListSnapshotsQuery, SnapshotSummary, UpdateGameRequest, UpdateSnapshotRequest,
};
use savesync_core::snapshot::Entry;
use savesync_core::{GameKey, Sha256, SnapshotId, SnapshotReason, UnixMillis};

use crate::detect::{DetectedGame, Host};
use crate::engine::prepare::same_content;
use crate::engine::watch::GameProbe;
use crate::engine::{BackupOutcome, Engine};
use crate::restore::plan::hash_with_cache;
use crate::restore::{
    ASIDE_RETENTION, Blocker, PreparedRestore, RestoreError, RestoreOptions, RestoreReport, Restorer, SafetyCause,
    VersionChoice, millis,
};
use crate::state::{AsideKind, BRIEF_LOCK_WAIT, KnownHead, LocalState, Retrieval, SetAside, StateError};

pub mod aside;
mod check;
pub mod decide;
pub mod live;
pub mod review;
#[cfg(test)]
mod tests;

pub use aside::NotNew;
pub use check::{CheckReport, Checker};
pub use decide::{Decision, Guards, Hold, LocalOrigin, LocalSide, ServerSide};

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
    Manual,
}

impl SyncMode {
    /// Seules les décisions prises sans geste de l'utilisateur examinent l'origine des fichiers.
    fn automatic(self) -> bool {
        matches!(self, Self::Background { .. } | Self::BeforeLaunch { .. })
    }

    fn reinstalled(self) -> bool {
        matches!(
            self,
            Self::Background { reinstalled: true, .. } | Self::BeforeLaunch { reinstalled: true }
        )
    }
}

/// Jeux apparus parmi les jeux installés depuis le dernier scan noté ; la liste notée devient celle-ci.
pub fn note_installed(state: &LocalState, games: &[DetectedGame]) -> Result<BTreeSet<GameKey>, StateError> {
    note_installed_at(state, games, UnixMillis::now())
}

pub fn note_installed_at(
    state: &LocalState,
    games: &[DetectedGame],
    at: UnixMillis,
) -> Result<BTreeSet<GameKey>, StateError> {
    let now: BTreeSet<GameKey> = games.iter().filter(|g| g.installed).map(|g| g.key.clone()).collect();
    let eligible = aside::eligible(state, games)?;
    state.note_installed_at(&now, &eligible, at)
}

#[derive(Debug, Clone)]
pub struct Evaluation {
    pub decision: Decision,
    pub hold: Option<Hold>,
    pub head: Option<SnapshotSummary>,
    head_entries: Option<Vec<Entry>>,
    /// L'examen vient d'échouer : les deux parties seront gardées, tout de suite.
    pub not_new: Option<NotNew>,
    recover: Option<(SnapshotSummary, Vec<Entry>)>,
    aside: Option<aside::AsidePlan>,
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
        let base = state.head(&game.key)?;
        let local = local_entries(&state, game).await?;
        if base.is_some() {
            state.forget_examination(&game.key)?;
        } else if mode.automatic() {
            self.remember_seen(game, &local, mode)?;
        }
        let head = server.and_then(|s| s.head.clone());
        let local_side = decide::local_side(&local, base.as_ref().map(|b| b.entries.as_slice()));
        let server_side = decide::server_side(head.as_ref().map(|h| h.id), base.as_ref().map(|b| b.snapshot_id));
        let reinstalled = mode.reinstalled();
        let mut decision = decide::decide(local_side, server_side, false, reinstalled, LocalOrigin::Unknown);
        let mut head_entries = None;
        let (mut not_new, mut recover, mut set_aside, mut wait) = (None, None, None, None);
        if decision == Decision::BothChanged
            && let Some(head) = &head
        {
            let entries = self.restorer.version_entries(head).await?;
            let is_head = same_content(&entries, &local);
            let mut origin = LocalOrigin::Unknown;
            if !is_head
                && base.is_none()
                && mode.automatic()
                && let Some(summary) = server
            {
                match self.origin(game, summary, &local, &entries, mode).await? {
                    aside::Origin::Unknown(reason) => not_new = reason,
                    aside::Origin::OnServer(found) => {
                        origin = LocalOrigin::OnServer;
                        recover = Some(*found);
                    }
                    aside::Origin::NewHere(plan) => {
                        origin = LocalOrigin::NewHere;
                        set_aside = Some(*plan);
                    }
                    aside::Origin::Wait(hold) => {
                        origin = LocalOrigin::NewHere;
                        wait = Some(hold);
                    }
                }
            }
            decision = decide::decide(local_side, server_side, is_head, reinstalled, origin);
            head_entries = Some(entries);
        }
        let guards = Guards {
            auto_disabled: mode != SyncMode::Manual && !state.auto_retrieve()?,
            steam_cloud: game.steam_cloud,
            review: server.is_some_and(|s| s.needs_review),
            running: matches!(mode, SyncMode::Background { running: true, .. }),
            queued: !state.queued_for(&game.key)?.is_empty(),
            unwatched: matches!(mode, SyncMode::Background { .. }) && !self.restorer.watches(game),
        };
        let hold = if game.truncated {
            Some(Hold::TooManyFiles)
        } else {
            wait.or_else(|| decide::hold(decision, guards))
        };
        Ok(Evaluation {
            decision,
            hold,
            head,
            head_entries,
            not_new,
            recover,
            aside: set_aside,
        })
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

    pub async fn prepare_act(
        &self,
        game: &DetectedGame,
        server: Option<&GameSummary>,
        evaluation: Evaluation,
        mode: SyncMode,
    ) -> Result<Step, RestoreError> {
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
            self.state().forget_examination(&game.key)?;
        }
        if let Some(hold) = evaluation.hold {
            return Ok(Step::Done(SyncOutcome::Held(hold)));
        }
        let outcome = match evaluation.decision {
            Decision::Nothing => SyncOutcome::UpToDate,
            Decision::Adopt => self.adopt(game, evaluation).await?,
            Decision::Retrieve | Decision::Recover => match (server, &evaluation.head) {
                (Some(summary), Some(_)) => return self.prepare_retrieval(game, summary).await,
                _ => SyncOutcome::UpToDate,
            },
            Decision::SetAside => match (server, evaluation.aside) {
                (Some(summary), Some(plan)) => return self.prepare_aside(game, summary, plan).await,
                _ => SyncOutcome::UpToDate,
            },
            Decision::Send | Decision::BothChanged if mode == SyncMode::Manual => {
                SyncOutcome::Sent(self.engine.backup(game, SnapshotReason::Manual).await?)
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
        let report = self.restorer.finish(prepared).await?;
        let from_device = report.version.device_name.clone();
        let now = UnixMillis::now();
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
            self.state().record_set_aside(
                &game.key,
                &SetAside {
                    snapshot_id: Some(done.version.id),
                    seq: done.version.seq,
                    kind: done.kind,
                    copy: report.safety_copy.as_ref().map(|c| c.dir.clone()),
                    files_modified_ms: newest,
                    until_ms,
                    at_ms: now.0,
                },
            )?;
            aside::forget_uninstalled_sent(self.state(), &game.key)?;
        }
        Ok(SyncOutcome::Retrieved(Box::new(Retrieved {
            report,
            from_device,
            aside: done,
        })))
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
        let plan = self
            .restorer
            .plan_from(game, summary, VersionChoice::Latest, options)
            .await?;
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
        match self.restorer.prepare(&plan).await {
            Ok(prepared) => Ok(Step::Ready(Box::new(prepared))),
            Err(RestoreError::Blocked(blockers)) => Ok(Step::Done(SyncOutcome::Blocked(blockers))),
            Err(RestoreError::Busy) => Ok(Step::Done(SyncOutcome::Held(Hold::Busy))),
            Err(error) => Err(error),
        }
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
                    if same_content(&self.restorer.version_entries(side).await?, &local) {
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
        let entries: Vec<Entry> = match &copy {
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
        let request = CreateSnapshotRequest {
            parent: summary.and_then(|s| s.head).map(|h| h.id),
            reason: SnapshotReason::Manual,
            captured_at_ms: UnixMillis::now(),
            game_name: crate::client::clean_display_name(&game.name),
            entries,
        };
        let created = client.create_snapshot(&server_key, &request).await?.snapshot;
        let update = UpdateSnapshotRequest {
            label: Some(aside::taken_label(aside.kind).into()),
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
