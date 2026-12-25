use std::collections::BTreeSet;

use savesync_core::GameKey;
use savesync_core::api::UpdateGameRequest;

use super::Engine;
use crate::client::ClientError;
use crate::detect::DetectedGame;
use crate::state::StateError;

const SETTING: &str = "games.aliases/";

impl Engine {
    /// Gardés sur l'appareil : une version en file peut partir après un redémarrage, sans scan.
    pub(crate) fn remember_aliases(&self, game: &DetectedGame) {
        if game.aliases.is_empty() {
            return;
        }
        let setting = format!("{SETTING}{}", game.key);
        let Ok(text) = serde_json::to_string(&game.aliases) else {
            return;
        };
        if self.state.setting(&setting).ok().flatten().as_deref() != Some(text.as_str())
            && self.state.set_setting(&setting, &text).is_ok()
        {
            self.linked().remove(&game.key);
        }
        // Dernière version connue sous une autre clé du jeu : sans elle, la partie d'ici paraîtrait différente.
        if matches!(self.state.head(&game.key), Ok(None))
            && let Some(head) = game
                .aliases
                .iter()
                .find_map(|alias| self.state.head(alias).ok().flatten())
        {
            let _ = self.state.set_head(&game.key, &head);
        }
    }

    /// Sous toutes les clés du jeu, sinon `remember_aliases` la remettrait.
    pub(crate) fn forget_head(&self, game: &DetectedGame) -> Result<(), StateError> {
        for key in std::iter::once(&game.key).chain(&game.aliases) {
            self.state.forget_head(key)?;
        }
        Ok(())
    }

    fn aliases_of(&self, key: &GameKey) -> Vec<GameKey> {
        self.state
            .setting(&format!("{SETTING}{key}"))
            .ok()
            .flatten()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Avant le premier envoi, sinon un second jeu naîtrait à côté de celui d'un autre appareil ; faux si aucun n'existe.
    pub(crate) async fn link_aliases(&self, key: &GameKey) -> Result<bool, ClientError> {
        let aliases = self.aliases_of(key);
        if aliases.is_empty() || self.linked().contains(key) {
            return Ok(true);
        }
        let mut found = None;
        for candidate in std::iter::once(key).chain(&aliases) {
            if let Some(summary) = self.client.game(candidate).await? {
                found = Some(summary);
                break;
            }
        }
        let Some(summary) = found else {
            return Ok(false);
        };
        let mut wanted: BTreeSet<GameKey> = summary.aliases.iter().cloned().collect();
        let before = wanted.len();
        for candidate in std::iter::once(key).chain(&aliases) {
            if *candidate == summary.key || wanted.contains(candidate) {
                continue;
            }
            // Déjà un autre jeu sur le serveur : seule son interface web peut réunir les deux.
            match self.client.game(candidate).await? {
                Some(other) if other.key != summary.key => {}
                _ => {
                    wanted.insert(candidate.clone());
                }
            }
        }
        if wanted.len() > before {
            let update = UpdateGameRequest {
                aliases: Some(wanted.into_iter().collect()),
                ..UpdateGameRequest::default()
            };
            if let Err(error) = self.client.update_game(&summary.key, &update).await
                && error.is_temporary()
            {
                return Err(error);
            }
        }
        self.linked().insert(key.clone());
        Ok(true)
    }
}
