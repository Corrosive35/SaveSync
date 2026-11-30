use savesync_agent::state::LocalState;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub const NOTIFICATIONS: &str = "app.notifications";
pub const THEME: &str = "app.theme";
pub const STEAM_DIR: &str = "app.steam_dir";
pub const AUTOSTART_SET: &str = "app.autostart_set";
pub const FIRST_RUN_DONE: &str = "app.first_run_done";
pub const FIRST_BACKUP_DONE: &str = "app.first_backup_done";
pub const LAST_BACKUP_MS: &str = "app.last_backup_ms";
/// Jeux déjà signalés « Deux parties différentes » : une seule notification tant que le choix n'est pas fait.
pub const REVIEW_NOTIFIED: &str = "app.review_notified";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NotifyMode {
    #[default]
    Problems,
    All,
    None,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Notice {
    Problem,
    FirstBackup,
    Saved,
}

pub fn allowed(mode: NotifyMode, notice: Notice) -> bool {
    match mode {
        NotifyMode::None => false,
        NotifyMode::All => true,
        NotifyMode::Problems => notice != Notice::Saved,
    }
}

pub fn get<T: DeserializeOwned + Default>(state: &LocalState, key: &str) -> T {
    state
        .setting(key)
        .ok()
        .flatten()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

pub fn set<T: Serialize>(state: &LocalState, key: &str, value: &T) -> Result<(), String> {
    let text = serde_json::to_string(value).map_err(|e| e.to_string())?;
    state.set_setting(key, &text).map_err(|e| e.to_string())
}

pub fn flag(state: &LocalState, key: &str) -> bool {
    get::<bool>(state, key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_modes() {
        assert!(allowed(NotifyMode::Problems, Notice::Problem));
        assert!(allowed(NotifyMode::Problems, Notice::FirstBackup));
        assert!(!allowed(NotifyMode::Problems, Notice::Saved));
        assert!(allowed(NotifyMode::All, Notice::Saved));
        assert!(!allowed(NotifyMode::None, Notice::Problem));
    }

    #[test]
    fn stored_as_json() {
        let dir = tempfile::tempdir().unwrap();
        let state = LocalState::open(dir.path()).unwrap();
        assert_eq!(get::<NotifyMode>(&state, NOTIFICATIONS), NotifyMode::Problems);
        set(&state, NOTIFICATIONS, &NotifyMode::All).unwrap();
        assert_eq!(get::<NotifyMode>(&state, NOTIFICATIONS), NotifyMode::All);
        state.set_setting(THEME, "pas du json").unwrap();
        assert_eq!(get::<Theme>(&state, THEME), Theme::System);
        assert!(!flag(&state, FIRST_RUN_DONE));
        set(&state, FIRST_RUN_DONE, &true).unwrap();
        assert!(flag(&state, FIRST_RUN_DONE));
    }
}
