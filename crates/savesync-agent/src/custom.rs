use std::path::{Path, PathBuf};

use savesync_core::GameKey;
use savesync_core::api::GameSummary;
use savesync_core::game_key::GameKeyKind;
use thiserror::Error;

use crate::detect::chosen::ensure_unsettled;
use crate::detect::host::real_path;
use crate::detect::manifest::name_key;
use crate::detect::{CustomGame, DetectedGame, Host};
use crate::state::{LocalState, StateError};

const SETTING: &str = "games.custom";
pub const MAX_NAME_CHARS: usize = 120;

#[derive(Debug, Error)]
pub enum CustomError {
    #[error(transparent)]
    State(#[from] StateError),
    #[error("donnez un nom à ce jeu")]
    NoName,
    #[error("nom trop long : {MAX_NAME_CHARS} caractères au plus")]
    NameTooLong,
    #[error("ce dossier n'existe pas sur cet appareil")]
    NotAFolder,
    #[error(
        "ce dossier ne convient pas : choisissez celui où le jeu range ses sauvegardes, pas un dossier plus large \
         ni un dossier du système"
    )]
    TooBroad,
    #[error("ce dossier est déjà sauvegardé pour « {0} »")]
    AlreadyUsed(String),
    #[error("seul un jeu ajouté à la main peut être associé à un dossier ou retiré")]
    NotCustom,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Added {
    pub game: CustomGame,
    pub associated: bool,
}

/// Une entrée illisible est ignorée plutôt que de faire disparaître les autres.
pub fn list(state: &LocalState) -> Result<Vec<CustomGame>, StateError> {
    let Some(text) = state.setting(SETTING)? else {
        return Ok(Vec::new());
    };
    let raw: Vec<serde_json::Value> = serde_json::from_str(&text).map_err(|e| StateError::Corrupt(e.to_string()))?;
    Ok(raw
        .into_iter()
        .filter_map(|value| serde_json::from_value(value).ok())
        .collect())
}

fn save(state: &LocalState, games: &[CustomGame]) -> Result<(), StateError> {
    let text = serde_json::to_string(games).map_err(|e| StateError::Corrupt(e.to_string()))?;
    state.set_setting(SETTING, &text)
}

const GENERIC_FOLDERS: &[&str] = &[
    "save",
    "saves",
    "saved",
    "savegame",
    "savegames",
    "savedgames",
    "save games",
    "saved games",
    "savedata",
    "save data",
    "sauvegarde",
    "sauvegardes",
    "profiles",
    "profile",
    "profils",
    "profil",
    "data",
    "userdata",
    "user",
];

/// Nom proposé pour un dossier de sauvegardes : « Saves » cède la place au dossier du jeu qui le contient.
pub fn suggested_name(folder: &Path) -> String {
    let names: Vec<String> = folder
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    names
        .iter()
        .rev()
        .find(|name| !GENERIC_FOLDERS.contains(&name.to_lowercase().as_str()))
        .or(names.last())
        .cloned()
        .unwrap_or_default()
}

fn check_name(name: &str) -> Result<String, CustomError> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        Err(CustomError::NoName)
    } else if name.chars().count() > MAX_NAME_CHARS {
        Err(CustomError::NameTooLong)
    } else {
        Ok(name)
    }
}

