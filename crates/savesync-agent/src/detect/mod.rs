use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use savesync_core::snapshot::MAX_ENTRIES;
use savesync_core::{GameKey, LogicalPath, RootToken};

pub mod custom;
pub mod heuristic;
pub mod host;
pub mod launchers;
pub mod manifest;
pub mod manifest_cache;
pub mod paths;
pub mod steam;
mod steam_cloud;
pub mod vdf;

mod case;
#[cfg(test)]
pub(crate) mod fixtures;
mod glob;
#[cfg(test)]
mod tests;

pub use custom::CustomGame;
pub use host::{Host, HostError, LinuxDirs, WindowsDirs};
pub use launchers::LauncherRoots;
pub use manifest::{ATTRIBUTION as MANIFEST_ATTRIBUTION, MANIFEST_URL, Manifest, ManifestError, ManifestGame};
pub use manifest_cache::{Fetched, ManifestCache, ManifestFetcher, UpdateOutcome};
pub use paths::{EnvKind, Environment, MappingError};
pub use steam::{Packaging, SteamInstall, SteamUser};

use glob::{Collector, WalkIssue};

pub const DEFAULT_MAX_FILES_PER_GAME: usize = MAX_ENTRIES;

#[derive(Debug, Clone)]
pub struct ScanOptions<'a> {
    pub host: Host,
    pub steam_roots: Option<Vec<PathBuf>>,
    pub manifest: Option<&'a Manifest>,
    pub include_config: bool,
    pub key_overrides: BTreeMap<u32, GameKey>,
    pub max_files_per_game: usize,
    /// `None` : emplacements habituels de Heroic, Lutris, Epic Games Launcher et GOG Galaxy.
    pub launchers: Option<LauncherRoots>,
    pub custom_games: Vec<CustomGame>,
    pub registry: Option<crate::registry::RegistryAccess>,
}

impl<'a> ScanOptions<'a> {
    pub fn new(host: Host) -> Self {
        Self {
            host,
            steam_roots: None,
            manifest: None,
            include_config: false,
            key_overrides: BTreeMap::new(),
            max_files_per_game: DEFAULT_MAX_FILES_PER_GAME,
            launchers: None,
            custom_games: Vec::new(),
            registry: None,
        }
    }

    pub fn current() -> Result<Self, HostError> {
        Host::current().map(Self::new)
    }

