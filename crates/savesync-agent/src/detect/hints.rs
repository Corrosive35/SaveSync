//! Indices laissés par un jeu que le manifeste ne connaît pas, dans ses fichiers ou chez son lanceur. Rien n'est écrit,
//! et ce qui est trouvé reste une déduction, à confirmer.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use savesync_core::save_location::is_sensitive_path;
use savesync_core::{GameKey, RootToken};

use super::chosen::{follows, has_files_in, locate};
use super::classes::Pattern;
use super::glob::{self, Collector, escape};
use super::host::real_path;
use super::launchers::SaveDir;
use super::shared::{refusal, shareable};
use super::steam::SteamInstall;
use super::steam_cloud::CloudRules;
use super::{
    Confidence, DetectedGame, FileClass, FileSet, GameContext, GameSource, Host, Manifest, ManifestGame, SaveFile,
    ScanOptions, ScanReport, build_game, heuristic, shortcut_folder,
};
use crate::engine::watch::too_broad;

mod engines;
mod packed;
#[cfg(test)]
mod tests;

/// Dossier possible des saves : ses composants sont des motifs.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place {
    label: String,
    root: RootToken,
    parts: Vec<String>,
    /// Un motif qui désigne plusieurs dossiers n'en désigne aucun.
    single: bool,
}

impl Place {
    fn new(root: RootToken, parts: Vec<String>) -> Self {
        Self {
            label: String::new(),
            root,
            parts,
            single: false,
        }
    }

    fn single(self) -> Self {
        Self { single: true, ..self }
    }
}

fn eligible(game: &DetectedGame) -> bool {
    game.installed
        && !game.key_collision
        && !game.registry_ignored
        && !matches!(game.source, GameSource::Manual | GameSource::ProtonPrefix)
        && matches!(game.confidence, Confidence::Unknown | Confidence::Heuristic)
}

struct Found {
    index: usize,
    label: String,
    files: Vec<SaveFile>,
    incomplete: bool,
}

pub(super) fn apply(report: &mut ScanReport, options: &ScanOptions<'_>, saves: &BTreeMap<GameKey, Vec<SaveDir>>) {
    let Some(manifest) = options.manifest else {
        return;
    };
    let mut notes: BTreeMap<usize, Vec<String>> = BTreeMap::new();
    let mut places: Vec<(usize, Place)> = Vec::new();
    let mut apps: Vec<(usize, u32)> = Vec::new();
    for (index, game) in report.games.iter().enumerate().filter(|(_, game)| eligible(game)) {
        let notes = notes.entry(index).or_default();
        for dir in std::iter::once(&game.key)
            .chain(&game.aliases)
            .filter_map(|key| saves.get(key))
            .flatten()
        {
            match launcher_place(game, &options.host, dir) {
                Ok(place) => places.push((index, place)),
                Err(reason) => notes.push(format!("dossier noté par le lanceur : {reason}")),
            }
        }
        let shortcut = game.source == GameSource::NonSteam;
        let Some(base) = game.install_dir.as_deref().filter(|dir| dir.is_absolute()) else {
            notes.push("dossier du jeu inconnu".into());
            continue;
        };
        if too_broad(base, &options.host) || shortcut && !shortcut_folder(base, &options.host) {
            notes.push("dossier du jeu commun à d'autres programmes, non lu".into());
            continue;
        }
        let clues = engines::read(base, shortcut);
        if clues.steam_app.is_none() && clues.places.is_empty() && clues.notes.is_empty() {
            notes.push("aucun moteur de jeu reconnu".into());
        }
        notes.extend(clues.notes);
        places.extend(clues.places.into_iter().map(|place| (index, place)));
        apps.extend(
            clues
                .steam_app
                .filter(|_| game.source != GameSource::Steam)
                .map(|appid| (index, appid)),
        );
    }

    let none = SteamInstall::none();
    let cloud = steam_rules(report, manifest, &apps);
    let mut found: Vec<Found> = Vec::new();
    for (index, appid) in apps {
        let label = format!("steam_appid.txt ({appid})");
        let game = &report.games[index];
        let install = report
            .steam_installs
            .iter()
            .find(|install| install.root == game.steam_root)
            .unwrap_or(&none);
        let rules: Vec<&ManifestGame> = match manifest.by_steam_id(appid) {
            known if known.iter().any(|g| !g.files.is_empty()) => known,
            _ => cloud.sure_rules(appid).into_iter().collect(),
        };
        let files = by_steam_app(game, install, appid, &rules, options);
        keep(report, options, index, label, files, &mut found, &mut notes);
    }
    for (index, place) in places {
        let files = in_place(&report.games[index], &place, options);
        let pattern = format!("{}/{}", place.root, place.parts.join("/"));
        let label = format!("{} : {pattern}", place.label);
        keep(report, options, index, label, files, &mut found, &mut notes);
    }

    drop_shared(&report.games, &options.based, &mut found, &mut notes);
    for Found {
        index,
        label,
        files,
        incomplete,
    } in found
    {
        let game = &mut report.games[index];
        notes
            .entry(index)
            .or_default()
            .push(format!("{label} : utilisé, {} fichier(s)", files.len()));
        for file in files {
            if !game.files.iter().any(|f| f.logical == file.logical) {
                game.files.push(file);
            }
        }
        game.files.sort_by(|a, b| a.logical.cmp(&b.logical));
        game.incomplete |= incomplete;
        if game.confidence == Confidence::Unknown {
            game.confidence = Confidence::Heuristic;
        }
    }
    for (index, notes) in notes {
        let key = report.games[index].key.clone();
        report.hints.entry(key).or_default().extend(notes);
    }
}

