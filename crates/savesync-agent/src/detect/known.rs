use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use savesync_core::{GameKey, LogicalPath, RootToken, UnixMillis};
use serde::{Deserialize, Serialize};

use super::glob::{self, Collector};
use super::shared::{SharedInput, Unfollowed};
use super::{
    Confidence, DetectedGame, FileClass, FileSet, GameSource, SaveLocation, ScanOptions, ScanReport, ScanWarning, scan,
};
use crate::engine::watch::too_broad;
use crate::state::LocalState;

pub const SCAN_LOG_FILE: &str = "scan.log";
/// Une mise à jour du jeu peut vider ses dossiers un instant : la disparition n'est signalée qu'au second scan.
pub const MISSING_AFTER_SCANS: u32 = 2;
const SEEN_REFRESH_MS: i64 = 3600 * 1000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Presence {
    #[serde(default)]
    pub last_seen_ms: Option<i64>,
    #[serde(default)]
    pub empty_scans: u32,
    #[serde(default)]
    pub notified: bool,
    #[serde(default)]
    pub hidden: bool,
}

impl Presence {
    /// Installé, suivi ici (une base ou des saves déjà vues), et plus aucun fichier `Save` depuis deux scans.
    pub fn missing(&self, game: &DetectedGame, based: bool) -> bool {
        game.installed
            && game.source != super::GameSource::Manual
            && !game.key_collision
            && !game.truncated
            && !has_saves(game)
            && !game.shared.released
            && (based || self.last_seen_ms.is_some())
            && self.empty_scans >= MISSING_AFTER_SCANS
    }

    fn after(&self, game: &DetectedGame, based: bool, at: UnixMillis) -> Self {
        if has_saves(game) {
            let fresh = self
                .last_seen_ms
                .is_some_and(|seen| (0..SEEN_REFRESH_MS).contains(&(at.0 - seen)));
            return Self {
                last_seen_ms: if fresh { self.last_seen_ms } else { Some(at.0) },
                ..Self::default()
            };
        }
        let mut next = self.clone();
        if based || self.last_seen_ms.is_some() {
            next.empty_scans = (self.empty_scans + 1).min(MISSING_AFTER_SCANS);
        }
        next
    }
}

pub fn has_saves(game: &DetectedGame) -> bool {
    game.files
        .iter()
        .any(|f| game.classes.class(&f.logical) == FileClass::Save)
}
/// Au-delà, les motifs les plus anciens sont oubliés.
const MAX_PATTERNS: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KnownSource {
    Manifest,
    SteamCloud,
    Base,
    /// Confirmé par l'utilisateur sur cet appareil.
    User,
    #[serde(other)]
    Unknown,
}

/// Motif logique (`<winAppData>/Geoplanetical/saves/*.gsav`) d'un emplacement où ce jeu a eu des saves ici.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownLocation {
    pub pattern: String,
    pub source: KnownSource,
    pub at_ms: i64,
}

fn exact(logical: &str) -> Option<String> {
    let (dir, name) = logical.rsplit_once('/')?;
    let mut parts = dir.split('/');
    let mut out = parts.next()?.to_owned();
    for part in parts {
        out.push('/');
        out.push_str(&glob::escape(part));
    }
    Some(format!("{out}/{}", glob::escape(name)))
}

/// Motifs tirés de la dernière version connue ici : seulement les noms exacts de ses saves.
pub fn from_entries<'a>(paths: impl IntoIterator<Item = &'a LogicalPath>, at: UnixMillis) -> Vec<KnownLocation> {
    let classes = super::FileClasses::default();
    paths
        .into_iter()
        .filter(|p| classes.class(p) == FileClass::Save)
        .filter_map(|p| exact(p.as_str()))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .take(MAX_PATTERNS)
        .map(|pattern| KnownLocation {
            pattern,
            source: KnownSource::Base,
            at_ms: at.0,
        })
        .collect()
}

