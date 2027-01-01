//! Dossiers modifiés pendant une partie, pour un jeu dont aucune sauvegarde n'est trouvée. Tout reste sur cet appareil :
//! rien n'est envoyé au serveur, et un dossier n'est jamais que proposé : un dossier privé peut porter le nom d'un jeu.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use savesync_core::{GameKey, RootToken};
use serde::{Deserialize, Serialize};

use super::classes::{FileClass, Pattern};
use super::{DetectedGame, EnvKind, GameSource, Host, chosen, classes, heuristic};
use crate::engine::watch::{ProcessHints, launched_by_steam, too_broad};
use crate::state::{LocalState, StateError};

/// Dossier proposé à l'utilisateur ; `pattern` est celui que `chosen::choose` enregistrera.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub folder: PathBuf,
    pub pattern: String,
    pub files: usize,
    pub modified: SystemTime,
}

pub const MAX_SUGGESTIONS: usize = 3;
/// Second regard : un dossier qu'autre chose que le jeu écrit encore aura bougé depuis.
pub const SECOND_LOOK: Duration = Duration::from_secs(120);
const KEY_PREFIX: &str = "observed.";
const MAX_CANDIDATES: usize = 12;
/// Le jeu peut écrire en se fermant, avant que la sonde le voie fermé.
const CLOSE_GRACE_MS: i64 = 5_000;

/// `entries` vaut pour chaque racine : un gros AppData ne cache plus les autres. `time` vaut pour tout le parcours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WalkLimits {
    pub depth: usize,
    pub entries: usize,
    pub time: Duration,
}

impl Default for WalkLimits {
    fn default() -> Self {
        Self {
            depth: 8,
            entries: 40_000,
            time: Duration::from_secs(8),
        }
    }
}

/// Programmes courants qui écrivent pendant une partie sans rapport avec elle. Comptés seulement au premier niveau
/// d'une racine, là où un programme pose son dossier : plus bas, `Steam` ou `Packages` appartiennent souvent au jeu.
const OTHER_PROGRAMS: &[&str] = &[
    "mozilla",
    "firefox",
    "google",
    "chromium",
    "google-chrome",
    "bravesoftware",
    "opera software",
    "vivaldi",
    "discord",
    "discordptb",
    "discordcanary",
    "vesktop",
    "spotify",
    "slack",
    "teams",
    "zoom",
    "obs-studio",
    "steam",
    "heroic",
    "lutris",
    "legendary",
    "gog.com",
    "galaxyclient",
    "epicgameslauncher",
    "packages",
    "d3dscache",
    "nvidia",
    "nvidia corporation",
    "amd",
    "pulse",
    "dconf",
    "fontconfig",
    "trash",
    "thumbnails",
    "keyrings",
    "flatpak",
    "containers",
    "kwalletd",
    "baloo",
    "akonadi",
    "gnome-shell",
    "plasma",
    "systemd",
    "savesync",
    "com.savesync.app",
];