/// Les règles Steam Cloud des numéros que le manifeste ne connaît pas.
fn steam_rules(report: &ScanReport, manifest: &Manifest, apps: &[(usize, u32)]) -> CloudRules {
    let unknown: BTreeSet<u32> = apps
        .iter()
        .map(|(_, appid)| *appid)
        .filter(|appid| manifest.by_steam_id(*appid).iter().all(|g| g.files.is_empty()))
        .collect();
    match report.steam_installs.first() {
        Some(install) if !unknown.is_empty() => {
            CloudRules::load(install, unknown, None, true, &mut Vec::new(), &mut Vec::new())
        }
        _ => CloudRules::default(),
    }
}

type Files = Result<(Vec<SaveFile>, bool), &'static str>;

fn by_steam_app(
    game: &DetectedGame,
    install: &SteamInstall,
    appid: u32,
    rules: &[&ManifestGame],
    options: &ScanOptions<'_>,
) -> Files {
    let candidates: Vec<ManifestGame> = rules
        .iter()
        .map(|rules| {
            let mut rules = (*rules).clone();
            rules.registry.clear();
            // Tout le dossier du jeu : rien n'y distingue les saves des fichiers du jeu.
            rules
                .files
                .retain(|rule| !matches!(rule.path.trim_end_matches(['/', '*']), "<base>" | "<root>"));
            rules
        })
        .filter(|rules| !rules.files.is_empty())
        .collect();
    if candidates.is_empty() {
        return Err("aucune règle connue pour ce numéro");
    }
    let base = game.install_dir.clone();
    let ctx = GameContext {
        install,
        key: game.key.clone(),
        name: game.name.clone(),
        source: game.source,
        installed: true,
        steam_appid: None,
        store: None,
        game_dir: base
            .as_deref()
            .and_then(Path::file_name)
            .map(|name| name.to_string_lossy().into_owned()),
        base,
        store_game_id: Some(appid.to_string()),
        prefix: game.proton_prefix.clone(),
        candidates: candidates.iter().collect(),
        steam_cloud: false,
        steam_remote: false,
    };
    let built = build_game(ctx, options, &mut Vec::new());
    if built.truncated {
        return Err("trop de fichiers");
    }
    let files = built
        .files
        .into_iter()
        .filter(|file| file.origin == Confidence::Manifest && *file.logical.root() != RootToken::Root)
        .collect();
    Ok((files, false))
}

