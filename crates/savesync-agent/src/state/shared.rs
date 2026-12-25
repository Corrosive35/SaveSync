use std::collections::{BTreeMap, BTreeSet};

use rusqlite::{OptionalExtension, params};
use savesync_core::GameKey;
use savesync_core::api::GameSummary;

use super::{LocalState, StateError, to_json};
use crate::detect::shared::{SharedState, keys_of};

impl LocalState {
    pub fn shared_locations(&self) -> Result<BTreeMap<GameKey, SharedState>, StateError> {
        let conn = self.conn();
        let mut statement = conn.prepare("SELECT game, data FROM shared_locations")?;
        let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
        let mut out = BTreeMap::new();
        for row in rows {
            let (game, data) = row?;
            if let (Ok(game), Ok(shared)) = (game.parse(), serde_json::from_str(&data)) {
                out.insert(game, shared);
            }
        }
        Ok(out)
    }

    pub fn shared_of(&self, game: &GameKey) -> Result<SharedState, StateError> {
        let data: Option<String> = self
            .conn()
            .query_row(
                "SELECT data FROM shared_locations WHERE game = ?1",
                [game.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(data
            .and_then(|data| serde_json::from_str(&data).ok())
            .unwrap_or_default())
    }

    /// Relu et réécrit d'un trait : le scan et l'envoi modifient chacun leur part. `change` ne doit pas utiliser l'état.
    pub fn update_shared(&self, game: &GameKey, change: impl FnOnce(&mut SharedState)) -> Result<(), StateError> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        let data: Option<String> = tx
            .query_row(
                "SELECT data FROM shared_locations WHERE game = ?1",
                [game.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        let before: SharedState = data
            .and_then(|data| serde_json::from_str(&data).ok())
            .unwrap_or_default();
        let mut after = before.clone();
        change(&mut after);
        if after == before {
            return Ok(());
        }
        tx.execute(
            "INSERT INTO shared_locations (game, data) VALUES (?1, ?2) \
             ON CONFLICT (game) DO UPDATE SET data = excluded.data",
            params![game.to_string(), to_json(&after)?],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Liste complète du serveur : rend les jeux dont les emplacements ont changé depuis la dernière reçue.
    pub fn receive_locations(&self, list: &[GameSummary]) -> Result<BTreeSet<GameKey>, StateError> {
        let before = self.shared_locations()?;
        let mut changed = BTreeSet::new();
        for summary in list {
            for key in keys_of(summary) {
                let known = before.get(key).map(|s| s.received.as_slice()).unwrap_or_default();
                if known != summary.save_locations {
                    self.update_shared(key, |shared| shared.received.clone_from(&summary.save_locations))?;
                    changed.insert(summary.key.clone());
                }
            }
        }
        // Un jeu effacé du serveur pourra republier ses emplacements s'il y revient.
        for (key, shared) in &before {
            if !list.iter().any(|s| keys_of(s).any(|k| k == key))
                && !(shared.received.is_empty() && shared.published.is_empty())
            {
                self.update_shared(key, |shared| {
                    shared.received.clear();
                    shared.published.clear();
                    shared.refused = None;
                })?;
            }
        }
        Ok(changed)
    }
}
