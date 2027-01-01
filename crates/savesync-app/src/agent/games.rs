use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use savesync_agent::client::ClientError;
use savesync_agent::detect::shared::confirm;
use savesync_agent::detect::{DetectedGame, observed};
use savesync_agent::engine::{ARCHIVE_LABEL, BackupOutcome, SkipReason, is_archive_version};
use savesync_agent::restore::{self, Blocker, RestoreError, RestoreOptions, Restorer, SafetyCause, VersionChoice};
use savesync_agent::sync::{SyncMode, SyncOutcome, Syncer, aside};
use savesync_core::api::{ErrorCode, GameSummary, ListSnapshotsQuery, UpdateSnapshotRequest};
use savesync_core::{GameKey, SnapshotId, SnapshotReason, UnixMillis};

use super::{Agent, Origin, SERVER_FRESH};
use crate::text;
use crate::view::{
    self, ActionDone, AsideView, DashboardView, GameDetailView, GameFacts, LastRestoreView, PreviewView, ReviewView,
    VersionView, aside_view, last_seen, preview_view, retrieved_view, review_view, row_state, server_game,
    tracked_here, untracked_text, version_view,
};

pub const VERSIONS_PAGE: u32 = 30;

pub(crate) fn parse_key(key: &str) -> Result<GameKey, String> {
    key.parse().map_err(|_| text::UNKNOWN_GAME.to_owned())
}

fn parse_version(id: &str) -> Result<SnapshotId, String> {
    id.parse().map_err(|_| text::VERSION_GONE.to_owned())
}

impl Agent {
    fn game_facts(&self, games: &[DetectedGame]) -> GameFacts {
        let queued: BTreeSet<GameKey> = self
            .state
            .queued()
            .map(|queue| queue.into_iter().map(|q| q.version.game).collect())
            .unwrap_or_default();
        let local_heads = games
            .iter()
            .filter_map(|g| Some((g.key.clone(), self.state.head(&g.key).ok()??.updated_at_ms.0)))
            .collect();
        let retrievals = games
            .iter()
            .filter_map(|g| Some((g.key.clone(), self.state.last_retrieval(&g.key).ok()??)))
            .collect();
        let presence = self.state.presences().unwrap_or_default();
        let (server, manual) = {
            let inner = self.lock();
            let server = inner.server.clone().map(|(games, _)| games).unwrap_or_default();
            (server, inner.manual_waiting.keys().cloned().collect::<BTreeSet<_>>())
        };
        // Une attente dont la version n'est plus la tête est dépassée ; celle qui demande un geste est expliquée ailleurs.
        let pending = self
            .state
            .pending_pulls()
            .unwrap_or_default()
            .into_iter()
            .filter(|p| !manual.contains(&p.game))
            .filter_map(|p| {
                let head = server
                    .iter()
                    .find(|s| s.key == p.game)
                    .and_then(|s| s.head.as_ref())
                    .filter(|h| h.id == p.snapshot_id)?;
                Some((p.game, (head.device_name.clone(), p.reason)))
            })
            .collect();
        let inner = self.lock();
        let mut busy: BTreeSet<GameKey> = inner.busy.keys().cloned().collect();
        for game in games {
            if game.steam_appid.is_some_and(|id| inner.stopped.contains_key(&id)) {
                busy.insert(game.key.clone());
            }
        }
        GameFacts {
            busy,
            errors: inner.errors.clone(),
            queued,
            local_heads,
            retrievals,
            presence,
            pending,
            suggested: games
                .iter()
                .filter(|game| observed::has_suggestions(&self.state, game))
                .map(|game| game.key.clone())
                .collect(),
        }
    }

    pub async fn dashboard(&self) -> DashboardView {
        let games = self.games(false).await;
        let server = if self.is_linked() {
            self.server_games(SERVER_FRESH).await
        } else {
            Vec::new()
        };
        let facts = self.game_facts(&games);
        view::dashboard(&games, &server, &facts)
    }

    async fn detected(&self, key: &GameKey) -> Result<DetectedGame, String> {
        let games = self.games(false).await;
        if let Some(game) = games.iter().find(|g| &g.key == key) {
            return Ok(game.clone());
        }
        let games = self.games(true).await;
        games
            .iter()
            .find(|g| &g.key == key)
            .cloned()
            .ok_or_else(|| text::UNKNOWN_GAME.to_owned())
    }