/// Une version venue d'ailleurs peut y écrire tout fichier qui n'est pas un programme : rien de large ni de système.
pub fn check_folder(host: &Host, state: &LocalState, folder: &Path) -> Result<PathBuf, CustomError> {
    if !folder.is_absolute() {
        return Err(CustomError::NotAFolder);
    }
    let real = real_path(folder).map_err(|_| CustomError::NotAFolder)?;
    if !real.is_dir() {
        return Err(CustomError::NotAFolder);
    }
    let resolved = |path: &Path| real_path(path).unwrap_or_else(|_| path.to_path_buf());
    let (shared, system): (Vec<PathBuf>, Vec<PathBuf>) = match host {
        Host::Windows(dirs) => {
            let mut shared = vec![
                dirs.roaming_app_data.clone(),
                dirs.local_app_data.clone(),
                dirs.local_app_data_low.clone(),
                dirs.documents.clone(),
                dirs.public.clone(),
                dirs.program_data.clone(),
            ];
            shared.extend(
                ["ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"]
                    .into_iter()
                    .filter_map(std::env::var_os)
                    .map(PathBuf::from),
            );
            let start_menu = dirs.roaming_app_data.join("Microsoft").join("Windows");
            (shared, vec![dirs.windows.clone(), start_menu])
        }
        Host::Linux(dirs) => {
            let mut system: Vec<PathBuf> = ["/usr", "/etc", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/boot"]
                .into_iter()
                .chain(["/proc", "/sys", "/dev", "/run/user", "/var/lib", "/var/spool"])
                .map(PathBuf::from)
                .collect();
            system.extend(["autostart", "systemd", "environment.d"].map(|d| dirs.xdg_config.join(d)));
            (
                vec![dirs.xdg_data.clone(), dirs.xdg_config.clone(), dirs.xdg_cache.clone()],
                system,
            )
        }
    };
    let own = [resolved(state.dir()), resolved(&host.cache_dir())];
    let inside = system
        .iter()
        .chain(&own)
        .map(|p| resolved(p))
        .any(|p| real.starts_with(&p));
    let around = shared
        .iter()
        .chain(&own)
        .chain([&host.home().to_path_buf()])
        .map(|p| resolved(p))
        .any(|p| p.starts_with(&real));
    if real.parent().is_none() || inside || around {
        return Err(CustomError::TooBroad);
    }
    Ok(real)
}

pub(crate) fn ensure_unused(games: &[CustomGame], folder: &Path, except: Option<&GameKey>) -> Result<(), CustomError> {
    match games
        .iter()
        .find(|g| Some(&g.key) != except && (g.folder.starts_with(folder) || folder.starts_with(&g.folder)))
    {
        Some(other) => Err(CustomError::AlreadyUsed(other.name.clone())),
        None => Ok(()),
    }
}

pub fn waiting<'s>(server: &'s [GameSummary], detected: &[DetectedGame]) -> Vec<&'s GameSummary> {
    server
        .iter()
        .filter(|s| s.key.kind() == GameKeyKind::Custom && s.head.is_some())
        .filter(|s| {
            !detected
                .iter()
                .any(|g| g.key == s.key || s.aliases.contains(&g.key) || g.aliases.contains(&s.key))
        })
        .collect()
}

/// Même nom qu'un jeu ajouté sur un autre appareil et pas encore associé ici : ce dossier lui est associé.
pub fn add(
    state: &LocalState,
    host: &Host,
    name: &str,
    folder: &Path,
    server: &[GameSummary],
    detected: &[DetectedGame],
) -> Result<Added, CustomError> {
    let name = check_name(name)?;
    let folder = check_folder(host, state, folder)?;
    let mut games = list(state)?;
    ensure_unused(&games, &folder, None)?;
    ensure_unsettled(host, detected, &folder)?;
    let wanted = name_key(&name);
    let same = waiting(server, detected)
        .into_iter()
        .find(|s| name_key(&s.name) == wanted);
    let game = match same {
        Some(summary) => CustomGame {
            key: summary.key.clone(),
            name: summary.name.clone(),
            folder,
        },
        None => CustomGame {
            key: GameKey::new_custom(),
            name,
            folder,
        },
    };
    let associated = same.is_some();
    games.push(game.clone());
    save(state, &games)?;
    Ok(Added { game, associated })
}

pub fn associate(
    state: &LocalState,
    host: &Host,
    key: &GameKey,
    name: &str,
    folder: &Path,
    detected: &[DetectedGame],
) -> Result<CustomGame, CustomError> {
    if key.kind() != GameKeyKind::Custom {
        return Err(CustomError::NotCustom);
    }
    let name = check_name(name)?;
    let folder = check_folder(host, state, folder)?;
    let mut games = list(state)?;
    ensure_unused(&games, &folder, Some(key))?;
    ensure_unsettled(host, detected, &folder)?;
    let game = CustomGame {
        key: key.clone(),
        name,
        folder,
    };
    match games.iter_mut().find(|g| g.key == *key) {
        Some(existing) => existing.folder = game.folder.clone(),
        None => games.push(game.clone()),
    }
    save(state, &games)?;
    Ok(game)
}

/// Sur cet appareil seulement : les fichiers et les versions du serveur restent.
pub fn remove(state: &LocalState, key: &GameKey) -> Result<CustomGame, CustomError> {
    let mut games = list(state)?;
    let position = games.iter().position(|g| g.key == *key).ok_or(CustomError::NotCustom)?;
    let removed = games.remove(position);
    save(state, &games)?;
    state.forget_known_locations(std::slice::from_ref(key))?;
    state.forget_presence(std::slice::from_ref(key))?;
    Ok(removed)
}

#[cfg(test)]
mod tests;
