//! Emplacements de saves partagés entre appareils : ce que cet appareil publie, vérifie et suit.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use savesync_core::api::GameSummary;
use savesync_core::ids::DeviceId;
use savesync_core::save_location::{
    GENERIC_DIRS, LocationSource, MAX_SAVE_LOCATIONS, NewSaveLocation, SaveLocation as Received, SaveLocationKind,
    SavePattern, is_sensitive_path, normalize_component,
};
use savesync_core::snapshot::{Entry, sort_entries};
use savesync_core::{GameKey, LogicalPath, RootToken, Sha256};
use serde::{Deserialize, Serialize};

use super::chosen::{ChosenError, ensure_free, ensure_unowned};
use super::classes::{Pattern, Sharing};
use super::glob::{self, Collector, Progress};
use super::host::real_path;
use super::{
    Confidence, DetectedGame, Environment, FileClass, FileClasses, FileSet, GameSource, Host, KnownLocation,
    KnownSource, SaveFile, SaveLocation, ScanOptions, ScanReport, ScanWarning,
};
use crate::engine::watch::too_broad;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SharedState {
    pub received: Vec<Received>,
    /// Suivis ici au moins une fois : le restent si la liste du serveur les perd.
    pub followed: BTreeSet<String>,
    pub published: BTreeSet<String>,
    /// Empreinte de la dernière demande refusée : la même n'est pas renvoyée.
    pub refused: Option<String>,
    pub unfollowed: Unfollowed,
    /// Emplacement confirmé ici : une vérification du jeu doit suivre, même si rien n'a bougé sur le serveur.
    pub recheck: bool,
    /// Dossiers choisis puis retirés ici : ni suivis, ni proposés à nouveau.
    pub withdrawn: BTreeSet<String>,
    /// Déductions refusées ici, au motif exact : leurs voisins du même dossier restent suivis et proposés.
    pub declined: BTreeSet<String>,
    /// Choisis pour un jeu où la détection trouvait trop de fichiers : ils la remplacent, tant qu'il en reste un.
    pub only_chosen: bool,
}

/// Ce que le dernier scan ne suivait pas : des fichiers de la version connue peuvent n'avoir jamais été mis en place.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Unfollowed {
    pub patterns: Vec<String>,
    pub except: Vec<String>,
    pub here: BTreeSet<String>,
    pub joining: BTreeSet<String>,
    /// Seuls emplacements suivis alors, sans aucune règle.
    pub only: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default)]
pub struct SharedInput {
    pub state: SharedState,
    pub base: Vec<Entry>,
}

/// Résultat du scan pour un jeu.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SharedScan {
    pub to_confirm: Vec<ToConfirm>,
    /// Fichiers d'ici dont la version connue a déjà un contenu, jamais comparé.
    pub joining: Vec<SaveFile>,
    /// Motifs confirmés ou choisis par l'utilisateur sur cet appareil.
    pub chosen: Vec<String>,
    /// Choisis ou retirés ici, mais connus de SaveSync sans ce choix : sauvegardés dans tous les cas.
    pub kept: BTreeSet<String>,
    /// Ses seules saves d'ici étaient dans un dossier que l'utilisateur a retiré, ou donné à un jeu ajouté à la main :
    /// leur absence n'est pas une perte.
    pub released: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToConfirm {
    pub pattern: String,
    /// `None` : trouvé par déduction sur cet appareil.
    pub added_by: Option<DeviceId>,
    pub found_here: bool,
}

impl ToConfirm {
    pub fn shown(&self, game: &DetectedGame, host: &Host) -> String {
        shown(&self.pattern, game, host)
    }
}

/// Le dossier d'ici si sa racine y existe, sinon le motif tel quel.
pub fn shown(text: &str, game: &DetectedGame, host: &Host) -> String {
    let here = Pattern::parse(text).and_then(|pattern| {
        let envs = game.environments(host);
        let existing = envs.iter().filter_map(|env| env.root_dir(&pattern.root)).map(|root| {
            let mut path = root.to_path_buf();
            path.extend(text.split('/').skip(1));
            path
        });
        let paths: Vec<PathBuf> = existing.collect();
        paths.iter().find(|path| path.exists()).or(paths.first()).cloned()
    });
    here.map_or_else(|| text.to_owned(), |path| path.display().to_string())
}

struct Before {
    patterns: Vec<(String, Pattern)>,
    except: Vec<Pattern>,
    only: Option<Vec<Pattern>>,
}

impl Before {
    fn new(state: &Unfollowed) -> Self {
        Self {
            patterns: state
                .patterns
                .iter()
                .filter_map(|text| Some((text.clone(), Pattern::parse(text)?)))
                .collect(),
            except: state.except.iter().filter_map(|text| Pattern::parse(text)).collect(),
            only: state
                .only
                .as_ref()
                .map(|texts| texts.iter().filter_map(|text| Pattern::parse(text)).collect()),
        }
    }

    fn unplaced(&self, state: &Unfollowed, path: &LogicalPath) -> bool {
        state.joining.contains(path.as_str())
            || self
                .only
                .as_ref()
                .is_some_and(|only| !only.iter().any(|p| p.matches(path)))
            || self.patterns.iter().any(|(_, p)| p.matches(path))
                && !self.except.iter().any(|p| p.holds(path))
                && !state.here.contains(path.as_str())
    }
}