fn in_place(game: &DetectedGame, place: &Place, options: &ScanOptions<'_>) -> Files {
    let pattern = Pattern {
        root: place.root.clone(),
        parts: place.parts.clone(),
    };
    let envs = game.environments(&options.host);
    let safe = shareable(&pattern).is_some_and(|text| refusal(&text, &pattern, &envs, &options.host).is_none());
    if !safe {
        return Err("emplacement refusé (sensible, trop large ou commun à d'autres programmes)");
    }
    let mut set = FileSet::default();
    let keep = |parts: &[&str], is_dir: bool| {
        parts
            .last()
            .is_none_or(|name| !game.classes.prunable(name, is_dir) && !heuristic::excluded_name(name))
    };
    for env in &envs {
        let Some(root) = env.existing_root_dir(&place.root) else {
            continue;
        };
        let room = options
            .max_files_per_game
            .saturating_sub(game.files.len() + set.files.len());
        let mut collector = Collector::new(room);
        let paths = glob::expand(root, &place.parts, env.kind().case_insensitive(), &mut collector);
        if place.single && paths.len() > 1 {
            return Err("plusieurs dossiers possibles, aucun retenu");
        }
        for path in paths {
            glob::collect_files(&path, &keep, &mut collector);
        }
        set.add(collector, env, Confidence::Heuristic, &game.key, &mut Vec::new());
    }
    if set.truncated {
        return Err("trop de fichiers");
    }
    Ok((set.files.into_values().collect(), set.skipped))
}

fn keep(
    report: &ScanReport,
    options: &ScanOptions<'_>,
    index: usize,
    label: String,
    files: Files,
    found: &mut Vec<Found>,
    notes: &mut BTreeMap<usize, Vec<String>>,
) {
    let game = &report.games[index];
    let checked = files.map_err(str::to_owned).and_then(|(mut files, incomplete)| {
        files.retain(|file| !is_sensitive_path(&file.logical) && game.classes.class(&file.logical) != FileClass::Junk);
        if !files
            .iter()
            .any(|f| game.classes.class(&f.logical) != FileClass::DeviceLocal)
        {
            return Err("aucun fichier à cet emplacement".to_owned());
        }
        for file in &mut files {
            file.origin = Confidence::Heuristic;
        }
        match owner(&report.games, index, &files, &options.host) {
            Some(name) => Err(format!("dossier déjà suivi pour « {name} »")),
            None => Ok(Found {
                index,
                label: label.clone(),
                files,
                incomplete,
            }),
        }
    });
    match checked {
        Ok(checked) => found.push(checked),
        Err(reason) => notes.entry(index).or_default().push(format!("{label} : {reason}")),
    }
}

/// Un autre jeu, détecté ou ajouté à la main, qui suit déjà ces fichiers : deux historiques se les disputeraient.
fn owner<'g>(games: &'g [DetectedGame], index: usize, files: &[SaveFile], host: &Host) -> Option<&'g str> {
    let envs = games[index].environments(host);
    let paths: BTreeSet<&Path> = files.iter().map(|f| f.path.as_path()).collect();
    let mut parents: Vec<PathBuf> = Vec::new();
    for dir in files.iter().filter_map(|f| f.path.parent()).collect::<BTreeSet<_>>() {
        if envs.iter().any(|env| env.is_shared_root(dir)) || parents.iter().any(|known| dir.starts_with(known)) {
            continue;
        }
        parents.push(dir.to_path_buf());
    }
    let parents: Vec<PathBuf> = parents.into_iter().map(|dir| real_path(&dir).unwrap_or(dir)).collect();
    games
        .iter()
        .enumerate()
        .filter(|(other, game)| *other != index && game.key != games[index].key)
        .find(|(_, game)| {
            game.files.iter().any(|f| paths.contains(f.path.as_path()))
                || parents
                    .iter()
                    .any(|dir| follows(game, host, dir) || has_files_in(game, host, dir))
        })
        .map(|(_, game)| game.name.as_str())
}

