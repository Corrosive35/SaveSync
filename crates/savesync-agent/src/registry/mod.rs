use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use savesync_core::api::{ServerFeature, ServerInfo};
use savesync_core::registry::{RegKey, RegValue, RegistryExport, RegistryKeyPath, same_name};
use savesync_core::{GameKey, LogicalPath, RootToken, Sha256};
use serde::{Deserialize, Serialize};

use crate::client::{ClientError, ServerClient};
use crate::detect::manifest::ManifestGame;
use crate::detect::{Confidence, EnvKind, Environment, Host, SaveFile, SaveLocation, ScanWarning};
use crate::state::{LocalState, StateError, game_dir_name};

#[cfg(test)]
mod tests;
#[cfg(windows)]
mod windows;
pub(crate) mod wine;

pub const SERVER_SETTING: &str = "registry_server";
const MIRROR_DIR: &str = "registry";
pub const LABEL: &str = "Registre Windows";

pub trait WindowsRegistry: Send + Sync {
    fn read(&self, key: &RegistryKeyPath) -> io::Result<Option<Vec<RegKey>>>;
    /// Met la clé exactement dans l'état de l'export (valeurs et sous-clés en trop retirées) ; `None` la supprime.
    fn write(&self, key: &RegistryKeyPath, export: Option<&RegistryExport>) -> io::Result<()>;
}

#[derive(Clone)]
pub struct RegistryAccess {
    windows: Arc<dyn WindowsRegistry>,
}

impl fmt::Debug for RegistryAccess {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RegistryAccess")
    }
}

impl RegistryAccess {
    pub fn system() -> Self {
        #[cfg(windows)]
        let windows: Arc<dyn WindowsRegistry> = Arc::new(windows::SystemRegistry);
        #[cfg(not(windows))]
        let windows: Arc<dyn WindowsRegistry> = Arc::new(NoWindowsRegistry);
        Self { windows }
    }

    pub fn with_windows(windows: Arc<dyn WindowsRegistry>) -> Self {
        Self { windows }
    }

    pub(crate) fn windows(&self) -> &dyn WindowsRegistry {
        self.windows.as_ref()
    }
}

#[cfg(not(windows))]
struct NoWindowsRegistry;

#[cfg(not(windows))]
impl WindowsRegistry for NoWindowsRegistry {
    fn read(&self, _: &RegistryKeyPath) -> io::Result<Option<Vec<RegKey>>> {
        Ok(None)
    }

    fn write(&self, _: &RegistryKeyPath, _: Option<&RegistryExport>) -> io::Result<()> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "registre de Windows indisponible sur ce système",
        ))
    }
}

#[derive(Debug, Default)]
pub struct MemoryRegistry {
    keys: Mutex<Vec<(Vec<String>, Vec<RegValue>)>>,
}

impl MemoryRegistry {
    fn keys(&self) -> std::sync::MutexGuard<'_, Vec<(Vec<String>, Vec<RegValue>)>> {
        self.keys.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set(&self, path: &str, values: Vec<RegValue>) {
        let path: Vec<String> = path.split('\\').map(str::to_owned).collect();
        let mut keys = self.keys();
        for depth in 1..path.len() {
            if !keys.iter().any(|(p, _)| same_path(p, &path[..depth])) {
                keys.push((path[..depth].to_vec(), Vec::new()));
            }
        }
        keys.retain(|(p, _)| !same_path(p, &path));
        keys.push((path, values));
    }

    pub fn get(&self, path: &str) -> Option<Vec<RegValue>> {
        let path: Vec<String> = path.split('\\').map(str::to_owned).collect();
        self.keys()
            .iter()
            .find(|(p, _)| same_path(p, &path))
            .map(|(_, values)| values.clone())
    }
}

fn same_path(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_name(x, y))
}

impl WindowsRegistry for MemoryRegistry {
    fn read(&self, key: &RegistryKeyPath) -> io::Result<Option<Vec<RegKey>>> {
        let depth = key.components().len();
        let found: Vec<RegKey> = self
            .keys()
            .iter()
            .filter(|(path, _)| key.contains(path))
            .map(|(path, values)| RegKey {
                path: path[depth..].to_vec(),
                values: values.clone(),
            })
            .collect();
        Ok((!found.is_empty()).then_some(found))
    }