fn steam_remote(game: &DetectedGame) -> Option<Pattern> {
    let appid = game
        .steam_appid
        .filter(|_| matches!(game.source, GameSource::Steam | GameSource::ProtonPrefix))?;
    Pattern::parse(&format!("<root>/userdata/*/{appid}/remote"))
}

/// Une règle trop large (`<home>`, `<winDocuments>/My Games`) ne garantit rien sur ce qu'un autre appareil propose.
fn vouches(rule: &Pattern, envs: &[Environment], host: &Host) -> bool {
    let fixed: Vec<String> = rule.parts.iter().map_while(|p| glob::literal_name(p)).collect();
    let anchored = rule.root == RootToken::Base && !rule.parts.is_empty()
        || rule
            .parts
            .iter()
            .take_while(|p| *p != "**")
            .filter_map(|p| glob::literal_name(p))
            .any(|name| !GENERIC_DIRS.contains(&normalize_component(&name).as_str()));
    anchored
        && envs.iter().filter_map(|env| env.root_dir(&rule.root)).all(|root| {
            let mut dir = root.to_path_buf();
            dir.extend(&fixed);
            !too_broad(&dir, host) && (rule.root == RootToken::Base || !envs.iter().any(|env| env.is_shared_root(&dir)))
        })
}

fn location(pattern: &Pattern, env: &Environment) -> Option<SaveLocation> {
    Some(SaveLocation {
        root: env.root_dir(&pattern.root)?.to_path_buf(),
        pattern: pattern.parts.clone(),
        case_insensitive: env.kind().case_insensitive(),
    })
}

pub(super) fn refusal(
    pattern: &SavePattern,
    parsed: &Pattern,
    envs: &[Environment],
    host: &Host,
) -> Option<&'static str> {
    if pattern.is_sensitive() {
        return Some("emplacement sensible");
    }
    let wide = envs.iter().filter_map(|env| location(parsed, env)).any(|location| {
        let mut dir = location.root.clone();
        dir.extend(location.pattern.iter().map_while(|p| glob::literal_name(p)));
        too_broad(&dir, host) || location.on_shared_root(envs)
    });
    wide.then_some("emplacement trop large")
}

pub(super) fn apply(report: &mut ScanReport, options: &ScanOptions<'_>, notes: &mut Vec<String>) {
    let ScanReport { games, warnings, .. } = report;
    for game in games
        .iter_mut()
        .filter(|g| g.source != GameSource::Manual && !g.key_collision)
    {
        follow(game, options, warnings, notes);
    }
}