/// Sous le dossier personnel de Linux, ces dossiers sont lus par leur propre racine, ou jamais.
const HOME_SKIPPED: &[&str] = &[
    ".cache", ".local", ".config", ".steam", ".var", ".wine", ".npm", ".cargo", ".rustup", "snap", ".pki", ".ssh",
    ".gnupg",
];

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Record {
    parts: u32,
    last_end_ms: Option<i64>,
    /// Second regard dû ; `None` : rien en attente, ou partie relancée.
    look_at_ms: Option<i64>,
    candidates: Vec<Candidate>,
    announced: bool,
    /// Jeu absent du dernier scan (bibliothèque débranchée, désinstallé) : oublié au bout de `ABSENT_FOR`.
    absent_since_ms: Option<i64>,
    note: Option<String>,
    walk: Option<WalkStats>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WalkStats {
    pub entries: usize,
    pub millis: u64,
    pub cut: bool,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    #[default]
    Waiting,
    Kept,
    Noise,
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Candidate {
    folder: PathBuf,
    files: usize,
    created: usize,
    modified_ms: i64,
    parts: u32,
    name: u8,
    status: Status,
    reason: Option<String>,
    /// Fichiers qui ne sont pas des réglages propres à l'appareil.
    saves: usize,
    /// Bruit sans appel : dossier d'un autre jeu, retiré par vous. Le reste peut revenir à la partie suivante.
    lasting: bool,
    /// Chemin réel au parcours : un dossier ou un parent remplacé depuis par un lien mène ailleurs.
    real: PathBuf,
}

/// Résultat d'un parcours après une partie, avant tout second regard.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Walked {
    candidates: Vec<Candidate>,
    pub stats: WalkStats,
}

impl Walked {
    /// Dossiers relevés, bruit compris.
    pub fn folders(&self) -> Vec<&Path> {
        self.candidates.iter().map(|c| c.folder.as_path()).collect()
    }
}

fn key(game: &GameKey) -> String {
    format!("{KEY_PREFIX}{game}")
}

fn load(state: &LocalState, game: &GameKey) -> Result<Record, StateError> {
    Ok(state
        .setting(&key(game))?
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default())
}

fn save(state: &LocalState, game: &GameKey, record: &Record) -> Result<(), StateError> {
    match serde_json::to_string(record) {
        Ok(text) => state.set_setting(&key(game), &text),
        Err(_) => Ok(()),
    }
}

/// Parcours, second regard et propositions tournent sur des fils différents : chaque mise à jour relit la mémoire du jeu
/// sous ce verrou, sinon une partie notée entre-temps serait écrasée.
static RECORDS: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn locked() -> std::sync::MutexGuard<'static, ()> {
    RECORDS.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Un dossier ou l'un de ses parents remplacé par un lien depuis le parcours : il mènerait ailleurs.
fn moved(c: &Candidate) -> bool {
    !c.real.as_os_str().is_empty() && fs::canonicalize(&c.folder).ok().as_ref() != Some(&c.real)
}

fn records(state: &LocalState) -> Result<BTreeMap<GameKey, Record>, StateError> {
    Ok(state
        .settings_with_prefix(KEY_PREFIX)?
        .into_iter()
        .filter_map(|(name, text)| {
            let game = name.strip_prefix(KEY_PREFIX)?.parse().ok()?;
            Some((game, serde_json::from_str(&text).ok()?))
        })
        .collect())
}

fn millis(at: SystemTime) -> i64 {
    at.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
}

fn from_millis(ms: i64) -> SystemTime {
    SystemTime::UNIX_EPOCH + Duration::from_millis(u64::try_from(ms).unwrap_or(0))
}

fn has_saves(game: &DetectedGame) -> bool {
    game.files
        .iter()
        .any(|f| game.classes.class(&f.logical) == FileClass::Save)
}

/// Jeux concernés : installés, sans sauvegarde trouvée (ou trop de fichiers), jamais un jeu ajouté à la main.
pub fn eligible(game: &DetectedGame) -> bool {
    game.installed
        && game.source != GameSource::Manual
        && !game.key_collision
        && game.shared.chosen.is_empty()
        && (game.truncated || !has_saves(game))
}

/// Vrai si la prochaine partie de ce jeu sera observée : c'est la seule promesse que l'interface peut faire. Un jeu
/// lancé hors de Steam demande une sonde qui voit les processus, ce qu'offrent Linux et Windows seulement.
pub fn watched(host: &Host, game: &DetectedGame) -> bool {
    eligible(game) && (launched_by_steam(game) || SEES_PROCESSES && !ProcessHints::of(game, host).is_empty())
}

const SEES_PROCESSES: bool = cfg!(any(target_os = "linux", windows));

/// Une nouvelle partie annule le second regard : elle écrira forcément dans les dossiers à revoir.
pub fn started(state: &LocalState, game: &GameKey) -> Result<(), StateError> {
    let _lock = locked();
    let mut record = load(state, game)?;
    if record.look_at_ms.take().is_some() {
        save(state, game, &record)?;
    }
    Ok(())
}

struct Root {
    dir: PathBuf,
    /// Dossier personnel de l'environnement : les chemins exclus s'y comparent.
    profile: PathBuf,
    depth: usize,
    home: bool,
}

/// Un jeu sous Proton n'écrit que dans son prefix et son dossier : le dossier personnel de Linux n'est pas lu.
fn roots(host: &Host, game: &DetectedGame) -> (Vec<Root>, Vec<PathBuf>) {
    let mut roots: Vec<Root> = Vec::new();
    let mut skipped: Vec<PathBuf> = Vec::new();
    let proton = game.proton_prefix.is_some();
    for env in game.environments(host) {
        if let Some(steam) = env.root_dir(&RootToken::Root) {
            skipped.push(steam.to_path_buf());
        }
        if proton && env.kind() == EnvKind::LinuxNative {
            continue;
        }
        let profile = env
            .root_dir(&RootToken::Home)
            .map(Path::to_path_buf)
            .unwrap_or_default();
        for token in [
            RootToken::WinAppData,
            RootToken::WinLocalAppData,
            RootToken::WinLocalAppDataLow,
            RootToken::WinDocuments,
            RootToken::XdgData,
            RootToken::XdgConfig,
            RootToken::Base,
            RootToken::Home,
        ] {
            let Some(dir) = env.existing_root_dir(&token) else {
                continue;
            };
            let home = token == RootToken::Home;
            let broad = token == RootToken::Base && too_broad(dir, host);
            if broad || roots.iter().any(|r| r.dir == dir) {
                continue;
            }
            roots.push(Root {
                dir: dir.to_path_buf(),
                profile: profile.clone(),
                depth: if home { 3 } else { usize::MAX },
                home,
            });
        }
        // Sans racine logique à eux, « Saved Games » et les Documents de Linux seraient lus par `Home`, borné à trois
        // niveaux.
        if env.kind() == EnvKind::LinuxNative {
            let documents = profile.join("Documents");
            if fs::symlink_metadata(&documents).is_ok_and(|m| m.is_dir()) && !roots.iter().any(|r| r.dir == documents) {
                roots.push(Root {
                    dir: documents,
                    profile: profile.clone(),
                    depth: usize::MAX,
                    home: false,
                });
            }
        }
        let saved = profile.join("Saved Games");
        if env.kind() != EnvKind::LinuxNative
            && fs::symlink_metadata(&saved).is_ok_and(|m| m.is_dir())
            && !roots.iter().any(|r| r.dir == saved)
        {
            roots.push(Root {
                dir: saved,
                profile: profile.clone(),
                depth: usize::MAX,
                home: false,
            });
        }
    }
    let first = |r: &Root| {
        let name = r
            .dir
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        match () {
            () if Some(r.dir.as_path()) == game.install_dir.as_deref() => 0,
            () if name == "saved games" => 1,
            () if name == "locallow" => 2,
            () if name == "documents" => 3,
            () => 4,
        }
    };
    roots.sort_by_key(first);
    (roots, skipped)
}

fn noise_name(name: &str, is_dir: bool, top: bool) -> bool {
    if is_dir && top && OTHER_PROGRAMS.contains(&name.to_lowercase().as_str()) {
        return true;
    }
    classes::is_junk_name(name, is_dir) || is_dir && heuristic::excluded_name(name)
}

#[derive(Default)]
struct Walk {
    entries: usize,
    in_root: usize,
    root_cut: bool,
    cut: bool,
    dirs: BTreeMap<PathBuf, Seen>,
}

#[derive(Default)]
struct Seen {
    files: usize,
    created: usize,
    newest: i64,
    saves: usize,
    /// Écrits après la fermeture du jeu.
    late: usize,
}

struct Window {
    start: i64,
    end: i64,
    now: i64,
}

struct Bounds<'a> {
    skip: &'a [PathBuf],
    limits: &'a WalkLimits,
    deadline: Instant,
}

