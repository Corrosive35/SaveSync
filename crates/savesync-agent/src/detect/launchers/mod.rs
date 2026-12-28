use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use savesync_core::game_key::GameKeyKind;
use savesync_core::{GameKey, LogicalPath};

use super::host::{Host, real_path};
use super::manifest::{Manifest, ManifestGame, name_key};
use super::steam::SteamInstall;
use super::{Confidence, DetectedGame, GameContext, GameSource, ScanOptions, ScanReport, ScanWarning, build_game};

mod epic;
mod gog;
mod heroic;
mod lutris;
#[cfg(test)]
mod tests;

pub use gog::GalaxyEntry;
pub use lutris::LutrisDirs;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LauncherRoots {
    pub heroic: Vec<PathBuf>,
    pub lutris: Vec<LutrisDirs>,
    pub epic_manifests: Vec<PathBuf>,
    pub gog_galaxy: Vec<GalaxyEntry>,
}

impl LauncherRoots {
    /// Sous Windows, GOG Galaxy est lu dans le registre de la machine.
    pub fn from_host(host: &Host) -> Self {
        match host {
            Host::Windows(dirs) => Self {
                heroic: vec![dirs.roaming_app_data.join("heroic")],
                lutris: Vec::new(),
                epic_manifests: vec![
                    dirs.program_data
                        .join("Epic")
                        .join("EpicGamesLauncher")
                        .join("Data")
                        .join("Manifests"),
                ],
                gog_galaxy: gog::registry_entries(),
            },
            Host::Linux(dirs) => {
                let flatpak = |id: &str| dirs.home.join(".var").join("app").join(id);
                Self {
                    heroic: vec![
                        dirs.xdg_config.join("heroic"),
                        flatpak("com.heroicgameslauncher.hgl").join("config").join("heroic"),
                    ],
                    lutris: vec![
                        LutrisDirs::native(dirs),
                        LutrisDirs::flatpak(&flatpak("net.lutris.Lutris")),
                    ],
                    epic_manifests: Vec::new(),
                    gog_galaxy: Vec::new(),
                }
            }
        }
    }
}

pub(crate) fn lutris_slugs(dirs: &LutrisDirs) -> Vec<(String, String)> {
    lutris::slugs(dirs)
}

