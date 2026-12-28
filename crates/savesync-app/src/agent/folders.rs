use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use savesync_agent::detect::chosen::{self, ChosenFolder};
use savesync_agent::engine::{BackupOutcome, SkipReason};
use savesync_agent::sync::{SyncMode, SyncOutcome, Syncer};
use savesync_core::{GameKey, RootToken, SnapshotReason};

use super::games::parse_key;
use super::{Agent, Origin};
use crate::text;
use crate::view::{ActionDone, FolderPreviewView, server_game_for};

fn backup_message(name: &str, empty: bool, result: &Result<BackupOutcome, String>) -> String {
    match result {
        Ok(BackupOutcome::Sent(sent)) if sent.needs_review => text::associated_both(name),
        Ok(BackupOutcome::Sent(_) | BackupOutcome::UpToDate | BackupOutcome::Skipped(SkipReason::NoSaves)) if empty => {
            text::folder_empty(name)
        }
        Ok(BackupOutcome::Sent(_) | BackupOutcome::UpToDate) => text::folder_saved(name),
        Ok(BackupOutcome::Queued {
            server_unreachable: true,
            ..
        }) => text::folder_offline(name),
        _ => text::folder_not_saved(name),
    }
}

impl Agent {
    pub async fn check_folder(&self, key: &str, folder: &str) -> Result<FolderPreviewView, String> {
        let key = parse_key(key)?;
        let games = self.games(false).await;
        let game = games.iter().find(|g| g.key == key).ok_or(text::UNKNOWN_GAME)?;
        let found = chosen::check(&self.state, &self.host, &games, game, Path::new(folder))
            .map_err(|e| text::sentence(&e.to_string()))?;
        let on_server = server_game_for(&self.known_server_games().await, game).is_some_and(|s| s.head.is_some());
        let ChosenFolder {
            folder,
            files,
            size,
            names,
            newest,
            ..
        } = found;
        Ok(FolderPreviewView {
            folder: folder.display().to_string(),
            files,
            size,
            names,
            newest_ms: newest
                .and_then(|at| at.duration_since(UNIX_EPOCH).ok())
                .and_then(|since| i64::try_from(since.as_millis()).ok()),
            on_server,
            replaces: game.truncated,
        })
    }

    /// Avec Proton, les saves sont dans un dossier caché, sous un numéro : introuvable à la main.
    pub async fn folder_start(&self, key: Option<&str>) -> PathBuf {
        let home = self.home().to_path_buf();
        let Some(key) = key.and_then(|key| parse_key(key).ok()) else {
            return home;
        };
        let games = self.games(false).await;
        let game = games.iter().find(|g| g.key == key);
        game.and_then(|game| {
            let prefix = game.proton_prefix.as_deref()?;
            let envs = game.environments(&self.host);
            let user = envs
                .iter()
                .filter_map(|env| env.root_dir(&RootToken::Home))
                .find(|dir| dir.starts_with(prefix) && dir.is_dir())?;
            Some(user.to_path_buf())
        })
        .unwrap_or(home)
    }

    pub async fn choose_folder(&self, key: &str, folder: &str) -> Result<ActionDone, String> {
        let key = parse_key(key)?;
        let games = self.games(true).await;
        let game = games.iter().find(|g| g.key == key).ok_or(text::UNKNOWN_GAME)?;
        let chosen = chosen::choose(&self.state, &self.host, &games, game, Path::new(folder))
            .map_err(|e| text::sentence(&e.to_string()))?;
        let done = self.fill_chosen_folder(&key, chosen.files == 0).await;
        self.events.games_changed();
        done
    }

    /// Une version du serveur passe d'abord par la synchro ordinaire ; deux parties différentes sont gardées toutes les
    /// deux.
    async fn fill_chosen_folder(&self, key: &GameKey, empty: bool) -> Result<ActionDone, String> {
        let game = self.detected_now(key).await?;
        let name = game.name.clone();
        let done = |message: String| {
            Ok(ActionDone {
                message,
                undo_key: None,
            })
        };
        let Ok(engine) = self.engine() else {
            return done(text::associated(&name));
        };
        if game.truncated {
            return done(text::folder_not_saved(&name));
        }
        let summary = engine.client().game(key).await.ok().flatten();
        if let Some(summary) = summary.filter(|s| s.head.is_some()) {
            engine.publish_locations(&game).await;
            self.set_busy(&game, true);
            let syncer = Syncer::new(&engine, self.host.clone(), (self.probe)());
            let outcome = syncer.sync_game(&game, Some(&summary), SyncMode::Requested).await;
            self.set_busy(&game, false);
            match outcome {
                Ok(SyncOutcome::Retrieved(retrieved)) => {
                    self.refresh_server().await;
                    return Ok(ActionDone {
                        message: text::associated_restored(&name),
                        undo_key: retrieved.report.safety_copy.is_some().then(|| key.to_string()),
                    });
                }
                Ok(SyncOutcome::UpToDate | SyncOutcome::Adopted) if empty => {
                    return done(text::folder_empty(&name));
                }
                Ok(SyncOutcome::UpToDate | SyncOutcome::Adopted) => return done(text::associated_up_to_date(&name)),
                Ok(SyncOutcome::BothChanged | SyncOutcome::NeedsSend) => {}
                Ok(_) | Err(_) => {
                    let _ = self.state.update_shared(key, |shared| shared.recheck = true);
                    return done(text::associated_later(&name));
                }
            }
        }
        let game = self.detected_now(key).await?;
        if game.files.is_empty() && game.shared.joining.is_empty() {
            return done(text::folder_empty(&name));
        }
        self.set_busy(&game, true);
        let result = engine
            .backup(&game, SnapshotReason::Manual)
            .await
            .map_err(|e| e.to_string());
        self.set_busy(&game, false);
        let message = backup_message(&name, empty, &result);
        self.record_backup(key, &name, result, Origin::Manual);
        self.refresh_server().await;
        done(message)
    }

    pub async fn withdraw_folder(&self, key: &str, pattern: &str) -> Result<ActionDone, String> {
        let key = parse_key(key)?;
        let withdrawn = chosen::withdraw(&self.state, &key, pattern).map_err(|e| text::sentence(&e.to_string()))?;
        if !withdrawn {
            return Err(text::FOLDER_GONE.into());
        }
        self.rescan().await;
        let games = self.games(false).await;
        let game = games.iter().find(|g| g.key == key);
        let message = if game.is_some_and(|g| g.shared.kept.contains(pattern)) {
            text::FOLDER_STILL_SAVED
        } else {
            text::FOLDER_WITHDRAWN
        };
        Ok(ActionDone {
            message: message.into(),
            undo_key: None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_backup_is_never_announced_as_a_success() {
        let queued = |server_unreachable| {
            Ok(BackupOutcome::Queued {
                reason: "refusée".into(),
                server_unreachable,
            })
        };
        let failed = text::folder_not_saved("Hades");
        for result in [
            Err("disque plein".to_owned()),
            queued(false),
            Ok(BackupOutcome::Skipped(SkipReason::TooManyFiles)),
        ] {
            for empty in [false, true] {
                assert_eq!(backup_message("Hades", empty, &result), failed, "{result:?}");
            }
        }
        assert_eq!(
            backup_message("Hades", false, &queued(true)),
            text::folder_offline("Hades")
        );
        let up_to_date = Ok(BackupOutcome::UpToDate);
        assert_eq!(backup_message("Hades", false, &up_to_date), text::folder_saved("Hades"));
        assert_eq!(backup_message("Hades", true, &up_to_date), text::folder_empty("Hades"));
    }
}
