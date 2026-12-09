use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use savesync_core::api::{CreateSnapshotRequest, GameSummary, ListSnapshotsQuery, SnapshotSummary, UpdateGameRequest};
use savesync_core::snapshot::Entry;
use savesync_core::{GameKey, SnapshotId, SnapshotReason, UnixMillis};

use crate::detect::{DetectedGame, Host};
use crate::engine::prepare::same_content;
use crate::engine::watch::GameProbe;
use crate::engine::{BackupOutcome, Engine};
use crate::restore::plan::hash_with_cache;
use crate::restore::{Blocker, PreparedRestore, RestoreError, RestoreOptions, RestoreReport, Restorer, VersionChoice};
use crate::state::{BRIEF_LOCK_WAIT, KnownHead, LocalState, Retrieval, StateError};

mod check;
pub mod decide;
pub mod live;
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
    Manual,
}

impl SyncMode {
    fn reinstalled(self) -> bool {
        matches!(
            self,
            Self::Background { reinstalled: true, .. } | Self::BeforeLaunch { reinstalled: true }
        )
    }
}

/// Jeux apparus parmi les jeux installés depuis le dernier scan noté ; la liste notée devient celle-ci.
pub fn note_installed(state: &LocalState, games: &[DetectedGame]) -> Result<BTreeSet<GameKey>, StateError> {
    let now: BTreeSet<GameKey> = games.iter().filter(|g| g.installed).map(|g| g.key.clone()).collect();
    let before = state.installed_games()?;
    state.set_installed_games(&now)?;
    Ok(before.map_or_else(BTreeSet::new, |before| now.difference(&before).cloned().collect()))
}

#[derive(Debug, Clone)]
pub struct Evaluation {
    pub decision: Decision,
    pub hold: Option<Hold>,
    pub head: Option<SnapshotSummary>,
    head_entries: Option<Vec<Entry>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Retrieved {
    pub report: RestoreReport,
    pub from_device: Option<String>,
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
}

impl SyncOutcome {
    pub fn retry(&self) -> bool {
        match self {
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
        let head = server.and_then(|s| s.head.clone());
        let local_side = decide::local_side(&local, base.as_ref().map(|b| b.entries.as_slice()));
        let server_side = decide::server_side(head.as_ref().map(|h| h.id), base.as_ref().map(|b| b.snapshot_id));
        let reinstalled = mode.reinstalled();
        let mut decision = decide::decide(local_side, server_side, false, reinstalled);
        let mut head_entries = None;
        if decision == Decision::BothChanged
            && let Some(head) = &head
        {
            let entries = self.restorer.version_entries(head).await?;
            decision = decide::decide(local_side, server_side, same_content(&entries, &local), reinstalled);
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
            decide::hold(decision, guards)
        };
        Ok(Evaluation {
            decision,
            hold,
            head,
            head_entries,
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
        if let Some(hold) = evaluation.hold {
            return Ok(Step::Done(SyncOutcome::Held(hold)));
        }
        let outcome = match evaluation.decision {
            Decision::Nothing => SyncOutcome::UpToDate,
            Decision::Adopt => self.adopt(game, evaluation).await?,
            Decision::Retrieve => match (server, &evaluation.head) {
                (Some(summary), Some(_)) => return self.prepare_retrieval(game, summary).await,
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

    pub async fn finish(&self, game: &DetectedGame, prepared: PreparedRestore) -> Result<SyncOutcome, RestoreError> {
        let report = self.restorer.finish(prepared).await?;
        let from_device = report.version.device_name.clone();
        self.state().record_retrieval(
            &game.key,
            &Retrieval {
                snapshot_id: report.version.id,
                seq: report.version.seq,
                device_name: from_device.clone(),
                at_ms: UnixMillis::now(),
            },
        )?;
        Ok(SyncOutcome::Retrieved(Box::new(Retrieved { report, from_device })))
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
