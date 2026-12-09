use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::time::Duration;

use rusqlite::{OptionalExtension, TransactionBehavior, params};
use savesync_core::{GameKey, SnapshotId, UnixMillis};
use serde::{Deserialize, Serialize};

use super::{INSTALLED_AT_KEY, INSTALLED_KEY, LocalState, SERVER_TIME_KEY, StateError, to_json};

/// Écart maximal entre la dernière fois que le jeu a été vu fermé et le début (ou la fin) de la partie.
pub const SEEN_GAP: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AsideKind {
    Leftovers,
    FirstLaunch,
}

/// Partie vue par cette instance : `complete` seulement si le jeu a été vu fermé juste avant et juste après.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub start_ms: i64,
    pub end_ms: i64,
    pub duration_ms: i64,
    pub complete: bool,
}

impl Session {
    /// L'option de lancement et l'app voient la même partie : à `SEEN_GAP` près, c'est une seule partie.
    fn overlaps(&self, other: &Session) -> bool {
        let gap = i64::try_from(SEEN_GAP.as_millis()).unwrap_or(i64::MAX);
        self.start_ms <= other.end_ms.saturating_add(gap) && other.start_ms <= self.end_ms.saturating_add(gap)
    }

    fn merge(&mut self, other: &Session) {
        let start = self.start_ms.min(other.start_ms);
        let end = self.end_ms.max(other.end_ms);
        self.duration_ms = self.duration_ms.max(other.duration_ms).max(end.saturating_sub(start));
        self.start_ms = start;
        self.end_ms = end;
        self.complete |= other.complete;
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeenFiles {
    pub at_ms: i64,
    pub paths: Vec<String>,
}

/// Jeu apparu parmi les jeux installés sans version connue ici : ses fichiers ne partent pas seuls.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Examination {
    pub t0_ms: i64,
    /// Date du scan où le jeu est apparu : l'attente d'un téléchargement se compte d'elle, pas de T0.
    #[serde(default)]
    pub appeared_ms: Option<i64>,
    #[serde(default)]
    pub installing: bool,
    #[serde(default)]
    pub sessions: u32,
    #[serde(default)]
    pub session: Option<Session>,
    #[serde(default)]
    pub seen: Option<SeenFiles>,
    /// Mise de côté envoyée, pas encore mise en place : sa reprise garde son type.
    #[serde(default)]
    pub pending: Option<(SnapshotId, AsideKind)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetAside {
    /// `None` après un changement de serveur : seule la copie reste.
    pub snapshot_id: Option<SnapshotId>,
    pub seq: u64,
    pub kind: AsideKind,
    pub copy: Option<PathBuf>,
    pub files_modified_ms: Option<i64>,
    pub until_ms: i64,
    pub at_ms: i64,
}

impl LocalState {
    /// Une seule transaction : un arrêt brutal ne sépare jamais la liste notée des jeux à examiner.
    pub fn note_installed_at(
        &self,
        installed: &BTreeSet<GameKey>,
        eligible: &BTreeMap<GameKey, bool>,
        at: UnixMillis,
    ) -> Result<BTreeSet<GameKey>, StateError> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let setting = |key: &str| -> Result<Option<String>, StateError> {
            Ok(tx
                .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| row.get(0))
                .optional()?)
        };
        let before: Option<BTreeSet<GameKey>> = match setting(INSTALLED_KEY)? {
            Some(text) => {
                let keys: Vec<String> = serde_json::from_str(&text).map_err(|e| StateError::Corrupt(e.to_string()))?;
                Some(keys.iter().filter_map(|k| k.parse().ok()).collect())
            }
            None => None,
        };
        let t0: Option<i64> = setting(INSTALLED_AT_KEY)?.and_then(|text| text.parse().ok());
        let appeared: BTreeSet<GameKey> = before
            .map(|before| installed.difference(&before).cloned().collect())
            .unwrap_or_default();
        let keys: Vec<String> = installed.iter().map(ToString::to_string).collect();
        let upsert = "INSERT INTO settings (key, value) VALUES (?1, ?2) \
                      ON CONFLICT (key) DO UPDATE SET value = excluded.value";
        tx.execute(upsert, params![INSTALLED_KEY, to_json(&keys)?])?;
        tx.execute(upsert, params![INSTALLED_AT_KEY, at.0.to_string()])?;

        let rows: Vec<(String, String)> = {
            let mut statement = tx.prepare("SELECT game, data FROM examinations")?;
            let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            rows.collect::<Result<_, _>>()?
        };
        for (game, data) in rows {
            let key: Option<GameKey> = game.parse().ok();
            if key
                .as_ref()
                .is_none_or(|k| !eligible.contains_key(k) || appeared.contains(k))
            {
                tx.execute("DELETE FROM examinations WHERE game = ?1", [&game])?;
            } else if key.as_ref().is_some_and(|k| eligible.get(k) == Some(&true)) {
                let mut exam: Examination =
                    serde_json::from_str(&data).map_err(|e| StateError::Corrupt(e.to_string()))?;
                if !exam.installing {
                    exam.installing = true;
                    tx.execute(
                        "UPDATE examinations SET data = ?1 WHERE game = ?2",
                        params![to_json(&exam)?, game],
                    )?;
                }
            }
        }
        if let Some(t0) = t0 {
            for key in appeared.iter().filter(|k| eligible.contains_key(*k)) {
                let known: bool = tx
                    .query_row("SELECT 1 FROM heads WHERE game = ?1", [key.to_string()], |_| Ok(true))
                    .optional()?
                    .is_some();
                if known {
                    continue;
                }
                let exam = Examination {
                    t0_ms: t0,
                    appeared_ms: Some(at.0),
                    installing: eligible.get(key) == Some(&true),
                    sessions: 0,
                    session: None,
                    seen: None,
                    pending: None,
                };
                tx.execute(
                    "INSERT INTO examinations (game, data) VALUES (?1, ?2) \
                     ON CONFLICT (game) DO UPDATE SET data = excluded.data",
                    params![key.to_string(), to_json(&exam)?],
                )?;
            }
        }
        tx.commit()?;
        Ok(appeared)
    }