/// Un motif sans nom fixe directement sous une racine (`<base>/*`) ou sous un dossier trop large ramasserait tout.
fn too_wide(pattern: &str, env: &super::Environment, host: &super::Host) -> bool {
    let Some((root, parts)) = split(pattern) else {
        return true;
    };
    let fixed: Vec<&String> = parts.iter().take_while(|p| glob::literal_name(p).is_some()).collect();
    if fixed.len() == parts.len() || parts.last().is_some_and(|last| glob::has_literal(last)) {
        return false;
    }
    if fixed.is_empty() {
        return true;
    }
    let Some(mut dir) = env.root_dir(&root).map(Path::to_path_buf) else {
        return true;
    };
    dir.extend(fixed.iter().map(|p| glob::literal_name(p).unwrap_or_default()));
    too_broad(&dir, host) || env.is_shared_root(&dir)
}

pub(crate) fn from_game(game: &DetectedGame, options: &ScanOptions<'_>, at: UnixMillis) -> Vec<KnownLocation> {
    let envs = game.environments(&options.host);
    let mut out: BTreeMap<String, KnownSource> = BTreeMap::new();
    for file in game
        .files
        .iter()
        .filter(|f| game.classes.class(&f.logical) == FileClass::Save)
    {
        let source = match file.origin {
            Confidence::Manifest => KnownSource::Manifest,
            Confidence::SteamCloud => KnownSource::SteamCloud,
            _ => continue,
        };
        let Some(env) = envs.iter().find(|e| e.kind() == file.env) else {
            continue;
        };
        let pattern = game
            .classes
            .rule_for(&file.logical)
            .filter(|rule| !too_wide(rule, env, &options.host))
            .or_else(|| exact(file.logical.as_str()));
        if let Some(pattern) = pattern {
            out.entry(pattern).or_insert(source);
        }
    }
    out.into_iter()
        .map(|(pattern, source)| KnownLocation {
            pattern,
            source,
            at_ms: at.0,
        })
        .collect()
}

/// Les anciens motifs restent : un jeu qui déplace ses saves ne doit pas les faire disparaître.
fn merged(old: &[KnownLocation], new: Vec<KnownLocation>) -> Option<Vec<KnownLocation>> {
    let fresh: Vec<KnownLocation> = new
        .into_iter()
        .filter(|n| !old.iter().any(|o| o.pattern == n.pattern))
        .collect();
    if fresh.is_empty() {
        return None;
    }
    let (user, old): (Vec<KnownLocation>, Vec<KnownLocation>) =
        old.iter().cloned().partition(|k| k.source == KnownSource::User);
    let mut all: Vec<KnownLocation> = user.into_iter().chain(fresh).chain(old).collect();
    all.truncate(MAX_PATTERNS);
    Some(all)
}

fn split(pattern: &str) -> Option<(RootToken, Vec<String>)> {
    let (token, after) = pattern.strip_prefix('<')?.split_once('>')?;
    let root = RootToken::from_name(token).ok()?;
    let parts: Vec<String> = after.split('/').filter(|p| !p.is_empty()).map(str::to_owned).collect();
    if parts.is_empty()
        || parts
            .iter()
            .any(|p| p.contains(['<', '>']) || p.trim_end_matches(['.', ' ']).is_empty())
    {
        return None;
    }
    Some((root, parts))
}

fn resolve(pattern: &str, env: &super::Environment) -> Option<(PathBuf, Vec<String>)> {
    let (root, parts) = split(pattern)?;
    Some((env.existing_root_dir(&root)?.to_path_buf(), parts))
}

fn location(pattern: &str, env: &super::Environment) -> Option<SaveLocation> {
    let (token, after) = pattern.strip_prefix('<')?.split_once('>')?;
    let root = RootToken::from_name(token).ok()?;
    Some(SaveLocation {
        root: env.root_dir(&root)?.to_path_buf(),
        pattern: after.split('/').filter(|p| !p.is_empty()).map(str::to_owned).collect(),
        case_insensitive: env.kind().case_insensitive(),
    })
}

/// Un fichier déjà suivi sous ce nom exact le reste, même si son extension est celle d'un programme.
fn exact_name_known(known: &[KnownLocation], logical: &LogicalPath) -> bool {
    exact(logical.as_str()).is_some_and(|text| known.iter().any(|k| k.pattern.eq_ignore_ascii_case(&text)))
}

