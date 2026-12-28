use std::collections::HashMap;
use std::path::{Path, PathBuf};

use savesync_core::GameKey;
use savesync_core::game_key::GameKeyKind;
use serde_json::Value;

use super::{FileErrors, LauncherGame, SaveDir, existing_dir, is_plain_name, read_json, ready_prefix, store_key};
use crate::detect::GameSource;

struct Found {
    game: LauncherGame,
    app_name: String,
    windows: bool,
}

pub(super) fn games(config: &Path, linux: bool, errors: &mut FileErrors) -> Vec<LauncherGame> {
    if !config.is_dir() {
        return Vec::new();
    }
    let mut found = Vec::new();
    legendary(config, errors, &mut found);
    gog(config, errors, &mut found);
    nile(config, errors, &mut found);
    sideload(config, errors, &mut found);
    found
        .into_iter()
        .filter(|f| linux || f.windows)
        .map(|mut f| {
            let settings = game_settings(config, &f.app_name, errors);
            if linux && f.windows {
                f.game.prefix = settings.as_ref().and_then(prefix_in).and_then(|p| ready_prefix(&p));
            }
            f.game.saves.extend(settings.iter().flat_map(noted_saves));
            f.game
        })
        .collect()
}

fn legendary_files(config: &Path) -> Vec<PathBuf> {
    let mut files = vec![config.join("legendaryConfig").join("legendary").join("installed.json")];
    if let Some(parent) = config.parent() {
        files.push(parent.join("legendary").join("installed.json"));
    }
    files
}