    /// Les fichiers ont pu changer depuis le dernier scan : une action demandée regarde l'état actuel.
    pub(super) async fn detected_now(&self, key: &GameKey) -> Result<DetectedGame, String> {
        let games = self.games(true).await;
        games
            .iter()
            .find(|g| &g.key == key)
            .cloned()
            .ok_or_else(|| text::UNKNOWN_GAME.to_owned())
    }

    pub async fn game_detail(&self, key: &str) -> Result<GameDetailView, String> {
        let key = parse_key(key)?;
        let game = self.detected(&key).await?;
        let mut summary: Option<GameSummary> = None;
        let mut versions = Vec::new();
        let mut reachable = false;
        if let Ok(engine) = self.engine() {
            match engine.client().game(&key).await {
                Ok(found) => {
                    reachable = true;
                    if found.is_some() {
                        let query = ListSnapshotsQuery {
                            limit: Some(VERSIONS_PAGE),
                            before_seq: None,
                        };
                        match engine.client().snapshots(&key, &query).await {
                            Ok(list) => versions = list.snapshots,
                            Err(error) => self.client_failed(&error),
                        }
                    }
                    summary = found;
                }
                Err(error) => {
                    self.client_failed(&error);
                    summary = server_game(&self.cached_server_games(), &key).cloned();
                }
            }
        }
        let facts = self.game_facts(std::slice::from_ref(&game));
        let suggested = facts.suggested.contains(&game.key);
        let (state, last_backup_ms, message) = row_state(&game, summary.as_ref(), &facts);
        let head = summary.as_ref().and_then(|s| s.head.as_ref());
        let head_id = head.map(|h| h.id);
        let retrieval = facts.retrievals.get(&key);
        let last_restore = restore::safety_copies(&self.state)
            .into_iter()
            .filter(|copy| copy.game == key)
            .max_by_key(|copy| copy.created_at_ms)
            .map(|copy| {
                let retrieved = match (&copy.cause, retrieval) {
                    (SafetyCause::Restore { version_id, .. } | SafetyCause::SetAside { version_id, .. }, Some(r)) => {
                        *version_id == r.snapshot_id
                    }
                    _ => false,
                };
                LastRestoreView {
                    aside: matches!(copy.cause, SafetyCause::SetAside { .. }),
                    created_at_ms: copy.created_at_ms.0,
                    version_seq: match copy.cause {
                        SafetyCause::Restore { version_seq, .. } | SafetyCause::SetAside { version_seq, .. } => {
                            Some(version_seq)
                        }
                        SafetyCause::Undo => None,
                    },
                    finished: copy.finished,
                    retrieved,
                    retrieved_from: retrieval.filter(|_| retrieved).and_then(|r| r.device_name.clone()),
                }
            });
        let (locations, more_locations) = view::locations(&game);
        let (launcher, added_by_hand, other_keys, steam_cloud_locations) = view::launcher_facts(&game);
        let places = view::places_to_confirm(&game, &self.host, &versions);
        // Sans fichier suivi ici, c'est la confirmation d'un emplacement qui est attendue, pas une vérification.
        let manual = self
            .manual_waiting(&key)
            .filter(|_| places.is_empty() || !game.files.is_empty());
        Ok(GameDetailView {
            key: key.to_string(),
            name: game.name.clone(),
            state,
            message,
            last_seen_ms: (state == view::RowState::Missing)
                .then(|| last_seen(&game, &facts))
                .flatten(),
            last_backup_ms,
            version_count: summary.as_ref().map(|s| s.snapshot_count),
            size: head.map_or_else(|| game.total_size(), |h| h.total_size),
            more_versions: versions.len() >= VERSIONS_PAGE as usize,
            versions: versions.iter().map(|v| version_view(v, head_id.as_ref())).collect(),
            reachable,
            steam_cloud: game.steam_cloud,
            needs_confirmation: game.needs_confirmation(),
            to_confirm: places,
            chosen: view::chosen_folders(&game, &self.host),
            resumed: view::resumed_places(&game, &self.host),
            can_choose: view::can_choose_folder(&game),
            too_many_files: game.truncated,
            untracked: (!tracked_here(&game, &facts))
                .then(|| untracked_text(&game, suggested).map(str::to_owned))
                .flatten(),
            suggested,
            last_restore,
            retrieved: retrieved_view(&key, summary.as_ref(), &facts),
            aside: self.aside(&game).await,
            choice: self.state.choices_pending().is_ok_and(|keys| keys.contains(&key))
                && self.state.head(&key).ok().flatten().is_none(),
            manual_waiting: manual
                .and_then(|(id, _)| versions.iter().find(|v| v.id == id))
                .map(|v| version_view(v, head_id.as_ref())),
            manual_unwatched: manual.is_some_and(|(_, unwatched)| unwatched),
            locations,
            more_locations,
            folder: view::save_folder(&game).map(|p| p.display().to_string()),
            foreign_location: game.foreign_prefixes.first().map(|p| p.display().to_string()),
            launcher,
            added_by_hand,
            other_keys,
            steam_cloud_locations,
            launch: self.launch_state(&game),
            pending_from: facts.pending.get(&key).and_then(|p| p.0.clone()),
        })
    }

