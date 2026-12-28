use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::types::Value as Sql;
use rusqlite::{Connection, OpenFlags};
use savesync_core::GameKey;
use yaml_serde::Value as Yaml;

use super::{FileErrors, LauncherGame, existing_dir, is_plain_name, read_file, ready_prefix};
use crate::detect::GameSource;
use crate::detect::host::LinuxDirs;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LutrisDirs {
    pub data: PathBuf,
    pub configs: Vec<PathBuf>,
}

impl LutrisDirs {
    /// Les versions récentes rangent la configuration avec les données, les anciennes dans `~/.config`.
    pub fn native(dirs: &LinuxDirs) -> Self {
        Self {
            data: dirs.xdg_data.join("lutris"),
            configs: vec![dirs.xdg_data.join("lutris"), dirs.xdg_config.join("lutris")],
        }
    }

    pub fn flatpak(sandbox: &Path) -> Self {
        let data = sandbox.join("data").join("lutris");
        Self {
            configs: vec![data.clone(), sandbox.join("config").join("lutris")],
            data,
        }
    }
}

#[derive(Debug, Default)]
struct Row {
    name: String,
    slug: Option<String>,
    runner: String,
    directory: Option<String>,
    config: Option<String>,
    service: Option<String>,
    service_id: Option<String>,
}

/// Même en lecture seule, SQLite crée `-wal` et `-shm` pour une base WAL : `immutable` quand Lutris ne les a pas.
fn open_read_only(db: &Path) -> rusqlite::Result<Connection> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let beside = |suffix: &str| {
        let mut name = db.as_os_str().to_owned();
        name.push(suffix);
        Path::new(&name).exists()
    };
    if beside("-wal") && beside("-shm") {
        return Connection::open_with_flags(db, flags);
    }
    let mut uri = String::from("file:");
    let text = db.to_string_lossy().replace('\\', "/");
    if !text.starts_with('/') {
        uri.push('/');
    }
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"/-._~:".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri.push_str("?immutable=1");
    Connection::open_with_flags(uri, flags | OpenFlags::SQLITE_OPEN_URI)
}

fn read_rows(db: &Path) -> rusqlite::Result<Vec<Row>> {
    let conn = open_read_only(db)?;
    conn.busy_timeout(Duration::from_millis(500))?;
    let mut statement = conn.prepare("SELECT * FROM games")?;
    let columns: Vec<String> = statement.column_names().map(str::to_owned).collect();
    let index = |name: &str| columns.iter().position(|c| c == name);
    let fields = [
        "name",
        "slug",
        "runner",
        "directory",
        "configpath",
        "installed",
        "service",
        "service_id",
    ]
    .map(index);
    let rows = statement.query_map([], |row| {
        let get = |i: Option<usize>| -> rusqlite::Result<Option<String>> {
            let Some(i) = i else {
                return Ok(None);
            };
            Ok(match row.get::<_, Sql>(i)? {
                Sql::Text(text) if !text.trim().is_empty() => Some(text),
                Sql::Integer(number) => Some(number.to_string()),
                _ => None,
            })
        };
        let [name, slug, runner, directory, config, installed, service, service_id] = fields.map(get);
        Ok((installed?.as_deref() == Some("1")).then(|| Row {
            name: name.ok().flatten().unwrap_or_default(),
            slug: slug.ok().flatten(),
            runner: runner.ok().flatten().unwrap_or_default(),
            directory: directory.ok().flatten(),
            config: config.ok().flatten(),
            service: service.ok().flatten(),
            service_id: service_id.ok().flatten(),
        }))
    })?;
    let mut found = Vec::new();
    for row in rows {
        found.extend(row?);
    }
    Ok(found)
}

/// Nom et identifiant court de chaque jeu installé : l'image de Lutris porte cet identifiant.
pub(super) fn slugs(dirs: &LutrisDirs) -> Vec<(String, String)> {
    let db = dirs.data.join("pga.db");
    if !db.is_file() {
        return Vec::new();
    }
    read_rows(&db)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|row| Some((row.name, row.slug?)))
        .collect()
}

/// Jeux Windows (Wine, Proton) et Linux installés par Lutris ; les autres moteurs (émulateurs, Steam) sont ignorés.
pub(super) fn games(dirs: &LutrisDirs, home: &Path, errors: &mut FileErrors) -> Vec<LauncherGame> {
    let db = dirs.data.join("pga.db");
    if !db.is_file() {
        return Vec::new();
    }
    let rows = match read_rows(&db) {
        Ok(rows) => rows,
        Err(error) => {
            errors.push((db, error.to_string()));
            return Vec::new();
        }
    };
    let expand = |text: &str| -> PathBuf {
        match text.strip_prefix("~/") {
            Some(rest) => home.join(rest),
            None => PathBuf::from(text),
        }
    };
    let mut found = Vec::new();
    for row in rows {
        let windows = match row.runner.as_str() {
            "wine" => true,
            "linux" => false,
            _ => continue,
        };
        if row.name.trim().is_empty() {
            continue;
        }
        let config = row.config.as_deref().and_then(|id| game_config(dirs, id, errors));
        let setting = |name: &str| -> Option<PathBuf> {
            let text = config.as_ref()?.get("game")?.get(name)?.as_str()?.trim();
            (!text.is_empty()).then(|| expand(text))
        };
        let directory = row.directory.as_deref().map(expand);
        let exe_dir = setting("exe").and_then(|exe| {
            let exe = if exe.is_absolute() {
                exe
            } else {
                directory.as_ref()?.join(exe)
            };
            exe.parent().map(Path::to_path_buf)
        });
        let install_dir = [setting("working_dir"), exe_dir, directory.clone()]
            .into_iter()
            .flatten()
            .find_map(|dir| existing_dir(&dir));
        let prefix = if windows {
            setting("prefix").or(directory).and_then(|p| ready_prefix(&p))
        } else {
            None
        };
        if install_dir.is_none() && prefix.is_none() {
            continue;
        }
        let gog_id = (row.service.as_deref() == Some("gog"))
            .then(|| row.service_id.as_deref()?.parse().ok())
            .flatten();
        found.push(LauncherGame {
            key: GameKey::non_steam_from_name(&row.name),
            name: row.name,
            source: GameSource::Lutris,
            store: None,
            install_dir,
            prefix,
            store_game_id: None,
            gog_id,
            lutris_slug: row.slug,
            saves: Vec::new(),
        });
    }
    found
}

fn game_config(dirs: &LutrisDirs, id: &str, errors: &mut FileErrors) -> Option<Yaml> {
    if !is_plain_name(id) {
        return None;
    }
    let path = dirs
        .configs
        .iter()
        .map(|dir| dir.join("games").join(format!("{id}.yml")))
        .find(|p| p.is_file())?;
    let bytes = read_file(&path, errors)?;
    match yaml_serde::from_slice(&bytes) {
        Ok(value) => Some(value),
        Err(error) => {
            errors.push((path, error.to_string()));
            None
        }
    }
}