impl GameSource {
    pub fn label(self) -> &'static str {
        match self {
            Self::Steam => "Steam",
            Self::NonSteam => "Raccourci Steam",
            Self::ProtonPrefix => "Steam (jeu désinstallé)",
            Self::HeroicEpic => "Heroic (Epic Games)",
            Self::HeroicGog => "Heroic (GOG)",
            Self::HeroicAmazon => "Heroic (Amazon Games)",
            Self::HeroicSideload => "Heroic (jeu ajouté dans Heroic)",
            Self::EpicLauncher => "Epic Games Launcher",
            Self::GogGalaxy => "GOG Galaxy",
            Self::Lutris => "Lutris",
            Self::Manual => "Ajouté à la main",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LauncherGame {
    pub key: GameKey,
    pub name: String,
    pub source: GameSource,
    pub store: Option<&'static str>,
    pub install_dir: Option<PathBuf>,
    pub prefix: Option<PathBuf>,
    pub store_game_id: Option<String>,
    pub gog_id: Option<u64>,
    pub lutris_slug: Option<String>,
    pub saves: Vec<SaveDir>,
}

/// Dossier de sauvegarde qu'un lanceur a noté pour un jeu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SaveDir {
    Path(PathBuf),
    /// Tel qu'Epic l'écrit : `{AppData}/Jeu/Saved`
    Epic(String),
}

type FileErrors = Vec<(PathBuf, String)>;

const MAX_FILE: u64 = 64 << 20;

/// `None` si le fichier manque ; une taille démesurée est signalée, jamais chargée.
fn read_file(path: &Path, errors: &mut FileErrors) -> Option<Vec<u8>> {
    use std::io::Read;

    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    if let Err(error) = file.take(MAX_FILE + 1).read_to_end(&mut bytes) {
        errors.push((path.to_path_buf(), error.to_string()));
        return None;
    }
    if bytes.len() as u64 > MAX_FILE {
        errors.push((path.to_path_buf(), format!("plus de {} Mo", MAX_FILE >> 20)));
        return None;
    }
    Some(bytes)
}

/// Un identifiant lu dans un fichier d'un lanceur devient un nom de fichier : jamais un chemin.
fn is_plain_name(id: &str) -> bool {
    !id.is_empty() && !id.contains(['/', '\\', '\0']) && !id.starts_with('.')
}

fn read_json(path: &Path, errors: &mut FileErrors) -> Option<serde_json::Value> {
    let bytes = read_file(path, errors)?;
    match serde_json::from_slice(&bytes) {
        Ok(value) => Some(value),
        Err(error) => {
            errors.push((path.to_path_buf(), error.to_string()));
            None
        }
    }
}

fn existing_dir(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    real_path(path).ok().filter(|p| p.is_dir())
}

/// Un prefix pas encore créé par Wine ou Proton ne reçoit rien : il ne s'installerait plus.
fn ready_prefix(path: &Path) -> Option<PathBuf> {
    let real = existing_dir(path)?;
    let ready = |dir: &Path| dir.join("system.reg").is_file() && dir.join("user.reg").is_file();
    (ready(&real.join("pfx")) || ready(&real)).then_some(real)
}

fn store_key(kind: GameKeyKind, id: &str, name: &str) -> GameKey {
    format!("{}:{id}", kind.prefix())
        .parse()
        .unwrap_or_else(|_| GameKey::non_steam_from_name(name))
}

/// Rend les dossiers de sauvegarde que les lanceurs ont notés.
pub(super) fn scan(options: &ScanOptions<'_>, report: &mut ScanReport) -> BTreeMap<GameKey, Vec<SaveDir>> {
    let roots = options
        .launchers
        .clone()
        .unwrap_or_else(|| LauncherRoots::from_host(&options.host));
    let linux = matches!(options.host, Host::Linux(_));
    let mut errors = Vec::new();
    let mut found: Vec<LauncherGame> = Vec::new();
    for dir in &roots.heroic {
        found.extend(heroic::games(dir, linux, &mut errors));
    }
    if linux {
        for dirs in &roots.lutris {
            found.extend(lutris::games(dirs, options.host.home(), &mut errors));
        }
    } else {
        for dir in &roots.epic_manifests {
            found.extend(epic::games(dir, &mut errors));
        }
        found.extend(gog::games(&roots.gog_galaxy));
    }
    report.warnings.extend(
        errors
            .into_iter()
            .map(|(path, error)| ScanWarning::LauncherFile { path, error }),
    );

    let mut seen = BTreeSet::new();
    found.retain(|g| seen.insert((g.key.clone(), g.install_dir.clone())));
    let mut prefixes: BTreeMap<PathBuf, usize> = BTreeMap::new();
    for prefix in found.iter().filter_map(|g| g.prefix.clone()) {
        *prefixes.entry(prefix).or_default() += 1;
    }
    let none = SteamInstall::none();
    let mut saves: BTreeMap<GameKey, Vec<SaveDir>> = BTreeMap::new();
    for game in found {
        if !game.saves.is_empty() {
            saves
                .entry(game.key.clone())
                .or_default()
                .extend(game.saves.iter().cloned());
        }
        let shared = game.prefix.as_ref().is_some_and(|p| prefixes[p] > 1);
        let candidates = options.manifest.map(|m| candidates(m, &game)).unwrap_or_default();
        let ctx = GameContext {
            install: &none,
            game_dir: game.install_dir.as_deref().and_then(folder_name).map(str::to_owned),
            key: game.key,
            name: game.name,
            source: game.source,
            installed: true,
            steam_appid: None,
            store: game.store,
            base: game.install_dir,
            store_game_id: game.store_game_id,
            prefix: game.prefix,
            candidates,
            steam_cloud: false,
            steam_remote: false,
        };
        let mut detected = build_game(ctx, options, &mut report.warnings);
        // Un prefix partagé par plusieurs jeux : son profil entier n'appartient à aucun d'eux.
        if shared && detected.confidence == Confidence::Heuristic {
            detected.files.clear();
            detected.confidence = Confidence::Unknown;
        }
        report.games.push(detected);
    }
    saves
}

fn folder_name(path: &Path) -> Option<&str> {
    path.file_name().and_then(|n| n.to_str())
}

/// Identifiant GOG ou Lutris, puis dossier d'installation, puis nom : le manifeste n'a pas d'identifiant Epic.
fn candidates<'m>(manifest: &'m Manifest, game: &LauncherGame) -> Vec<&'m ManifestGame> {
    if let Some(id) = game.gog_id {
        let found = manifest.by_gog_id(id);
        if !found.is_empty() {
            return found;
        }
    }
    if let Some(slug) = &game.lutris_slug {
        let found = manifest.by_lutris_id(slug);
        if !found.is_empty() {
            return found;
        }
    }
    if let Some(folder) = game.install_dir.as_deref().and_then(folder_name) {
        let found = manifest.by_install_dir(folder);
        let wanted = name_key(&game.name);
        let named: Vec<&ManifestGame> = found
            .iter()
            .copied()
            .filter(|g| {
                std::iter::once(&g.title)
                    .chain(&g.aliases)
                    .any(|t| name_key(t) == wanted)
            })
            .collect();
        match (found.len(), named.is_empty()) {
            (0, _) => {}
            (1, _) | (_, true) => return found,
            _ => return named,
        }
    }
    manifest.by_name(&game.name)
}

