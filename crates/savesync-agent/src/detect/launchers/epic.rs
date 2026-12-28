use std::path::{Path, PathBuf};

use savesync_core::game_key::GameKeyKind;
use serde_json::Value;

use super::{FileErrors, LauncherGame, existing_dir, read_json, store_key};
use crate::detect::GameSource;

pub(super) fn games(manifests: &Path, errors: &mut FileErrors) -> Vec<LauncherGame> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(manifests)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("item")))
        .collect();
    paths.sort();
    let mut found = Vec::new();
    for path in paths {
        let Some(item) = read_json(&path, errors) else {
            continue;
        };
        let text = |name: &str| item.get(name).and_then(Value::as_str).filter(|t| !t.trim().is_empty());
        if item.get("bIsIncompleteInstall").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let Some(app) = text("AppName") else {
            continue;
        };
        if text("MainGameAppName").is_some_and(|main| main != app) {
            continue;
        }
        let categories: Vec<&str> = item
            .get("AppCategories")
            .and_then(Value::as_array)
            .map(|list| list.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        if !categories.is_empty() && !categories.contains(&"games") {
            continue;
        }
        let Some(dir) = text("InstallLocation").and_then(|p| existing_dir(Path::new(p))) else {
            continue;
        };
        let name = text("DisplayName").unwrap_or(app).to_owned();
        found.push(LauncherGame {
            key: store_key(GameKeyKind::Epic, app, &name),
            name,
            source: GameSource::EpicLauncher,
            store: Some("epic"),
            install_dir: Some(dir),
            prefix: None,
            store_game_id: Some(app.to_owned()),
            gog_id: None,
            lutris_slug: None,
            saves: Vec::new(),
        });
    }
    found
}