/// Un jeu qui a une base ici est toujours cherché aussi là où il avait ses saves.
pub(super) fn apply(report: &mut ScanReport, options: &ScanOptions<'_>, notes: &mut Vec<String>) {
    for game in &mut report.games {
        if !options.based.contains(&game.key) || game.key_collision || has_saves(game) {
            continue;
        }
        let Some(known) = options.known.get(&game.key) else {
            continue;
        };
        let envs = game.environments(&options.host);
        let mut set = FileSet {
            files: BTreeMap::new(),
            truncated: false,
            skipped: false,
        };
        let rules_read = !game.incomplete;
        for env in &envs {
            for entry in known.iter().filter(|k| k.source != KnownSource::User) {
                let Some((root, parts)) = resolve(&entry.pattern, env) else {
                    continue;
                };
                if too_wide(&entry.pattern, env, &options.host) {
                    continue;
                }
                let room = options
                    .max_files_per_game
                    .saturating_sub(game.files.len() + set.files.len());
                let mut collector = Collector::new(room);
                for path in glob::expand(&root, &parts, env.kind().case_insensitive(), &mut collector) {
                    if path.is_file() {
                        glob::collect_files(&path, &|_, _| true, &mut collector);
                    }
                }
                set.add(collector, env, Confidence::Remembered, &game.key, &mut report.warnings);
                if let Some(location) = location(&entry.pattern, env)
                    && !game.save_locations.contains(&location)
                {
                    game.save_locations.push(location);
                }
            }
        }
        game.incomplete |= set.skipped;
        let mut added = 0;
        for (logical, file) in set.files {
            if game.files.iter().any(|f| f.logical == logical)
                || game.classes.class(&logical) == FileClass::Junk
                || !exact_name_known(known, &logical) && crate::restore::is_program_name(logical.file_name())
            {
                continue;
            }
            added += 1;
            game.files.push(file);
        }
        if added > 0 {
            game.files.sort_by(|a, b| a.logical.cmp(&b.logical));
            if game.confidence == Confidence::Unknown {
                game.confidence = Confidence::Remembered;
            }
            notes.push(format!(
                "« {} » : {added} fichier(s) trouvé(s) par emplacement mémorisé",
                game.name
            ));
            if rules_read {
                report
                    .warnings
                    .push(ScanWarning::RulesChanged { game: game.key.clone() });
            }
        }
    }
}

/// Réglage Steam Cloud du compte illisible (fichier en cours d'écriture, absent) : le classement lu la dernière fois
/// tient, au lieu de basculer à chaque scan.
pub fn keep_cloud_class(games: &mut [DetectedGame], state: &LocalState, write: bool) {
    for game in games.iter_mut().filter(|g| g.source == GameSource::Steam) {
        let key = format!("detect.steam_cloud.{}", game.key);
        if game.cloud.setting_unknown {
            if let Ok(Some(before)) = state.setting(&key) {
                game.steam_cloud = before == "1";
                if game.steam_cloud {
                    game.cloud.doubt = false;
                }
                game.cloud.reasons.push_str(" ; classement précédent gardé");
            }
        } else if write {
            let now = if game.steam_cloud { "1" } else { "0" };
            if state.setting(&key).ok().flatten().as_deref() != Some(now) {
                let _ = state.set_setting(&key, now);
            }
        }
    }
}

