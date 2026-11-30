use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;

use savesync_agent::detect::DetectedGame;
use savesync_agent::engine::{BackupOutcome, SkipReason};
use savesync_agent::restore::{self, RestoreError, RestoreOptions, Restorer, SafetyCause, VersionChoice};
use savesync_core::api::{ErrorCode, GameSummary, ListSnapshotsQuery};
use savesync_core::{GameKey, SnapshotReason};

use super::{Agent, Origin, SERVER_FRESH};
use crate::text;
use crate::view::{
    self, ActionDone, DashboardView, GameDetailView, GameFacts, LastRestoreView, PreviewView, VersionView,
    preview_view, row_state, server_game, untracked_reason, version_view,
};

pub const VERSIONS_PAGE: u32 = 30;

fn parse_key(key: &str) -> Result<GameKey, String> {
    key.parse().map_err(|_| text::UNKNOWN_GAME.to_owned())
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
        let (state, last_backup_ms, message) = row_state(&game, summary.as_ref(), &facts);
        let head = summary.as_ref().and_then(|s| s.head.as_ref());
        let head_id = head.map(|h| h.id);
        let last_restore = restore::safety_copies(&self.state)
            .into_iter()
            .filter(|copy| copy.game == key)
            .max_by_key(|copy| copy.created_at_ms)
            .map(|copy| LastRestoreView {
                created_at_ms: copy.created_at_ms.0,
                version_seq: match copy.cause {
                    SafetyCause::Restore { version_seq, .. } => Some(version_seq),
                    SafetyCause::Undo => None,
                },
                finished: copy.finished,
            });
        let (locations, more_locations) = view::locations(&game);
        Ok(GameDetailView {
            key: key.to_string(),
            name: game.name.clone(),
            state,
            message,
            last_backup_ms,
            version_count: summary.as_ref().map(|s| s.snapshot_count),
            size: head.map_or_else(|| game.total_size(), |h| h.total_size),
            more_versions: versions.len() >= VERSIONS_PAGE as usize,
            versions: versions.iter().map(|v| version_view(v, head_id.as_ref())).collect(),
            reachable,
            steam_cloud: game.steam_cloud,
            needs_confirmation: game.needs_confirmation(),
            untracked: untracked_reason(&game).map(str::to_owned),
            last_restore,
            locations,
            more_locations,
            folder: view::save_folder(&game).map(|p| p.display().to_string()),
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

    pub async fn backup_game(&self, key: &str) -> Result<ActionDone, String> {
        let key = parse_key(key)?;
        let engine = self.engine()?;
        let game = self.detected(&key).await?;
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
            Ok(BackupOutcome::Skipped(SkipReason::Busy)) => {
                Err("Une sauvegarde ou une restauration de ce jeu est déjà en cours.".into())
            }
            Err(error) => Err(text::sentence(error)),
        };
        self.record_backup(&key, &game.name, result, Origin::Manual);
        self.refresh_server().await;
        message.map(|message| ActionDone {
            message,
            undo_key: None,
        })
    }

    pub async fn plan_restore(&self, key: &str, seq: u64, steam_cloud: bool) -> Result<PreviewView, String> {
        let key = parse_key(key)?;
        let engine = self.engine()?;
        let game = self.detected(&key).await?;
        let restorer = Restorer::new(&engine, self.host.clone(), (self.probe)());
        let plan = restorer
            .plan_restore(&game, VersionChoice::Seq(seq), RestoreOptions { steam_cloud })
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