    pub async fn game_versions(&self, key: &str, before_seq: u64) -> Result<Vec<VersionView>, String> {
        let key = parse_key(key)?;
        let engine = self.engine()?;
        let head = engine
            .client()
            .game(&key)
            .await
            .map_err(|e| text::client_error(&e))?
            .and_then(|s| s.head)
            .map(|h| h.id);
        let query = ListSnapshotsQuery {
            limit: Some(VERSIONS_PAGE),
            before_seq: Some(before_seq),
        };
        let list = engine
            .client()
            .snapshots(&key, &query)
            .await
            .map_err(|e| text::client_error(&e))?;
        Ok(list.snapshots.iter().map(|v| version_view(v, head.as_ref())).collect())
    }

    pub async fn save_folder(&self, key: &str) -> Result<PathBuf, String> {
        let game = self.detected(&parse_key(key)?).await?;
        let folder = view::save_folder(&game).ok_or(text::NO_FOLDER)?;
        if !folder.is_dir() {
            return Err(text::NOT_A_FOLDER.into());
        }
        Ok(folder)
    }

    pub async fn foreign_folder(&self, key: &str) -> Result<PathBuf, String> {
        let game = self.detected(&parse_key(key)?).await?;
        let found = game.foreign_prefixes.first().ok_or(text::NO_FOLDER)?;
        let folder = found.join(savesync_agent::detect::paths::PROTON_USER_DIR);
        Ok(if folder.is_dir() { folder } else { found.clone() })
    }

    pub async fn backup_game(&self, key: &str) -> Result<ActionDone, String> {
        let key = parse_key(key)?;
        let engine = self.engine()?;
        let game = self.detected_now(&key).await?;
        self.set_busy(&game, true);
        let result = engine
            .backup(&game, SnapshotReason::Manual)
            .await
            .map_err(|e| e.to_string());
        self.set_busy(&game, false);
        let message = match &result {
            Ok(BackupOutcome::Sent(_)) => Ok(format!("« {} » est sauvegardé.", game.name)),
            Ok(BackupOutcome::UpToDate) => Ok("Déjà à jour : rien n'a changé depuis la dernière sauvegarde.".into()),
            Ok(BackupOutcome::Queued {
                server_unreachable: true,
                ..
            }) => Ok("Serveur injoignable : la sauvegarde partira dès son retour.".into()),
            Ok(BackupOutcome::Queued { reason, .. }) => Ok(format!("En attente : {}", text::sentence(reason))),
            Ok(BackupOutcome::Skipped(SkipReason::KeyCollision)) => Err(format!("{}.", text::REASON_COLLISION)),
            Ok(BackupOutcome::Skipped(SkipReason::NoSaves)) => Err("Aucune sauvegarde trouvée pour ce jeu.".into()),
            Ok(BackupOutcome::Skipped(SkipReason::TooManyFiles)) => {
                Err("Trop de fichiers : la sauvegarde n'a pas été faite.".into())
            }
            Ok(BackupOutcome::Skipped(SkipReason::Busy | SkipReason::Examining)) => {
                Err("Une sauvegarde ou une restauration de ce jeu est déjà en cours.".into())
            }
            Ok(BackupOutcome::Skipped(SkipReason::IncompleteScan)) => Err(text::INCOMPLETE_SCAN.into()),
            Err(error) => Err(text::sentence(error)),
        };
        self.record_backup(&key, &game.name, result, Origin::Manual);
        self.refresh_server().await;
        message.map(|message| ActionDone {
            message,
            undo_key: None,
        })
    }