/// Scan complet pour l'app : emplacements mémorisés, règles Steam Cloud gardées, journal du scan.
pub fn scan_remembering(mut options: ScanOptions<'_>, state: &LocalState) -> ScanReport {
    let at = UnixMillis::now();
    let mut seed_notes = Vec::new();
    if let Err(error) = state.seed_known_locations() {
        seed_notes.push(format!("emplacements mémorisés non amorcés : {error}"));
    }
    options.known = state.known_locations().unwrap_or_default();
    options.based = state.head_keys().unwrap_or_default();
    options.shared = shared_inputs(state);
    if options.data_dir.is_none() {
        options.data_dir = Some(state.dir().to_path_buf());
    }
    if options.compat_dir.is_none() {
        options.compat_dir = std::env::var_os("STEAM_COMPAT_DATA_PATH")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from);
    }
    let mut report = scan(&options);
    keep_cloud_class(&mut report.games, state, true);
    for game in &mut report.games {
        note_shared(game, &options, state);
    }
    let presences = state.presences().unwrap_or_default();
    let mut gone = Vec::new();
    for key in options.known.keys().chain(presences.keys()) {
        if !options.based.contains(key) && !report.games.iter().any(|g| g.key == *key && g.installed) {
            gone.push(key.clone());
        }
    }
    gone.sort();
    gone.dedup();
    let _ = super::observed::forget_settled(state, &report.games, std::time::SystemTime::now());
    if !gone.is_empty() {
        let _ = state.forget_known_locations(&gone);
        let _ = state.forget_presence(&gone);
    }
    for game in report.games.iter().filter(|g| g.installed && !g.key_collision) {
        let old = presences.get(&game.key).cloned().unwrap_or_default();
        let new = old.after(game, options.based.contains(&game.key), at);
        if new != old {
            let _ = state.set_presence(&game.key, &new);
        }
    }
    // Relu : un dossier a pu être choisi ou retiré pendant le scan.
    let current = state.known_locations().unwrap_or_default();
    for game in &report.games {
        let new = from_game(game, &options, at);
        let old = current.get(&game.key).map(Vec::as_slice).unwrap_or_default();
        if let Some(all) = merged(old, new)
            && let Err(error) = state.set_known_locations(&game.key, &all)
        {
            report
                .notes
                .push(format!("« {} » : emplacements non mémorisés : {error}", game.name));
        }
    }
    report.notes.extend(seed_notes);
    record(state.dir(), &report);
    report
}

/// La dernière version connue ne sert que si un emplacement a déjà manqué ici.
pub(crate) fn shared_inputs(state: &LocalState) -> BTreeMap<GameKey, SharedInput> {
    let shared = state.shared_locations().unwrap_or_default();
    shared
        .into_iter()
        .map(|(key, shared)| {
            let base =
                if shared.unfollowed == Unfollowed::default() && shared.withdrawn.is_empty() && !shared.only_chosen {
                    Vec::new()
                } else {
                    state.head(&key).ok().flatten().map(|b| b.entries).unwrap_or_default()
                };
            (key, SharedInput { state: shared, base })
        })
        .collect()
}

fn note_shared(game: &mut DetectedGame, options: &ScanOptions<'_>, state: &LocalState) {
    let nothing = SharedInput::default();
    let before = options.shared.get(&game.key).unwrap_or(&nothing);
    game.settle(&before.base, |file| {
        crate::restore::plan::hash_with_cache(state, &file.path).ok().flatten()
    });
    let unfollowed = game.classes.unfollowed();
    let fresh: Vec<String> = game
        .followed()
        .filter(|text| !before.state.followed.contains(text))
        .collect();
    if unfollowed != before.state.unfollowed || !fresh.is_empty() {
        let _ = state.update_shared(&game.key, |shared| {
            // Emplacements reçus pendant ce scan : il ne les a pas vus.
            let meanwhile = std::mem::take(&mut shared.unfollowed);
            shared.recheck |= !unfollowed.joining.is_empty() && meanwhile.joining.is_empty();
            shared.unfollowed = unfollowed;
            let missed: Vec<String> = meanwhile
                .patterns
                .into_iter()
                .filter(|text| !before.state.unfollowed.patterns.contains(text))
                .filter(|text| !shared.unfollowed.patterns.contains(text))
                .collect();
            if !missed.is_empty() {
                shared.unfollowed.patterns.extend(missed);
                shared.unfollowed.except.extend(meanwhile.except);
                shared.unfollowed.here.extend(meanwhile.here);
            }
            let withdrawn = &shared.withdrawn;
            shared
                .followed
                .extend(fresh.into_iter().filter(|text| !withdrawn.contains(text)));
        });
    }
}

struct Previous {
    fingerprint: u64,
    counts: HashMap<GameKey, usize>,
}

static PREVIOUS: Mutex<Option<HashMap<PathBuf, Previous>>> = Mutex::new(None);