    pub fn with_manifest(mut self, manifest: &'a Manifest) -> Self {
        self.manifest = Some(manifest);
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GameSource {
    Steam,
    NonSteam,
    ProtonPrefix,
    HeroicEpic,
    HeroicGog,
    HeroicAmazon,
    HeroicSideload,
    EpicLauncher,
    GogGalaxy,
    Lutris,
    Manual,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Manifest,
    SteamRemote,
    Heuristic,
    Unknown,
    Manual,
    SteamCloud,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveFile {
    pub logical: LogicalPath,
    pub path: PathBuf,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub origin: Confidence,
    pub env: EnvKind,
}

/// Dossier connu des saves d'un jeu sur cet appareil : racine résolue ici, puis motif à suivre (`*`, `**`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveLocation {
    pub root: PathBuf,
    pub pattern: Vec<String>,
    pub case_insensitive: bool,
}

impl SaveLocation {
    pub fn dir(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            pattern: Vec::new(),
            case_insensitive: false,
        }
    }

    /// Le motif peut désigner un dossier : tout ce qu'il contient en fait partie.
    pub fn contains(&self, path: &Path) -> bool {
        let mut rest = path.components();
        for root in self.root.components() {
            let Some(part) = rest.next() else {
                return false;
            };
            if !same_name(root.as_os_str(), part.as_os_str(), self.case_insensitive) {
                return false;
            }
        }
        let mut names = Vec::new();
        for part in rest {
            match part {
                std::path::Component::Normal(name) => match name.to_str() {
                    Some(name) => names.push(name),
                    None => return false,
                },
                _ => return false,
            }
        }
        pattern_prefix(&self.pattern, &names, self.case_insensitive)
    }

    /// Posé sur `<home>`, `<winAppData>`… sans nom propre au jeu juste en dessous : `~/.bashrc` y passerait pour une save.
    pub(crate) fn on_shared_root(&self, envs: &[Environment]) -> bool {
        let mut anchor = self.root.clone();
        let mut next = None;
        for part in &self.pattern {
            match glob::literal_name(part) {
                Some(name) => anchor.push(name),
                None => {
                    next = Some(part.as_str());
                    break;
                }
            }
        }
        envs.iter().any(|env| env.is_shared_root(&anchor)) && !next.is_some_and(names_one_game)
    }
}

/// Dossiers d'autres programmes, ou qui en lancent : un motif qui peut les désigner n'est pas propre à un jeu.
const OTHER_PROGRAMS: [&str; 20] = [
    "AppData",
    "Documents",
    "Desktop",
    "Microsoft",
    "Programs",
    "Packages",
    "WindowsPowerShell",
    "PowerShell",
    "Steam",
    "autostart",
    "autostart-scripts",
    "systemd",
    "environment.d",
    "plasma-workspace",
    "applications",
    "dbus-1",
    "flatpak",
    "kservices5",
    "nautilus",
    "bin",
];

/// `ACH_*.DAT` ou `Vampire_Survivors_*`, pas `*`, `**`, `.bas*` ni `Micro*`.
fn names_one_game(component: &str) -> bool {
    let prefix = glob::literal_prefix(component);
    component != "**"
        && prefix.chars().count() >= 4
        && !prefix.starts_with('.')
        && !OTHER_PROGRAMS
            .iter()
            .any(|name| glob::component_matches(component, name, true))
}

fn same_name(a: &std::ffi::OsStr, b: &std::ffi::OsStr, case_insensitive: bool) -> bool {
    a == b || case_insensitive && a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

fn pattern_prefix(pattern: &[String], names: &[&str], case_insensitive: bool) -> bool {
    match pattern.split_first() {
        None => true,
        Some((first, rest)) if first == "**" => {
            (0..=names.len()).any(|skip| pattern_prefix(rest, &names[skip..], case_insensitive))
        }
        Some((first, rest)) => names.split_first().is_some_and(|(name, more)| {
            glob::component_matches(first, name, case_insensitive) && pattern_prefix(rest, more, case_insensitive)
        }),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedGame {
    pub key: GameKey,
    pub name: String,
    pub source: GameSource,
    pub installed: bool,
    pub steam_cloud: bool,
    pub steam_appid: Option<u32>,
    pub steam_root: PathBuf,
    pub install_dir: Option<PathBuf>,
    pub proton_prefix: Option<PathBuf>,
    pub manifest_titles: Vec<String>,
    pub registry_ignored: bool,
    pub confidence: Confidence,
    pub files: Vec<SaveFile>,
    /// Vide pour un jeu trouvé par déduction : aucune écriture automatique ne le vise.
    pub save_locations: Vec<SaveLocation>,
    pub truncated: bool,
    pub key_collision: bool,
    pub suggested_key: Option<GameKey>,
    /// Autres clés du même jeu sur cet appareil (raccourci Steam vers Heroic…), enregistrées comme alias.
    pub aliases: Vec<GameKey>,
}

impl DetectedGame {
    pub fn total_size(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    pub fn needs_confirmation(&self) -> bool {
        self.confidence == Confidence::Heuristic || self.key_collision
    }

    pub fn folder_labels(&self, limit: usize) -> Vec<String> {
        heuristic::save_folder_labels(self.files.iter().map(|f| &f.logical), limit)
    }

    pub fn environments(&self, host: &Host) -> Vec<Environment> {
        let sandbox = match host {
            Host::Linux(dirs) if self.steam_root.is_absolute() => steam::packaging_of(&self.steam_root, &dirs.home).1,
            _ => None,
        };
        game_environments(
            host,
            &self.steam_root,
            sandbox.as_deref(),
            self.install_dir.as_deref(),
            self.proton_prefix.as_deref(),
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyCollision {
    pub key: GameKey,
    pub games: Vec<(Option<u32>, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrphanPrefix {
    pub appid: u32,
    pub path: PathBuf,
    pub folder_labels: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanWarning {
    SteamFile {
        path: PathBuf,
        error: String,
    },
    Unreadable {
        path: PathBuf,
        error: String,
    },
    NotUtf8 {
        path: PathBuf,
    },
    Unmappable {
        game: GameKey,
        path: PathBuf,
        error: String,
    },
    DuplicatePath {
        game: GameKey,
        logical: LogicalPath,
        ignored: PathBuf,
    },
    TooManyFiles {
        game: GameKey,
        limit: usize,
    },
    InvalidAppId {
        appid: u32,
    },
    LauncherFile {
        path: PathBuf,
        error: String,
    },
}

#[derive(Debug, Clone, Default)]
pub struct ScanReport {
    pub games: Vec<DetectedGame>,
    pub steam_installs: Vec<SteamInstall>,
    pub orphan_prefixes: Vec<OrphanPrefix>,
    pub key_collisions: Vec<KeyCollision>,
    pub warnings: Vec<ScanWarning>,
    pub manifest_used: bool,
}

impl ScanReport {
    pub fn game(&self, key: &GameKey) -> Option<&DetectedGame> {
        self.games.iter().find(|g| &g.key == key)
    }
}

/// Change quand un jeu est installé ou retiré, qu'un prefix Proton apparaît ou qu'un réglage de Steam change :
/// bien moins cher qu'un scan.
pub fn install_fingerprint(host: &Host, steam_roots: Option<&[PathBuf]>) -> u64 {
    use std::hash::{Hash, Hasher};

    let home = host.home();
    let candidates = steam_roots.map_or_else(|| steam::default_roots(home), <[PathBuf]>::to_vec);
    let installs = steam::find_installs(&candidates, home, &mut Vec::new());
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let names = |dir: &Path| -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    for install in &installs {
        install.root.hash(&mut hasher);
        for library in &install.libraries {
            let apps = library.join("steamapps");
            for name in names(&apps).iter().filter(|n| n.starts_with("appmanifest_")) {
                name.hash(&mut hasher);
            }
            let compat = apps.join("compatdata");
            for name in names(&compat) {
                (steam::prefix_ready(&compat.join(&name)), name).hash(&mut hasher);
            }
        }
        for user in &install.users {
            let userdata = install.root.join("userdata").join(user.account_id.to_string());
            for file in [
                userdata.join("config").join("shortcuts.vdf"),
                userdata.join("7").join("remote").join("sharedconfig.vdf"),
            ] {
                if let Ok(metadata) = std::fs::metadata(&file) {
                    (&file, metadata.len(), metadata.modified().ok()).hash(&mut hasher);
                }
            }
        }
    }
    launchers::fingerprint(&LauncherRoots::from_host(host), &mut hasher);
    hasher.finish()
}

pub fn scan(options: &ScanOptions<'_>) -> ScanReport {
    let mut report = ScanReport {
        manifest_used: options.manifest.is_some(),
        ..ScanReport::default()
    };
    let home = options.host.home().to_path_buf();
    let candidates = options
        .steam_roots
        .clone()
        .unwrap_or_else(|| steam::default_roots(&home));
    let mut steam_errors = Vec::new();
    let mut installs = steam::find_installs(&candidates, &home, &mut steam_errors);
    for install in &mut installs {
        install.read_cloud_switches(&mut steam_errors);
        scan_install(install, options, &mut report, &mut steam_errors);
    }
    report
        .warnings
        .extend(steam_errors.into_iter().map(|e| ScanWarning::SteamFile {
            path: e.path,
            error: e.error,
        }));
    report.steam_installs = installs;
    launchers::scan(options, &mut report);
    custom::scan(options, &mut report);
    launchers::merge_duplicates(&mut report);
    dedupe_and_flag_collisions(&mut report);
    report
        .games
        .sort_by(|a, b| (a.name.to_lowercase(), &a.key).cmp(&(b.name.to_lowercase(), &b.key)));
    report
}

#[derive(Clone)]
struct GameContext<'a> {
    install: &'a SteamInstall,
    key: GameKey,
    name: String,
    source: GameSource,
    installed: bool,
    steam_appid: Option<u32>,
    store: Option<&'static str>,
    base: Option<PathBuf>,
    game_dir: Option<String>,
    store_game_id: Option<String>,
    prefix: Option<PathBuf>,
    candidates: Vec<&'a ManifestGame>,
    steam_cloud: bool,
    steam_remote: bool,
}

fn scan_install(
    install: &SteamInstall,
    options: &ScanOptions<'_>,
    report: &mut ScanReport,
    errors: &mut Vec<steam::SteamFileError>,
) {
    let linux = matches!(options.host, Host::Linux(_));
    let (apps, tools) = install.installed_apps(errors);
    let shortcuts = install.shortcuts(errors);
    let prefixes = if linux {
        install.compat_prefixes()
    } else {
        BTreeMap::new()
    };
    let cloud = steam_cloud::CloudRules::load(
        install,
        apps.iter().map(|a| a.appid).chain(prefixes.keys().copied()),
        errors,
    );
    let mut seen: BTreeSet<u32> = tools;

    for app in apps {
        seen.insert(app.appid);
        let Ok(key) = GameKey::steam(app.appid) else {
            report.warnings.push(ScanWarning::InvalidAppId { appid: app.appid });
            continue;
        };
        let candidates = options
            .manifest
            .map(|m| m.for_steam_game(app.appid, &app.name))
            .unwrap_or_default();
        let name = if app.name.trim().is_empty() {
            candidates
                .first()
                .map(|g| g.title.clone())
                .unwrap_or_else(|| format!("Jeu Steam {}", app.appid))
        } else {
            app.name.clone()
        };
        let ctx = GameContext {
            install,
            key,
            name,
            source: GameSource::Steam,
            installed: true,
            steam_appid: Some(app.appid),
            store: Some("steam"),
            base: app.install_path(),
            game_dir: Some(app.install_dir.clone()).filter(|d| !d.is_empty()),
            store_game_id: Some(app.appid.to_string()),
            prefix: linux
                .then(|| steam::library_prefix(&app.library, app.appid))
                .flatten()
                .or_else(|| prefixes.get(&app.appid).cloned()),
            candidates,
            steam_cloud: install.uses_cloud(app.appid),
            steam_remote: true,
        };
        report
            .games
            .push(steam_cloud::build(ctx, &cloud, options, &mut report.warnings));
    }

    for shortcut in shortcuts {
        seen.insert(shortcut.appid);
        let key = options
            .key_overrides
            .get(&shortcut.appid)
            .cloned()
            .unwrap_or_else(|| GameKey::non_steam_from_name(&shortcut.name));
        let base = shortcut.base_dir();
        let ctx = GameContext {
            install,
            key,
            name: shortcut.name.clone(),
            source: GameSource::NonSteam,
            installed: true,
            steam_appid: Some(shortcut.appid),
            // Magasin inconnu (jeu GOG, Epic ou autre ajouté à Steam) : toute condition de magasin passe.
            store: None,
            game_dir: base
                .as_ref()
                .and_then(|b| b.file_name())
                .and_then(|n| n.to_str())
                .map(str::to_owned),
            base,
            store_game_id: None,
            prefix: prefixes.get(&shortcut.appid).cloned(),
            candidates: options.manifest.map(|m| m.by_name(&shortcut.name)).unwrap_or_default(),
            steam_cloud: false,
            steam_remote: false,
        };
        report.games.push(build_game(ctx, options, &mut report.warnings));
    }

    for (appid, path) in prefixes {
        if seen.contains(&appid) {
            continue;
        }
        if appid == 0 || steam::is_shortcut_appid(appid) {
            let env = Environment::proton(&path);
            let mut collector = Collector::new(1000);
            heuristic::proton_profile_files(&path, &mut collector);
            let logical: Vec<LogicalPath> = collector
                .files
                .iter()
                .filter_map(|f| env.to_logical(&f.path).ok())
                .collect();
            report.orphan_prefixes.push(OrphanPrefix {
                appid,
                path,
                folder_labels: heuristic::save_folder_labels(&logical, 4),
            });
            continue;
        }
        let Ok(key) = GameKey::steam(appid) else {
            continue;
        };
        let candidates = options.manifest.map(|m| m.by_steam_id(appid)).unwrap_or_default();
        let name = candidates
            .first()
            .map(|g| g.title.clone())
            .unwrap_or_else(|| format!("Jeu Steam {appid}"));
        let ctx = GameContext {
            install,
            key,
            name,
            source: GameSource::ProtonPrefix,
            installed: false,
            steam_appid: Some(appid),
            store: Some("steam"),
            base: None,
            game_dir: candidates.first().and_then(|g| g.install_dirs.first().cloned()),
            store_game_id: Some(appid.to_string()),
            prefix: Some(path),
            candidates,
            steam_cloud: install.uses_cloud(appid),
            steam_remote: true,
        };
        report
            .games
            .push(steam_cloud::build(ctx, &cloud, options, &mut report.warnings));
    }
}

fn environments(ctx: &GameContext<'_>, host: &Host) -> Vec<Environment> {
    game_environments(
        host,
        &ctx.install.root,
        ctx.install.sandbox_home.as_deref(),
        ctx.base.as_deref(),
        ctx.prefix.as_deref(),
    )
}

/// Ordre de préférence : prefix Proton, puis environnement natif.
fn game_environments(
    host: &Host,
    steam_root: &Path,
    sandbox_home: Option<&Path>,
    base: Option<&Path>,
    prefix: Option<&Path>,
) -> Vec<Environment> {
    let mut envs = Vec::new();
    match host {
        Host::Windows(dirs) => envs.push(Environment::windows_native(dirs)),
        Host::Linux(dirs) => {
            if let Some(prefix) = prefix {
                envs.push(Environment::wine_prefix(prefix, &dirs.user_name));
            }
            let dirs = match sandbox_home {
                Some(home) => dirs.sandboxed(home),
                None => dirs.clone(),
            };
            envs.push(Environment::linux_native(&dirs));
        }
    }
    envs.into_iter()
        .map(|env| {
            let env = if steam_root.is_absolute() {
                env.with_root(RootToken::Root, steam_root.to_path_buf())
            } else {
                env
            };
            match base {
                Some(base) if base.is_absolute() => env.with_root(RootToken::Base, base.to_path_buf()),
                _ => env,
            }
        })
        .collect()
}

struct FileSet {
    files: BTreeMap<LogicalPath, SaveFile>,
    truncated: bool,
}

impl FileSet {
    fn add(
        &mut self,
        collector: Collector,
        env: &Environment,
        origin: Confidence,
        key: &GameKey,
        warnings: &mut Vec<ScanWarning>,
    ) {
        self.truncated |= collector.truncated;
        for issue in collector.issues {
            warnings.push(match issue {
                WalkIssue::Unreadable(path, error) => ScanWarning::Unreadable { path, error },
                WalkIssue::NotUtf8(path) => ScanWarning::NotUtf8 { path },
            });
        }
        for found in collector.files {
            let logical = match env.to_logical(&found.path) {
                Ok(logical) => logical,
                Err(error) => {
                    warnings.push(ScanWarning::Unmappable {
                        game: key.clone(),
                        path: found.path,
                        error: error.to_string(),
                    });
                    continue;
                }
            };
            if let Some(existing) = self.files.get(&logical) {
                if existing.path != found.path {
                    warnings.push(ScanWarning::DuplicatePath {
                        game: key.clone(),
                        logical,
                        ignored: found.path,
                    });
                }
                continue;
            }
            self.files.insert(
                logical.clone(),
                SaveFile {
                    logical,
                    path: found.path,
                    size: found.size,
                    modified: found.modified,
                    origin,
                    env: env.kind(),
                },
            );
        }
    }
}

fn build_game(ctx: GameContext<'_>, options: &ScanOptions<'_>, warnings: &mut Vec<ScanWarning>) -> DetectedGame {
    let envs = environments(&ctx, &options.host);
    let limit = options.max_files_per_game;
    let mut set = FileSet {
        files: BTreeMap::new(),
        truncated: false,
    };
    let remaining = |set: &FileSet| limit.saturating_sub(set.files.len());

    let mut applicable_rules = 0;
    let mut save_locations = Vec::new();
    for game in &ctx.candidates {
        for env in &envs {
            let mut collector = Collector::new(remaining(&set));
            for rule in game.rules(env.kind().manifest_os(), ctx.store, options.include_config) {
                applicable_rules += 1;
                save_locations.extend(rule_location(&rule.path, env, &ctx));
                for path in expand_rule(&rule.path, env, &ctx, &mut collector) {
                    glob::collect_files(&path, &|_, _| true, &mut collector);
                }
            }
            set.add(collector, env, Confidence::Manifest, &ctx.key, warnings);
        }
    }
    let registry_keys = crate::registry::manifest_keys(&ctx.candidates, ctx.store, options.include_config);
    if let Some(access) = &options.registry {
        let found = crate::registry::collect(access, &options.host, &ctx.key, &envs, &registry_keys.keys, warnings);
        applicable_rules += found.locations.len();
        save_locations.extend(found.locations);
        for file in found.files {
            set.files.entry(file.logical.clone()).or_insert(file);
        }
    }

    let mut heuristic_used = false;
    if applicable_rules == 0
        && let Some(prefix) = &ctx.prefix
        && let Some(env) = envs.iter().find(|e| e.kind() == EnvKind::Proton)
    {
        let before = set.files.len();
        let mut collector = Collector::new(remaining(&set));
        heuristic::proton_profile_files(prefix, &mut collector);
        set.add(collector, env, Confidence::Heuristic, &ctx.key, warnings);
        heuristic_used = set.files.len() > before;
    }

    let mut remote_used = false;
    if ctx.steam_remote
        && let Some(appid) = ctx.steam_appid
    {
        save_locations.extend(ctx.install.users.iter().map(|user| {
            SaveLocation::dir(
                ctx.install
                    .root
                    .join("userdata")
                    .join(user.account_id.to_string())
                    .join(appid.to_string())
                    .join("remote"),
            )
        }));
    }
    if ctx.steam_remote
        && let (Some(appid), Some(env)) = (ctx.steam_appid, envs.first())
    {
        let before = set.files.len();
        for dir in ctx.install.remote_dirs(appid) {
            let mut collector = Collector::new(remaining(&set));
            glob::collect_files(&dir, &|_, _| true, &mut collector);
            set.add(collector, env, Confidence::SteamRemote, &ctx.key, warnings);
        }
        remote_used = set.files.len() > before;
    }

    if set.truncated {
        warnings.push(ScanWarning::TooManyFiles {
            game: ctx.key.clone(),
            limit,
        });
    }
    let confidence = if applicable_rules > 0 {
        Confidence::Manifest
    } else if heuristic_used {
        Confidence::Heuristic
    } else if remote_used {
        Confidence::SteamRemote
    } else if ctx.candidates.iter().any(|g| !g.files.is_empty()) {
        // Jeu connu du manifeste, mais rien d'applicable ici pour l'instant (prefix pas encore créé…).
        Confidence::Manifest
    } else {
        Confidence::Unknown
    };
    let files = case::keep_one_variant(set.files, &ctx.key, warnings);
    DetectedGame {
        key: ctx.key,
        name: ctx.name,
        source: ctx.source,
        installed: ctx.installed,
        steam_cloud: ctx.steam_cloud,
        steam_appid: ctx.steam_appid,
        steam_root: ctx.install.root.clone(),
        install_dir: ctx.base,
        proton_prefix: ctx.prefix,
        manifest_titles: ctx.candidates.iter().map(|g| g.title.clone()).collect(),
        registry_ignored: registry_keys.refused || (options.registry.is_none() && !registry_keys.keys.is_empty()),
        confidence,
        files,
        save_locations,
        truncated: set.truncated,
        key_collision: false,
        suggested_key: None,
        aliases: Vec::new(),
    }
}

/// Comme `expand_rule`, sans lire le disque : sur un appareil neuf, le dossier n'existe pas encore.
fn rule_location(rule: &str, env: &Environment, ctx: &GameContext<'_>) -> Option<SaveLocation> {
    let text = rule.replace('\\', "/");
    let (token, after) = text.strip_prefix('<')?.split_once('>')?;
    let root = RootToken::from_name(token).ok()?;
    if !(after.is_empty() || after.starts_with('/')) {
        return None;
    }
    let mut pattern = Vec::new();
    for part in after.split('/').filter(|p| !p.is_empty()) {
        if part.trim_end_matches(['.', ' ']).is_empty() {
            return None;
        }
        pattern.push(substitute(part, env, ctx)?);
    }
    Some(SaveLocation {
        root: env.root_dir(&root)?.to_path_buf(),
        pattern,
        case_insensitive: env.kind().case_insensitive(),
    })
}

fn expand_rule(rule: &str, env: &Environment, ctx: &GameContext<'_>, collector: &mut Collector) -> Vec<PathBuf> {
    let text = rule.replace('\\', "/");
    let Some(rest) = text.strip_prefix('<') else {
        return Vec::new();
    };
    let Some((token, after)) = rest.split_once('>') else {
        return Vec::new();
    };
    let Ok(root) = RootToken::from_name(token) else {
        return Vec::new();
    };
    if !(after.is_empty() || after.starts_with('/')) {
        return Vec::new();
    }
    let Some(root_dir) = env.existing_root_dir(&root).map(Path::to_path_buf) else {
        return Vec::new();
    };
    let mut components = Vec::new();
    for part in after.split('/').filter(|p| !p.is_empty()) {
        if part.trim_end_matches(['.', ' ']).is_empty() {
            return Vec::new(); // `.`, `..` et équivalents Windows
        }
        let Some(part) = substitute(part, env, ctx) else {
            return Vec::new();
        };
        components.push(part);
    }
    glob::expand(&root_dir, &components, env.kind().case_insensitive(), collector)
}

fn substitute(part: &str, env: &Environment, ctx: &GameContext<'_>) -> Option<String> {
    let mut out = String::new();
    let mut rest = part;
    while let Some(start) = rest.find('<') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let end = after.find('>')?;
        let value = match &after[..end] {
            "storeUserId" => "*".to_owned(),
            "storeGameId" => ctx
                .store_game_id
                .as_deref()
                .map(glob::escape)
                .unwrap_or_else(|| "*".into()),
            "osUserName" => glob::escape(env.os_user_name()),
            "game" => glob::escape(
                ctx.game_dir
                    .as_deref()
                    .or(ctx.candidates.first().map(|g| g.title.as_str()))?,
            ),
            _ => return None,
        };
        out.push_str(&value);
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}

fn dedupe_and_flag_collisions(report: &mut ScanReport) {
    let mut kept: Vec<DetectedGame> = Vec::new();
    for game in std::mem::take(&mut report.games) {
        let duplicate = kept
            .iter()
            .any(|g| g.key == game.key && g.steam_appid == game.steam_appid && g.name == game.name);
        if !duplicate {
            kept.push(game);
        }
    }
    let mut groups: BTreeMap<GameKey, Vec<usize>> = BTreeMap::new();
    for (index, game) in kept.iter().enumerate() {
        groups.entry(game.key.clone()).or_default().push(index);
    }
    for (key, indices) in groups {
        if indices.len() < 2 {
            continue;
        }
        let mut games = Vec::new();
        for index in indices {
            let game = &mut kept[index];
            game.key_collision = true;
            game.suggested_key = Some(GameKey::new_custom());
            games.push((game.steam_appid, game.name.clone()));
        }
        report.key_collisions.push(KeyCollision { key, games });
    }
    report.games = kept;
}
