use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use savesync_core::UnixMillis;
use serde::{Deserialize, Serialize};

use super::glob::escape;
use super::manifest::{Constraint, FileRule, ManifestGame};
use super::steam::{STEAM_ID64_BASE, SteamFileError, SteamInstall};
use super::vdf::{MAX_DEPTH, Table, Value};
use super::{Confidence, DetectedGame, FileClasses, GameContext, ScanOptions, ScanWarning, build_game};

const MAGIC_V27: u32 = 0x0756_4427;
const MAGIC_V28: u32 = 0x0756_4428;
const MAGIC_V29: u32 = 0x0756_4429;
/// Fin 2026 : `appinfo.vdf` est remplacé par 256 fichiers `appcache/appinfo/appinfo_XX.vdf`.
const MAGIC_SHARD: u32 = 0x0756_442A;
const SHARD_HEADER: usize = 44;
const MAX_ENTRY: u32 = 16 << 20;
const MAX_STRING_TABLE: u64 = 64 << 20;
const MAX_SHARD: u64 = 256 << 20;
/// Chaque chaîne coûte au moins 24 octets en mémoire : un nombre annoncé énorme ne doit rien allouer.
const MAX_STRINGS: u32 = 4 << 20;
const MAX_CACHED_FILES: usize = 600;
/// Steam réécrit parfois le fichier pendant la lecture.
const RETRY_AFTER: Duration = Duration::from_secs(1);
pub const RULES_FILE: &str = "steam-cloud-rules.json";
const RULES_FORMAT: u32 = 2;

