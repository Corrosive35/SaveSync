use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use savesync_core::game_key::STEAM_SHORTCUT_FLAG;

use super::host::real_path;
use super::vdf::{self, Table, Value};

pub const STEAM_ID64_BASE: u64 = 76_561_197_960_265_728;
const STALE_DOWNLOAD: Duration = Duration::from_secs(24 * 3600);

pub const TOOL_APPIDS: &[u32] = &[
    228_980,   // Steamworks Common Redistributables
    1_070_560, // Steam Linux Runtime 1.0 (scout)
    1_391_110, // Steam Linux Runtime 2.0 (soldier)
    1_628_350, // Steam Linux Runtime 3.0 (sniper)
    1_493_710, // Proton Experimental
    2_180_100, // Proton Hotfix
    1_826_330, // Proton EasyAntiCheat Runtime
    1_161_040, // Proton BattlEye Runtime
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Packaging {
    Native,
    Flatpak,
    Snap,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamInstall {
    pub root: PathBuf,
    pub packaging: Packaging,
    pub sandbox_home: Option<PathBuf>,
    pub libraries: Vec<PathBuf>,
    pub users: Vec<SteamUser>,
    /// Par compte : Steam Cloud coupé dans Steam, pour tout ou pour certains jeux. Vide tant que le scan ne l'a pas lu.
    pub cloud_off: BTreeMap<u32, CloudOff>,
    /// Comptes dont le réglage Steam Cloud n'a pas pu être lu (`sharedconfig.vdf` absent, tronqué ou illisible).
    pub cloud_unread: BTreeSet<u32>,
    /// `CompatToolMapping` de `config.vdf` : outil choisi par appid (`0` : réglage par défaut de Steam Play). `None`
    /// tant que le scan ne l'a pas lu, ou fichier illisible.
    pub compat_tools: Option<BTreeMap<u32, String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProtonUse {
    Yes,
    No,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudSetting {
    On,
    Off,
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudOff {
    pub everywhere: bool,
    pub apps: BTreeSet<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SteamUser {
    pub account_id: u32,
    pub persona_name: Option<String>,
    pub most_recent: bool,
}

impl SteamUser {
    pub fn steam_id64(&self) -> u64 {
        STEAM_ID64_BASE + u64::from(self.account_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppManifest {
    pub appid: u32,
    pub name: String,
    pub install_dir: String,
    pub library: PathBuf,
}

impl AppManifest {
    pub fn install_path(&self) -> Option<PathBuf> {
        if self.install_dir.is_empty() || self.install_dir.contains(['/', '\\']) || self.install_dir == ".." {
            return None;
        }
        Some(self.library.join("steamapps").join("common").join(&self.install_dir))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    /// Appid local, différent d'une machine à l'autre.
    pub appid: u32,
    pub name: String,
    pub exe: String,
    pub start_dir: String,
    pub accounts: Vec<u32>,
}

impl Shortcut {
    pub fn exe_path(&self) -> PathBuf {
        PathBuf::from(unquote(&self.exe))
    }

    pub fn base_dir(&self) -> Option<PathBuf> {
        let start = unquote(&self.start_dir);
        if !start.is_empty() {
            return Some(PathBuf::from(start));
        }
        self.exe_path()
            .parent()
            .map(Path::to_path_buf)
            .filter(|p| !p.as_os_str().is_empty())
    }
}

fn unquote(text: &str) -> &str {
    let text = text.trim();
    text.strip_prefix('"').and_then(|t| t.strip_suffix('"')).unwrap_or(text)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteamFileError {
    pub path: PathBuf,
    pub error: String,
}

pub fn linux_root_candidates(home: &Path) -> Vec<PathBuf> {
    [
        ".local/share/Steam",
        ".steam/steam",
        ".steam/root",
        ".var/app/com.valvesoftware.Steam/.local/share/Steam",
        ".var/app/com.valvesoftware.Steam/data/Steam",
        "snap/steam/common/.local/share/Steam",
    ]
    .iter()
    .map(|rel| home.join(rel))
    .collect()
}

pub fn default_roots(home: &Path) -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let _ = home;
        windows_roots()
    }
    #[cfg(not(windows))]
    {
        linux_root_candidates(home)
    }
}

#[cfg(windows)]
fn windows_roots() -> Vec<PathBuf> {
    use winreg::RegKey;
    use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    let mut roots = Vec::new();
    let read = |hive, key: &str, value: &str| -> Option<PathBuf> {
        let text: String = RegKey::predef(hive).open_subkey(key).ok()?.get_value(value).ok()?;
        (!text.is_empty()).then(|| PathBuf::from(text.replace('/', "\\")))
    };
    roots.extend(read(HKEY_CURRENT_USER, "Software\\Valve\\Steam", "SteamPath"));
    roots.extend(read(
        HKEY_LOCAL_MACHINE,
        "SOFTWARE\\WOW6432Node\\Valve\\Steam",
        "InstallPath",
    ));
    roots.extend(read(HKEY_LOCAL_MACHINE, "SOFTWARE\\Valve\\Steam", "InstallPath"));
    roots.push(PathBuf::from("C:\\Program Files (x86)\\Steam"));
    roots
}

pub fn find_installs(candidates: &[PathBuf], home: &Path, errors: &mut Vec<SteamFileError>) -> Vec<SteamInstall> {
    let mut installs: Vec<SteamInstall> = Vec::new();
    for candidate in candidates {
        let Ok(root) = real_path(candidate) else {
            continue;
        };
        if !root.join("steamapps").is_dir() || installs.iter().any(|i| i.root == root) {
            continue;
        }
        installs.push(SteamInstall::open(root, home, errors));
    }
    installs
}

impl SteamInstall {
    /// Pour un jeu que Steam ne connaît pas.
    pub(crate) fn none() -> Self {
        Self {
            root: PathBuf::new(),
            packaging: Packaging::Native,
            sandbox_home: None,
            libraries: Vec::new(),
            users: Vec::new(),
            cloud_off: BTreeMap::new(),
            cloud_unread: Default::default(),
            compat_tools: None,
        }
    }

    pub fn open(root: PathBuf, home: &Path, errors: &mut Vec<SteamFileError>) -> Self {
        let (packaging, sandbox_home) = packaging_of(&root, home);
        let libraries = libraries(&root, errors);
        let users = users(&root, errors);
        Self {
            root,
            packaging,
            sandbox_home,
            libraries,
            users,
            cloud_off: BTreeMap::new(),
            cloud_unread: BTreeSet::new(),
            compat_tools: None,
        }
    }

    /// Pas dans `open` : l'empreinte des installations, calculée toutes les deux minutes, n'en a pas besoin.
    pub fn read_cloud_switches(&mut self, errors: &mut Vec<SteamFileError>) {
        (self.cloud_off, self.cloud_unread) = cloud_off(&self.root, &self.users, errors);
        self.compat_tools = compat_tools(&self.root, errors);
    }

    /// `native_linux` : `common/oslist` d'`appinfo.vdf` cite `linux` (`None` : illisible ou absent).
    pub fn uses_proton(&self, appid: u32, native_linux: Option<bool>) -> ProtonUse {
        let Some(tools) = &self.compat_tools else {
            return ProtonUse::Unknown;
        };
        // Les autres outils (`steamlinuxruntime_*`, Boxtron, Luxtorpeda…) ne créent pas de prefix Windows.
        let proton = |tool: &String| tool.to_ascii_lowercase().contains("proton");
        match tools.get(&appid).filter(|tool| !tool.is_empty()) {
            Some(tool) if proton(tool) => return ProtonUse::Yes,
            Some(_) => return ProtonUse::Unknown,
            None => {}
        }
        match tools.get(&0).filter(|tool| !tool.is_empty()) {
            None => return ProtonUse::No,
            Some(tool) if !proton(tool) => return ProtonUse::Unknown,
            Some(_) => {}
        }
        match native_linux {
            Some(false) => ProtonUse::Yes,
            Some(true) => ProtonUse::No,
            None => ProtonUse::Unknown,
        }
    }

    pub fn app_manifests(&self, errors: &mut Vec<SteamFileError>) -> Vec<AppManifest> {
        self.installed_apps(errors).0
    }

    pub fn installed_apps(&self, errors: &mut Vec<SteamFileError>) -> (Vec<AppManifest>, BTreeSet<u32>) {
        let mut found: BTreeMap<u32, AppManifest> = BTreeMap::new();
        let mut tools: BTreeSet<u32> = TOOL_APPIDS.iter().copied().collect();
        for library in &self.libraries {
            let apps = library.join("steamapps");
            let Ok(entries) = fs::read_dir(&apps) else {
                continue;
            };
            let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
            paths.sort();
            for path in paths {
                let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                let Some(appid) = name
                    .strip_prefix("appmanifest_")
                    .and_then(|n| n.strip_suffix(".acf"))
                    .and_then(|n| n.parse::<u32>().ok())
                else {
                    continue;
                };
                if found.contains_key(&appid) || tools.contains(&appid) {
                    continue;
                }
                let Some(root) = read_text_vdf(&path, errors) else {
                    continue;
                };
                let Some(state) = root.table("AppState") else {
                    continue;
                };
                let manifest = AppManifest {
                    appid,
                    name: state.str("name").unwrap_or_default().to_owned(),
                    install_dir: state.str("installdir").unwrap_or_default().to_owned(),
                    library: library.clone(),
                };
                if is_tool(&manifest) {
                    tools.insert(appid);
                } else {
                    found.insert(appid, manifest);
                }
            }
        }
        (found.into_values().collect(), tools)
    }

    pub fn shortcuts(&self, errors: &mut Vec<SteamFileError>) -> Vec<Shortcut> {
        let mut found: BTreeMap<u32, Shortcut> = BTreeMap::new();
        for user in &self.users {
            let path = self
                .root
                .join("userdata")
                .join(user.account_id.to_string())
                .join("config")
                .join("shortcuts.vdf");
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            let table = match vdf::parse_binary(&bytes) {
                Ok(table) => table,
                Err(error) => {
                    errors.push(SteamFileError {
                        path,
                        error: error.to_string(),
                    });
                    continue;
                }
            };
            for (_, entry) in table.table("shortcuts").map(Table::iter).into_iter().flatten() {
                let Some(entry) = entry.as_table() else {
                    continue;
                };
                let name = entry.str("AppName").unwrap_or_default().to_owned();
                let exe = entry.str("Exe").unwrap_or_default().to_owned();
                let appid = entry
                    .get("appid")
                    .and_then(Value::as_u64)
                    .and_then(|v| u32::try_from(v).ok())
                    .unwrap_or_else(|| legacy_shortcut_appid(&exe, &name));
                let shortcut = found.entry(appid).or_insert_with(|| Shortcut {
                    appid,
                    name,
                    exe,
                    start_dir: entry.str("StartDir").unwrap_or_default().to_owned(),
                    accounts: Vec::new(),
                });
                if !shortcut.accounts.contains(&user.account_id) {
                    shortcut.accounts.push(user.account_id);
                }
            }
        }
        found.into_values().collect()
    }

    pub fn compat_prefixes(&self) -> BTreeMap<u32, PathBuf> {
        let mut found = BTreeMap::new();
        for library in &self.libraries {
            let Ok(entries) = fs::read_dir(library.join("steamapps").join("compatdata")) else {
                continue;
            };
            for entry in entries.flatten() {
                let Some(appid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
                    continue;
                };
                let path = entry.path();
                // Le dossier du prefix lui-même ne doit pas être un lien.
                if fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) && prefix_ready(&path) {
                    found.entry(appid).or_insert(path);
                }
            }
        }
        found
    }

    /// `remotecache.vdf` reste après que Steam Cloud a été coupé : seul le réglage de Steam dit s'il ramène encore les saves.
    pub fn uses_cloud(&self, appid: u32) -> bool {
        self.owners(appid).into_iter().any(|user| {
            if self
                .cloud_off
                .get(&user.account_id)
                .is_some_and(|off| off.everywhere || off.apps.contains(&appid))
            {
                return false;
            }
            let path = self
                .root
                .join("userdata")
                .join(user.account_id.to_string())
                .join(appid.to_string())
                .join("remotecache.vdf");
            // Présent mais illisible : dans le doute, Steam Cloud est supposé actif.
            let bytes = match fs::read(&path) {
                Ok(bytes) => bytes,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
                Err(_) => return true,
            };
            match vdf::parse_text(&String::from_utf8_lossy(&bytes)) {
                Ok(root) => root
                    .table(&appid.to_string())
                    .is_some_and(|files| files.iter().any(|(_, v)| v.as_table().is_some())),
                Err(_) => true,
            }
        })
    }

    /// Un compte qui n'a jamais lancé le jeu n'a aucun réglage pour lui : seuls comptent ceux qui l'ont, sinon le
    /// compte actif.
    pub fn owners(&self, appid: u32) -> Vec<&SteamUser> {
        let owning: Vec<&SteamUser> = self
            .users
            .iter()
            .filter(|user| {
                super::glob::is_real_dir(
                    &self
                        .root
                        .join("userdata")
                        .join(user.account_id.to_string())
                        .join(appid.to_string()),
                )
            })
            .collect();
        if !owning.is_empty() {
            return owning;
        }
        let recent: Vec<&SteamUser> = self.users.iter().filter(|user| user.most_recent).collect();
        if recent.is_empty() {
            self.users.iter().collect()
        } else {
            recent
        }
    }

    pub fn cloud_setting(&self, appid: u32) -> CloudSetting {
        let (mut on, mut unknown) = (false, false);
        for user in self.owners(appid) {
            let off = self
                .cloud_off
                .get(&user.account_id)
                .is_some_and(|off| off.everywhere || off.apps.contains(&appid));
            if off {
                continue;
            }
            if self.cloud_unread.contains(&user.account_id) {
                unknown = true;
            } else {
                on = true;
            }
        }
        match (on, unknown) {
            (true, _) => CloudSetting::On,
            (false, true) => CloudSetting::Unknown,
            (false, false) if self.users.is_empty() => CloudSetting::Unknown,
            (false, false) => CloudSetting::Off,
        }
    }

    pub fn has_remote_cache(&self, appid: u32) -> bool {
        self.owners(appid).into_iter().any(|user| {
            fs::symlink_metadata(
                self.root
                    .join("userdata")
                    .join(user.account_id.to_string())
                    .join(appid.to_string())
                    .join("remotecache.vdf"),
            )
            .is_ok()
        })
    }

    pub fn remote_dirs(&self, appid: u32) -> Vec<PathBuf> {
        self.users
            .iter()
            .map(|user| {
                self.root
                    .join("userdata")
                    .join(user.account_id.to_string())
                    .join(appid.to_string())
                    .join("remote")
            })
            .filter(|dir| super::glob::is_real_dir(dir))
            .collect()
    }
}

pub fn packaging_of(root: &Path, home: &Path) -> (Packaging, Option<PathBuf>) {
    let home = real_path(home).unwrap_or_else(|_| home.to_path_buf());
    for (packaging, sandbox) in [
        (
            Packaging::Flatpak,
            home.join(".var").join("app").join("com.valvesoftware.Steam"),
        ),
        (Packaging::Snap, home.join("snap").join("steam").join("common")),
    ] {
        if root.starts_with(&sandbox) {
            return (packaging, Some(sandbox));
        }
    }
    (Packaging::Native, None)
}

/// Deux formats de `libraryfolders.vdf` : récent `"0" { "path" … }`, ancien `"1" "D:\\Jeux"`.
pub fn libraries(root: &Path, errors: &mut Vec<SteamFileError>) -> Vec<PathBuf> {
    let mut found = vec![root.to_path_buf()];
    let path = root.join("steamapps").join("libraryfolders.vdf");
    let Some(vdf) = read_text_vdf(&path, errors) else {
        return found;
    };
    let entries = vdf.table("libraryfolders").map(Table::iter).into_iter().flatten();
    for (key, value) in entries {
        if !key.chars().all(|c| c.is_ascii_digit()) {
            continue;
        }
        let library = match value {
            Value::Str(path) => Some(path.as_str()),
            Value::Table(table) => table.str("path"),
            _ => None,
        };
        let Some(library) = library.filter(|p| !p.is_empty()) else {
            continue;
        };
        if let Ok(real) = real_path(Path::new(library))
            && real.is_dir()
            && !found.contains(&real)
        {
            found.push(real);
        }
    }
    found
}

/// Illisible ou absent : Steam Cloud est supposé actif, le choix qui n'écrit rien d'office.
fn cloud_off(
    root: &Path,
    users: &[SteamUser],
    errors: &mut Vec<SteamFileError>,
) -> (BTreeMap<u32, CloudOff>, BTreeSet<u32>) {
    let mut found = BTreeMap::new();
    let mut unread = BTreeSet::new();
    for user in users {
        let path = root
            .join("userdata")
            .join(user.account_id.to_string())
            .join("7")
            .join("remote")
            .join("sharedconfig.vdf");
        // Absent : Steam Cloud actif par défaut. Présent mais illisible : peut-être en cours d'écriture.
        if !path.exists() {
            continue;
        }
        let Some(config) = read_text_vdf(&path, errors) else {
            unread.insert(user.account_id);
            continue;
        };
        let steams: Vec<&Table> = config
            .iter()
            .filter_map(|(_, store)| store.as_table())
            .flat_map(|store| tables(store, "Software"))
            .flat_map(|software| tables(software, "Valve"))
            .flat_map(|valve| tables(valve, "Steam"))
            .collect();
        // Steam écrit toujours cette table : sans elle, le fichier est tronqué, rien n'en est sûr.
        if steams.is_empty() {
            unread.insert(user.account_id);
            continue;
        }
        let mut apps: BTreeMap<u32, Vec<&Table>> = BTreeMap::new();
        for list in steams.iter().flat_map(|steam| tables(steam, "apps")) {
            for (appid, settings) in list.iter() {
                if let (Ok(appid), Some(settings)) = (appid.parse(), settings.as_table()) {
                    apps.entry(appid).or_default().push(settings);
                }
            }
        }
        let off = CloudOff {
            everywhere: switched_off(&steams),
            apps: apps
                .into_iter()
                .filter(|(_, settings)| switched_off(settings))
                .map(|(appid, _)| appid)
                .collect(),
        };
        if off != CloudOff::default() {
            found.insert(user.account_id, off);
        }
    }
    (found, unread)
}

fn compat_tools(root: &Path, errors: &mut Vec<SteamFileError>) -> Option<BTreeMap<u32, String>> {
    let path = root.join("config").join("config.vdf");
    if !path.exists() {
        return Some(BTreeMap::new());
    }
    let config = read_text_vdf(&path, errors)?;
    let steams: Vec<&Table> = config
        .iter()
        .filter_map(|(_, store)| store.as_table())
        .flat_map(|store| tables(store, "Software"))
        .flat_map(|software| tables(software, "Valve"))
        .flat_map(|valve| tables(valve, "Steam"))
        .collect();
    if steams.is_empty() {
        return None;
    }
    let mut found = BTreeMap::new();
    for mapping in steams.iter().flat_map(|steam| tables(steam, "CompatToolMapping")) {
        for (appid, entry) in mapping.iter() {
            let (Ok(appid), Some(entry)) = (appid.parse::<u32>(), entry.as_table()) else {
                continue;
            };
            let name = entry
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("name"))
                .and_then(|(_, v)| v.as_str())
                .map(str::trim)
                .unwrap_or_default();
            found.insert(appid, name.to_owned());
        }
    }
    Some(found)
}

fn tables<'t>(table: &'t Table, key: &'t str) -> impl Iterator<Item = &'t Table> + 't {
    table
        .iter()
        .filter(move |(k, _)| k.eq_ignore_ascii_case(key))
        .filter_map(|(_, value)| value.as_table())
}

/// Clés en double (`apps` et `Apps`, deux `Steam`) : un seul réglage autre que « 0 » garde Steam Cloud actif.
fn switched_off(tables: &[&Table]) -> bool {
    let mut values = tables
        .iter()
        .flat_map(|table| table.iter())
        .filter(|(key, _)| key.eq_ignore_ascii_case("cloudenabled"))
        .map(|(_, value)| value.as_str().map(str::trim))
        .peekable();
    values.peek().is_some() && values.all(|value| value == Some("0"))
}

pub fn users(root: &Path, errors: &mut Vec<SteamFileError>) -> Vec<SteamUser> {
    let mut found: BTreeMap<u32, SteamUser> = BTreeMap::new();
    let login = root.join("config").join("loginusers.vdf");
    if login.is_file()
        && let Some(vdf) = read_text_vdf(&login, errors)
    {
        for (id, entry) in vdf.table("users").map(Table::iter).into_iter().flatten() {
            let Some(account_id) = id
                .parse::<u64>()
                .ok()
                .and_then(|id64| id64.checked_sub(STEAM_ID64_BASE))
                .and_then(|id| u32::try_from(id).ok())
                .filter(|&id| id != 0)
            else {
                continue;
            };
            let entry = entry.as_table();
            found.insert(
                account_id,
                SteamUser {
                    account_id,
                    persona_name: entry.and_then(|e| e.str("PersonaName")).map(str::to_owned),
                    most_recent: entry.and_then(|e| e.str("MostRecent")) == Some("1"),
                },
            );
        }
    }
    if let Ok(entries) = fs::read_dir(root.join("userdata")) {
        for entry in entries.flatten() {
            if let Some(account_id) = entry
                .file_name()
                .to_str()
                .and_then(|n| n.parse::<u32>().ok())
                .filter(|&id| id != 0)
            {
                found.entry(account_id).or_insert(SteamUser {
                    account_id,
                    persona_name: None,
                    most_recent: false,
                });
            }
        }
    }
    found.into_values().collect()
}

/// Celui de la bibliothèque de l'appmanifest : une autre peut garder le prefix d'une ancienne installation.
pub fn library_prefix(library: &Path, appid: u32) -> Option<PathBuf> {
    let path = library.join("steamapps").join("compatdata").join(appid.to_string());
    (fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) && prefix_ready(&path)).then_some(path)
}

fn app_state(install_dir: &Path, appid: u32) -> Option<(PathBuf, Option<Table>)> {
    let apps = install_dir.parent()?.parent()?;
    let manifest = apps.join(format!("appmanifest_{appid}.acf"));
    let table = fs::read(manifest)
        .ok()
        .and_then(|bytes| vdf::parse_text(&String::from_utf8_lossy(&bytes)).ok())
        .and_then(|root| root.table("AppState").cloned());
    Some((apps.to_path_buf(), table))
}

fn state_number(state: &Table, key: &str) -> Option<u64> {
    state.str(key).and_then(|value| value.trim().parse().ok())
}

/// Preuve qu'une installation est en cours : l'appmanifest n'est pas encore « entièrement installé ».
pub fn installing(install_dir: &Path, appid: u32) -> bool {
    let Some((apps, state)) = app_state(install_dir, appid) else {
        return false;
    };
    match state.as_ref().and_then(|s| state_number(s, "StateFlags")) {
        Some(flags) => flags & 4 == 0,
        None => apps.join("downloading").join(appid.to_string()).is_dir(),
    }
}

/// Installation ou mise à jour en cours : le dépôt peut encore livrer des fichiers dans le dossier du jeu.
pub fn downloading(install_dir: &Path, appid: u32) -> bool {
    downloading_at(install_dir, appid, SystemTime::now())
}

/// Un dossier `downloading/<appid>` oublié par Steam retiendrait les récupérations sans fin : ancien, il ne compte plus.
pub(crate) fn downloading_at(install_dir: &Path, appid: u32, now: SystemTime) -> bool {
    let Some((apps, state)) = app_state(install_dir, appid) else {
        return false;
    };
    let marker = apps.join("downloading").join(appid.to_string());
    let fresh = fs::metadata(&marker)
        .and_then(|m| m.modified())
        .is_ok_and(|modified| now.duration_since(modified).map_or(true, |age| age < STALE_DOWNLOAD));
    if marker.is_dir() && fresh {
        return true;
    }
    let Some(state) = state else {
        return false;
    };
    let pending = matches!(
        (state_number(&state, "BytesDownloaded"), state_number(&state, "BytesToDownload")),
        (Some(done), Some(total)) if done < total
    );
    pending || state_number(&state, "StateFlags").is_some_and(|flags| flags & 4 == 0 || flags & 1024 != 0)
}

/// `StateFlags` à 4 exactement (rien d'autre en cours) et tout téléchargé.
pub fn install_finished(install_dir: &Path, appid: u32) -> bool {
    let Some((_, Some(state))) = app_state(install_dir, appid) else {
        return false;
    };
    finished_state(&state)
}

pub fn manifest_finished(manifest: &Path) -> bool {
    fs::read(manifest)
        .ok()
        .and_then(|bytes| vdf::parse_text(&String::from_utf8_lossy(&bytes)).ok())
        .and_then(|root| root.table("AppState").cloned())
        .is_some_and(|state| finished_state(&state))
}

fn finished_state(state: &Table) -> bool {
    let complete = match (
        state_number(state, "BytesDownloaded"),
        state_number(state, "BytesToDownload"),
    ) {
        (Some(done), Some(total)) => done == total,
        _ => true,
    };
    state_number(state, "StateFlags") == Some(4) && complete
}

/// Écrire dans un prefix inachevé empêcherait Proton de l'installer.
pub fn prefix_ready(compat_dir: &Path) -> bool {
    let pfx = compat_dir.join("pfx");
    pfx.join("system.reg").is_file() && pfx.join("user.reg").is_file()
}

pub fn is_tool(manifest: &AppManifest) -> bool {
    if TOOL_APPIDS.contains(&manifest.appid) {
        return true;
    }
    if let Some(dir) = manifest.install_path()
        && dir.join("toolmanifest.vdf").is_file()
    {
        return true;
    }
    is_tool_name(&manifest.name)
}

pub fn is_tool_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    if lower.starts_with("steam linux runtime") || lower.starts_with("steamworks common redistributables") {
        return true;
    }
    let Some(rest) = lower.strip_prefix("proton ") else {
        return false;
    };
    rest.starts_with(|c: char| c.is_ascii_digit())
        || ["experimental", "hotfix", "next", "easyanticheat", "battleye"]
            .iter()
            .any(|word| rest.starts_with(word))
}

/// Anciennes versions de Steam, sans appid écrit : CRC-32 de l'exe suivi du nom, bit de poids fort à 1.
pub fn legacy_shortcut_appid(exe: &str, name: &str) -> u32 {
    let mut crc = !0u32;
    for byte in exe.bytes().chain(name.bytes()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc | STEAM_SHORTCUT_FLAG
}

pub fn is_shortcut_appid(appid: u32) -> bool {
    appid & STEAM_SHORTCUT_FLAG != 0
}

fn read_text_vdf(path: &Path, errors: &mut Vec<SteamFileError>) -> Option<Table> {
    let bytes = fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    match vdf::parse_text(&text) {
        Ok(table) => Some(table),
        Err(error) => {
            errors.push(SteamFileError {
                path: path.to_path_buf(),
                error: error.to_string(),
            });
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::fixtures::{SteamTree, write_files};

    fn open(tree: &SteamTree) -> SteamInstall {
        let mut errors = Vec::new();
        let installs = find_installs(std::slice::from_ref(&tree.root), &tree.home, &mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        installs.into_iter().next().expect("installation")
    }

    fn with_switches(tree: &SteamTree) -> (SteamInstall, Vec<SteamFileError>) {
        let mut install = open(tree);
        let mut errors = Vec::new();
        install.read_cloud_switches(&mut errors);
        (install, errors)
    }

    fn switches(tree: &SteamTree) -> SteamInstall {
        let (install, errors) = with_switches(tree);
        assert!(errors.is_empty(), "{errors:?}");
        install
    }

    #[test]
    fn games_tools_and_libraries() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = SteamTree::linux(tmp.path());
        tree.game(367_520, "Hollow Knight", None);
        tree.game(2_805_730, "Proton 9.0", None);
        tree.tool_manifest("Proton 9.0", None);
        tree.game(1_493_710, "Proton Experimental", None);
        tree.game(1_826_330, "Proton EasyAntiCheat Runtime", None);
        tree.game(12_345, "Proton 8.0 fork", None);
        tree.game(4_242, "Proton Next", None);
        tree.game(228_980, "Steamworks Common Redistributables", None);
        let disk = tmp.path().join("disque2");
        tree.library(&disk);
        tree.game(400, "Portal", Some(&disk));
        tree.game(367_520, "Hollow Knight (copie)", Some(&disk));
        let missing = tmp.path().join("carte-sd-absente");
        tree.library(&missing);

        let install = open(&tree);
        assert_eq!(
            install.libraries,
            [real_path(&tree.root).unwrap(), real_path(&disk).unwrap()]
        );
        let mut errors = Vec::new();
        let games: Vec<(u32, String)> = install
            .app_manifests(&mut errors)
            .into_iter()
            .map(|m| (m.appid, m.name))
            .collect();
        assert_eq!(games, [(400, "Portal".into()), (367_520, "Hollow Knight".into())]);
        assert_eq!(install.packaging, Packaging::Native);
    }

    #[test]
    fn old_libraryfolders_format_and_windows_escapes() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = SteamTree::linux(tmp.path());
        let disk = tmp.path().join("D");
        fs::create_dir_all(&disk).unwrap();
        let escaped = disk.to_string_lossy().replace('\\', "\\\\");
        fs::write(
            tree.root.join("steamapps/libraryfolders.vdf"),
            format!("\"LibraryFolders\"\n{{\n\t\"TimeNextStatsReport\"\t\t\"1\"\n\t\"1\"\t\t\"{escaped}\"\n}}\n"),
        )
        .unwrap();
        let mut errors = Vec::new();
        assert_eq!(libraries(&real_path(&tree.root).unwrap(), &mut errors).len(), 2);
    }

    #[test]
    fn users_shortcuts_and_prefixes() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = SteamTree::linux(tmp.path());
        tree.login_user(12_345, "Ana", true);
        tree.login_user(777, "Léo", false);
        tree.shortcut(12_345, 3_000_000_001, "Céleste", "/games/Celeste.exe");
        tree.shortcut(777, 3_000_000_001, "Céleste", "/games/Celeste.exe");
        tree.shortcut(777, 3_000_000_002, "Ведьмак", "/games/witcher.exe");
        tree.legacy_shortcut(777, "Vieux jeu", "\"/games/old.exe\"");
        tree.prefix(3_000_000_001, &[]);
        tree.prefix(620, &[]);
        fs::create_dir_all(tree.root.join("steamapps/compatdata/999/pfx")).unwrap();
        fs::create_dir_all(tree.root.join("steamapps/compatdata/notanappid/pfx")).unwrap();
        tree.cloud(12_345, 620);
        fs::create_dir_all(tree.root.join("userdata/0")).unwrap();

        let install = open(&tree);
        let users: Vec<(u32, Option<String>, bool)> = install
            .users
            .iter()
            .map(|u| (u.account_id, u.persona_name.clone(), u.most_recent))
            .collect();
        assert_eq!(
            users,
            [(777, Some("Léo".into()), false), (12_345, Some("Ana".into()), true)]
        );
        assert_eq!(install.users[1].steam_id64(), STEAM_ID64_BASE + 12_345);

        let mut errors = Vec::new();
        let shortcuts = install.shortcuts(&mut errors);
        let legacy = legacy_shortcut_appid("\"/games/old.exe\"", "Vieux jeu");
        let mut expected = vec![
            (3_000_000_001, "Céleste".to_owned(), vec![777, 12_345]),
            (3_000_000_002, "Ведьмак".to_owned(), vec![777]),
            (legacy, "Vieux jeu".to_owned(), vec![777]),
        ];
        expected.sort();
        let got: Vec<(u32, String, Vec<u32>)> = shortcuts
            .iter()
            .map(|s| (s.appid, s.name.clone(), s.accounts.clone()))
            .collect();
        assert_eq!(got, expected);
        let celeste = shortcuts.iter().find(|s| s.appid == 3_000_000_001).unwrap();
        assert_eq!(celeste.exe_path(), Path::new("/games/Celeste.exe"));
        assert_eq!(celeste.base_dir().unwrap(), Path::new("/games"));

        let prefixes = install.compat_prefixes();
        assert_eq!(prefixes.keys().copied().collect::<Vec<_>>(), [620, 3_000_000_001]);
        assert!(install.uses_cloud(620));
        assert!(!install.uses_cloud(367_520));
        assert!(errors.is_empty());
    }

    #[test]
    fn proton_is_known_from_the_compat_tool_mapping() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = SteamTree::linux(tmp.path());
        tree.login_user(12_345, "Ana", true);
        let config = |entries: &str| {
            let text = format!(
                "\"InstallConfigStore\" {{ \"Software\" {{ \"Valve\" {{ \"Steam\" {{ \"CompatToolMapping\" {{ {entries} }} }} }} }} }}"
            );
            write_files(&tree.root, &[("config/config.vdf", text.as_bytes())]);
            switches(&tree)
        };
        assert_eq!(
            switches(&tree).uses_proton(620, None),
            ProtonUse::No,
            "aucun config.vdf"
        );
        let install = config("\"620\" { \"name\" \"proton_9\" } \"70\" { \"name\" \"\" }");
        assert_eq!(
            install.uses_proton(620, Some(true)),
            ProtonUse::Yes,
            "choisi pour ce jeu"
        );
        assert_eq!(install.uses_proton(70, Some(false)), ProtonUse::No, "entrée vide");
        let install = config("\"0\" { \"name\" \"proton_experimental\" }");
        assert_eq!(
            install.uses_proton(620, Some(false)),
            ProtonUse::Yes,
            "jeu Windows seulement"
        );
        assert_eq!(install.uses_proton(620, Some(true)), ProtonUse::No, "jeu natif");
        assert_eq!(install.uses_proton(620, None), ProtonUse::Unknown, "oslist inconnue");
        let install = config("\"620\" { \"name\" \"steamlinuxruntime_sniper\" } \"70\" { \"name\" \"GE-Proton9-20\" }");
        assert_eq!(
            install.uses_proton(620, Some(true)),
            ProtonUse::Unknown,
            "runtime Linux : pas Proton, `run` décide"
        );
        assert_eq!(install.uses_proton(70, None), ProtonUse::Yes, "GE-Proton");
        write_files(&tree.root, &[("config/config.vdf", b"\"InstallConfigStore\" {")]);
        assert_eq!(switches(&tree).uses_proton(620, None), ProtonUse::Unknown, "tronqué");
    }

    #[test]
    fn an_installation_is_finished_only_at_state_four_with_everything_downloaded() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = SteamTree::linux(tmp.path());
        let dir = tree.game(620, "Portal 2", None);
        let acf = |flags: &str, done: u64| {
            let text = format!(
                "\"AppState\" {{ \"appid\" \"620\" \"installdir\" \"Portal 2\" \"StateFlags\" \"{flags}\" \
                 \"BytesDownloaded\" \"{done}\" \"BytesToDownload\" \"100\" }}"
            );
            write_files(&tree.root, &[("steamapps/appmanifest_620.acf", text.as_bytes())]);
            install_finished(&dir, 620)
        };
        assert!(acf("4", 100));
        assert!(!acf("4", 40), "téléchargement pas fini");
        assert!(!acf("1026", 100), "mise à jour en cours");
        assert!(!acf("6", 100));
    }

    #[test]
    fn a_doubtful_remote_cache_keeps_steam_cloud() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = SteamTree::linux(tmp.path());
        tree.login_user(12_345, "Ana", true);
        let cache = |appid: u32| format!("userdata/12345/{appid}/remotecache.vdf");
        let mut latin1 = b"\"620\"\n{\n\t\"Sauvegard\xe9e.dat\"\n\t{\n\t\t\"root\"\t\t\"0\"\n\t}\n}\n".to_vec();
        latin1.extend_from_slice(b"\"Ignored\" \"caf\xe9\"\n");
        write_files(&tree.root, &[(&cache(620), &latin1)]);
        let mut deep = b"\"70\" ".to_vec();
        deep.extend([b'{'; 80]);
        write_files(&tree.root, &[(&cache(70), &deep)]);
        fs::create_dir_all(tree.root.join(cache(400))).unwrap();
        write_files(
            &tree.root,
            &[(&cache(440), b"\"440\"\n{\n\t\"ChangeNumber\"\t\t\"3\"\n}\n")],
        );

        let install = open(&tree);
        assert!(install.uses_cloud(620), "UTF-8 invalide : lu quand même");
        assert!(install.uses_cloud(70), "illisible : supposé actif");
        assert!(install.uses_cloud(400), "impossible à lire : supposé actif");
        assert!(!install.uses_cloud(440), "lu, aucun fichier suivi");
        assert!(!install.uses_cloud(367_520), "absent");
    }

    #[test]
    fn steam_cloud_switched_off_in_steam_no_longer_counts() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = SteamTree::linux(tmp.path());
        tree.login_user(12_345, "Ana", true);
        for appid in [620, 940_230, 70] {
            tree.cloud(12_345, appid);
        }
        tree.cloud_switches(12_345, true, &[(620, true), (940_230, false)]);
        assert!(
            open(&tree).uses_cloud(940_230),
            "lu par le scan seulement, pas par l'empreinte des installations"
        );
        let install = switches(&tree);
        assert!(install.uses_cloud(620));
        assert!(!install.uses_cloud(940_230), "coupé dans les propriétés du jeu");
        assert!(install.uses_cloud(70));

        tree.login_user(777, "Léo", false);
        tree.cloud(777, 940_230);
        assert!(switches(&tree).uses_cloud(940_230), "un autre compte l'a encore");

        tree.cloud_switches(12_345, false, &[]);
        assert!(!switches(&tree).uses_cloud(620), "coupé pour tout Steam");

        write_files(
            &tree.root,
            &[("userdata/12345/7/remote/sharedconfig.vdf", b"\"Store\" {")],
        );
        assert!(switches(&tree).uses_cloud(620), "aucun réglage : supposé actif");
    }

    #[test]
    fn shared_config_is_read_leniently_and_any_doubt_keeps_steam_cloud() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = SteamTree::linux(tmp.path());
        tree.login_user(12_345, "Ana", true);
        for appid in [620, 940_230] {
            tree.cloud(12_345, appid);
        }
        let path = "userdata/12345/7/remote/sharedconfig.vdf";
        let config = |steams: &[&str]| {
            let steams: String = steams.iter().map(|s| format!("\"Steam\" {{ {s} }}\n")).collect();
            format!("\"UserRoamingConfigStore\"\n{{ \"Software\" {{ \"Valve\" {{\n{steams}}} }} }}\n")
        };
        let app = |key: &str, appid: u32, value: &str| {
            format!("\"{key}\" {{ \"{appid}\" {{ \"cloudenabled\" \"{value}\" }} }}")
        };
        let write = |bytes: &[u8]| write_files(&tree.root, &[(path, bytes)]);

        let mut latin1 = b"\"Ignored\" \"caf\xe9\"\n".to_vec();
        latin1.extend(config(&[&app("apps", 940_230, "0")]).as_bytes());
        write(&latin1);
        let install = switches(&tree);
        assert!(!install.uses_cloud(940_230), "UTF-8 invalide ailleurs dans le fichier");
        assert!(install.uses_cloud(620));

        let mut bom = b"\xef\xbb\xbf".to_vec();
        bom.extend(config(&["\"cloudenabled\" \"0\""]).as_bytes());
        write(&bom);
        assert!(!switches(&tree).uses_cloud(620), "marque d'ordre des octets");

        let both = format!("{} {}", app("apps", 940_230, "0"), app("Apps", 940_230, "1"));
        write(config(&[&both]).as_bytes());
        assert!(
            switches(&tree).uses_cloud(940_230),
            "`apps` et `Apps` : un « 1 » l'emporte"
        );

        let both = format!("{} {}", app("apps", 940_230, "0"), app("Apps", 940_230, "0"));
        write(config(&[&both]).as_bytes());
        assert!(!switches(&tree).uses_cloud(940_230), "coupé des deux côtés");

        let twice = "\"apps\" { \"940230\" { \"cloudenabled\" \"0\" } \"940230\" { \"CloudEnabled\" \"1\" } }";
        write(config(&[twice]).as_bytes());
        assert!(switches(&tree).uses_cloud(940_230), "même jeu deux fois");

        write(config(&["\"cloudenabled\" \"0\"", "\"cloudenabled\" \"1\""]).as_bytes());
        assert!(switches(&tree).uses_cloud(620), "deux tables `Steam`, l'une active");

        write(config(&["\"cloudenabled\" \"0\"", "\"CloudEnabled\" \"0\""]).as_bytes());
        assert!(
            !switches(&tree).uses_cloud(620),
            "deux tables `Steam`, toutes deux coupées"
        );

        let mut deep = b"\"UserRoamingConfigStore\" ".to_vec();
        deep.extend([b'{'; 80]);
        write(&deep);
        let (install, errors) = with_switches(&tree);
        assert!(install.uses_cloud(620), "illisible : supposé actif");
        assert!(
            matches!(errors.as_slice(), [error] if error.path.ends_with("sharedconfig.vdf")),
            "expliqué dans le diagnostic : {errors:?}"
        );
    }

    #[test]
    fn corrupt_shortcuts_file_is_reported_not_fatal() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = SteamTree::linux(tmp.path());
        write_files(
            &tree.root,
            &[("userdata/5/config/shortcuts.vdf", b"\x00shortcuts\0\x09bad")],
        );
        let install = open(&tree);
        let mut errors = Vec::new();
        assert!(install.shortcuts(&mut errors).is_empty());
        assert_eq!(errors.len(), 1);
    }

    #[test]
    fn flatpak_and_symlinked_roots_are_found_once() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let flatpak_root = home.join(".var/app/com.valvesoftware.Steam/.local/share/Steam");
        let tree = SteamTree::at(&flatpak_root, &home);
        tree.game(10, "Jeu", None);
        #[cfg(unix)]
        {
            fs::create_dir_all(home.join(".steam")).unwrap();
            std::os::unix::fs::symlink(&flatpak_root, home.join(".steam/steam")).unwrap();
        }
        let mut errors = Vec::new();
        let installs = find_installs(&linux_root_candidates(&home), &home, &mut errors);
        assert_eq!(installs.len(), 1);
        assert_eq!(installs[0].packaging, Packaging::Flatpak);
        assert_eq!(
            installs[0].sandbox_home.as_deref(),
            Some(
                real_path(&home.join(".var/app/com.valvesoftware.Steam"))
                    .unwrap()
                    .as_path()
            )
        );
    }

    #[test]
    fn tool_names_and_legacy_appids() {
        for name in [
            "Proton 9.0",
            "Proton Experimental",
            "Proton Hotfix",
            "Proton EasyAntiCheat Runtime",
            "Proton BattlEye Runtime",
            "Steam Linux Runtime 3.0 (sniper)",
            "Steamworks Common Redistributables",
        ] {
            assert!(is_tool_name(name), "{name}");
        }
        for name in ["Protonaut", "Proton Fire Fighters", "Hollow Knight", ""] {
            assert!(!is_tool_name(name), "{name}");
        }
        // Valeur de contrôle standard du CRC-32 (« 123456789 »).
        assert_eq!(legacy_shortcut_appid("1234", "56789"), 0xCBF4_3926);
        assert!(is_shortcut_appid(legacy_shortcut_appid("a", "b")));
        assert!(!is_shortcut_appid(620));
    }

    #[test]
    fn an_installation_in_progress_is_a_positive_proof() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = SteamTree::linux(tmp.path());
        let install = tree.game(3_321_460, "Crimson Desert", None);
        assert!(!installing(&install, 3_321_460), "entièrement installé");
        assert!(!downloading(&install, 3_321_460));
        let acf = |flags: &str, done: u64, total: u64| {
            format!(
                "\"AppState\"\n{{\n\t\"appid\"\t\t\"3321460\"\n\t\"StateFlags\"\t\t\"{flags}\"\n\t\
                 \"BytesDownloaded\"\t\t\"{done}\"\n\t\"BytesToDownload\"\t\t\"{total}\"\n}}\n"
            )
        };
        let manifest = tree.root.join("steamapps/appmanifest_3321460.acf");
        fs::write(&manifest, acf("1026", 10, 100)).unwrap();
        assert!(installing(&install, 3_321_460));
        assert!(downloading(&install, 3_321_460));
        fs::write(&manifest, acf("1030", 10, 100)).unwrap();
        assert!(
            !installing(&install, 3_321_460),
            "mise à jour d'un jeu déjà installé : pas une preuve d'installation"
        );
        assert!(downloading(&install, 3_321_460), "mais rien sous <base> avant la fin");
        fs::write(&manifest, acf("4", 100, 100)).unwrap();
        fs::create_dir_all(tree.root.join("steamapps/downloading/3321460")).unwrap();
        assert!(downloading(&install, 3_321_460));
        assert!(!installing(&install, 3_321_460));
        let later = SystemTime::now() + Duration::from_secs(2 * 24 * 3600);
        assert!(
            !downloading_at(&install, 3_321_460, later),
            "dossier `downloading` oublié depuis deux jours, appmanifest installé : plus rien n'attend"
        );
        fs::write(&manifest, acf("1030", 10, 100)).unwrap();
        assert!(
            downloading_at(&install, 3_321_460, later),
            "l'appmanifest, lui, fait foi"
        );
        assert!(!installing(Path::new("/"), 3_321_460), "dossier sans bibliothèque");
    }

    #[test]
    fn the_prefix_comes_from_the_library_of_the_app_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let tree = SteamTree::linux(tmp.path());
        let card = tmp.path().join("carte-sd");
        tree.library(&card);
        tree.game(1_145_360, "Hades", Some(&card));
        let old = tree.prefix(1_145_360, &[]);
        let fresh = tree.prefix_in(&card, 1_145_360, &[]);
        let mut options = crate::detect::ScanOptions::new(crate::detect::Host::Linux(tree.linux_dirs()));
        options.steam_roots = Some(vec![tree.root.clone()]);
        let report = crate::detect::scan(&options);
        let game = report.game(&"steam:1145360".parse().unwrap()).unwrap();
        assert_eq!(
            game.proton_prefix.as_deref(),
            Some(real_path(&fresh).unwrap().as_path())
        );
        assert_ne!(game.proton_prefix.as_deref(), Some(real_path(&old).unwrap().as_path()));
        assert_eq!(library_prefix(&real_path(&tree.root).unwrap(), 5), None);
    }

    #[test]
    fn install_dir_is_never_a_path() {
        let manifest = |dir: &str| AppManifest {
            appid: 1,
            name: String::new(),
            install_dir: dir.into(),
            library: PathBuf::from("/lib"),
        };
        assert!(manifest("..").install_path().is_none());
        assert!(manifest("a/b").install_path().is_none());
        assert!(manifest("").install_path().is_none());
        assert_eq!(
            manifest("Hades").install_path().unwrap(),
            Path::new("/lib/steamapps/common/Hades")
        );
    }
}