/// Écrit seulement ce qui a changé depuis le scan précédent : le scan tourne souvent.
pub fn record(dir: &Path, report: &ScanReport) {
    use std::hash::{Hash, Hasher};

    let mut lines: Vec<String> = report.warnings.iter().map(ScanWarning::describe).collect();
    lines.extend(report.notes.iter().cloned());
    lines.sort();
    lines.dedup();
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    lines.hash(&mut hasher);
    let fingerprint = hasher.finish();
    let counts: HashMap<GameKey, usize> = report.games.iter().map(|g| (g.key.clone(), g.files.len())).collect();
    let mut previous = PREVIOUS.lock().unwrap_or_else(PoisonError::into_inner);
    let previous = previous.get_or_insert_with(HashMap::new);
    let log = crate::launch::Log::named(dir, SCAN_LOG_FILE);
    let before = previous.get(dir);
    if let Some(before) = before {
        for game in &report.games {
            if let Some(&was) = before.counts.get(&game.key)
                && was > 0
                && game.files.is_empty()
            {
                log.write(&format!(
                    "« {} » ({}) : nombre de fichiers passé de {was} à 0",
                    game.name, game.key
                ));
            }
        }
    }
    if before.is_none_or(|b| b.fingerprint != fingerprint) && !(before.is_none() && lines.is_empty()) {
        if lines.is_empty() {
            log.write("plus aucun avertissement");
        }
        for line in lines.iter().take(200) {
            log.write(line);
        }
    }
    previous.insert(dir.to_path_buf(), Previous { fingerprint, counts });
}

#[cfg(test)]
mod tests {
    use savesync_core::snapshot::Entry;
    use savesync_core::{Sha256, SnapshotId};

    use super::*;
    use crate::detect::Host;
    use crate::detect::fixtures::{SteamTree, write_files};
    use crate::state::KnownHead;

    fn entry(path: &str) -> Entry {
        Entry {
            path: LogicalPath::parse(path).unwrap(),
            sha256: Sha256::digest(path.as_bytes()),
            size: 1,
            mtime_ms: UnixMillis(1_800_000_000_000),
        }
    }

    /// Geoplanetical synchronisé par une version précédente, puis plus aucune règle Steam Cloud lisible.
    #[test]
    fn a_synchronized_game_stays_found_and_its_loss_is_written_down() {
        let tmp = tempfile::tempdir().unwrap();
        let state = LocalState::open(&tmp.path().join("donnees")).unwrap();
        let key: GameKey = "steam:940230".parse().unwrap();
        state
            .set_head(
                &key,
                &KnownHead {
                    snapshot_id: SnapshotId::generate(),
                    seq: 15,
                    entries: vec![entry("<winAppData>/Geoplanetical/saves/France.gsav")],
                    updated_at_ms: UnixMillis(1),
                },
            )
            .unwrap();
        let win = SteamTree::windows(&tmp.path().join("pc"));
        win.game(940_230, "Geoplanetical", None);
        write_files(&win.root, &[("appcache/appinfo.vdf", b"pas un appinfo")]);
        let dirs = win.windows_dirs();
        let save = dirs.roaming_app_data.join("Geoplanetical/saves/France.gsav");
        write_files(&dirs.roaming_app_data, &[("Geoplanetical/saves/France.gsav", b"f")]);
        let options = || {
            let mut options = ScanOptions::new(Host::Windows(dirs.clone()));
            options.steam_roots = Some(vec![win.root.clone()]);
            options.launchers = Some(Default::default());
            options
        };

        let report = scan_remembering(options(), &state);
        let game = report.game(&key).unwrap();
        assert_eq!(game.files.len(), 1, "emplacement amorcé depuis la base");
        assert!(game.incomplete);
        assert!(
            !game.steam_cloud && !game.cloud.doubt,
            "appinfo illisible avec une base : ni retenue ni étiquette"
        );
        assert!(state.known_locations().unwrap().contains_key(&key));
        let log = std::fs::read_to_string(state.dir().join(SCAN_LOG_FILE)).unwrap();
        assert!(log.contains("appinfo.vdf"), "{log}");
        assert!(log.contains("emplacement mémorisé"), "{log}");

        let size = std::fs::metadata(state.dir().join(SCAN_LOG_FILE)).unwrap().len();
        scan_remembering(options(), &state);
        assert_eq!(
            std::fs::metadata(state.dir().join(SCAN_LOG_FILE)).unwrap().len(),
            size,
            "rien de neuf, rien d'écrit"
        );

        std::fs::remove_file(&save).unwrap();
        let report = scan_remembering(options(), &state);
        assert!(report.game(&key).unwrap().files.is_empty());
        let log = std::fs::read_to_string(state.dir().join(SCAN_LOG_FILE)).unwrap();
        assert!(log.contains("nombre de fichiers passé de 1 à 0"), "{log}");
    }
}