fn walk_dir(walk: &mut Walk, root: &Root, dir: &Path, depth: usize, window: &Window, bounds: &Bounds<'_>) {
    if walk.root_cut {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        walk.entries += 1;
        walk.in_root += 1;
        if walk.in_root > bounds.limits.entries || walk.entries.is_multiple_of(256) && Instant::now() >= bounds.deadline
        {
            walk.root_cut = true;
            walk.cut = true;
            return;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        let path = entry.path();
        // Un nom illisible ne s'écrirait pas dans la mémoire du jeu, qui serait perdue avec lui.
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if kind.is_dir() {
            if depth + 1 >= bounds.limits.depth.min(root.depth)
                || noise_name(&name, true, depth == 0)
                || root.home && dir == root.dir && HOME_SKIPPED.contains(&name.as_str())
                || bounds.skip.iter().any(|s| s == &path)
                || excluded_path(root, &path)
            {
                continue;
            }
            walk_dir(walk, root, &path, depth + 1, window, bounds);
            continue;
        }
        if !kind.is_file() || noise_name(&name, false, depth == 0) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let modified = meta.modified().map_or(0, millis);
        // Daté dans le futur : horloge décalée ou fichier venu d'ailleurs, il ne prouve rien.
        if modified < window.start || modified > window.now {
            continue;
        }
        let seen = walk.dirs.entry(dir.to_path_buf()).or_default();
        if modified > window.end + CLOSE_GRACE_MS {
            seen.late += 1;
            continue;
        }
        seen.files += 1;
        if !classes::is_device_local_name(&name) {
            seen.saves += 1;
        }
        if meta.created().is_ok_and(|born| millis(born) >= window.start) {
            seen.created += 1;
        }
        seen.newest = seen.newest.max(modified);
    }
}

fn excluded_path(root: &Root, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(&root.profile) else {
        return false;
    };
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let parts: Vec<&str> = parts.iter().map(String::as_str).collect();
    heuristic::excluded(&parts)
}

/// Numéros d'emplacement, profils, identifiants : le dossier qui les contient recevra aussi les prochaines parties.
fn slot_like(name: &str) -> bool {
    let lower = name.to_lowercase();
    let digits = lower.chars().filter(char::is_ascii_digit).count();
    let letters: String = lower.chars().filter(char::is_ascii_alphabetic).collect();
    let hex = lower.len() >= 8 && digits > 0 && lower.chars().all(|c| c.is_ascii_hexdigit() || c == '-');
    const KNOWN: &[&str] = &[
        "slot",
        "save",
        "saves",
        "savegame",
        "profile",
        "user",
        "player",
        "game",
        "file",
        "autosave",
        "quicksave",
        "manual",
        "backup",
        "sav",
        "s",
        "p",
        "u",
    ];
    digits > 0 && (letters.is_empty() || KNOWN.contains(&letters.as_str())) || hex
}

/// Noms d'un dossier qui reçoit toutes les parties : au-dessous, profils et emplacements changent d'une partie à l'autre.
const SAVE_DIRS: &[&str] = &[
    "saves",
    "save",
    "savegames",
    "savegame",
    "savedgames",
    "savedata",
    "savefiles",
    "sav",
];

fn proposal(dir: &Path, root: &Path) -> PathBuf {
    let rel = dir.strip_prefix(root).unwrap_or(dir);
    let names: Vec<String> = rel
        .components()
        .map(|c| normalized(&c.as_os_str().to_string_lossy()))
        .collect();
    if let Some(index) = names.iter().rposition(|n| SAVE_DIRS.contains(&n.as_str())) {
        return root.join(rel.components().take(index + 1).collect::<PathBuf>());
    }
    let mut folder = dir.to_path_buf();
    while folder
        .file_name()
        .is_some_and(|name| slot_like(&name.to_string_lossy()))
        && folder
            .parent()
            .is_some_and(|parent| parent != root && parent.starts_with(root))
    {
        folder.pop();
    }
    folder
}

fn normalized(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

/// Noms de dossiers d'installation qui ne disent rien du jeu.
const GENERIC_DIRS: &[&str] = &[
    "bin",
    "bin32",
    "bin64",
    "binaries",
    "win32",
    "win64",
    "x86",
    "x64",
    "amd64",
    "game",
    "games",
    "release",
    "debug",
    "build",
    "builds",
    "app",
    "data",
    "client",
    "launcher",
    "program",
    "programs",
    "windows",
    "linux",
    "common",
    "files",
    "install",
    "shipping",
    "retail",
    "pc",
    "standalone",
    "default",
    "main",
];

/// Noms qui désignent le jeu. Le dossier d'installation compte s'il n'est pas générique ; jamais pour un raccourci,
/// dont le dossier est celui de l'exécutable, souvent sans rapport avec le jeu.
fn game_names(game: &DetectedGame) -> Vec<String> {
    let mut names: Vec<String> = vec![normalized(&game.name)];
    names.extend(game.manifest_titles.iter().map(|t| normalized(t)));
    if game.source != GameSource::NonSteam
        && let Some(dir) = game.install_dir.as_deref().and_then(Path::file_name)
    {
        let dir = normalized(&dir.to_string_lossy());
        if !GENERIC_DIRS.contains(&dir.as_str()) {
            names.push(dir);
        }
    }
    // Un titre réduit à des chiffres (« 2024 ») ne désigne rien.
    names.retain(|n| n.chars().count() >= 3 && !n.chars().all(|c| c.is_ascii_digit()));
    names
}

fn parts_under(folder: &Path, root: &Path) -> Vec<String> {
    folder
        .strip_prefix(root)
        .unwrap_or(folder)
        .components()
        .map(|c| normalized(&c.as_os_str().to_string_lossy()))
        .collect()
}

/// 2 : un composant porte nettement le nom du jeu ; 1 : il le contient en partie ; 0 : rien.
fn name_score(game: &DetectedGame, folder: &Path, root: &Path) -> u8 {
    let names = game_names(game);
    let parts: Vec<String> = parts_under(folder, root).into_iter().filter(|c| c.len() >= 3).collect();
    if parts.iter().any(|p| names.contains(p)) {
        2
    } else if parts.iter().any(|p| {
        names
            .iter()
            .any(|n| p.len() >= 4 && n.contains(p.as_str()) || n.len() >= 4 && p.contains(n.as_str()))
    }) {
        1
    } else {
        0
    }
}

/// Le dossier au nom du jeu qui contient `folder` : il recevra réglages et parties.
fn named_folder(game: &DetectedGame, folder: &Path, root: &Path) -> Option<PathBuf> {
    let names = game_names(game);
    // Le plus bas : un éditeur peut porter le nom de son jeu, et contenir ses autres jeux.
    let index = parts_under(folder, root).iter().rposition(|p| names.contains(p))?;
    let rel = folder.strip_prefix(root).ok()?;
    Some(root.join(rel.components().take(index + 1).collect::<PathBuf>()))
}

/// Lecture seule, liens jamais suivis, bornée en profondeur, en entrées et en temps : à lancer hors de la boucle.
pub fn walk(
    state: &LocalState,
    host: &Host,
    game: &DetectedGame,
    started: SystemTime,
    ended: SystemTime,
    now: SystemTime,
    limits: WalkLimits,
) -> Walked {
    let clock = Instant::now();
    let (roots, mut skip) = roots(host, game);
    skip.push(state.dir().to_path_buf());
    skip.extend(game.foreign_prefixes.iter().cloned());
    let window = Window {
        start: millis(started),
        end: millis(ended),
        now: millis(now),
    };
    let mut walk = Walk::default();
    let deadline = clock + limits.time;
    for root in &roots {
        if Instant::now() >= deadline {
            walk.cut = true;
            break;
        }
        walk.in_root = 0;
        walk.root_cut = false;
        let nested: Vec<PathBuf> = roots
            .iter()
            .filter(|other| other.dir != root.dir && other.dir.starts_with(&root.dir))
            .map(|other| other.dir.clone())
            .chain(skip.iter().cloned())
            .collect();
        let bounds = Bounds {
            skip: &nested,
            limits: &limits,
            deadline,
        };
        walk_dir(&mut walk, root, &root.dir, 0, &window, &bounds);
    }
    let base = game.install_dir.as_deref();
    let mut found: BTreeMap<PathBuf, Candidate> = BTreeMap::new();
    for (dir, seen) in walk.dirs {
        let Some(root) = roots
            .iter()
            .filter(|r| dir.starts_with(&r.dir))
            .max_by_key(|r| r.dir.components().count())
        else {
            continue;
        };
        let folder = proposal(&dir, &root.dir);
        if folder == root.dir || Some(folder.as_path()) == base {
            continue;
        }
        let entry = found.entry(folder.clone()).or_insert_with(|| Candidate {
            name: name_score(game, &folder, &root.dir),
            real: fs::canonicalize(&folder).unwrap_or_default(),
            folder,
            parts: 1,
            ..Candidate::default()
        });
        entry.files += seen.files;
        entry.saves += seen.saves;
        entry.created += seen.created;
        entry.modified_ms = entry.modified_ms.max(seen.newest);
        if seen.late > 0 {
            entry.status = Status::Noise;
            entry.reason = Some("encore modifié après la fermeture du jeu".into());
        }
    }
    found.retain(|_, c| c.files > 0);
    Walked {
        candidates: found.into_values().collect(),
        stats: WalkStats {
            entries: walk.entries,
            millis: u64::try_from(clock.elapsed().as_millis()).unwrap_or(u64::MAX),
            cut: walk.cut,
        },
    }
}

fn rank(c: &Candidate) -> impl Ord + use<> {
    (
        std::cmp::Reverse(c.name),
        std::cmp::Reverse(c.created > 0),
        std::cmp::Reverse(c.parts),
        std::cmp::Reverse(c.modified_ms),
    )
}

/// Note la partie ; le second regard aura lieu `SECOND_LOOK` après sa fin.
pub fn record_part(state: &LocalState, game: &GameKey, walked: Walked, ended: SystemTime) -> Result<(), StateError> {
    let _lock = locked();
    let mut record = load(state, game)?;
    record.parts = record.parts.saturating_add(1);
    record.last_end_ms = Some(millis(ended));
    record.look_at_ms = Some(millis(ended + SECOND_LOOK));
    record.walk = Some(walked.stats);
    for new in walked.candidates {
        match record.candidates.iter_mut().find(|c| c.folder == new.folder) {
            Some(old) if old.status == Status::Noise && old.lasting => {}
            Some(old) => {
                old.parts = old.parts.saturating_add(1);
                old.files = new.files;
                old.saves = new.saves;
                old.real = new.real;
                old.lasting = false;
                old.created = old.created.max(new.created);
                old.modified_ms = new.modified_ms;
                old.status = new.status;
                old.reason = new.reason;
            }
            None => record.candidates.push(new),
        }
    }
    record.note = (!record.candidates.iter().any(|c| c.status != Status::Noise))
        .then(|| "aucun dossier modifié pendant la partie".to_owned());
    trim(&mut record);
    save(state, game, &record)
}

fn trim(record: &mut Record) {
    record.candidates.sort_by_key(|c| (c.status == Status::Noise, rank(c)));
    record.candidates.truncate(MAX_CANDIDATES);
}

/// Mêmes exclusions que le parcours : un journal écrit après la fermeture ne condamne pas le dossier. `None` : disparu.
fn newest_in(folder: &Path, now: i64) -> Option<i64> {
    if !fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir()) {
        return None;
    }
    let mut newest = i64::MIN;
    let mut stack = vec![(folder.to_path_buf(), 0)];
    let mut seen = 0;
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > 5_000 {
                return Some(newest);
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().into_owned();
            if kind.is_dir() && depth < 4 && !noise_name(&name, true, false) {
                stack.push((entry.path(), depth + 1));
            } else if kind.is_file() && !noise_name(&name, false, false) {
                let modified = entry.metadata().and_then(|m| m.modified()).map_or(0, millis);
                if modified <= now {
                    newest = newest.max(modified);
                }
            }
        }
    }
    Some(newest)
}

