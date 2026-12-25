use std::collections::{BTreeMap, BTreeSet};

use rusqlite::params;
use savesync_core::snapshot::Entry;
use savesync_core::{GameKey, UnixMillis};

use super::{LocalState, StateError, to_json};
use crate::detect::known::from_entries;
use crate::detect::{KnownLocation, Presence};

impl LocalState {
    pub fn head_keys(&self) -> Result<BTreeSet<GameKey>, StateError> {
        let conn = self.conn();
        let mut statement = conn.prepare("SELECT game FROM heads")?;
        let keys = statement
            .query_map([], |row| row.get::<_, String>(0))?
            .filter_map(|key| key.ok()?.parse().ok())
            .collect();
        Ok(keys)
    }

    pub fn known_locations(&self) -> Result<BTreeMap<GameKey, Vec<KnownLocation>>, StateError> {
        let conn = self.conn();
        let mut statement = conn.prepare("SELECT game, data FROM known_locations")?;
        let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
        let mut out = BTreeMap::new();
        for row in rows {
            let (game, data) = row?;
            // Une ligne illisible est ignorée : elle sera réécrite au prochain scan qui trouve des fichiers.
            if let (Ok(game), Ok(locations)) = (game.parse(), serde_json::from_str(&data)) {
                out.insert(game, locations);
            }
        }
        Ok(out)
    }

    pub fn set_known_locations(&self, game: &GameKey, locations: &[KnownLocation]) -> Result<(), StateError> {
        self.conn().execute(
            "INSERT INTO known_locations (game, data) VALUES (?1, ?2) \
             ON CONFLICT (game) DO UPDATE SET data = excluded.data",
            params![game.to_string(), to_json(&locations)?],
        )?;
        Ok(())
    }

    /// Un jeu qui a une base sans emplacement mémorisé reprend les noms exacts des fichiers de cette base.
    pub fn seed_known_locations(&self) -> Result<(), StateError> {
        let heads: Vec<(String, String)> = {
            let conn = self.conn();
            let mut statement =
                conn.prepare("SELECT game, entries FROM heads WHERE game NOT IN (SELECT game FROM known_locations)")?;
            statement
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<_, _>>()?
        };
        let now = UnixMillis::now();
        for (game, entries) in heads {
            let (Ok(game), Ok(entries)) = (game.parse::<GameKey>(), serde_json::from_str::<Vec<Entry>>(&entries))
            else {
                continue;
            };
            let known = from_entries(entries.iter().map(|e| &e.path), now);
            if !known.is_empty() {
                self.set_known_locations(&game, &known)?;
            }
        }
        Ok(())
    }

    pub fn forget_known_locations(&self, games: &[GameKey]) -> Result<(), StateError> {
        let conn = self.conn();
        for game in games {
            conn.execute("DELETE FROM known_locations WHERE game = ?1", [game.to_string()])?;
        }
        Ok(())
    }

    pub fn presences(&self) -> Result<BTreeMap<GameKey, Presence>, StateError> {
        let conn = self.conn();
        let mut statement = conn.prepare("SELECT game, data FROM presence")?;
        let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
        let mut out = BTreeMap::new();
        for row in rows {
            let (game, data) = row?;
            if let (Ok(game), Ok(presence)) = (game.parse(), serde_json::from_str(&data)) {
                out.insert(game, presence);
            }
        }
        Ok(out)
    }

    pub fn set_presence(&self, game: &GameKey, presence: &Presence) -> Result<(), StateError> {
        self.conn().execute(
            "INSERT INTO presence (game, data) VALUES (?1, ?2) ON CONFLICT (game) DO UPDATE SET data = excluded.data",
            params![game.to_string(), to_json(presence)?],
        )?;
        Ok(())
    }

    pub fn forget_presence(&self, games: &[GameKey]) -> Result<(), StateError> {
        let conn = self.conn();
        for game in games {
            conn.execute("DELETE FROM presence WHERE game = ?1", [game.to_string()])?;
        }
        Ok(())
    }

    /// « Masquer cette alerte » : jusqu'à ce que des fichiers reviennent puis disparaissent à nouveau.
    pub fn hide_missing(&self, game: &GameKey) -> Result<(), StateError> {
        let mut presence = self.presences()?.remove(game).unwrap_or_default();
        presence.hidden = true;
        self.set_presence(game, &presence)
    }

    pub fn note_missing_notified(&self, game: &GameKey) -> Result<bool, StateError> {
        let mut presence = self.presences()?.remove(game).unwrap_or_default();
        if presence.notified {
            return Ok(false);
        }
        presence.notified = true;
        self.set_presence(game, &presence)?;
        Ok(true)
    }
}