pub(super) fn fingerprint(roots: &LauncherRoots, hasher: &mut impl Hasher) {
    let meta = |path: &Path, hasher: &mut dyn Hasher| {
        if let Ok(metadata) = std::fs::metadata(path) {
            let mut h = std::collections::hash_map::DefaultHasher::new();
            (path, metadata.len(), metadata.modified().ok()).hash(&mut h);
            hasher.write_u64(h.finish());
        }
    };
    for dir in &roots.heroic {
        for file in heroic::state_files(dir) {
            meta(&file, hasher);
        }
        for prefix in heroic::prefixes(dir) {
            hasher.write_u8(u8::from(ready_prefix(&prefix).is_some()));
        }
    }
    for dirs in &roots.lutris {
        meta(&dirs.data.join("pga.db"), hasher);
    }
    for dir in &roots.epic_manifests {
        let mut names: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .collect();
        names.sort();
        for path in names {
            meta(&path, hasher);
        }
    }
    for entry in &roots.gog_galaxy {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        entry.hash(&mut h);
        hasher.write_u64(h.finish());
    }
}

fn is_steam_store(game: &DetectedGame) -> bool {
    matches!(game.source, GameSource::Steam | GameSource::ProtonPrefix)
}

fn from_launcher(game: &DetectedGame) -> bool {
    !matches!(
        game.source,
        GameSource::Steam | GameSource::NonSteam | GameSource::ProtonPrefix | GameSource::Manual
    )
}

/// Raccourci Steam vers un jeu d'un autre lanceur, ou même jeu vu par deux lanceurs.
fn same_game(a: &DetectedGame, b: &DetectedGame) -> bool {
    if !(from_launcher(a) || from_launcher(b))
        || is_steam_store(a)
        || is_steam_store(b)
        || a.source == GameSource::Manual
        || b.source == GameSource::Manual
    {
        return false;
    }
    // Le dossier du lanceur est canonique : un raccourci peut garder un nom court Windows (`RUNNER~1`) ou un lien.
    let inside = |shortcut: &DetectedGame, game: &DetectedGame| {
        shortcut.source == GameSource::NonSteam
            && matches!((&shortcut.install_dir, &game.install_dir),
                (Some(dir), Some(install)) if install.is_absolute()
                    && real_path(dir).unwrap_or_else(|_| dir.clone()).starts_with(install))
    };
    let both = from_launcher(a) && from_launcher(b);
    let same_dir = both && a.install_dir.is_some() && a.install_dir == b.install_dir;
    // Même entrée du manifeste, donc mêmes fichiers : deux historiques se les disputeraient.
    let same_entry = both && a.manifest_titles.len() == 1 && a.manifest_titles == b.manifest_titles;
    let same_store_id = a.key == b.key && matches!(a.key.kind(), GameKeyKind::Gog | GameKeyKind::Epic);
    // Même nom mais titres différents dans le manifeste : un remake, pas le même jeu.
    let titles_agree = a.manifest_titles.is_empty()
        || b.manifest_titles.is_empty()
        || a.manifest_titles.iter().any(|t| b.manifest_titles.contains(t));
    let same_name = a.key == b.key || name_key(&a.name) == name_key(&b.name);
    same_store_id || same_dir || same_entry || inside(a, b) || inside(b, a) || same_name && titles_agree
}