    pub fn examination(&self, game: &GameKey) -> Result<Option<Examination>, StateError> {
        let data: Option<String> = self
            .conn()
            .query_row(
                "SELECT data FROM examinations WHERE game = ?1",
                [game.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        data.map(|d| serde_json::from_str(&d).map_err(|e| StateError::Corrupt(e.to_string())))
            .transpose()
    }

    pub fn examinations(&self) -> Result<Vec<GameKey>, StateError> {
        let conn = self.conn();
        let mut statement = conn.prepare("SELECT game FROM examinations ORDER BY game")?;
        let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
        let mut keys = Vec::new();
        for row in rows {
            if let Ok(key) = row?.parse() {
                keys.push(key);
            }
        }
        Ok(keys)
    }

    pub fn update_examination(
        &self,
        game: &GameKey,
        change: impl FnOnce(&mut Examination),
    ) -> Result<bool, StateError> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let data: Option<String> = tx
            .query_row(
                "SELECT data FROM examinations WHERE game = ?1",
                [game.to_string()],
                |row| row.get(0),
            )
            .optional()?;
        let Some(data) = data else {
            return Ok(false);
        };
        let mut exam: Examination = serde_json::from_str(&data).map_err(|e| StateError::Corrupt(e.to_string()))?;
        change(&mut exam);
        tx.execute(
            "UPDATE examinations SET data = ?1 WHERE game = ?2",
            params![to_json(&exam)?, game.to_string()],
        )?;
        tx.commit()?;
        Ok(true)
    }

    pub fn record_session(&self, game: &GameKey, session: Session) -> Result<bool, StateError> {
        self.update_examination(game, |exam| match &mut exam.session {
            Some(known) if exam.sessions == 1 && known.overlaps(&session) => known.merge(&session),
            known => {
                exam.sessions = exam.sessions.saturating_add(1);
                known.get_or_insert(session);
            }
        })
    }

    pub fn forget_examination(&self, game: &GameKey) -> Result<(), StateError> {
        self.conn()
            .execute("DELETE FROM examinations WHERE game = ?1", [game.to_string()])?;
        Ok(())
    }

    pub fn set_aside(&self, game: &GameKey) -> Result<Option<SetAside>, StateError> {
        let data: Option<String> = self
            .conn()
            .query_row("SELECT data FROM asides WHERE game = ?1", [game.to_string()], |row| {
                row.get(0)
            })
            .optional()?;
        data.map(|d| serde_json::from_str(&d).map_err(|e| StateError::Corrupt(e.to_string())))
            .transpose()
    }

    /// Une fois la mise en place finie : l'examen est clos dans la même transaction.
    pub fn record_set_aside(&self, game: &GameKey, aside: &SetAside) -> Result<(), StateError> {
        let mut conn = self.conn();
        let tx = conn.transaction()?;
        tx.execute(
            "INSERT INTO asides (game, data) VALUES (?1, ?2) ON CONFLICT (game) DO UPDATE SET data = excluded.data",
            params![game.to_string(), to_json(aside)?],
        )?;
        tx.execute("DELETE FROM examinations WHERE game = ?1", [game.to_string()])?;
        tx.commit()?;
        Ok(())
    }

    /// Date de version la plus récente vue du serveur : une horloge locale en avance ne purge rien.
    pub fn server_time(&self) -> Result<Option<UnixMillis>, StateError> {
        Ok(self
            .setting(SERVER_TIME_KEY)?
            .and_then(|t| t.parse().ok())
            .map(UnixMillis))
    }

    pub fn note_server_time(&self, at: UnixMillis) -> Result<(), StateError> {
        if self.server_time()?.is_none_or(|known| known < at) {
            self.set_setting(SERVER_TIME_KEY, &at.0.to_string())?;
        }
        Ok(())
    }

    pub fn forget_set_aside(&self, game: &GameKey) -> Result<(), StateError> {
        self.conn()
            .execute("DELETE FROM asides WHERE game = ?1", [game.to_string()])?;
        Ok(())
    }
}

/// Un autre serveur ne connaît pas ces versions : seules les copies gardées ici restent reprenables.
pub(super) fn keep_copies(tx: &rusqlite::Transaction<'_>) -> Result<(), StateError> {
    let rows: Vec<(String, String)> = {
        let mut statement = tx.prepare("SELECT game, data FROM asides")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    for (game, data) in rows {
        let kept = serde_json::from_str::<SetAside>(&data)
            .ok()
            .filter(|aside| aside.copy.as_deref().is_some_and(std::path::Path::is_dir));
        match kept {
            Some(mut aside) => {
                aside.snapshot_id = None;
                tx.execute(
                    "UPDATE asides SET data = ?1 WHERE game = ?2",
                    params![to_json(&aside)?, game],
                )?;
            }
            None => {
                tx.execute("DELETE FROM asides WHERE game = ?1", [&game])?;
            }
        }
    }
    tx.execute("DELETE FROM settings WHERE key = ?1", [SERVER_TIME_KEY])?;
    Ok(())
}
