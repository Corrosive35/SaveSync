use savesync_agent::detect::DetectedGame;
use savesync_agent::engine::{BackupOutcome, Engine};
use savesync_agent::state::FirstLinkChoice;
use savesync_agent::sync::{Hold, SyncMode, SyncOutcome, Syncer};
use savesync_core::api::GameSummary;
use savesync_core::{GameKey, UnixMillis};

use super::Agent;
use super::games::parse_key;
use crate::text;
use crate::view::{ActionDone, BatchSummary, FailureView, FirstLinkGame, server_game_for};

const MODE: SyncMode = SyncMode::Background {
    running: false,
    reinstalled: false,
};

fn newest_here(game: &DetectedGame) -> Option<i64> {
    game.files
        .iter()
        .filter_map(|f| f.modified)
        .map(|at| UnixMillis::from_system_time(at).0)
        .filter(|ms| *ms > 0)
        .max()
}

impl Agent {
    /// Jeux qui ont ici une partie que le serveur n'a pas, face à une tête différente : ceux que la réponse concerne.
    /// Ni ceux dont le serveur garde déjà les fichiers (adoptés, repris), ni ceux joués ici (gardés en double).
    pub(super) async fn first_link_games(
        &self,
        engine: &Engine,
        server: &[GameSummary],
        games: &[DetectedGame],
    ) -> Vec<(DetectedGame, GameSummary)> {
        let syncer = Syncer::new(engine, self.host.clone(), (self.probe)());
        let mut found = Vec::new();
        for game in games {
            if game.key_collision || game.files.is_empty() || !game.classes.has_saves_in(&game.files) {
                continue;
            }
            let Some(summary) = server_game_for(server, game).filter(|s| s.head.is_some()) else {
                continue;
            };
            if self.state.head(&game.key).ok().flatten().is_some() {
                continue;
            }
            if let Ok(evaluation) = syncer.evaluate(game, Some(summary), MODE).await
                && evaluation.hold == Some(Hold::FirstLinkPending)
            {
                found.push((game.clone(), summary.clone()));
            }
        }
        found
    }

    pub(super) fn first_link_view(found: &[(DetectedGame, GameSummary)]) -> Vec<FirstLinkGame> {
        found
            .iter()
            .filter_map(|(game, summary)| {
                let head = summary.head.as_ref()?;
                Some(FirstLinkGame {
                    key: game.key.to_string(),
                    name: game.name.clone(),
                    here_ms: newest_here(game),
                    server_ms: head.created_at_ms.0,
                    server_device: head.device_name.clone(),
                })
            })
            .collect()
    }

    /// « Celles du serveur » applique la table tout de suite, sans notification : l'écran de fin résume.
    pub async fn answer_first_link(&self, keep_here: bool) -> Result<BatchSummary, String> {
        let engine = self.engine()?;
        let server = engine.client().games().await.map_err(|e| text::client_error(&e))?.games;
        let games = self.games(true).await;
        let found = self.first_link_games(&engine, &server, &games).await;
        let choice = if keep_here {
            FirstLinkChoice::Device
        } else {
            FirstLinkChoice::Server
        };
        self.state
            .set_first_link_choice(choice)
            .map_err(|e| text::sentence(&e.to_string()))?;
        let syncer = Syncer::new(&engine, self.host.clone(), (self.probe)());
        let mut summary = BatchSummary::default();
        for (index, (game, server)) in found.iter().enumerate() {
            self.progress(
                if keep_here { "backup" } else { "restore" },
                index,
                found.len(),
                Some(game.name.clone()),
            );
            self.set_busy(game, true);
            let result = if keep_here {
                match syncer.keep_here(game, server).await {
                    Ok(BackupOutcome::Sent(_) | BackupOutcome::UpToDate) => Ok(true),
                    Ok(BackupOutcome::Queued { .. }) => {
                        summary.queued += 1;
                        Ok(false)
                    }
                    Ok(BackupOutcome::Skipped(_)) => Ok(false),
                    Err(error) => Err(text::restore_error(&error)),
                }
            } else {
                match syncer.sync_game(game, Some(server), SyncMode::Answered).await {
                    Ok(SyncOutcome::Retrieved(done)) => Ok(done.aside.is_some()),
                    Ok(outcome @ (SyncOutcome::Held(Hold::Running | Hold::Unwatched) | SyncOutcome::Blocked(_)))
                        if matches!(outcome, SyncOutcome::Held(_)) || outcome.retry() =>
                    {
                        summary.waiting.push(game.name.clone());
                        Ok(false)
                    }
                    Ok(_) => Ok(false),
                    Err(error) => Err(text::restore_error(&error)),
                }
            };
            self.set_busy(game, false);
            match result {
                Ok(true) => summary.done += 1,
                Ok(false) => {}
                Err(message) => summary.failed.push(FailureView {
                    name: game.name.clone(),
                    message,
                }),
            }
        }
        self.progress("restore", found.len(), found.len(), None);
        self.refresh_server().await;
        self.events.games_changed();
        Ok(summary)
    }

    /// Carte « Choisir » : partie d'ici héritée d'une version précédente de SaveSync.
    pub async fn choose_part(&self, key: &str, keep_here: bool) -> Result<ActionDone, String> {
        let key: GameKey = parse_key(key)?;
        let engine = self.engine()?;
        let game = self.detected_now(&key).await?;
        let server = engine.client().game(&key).await.map_err(|e| text::client_error(&e))?;
        let syncer = Syncer::new(&engine, self.host.clone(), (self.probe)());
        self.state
            .choice_answered(&key)
            .map_err(|e| text::sentence(&e.to_string()))?;
        let message = match (&server, keep_here) {
            (Some(summary), true) => {
                syncer
                    .keep_here(&game, summary)
                    .await
                    .map_err(|e| text::restore_error(&e))?;
                text::CHOICE_HERE.to_owned()
            }
            _ => match syncer.sync_game(&game, server.as_ref(), SyncMode::Answered).await {
                Ok(SyncOutcome::Retrieved(_)) => text::CHOICE_SERVER.to_owned(),
                Ok(SyncOutcome::BothChanged | SyncOutcome::Sent(_)) => text::CHOICE_BOTH_KEPT.to_owned(),
                Ok(_) => text::CHOICE_SERVER_LATER.to_owned(),
                Err(error) => text::restore_error(&error),
            },
        };
        self.refresh_server().await;
        self.events.games_changed();
        Ok(ActionDone {
            message,
            undo_key: None,
        })
    }
}