fn rank(game: &DetectedGame) -> u8 {
    match (game.key.kind(), game.source) {
        (GameKeyKind::Gog | GameKeyKind::Epic, _) => 0,
        (_, GameSource::NonSteam) => 2,
        _ => 1,
    }
}

pub(super) fn merge_duplicates(report: &mut ScanReport) {
    let games = std::mem::take(&mut report.games);
    let mut group: Vec<usize> = (0..games.len()).collect();
    fn root(group: &mut [usize], mut i: usize) -> usize {
        while group[i] != i {
            group[i] = group[group[i]];
            i = group[i];
        }
        i
    }
    for a in 0..games.len() {
        for b in a + 1..games.len() {
            if same_game(&games[a], &games[b]) {
                let (ra, rb) = (root(&mut group, a), root(&mut group, b));
                group[rb.max(ra)] = ra.min(rb);
            }
        }
    }
    let mut members: BTreeMap<usize, Vec<DetectedGame>> = BTreeMap::new();
    for (index, game) in games.into_iter().enumerate() {
        let r = root(&mut group, index);
        members.entry(r).or_default().push(game);
    }
    let mut games: Vec<DetectedGame> = members.into_values().map(merge).collect();
    // Deux jeux différents de même nom simplifié : leur clé ne devient l'alias d'aucun autre.
    let mut seen: BTreeMap<GameKey, usize> = BTreeMap::new();
    for game in &games {
        for key in std::iter::once(&game.key).chain(&game.aliases) {
            *seen.entry(key.clone()).or_default() += 1;
        }
    }
    for game in &mut games {
        game.aliases.retain(|alias| seen[alias] == 1);
    }
    report.games = games;
}

fn merge(mut members: Vec<DetectedGame>) -> DetectedGame {
    members.sort_by_key(rank);
    let mut members = members.into_iter();
    let Some(mut game) = members.next() else {
        unreachable!("groupe vide");
    };
    for other in members {
        for key in std::iter::once(other.key.clone()).chain(other.aliases.iter().cloned()) {
            if key != game.key && !game.aliases.contains(&key) {
                game.aliases.push(key);
            }
        }
        game.steam_appid = game.steam_appid.or(other.steam_appid);
        game.installed |= other.installed;
        game.truncated |= other.truncated;
        game.incomplete |= other.incomplete;
        game.registry_ignored |= other.registry_ignored;
        if game.install_dir.is_none() {
            game.install_dir = other.install_dir;
        }
        if game.proton_prefix.is_none() {
            game.proton_prefix = other.proton_prefix;
        }
        for title in other.manifest_titles {
            if !game.manifest_titles.contains(&title) {
                game.manifest_titles.push(title);
            }
        }
        if game.confidence == Confidence::Unknown {
            game.confidence = other.confidence;
        }
        let known: BTreeSet<LogicalPath> = game.files.iter().map(|f| f.logical.clone()).collect();
        game.files
            .extend(other.files.into_iter().filter(|f| !known.contains(&f.logical)));
        game.save_locations.extend(other.save_locations);
    }
    game.files.sort_by(|a, b| a.logical.cmp(&b.logical));
    game
}