fn follow(
    game: &mut DetectedGame,
    options: &ScanOptions<'_>,
    warnings: &mut Vec<ScanWarning>,
    notes: &mut Vec<String>,
) {
    let nothing = SharedInput::default();
    let input = options.shared.get(&game.key).unwrap_or(&nothing);
    let known = options.known.get(&game.key).map(Vec::as_slice).unwrap_or_default();
    let envs = game.environments(&options.host);
    let cached = known
        .iter()
        .filter(|k| matches!(k.source, KnownSource::Manifest | KnownSource::SteamCloud))
        .filter_map(|k| Pattern::parse(&k.pattern));
    for rule in cached.chain(steam_remote(game)) {
        game.classes.add_saves(rule);
    }
    let only_chosen = input.state.only_chosen && known.iter().any(|k| k.source == KnownSource::User);
    game.shared.kept = kept_anyway(game, input, known, only_chosen, &envs, &options.host);
    if only_chosen {
        game.files.clear();
        game.save_locations.clear();
        game.truncated = false;
        game.incomplete = false;
        game.confidence = Confidence::Unknown;
        game.classes.sharing.only_chosen = true;
    }
    let vouching: Vec<Pattern> = game
        .classes
        .save_rules()
        .iter()
        .filter(|rule| vouches(rule, &envs, &options.host))
        .cloned()
        .collect();

    let left = left_folders(game, input, options, &envs);
    let mut texts: Vec<(&str, Option<&Received>)> = Vec::new();
    let received = input.state.received.iter();
    for (text, from) in received
        .filter(|l| l.kind == SaveLocationKind::Save)
        .map(|l| (l.pattern.as_str(), Some(l)))
        .chain(
            known
                .iter()
                .filter(|k| k.source == KnownSource::User)
                .map(|k| (k.pattern.as_str(), None)),
        )
        .chain(input.state.followed.iter().map(|text| (text.as_str(), None)))
    {
        if !texts.iter().any(|(seen, _)| *seen == text) {
            texts.push((text, from));
        }
    }
    for location in &input.state.received {
        game.classes.sharing.seen.insert(location.pattern.as_str().to_owned());
    }
    for (text, from) in texts {
        let (Ok(pattern), Some(parsed)) = (SavePattern::parse(text), Pattern::parse(text)) else {
            continue;
        };
        if let Some(reason) = refusal(&pattern, &parsed, &envs, &options.host) {
            notes.push(format!("« {} » : emplacement refusé ({reason}) : {text}", game.name));
            continue;
        }
        if !envs.iter().any(|env| env.root_dir(&parsed.root).is_some()) {
            continue;
        }
        let vouched = vouching.iter().any(|rule| rule.covers(&parsed));
        let verified = vouched && !only_chosen;
        let confirmed = known.iter().any(|k| k.source == KnownSource::User && k.pattern == text);
        if !verified && !confirmed {
            if let Some(from) = from {
                if !vouched && !left.iter().any(|p| p.covers(&parsed)) {
                    game.shared.to_confirm.push(ToConfirm {
                        pattern: text.to_owned(),
                        added_by: from.added_by,
                        found_here: false,
                    });
                }
                game.classes.sharing.elsewhere.push(parsed);
            }
            continue;
        }
        let origin = match from.map(|l| l.source) {
            _ if !verified => Confidence::Confirmed,
            Some(LocationSource::SteamCloud) => Confidence::SteamCloud,
            _ => Confidence::Manifest,
        };
        if collect(game, &parsed, origin, &envs, options, warnings, notes) {
            if verified {
                game.classes.sharing.verified.push(parsed);
            } else {
                game.classes.sharing.followed.push(parsed);
            }
        } else {
            notes.push(format!(
                "« {} » : trop de fichiers, emplacement non suivi : {text}",
                game.name
            ));
            game.classes.sharing.elsewhere.push(parsed);
            game.truncated |= only_chosen;
        }
    }
    let (classes, count) = (&game.classes, game.files.len());
    game.files.retain(|f| {
        f.origin == Confidence::Manifest || !left.iter().any(|p| p.matches(&f.logical)) || classes.settled(&f.logical)
    });
    let found = |origin: &Confidence| game.files.iter().any(|f| f.origin == *origin);
    if game.files.len() < count && game.confidence == Confidence::Heuristic && !found(&Confidence::Heuristic) {
        game.confidence = [
            Confidence::Confirmed,
            Confidence::Manifest,
            Confidence::SteamCloud,
            Confidence::SteamRemote,
            Confidence::Remembered,
        ]
        .into_iter()
        .find(found)
        .unwrap_or(Confidence::Unknown);
    }
    game.files.sort_by(|a, b| a.logical.cmp(&b.logical));
    // Les versions déjà envoyées contiennent ces fichiers : leur absence ici ne doit pas passer pour une suppression.
    let released = only_chosen || !left.is_empty();
    for pattern in left {
        let sharing = &mut game.classes.sharing;
        if !sharing.follows(&pattern) && !sharing.elsewhere.contains(&pattern) {
            sharing.elsewhere.push(pattern);
        }
    }

    let before = Before::new(&input.state.unfollowed);
    for (_, pattern) in &before.patterns {
        let sharing = &game.classes.sharing;
        if !sharing.follows(pattern)
            && !sharing.elsewhere.contains(pattern)
            && input.base.iter().any(|e| pattern.matches(&e.path))
        {
            game.classes.sharing.elsewhere.push(pattern.clone());
        }
    }
    let here: BTreeSet<String> = game
        .files
        .iter()
        .filter(|f| game.classes.sharing.elsewhere.iter().any(|p| p.matches(&f.logical)))
        .filter(|f| !game.classes.local_rule_holds(&f.logical))
        .map(|f| f.logical.as_str().to_owned())
        .collect();
    game.classes.sharing.here = here;
    game.shared.chosen = known
        .iter()
        .filter(|k| k.source == KnownSource::User)
        .map(|k| k.pattern.clone())
        .collect();
    game.shared.released = released && !game.classes.has_saves_in(&game.files) && !game.classes.has_saves(&input.base);
    note_exclusions(game, &input.state.received, notes);
    propose_deduced(game);
    let joining: BTreeSet<String> = input
        .base
        .iter()
        .filter(|e| before.unplaced(&input.state.unfollowed, &e.path) && game.classes.class(&e.path) == FileClass::Save)
        .map(|e| e.path.as_str().to_owned())
        .collect();
    if !joining.is_empty() {
        let (held, rest) = std::mem::take(&mut game.files)
            .into_iter()
            .partition(|f| joining.contains(f.logical.as_str()));
        game.files = rest;
        game.shared.joining = held;
        game.classes.sharing.joining = joining;
    }
}

/// À lire avant de suivre les dossiers choisis : ce que la détection trouve sans eux.
fn kept_anyway(
    game: &DetectedGame,
    input: &SharedInput,
    known: &[KnownLocation],
    only_chosen: bool,
    envs: &[Environment],
    host: &Host,
) -> BTreeSet<String> {
    let chosen: Vec<(&str, Pattern)> = known
        .iter()
        .filter(|k| k.source == KnownSource::User)
        .filter_map(|k| Some((k.pattern.as_str(), Pattern::parse(&k.pattern)?)))
        .collect();
    let withdrawn = input.state.withdrawn.iter();
    let withdrawn = withdrawn.filter_map(|text| Some((text.as_str(), Pattern::parse(text)?, false)));
    let declined = input.state.declined.iter();
    let declined = declined.filter_map(|text| Some((text.as_str(), Pattern::parse(text)?, true)));
    let rules = game.classes.save_rules();
    chosen
        .iter()
        .map(|(text, pattern)| (*text, pattern.clone(), false))
        .chain(withdrawn)
        .chain(declined)
        .filter(|(text, pattern, exact)| {
            let mut others = chosen.iter().filter(|(other, _)| other != text).peekable();
            let detected = !game.truncated && (!only_chosen || others.peek().is_none());
            if (detected || only_chosen) && others.any(|(_, other)| other.covers(pattern)) {
                return true;
            }
            let whole = || {
                let shared = input.state.received.iter().any(|l| l.pattern.as_str() == *text);
                rules.iter().any(|rule| {
                    rule.covers(pattern)
                        && (shared && vouches(rule, envs, host) || game.within_own_locations(pattern, envs, host))
                })
            };
            let folder = if *exact {
                pattern.clone()
            } else {
                pattern.folder(false).unwrap_or_else(|| pattern.clone())
            };
            let partly = || {
                game.files.iter().any(|f| {
                    folder.matches(&f.logical)
                        && (f.origin == Confidence::Manifest || game.classes.local_rule_holds(&f.logical))
                })
            };
            detected && (whole() || partly())
        })
        .map(|(text, _, _)| text.to_owned())
        .collect()
}