fn root_of<'a>(roots: &'a [Root], folder: &Path) -> Option<&'a Root> {
    roots
        .iter()
        .filter(|r| folder.starts_with(&r.dir))
        .max_by_key(|r| r.dir.components().count())
}

fn common(a: &Path, b: &Path) -> PathBuf {
    a.components()
        .zip(b.components())
        .take_while(|(x, y)| x == y)
        .map(|(x, _)| x)
        .collect()
}

/// Réglages et parties d'un même jeu donnent souvent deux dossiers : un seul est proposé. Au nom du jeu s'il y en a
/// un ; sinon le dossier commun le plus bas, jamais une racine, ni tout le dossier d'installation, ni un dossier que
/// `chosen::check` refuse (celui d'un éditeur qui contient d'autres jeux). Dans le dossier d'installation, des dossiers
/// frères restent séparés.
fn group(state: &LocalState, host: &Host, games: &[DetectedGame], game: &DetectedGame, record: &mut Record) {
    let (roots, _) = roots(host, game);
    let base = game.install_dir.as_deref();
    let ok = |folder: &Path| chosen::check(state, host, games, game, folder).is_ok();
    for c in record.candidates.iter_mut().filter(|c| c.status == Status::Kept) {
        if let Some(root) = root_of(&roots, &c.folder)
            && let Some(named) = named_folder(game, &c.folder, &root.dir)
            && named != c.folder
            && named != root.dir
            && Some(named.as_path()) != base
            && ok(&named)
        {
            c.real = fs::canonicalize(&named).unwrap_or_default();
            c.folder = named;
            c.name = 2;
        }
    }
    loop {
        let kept: Vec<usize> = (0..record.candidates.len())
            .filter(|&i| record.candidates[i].status == Status::Kept)
            .collect();
        let mut merge = None;
        'pairs: for (x, &i) in kept.iter().enumerate() {
            for &j in &kept[x + 1..] {
                let (a, b) = (&record.candidates[i].folder, &record.candidates[j].folder);
                let Some(root) = root_of(&roots, a) else {
                    continue;
                };
                if root_of(&roots, b).map(|r| &r.dir) != Some(&root.dir) {
                    continue;
                }
                let target = if b.starts_with(a) {
                    a.clone()
                } else if a.starts_with(b) {
                    b.clone()
                } else if Some(root.dir.as_path()) == base {
                    continue;
                } else {
                    common(a, b)
                };
                if target == root.dir || !target.starts_with(&root.dir) || Some(target.as_path()) == base {
                    continue;
                }
                if a != b && !ok(&target) {
                    continue;
                }
                merge = Some((i, j, target, root.dir.clone()));
                break 'pairs;
            }
        }
        let Some((i, j, target, root)) = merge else {
            break;
        };
        let other = record.candidates.remove(j);
        let c = &mut record.candidates[i];
        c.files += other.files;
        c.saves += other.saves;
        c.created += other.created;
        c.modified_ms = c.modified_ms.max(other.modified_ms);
        c.parts = c.parts.max(other.parts);
        c.name = name_score(game, &target, &root);
        c.real = fs::canonicalize(&target).unwrap_or_default();
        c.folder = target;
    }
}

