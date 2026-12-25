use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

use rusqlite::{OptionalExtension, TransactionBehavior, params};
use savesync_core::{GameKey, SnapshotId, UnixMillis};
use serde::{Deserialize, Serialize};

use super::{INSTALLED_KEY, LocalState, SERVER_TIME_KEY, StateError, to_json};

const FIRST_LINK_CHOICE_KEY: &str = "sync.first_link_choice";
const CHOICES_KEY: &str = "sync.choices";

fn played_key(game: &GameKey) -> String {
    format!("sync.played_here.{game}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AsideKind {
    Leftovers,
    FirstLaunch,
}

/// Réponse à la question de la première liaison, pour les jeux qui ont ici une partie que le serveur n'a pas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstLinkChoice {
    Server,
    Device,
}

impl FirstLinkChoice {
    fn as_str(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Device => "device",
        }
    }
}

/// Sans réponse dans l'app (liaison par Decky, agent seul), la règle par défaut s'applique passé ce délai.
pub const FIRST_LINK_WAIT: Duration = Duration::from_secs(24 * 3600);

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
    /// Appareil dont la partie a été mise en place à la place de ces fichiers.
    #[serde(default)]
    pub from_device: Option<String>,
}

impl LocalState {
    /// Jeux apparus depuis la liste notée précédente ; aucun à la toute première.
    pub fn note_installed(&self, installed: &BTreeSet<GameKey>) -> Result<BTreeSet<GameKey>, StateError> {
        let mut conn = self.conn();
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let before: Option<String> = tx
            .query_row("SELECT value FROM settings WHERE key = ?1", [INSTALLED_KEY], |row| {
                row.get(0)
            })
            .optional()?;
        let appeared = match before {
            Some(text) => {
                let keys: Vec<String> = serde_json::from_str(&text).map_err(|e| StateError::Corrupt(e.to_string()))?;
                let before: BTreeSet<GameKey> = keys.iter().filter_map(|k| k.parse().ok()).collect();
                installed.difference(&before).cloned().collect()
            }
            None => BTreeSet::new(),
        };
        let keys: Vec<String> = installed.iter().map(ToString::to_string).collect();
        tx.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
            params![INSTALLED_KEY, to_json(&keys)?],
        )?;
        tx.commit()?;
        Ok(appeared)
    }

    /// Seul signal d'une progression faite ici sans version connue : une partie jouée alors que rien n'avait été
    /// récupéré.
    pub fn note_played_here(&self, game: &GameKey) -> Result<(), StateError> {
        if self.head(game)?.is_some() {
            return Ok(());
        }
        self.set_setting(&played_key(game), "1")
    }

    pub fn played_here(&self, game: &GameKey) -> Result<bool, StateError> {
        Ok(self.setting(&played_key(game))?.as_deref() == Some("1"))
    }

    pub fn first_link_choice(&self) -> Result<Option<FirstLinkChoice>, StateError> {
        Ok(match self.setting(FIRST_LINK_CHOICE_KEY)?.as_deref() {
            Some("server") => Some(FirstLinkChoice::Server),
            Some("device") => Some(FirstLinkChoice::Device),
            _ => None,
        })
    }

    pub fn set_first_link_choice(&self, choice: FirstLinkChoice) -> Result<(), StateError> {
        self.set_setting(FIRST_LINK_CHOICE_KEY, choice.as_str())
    }

    /// Rien n'est mis de côté avant la réponse, ou avant `FIRST_LINK_WAIT` sans interface.
    pub fn first_link_pending(&self, now: UnixMillis) -> Result<bool, StateError> {
        if self.first_link_choice()?.is_some() {
            return Ok(false);
        }
        let wait = i64::try_from(FIRST_LINK_WAIT.as_millis()).unwrap_or(i64::MAX);
        Ok(self
            .server_link()?
            .is_some_and(|link| now.0 < link.linked_at_ms.0.saturating_add(wait)))
    }

    /// Jeux dont un examen d'une version précédente n'était pas fini : la question est posée jeu par jeu.
    pub fn choices_pending(&self) -> Result<BTreeSet<GameKey>, StateError> {
        Ok(self
            .setting(CHOICES_KEY)?
            .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
            .unwrap_or_default()
            .iter()
            .filter_map(|k| k.parse().ok())
            .collect())
    }

    pub fn choice_answered(&self, game: &GameKey) -> Result<(), StateError> {
        let mut pending = self.choices_pending()?;
        if pending.remove(game) {
            let keys: Vec<String> = pending.iter().map(ToString::to_string).collect();
            self.set_setting(CHOICES_KEY, &to_json(&keys)?)?;
        }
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

    pub fn record_set_aside(&self, game: &GameKey, aside: &SetAside) -> Result<(), StateError> {
        self.conn().execute(
            "INSERT INTO asides (game, data) VALUES (?1, ?2) ON CONFLICT (game) DO UPDATE SET data = excluded.data",
            params![game.to_string(), to_json(aside)?],
        )?;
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

/// Un autre serveur, ou plus de serveur : la question de la première liaison sera reposée.
pub(super) fn forget_first_link(tx: &rusqlite::Transaction<'_>) -> Result<(), StateError> {
    tx.execute(
        "DELETE FROM settings WHERE key = ?1 OR key LIKE 'sync.played\\_here.%' ESCAPE '\\' \
         OR key LIKE 'sync.fresh.%' OR key LIKE 'launch.session.%'",
        [FIRST_LINK_CHOICE_KEY],
    )?;
    Ok(())
}

/// Les examens d'une version précédente sont lus une dernière fois : un jeu sans version connue ici devient une
/// question, jamais une mise de côté d'office. La table reste, vide, pour qu'une version précédente la relise.
const REFUSED_SESSIONS: u64 = 2;

pub(super) fn migrate_examinations(conn: &rusqlite::Connection) -> Result<(), StateError> {
    let rows: Vec<(String, String)> = {
        let mut statement = conn
            .prepare("SELECT game, data FROM examinations WHERE game NOT IN (SELECT game FROM heads) ORDER BY game")?;
        let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<Result<_, _>>()?
    };
    // Un refus effaçait l'examen : seuls restent ceux que la version précédente aurait refusés au passage suivant,
    // joués ici plusieurs fois. Les autres repassent par la table.
    let games: Vec<String> = rows
        .into_iter()
        .filter(|(_, data)| {
            serde_json::from_str::<serde_json::Value>(data)
                .ok()
                .and_then(|exam| exam.get("sessions")?.as_u64())
                .is_some_and(|sessions| sessions >= REFUSED_SESSIONS)
        })
        .map(|(game, _)| game)
        .collect();
    if games.is_empty() {
        conn.execute("DELETE FROM examinations", [])?;
        return Ok(());
    }
    let before: Option<String> = conn
        .query_row("SELECT value FROM settings WHERE key = ?1", [CHOICES_KEY], |row| {
            row.get(0)
        })
        .optional()?;
    let mut keys: BTreeSet<String> = before
        .and_then(|text| serde_json::from_str::<Vec<String>>(&text).ok())
        .unwrap_or_default()
        .into_iter()
        .collect();
    keys.extend(games);
    let keys: Vec<String> = keys.into_iter().collect();
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        params![CHOICES_KEY, to_json(&keys)?],
    )?;
    conn.execute("DELETE FROM examinations", [])?;
    Ok(())
}