#[derive(Debug, Clone, Default)]
pub(crate) struct CloudRules {
    games: BTreeMap<u32, CloudGame>,
    /// Règles Steam Cloud inconnues pour tous les jeux : ne rien trouver ne prouve pas qu'il n'y a rien.
    all_uncertain: bool,
    uncertain: BTreeSet<u32>,
    absent: BTreeSet<u32>,
    from_cache: BTreeSet<u32>,
    native_linux: BTreeMap<u32, bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CloudGame {
    rules: ManifestGame,
    /// Tout le dossier du jeu : rien n'y distingue les saves des fichiers du jeu.
    to_confirm: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct SavedRules {
    #[serde(flatten)]
    game: CloudGame,
    read_at_ms: i64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct RulesFile {
    format: u32,
    /// Par installation de Steam : les règles se développent selon ses comptes.
    #[serde(default)]
    installs: BTreeMap<String, BTreeMap<u32, SavedRules>>,
}

type Parsed = BTreeMap<u32, Table>;

#[derive(Debug, Clone, Default)]
pub(crate) struct UfsRead {
    pub(crate) found: Parsed,
    native_linux: BTreeMap<u32, bool>,
    present: BTreeSet<u32>,
    broken: BTreeSet<u32>,
    problems: Vec<String>,
    cut: bool,
}

impl UfsRead {
    fn merge(&mut self, other: UfsRead) {
        self.found.extend(other.found);
        self.native_linux.extend(other.native_linux);
        self.present.extend(other.present);
        self.broken.extend(other.broken);
        self.problems.extend(other.problems);
        self.cut |= other.cut;
    }
}

struct Cached {
    stamp: (u64, Option<SystemTime>),
    wanted: BTreeSet<u32>,
    read: UfsRead,
}

/// Ces fichiers pèsent souvent des dizaines de Mo : relus seulement quand Steam les a changés.
static CACHE: Mutex<Option<HashMap<PathBuf, Cached>>> = Mutex::new(None);

type Stamp = (u64, Option<SystemTime>);

/// Fichiers dont la lecture a échoué : l'erreur n'est gardée qu'après un second échec sur le même contenu.
type BrokenFiles = HashMap<PathBuf, (Stamp, Option<String>)>;

static BROKEN: Mutex<Option<BrokenFiles>> = Mutex::new(None);

enum Source {
    Missing(PathBuf),
    Single(PathBuf),
    Shards(BTreeMap<u32, PathBuf>),
}

fn source(appcache: &Path) -> Source {
    let single = appcache.join("appinfo.vdf");
    let single_time = std::fs::metadata(&single).ok().map(|m| m.modified().ok());
    let mut shards = BTreeMap::new();
    let mut newest = None;
    for entry in std::fs::read_dir(appcache.join("appinfo"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let Some(index) = name
            .strip_prefix("appinfo_")
            .and_then(|n| n.strip_suffix(".vdf"))
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
        else {
            continue;
        };
        newest = newest.max(entry.metadata().ok().and_then(|m| m.modified().ok()));
        shards.insert(index, entry.path());
    }
    match single_time {
        // Un ancien client Steam remis en place réécrit `appinfo.vdf` à côté des fichiers d'un plus récent.
        Some(time) if shards.is_empty() || time > newest => Source::Single(single),
        None if shards.is_empty() => Source::Missing(single),
        _ => Source::Shards(shards),
    }
}

/// Fichier où Steam range un jeu ; si ce calcul ne le trouve pas, les autres fichiers sont lus.
fn shard_of(appid: u32) -> u32 {
    let mut h = appid;
    h ^= h >> 16;
    h = h.wrapping_mul(0x85EB_CA6B);
    h ^= h >> 13;
    h = h.wrapping_mul(0xC2B2_AE35);
    h ^= h >> 16;
    h & 0xFF
}

/// `fresh` passe à vrai sur un échec nouveau : un fichier durablement cassé n'est ni relu ni réessayé à chaque scan.
fn cached(
    files: &mut HashMap<PathBuf, Cached>,
    path: &Path,
    wanted: &BTreeSet<u32>,
    fresh: &mut bool,
) -> Result<UfsRead, String> {
    let metadata = std::fs::metadata(path).map_err(|e| e.to_string())?;
    let stamp = (metadata.len(), metadata.modified().ok());
    if let Some(cached) = files
        .get(path)
        .filter(|c| c.stamp == stamp && c.wanted.is_superset(wanted))
    {
        return Ok(cached.read.clone());
    }
    let mut broken = BROKEN.lock().unwrap_or_else(PoisonError::into_inner);
    let broken = broken.get_or_insert_with(HashMap::new);
    if broken
        .get(path)
        .is_some_and(|(seen, error)| *seen == stamp && error.is_some())
    {
        return Err(broken[path].1.clone().unwrap_or_default());
    }
    let repeat = broken.get(path).is_some_and(|(seen, _)| *seen == stamp);
    // Un scan pose deux listes de jeux à la suite : gardées ensemble, elles ne font plus relire le fichier.
    let mut wanted = wanted.clone();
    if let Some(known) = files.get(path).filter(|c| c.stamp == stamp) {
        wanted.extend(&known.wanted);
    }
    let read = match read_ufs(path, &wanted) {
        Ok(read) => read,
        Err(error) => {
            *fresh |= !repeat;
            broken.insert(path.to_path_buf(), (stamp, repeat.then(|| error.clone())));
            return Err(error);
        }
    };
    if read.cut {
        *fresh |= !repeat;
        broken.insert(path.to_path_buf(), (stamp, None));
    } else {
        broken.remove(path);
    }
    if files.len() >= MAX_CACHED_FILES {
        files.clear();
    }
    if !read.cut || repeat {
        files.insert(
            path.to_path_buf(),
            Cached {
                stamp,
                wanted,
                read: read.clone(),
            },
        );
    }
    Ok(read)
}

/// Les problèmes rendus portent le chemin du fichier en cause.
fn read_source(
    files: &mut HashMap<PathBuf, Cached>,
    source: &Source,
    wanted: &BTreeSet<u32>,
    errors: &mut Vec<SteamFileError>,
    fresh: &mut bool,
) -> Result<UfsRead, ()> {
    let mut problem = |path: &Path, error: String| {
        errors.push(SteamFileError {
            path: path.to_path_buf(),
            error,
        });
    };
    match source {
        Source::Missing(path) => {
            problem(path, "introuvable : emplacements Steam Cloud des jeux inconnus".into());
            Err(())
        }
        Source::Single(path) => match cached(files, path, wanted, fresh) {
            Ok(read) => {
                for error in &read.problems {
                    problem(path, error.clone());
                }
                Ok(read)
            }
            Err(error) => {
                problem(path, error);
                Err(())
            }
        },
        Source::Shards(shards) => {
            let mut out = UfsRead::default();
            let mut read_one =
                |path: &PathBuf, apps: &BTreeSet<u32>, out: &mut UfsRead| match cached(files, path, apps, fresh) {
                    Ok(read) => {
                        for error in &read.problems {
                            problem(path, error.clone());
                        }
                        out.merge(read);
                    }
                    Err(error) => {
                        problem(path, error);
                        out.broken.extend(apps);
                        out.cut = true;
                    }
                };
            let mut by_shard: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
            for &appid in wanted {
                by_shard.entry(shard_of(appid)).or_default().insert(appid);
            }
            for (shard, apps) in &by_shard {
                if let Some(path) = shards.get(shard) {
                    read_one(path, apps, &mut out);
                }
            }
            for (shard, path) in shards {
                let missing: BTreeSet<u32> = wanted
                    .iter()
                    .filter(|a| !out.present.contains(a) && !by_shard.get(shard).is_some_and(|s| s.contains(a)))
                    .copied()
                    .collect();
                if missing.is_empty() {
                    continue;
                }
                let mut extra = UfsRead::default();
                read_one(path, &missing, &mut extra);
                // Ailleurs que dans son fichier, un jeu illisible ici n'est pas encore perdu.
                extra.broken.retain(|a| extra.present.contains(a));
                out.merge(extra);
            }
            out.broken.retain(|a| !out.found.contains_key(a));
            Ok(out)
        }
    }
}

pub(crate) fn appinfo_status(steam_root: &Path, data_dir: Option<&Path>) -> Vec<String> {
    let describe = |path: &Path| -> String {
        let Ok(metadata) = std::fs::metadata(path) else {
            return format!("{} : introuvable", path.display());
        };
        let date = metadata
            .modified()
            .ok()
            .map(|t| crate::restore::safety::stamp(UnixMillis::from_system_time(t)))
            .unwrap_or_default();
        let magic = File::open(path)
            .and_then(|mut f| u32_from(&mut f))
            .map(|m| format!("{m:#010x}"))
            .unwrap_or_else(|e| format!("illisible ({e})"));
        let broken = BROKEN
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .and_then(|b| b.get(path).cloned());
        let read = match broken {
            Some((_, Some(error))) => format!("illisible : {error}"),
            Some((_, None)) => "lecture incomplète".to_owned(),
            None => "lu".to_owned(),
        };
        format!(
            "{} : {} octets, {date}, format {magic}, {read}",
            path.display(),
            metadata.len()
        )
    };
    let mut lines = match source(&steam_root.join("appcache")) {
        Source::Missing(path) => vec![format!("{} : introuvable", path.display())],
        Source::Single(path) => vec![describe(&path)],
        Source::Shards(shards) => {
            let mut lines = vec![format!("{} fichiers appinfo_XX.vdf", shards.len())];
            lines.extend(shards.values().take(3).map(|p| describe(p)));
            lines
        }
    };
    if let Some(dir) = data_dir {
        let file = load_saved(dir);
        let saved = file
            .installs
            .get(&steam_root.to_string_lossy().into_owned())
            .map_or(0, BTreeMap::len);
        lines.push(format!(
            "{RULES_FILE} : règles gardées pour {saved} jeu(x) de cette installation"
        ));
    }
    lines
}

fn rules_path(data_dir: &Path) -> PathBuf {
    data_dir.join(RULES_FILE)
}

fn load_saved(data_dir: &Path) -> RulesFile {
    std::fs::read(rules_path(data_dir))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<RulesFile>(&bytes).ok())
        .filter(|file| file.format == RULES_FORMAT)
        .unwrap_or_default()
}

fn save(data_dir: &Path, file: &RulesFile) -> std::io::Result<()> {
    std::fs::create_dir_all(data_dir)?;
    let bytes = serde_json::to_vec(file).map_err(std::io::Error::other)?;
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let partial = data_dir.join(format!(
        "{RULES_FILE}.{}-{}.part",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    {
        let mut out = File::create(&partial)?;
        out.write_all(&bytes)?;
        out.sync_all()?;
    }
    std::fs::rename(&partial, rules_path(data_dir))
}

impl CloudRules {
    /// `data_dir` : où garder les dernières règles lues, reprises quand le fichier de Steam ne se lit plus.
    pub(crate) fn load(
        install: &SteamInstall,
        appids: impl IntoIterator<Item = u32>,
        data_dir: Option<&Path>,
        read_only: bool,
        errors: &mut Vec<SteamFileError>,
        notes: &mut Vec<String>,
    ) -> Self {
        let wanted: BTreeSet<u32> = appids.into_iter().collect();
        if wanted.is_empty() {
            return Self::default();
        }
        let source = source(&install.root.join("appcache"));
        let read = {
            let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
            let files = cache.get_or_insert_with(HashMap::new);
            let mut first = Vec::new();
            let mut fresh = false;
            let read = read_source(files, &source, &wanted, &mut first, &mut fresh);
            if fresh {
                drop(cache);
                std::thread::sleep(RETRY_AFTER);
                let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
                let files = cache.get_or_insert_with(HashMap::new);
                read_source(files, &source, &wanted, errors, &mut false)
            } else {
                errors.extend(first);
                read
            }
        };
        let accounts: Vec<u32> = install.users.iter().map(|u| u.account_id).collect();
        let mut rules = match read {
            Ok(read) => Self {
                games: read
                    .found
                    .iter()
                    .filter_map(|(&appid, ufs)| Some((appid, rules_game(appid, ufs, &accounts)?)))
                    .collect(),
                all_uncertain: false,
                native_linux: read.native_linux.clone(),
                uncertain: read.broken.clone(),
                absent: wanted.iter().filter(|a| !read.present.contains(a)).copied().collect(),
                from_cache: BTreeSet::new(),
            },
            Err(()) => Self {
                all_uncertain: true,
                ..Self::default()
            },
        };
        if let Some(dir) = data_dir {
            rules.use_saved(dir, &install.root, &wanted, read_only, notes);
        }
        rules
    }

    fn use_saved(
        &mut self,
        dir: &Path,
        install: &Path,
        wanted: &BTreeSet<u32>,
        read_only: bool,
        notes: &mut Vec<String>,
    ) {
        let mut file = load_saved(dir);
        let mut changed = file.format != RULES_FORMAT;
        file.format = RULES_FORMAT;
        let saved = file.installs.entry(install.to_string_lossy().into_owned()).or_default();
        let now = UnixMillis::now().0;
        for &appid in wanted {
            if self.uncertain(appid) || self.absent.contains(&appid) {
                if let Some(entry) = saved.get(&appid) {
                    self.games.insert(appid, entry.game.clone());
                    self.from_cache.insert(appid);
                    notes.push(format!(
                        "jeu Steam {appid} : règles Steam Cloud reprises de la lecture du {}",
                        crate::restore::safety::stamp(UnixMillis(entry.read_at_ms))
                    ));
                }
                continue;
            }
            // Une règle vidée par le développeur remplace l'ancienne.
            match self.games.get(&appid) {
                Some(game) => {
                    if saved.get(&appid).is_none_or(|old| old.game != *game) {
                        saved.insert(
                            appid,
                            SavedRules {
                                game: game.clone(),
                                read_at_ms: now,
                            },
                        );
                        changed = true;
                    }
                }
                None => changed |= saved.remove(&appid).is_some(),
            }
        }
        if changed
            && !read_only
            && let Err(error) = save(dir, &file)
        {
            notes.push(format!("{RULES_FILE} non enregistré : {error}"));
        }
    }

    pub(crate) fn uncertain(&self, appid: u32) -> bool {
        self.all_uncertain || self.uncertain.contains(&appid)
    }

    pub(crate) fn has_rules(&self, appid: u32) -> bool {
        self.games.get(&appid).is_some_and(|game| !game.rules.files.is_empty())
    }

    /// Sans celles qui prennent tout le dossier du jeu.
    pub(super) fn sure_rules(&self, appid: u32) -> Option<&ManifestGame> {
        self.games
            .get(&appid)
            .filter(|game| !game.to_confirm)
            .map(|game| &game.rules)
    }

    pub(crate) fn cached_rules(&self, appid: u32) -> bool {
        self.from_cache.contains(&appid)
    }

    pub(crate) fn native_linux(&self, appid: u32) -> Option<bool> {
        self.native_linux.get(&appid).copied()
    }
}

/// Le manifeste Ludusavi d'abord ; sinon, les emplacements Steam Cloud s'ils donnent quelque chose ici.
/// Sans règles Steam Cloud sûres, un jeu que le manifeste ne connaît pas peut avoir des saves que rien ne vise.
pub(super) fn build<'a>(
    ctx: GameContext<'a>,
    cloud: &'a CloudRules,
    options: &ScanOptions<'_>,
    warnings: &mut Vec<ScanWarning>,
) -> DetectedGame {
    let appid = ctx.steam_appid;
    let mut game = build_with_cloud(ctx, cloud, options, warnings);
    if let Some(appid) = appid {
        game.incomplete |= cloud.cached_rules(appid) || cloud.uncertain(appid) && game.manifest_titles.is_empty();
    }
    game
}

fn build_with_cloud<'a>(
    ctx: GameContext<'a>,
    cloud: &'a CloudRules,
    options: &ScanOptions<'_>,
    warnings: &mut Vec<ScanWarning>,
) -> DetectedGame {
    let Some(cloud_game) = ctx.steam_appid.and_then(|appid| cloud.games.get(&appid)) else {
        return build_game(ctx, options, warnings);
    };
    let mut fallback = ctx.clone();
    let mut first = Vec::new();
    let mut game = build_game(ctx, options, &mut first);
    let cloud_classes = FileClasses::from_rules(
        &cloud_game.rules.files,
        fallback
            .game_dir
            .as_deref()
            .or(fallback.candidates.first().map(|g| g.title.as_str())),
        fallback.store_game_id.as_deref(),
    );
    game.classes.merge(&cloud_classes);
    if game.confidence == Confidence::Manifest && !game.files.is_empty() {
        warnings.extend(first);
        return game;
    }
    fallback.candidates = vec![&cloud_game.rules];
    let mut second = Vec::new();
    let mut found = build_game(fallback, options, &mut second);
    let cloud_files = found.files.iter().any(|f| f.origin == Confidence::Manifest);
    // Une déduction qui a trouvé des fichiers reste préférable à des dossiers Steam Cloud encore vides.
    // Un dossier du manifeste encore vide reste préférable à un dossier Steam Cloud vide aussi.
    let manifest_ready = game.confidence == Confidence::Manifest && !game.save_locations.is_empty();
    if found.confidence != Confidence::Manifest
        || found.save_locations.is_empty()
        || !cloud_files && (game.confidence == Confidence::Heuristic || manifest_ready)
    {
        warnings.extend(first);
        return game;
    }
    warnings.extend(second);
    // À confirmer comme un jeu trouvé par déduction : sans dossier connu, rien n'est écrit d'office.
    found.confidence = if cloud_game.to_confirm {
        found.save_locations.clear();
        Confidence::Heuristic
    } else {
        Confidence::SteamCloud
    };
    found.classes.merge(&game.classes);
    found.manifest_titles = game.manifest_titles;
    found.registry_ignored = game.registry_ignored;
    for file in &mut found.files {
        if file.origin == Confidence::Manifest {
            file.origin = found.confidence;
        }
    }
    found
}

fn windows_root(root: &str) -> Option<&'static str> {
    Some(match root.to_ascii_lowercase().as_str() {
        "gameinstall" => "<base>",
        "winmydocuments" => "<winDocuments>",
        "winappdatalocal" => "<winLocalAppData>",
        "winappdatalocallow" => "<winLocalAppDataLow>",
        "winappdataroaming" => "<winAppData>",
        "winsavedgames" => "<home>/Saved Games",
        _ => return None,
    })
}

fn linux_root(root: &str) -> Option<&'static str> {
    Some(match root.to_ascii_lowercase().as_str() {
        "gameinstall" => "<base>",
        "linuxhome" => "<home>",
        "linuxxdgdatahome" => "<xdgData>",
        "linuxxdgconfighome" => "<xdgConfig>",
        _ => return None,
    })
}

fn text(table: &Table, key: &str) -> Option<String> {
    match table.get(key)? {
        Value::Str(text) => Some(text.trim().to_owned()),
        Value::Int(value) => Some(value.to_string()),
        Value::UInt64(value) => Some(value.to_string()),
        _ => None,
    }
}

fn number(table: &Table, key: &str) -> Option<u32> {
    match table.get(key)? {
        Value::Int(value) => u32::try_from(*value).ok(),
        Value::UInt64(value) => u32::try_from(*value).ok(),
        Value::Str(text) => text.trim().parse().ok(),
        _ => None,
    }
}

fn values(table: &Table, key: &str) -> Vec<String> {
    match table.get(key) {
        Some(Value::Table(list)) => list
            .iter()
            .filter_map(|(_, v)| v.as_str().map(|t| t.trim().to_ascii_lowercase()))
            .collect(),
        Some(Value::Str(text)) => vec![text.trim().to_ascii_lowercase()],
        _ => Vec::new(),
    }
}

fn entries(ufs: &Table, key: &str) -> Vec<Table> {
    ufs.table(key)
        .map(|list| list.iter().filter_map(|(_, v)| v.as_table().cloned()).collect())
        .unwrap_or_default()
}

/// `oscompare` vaut `=` par défaut ; `!=` vise tous les autres systèmes.
fn override_for<'o>(overrides: &'o [Table], root: &str, os: &str) -> Option<&'o Table> {
    overrides.iter().find(|o| {
        let same_root = text(o, "root").is_some_and(|r| r.eq_ignore_ascii_case(root));
        let target = text(o, "os").unwrap_or_default();
        let matches = target.eq_ignore_ascii_case(os);
        let differs = text(o, "oscompare").as_deref() == Some("!=");
        same_root && matches != differs
    })
}