    fn write(&self, key: &RegistryKeyPath, export: Option<&RegistryExport>) -> io::Result<()> {
        let mut keys = self.keys();
        keys.retain(|(path, _)| !key.contains(path));
        if let Some(export) = export {
            for depth in 1..key.components().len() {
                let parent = &key.components()[..depth];
                if !keys.iter().any(|(p, _)| same_path(p, parent)) {
                    keys.push((parent.to_vec(), Vec::new()));
                }
            }
            for entry in export.keys() {
                let mut path = key.components().to_vec();
                path.extend(entry.path.iter().cloned());
                keys.push((path, entry.values.clone()));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    Windows,
    Wine { compat: PathBuf },
}

impl Target {
    pub(crate) fn of(env: &Environment) -> Option<Self> {
        match env.kind() {
            EnvKind::WindowsNative => Some(Self::Windows),
            EnvKind::Proton => env.jail().map(|compat| Self::Wine {
                compat: compat.to_path_buf(),
            }),
            EnvKind::LinuxNative => None,
        }
    }
}

pub fn supported_by(info: &ServerInfo) -> bool {
    info.supports(ServerFeature::WinRegistry)
}

pub fn server_supported(state: &LocalState) -> bool {
    matches!(state.setting(SERVER_SETTING), Ok(Some(value)) if value == "1")
}

pub fn remember_server(state: &LocalState, info: &ServerInfo) -> Result<bool, StateError> {
    let supported = supported_by(info);
    state.set_setting(SERVER_SETTING, if supported { "1" } else { "0" })?;
    Ok(supported)
}

pub async fn refresh_server_support(client: &ServerClient, state: &LocalState) -> Result<bool, ClientError> {
    let info = client.info().await?;
    remember_server(state, &info).map_err(|e| ClientError::Protocol(e.to_string()))
}

/// Le registre n'est lu (donc envoyé) que si le serveur relié l'accepte.
pub fn scan_access(state: &LocalState) -> Option<RegistryAccess> {
    server_supported(state).then(RegistryAccess::system)
}

pub fn describe(path: &LogicalPath) -> Option<String> {
    if *path.root() != RootToken::WinRegistry {
        return None;
    }
    let key = RegistryKeyPath::from_logical(path)
        .map(|key| key.to_string())
        .unwrap_or_else(|_| path.rel().trim_end_matches(".reg").replace('/', "\\"));
    Some(format!("{LABEL} : {key}"))
}

#[derive(Debug, Default)]
pub(crate) struct ManifestKeys {
    pub keys: Vec<RegistryKeyPath>,
    pub refused: bool,
}

pub(crate) fn manifest_keys(candidates: &[&ManifestGame], store: Option<&str>, include_config: bool) -> ManifestKeys {
    let mut found = ManifestKeys::default();
    for game in candidates {
        for rule in &game.registry {
            if !rule.applies_to("windows", store) || !rule.wanted(include_config) {
                continue;
            }
            let Ok(key) = RegistryKeyPath::parse(&rule.path) else {
                found.refused = true;
                continue;
            };
            if found.keys.iter().any(|k| k.contains(key.components())) {
                continue;
            }
            found.keys.retain(|k| !key.contains(k.components()));
            found.keys.push(key);
        }
    }
    found
}

pub(crate) fn mirror_dir(host: &Host, game: &GameKey, target: &Target) -> PathBuf {
    let env = match target {
        Target::Windows => "windows".to_owned(),
        Target::Wine { compat } => {
            let digest = Sha256::digest(compat.to_string_lossy().as_bytes()).to_hex();
            format!("proton-{}", &digest[..16])
        }
    };
    host.cache_dir().join(MIRROR_DIR).join(game_dir_name(game)).join(env)
}

/// Nom haché : un nom de clé peut contenir `:` ou `?`, refusés dans un nom de fichier Windows.
pub(crate) fn mirror_file(dir: &Path, key: &RegistryKeyPath) -> PathBuf {
    let identity = savesync_core::registry::fold(&key.subkey());
    let digest = Sha256::digest(identity.as_bytes()).to_hex();
    dir.join(format!("{}.reg", &digest[..32]))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Resolved {
    pub target: Target,
    pub mirror: PathBuf,
    pub key: RegistryKeyPath,
}

pub(crate) fn resolve(host: &Host, game: &GameKey, envs: &[Environment], path: &LogicalPath) -> Option<Resolved> {
    let key = RegistryKeyPath::from_logical(path).ok()?;
    let target = envs.iter().find_map(Target::of)?;
    if let Target::Wine { compat } = &target
        && !wine::user_reg(compat).is_file()
    {
        return None;
    }
    Some(Resolved {
        mirror: mirror_file(&mirror_dir(host, game, &target), &key),
        target,
        key,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Exported {
    pub export: RegistryExport,
    pub skipped: Vec<String>,
}

/// Ce qui ne peut pas entrer dans la forme canonique est écarté et signalé, jamais inventé.
pub(crate) fn build_export(key: &RegistryKeyPath, raw: Vec<RegKey>) -> Exported {
    let mut skipped = Vec::new();
    let mut kept: Vec<RegKey> = Vec::new();
    let shown = |path: &[String]| {
        let mut text = key.to_string();
        for part in path {
            text.push('\\');
            text.push_str(part);
        }
        text
    };
    for mut entry in raw {
        if entry
            .path
            .iter()
            .any(|c| !savesync_core::registry::is_valid_key_name(c))
        {
            skipped.push(shown(&entry.path));
            continue;
        }
        if kept.iter().any(|k| same_path(&k.path, &entry.path)) {
            skipped.push(shown(&entry.path));
            continue;
        }
        let mut values: Vec<RegValue> = Vec::with_capacity(entry.values.len());
        for value in entry.values {
            let valid = savesync_core::registry::is_valid_value_name(&value.name);
            if !valid || values.iter().any(|v| same_name(&v.name, &value.name)) {
                skipped.push(format!("{} : {}", shown(&entry.path), value.name.escape_debug()));
                continue;
            }
            values.push(value);
        }
        entry.values = values;
        kept.push(entry);
    }
    let export = RegistryExport::new(key.clone(), kept).unwrap_or_else(|_| RegistryExport::empty(key.clone()));
    Exported { export, skipped }
}

pub(crate) enum Source<'a> {
    Windows(&'a dyn WindowsRegistry),
    Wine(Option<wine::Document>),
}

impl<'a> Source<'a> {
    /// Un `user.reg` illisible par Wine compte comme vide : il n'y a rien à sauvegarder.
    pub fn open(access: &'a RegistryAccess, target: &Target) -> io::Result<Self> {
        match target {
            Target::Windows => Ok(Self::Windows(access.windows())),
            Target::Wine { compat } => match fs::read(wine::user_reg(compat)) {
                Ok(bytes) => Ok(Self::Wine(wine::Document::parse(&bytes))),
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::Wine(None)),
                Err(error) => Err(error),
            },
        }
    }

    pub fn export(&self, key: &RegistryKeyPath) -> io::Result<Option<Exported>> {
        let raw = match self {
            Self::Windows(registry) => registry.read(key)?,
            Self::Wine(document) => document.as_ref().and_then(|d| d.export(key)),
        };
        Ok(raw.map(|raw| build_export(key, raw)))
    }
}

/// Copie miroir dans le cache : réécrite seulement si le contenu change, pour garder sa date et son empreinte.
pub(crate) fn update_mirror(mirror: &Path, content: Option<&[u8]>) -> io::Result<()> {
    let Some(bytes) = content else {
        return match fs::remove_file(mirror) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    };
    if fs::read(mirror).is_ok_and(|current| current == bytes) {
        return Ok(());
    }
    let dir = mirror
        .parent()
        .ok_or_else(|| io::Error::other("copie miroir sans dossier"))?;
    fs::create_dir_all(dir)?;
    let temp = dir.join(format!(".{}.tmp", uuid::Uuid::new_v4().simple()));
    let written = (|| {
        let mut file = fs::File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, mirror)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written
}

pub(crate) fn refresh(access: &RegistryAccess, items: &[Resolved]) -> Result<(), (PathBuf, String)> {
    let mut targets: Vec<&Target> = items.iter().map(|i| &i.target).collect();
    targets.sort();
    targets.dedup();
    for target in targets {
        let place = || match target {
            Target::Windows => PathBuf::from(LABEL),
            Target::Wine { compat } => wine::user_reg(compat),
        };
        let source = Source::open(access, target).map_err(|e| (place(), e.to_string()))?;
        for item in items.iter().filter(|i| &i.target == target) {
            let exported = source
                .export(&item.key)
                .map_err(|e| (PathBuf::from(item.key.to_string()), e.to_string()))?;
            let bytes = exported.map(|e| e.export.to_bytes());
            update_mirror(&item.mirror, bytes.as_deref()).map_err(|e| (item.mirror.clone(), e.to_string()))?;
        }
    }
    Ok(())
}

#[derive(Debug, Default)]
pub(crate) struct Collected {
    pub files: Vec<SaveFile>,
    pub locations: Vec<SaveLocation>,
}

/// Une copie miroir par clé du manifeste ; les emplacements comptent même si la clé n'existe pas encore.
pub(crate) fn collect(
    access: &RegistryAccess,
    host: &Host,
    game: &GameKey,
    envs: &[Environment],
    keys: &[RegistryKeyPath],
    warnings: &mut Vec<ScanWarning>,
) -> Collected {
    let mut collected = Collected::default();
    let Some((env, target)) = envs.iter().find_map(|env| Some((env, Target::of(env)?))) else {
        return collected;
    };
    let dir = mirror_dir(host, game, &target);
    collected
        .locations
        .extend(keys.iter().map(|key| SaveLocation::dir(mirror_file(&dir, key))));
    let source = match Source::open(access, &target) {
        Ok(source) => source,
        Err(error) => {
            let path = match &target {
                Target::Wine { compat } => wine::user_reg(compat),
                Target::Windows => PathBuf::from(LABEL),
            };
            warnings.push(ScanWarning::Unreadable {
                path,
                error: error.to_string(),
            });
            return collected;
        }
    };
    for key in keys {
        let mirror = mirror_file(&dir, key);
        let exported = match source.export(key) {
            Ok(exported) => exported,
            Err(error) => {
                warnings.push(ScanWarning::Unreadable {
                    path: PathBuf::from(key.to_string()),
                    error: error.to_string(),
                });
                continue;
            }
        };
        let Some(exported) = exported else {
            let _ = update_mirror(&mirror, None);
            continue;
        };
        for skipped in exported.skipped {
            warnings.push(ScanWarning::Unreadable {
                path: PathBuf::from(skipped),
                error: "nom non pris en charge, ignoré".into(),
            });
        }
        if let Err(error) = update_mirror(&mirror, Some(&exported.export.to_bytes())) {
            warnings.push(ScanWarning::Unreadable {
                path: mirror,
                error: error.to_string(),
            });
            continue;
        }
        let Ok(metadata) = fs::metadata(&mirror) else {
            continue;
        };
        collected.files.push(SaveFile {
            logical: key.logical_path().clone(),
            path: mirror,
            size: metadata.len(),
            modified: metadata.modified().ok(),
            origin: Confidence::Manifest,
            env: env.kind(),
        });
    }
    collected
}

/// Lien gardé dans la copie de sécurité : « Annuler » doit savoir où remettre la clé.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Link {
    pub mirror: PathBuf,
    pub logical: LogicalPath,
    pub target: Target,
}

pub(crate) fn refresh_links(access: &RegistryAccess, links: &[Link]) -> Result<(), (PathBuf, String)> {
    let items: Vec<Resolved> = links
        .iter()
        .filter_map(|link| {
            Some(Resolved {
                target: link.target.clone(),
                mirror: link.mirror.clone(),
                key: RegistryKeyPath::from_logical(&link.logical).ok()?,
            })
        })
        .collect();
    refresh(access, &items)
}

pub(crate) fn in_use(target: &Target) -> bool {
    match target {
        Target::Windows => false,
        Target::Wine { compat } => wine::prefix_busy(compat),
    }
}
