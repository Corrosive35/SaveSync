use std::path::Path;

use savesync_agent::custom::{self, Added};
use savesync_agent::engine::BackupOutcome;
use savesync_agent::sync::{SyncMode, SyncOutcome, Syncer};
use savesync_core::api::GameSummary;
use savesync_core::{GameKey, SnapshotReason};

use super::{Agent, Origin, SERVER_FRESH};
use crate::text;
use crate::view::ActionDone;

impl Agent {
    pub(super) async fn known_server_games(&self) -> Vec<GameSummary> {
        if self.is_linked() {
            self.server_games(SERVER_FRESH).await
        } else {
            Vec::new()
        }
    }

    pub async fn add_game(&self, name: &str, folder: &str) -> Result<ActionDone, String> {
        let server = self.known_server_games().await;
        let games = self.games(false).await;
        let Added { game, associated } = custom::add(&self.state, &self.host, name, Path::new(folder), &server, &games)
            .map_err(|e| text::sentence(&e.to_string()))?;
        self.rescan().await;
        if associated {
            let summary = server.iter().find(|s| s.key == game.key).cloned();
            return Ok(self.put_latest_in_place(&game.key, &game.name, summary).await);
        }
        Ok(ActionDone {
            message: self.first_backup(&game.key, &game.name).await,
            undo_key: None,
        })
    }

    /// Sans attendre le prochain rattrapage : rien ne signale la fin d'une partie d'un jeu ajouté à la main.
    async fn first_backup(&self, key: &GameKey, name: &str) -> String {
        let (Ok(engine), Ok(game)) = (self.engine(), self.detected_now(key).await) else {
            return text::added(name);
        };
        let result = engine
            .backup(&game, SnapshotReason::Manual)
            .await
            .map_err(|e| e.to_string());
        let message = match &result {
            Ok(BackupOutcome::Sent(_)) => text::added_and_saved(name),
            Ok(BackupOutcome::Queued {
                server_unreachable: true,
                ..
            }) => text::added_offline(name),
            _ => text::added(name),
        };
        self.record_backup(key, name, result, Origin::Manual);
        self.refresh_server().await;
        message
    }

    pub async fn associate_game(&self, key: &str, folder: &str) -> Result<ActionDone, String> {
        let key: GameKey = key.parse().map_err(|_| text::UNKNOWN_GAME.to_owned())?;
        let server = self.known_server_games().await;
        let summary = server.iter().find(|s| s.key == key).cloned();
        let name = summary
            .as_ref()
            .map(|s| s.name.clone())
            .or_else(|| {
                custom::list(&self.state)
                    .ok()?
                    .into_iter()
                    .find(|g| g.key == key)
                    .map(|g| g.name)
            })
            .ok_or_else(|| text::UNKNOWN_GAME.to_owned())?;
        let games = self.games(false).await;
        let game = custom::associate(&self.state, &self.host, &key, &name, Path::new(folder), &games)
            .map_err(|e| text::sentence(&e.to_string()))?;
        self.rescan().await;
        Ok(self.put_latest_in_place(&game.key, &game.name, summary).await)
    }

    /// Comme une récupération automatique : copie de sécurité, jamais de programme ni d'écrasement d'une autre partie.
    async fn put_latest_in_place(&self, key: &GameKey, name: &str, summary: Option<GameSummary>) -> ActionDone {
        let done = |message: String, undo: bool| ActionDone {
            message,
            undo_key: undo.then(|| key.to_string()),
        };
        let (Ok(engine), Some(summary)) = (self.engine(), summary) else {
            return done(text::associated(name), false);
        };
        let Ok(game) = self.detected_now(key).await else {
            return done(text::associated(name), false);
        };
        let syncer = Syncer::new(&engine, self.host.clone(), (self.probe)());
        self.lock().restoring = Some(name.to_owned());
        self.changed();
        let outcome = syncer.sync_game(&game, Some(&summary), SyncMode::Requested).await;
        self.lock().restoring = None;
        self.refresh_server().await;
        match outcome {
            Ok(SyncOutcome::Retrieved(_)) => done(text::associated_restored(name), true),
            Ok(SyncOutcome::UpToDate | SyncOutcome::Adopted) => done(text::associated_up_to_date(name), false),
            Ok(SyncOutcome::BothChanged | SyncOutcome::NeedsSend) => done(text::associated_both(name), false),
            Ok(_) => done(text::associated_later(name), false),
            Err(error) => done(
                format!("{} {}", text::associated(name), text::restore_error(&error)),
                false,
            ),
        }
    }

    pub async fn remove_game(&self, key: &str) -> Result<ActionDone, String> {
        let key: GameKey = key.parse().map_err(|_| text::UNKNOWN_GAME.to_owned())?;
        let removed = custom::remove(&self.state, &key).map_err(|e| text::sentence(&e.to_string()))?;
        self.rescan().await;
        Ok(ActionDone {
            message: text::removed(&removed.name),
            undo_key: None,
        })
    }
}