fn clean_path(path: &str) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    for part in path.replace('\\', "/").split('/') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if part.trim_end_matches(['.', ' ']).is_empty() {
            return None;
        }
        parts.push(part.to_owned());
    }
    Some(parts)
}

fn expand_accounts(path: &str, accounts: &[u32]) -> Option<Vec<String>> {
    let uses_account = path.contains("{64BitSteamID}") || path.contains("{Steam3AccountID}");
    let expanded: Vec<String> = if !uses_account {
        vec![path.to_owned()]
    } else if accounts.is_empty() {
        return None;
    } else {
        accounts
            .iter()
            .map(|&id| {
                path.replace("{64BitSteamID}", &(STEAM_ID64_BASE + u64::from(id)).to_string())
                    .replace("{Steam3AccountID}", &id.to_string())
            })
            .collect()
    };
    // Variable inconnue : mieux vaut ne rien deviner.
    (!expanded.iter().any(|p| p.contains('{') && p.contains('}'))).then_some(expanded)
}

fn rules_game(appid: u32, ufs: &Table, accounts: &[u32]) -> Option<CloudGame> {
    let overrides = entries(ufs, "rootoverrides");
    let mut files: Vec<FileRule> = Vec::new();
    let mut to_confirm = false;
    for save in entries(ufs, "savefiles") {
        let Some(root) = text(&save, "root").filter(|r| !r.is_empty()) else {
            continue;
        };
        let platforms = values(&save, "platforms");
        let pattern = text(&save, "pattern")
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "*".into());
        if pattern.contains(['/', '\\']) || pattern.trim_end_matches(['.', ' ']).is_empty() {
            continue;
        }
        let recursive = text(&save, "recursive").is_some_and(|r| r == "1" || r.eq_ignore_ascii_case("true"));
        let path = text(&save, "path").unwrap_or_default();
        for (os, label, token_of) in [
            ("windows", "Windows", windows_root as fn(&str) -> Option<&'static str>),
            ("linux", "Linux", linux_root),
        ] {
            let everywhere = platforms.is_empty() || platforms.iter().any(|p| p == "all");
            if !everywhere && !platforms.iter().any(|p| p == os) {
                continue;
            }
            let (root, path) = match override_for(&overrides, &root, label) {
                Some(found) => {
                    let mut path = path.clone();
                    if let Some(Value::Table(transforms)) = found.get("pathtransforms") {
                        for (_, step) in transforms.iter() {
                            let Some(step) = step.as_table() else {
                                continue;
                            };
                            if let (Some(find), Some(replace)) = (text(step, "find"), text(step, "replace"))
                                && !find.is_empty()
                            {
                                path = path.replace(&find, &replace);
                            }
                        }
                    }
                    let add = text(found, "addpath").unwrap_or_default();
                    let root = text(found, "useinstead")
                        .filter(|r| !r.is_empty())
                        .unwrap_or_else(|| root.clone());
                    (root, format!("{add}/{path}"))
                }
                None => (root.clone(), path.clone()),
            };
            let Some(token) = token_of(&root) else {
                continue;
            };
            for path in expand_accounts(&path, accounts).unwrap_or_default() {
                let Some(parts) = clean_path(&path) else {
                    continue;
                };
                if parts.is_empty() {
                    // Sans chemin, la règle viserait tout le dossier personnel, tout `%LOCALAPPDATA%`…
                    if token != "<base>" {
                        continue;
                    }
                    to_confirm |= recursive || pattern.chars().all(|c| matches!(c, '*' | '?' | '.'));
                }
                let mut rule = token.to_owned();
                for part in &parts {
                    rule.push('/');
                    rule.push_str(&escape(part));
                }
                if recursive {
                    rule.push_str("/**");
                }
                rule.push('/');
                rule.push_str(&pattern);
                if !files
                    .iter()
                    .any(|f| f.path == rule && f.when[0].os.as_deref() == Some(os))
                {
                    files.push(FileRule {
                        path: rule,
                        tags: vec!["save".into()],
                        when: vec![Constraint {
                            os: Some(os.into()),
                            store: None,
                        }],
                    });
                }
            }
        }
    }
    (!files.is_empty()).then(|| CloudGame {
        rules: ManifestGame {
            title: format!("Steam Cloud {appid}"),
            files,
            install_dirs: Vec::new(),
            steam_ids: vec![appid],
            gog_ids: Vec::new(),
            lutris_id: None,
            aliases: Vec::new(),
            steam_cloud: true,
            has_registry: false,
            registry: Vec::new(),
            launch_exes: Vec::new(),
        },
        to_confirm,
    })
}