/// Fichiers qui changent quand un jeu est installé, retiré ou réglé dans Heroic.
pub(super) fn state_files(config: &Path) -> Vec<PathBuf> {
    let mut files = legendary_files(config);
    files.push(config.join("gog_store").join("installed.json"));
    files.push(config.join("nile_config").join("nile").join("installed.json"));
    files.push(config.join("sideload_apps").join("library.json"));
    let mut settings: Vec<PathBuf> = std::fs::read_dir(config.join("GamesConfig"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .collect();
    settings.sort();
    files.extend(settings);
    files
}

pub(super) fn prefixes(config: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for file in std::fs::read_dir(config.join("GamesConfig"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let path = file.path();
        let Some(app) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        found.extend(game_prefix(config, app, &mut Vec::new()));
    }
    found.sort();
    found
}

fn game_prefix(config: &Path, app_name: &str, errors: &mut FileErrors) -> Option<PathBuf> {
    game_settings(config, app_name, errors).as_ref().and_then(prefix_in)
}

fn game_settings(config: &Path, app_name: &str, errors: &mut FileErrors) -> Option<Value> {
    if !is_plain_name(app_name) {
        return None;
    }
    let path = config.join("GamesConfig").join(format!("{app_name}.json"));
    read_json(&path, errors)?.get(app_name).cloned()
}

fn absolute(value: Option<&Value>) -> Option<PathBuf> {
    value
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

fn prefix_in(settings: &Value) -> Option<PathBuf> {
    absolute(settings.get("winePrefix"))
}

/// Le dossier que Heroic synchronise : `savesPath` pour Epic, `gogSaves` pour GOG.
fn noted_saves(settings: &Value) -> Vec<SaveDir> {
    let gog = settings.get("gogSaves").and_then(Value::as_array).into_iter().flatten();
    absolute(settings.get("savesPath"))
        .into_iter()
        .chain(gog.filter_map(|place| absolute(place.get("location"))))
        .map(SaveDir::Path)
        .collect()
}

/// Ce que Legendary garde pour un jeu : le dossier de la dernière synchro et celui qu'annonce Epic.
fn legendary_saves(installed: &Path, app: &str, entry: &Value, windows: bool) -> Vec<SaveDir> {
    let announced = || {
        if !windows || !is_plain_name(app) {
            return None;
        }
        let path = installed.parent()?.join("metadata").join(format!("{app}.json"));
        let value = read_json(&path, &mut Vec::new())?;
        let folder = value.pointer("/metadata/customAttributes/CloudSaveFolder/value")?;
        Some(SaveDir::Epic(folder.as_str().filter(|f| !f.is_empty())?.to_owned()))
    };
    absolute(entry.get("save_path"))
        .map(SaveDir::Path)
        .into_iter()
        .chain(announced())
        .collect()
}

fn text<'v>(value: &'v Value, names: &[&str]) -> Option<&'v str> {
    names
        .iter()
        .find_map(|name| value.get(*name).and_then(Value::as_str))
        .filter(|t| !t.trim().is_empty())
}

fn is_windows(platform: Option<&str>) -> Option<bool> {
    match platform.map(str::to_ascii_lowercase).as_deref() {
        None | Some("windows" | "win32" | "win") => Some(true),
        Some("linux") => Some(false),
        _ => None,
    }
}

/// Les titres sont rangés à part (catalogue du magasin), sous des formes qui ont changé d'une version à l'autre.
fn titles(config: &Path, files: &[&str], errors: &mut FileErrors) -> HashMap<String, String> {
    fn walk(value: &Value, out: &mut HashMap<String, String>) {
        match value {
            Value::Array(items) => items.iter().for_each(|item| walk(item, out)),
            Value::Object(map) => {
                let id = ["app_name", "appName", "id"]
                    .iter()
                    .find_map(|k| map.get(*k).and_then(Value::as_str));
                let title = map
                    .get("title")
                    .and_then(Value::as_str)
                    .or_else(|| map.get("product")?.get("title")?.as_str());
                if let (Some(id), Some(title)) = (id, title)
                    && !title.trim().is_empty()
                {
                    out.entry(id.to_owned()).or_insert_with(|| title.to_owned());
                }
                for value in map.values().filter(|v| v.is_array() || v.is_object()) {
                    walk(value, out);
                }
            }
            _ => {}
        }
    }
    let mut out = HashMap::new();
    for file in files {
        if let Some(value) = read_json(&config.join(file), errors) {
            walk(&value, &mut out);
        }
    }
    out
}

fn folder_title(dir: &Path) -> String {
    dir.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn legendary(config: &Path, errors: &mut FileErrors, out: &mut Vec<Found>) {
    let files = legendary_files(config);
    let Some(installed) = files.iter().find(|f| f.is_file()) else {
        return;
    };
    let Some(value) = read_json(installed, errors) else {
        return;
    };
    let Some(entries) = value.as_object() else {
        return;
    };
    for (key, entry) in entries {
        if entry.get("is_dlc").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let app = text(entry, &["app_name"]).unwrap_or(key);
        let Some(dir) = text(entry, &["install_path"]).and_then(|p| existing_dir(Path::new(p))) else {
            continue;
        };
        let Some(windows) = is_windows(text(entry, &["platform"])) else {
            continue;
        };
        let name = text(entry, &["title"]).unwrap_or(app).to_owned();
        out.push(Found {
            game: LauncherGame {
                key: store_key(GameKeyKind::Epic, app, &name),
                name,
                source: GameSource::HeroicEpic,
                store: Some("epic"),
                install_dir: Some(dir),
                prefix: None,
                store_game_id: Some(app.to_owned()),
                gog_id: None,
                lutris_slug: None,
                saves: legendary_saves(installed, app, entry, windows),
            },
            app_name: app.to_owned(),
            windows,
        });
    }
}

fn gog(config: &Path, errors: &mut FileErrors, out: &mut Vec<Found>) {
    let Some(value) = read_json(&config.join("gog_store").join("installed.json"), errors) else {
        return;
    };
    let titles = titles(
        config,
        &["gog_store/library.json", "store_cache/gog_library.json"],
        errors,
    );
    let entries = value
        .get("installed")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for entry in &entries {
        if entry.get("is_dlc").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let Some(id) = text(entry, &["appName", "app_name"]) else {
            continue;
        };
        let Some(dir) = text(entry, &["install_path"]).and_then(|p| existing_dir(Path::new(p))) else {
            continue;
        };
        let Some(windows) = is_windows(text(entry, &["platform"])) else {
            continue;
        };
        let name = titles.get(id).cloned().unwrap_or_else(|| folder_title(&dir));
        out.push(Found {
            game: LauncherGame {
                key: store_key(GameKeyKind::Gog, id, &name),
                name,
                source: GameSource::HeroicGog,
                store: Some("gog"),
                install_dir: Some(dir),
                prefix: None,
                store_game_id: Some(id.to_owned()),
                gog_id: id.parse().ok(),
                lutris_slug: None,
                saves: Vec::new(),
            },
            app_name: id.to_owned(),
            windows,
        });
    }
}

fn nile(config: &Path, errors: &mut FileErrors, out: &mut Vec<Found>) {
    let Some(value) = read_json(&config.join("nile_config").join("nile").join("installed.json"), errors) else {
        return;
    };
    let titles = titles(
        config,
        &["nile_config/nile/library.json", "store_cache/nile_library.json"],
        errors,
    );
    let entries = match &value {
        Value::Array(items) => items.clone(),
        other => other
            .get("installed")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
    };
    for entry in &entries {
        let Some(id) = text(entry, &["id", "app_name"]) else {
            continue;
        };
        let Some(dir) = text(entry, &["path", "install_path"]).and_then(|p| existing_dir(Path::new(p))) else {
            continue;
        };
        let name = titles.get(id).cloned().unwrap_or_else(|| folder_title(&dir));
        out.push(Found {
            game: LauncherGame {
                key: GameKey::non_steam_from_name(&name),
                name,
                source: GameSource::HeroicAmazon,
                store: Some("prime"),
                install_dir: Some(dir),
                prefix: None,
                store_game_id: None,
                gog_id: None,
                lutris_slug: None,
                saves: Vec::new(),
            },
            app_name: id.to_owned(),
            windows: true,
        });
    }
}

fn sideload(config: &Path, errors: &mut FileErrors, out: &mut Vec<Found>) {
    let Some(value) = read_json(&config.join("sideload_apps").join("library.json"), errors) else {
        return;
    };
    let entries = value
        .get("games")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    for entry in &entries {
        if entry.get("is_installed").and_then(Value::as_bool) == Some(false) {
            continue;
        }
        let (Some(app), Some(name)) = (text(entry, &["app_name"]), text(entry, &["title"])) else {
            continue;
        };
        let install = entry.get("install").cloned().unwrap_or(Value::Null);
        let Some(windows) = is_windows(text(&install, &["platform"])) else {
            continue;
        };
        let dir = text(entry, &["folder_name"])
            .and_then(|p| existing_dir(Path::new(p)))
            .or_else(|| {
                let exe = PathBuf::from(text(&install, &["executable"])?);
                existing_dir(exe.parent()?)
            });
        let Some(dir) = dir else {
            continue;
        };
        out.push(Found {
            game: LauncherGame {
                key: GameKey::non_steam_from_name(name),
                name: name.to_owned(),
                source: GameSource::HeroicSideload,
                store: None,
                install_dir: Some(dir),
                prefix: None,
                store_game_id: None,
                gog_id: None,
                lutris_slug: None,
                saves: Vec::new(),
            },
            app_name: app.to_owned(),
            windows,
        });
    }
}
