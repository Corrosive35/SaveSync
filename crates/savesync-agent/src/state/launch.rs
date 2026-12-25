use std::collections::BTreeSet;

use rusqlite::{OptionalExtension, params};
use savesync_core::{GameKey, SnapshotId, UnixMillis};
use serde::{Deserialize, Serialize};

use super::{LocalState, StateError, to_json};

const AUTO_OPTIONS_KEY: &str = "launch.auto_options";
/// Réglage coupé, options encore dans Steam : elles sont à retirer dès qu'il sera fermé.
const REMOVAL_KEY: &str = "launch.options_removal";
/// Désinstallation en cours : l'app encore ouverte ne doit pas reposer ce qui vient d'être retiré.
const PAUSED_KEY: &str = "launch.options_paused";
const ACCOUNTS_KEY: &str = "launch.accounts";
const SINCE_KEY: &str = "launch.since_ms";

pub(super) fn session_key(game: &GameKey) -> String {
    format!("launch.session.{game}")
}

/// Récupération qui n'a pas pu se faire : retentée jusqu'à ce que la base rejoigne la tête.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingPull {
    pub game: GameKey,
    pub snapshot_id: SnapshotId,
    pub seq: u64,
    pub reason: String,
    pub since_ms: i64,
    pub attempts: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    /// Serveur injoignable au lancement.
    Offline,
    /// Une partie plus récente attendait et n'a pas pu être mise en place.
    Stale,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LaunchSession {
    pub kind: SessionKind,
    pub head: Option<SnapshotId>,
    pub device: Option<String>,
    pub at_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionState {
    Set,
    /// Retirée à la main dans Steam : jamais remise sans l'utilisateur.
    Refused,
}

impl OptionState {
    fn as_str(self) -> &'static str {
        match self {
            Self::Set => "set",
            Self::Refused => "refused",
        }
    }

    fn parse(text: &str) -> Self {
        if text == "refused" { Self::Refused } else { Self::Set }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchOptionRow {
    pub account: u32,
    pub appid: u32,
    /// Option d'origine, remise telle quelle au retrait.
    pub original: String,
    pub ours: String,
    pub state: OptionState,
    pub updated_at_ms: i64,
}

impl LocalState {
    pub fn auto_options(&self) -> Result<bool, StateError> {
        Ok(self.auto_options_choice()? == Some(true))
    }

    /// `None` : l'utilisateur n'a encore rien choisi.
    pub fn auto_options_choice(&self) -> Result<Option<bool>, StateError> {
        Ok(self.setting(AUTO_OPTIONS_KEY)?.and_then(|text| text.parse().ok()))
    }

    pub fn set_auto_options(&self, enabled: bool) -> Result<(), StateError> {
        self.set_setting(AUTO_OPTIONS_KEY, if enabled { "true" } else { "false" })
    }

    pub fn options_removal(&self) -> Result<bool, StateError> {
        Ok(self.setting(REMOVAL_KEY)?.as_deref() == Some("true"))
    }

    pub fn set_options_removal(&self, wanted: bool) -> Result<(), StateError> {
        self.set_setting(REMOVAL_KEY, if wanted { "true" } else { "false" })
    }

    pub fn options_paused(&self) -> Result<bool, StateError> {
        Ok(self.setting(PAUSED_KEY)?.as_deref() == Some("true"))
    }

    pub fn set_options_paused(&self, paused: bool) -> Result<(), StateError> {
        self.set_setting(PAUSED_KEY, if paused { "true" } else { "false" })
    }

    pub fn pending_pull(&self, game: &GameKey) -> Result<Option<PendingPull>, StateError> {
        Ok(self.pending_pulls()?.into_iter().find(|p| &p.game == game))
    }

    pub fn pending_pulls(&self) -> Result<Vec<PendingPull>, StateError> {
        let conn = self.conn();
        let mut statement =
            conn.prepare("SELECT game, snapshot_id, seq, reason, since_ms, attempts FROM pending_pulls ORDER BY game")?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
            ))
        })?;
        let mut found = Vec::new();
        for row in rows {
            let (game, id, seq, reason, since_ms, attempts) = row?;
            let (Ok(game), Ok(snapshot_id)) = (game.parse(), id.parse()) else {
                continue;
            };
            found.push(PendingPull {
                game,
                snapshot_id,
                seq: u64::try_from(seq).unwrap_or(0),
                reason,
                since_ms,
                attempts: u32::try_from(attempts).unwrap_or(u32::MAX),
            });
        }
        Ok(found)
    }

    /// Même tête : un essai de plus ; tête plus récente : elle remplace l'ancienne.
    pub fn note_pending_pull(
        &self,
        game: &GameKey,
        snapshot_id: SnapshotId,
        seq: u64,
        reason: &str,
    ) -> Result<(), StateError> {
        let now = UnixMillis::now().0;
        self.conn().execute(
            "INSERT INTO pending_pulls (game, snapshot_id, seq, reason, since_ms, attempts)
             VALUES (?1, ?2, ?3, ?4, ?5, 1)
             ON CONFLICT (game) DO UPDATE SET
                 attempts = CASE WHEN snapshot_id = excluded.snapshot_id THEN attempts + 1 ELSE 1 END,
                 since_ms = CASE WHEN snapshot_id = excluded.snapshot_id THEN since_ms ELSE excluded.since_ms END,
                 snapshot_id = excluded.snapshot_id,
                 seq = excluded.seq,
                 reason = excluded.reason",
            params![
                game.to_string(),
                snapshot_id.to_string(),
                i64::try_from(seq).unwrap_or(i64::MAX),
                reason,
                now
            ],
        )?;
        Ok(())
    }

    pub fn clear_pending_pull(&self, game: &GameKey) -> Result<(), StateError> {
        self.conn()
            .execute("DELETE FROM pending_pulls WHERE game = ?1", [game.to_string()])?;
        Ok(())
    }

    pub fn launch_session(&self, game: &GameKey) -> Result<Option<LaunchSession>, StateError> {
        Ok(self
            .setting(&session_key(game))?
            .and_then(|text| serde_json::from_str(&text).ok()))
    }

    pub fn set_launch_session(&self, game: &GameKey, session: &LaunchSession) -> Result<(), StateError> {
        self.set_setting(&session_key(game), &to_json(session)?)
    }

    pub fn clear_launch_session(&self, game: &GameKey) -> Result<(), StateError> {
        self.conn()
            .execute("DELETE FROM settings WHERE key = ?1", [session_key(game)])?;
        Ok(())
    }

    /// Date à partir de laquelle un compte connecté sur ce poste reçoit les options : notée une fois.
    pub fn launch_since_ms(&self) -> Result<i64, StateError> {
        if let Some(since) = self.setting(SINCE_KEY)?.and_then(|t| t.parse().ok()) {
            return Ok(since);
        }
        let now = UnixMillis::now().0;
        self.set_setting(SINCE_KEY, &now.to_string())?;
        Ok(now)
    }

    pub fn launch_accounts(&self) -> Result<BTreeSet<u32>, StateError> {
        Ok(self
            .setting(ACCOUNTS_KEY)?
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default())
    }

    pub fn note_launch_accounts(&self, accounts: &BTreeSet<u32>) -> Result<BTreeSet<u32>, StateError> {
        let mut known = self.launch_accounts()?;
        let before = known.len();
        known.extend(accounts);
        if known.len() != before {
            self.set_setting(ACCOUNTS_KEY, &to_json(&known)?)?;
        }
        Ok(known)
    }

    pub fn launch_option(&self, account: u32, appid: u32) -> Result<Option<LaunchOptionRow>, StateError> {
        Ok(self
            .conn()
            .query_row(
                "SELECT original, ours, state, updated_at_ms FROM launch_options WHERE account = ?1 AND appid = ?2",
                params![account, appid],
                |row| {
                    Ok(LaunchOptionRow {
                        account,
                        appid,
                        original: row.get(0)?,
                        ours: row.get(1)?,
                        state: OptionState::parse(&row.get::<_, String>(2)?),
                        updated_at_ms: row.get(3)?,
                    })
                },
            )
            .optional()?)
    }

    pub fn launch_options(&self) -> Result<Vec<LaunchOptionRow>, StateError> {
        let conn = self.conn();
        let mut statement = conn.prepare(
            "SELECT account, appid, original, ours, state, updated_at_ms FROM launch_options ORDER BY account, appid",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(LaunchOptionRow {
                account: row.get(0)?,
                appid: row.get(1)?,
                original: row.get(2)?,
                ours: row.get(3)?,
                state: OptionState::parse(&row.get::<_, String>(4)?),
                updated_at_ms: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn set_launch_option(&self, row: &LaunchOptionRow) -> Result<(), StateError> {
        self.conn().execute(
            "INSERT INTO launch_options (account, appid, original, ours, state, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT (account, appid) DO UPDATE SET original = excluded.original, ours = excluded.ours,
                 state = excluded.state, updated_at_ms = excluded.updated_at_ms",
            params![
                row.account,
                row.appid,
                row.original,
                row.ours,
                row.state.as_str(),
                row.updated_at_ms
            ],
        )?;
        Ok(())
    }

    pub fn forget_launch_option(&self, account: u32, appid: u32) -> Result<(), StateError> {
        self.conn().execute(
            "DELETE FROM launch_options WHERE account = ?1 AND appid = ?2",
            params![account, appid],
        )?;
        Ok(())
    }
}