    pub async fn plan_restore(&self, key: &str, version: &str, steam_cloud: bool) -> Result<PreviewView, String> {
        let key = parse_key(key)?;
        let version = parse_version(version)?;
        let engine = self.engine()?;
        let game = self.detected(&key).await?;
        let restorer = Restorer::new(&engine, self.host.clone(), (self.probe)());
        let plan = restorer
            .plan_restore(
                &game,
                VersionChoice::Id(version),
                RestoreOptions {
                    steam_cloud,
                    ..RestoreOptions::default()
                },
            )
            .await
            .map_err(|e| self.restore_failed(&e))?;
        let mut inner = self.lock();
        inner.next_plan += 1;
        let id = inner.next_plan;
        let view = preview_view(id, &plan);
        inner.plans.retain(|_, p| p.game != key);
        inner.plans.insert(id, plan);
        Ok(view)
    }

    pub async fn apply_restore(&self, plan_id: u64) -> Result<ActionDone, String> {
        let plan = self.lock().plans.remove(&plan_id).ok_or(text::PLAN_EXPIRED)?;
        let engine = self.engine()?;
        let restorer = Restorer::new(&engine, self.host.clone(), (self.probe)());
        self.lock().restoring = Some(plan.game_name.clone());
        self.changed();
        let result = restorer.apply(&plan).await;
        self.lock().restoring = None;
        let report = result.map_err(|e| self.restore_failed(&e));
        self.refresh_server().await;
        let report = report?;
        Ok(ActionDone {
            message: format!("« {} » est restauré.", report.game_name),
            undo_key: Some(report.game.to_string()),
        })
    }

    pub async fn undo_restore(&self, key: &str) -> Result<ActionDone, String> {
        let key = parse_key(key)?;
        let mut probe = (self.probe)();
        let state = Arc::clone(&self.state);
        let report = restore::undo_last_restore(&state, &key, probe.as_mut())
            .await
            .map_err(|e| self.restore_failed(&e))?;
        self.changed();
        self.events.games_changed();
        let message = if report.restored_files == 0 && report.removed_files == 0 {
            format!(
                "« {} » avait déjà ses fichiers d'avant : rien à changer.",
                report.game_name
            )
        } else {
            format!("Annulé : « {} » a retrouvé ses fichiers d'avant.", report.game_name)
        };
        Ok(ActionDone {
            message,
            undo_key: Some(report.game.to_string()),
        })
    }

    pub async fn review(&self, key: &str) -> Result<ReviewView, String> {
        let key = parse_key(key)?;
        let engine = self.engine()?;
        let game = self.detected_now(&key).await.ok();
        let syncer = Syncer::new(&engine, self.host.clone(), (self.probe)());
        let sides = syncer
            .review(&key, game.as_ref())
            .await
            .map_err(|e| self.restore_failed(&e))?;
        let summary = engine.client().game(&key).await.ok().flatten();
        let name = game
            .as_ref()
            .map(|g| g.name.clone())
            .or_else(|| summary.as_ref().map(|s| s.name.clone()))
            .unwrap_or_else(|| key.to_string());
        let device = self.link().map(|l| l.device_id);
        let needs_review = summary.is_some_and(|s| s.needs_review);
        Ok(review_view(&key, &name, needs_review, &sides, device))
    }

    pub async fn keep_version(&self, key: &str, version: &str) -> Result<ActionDone, String> {
        let key = parse_key(key)?;
        let version = parse_version(version)?;
        let engine = self.engine()?;
        let game = self.detected_now(&key).await?;
        let syncer = Syncer::new(&engine, self.host.clone(), (self.probe)());
        self.lock().restoring = Some(game.name.clone());
        self.changed();
        let result = syncer.keep_version(&game, version).await;
        self.lock().restoring = None;
        let report = result.map_err(|e| match &e {
            RestoreError::Client(ClientError::HeadMoved(_)) => text::HEAD_MOVED.to_owned(),
            RestoreError::Client(client) if client.is_forbidden() => text::FORBIDDEN.to_owned(),
            _ => self.restore_failed(&e),
        });
        self.refresh_server().await;
        let report = report?;
        if let Some(created) = &report.created {
            let label = text::kept_label(report.kept.device_name.as_deref());
            let update = UpdateSnapshotRequest {
                label: Some(label),
                pinned: None,
            };
            let _ = engine.client().update_snapshot(&key, &created.id, &update).await;
        }
        Ok(ActionDone {
            message: text::kept(report.restored.is_some(), &report.not_written, game.steam_cloud),
            undo_key: report
                .restored
                .and_then(|done| done.safety_copy)
                .map(|_| key.to_string()),
        })
    }