/// Dossiers que la déduction laisse de côté : retirés par l'utilisateur, ou déjà ceux d'un jeu ajouté à la main.
fn left_folders(
    game: &DetectedGame,
    input: &SharedInput,
    options: &ScanOptions<'_>,
    envs: &[Environment],
) -> Vec<Pattern> {
    let paths = || {
        let base = input.base.iter().map(|e| &e.path);
        game.files.iter().map(|f| &f.logical).chain(base)
    };
    // Une déduction confirmée peut ne nommer que les fichiers vus alors (`*.sav`) : c'est leur dossier qui est retiré.
    let withdrawn = input.state.withdrawn.iter().filter_map(|text| Pattern::parse(text));
    let mut left: Vec<Pattern> = withdrawn
        .map(|pattern| {
            let is_file = paths().any(|p| p.components().count() == pattern.parts.len() && pattern.matches(p));
            pattern.folder(is_file).unwrap_or(pattern)
        })
        .collect();
    left.extend(input.state.declined.iter().filter_map(|text| Pattern::parse(text)));
    if options.custom_games.is_empty() || paths().next().is_none() {
        return left;
    }
    let envs: Vec<Environment> = envs.iter().map(Environment::canonical).collect();
    for custom in &options.custom_games {
        left.extend(folder_pattern(&envs, &custom.folder).filter(|folder| paths().any(|p| folder.matches(p))));
    }
    left
}

/// Refus noté après le scan qui a donné `game` : ses fichiers ne partent pas, et la version garde ceux qu'elle avait.
pub(crate) fn without_declined(game: &DetectedGame, declined: &BTreeSet<String>) -> Option<DetectedGame> {
    let patterns: Vec<Pattern> = declined.iter().filter_map(|text| Pattern::parse(text)).collect();
    let out = |f: &SaveFile| {
        f.origin != Confidence::Manifest
            && !game.classes.settled(&f.logical)
            && patterns.iter().any(|p| p.matches(&f.logical))
    };
    let gone: Vec<&SaveFile> = game
        .files
        .iter()
        .chain(&game.shared.joining)
        .filter(|f| out(f))
        .collect();
    if gone.is_empty() {
        return None;
    }
    let mut fresh = game.clone();
    fresh.files.retain(|f| !out(f));
    fresh.shared.joining.retain(|f| !out(f));
    for file in gone {
        fresh.classes.sharing.here.remove(file.logical.as_str());
    }
    fresh.shared.to_confirm.retain(|c| !declined.contains(&c.pattern));
    for pattern in patterns {
        let sharing = &mut fresh.classes.sharing;
        if !sharing.follows(&pattern) && !sharing.elsewhere.contains(&pattern) {
            sharing.elsewhere.push(pattern);
        }
    }
    Some(fresh)
}

/// Un dossier d'ici, vu par ce jeu ; `envs` : liens suivis. Une racine du jeu n'a pas de motif.
pub(super) fn folder_pattern(envs: &[Environment], folder: &Path) -> Option<Pattern> {
    let logical = envs.iter().find_map(|env| env.to_logical(folder).ok())?;
    let parts: Vec<String> = logical.components().map(glob::escape).collect();
    (*logical.root() != RootToken::Root && !parts.is_empty()).then(|| Pattern {
        root: logical.root().clone(),
        parts,
    })
}

/// Faux si l'emplacement contient trop de fichiers : aucun n'est alors gardé.
fn collect(
    game: &mut DetectedGame,
    pattern: &Pattern,
    origin: Confidence,
    envs: &[Environment],
    options: &ScanOptions<'_>,
    warnings: &mut Vec<ScanWarning>,
    notes: &mut Vec<String>,
) -> bool {
    let mut set = FileSet {
        files: BTreeMap::new(),
        truncated: false,
        skipped: false,
    };
    // Les dossiers `remote` des comptes de cet appareil ont déjà été lus.
    if !game.classes.sharing.only_chosen && steam_remote(game).is_some_and(|remote| remote.covers(pattern)) {
        return true;
    }
    let mut locations = Vec::new();
    for env in envs {
        let Some(location) = location(pattern, env) else {
            continue;
        };
        let already = game
            .save_locations
            .iter()
            .any(|l| l.root == location.root && glob::pattern_covers(&l.pattern, &location.pattern));
        if already {
            continue;
        }
        if let Some(root) = env.existing_root_dir(&pattern.root) {
            let room = options
                .max_files_per_game
                .saturating_sub(game.files.len() + set.files.len());
            let mut collector = Collector::new(room);
            let classes = &game.classes;
            glob::collect_matching(
                root,
                &Progress::new(&pattern.parts, pattern.whole_dir()),
                env.kind().case_insensitive(),
                &|name, is_dir| !classes.prunable(name, is_dir),
                &mut collector,
            );
            set.add(collector, env, origin, &game.key, warnings);
        }
        locations.push(location);
    }
    if set.truncated {
        return false;
    }
    game.incomplete |= set.skipped;
    game.save_locations.extend(locations);
    let mut added = false;
    for (logical, file) in set.files {
        if !pattern.matches(&logical) || game.files.iter().any(|f| f.logical == logical) {
            continue;
        }
        if is_sensitive_path(&logical) && !game.classes.local_rule_holds(&logical) {
            notes.push(format!("« {} » : fichier refusé (sensible) : {logical}", game.name));
            continue;
        }
        added = true;
        game.files.push(file);
    }
    for file in game.files.iter_mut().filter(|f| f.origin == Confidence::Heuristic) {
        if pattern.matches(&file.logical) {
            file.origin = origin;
        }
    }
    let deduced = game.files.iter().any(|f| f.origin == Confidence::Heuristic);
    if added && game.confidence == Confidence::Unknown || !deduced && game.confidence == Confidence::Heuristic {
        game.confidence = origin;
    }
    true
}