fn u32_from(reader: &mut impl Read) -> io::Result<u32> {
    let mut bytes = [0; 4];
    reader.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

/// Ne lit que les entrées demandées ; tout ce qui empêche de les lire est signalé.
pub(crate) fn read_ufs(path: &Path, wanted: &BTreeSet<u32>) -> Result<UfsRead, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    let mut reader = BufReader::new(file);
    let header = |e: io::Error| format!("en-tête illisible : {e}");
    let magic = u32_from(&mut reader).map_err(header)?;
    let _universe = u32_from(&mut reader).map_err(header)?;
    let mut strict = false;
    let (entry_header, strings, end) = match magic {
        MAGIC_V27 => (40, None, len),
        MAGIC_V28 => (60, None, len),
        MAGIC_SHARD => {
            if len > MAX_SHARD {
                return Err("fichier démesuré".into());
            }
            let mut bytes = Vec::new();
            reader.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
            reader.read_to_end(&mut bytes).map_err(|e| e.to_string())?;
            return read_shard(&bytes, wanted);
        }
        // Format plus récent : lu comme la v29, gardé seulement si tout s'y lit sans incohérence.
        other if other == MAGIC_V29 || other >> 8 == MAGIC_V29 >> 8 && other > MAGIC_SHARD => {
            strict = other != MAGIC_V29;
            let mut bytes = [0; 8];
            reader.read_exact(&mut bytes).map_err(header)?;
            let offset = u64::from_le_bytes(bytes);
            if offset < 16 || offset > len || len - offset > MAX_STRING_TABLE {
                return Err(unknown_or(other, "table des chaînes hors du fichier"));
            }
            let strings = string_table(&mut reader, offset, len)
                .map_err(|e| unknown_or(other, &format!("table des chaînes : {e}")))?;
            reader.seek(SeekFrom::Start(16)).map_err(|e| e.to_string())?;
            (60, Some(strings), offset)
        }
        other => return Err(format!("format {other:#x} inconnu")),
    };
    let mut out = UfsRead::default();
    let mut position = reader.stream_position().map_err(|e| e.to_string())?;
    while out.present.len() < wanted.len() {
        let Ok(appid) = u32_from(&mut reader) else {
            out.cut_at(wanted, position);
            break;
        };
        if appid == 0 {
            break;
        }
        let Ok(size) = u32_from(&mut reader) else {
            out.cut_at(wanted, position);
            break;
        };
        position += 8;
        if size < entry_header || position + u64::from(size) > end {
            out.cut_at(wanted, position);
            break;
        }
        if wanted.contains(&appid) {
            out.present.insert(appid);
            if size > MAX_ENTRY {
                out.broken.insert(appid);
                out.problems.push(format!("entrée {appid} démesurée"));
                if reader.seek_relative(i64::from(size)).is_err() {
                    out.cut_at(wanted, position);
                    break;
                }
            } else {
                let mut entry = vec![0; size as usize];
                if reader.read_exact(&mut entry).is_err() {
                    out.cut_at(wanted, position);
                    break;
                }
                out.add_entry(appid, &entry[entry_header as usize..], strings.as_deref());
            }
        } else if reader.seek_relative(i64::from(size)).is_err() {
            out.cut_at(wanted, position);
            break;
        }
        position += u64::from(size);
    }
    if strict && !out.problems.is_empty() {
        return Err(unknown_or(magic, &out.problems.join(" ; ")));
    }
    Ok(out)
}