fn withdrawn(state: &LocalState, game: &GameKey, pattern: &str) -> Result<bool, StateError> {
    let Some(parsed) = Pattern::parse(pattern) else {
        return Ok(false);
    };
    Ok(state
        .shared_of(game)?
        .withdrawn
        .iter()
        .filter_map(|text| Pattern::parse(text))
        // Un motif refusé peut ne nommer que des fichiers (`/*.sav`) : c'est son dossier qui compte.
        .map(|old| old.folder(false).unwrap_or(old))
        .any(|old| old.covers(&parsed) || parsed.covers(&old)))
}

/// Second regard sur les parties finies depuis `SECOND_LOOK` ; rend les jeux à annoncer (`WatchEvent::Suggested`).
pub fn second_look(
    state: &LocalState,
    host: &Host,
    games: &[DetectedGame],
    running: &dyn Fn(&DetectedGame) -> bool,
    now: SystemTime,
) -> Result<Vec<(GameKey, String)>, StateError> {
    let now_ms = millis(now);
    let due: Vec<GameKey> = records(state)?
        .into_iter()
        .filter(|(_, r)| r.look_at_ms.is_some_and(|at| at <= now_ms))
        .map(|(k, _)| k)
        .collect();
    let mut announce = Vec::new();
    for game_key in due {
        let Some(game) = games.iter().find(|g| g.key == game_key && g.installed) else {
            continue;
        };
        if running(game) {
            continue;
        }
        let _lock = locked();
        let mut all = records(state)?;
        let mut record = all.remove(&game_key).unwrap_or_default();
        if !record.look_at_ms.is_some_and(|at| at <= now_ms) {
            continue;
        }
        record.look_at_ms = None;
        let ended = record.last_end_ms.unwrap_or(0) + CLOSE_GRACE_MS;
        for c in record.candidates.iter_mut().filter(|c| c.status == Status::Waiting) {
            if moved(c) {
                c.status = Status::Noise;
                c.reason = Some("remplacé par un lien".into());
                continue;
            }
            match newest_in(&c.folder, now_ms) {
                None => {
                    c.status = Status::Noise;
                    c.reason = Some("disparu".into());
                }
                Some(newest) if newest > c.modified_ms.max(ended) => {
                    c.status = Status::Noise;
                    c.reason = Some("encore modifié après la fermeture du jeu".into());
                }
                Some(_) => {
                    c.status = Status::Kept;
                    c.reason = None;
                }
            }
        }
        group(state, host, games, game, &mut record);
        // Le même dossier relevé pour deux jeux n'appartient à aucun ; un dossier parent ne condamne pas ses enfants.
        // Un même jeu sous deux clés (Steam et raccourci) n'est pas « un autre jeu ».
        let same_game = |key: &GameKey| {
            games
                .iter()
                .find(|g| g.key == *key)
                .is_some_and(|g| normalized(&g.name) == normalized(&game.name))
        };
        for (other_key, other) in all.iter_mut().filter(|(k, _)| **k != game_key && !same_game(k)) {
            let mut touched = false;
            for c in record.candidates.iter_mut().filter(|c| c.status != Status::Noise) {
                for o in other.candidates.iter_mut().filter(|o| o.folder == c.folder) {
                    c.status = Status::Noise;
                    c.lasting = true;
                    c.reason = Some("aussi modifié pendant la partie d'un autre jeu".into());
                    if !(o.status == Status::Noise && o.lasting) {
                        o.status = Status::Noise;
                        o.lasting = true;
                        o.reason.clone_from(&c.reason);
                        touched = true;
                    }
                }
            }
            if touched {
                save(state, other_key, other)?;
            }
        }
        let mut any = false;
        for c in record.candidates.iter_mut().filter(|c| c.status == Status::Kept) {
            match chosen::check(state, host, games, game, &c.folder) {
                Ok(found) if withdrawn(state, &game_key, &found.pattern)? => {
                    c.status = Status::Noise;
                    c.lasting = true;
                    c.reason = Some("retiré par vous".into());
                }
                Ok(_) => {
                    c.reason = None;
                    any |= c.saves > 0;
                }
                // Pas définitif : `suggestions` revérifie, le dossier revient quand la cause disparaît.
                Err(error) => c.reason = Some(error.to_string()),
            }
        }
        record.note = (!any).then(|| "aucun dossier retenu au second regard".to_owned());
        trim(&mut record);
        if any && !record.announced {
            record.announced = true;
            announce.push((game_key.clone(), game.name.clone()));
        }
        save(state, &game_key, &record)?;
    }
    Ok(announce)
}