/// Ce qui serait suivi si cet emplacement était confirmé ; `None` : trop de fichiers.
pub(super) fn probe(game: &DetectedGame, pattern: &Pattern, host: &Host) -> Option<Vec<SaveFile>> {
    let mut game = game.clone();
    game.files.clear();
    game.save_locations.clear();
    game.classes.sharing = Sharing::default();
    let options = ScanOptions::new(host.clone());
    let envs = game.environments(host);
    let (mut warnings, mut notes) = (Vec::new(), Vec::new());
    collect(
        &mut game,
        pattern,
        Confidence::Confirmed,
        &envs,
        &options,
        &mut warnings,
        &mut notes,
    )
    .then(|| {
        let classes = &game.classes;
        game.files.retain(|f| classes.class(&f.logical) != FileClass::Junk);
        game.files
    })
}

/// Une exclusion venue d'un autre appareil ne s'applique jamais d'office : elle arrêterait sans bruit l'envoi d'une
/// vraie partie.
fn note_exclusions(game: &DetectedGame, received: &[Received], notes: &mut Vec<String>) {
    for location in received
        .iter()
        .filter(|l| matches!(l.kind, SaveLocationKind::Ignore | SaveLocationKind::DeviceLocal))
    {
        let touches_saves = Pattern::parse(location.pattern.as_str()).is_some_and(|pattern| {
            game.files
                .iter()
                .any(|f| pattern.matches(&f.logical) && game.classes.class(&f.logical) == FileClass::Save)
        });
        if touches_saves {
            notes.push(format!(
                "« {} » : exclusion d'un autre appareil non appliquée (elle toucherait des sauvegardes d'ici) : {}",
                game.name, location.pattern
            ));
        }
    }
}

/// Dossiers trouvés par déduction : une fois confirmés, ils servent aussi aux autres appareils.
fn propose_deduced(game: &mut DetectedGame) {
    if game.confidence != Confidence::Heuristic {
        return;
    }
    let files: Vec<&LogicalPath> = game
        .files
        .iter()
        .filter(|f| f.origin == Confidence::Heuristic && game.classes.class(&f.logical) == FileClass::Save)
        .map(|f| &f.logical)
        .collect();
    let (patterns, _) = grouped(game, &files, MAX_SAVE_LOCATIONS);
    let mut found: Vec<ToConfirm> = Vec::new();
    for pattern in patterns {
        let text = pattern.as_str();
        match game.shared.to_confirm.iter_mut().find(|p| p.pattern == text) {
            Some(known) => known.found_here = true,
            None => found.push(ToConfirm {
                pattern: text.to_owned(),
                added_by: None,
                found_here: true,
            }),
        }
    }
    game.shared.to_confirm.extend(found);
}

impl DetectedGame {
    /// Le même jeu une fois ses nouveaux emplacements suivis comme les autres.
    pub(crate) fn joined(&self) -> Self {
        let mut game = self.clone();
        game.classes.sharing.joining.clear();
        game.files.append(&mut game.shared.joining);
        game.files.sort_by(|a, b| a.logical.cmp(&b.logical));
        game
    }

    /// Comme `joined`, mais ce qui n'a jamais été mis en place ici reste la part des autres appareils.
    pub(crate) fn joined_here(&self) -> Self {
        let mut game = self.clone();
        for file in std::mem::take(&mut game.shared.joining) {
            game.classes.sharing.joining.remove(file.logical.as_str());
            game.files.push(file);
        }
        game.files.sort_by(|a, b| a.logical.cmp(&b.logical));
        game
    }

    /// Fichiers déjà identiques à la version connue : rien à mettre en place.
    pub(super) fn settle(&mut self, base: &[Entry], hash: impl Fn(&SaveFile) -> Option<Sha256>) {
        let (same, rest): (Vec<SaveFile>, Vec<SaveFile>) =
            std::mem::take(&mut self.shared.joining).into_iter().partition(|file| {
                base.iter()
                    .find(|e| e.path == file.logical)
                    .is_some_and(|e| hash(file) == Some(e.sha256))
            });
        self.shared.joining = rest;
        for file in same {
            self.classes.sharing.joining.remove(file.logical.as_str());
            self.files.push(file);
        }
        self.files.sort_by(|a, b| a.logical.cmp(&b.logical));
    }