    pub async fn update_version(
        &self,
        key: &str,
        version: &str,
        pinned: Option<bool>,
        label: Option<String>,
    ) -> Result<VersionView, String> {
        let key = parse_key(key)?;
        let version = parse_version(version)?;
        let engine = self.engine()?;
        let label = label.map(|l| l.trim().to_owned());
        if label.as_ref().is_some_and(|l| l.chars().count() > text::LABEL_MAX) {
            return Err(text::LABEL_TOO_LONG.into());
        }
        // L'étiquette sert de marqueur d'archive Steam Cloud : la changer ferait passer une archive pour une partie
        // ordinaire, ou l'inverse.
        if let Some(label) = &label {
            let current = engine.client().snapshot(&key, &version).await.ok();
            if label == ARCHIVE_LABEL || current.is_some_and(|d| is_archive_version(&d.snapshot)) {
                return Err(text::ARCHIVE_LABEL_FIXED.into());
            }
        }
        let unpinning = pinned == Some(false);
        let update = UpdateSnapshotRequest { pinned, label };
        let summary = engine
            .client()
            .update_snapshot(&key, &version, &update)
            .await
            .map_err(|e| match e.code() {
                Some(ErrorCode::NotFound) => text::VERSION_GONE.to_owned(),
                Some(ErrorCode::BadRequest) => text::LABEL_INVALID.to_owned(),
                Some(ErrorCode::Forbidden) if unpinning => text::UNPIN_FORBIDDEN.to_owned(),
                _ => {
                    self.client_failed(&e);
                    text::client_error(&e)
                }
            })?;
        let head = engine.client().game(&key).await.ok().flatten().and_then(|g| g.head);
        Ok(version_view(&summary, head.as_ref().map(|h| &h.id)))
    }

    /// `None` si le serveur ne répond pas.
    async fn aside_version_present(&self, key: &GameKey, version: Option<&SnapshotId>) -> Option<bool> {
        let Some(version) = version else {
            return Some(false);
        };
        let engine = self.engine().ok()?;
        let device = self.link()?.device_id;
        match engine.client().snapshot(key, version).await {
            Ok(detail) => Some(aside::is_own_aside(&detail.snapshot, device)),
            Err(error) if error.code() == Some(ErrorCode::NotFound) => Some(false),
            Err(_) => None,
        }
    }

    pub(crate) async fn aside(&self, game: &DetectedGame) -> Option<AsideView> {
        let found = self.state.set_aside(&game.key).ok().flatten()?;
        let now = UnixMillis::now().0;
        if now >= found.until_ms {
            return None;
        }
        let copy_size = aside::copy_size(&found);
        let present = self.aside_version_present(&game.key, found.snapshot_id.as_ref()).await;
        let running = match self.engine() {
            Ok(engine) => Restorer::new(&engine, self.host.clone(), (self.probe)())
                .running(game)
                .unwrap_or(false),
            Err(_) => false,
        };
        // Les mises de côté d'une version précédente n'avaient pas noté l'appareil.
        let device = found.from_device.clone().or_else(|| {
            self.state
                .last_retrieval(&game.key)
                .ok()
                .flatten()
                .and_then(|r| r.device_name)
        });
        aside_view(&found, device, copy_size, present, running, now)
    }

    pub async fn take_aside(&self, key: &str) -> Result<ActionDone, String> {
        let key = parse_key(key)?;
        let engine = self.engine()?;
        let game = self.detected_now(&key).await?;
        let syncer = Syncer::new(&engine, self.host.clone(), (self.probe)());
        self.lock().restoring = Some(game.name.clone());
        self.changed();
        let result = syncer.take_aside(&game).await;
        self.lock().restoring = None;
        let report = result.map_err(|e| match &e {
            RestoreError::Blocked(blockers)
                if blockers
                    .iter()
                    .any(|b| matches!(b, Blocker::GameRunning | Blocker::RunningUnknown(_))) =>
            {
                text::ASIDE_CLOSE_GAME.to_owned()
            }
            RestoreError::NothingSetAside => text::ASIDE_NONE.to_owned(),
            RestoreError::Client(client) if client.is_forbidden() => text::FORBIDDEN.to_owned(),
            _ => self.restore_failed(&e),
        });
        self.refresh_server().await;
        let report = report?;
        let message = if report.not_written.is_empty() {
            text::ASIDE_TAKEN.to_owned()
        } else {
            text::kept(report.restored.is_some(), &report.not_written, game.steam_cloud)
        };
        Ok(ActionDone {
            message,
            undo_key: report
                .restored
                .and_then(|done| done.safety_copy)
                .map(|_| key.to_string()),
        })
    }