/// Trois au plus, les meilleurs d'abord ; vide si le jeu a déjà des sauvegardes ou un emplacement à confirmer.
/// Aucun parcours : seuls les dossiers déjà retenus sont relus.
pub fn suggestions(
    state: &LocalState,
    host: &Host,
    games: &[DetectedGame],
    game: &DetectedGame,
) -> Result<Vec<Suggestion>, StateError> {
    if !eligible(game) || game.needs_confirmation() || !game.shared.to_confirm.is_empty() {
        return Ok(Vec::new());
    }
    let _lock = locked();
    let mut record = load(state, &game.key)?;
    record.candidates.sort_by_key(|c| (c.status != Status::Kept, rank(c)));
    let before = record.clone();
    let mut found = Vec::new();
    // Un refus est noté en mémoire pour le tableau de bord, sans être définitif : la vérification suivante le relève.
    for c in record
        .candidates
        .iter_mut()
        .filter(|c| c.status == Status::Kept && c.saves > 0)
    {
        if found.len() >= MAX_SUGGESTIONS {
            break;
        }
        if moved(c) {
            c.reason = Some("remplacé par un lien".into());
            continue;
        }
        let checked = match chosen::check(state, host, games, game, &c.folder) {
            Ok(checked) => checked,
            Err(error) => {
                c.reason = Some(error.to_string());
                continue;
            }
        };
        if withdrawn(state, &game.key, &checked.pattern)? {
            c.status = Status::Noise;
            c.lasting = true;
            c.reason = Some("retiré par vous".into());
            continue;
        }
        c.reason = None;
        // Le même dossier relevé sous deux écritures : la première ligne, la mieux classée, suffit.
        if found.iter().any(|s: &Suggestion| s.folder == checked.folder) {
            continue;
        }
        found.push(Suggestion {
            folder: checked.folder,
            pattern: checked.pattern,
            files: c.files,
            modified: from_millis(c.modified_ms),
        });
    }
    if record != before {
        save(state, &game.key, &record)?;
    }
    Ok(found)
}