fn unknown_or(magic: u32, error: &str) -> String {
    if magic == MAGIC_V29 {
        error.to_owned()
    } else {
        format!("format {magic:#x} plus récent que ceux que SaveSync sait lire ({error})")
    }
}

impl UfsRead {
    fn add_entry(&mut self, appid: u32, data: &[u8], strings: Option<&[String]>) {
        let mut kv = KvReader { data, pos: 0, strings };
        match kv.table(0) {
            // Un fichier lu pendant que Steam le réécrit peut décaler l'index : jamais les règles d'un autre jeu.
            Some(root)
                if root
                    .table("appinfo")
                    .and_then(|a| number(a, "appid"))
                    .is_some_and(|id| id != appid) =>
            {
                self.broken.insert(appid);
                self.problems.push(format!("entrée {appid} : elle décrit un autre jeu"));
            }
            Some(root) => {
                if let Some(ufs) = root.table("appinfo").and_then(|a| a.table("ufs")) {
                    self.found.insert(appid, ufs.clone());
                }
                if let Some(oslist) = root
                    .table("appinfo")
                    .and_then(|a| a.table("common"))
                    .and_then(|c| c.str("oslist"))
                {
                    let linux = oslist.split(',').any(|os| os.trim().eq_ignore_ascii_case("linux"));
                    self.native_linux.insert(appid, linux);
                }
            }
            None => {
                self.broken.insert(appid);
                self.problems.push(format!("entrée {appid} illisible"));
            }
        }
    }

