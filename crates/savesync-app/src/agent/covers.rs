use savesync_agent::covers::CoverTarget;
use savesync_core::GameKey;

use super::Agent;

impl Agent {
    /// Jamais de scan ici : un jeu pas encore vu (jeu seulement sur le serveur) se cherche par sa clé et son nom.
    pub fn cover_target(&self, key: &GameKey, name: &str) -> CoverTarget {
        let inner = self.lock();
        let game = inner
            .games
            .as_deref()
            .and_then(|games| games.iter().find(|g| &g.key == key || g.aliases.contains(key)));
        match game {
            Some(game) => CoverTarget::from_game(game, &inner.steam_roots),
            None => CoverTarget::from_key(key, name, &inner.steam_roots),
        }
    }

    /// Une clé inventée ne déclenche ni lecture ni téléchargement.
    pub async fn known_cover_target(&self, key: &GameKey) -> Option<CoverTarget> {
        let games = self.games(false).await;
        let game = games.iter().find(|g| &g.key == key || g.aliases.contains(key))?;
        Some(CoverTarget::from_game(game, &self.steam_roots()))
    }
}