/// Pour le tableau de bord : mémoire seule, aucun accès aux dossiers. `suggestions` fait la vérification complète.
pub fn has_suggestions(state: &LocalState, game: &DetectedGame) -> bool {
    if !eligible(game) || game.needs_confirmation() || !game.shared.to_confirm.is_empty() {
        return false;
    }
    load(state, &game.key).is_ok_and(|record| record.candidates.iter().any(usable))
}

/// Une partie a été observée jusqu'au second regard, sans rien à proposer.
pub fn found_nothing(state: &LocalState, game: &DetectedGame) -> bool {
    eligible(game)
        && load(state, &game.key).is_ok_and(|record| {
            record.parts > 0 && record.look_at_ms.is_none() && !record.candidates.iter().any(usable)
        })
}

fn usable(c: &Candidate) -> bool {
    c.status == Status::Kept && c.saves > 0 && c.reason.is_none()
}

const ABSENT_FOR: Duration = Duration::from_secs(30 * 86_400);

/// Saves trouvées entre-temps : la mémoire du jeu n'a plus d'objet. Un jeu absent n'est oublié qu'après `ABSENT_FOR` :
/// une carte SD ou un disque externe revient souvent.
pub fn forget_settled(state: &LocalState, games: &[DetectedGame], now: SystemTime) -> Result<(), StateError> {
    let _lock = locked();
    for (game, mut record) in records(state)? {
        match games.iter().find(|g| g.key == game && g.installed) {
            Some(current) if !eligible(current) => state.remove_setting(&key(&game))?,
            Some(_) if record.absent_since_ms.is_some() => {
                record.absent_since_ms = None;
                save(state, &game, &record)?;
            }
            Some(_) => {}
            None => match record.absent_since_ms {
                Some(since) if since + millis(SystemTime::UNIX_EPOCH + ABSENT_FOR) <= millis(now) => {
                    state.remove_setting(&key(&game))?;
                }
                Some(_) => {}
                None => {
                    record.absent_since_ms = Some(millis(now));
                    save(state, &game, &record)?;
                }
            },
        }
    }
    Ok(())
}