    fn cut_at(&mut self, wanted: &BTreeSet<u32>, position: u64) {
        self.cut = true;
        self.broken
            .extend(wanted.iter().filter(|a| !self.present.contains(a)).copied());
        self.problems
            .push(format!("fichier coupé ou incohérent vers l'octet {position}"));
    }
}

fn read_shard(bytes: &[u8], wanted: &BTreeSet<u32>) -> Result<UfsRead, String> {
    let field = |i: usize| -> Option<u32> { Some(u32::from_le_bytes(bytes.get(i * 4..i * 4 + 4)?.try_into().ok()?)) };
    let fields = (0..SHARD_HEADER / 4)
        .map(field)
        .collect::<Option<Vec<u32>>>()
        .ok_or("en-tête illisible")?;
    let (app_count, index_size, string_count, strings_size, data_size) =
        (fields[4], fields[5], fields[6], fields[7], fields[8]);
    let index_end = SHARD_HEADER as u64 + u64::from(index_size);
    let strings_end = index_end + u64::from(strings_size);
    let data_end = strings_end + u64::from(data_size);
    if data_end > bytes.len() as u64 {
        return Err("tailles annoncées hors du fichier".into());
    }
    let (index_end, strings_end, data_end) = (index_end as usize, strings_end as usize, data_end as usize);
    let table = &bytes[index_end..strings_end];
    if string_count > MAX_STRINGS || string_count as usize > table.len() {
        return Err("table des chaînes : nombre de chaînes incohérent".into());
    }
    let mut strings = Vec::with_capacity(string_count as usize);
    let mut parts = table.split(|&b| b == 0);
    for _ in 0..string_count {
        let part = parts.next().ok_or("table des chaînes tronquée")?;
        strings.push(String::from_utf8_lossy(part).into_owned());
    }
    let index = &bytes[SHARD_HEADER..index_end];
    let data = &bytes[strings_end..data_end];
    let mut out = UfsRead::default();
    let mut pos = 0usize;
    for _ in 0..app_count {
        if out.present.len() == wanted.len() {
            break;
        }
        let Some(head) = index.get(pos..pos + 16) else {
            out.cut_at(wanted, (SHARD_HEADER + pos) as u64);
            break;
        };
        let word = |i: usize| u32::from_le_bytes([head[i], head[i + 1], head[i + 2], head[i + 3]]);
        let (appid, offset, size, summary) = (word(0), word(4), word(8), word(12));
        let entry_at = pos;
        pos = pos + 16 + summary as usize;
        if pos > index.len() {
            out.cut_at(wanted, (SHARD_HEADER + entry_at) as u64);
            break;
        }
        if !wanted.contains(&appid) {
            continue;
        }
        out.present.insert(appid);
        let entry = (offset as usize)
            .checked_add(size as usize)
            .and_then(|stop| data.get(offset as usize..stop))
            .filter(|e| e.len() >= 20 && size <= MAX_ENTRY);
        match entry {
            Some(entry) => out.add_entry(appid, &entry[20..], Some(&strings)),
            None => {
                out.broken.insert(appid);
                out.problems.push(format!("entrée {appid} hors du fichier"));
            }
        }
    }
    Ok(out)
}