    pub async fn hide_missing(&self, key: &str) -> Result<ActionDone, String> {
        let key = parse_key(key)?;
        self.state
            .hide_missing(&key)
            .map_err(|e| text::sentence(&e.to_string()))?;
        self.events.games_changed();
        Ok(ActionDone {
            message: text::MISSING_HIDDEN.into(),
            undo_key: None,
        })
    }

    pub async fn confirm_place(&self, key: &str, pattern: &str) -> Result<ActionDone, String> {
        let key = parse_key(key)?;
        let games = self.games(true).await;
        let game = games.iter().find(|g| g.key == key).ok_or(text::UNKNOWN_GAME)?;
        let confirmed =
            confirm(&self.state, &self.host, &games, game, pattern).map_err(|e| text::sentence(&e.to_string()))?;
        if !confirmed {
            return Err(text::PLACE_GONE.into());
        }
        let mut game = self.detected_now(&key).await?;
        let (mut placed, mut both_kept) = (false, false);
        let mut undo_key = None;
        if let Ok(engine) = self.engine() {
            engine.publish_locations(&game).await;
            // Si la tête avait bougé, le premier passage la met en place et le second compare le nouvel emplacement.
            for _ in 0..2 {
                let Ok(Some(summary)) = engine.client().game(&key).await else {
                    break;
                };
                let _ = self.state.update_shared(&key, |shared| shared.recheck = false);
                self.set_busy(&game, true);
                let syncer = Syncer::new(&engine, self.host.clone(), (self.probe)());
                let mode = SyncMode::Background {
                    running: false,
                    reinstalled: false,
                };
                let outcome = syncer.sync_game(&game, Some(&summary), mode).await;
                self.set_busy(&game, false);
                match &outcome {
                    Ok(SyncOutcome::Retrieved(done)) => {
                        placed = true;
                        if done.report.safety_copy.is_some() {
                            undo_key = Some(key.to_string());
                        }
                    }
                    Ok(SyncOutcome::BothChanged) => both_kept = true,
                    Ok(SyncOutcome::Sent(backup)) => {
                        both_kept |= matches!(backup, BackupOutcome::Sent(sent) if sent.needs_review);
                        self.record_backup(&key, &game.name, Ok(backup.clone()), Origin::Manual);
                    }
                    Ok(SyncOutcome::UpToDate | SyncOutcome::Adopted) => {}
                    _ => placed = false,
                }
                if outcome.map_or(true, |o| o.retry()) {
                    let _ = self.state.update_shared(&key, |shared| shared.recheck = true);
                    break;
                }
                if !self.state.shared_of(&key).is_ok_and(|shared| shared.recheck) {
                    break;
                }
                let Ok(again) = self.detected_now(&key).await else {
                    break;
                };
                game = again;
            }
            self.refresh_server().await;
        }
        self.events.games_changed();
        let message = if both_kept {
            text::PLACE_BOTH_KEPT
        } else if placed {
            text::PLACE_RETRIEVED
        } else {
            text::PLACE_CONFIRMED
        };
        Ok(ActionDone {
            message: message.into(),
            undo_key,
        })
    }

    pub async fn forget_aside(&self, key: &str) -> Result<ActionDone, String> {
        let key = parse_key(key)?;
        let found = self
            .state
            .set_aside(&key)
            .map_err(|e| text::sentence(&e.to_string()))?
            .ok_or(text::ASIDE_NONE)?;
        let present = self.aside_version_present(&key, found.snapshot_id.as_ref()).await;
        aside::forget_aside(&self.state, &key).map_err(|e| self.restore_failed(&e))?;
        self.events.games_changed();
        Ok(ActionDone {
            message: text::aside_forgotten(present == Some(true)),
            undo_key: None,
        })
    }

    fn restore_failed(&self, error: &RestoreError) -> String {
        match error {
            RestoreError::Client(client) => {
                self.client_failed(client);
                self.changed();
            }
            RestoreError::NotOnServer => return "Le serveur n'a encore aucune version de ce jeu.".into(),
            RestoreError::NothingToUndo => return "Aucune restauration de ce jeu à annuler.".into(),
            _ => {}
        }
        if let RestoreError::Client(client) = error
            && client.code() == Some(ErrorCode::NotFound)
        {
            return "Cette version n'existe plus sur le serveur.".into();
        }
        text::restore_error(error)
    }
}