/// Deux jeux menés aux mêmes fichiers : aucun ne les prend, sauf le seul qui les suivait déjà.
fn drop_shared(
    games: &[DetectedGame],
    based: &BTreeSet<GameKey>,
    found: &mut Vec<Found>,
    notes: &mut BTreeMap<usize, Vec<String>>,
) {
    let mut claims: BTreeMap<PathBuf, BTreeSet<usize>> = BTreeMap::new();
    for claim in found.iter() {
        for file in &claim.files {
            claims.entry(file.path.clone()).or_default().insert(claim.index);
        }
    }
    found.retain(|claim| {
        let rivals: BTreeSet<usize> = claim
            .files
            .iter()
            .flat_map(|file| &claims[&file.path])
            .copied()
            .filter(|index| *index != claim.index)
            .collect();
        let known = |index: &usize| based.contains(&games[*index].key);
        let wins = rivals.is_empty() || known(&claim.index) && !rivals.iter().any(known);
        if !wins {
            let names: Vec<&str> = rivals.iter().map(|i| games[*i].name.as_str()).collect();
            notes.entry(claim.index).or_default().push(format!(
                "{} : aussi désigné par « {} », non retenu",
                claim.label,
                names.join(" », « ")
            ));
        }
        wins
    });
}

fn launcher_place(game: &DetectedGame, host: &Host, dir: &SaveDir) -> Result<Place, String> {
    let label = "dossier de sauvegarde noté par le lanceur".to_owned();
    match dir {
        SaveDir::Path(path) => {
            let real = real_path(path)
                .ok()
                .filter(|dir| dir.is_dir())
                .ok_or("il n'existe pas ici")?;
            if too_broad(&real, host) {
                return Err("il est commun à d'autres programmes".into());
            }
            let logical = locate(game, host, &real).map_err(|error| error.to_string())?;
            Ok(Place {
                label,
                ..Place::new(logical.root().clone(), logical.components().map(escape).collect())
            })
        }
        SaveDir::Epic(template) => epic_place(template)
            .map(|place| Place { label, ..place })
            .ok_or_else(|| "forme inconnue".into()),
    }
}

/// `{AppData}/../LocalLow/Studio/Jeu/{EpicID}`
fn epic_place(template: &str) -> Option<Place> {
    let text = template.replace('\\', "/");
    let mut parts = text.split('/').filter(|part| !part.is_empty()).peekable();
    let first = parts.next()?.to_lowercase();
    let mut names = Vec::new();
    let mut root = match first.as_str() {
        "{appdata}" => RootToken::WinLocalAppData,
        "{userdir}" => RootToken::WinDocuments,
        "{userprofile}" => RootToken::Home,
        "{installdir}" => RootToken::Base,
        "{usersavedgames}" => {
            names.push("Saved Games".to_owned());
            RootToken::Home
        }
        _ => return None,
    };
    if root == RootToken::WinLocalAppData && parts.next_if_eq(&"..").is_some() {
        root = match parts.next()?.to_lowercase().as_str() {
            "locallow" => RootToken::WinLocalAppDataLow,
            "roaming" => RootToken::WinAppData,
            "local" => RootToken::WinLocalAppData,
            _ => return None,
        };
    }
    for part in parts {
        names.push(match part {
            _ if part.eq_ignore_ascii_case("{epicid}") => "*".into(),
            _ if part.contains('{') || part.trim_end_matches(['.', ' ']).is_empty() => return None,
            _ => escape(part),
        });
    }
    (!names.is_empty()).then(|| Place::new(root, names))
}