    pub(crate) fn followed(&self) -> impl Iterator<Item = String> + '_ {
        let sharing = &self.classes.sharing;
        sharing.followed.iter().chain(&sharing.verified).map(Pattern::text)
    }

    /// Emplacements arrivés depuis le scan : pas encore cherchés ici, donc ni comparés ni retirés.
    pub(crate) fn learn(&mut self, received: &[Received], host: &Host) -> bool {
        if self.source == GameSource::Manual || !self.classes.sharing.misses(received) {
            return false;
        }
        let envs = self.environments(host);
        for location in received.iter().filter(|l| l.kind == SaveLocationKind::Save) {
            if let Some(pattern) = Pattern::parse(location.pattern.as_str())
                && !self.classes.sharing.follows(&pattern)
                && !location.pattern.is_sensitive()
                && self.within_own_locations(&pattern, &envs, host)
            {
                self.classes.sharing.verified.push(pattern);
            }
        }
        let here: Vec<&LogicalPath> = self.files.iter().map(|f| &f.logical).collect();
        self.classes.learn(received, &here, |root| {
            envs.iter().any(|env| env.root_dir(root).is_some())
        })
    }

    /// Déjà dans un dossier que la détection d'ici suit en entier.
    fn within_own_locations(&self, pattern: &Pattern, envs: &[Environment], host: &Host) -> bool {
        let own: Vec<&SaveLocation> = self
            .save_locations
            .iter()
            .filter(|own| {
                let mut dir = own.root.clone();
                dir.extend(own.pattern.iter().map_while(|p| glob::literal_name(p)));
                !too_broad(&dir, host) && !own.on_shared_root(envs)
            })
            .collect();
        envs.iter().filter_map(|env| env.root_dir(&pattern.root)).any(|root| {
            let mut wanted = root.to_path_buf();
            wanted.extend(&pattern.parts);
            own.iter().any(|own| {
                wanted.strip_prefix(&own.root).is_ok_and(|rest| {
                    let rest: Vec<String> = rest.iter().map(|p| p.to_string_lossy().into_owned()).collect();
                    glob::pattern_covers(&own.pattern, &rest)
                })
            })
        })
    }
}

impl Sharing {
    fn misses(&self, received: &[Received]) -> bool {
        received
            .iter()
            .any(|l| l.kind == SaveLocationKind::Save && !self.seen.contains(l.pattern.as_str()))
    }
}

impl FileClasses {
    pub(crate) fn learn(
        &mut self,
        received: &[Received],
        here: &[&LogicalPath],
        usable: impl Fn(&RootToken) -> bool,
    ) -> bool {
        let mut learned = false;
        for location in received.iter().filter(|l| l.kind == SaveLocationKind::Save) {
            let text = location.pattern.as_str();
            let Some(pattern) = Pattern::parse(text) else {
                continue;
            };
            if location.pattern.is_sensitive()
                || !usable(&pattern.root)
                || !self.sharing.seen.insert(text.to_owned())
                || self.sharing.follows(&pattern)
            {
                continue;
            }
            for path in here.iter().filter(|p| pattern.matches(p)) {
                if self.class(path) != FileClass::Elsewhere && !self.local_rule_holds(path) {
                    self.sharing.here.insert(path.as_str().to_owned());
                }
            }
            self.sharing.elsewhere.push(pattern);
            learned = true;
        }
        learned
    }

    pub(crate) fn unfollowed(&self) -> Unfollowed {
        let texts = |patterns: &[Pattern]| patterns.iter().map(Pattern::text).collect::<Vec<_>>();
        let mut except = Vec::new();
        if !self.sharing.elsewhere.is_empty() {
            except = texts(self.save_rules());
            except.extend(texts(&self.sharing.followed));
        }
        Unfollowed {
            patterns: texts(&self.sharing.elsewhere),
            except,
            here: self.sharing.here.clone(),
            joining: self.sharing.joining.clone(),
            only: self.sharing.only_chosen.then(|| {
                let followed = self.sharing.followed.iter().chain(&self.sharing.verified);
                followed.map(Pattern::text).collect()
            }),
        }
    }

    /// Une version envoyée d'ici garde les fichiers que cet appareil ne suit pas, tels que `from` les a.
    pub(crate) fn carry(&self, entries: &mut Vec<Entry>, own: impl Fn(&Entry) -> bool, from: &[Entry]) {
        entries.retain(|e| self.class(&e.path) != FileClass::Elsewhere || own(e));
        let kept: Vec<Entry> = from
            .iter()
            .filter(|e| self.class(&e.path) == FileClass::Elsewhere)
            .filter(|e| !entries.iter().any(|mine| mine.path == e.path))
            .cloned()
            .collect();
        entries.extend(kept);
        sort_entries(entries);
    }