/// Une ligne par jeu concerné, pour le diagnostic.
pub fn describe(state: &LocalState, game: &DetectedGame) -> Option<String> {
    let record = load(state, &game.key).ok()?;
    if !eligible(game) {
        return None;
    }
    if record.parts == 0 {
        return Some(format!("« {} » : aucune partie observée", game.name));
    }
    let mut parts = vec![format!("{} partie(s) observée(s)", record.parts)];
    if let Some(walk) = &record.walk {
        parts.push(format!(
            "dernier parcours {} entrées en {} ms{}",
            walk.entries,
            walk.millis,
            if walk.cut { ", interrompu" } else { "" }
        ));
    }
    if record.look_at_ms.is_some() {
        parts.push("second regard en attente".into());
    }
    let shown: Vec<String> = record
        .candidates
        .iter()
        .map(|c| {
            let status = match c.status {
                Status::Kept if c.saves == 0 => "réglages de l'appareil seulement".to_owned(),
                Status::Kept => c
                    .reason
                    .as_ref()
                    .map_or_else(|| "proposé".to_owned(), |r| format!("refusé pour l'instant : {r}")),
                Status::Waiting => "à revoir".to_owned(),
                Status::Noise | Status::Unknown => c.reason.clone().unwrap_or_else(|| "écarté".into()),
            };
            format!("{} ({} fichier(s), {status})", c.folder.display(), c.files)
        })
        .collect();
    if !shown.is_empty() {
        parts.push(shown.join(" ; "));
    }
    if let Some(note) = &record.note {
        parts.push(note.clone());
    }
    Some(format!("« {} » : {}", game.name, parts.join(", ")))
}

/// Un résultat par jeu, dans l'ordre ; `None` si la sonde échoue.
pub type RunningAmong<'a> = dyn FnMut(&[ProcessHints]) -> Option<Vec<bool>> + 'a;

/// Jeux lancés hors de Steam, suivis seulement s'ils sont concernés : ouverture et fermeture vues par la sonde.
#[derive(Debug, Default)]
pub struct OutsideSteam {
    open: BTreeMap<GameKey, SystemTime>,
}

impl OutsideSteam {
    /// Rend les jeux ouverts et les parties finies (jeu, début). Un seul appel à la sonde pour tous les jeux.
    pub fn poll(
        &mut self,
        host: &Host,
        games: &[DetectedGame],
        running_among: &mut RunningAmong<'_>,
        now: SystemTime,
    ) -> (Vec<GameKey>, Vec<(GameKey, SystemTime)>) {
        let followed: Vec<(&GameKey, ProcessHints)> = games
            .iter()
            .filter(|g| !launched_by_steam(g) && eligible(g))
            .map(|g| (&g.key, ProcessHints::of(g, host)))
            .filter(|(_, hints)| !hints.is_empty())
            .collect();
        let keys: BTreeSet<&GameKey> = followed.iter().map(|(key, _)| *key).collect();
        self.open.retain(|key, _| keys.contains(key));
        let (mut opened, mut ended) = (Vec::new(), Vec::new());
        if followed.is_empty() {
            return (opened, ended);
        }
        let hints: Vec<ProcessHints> = followed.iter().map(|(_, h)| h.clone()).collect();
        let Some(running) = running_among(&hints).filter(|r| r.len() == hints.len()) else {
            return (opened, ended);
        };
        for ((key, _), open) in followed.into_iter().zip(running) {
            match (open, self.open.contains_key(key)) {
                (true, false) => {
                    self.open.insert(key.clone(), now);
                    opened.push(key.clone());
                }
                (false, true) => {
                    if let Some(start) = self.open.remove(key) {
                        ended.push((key.clone(), start));
                    }
                }
                _ => {}
            }
        }
        (opened, ended)
    }

    pub fn is_open(&self, game: &GameKey) -> bool {
        self.open.contains_key(game)
    }

    pub fn open_games(&self) -> BTreeSet<GameKey> {
        self.open.keys().cloned().collect()
    }
}

#[cfg(test)]
mod tests;
