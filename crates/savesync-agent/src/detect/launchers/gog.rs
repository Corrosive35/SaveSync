use std::path::PathBuf;

use savesync_core::game_key::GameKeyKind;

use super::{LauncherGame, existing_dir, store_key};
use crate::detect::GameSource;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct GalaxyEntry {
    pub id: String,
    pub name: String,
    pub path: PathBuf,
    /// Renseigné pour un contenu additionnel : son jeu de base est listé à part.
    pub depends_on: String,
}

pub(super) fn games(entries: &[GalaxyEntry]) -> Vec<LauncherGame> {
    entries
        .iter()
        .filter(|e| e.depends_on.trim().is_empty() && !e.id.is_empty())
        .filter_map(|entry| {
            let dir = existing_dir(&entry.path)?;
            let name = if entry.name.trim().is_empty() {
                dir.file_name()?.to_string_lossy().into_owned()
            } else {
                entry.name.trim().to_owned()
            };
            Some(LauncherGame {
                key: store_key(GameKeyKind::Gog, &entry.id, &name),
                name,
                source: GameSource::GogGalaxy,
                store: Some("gog"),
                install_dir: Some(dir),
                prefix: None,
                store_game_id: Some(entry.id.clone()),
                gog_id: entry.id.parse().ok(),
                lutris_slug: None,
                saves: Vec::new(),
            })
        })
        .collect()
}

#[cfg(windows)]
pub(super) fn registry_entries() -> Vec<GalaxyEntry> {
    use winreg::RegKey;
    use winreg::enums::HKEY_LOCAL_MACHINE;

    let mut found = Vec::new();
    for root in ["SOFTWARE\\WOW6432Node\\GOG.com\\Games", "SOFTWARE\\GOG.com\\Games"] {
        let Ok(games) = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(root) else {
            continue;
        };
        for name in games.enum_keys().flatten() {
            let Ok(key) = games.open_subkey(&name) else {
                continue;
            };
            let value = |field: &str| key.get_value::<String, _>(field).unwrap_or_default();
            let id = [value("gameID"), value("productID"), name.clone()]
                .into_iter()
                .find(|id| !id.is_empty())
                .unwrap_or_default();
            let entry = GalaxyEntry {
                id,
                name: value("gameName"),
                path: PathBuf::from(value("path")),
                depends_on: value("dependsOn"),
            };
            if !found.contains(&entry) {
                found.push(entry);
            }
        }
    }
    found
}

#[cfg(not(windows))]
pub(super) fn registry_entries() -> Vec<GalaxyEntry> {
    Vec::new()
}