    pub(crate) fn has_elsewhere(&self, entries: &[Entry]) -> bool {
        entries.iter().any(|e| self.class(&e.path) == FileClass::Elsewhere)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Publication {
    pub add: Vec<NewSaveLocation>,
    /// Emplacements gardés seulement ici, faute de place ou faute d'un motif assez précis.
    pub left_out: usize,
}

impl Publication {
    pub fn fingerprint(&self, received: &[Received]) -> String {
        let mut lines: Vec<&str> = self.add.iter().map(|n| n.pattern.as_str()).collect();
        lines.sort_unstable();
        lines.push("|");
        lines.extend(received.iter().map(|l| l.pattern.as_str()));
        Sha256::digest(lines.join("\n").as_bytes()).to_hex()
    }
}

pub(crate) fn to_publish(game: &DetectedGame, known: &[KnownLocation], state: &SharedState) -> Publication {
    let mut out = Publication::default();
    if game.source == GameSource::Manual || game.key_collision || game.truncated {
        return out;
    }
    let shared: Vec<Pattern> = state
        .received
        .iter()
        .filter(|l| l.kind == SaveLocationKind::Save)
        .filter_map(|l| Pattern::parse(l.pattern.as_str()))
        .collect();
    let free =
        |text: &str| !state.published.contains(text) && !state.received.iter().any(|l| l.pattern.as_str() == text);
    let mut add = |pattern: SavePattern, source: LocationSource| {
        if !out.add.iter().any(|n| n.pattern == pattern) {
            out.add.push(NewSaveLocation {
                pattern,
                kind: SaveLocationKind::Save,
                source,
                confirmed: true,
            });
        }
    };

    // Déjà partagés et suivis ici : cet appareil les confirme aussi, une fois.
    let mut confirmations = 0;
    for location in state.received.iter().filter(|l| l.kind == SaveLocationKind::Save) {
        let text = location.pattern.as_str();
        let followed = game
            .classes
            .sharing
            .followed
            .iter()
            .chain(&game.classes.sharing.verified)
            .any(|p| p.text() == text && game.files.iter().any(|f| p.matches(&f.logical)));
        if followed && !state.published.contains(text) {
            confirmations += 1;
            add(location.pattern.clone(), location.source);
        }
    }
    for entry in known
        .iter()
        .filter(|k| k.source == KnownSource::User && free(&k.pattern))
    {
        if let Ok(pattern) = SavePattern::parse(&entry.pattern)
            && !pattern.is_sensitive()
        {
            add(pattern, LocationSource::User);
        }
    }

    let room = |added: usize| MAX_SAVE_LOCATIONS.saturating_sub(state.received.len() + added - confirmations);
    let mut left_out = 0;
    for (source, origins) in [
        (LocationSource::Manifest, &[Confidence::Manifest][..]),
        (
            LocationSource::SteamCloud,
            &[Confidence::SteamCloud, Confidence::SteamRemote][..],
        ),
    ] {
        let files: Vec<&LogicalPath> = game
            .files
            .iter()
            .filter(|f| origins.contains(&f.origin) && game.classes.class(&f.logical) == FileClass::Save)
            .filter(|f| !matches!(f.logical.root(), RootToken::WinRegistry | RootToken::Other(_)))
            .filter(|f| !shared.iter().any(|p| p.matches(&f.logical)))
            .map(|f| &f.logical)
            .collect();
        let count = out.add.len();
        let (patterns, left) = grouped(game, &files, room(count));
        left_out += left;
        for pattern in patterns.into_iter().filter(|p| free(p.as_str())) {
            if !out.add.iter().any(|n| n.pattern == pattern) {
                out.add.push(NewSaveLocation {
                    pattern,
                    kind: SaveLocationKind::Save,
                    source,
                    confirmed: true,
                });
            }
        }
    }
    if shared.is_empty() && state.published.is_empty() && !game.classes.sharing.only_chosen {
        for entry in known {
            let source = match entry.source {
                KnownSource::Manifest => LocationSource::Manifest,
                KnownSource::SteamCloud => LocationSource::SteamCloud,
                _ => continue,
            };
            let covered = |out: &Publication, pattern: &Pattern| {
                out.add
                    .iter()
                    .filter_map(|n| Pattern::parse(n.pattern.as_str()))
                    .any(|p| p.covers(pattern))
            };
            if let Some(pattern) = Pattern::parse(&entry.pattern)
                && precise(&pattern)
                && let Some(shared) = shareable(&pattern)
                && !covered(&out, &pattern)
                && room(out.add.len()) > 0
            {
                out.add.push(NewSaveLocation {
                    pattern: shared,
                    kind: SaveLocationKind::Save,
                    source,
                    confirmed: true,
                });
            }
        }
    }
    out.left_out = left_out;
    out
}

/// Un nom exact ou une extension écrite, jamais « tout le dossier ».
fn precise(pattern: &Pattern) -> bool {
    pattern.parts.last().is_some_and(|last| {
        glob::literal_name(last).is_some()
            || last
                .rsplit_once('.')
                .is_some_and(|(_, ext)| !ext.is_empty() && glob::literal_name(ext).is_some())
    })
}

pub(super) fn shareable(pattern: &Pattern) -> Option<SavePattern> {
    let parts: Option<Vec<String>> = pattern
        .parts
        .iter()
        .map(|part| {
            if part == "**" {
                Some(part.clone())
            } else {
                glob::without_classes(part)
            }
        })
        .collect();
    SavePattern::parse(&format!("{}/{}", pattern.root, parts?.join("/")))
        .ok()
        .filter(|p| !p.is_sensitive())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Grouping {
    Rule,
    Folder,
    Tree,
}

/// Le regroupement le plus fin qui tient dans la place restante ; le reste n'est suivi qu'ici.
fn grouped(game: &DetectedGame, files: &[&LogicalPath], room: usize) -> (Vec<SavePattern>, usize) {
    let mut best: (BTreeMap<SavePattern, usize>, usize) = Default::default();
    for grouping in [Grouping::Rule, Grouping::Folder, Grouping::Tree] {
        let mut counts: BTreeMap<SavePattern, usize> = BTreeMap::new();
        let mut unshareable = 0;
        for path in files {
            match pattern_for(game, path, grouping) {
                Some(pattern) => *counts.entry(pattern).or_default() += 1,
                None => unshareable += 1,
            }
        }
        let fits = counts.len() <= room;
        best = (counts, unshareable);
        if fits {
            break;
        }
    }
    let (counts, unshareable) = best;
    let mut patterns: Vec<(SavePattern, usize)> = counts.into_iter().collect();
    patterns.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let left = patterns.len().saturating_sub(room) + unshareable;
    patterns.truncate(room);
    (patterns.into_iter().map(|(pattern, _)| pattern).collect(), left)
}

fn pattern_for(game: &DetectedGame, path: &LogicalPath, grouping: Grouping) -> Option<SavePattern> {
    let names: Vec<String> = path.components().map(glob::escape).collect();
    let (name, dirs) = names.split_last()?;
    let last = match path.file_name().rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() => format!("*.{}", glob::escape(ext)),
        _ => name.clone(),
    };
    let of = |parts: Vec<String>| Pattern {
        root: path.root().clone(),
        parts,
    };
    let mut candidates = Vec::new();
    for rule in game.classes.save_rules().iter().filter(|r| r.root == *path.root()) {
        let components: Vec<&str> = path.components().collect();
        if grouping == Grouping::Rule && precise(rule) && glob::matches_path(&rule.parts, false, &components) {
            candidates.push(rule.clone());
        }
        // Une règle de dossier : ses jokers (compte Steam) remplacent les noms propres à cet appareil.
        let depth = rule.parts.len();
        if depth < names.len()
            && glob::matches_path(&rule.parts, false, &components[..depth])
            && !rule.parts.iter().any(|p| p == "**")
        {
            let mut parts = rule.parts.clone();
            if grouping == Grouping::Tree {
                parts.push("**".into());
            } else {
                parts.extend(dirs[depth..].iter().cloned());
            }
            parts.push(last.clone());
            candidates.push(of(parts));
        }
    }
    let actual = |last: String| of(dirs.iter().cloned().chain([last]).collect());
    candidates.push(actual(last));
    candidates.push(actual(name.clone()));
    candidates
        .iter()
        .filter_map(shareable)
        .find(|shared| Pattern::parse(shared.as_str()).is_some_and(|p| p.matches(path)))
}

/// Geste de l'utilisateur sur cet appareil ; seul un emplacement proposé pour ce jeu peut l'être, avec les mêmes refus
/// qu'un dossier choisi à la main.
pub fn confirm(
    state: &crate::state::LocalState,
    host: &Host,
    games: &[DetectedGame],
    game: &DetectedGame,
    pattern: &str,
) -> Result<bool, ChosenError> {
    if !game.shared.to_confirm.iter().any(|p| p.pattern == pattern) {
        return Ok(false);
    }
    let Some(parsed) = Pattern::parse(pattern) else {
        return Ok(false);
    };
    if let Some(folder) = parsed.folder(false) {
        for env in game.environments(host) {
            let Some(root) = env.root_dir(&parsed.root) else {
                continue;
            };
            let mut dir = root.to_path_buf();
            dir.extend(folder.parts.iter().filter_map(|part| glob::literal_name(part)));
            if let Ok(mut dir) = real_path(&dir) {
                // `Studio/*.sav` ne touche pas aux sous-dossiers de `Studio` : seul un de ses fichiers est comparé.
                dir.extend(direct_file(&parsed, &folder));
                ensure_free(state, host, games, Some(&game.key), &dir)?;
            }
        }
    }
    let files = probe(game, &parsed, host).ok_or(ChosenError::TooManyFiles)?;
    let files: BTreeSet<PathBuf> = files.into_iter().map(|f| f.path).collect();
    ensure_unowned(games, |g| {
        g.key != game.key && g.files.iter().any(|f| files.contains(&f.path))
    })?;
    state.update_shared(&game.key, |shared| shared.only_chosen |= game.truncated)?;
    remember_choice(state, &game.key, pattern)?;
    state.update_shared(&game.key, |shared| shared.recheck = true)?;
    Ok(true)
}

/// Un nom que le motif désigne, quand il ne désigne que des fichiers posés directement dans ce dossier.
fn direct_file(pattern: &Pattern, folder: &Pattern) -> Option<String> {
    let last = pattern
        .parts
        .last()
        .filter(|_| pattern.parts.len() == folder.parts.len() + 1)?;
    (!last.contains("**") && !last.contains('[')).then(|| last.replace(['*', '?'], "x"))
}

pub(super) fn remember_choice(
    state: &crate::state::LocalState,
    game: &GameKey,
    pattern: &str,
) -> Result<(), crate::state::StateError> {
    let mut known = state.known_locations()?.remove(game).unwrap_or_default();
    if known
        .iter()
        .any(|k| k.source == KnownSource::User && k.pattern == pattern)
    {
        return Ok(());
    }
    known.retain(|k| k.pattern != pattern);
    known.insert(
        0,
        KnownLocation {
            pattern: pattern.to_owned(),
            source: KnownSource::User,
            at_ms: savesync_core::UnixMillis::now().0,
        },
    );
    state.set_known_locations(game, &known)
}

/// Clés sous lesquelles un jeu du serveur peut être suivi ici.
pub(crate) fn keys_of(summary: &GameSummary) -> impl Iterator<Item = &GameKey> {
    std::iter::once(&summary.key).chain(&summary.aliases)
}

/// Un lien sous la racine mènerait ailleurs que l'emplacement accepté.
pub(crate) fn link_below(pattern_root: &Path, target: &Path) -> Option<PathBuf> {
    let mut current = pattern_root.to_path_buf();
    for part in target.strip_prefix(pattern_root).ok()?.components() {
        current.push(part);
        match std::fs::symlink_metadata(&current) {
            Ok(meta) if meta.file_type().is_symlink() => return Some(current),
            Ok(_) => {}
            Err(_) => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests;