fn string_table(reader: &mut BufReader<File>, offset: u64, len: u64) -> io::Result<Vec<String>> {
    reader.seek(SeekFrom::Start(offset))?;
    let count = u32_from(reader)?;
    let mut rest = Vec::new();
    reader.take(len - offset).read_to_end(&mut rest)?;
    if count > MAX_STRINGS || u64::from(count) > rest.len() as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "nombre de chaînes incohérent",
        ));
    }
    let mut strings = Vec::with_capacity(count as usize);
    let mut parts = rest.split(|&b| b == 0);
    for _ in 0..count {
        let part = parts
            .next()
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "table tronquée"))?;
        strings.push(String::from_utf8_lossy(part).into_owned());
    }
    Ok(strings)
}

/// KeyValues binaire : en v29, chaque clé est l'index d'une chaîne de la table de fin de fichier.
struct KvReader<'a> {
    data: &'a [u8],
    pos: usize,
    strings: Option<&'a [String]>,
}

impl KvReader<'_> {
    fn table(&mut self, depth: usize) -> Option<Table> {
        if depth > MAX_DEPTH {
            return None;
        }
        let mut table = Table::default();
        loop {
            let Some(kind) = self.bytes::<1>().map(|[b]| b) else {
                return (depth == 0).then_some(table);
            };
            if kind == 0x08 || kind == 0x0B {
                return Some(table);
            }
            let key = match self.strings {
                Some(strings) => strings.get(u32::from_le_bytes(self.bytes()?) as usize)?.clone(),
                None => self.cstring()?,
            };
            let value = match kind {
                0x00 => Value::Table(self.table(depth + 1)?),
                0x01 => Value::Str(self.cstring()?),
                0x02 | 0x04 | 0x06 => Value::Int(i32::from_le_bytes(self.bytes()?)),
                0x03 => Value::Float(f32::from_le_bytes(self.bytes()?)),
                0x05 => Value::Str(self.wide_string()?),
                0x07 => Value::UInt64(u64::from_le_bytes(self.bytes()?)),
                0x0A => Value::UInt64(i64::from_le_bytes(self.bytes()?) as u64),
                _ => return None,
            };
            table.0.push((key, value));
        }
    }

    fn bytes<const N: usize>(&mut self) -> Option<[u8; N]> {
        let bytes = self.data.get(self.pos..self.pos.checked_add(N)?)?;
        self.pos += N;
        bytes.try_into().ok()
    }

    fn cstring(&mut self) -> Option<String> {
        let rest = self.data.get(self.pos..)?;
        let end = rest.iter().position(|&b| b == 0)?;
        self.pos += end + 1;
        Some(String::from_utf8_lossy(&rest[..end]).into_owned())
    }

    fn wide_string(&mut self) -> Option<String> {
        let mut units = Vec::new();
        loop {
            let unit = u16::from_le_bytes(self.bytes()?);
            if unit == 0 {
                return Some(String::from_utf16_lossy(&units));
            }
            units.push(unit);
        }
    }
}

#[cfg(test)]
mod tests;
