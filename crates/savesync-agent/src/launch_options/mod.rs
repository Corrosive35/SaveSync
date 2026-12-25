//! Option de lancement Steam posée par SaveSync : `"<lanceur>" %command%`, qui récupère la dernière partie
//! juste avant chaque lancement.

mod binary;
mod launcher;
mod option;
mod text;
mod write;

#[cfg(test)]
mod tests;

use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::UNIX_EPOCH;

use savesync_core::UnixMillis;

pub use self::launcher::{LAUNCHER_NAME, TARGET_FILE, install_launcher, launcher_path, remove_launcher};
pub use self::option::{compose, is_legacy, is_ours, restored, strip};
use self::write::{Stamp, stamp, write_checked};
use crate::detect::steam::{Packaging, STEAM_ID64_BASE, TOOL_APPIDS, packaging_of};
use crate::detect::vdf::parse_text;
use crate::detect::{DetectedGame, GameSource, Host};
use crate::launch::Log;
use crate::state::{LaunchOptionRow, LocalState, OptionState, StateError};

/// Faux : le jeu est lancé tel quel. Le réglage commande les options posées par SaveSync, celles qui passent par le
/// lanceur ; une option collée à la main garde son effet.
pub fn retrieves(state: &LocalState, through_launcher: bool) -> bool {
    !through_launcher || state.auto_options().unwrap_or(false)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Write {
        original: String,
        value: String,
    },
    /// Déjà en place dans Steam, inconnue ici.
    Record {
        original: String,
        value: String,
    },
    Refuse,
    Nothing,
}

/// `rows` : lignes de ce compte pour les mêmes jeux. Une option retirée sur un seul jeu est un refus ; retirée sur
/// tous (Steam a remis sa configuration à zéro), elle est reposée.
pub fn decide(
    rows: &BTreeMap<u32, LaunchOptionRow>,
    current: &[(u32, String)],
    launcher: &Path,
) -> Vec<(u32, Decision)> {
    let lost: BTreeSet<u32> = current
        .iter()
        .filter(|(appid, value)| rows.get(appid).is_some_and(|r| r.state == OptionState::Set) && !is_ours(value))
        .map(|(appid, _)| *appid)
        .collect();
    let set_rows = current
        .iter()
        .filter(|(appid, _)| rows.get(appid).is_some_and(|r| r.state == OptionState::Set))
        .count();
    let all_lost = lost.len() >= 2 && lost.len() == set_rows;
    current
        .iter()
        .map(|(appid, value)| {
            let row = rows.get(appid);
            let fresh = |original: String| {
                if !option::fits(&original, launcher) {
                    return Decision::Nothing;
                }
                Decision::Write {
                    value: compose(&original, launcher),
                    original,
                }
            };
            let decision = if is_ours(value) {
                let original = restored(row, value);
                let wanted = option::refreshed(value, launcher);
                if &wanted != value {
                    Decision::Write {
                        original,
                        value: wanted,
                    }
                } else if row.is_some_and(|r| r.state == OptionState::Set) {
                    Decision::Nothing
                } else {
                    Decision::Record {
                        original,
                        value: wanted,
                    }
                }
            } else {
                match row.map(|r| r.state) {
                    Some(OptionState::Refused) => Decision::Nothing,
                    _ if is_legacy(value) => match fresh(strip(value)) {
                        Decision::Write { value: ours, .. } => Decision::Write {
                            original: value.clone(),
                            value: ours,
                        },
                        other => other,
                    },
                    Some(OptionState::Set) if !all_lost => Decision::Refuse,
                    _ => fresh(value.clone()),
                }
            };
            (*appid, decision)
        })
        .collect()
}

pub fn record(state: &LocalState, account: u32, appid: u32, decision: &Decision) -> Result<(), StateError> {
    let now = UnixMillis::now().0;
    match decision {
        Decision::Write { original, value } | Decision::Record { original, value } => {
            state.set_launch_option(&LaunchOptionRow {
                account,
                appid,
                original: original.clone(),
                ours: value.clone(),
                state: OptionState::Set,
                updated_at_ms: now,
            })
        }
        Decision::Refuse => {
            let Some(mut row) = state.launch_option(account, appid)? else {
                return Ok(());
            };
            row.state = OptionState::Refused;
            row.updated_at_ms = now;
            state.set_launch_option(&row)
        }
        Decision::Nothing => Ok(()),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Steam,
    Shortcut,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Candidate {
    pub root: PathBuf,
    pub appid: u32,
    pub kind: Kind,
}

/// Jeux installés et sûrs : ni outil, ni Steam Cloud, ni jeu à confirmer.
pub fn candidates(games: &[DetectedGame]) -> Vec<Candidate> {
    let mut found: BTreeSet<Candidate> = BTreeSet::new();
    for game in games {
        let kind = match game.source {
            GameSource::Steam => Kind::Steam,
            GameSource::NonSteam => Kind::Shortcut,
            _ => continue,
        };
        let Some(appid) = game.steam_appid else {
            continue;
        };
        if !game.installed
            || game.steam_cloud
            || game.needs_confirmation()
            || TOOL_APPIDS.contains(&appid)
            || !game.steam_root.is_absolute()
        {
            continue;
        }
        found.insert(Candidate {
            root: game.steam_root.clone(),
            appid,
            kind,
        });
    }
    found.into_iter().collect()
}

/// Comptes connectés sur ce poste depuis que SaveSync pose l'option, ou le dernier utilisé.
pub fn accounts(state: &LocalState, root: &Path) -> Result<BTreeSet<u32>, StateError> {
    let since = state.launch_since_ms()?;
    let mut seen = BTreeSet::new();
    if let Some(table) = fs::read_to_string(root.join("config").join("loginusers.vdf"))
        .ok()
        .and_then(|t| parse_text(&t).ok())
    {
        for (id, entry) in table.table("users").map(|t| t.iter()).into_iter().flatten() {
            let Some(account) = id
                .parse::<u64>()
                .ok()
                .and_then(|id| id.checked_sub(STEAM_ID64_BASE))
                .and_then(|id| u32::try_from(id).ok())
                .filter(|&id| id != 0)
            else {
                continue;
            };
            let entry = entry.as_table();
            let recent = entry.and_then(|e| e.str("MostRecent")) == Some("1");
            let stamp = entry
                .and_then(|e| e.str("Timestamp"))
                .and_then(|t| t.parse::<i64>().ok())
                .unwrap_or(0);
            if recent || stamp.saturating_mul(1000) >= since {
                seen.insert(account);
            }
        }
    }
    let known = state.note_launch_accounts(&seen)?;
    Ok(known
        .into_iter()
        .filter(|account| config_dir(root, *account).is_dir())
        .collect())
}

pub fn most_recent_account(root: &Path) -> Option<u32> {
    let table = parse_text(&fs::read_to_string(root.join("config").join("loginusers.vdf")).ok()?).ok()?;
    table
        .table("users")?
        .iter()
        .find(|(_, e)| e.as_table().and_then(|e| e.str("MostRecent")) == Some("1"))
        .and_then(|(id, _)| id.parse::<u64>().ok()?.checked_sub(STEAM_ID64_BASE))
        .and_then(|id| u32::try_from(id).ok())
}

fn config_dir(root: &Path, account: u32) -> PathBuf {
    root.join("userdata").join(account.to_string()).join("config")
}

fn file_of(root: &Path, account: u32, kind: Kind) -> PathBuf {
    config_dir(root, account).join(match kind {
        Kind::Steam => "localconfig.vdf",
        Kind::Shortcut => "shortcuts.vdf",
    })
}

/// `None` : fichier illisible ou de structure inconnue, on n'y touche pas.
fn read_values(kind: Kind, bytes: &[u8]) -> Option<Vec<(u32, String)>> {
    match kind {
        Kind::Steam => text::read(std::str::from_utf8(bytes).ok()?),
        Kind::Shortcut => binary::read(bytes),
    }
}

fn edit_values(
    kind: Kind,
    bytes: &[u8],
    pick: &mut dyn FnMut(u32, &str) -> Option<String>,
    missing: &[(u32, String)],
) -> Option<Vec<u8>> {
    match kind {
        Kind::Steam => text::edit(std::str::from_utf8(bytes).ok()?, pick, missing).map(String::into_bytes),
        Kind::Shortcut => binary::edit(bytes, pick),
    }
}

/// Vrai si une option répond à `wanted`. Structure inconnue : la moindre mention de `name` compte.
fn holds(kind: Kind, bytes: &[u8], name: &str, wanted: &dyn Fn(&str) -> bool) -> bool {
    let options = match kind {
        Kind::Steam => text::read(&String::from_utf8_lossy(bytes)).map(|v| v.into_iter().map(|(_, o)| o).collect()),
        Kind::Shortcut => binary::read_lossy(bytes),
    };
    options.map_or_else(
        || mentions(bytes, name),
        |options: Vec<String>| options.iter().any(|option| wanted(option)),
    )
}

/// Une option collée à la main nomme l'app, pas le lanceur.
const APP_NAME: &str = "savesync";

fn mentions(bytes: &[u8], name: &str) -> bool {
    bytes
        .windows(name.len())
        .any(|w| w.eq_ignore_ascii_case(name.as_bytes()))
}

pub struct Context<'a> {
    pub state: &'a LocalState,
    pub home: &'a Path,
    pub launcher: PathBuf,
    pub steam_open: &'a dyn Fn() -> bool,
    pub log: &'a Log,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Applied {
    pub written: usize,
    pub refused: usize,
    /// Écritures en attente de la fermeture de Steam.
    pub waiting: usize,
    pub failed: usize,
    /// Fichiers illisibles, ou avec des caractères que l'on abîmerait : rien n'y est écrit.
    pub unreadable: usize,
}

struct FileWork {
    path: PathBuf,
    kind: Kind,
    account: u32,
    appids: Vec<u32>,
}

fn work(ctx: &Context<'_>, candidates: &[Candidate]) -> Result<Vec<FileWork>, StateError> {
    let mut by_root: BTreeMap<&Path, Vec<&Candidate>> = BTreeMap::new();
    for candidate in candidates {
        by_root.entry(&candidate.root).or_default().push(candidate);
    }
    let mut files = Vec::new();
    for (root, found) in by_root {
        if packaging_of(root, ctx.home).0 != Packaging::Native {
            continue;
        }
        for account in accounts(ctx.state, root)? {
            for kind in [Kind::Steam, Kind::Shortcut] {
                let appids: Vec<u32> = found.iter().filter(|c| c.kind == kind).map(|c| c.appid).collect();
                if !appids.is_empty() {
                    files.push(FileWork {
                        path: file_of(root, account, kind),
                        kind,
                        account,
                        appids,
                    });
                }
            }
        }
    }
    Ok(files)
}

type Rows = BTreeMap<u32, LaunchOptionRow>;

fn rows_by_account(state: &LocalState) -> Result<BTreeMap<u32, Rows>, StateError> {
    let mut accounts: BTreeMap<u32, Rows> = BTreeMap::new();
    for row in state.launch_options()? {
        accounts.entry(row.account).or_default().insert(row.appid, row);
    }
    Ok(accounts)
}

#[derive(PartialEq)]
struct Read {
    stamp: Stamp,
    appids: Vec<u32>,
    rows: Rows,
    launcher: PathBuf,
}

struct Seen {
    read: Read,
    waiting: usize,
    unreadable: bool,
    /// Rien à faire non plus une fois Steam fermé.
    settled: bool,
}

/// Fichiers déjà analysés : ils ne sont relus que s'ils ont changé.
#[derive(Default)]
pub struct Cache(Mutex<BTreeMap<PathBuf, Seen>>);

pub fn apply(ctx: &Context<'_>, candidates: &[Candidate]) -> Result<Applied, StateError> {
    apply_cached(ctx, candidates, &Cache::default())
}

pub fn apply_cached(ctx: &Context<'_>, candidates: &[Candidate], cache: &Cache) -> Result<Applied, StateError> {
    let mut applied = Applied::default();
    let allowed = || Ok::<_, StateError>(ctx.state.auto_options()? && !ctx.state.options_paused()?);
    if !allowed()? {
        return Ok(applied);
    }
    let files = work(ctx, candidates)?;
    let Some(_lock) = write::lock(ctx.state)? else {
        return Ok(applied);
    };
    // Le réglage a pu être coupé pendant l'attente du verrou.
    if !allowed()? {
        return Ok(applied);
    }
    let mut rows = rows_by_account(ctx.state)?;
    let open = OnceCell::new();
    let is_open = || *open.get_or_init(|| (ctx.steam_open)());
    let mut cache = cache.0.lock().unwrap_or_else(PoisonError::into_inner);
    for file in files {
        let rows = rows.entry(file.account).or_default();
        apply_file(ctx, &file, rows, &is_open, &mut cache, &mut applied)?;
    }
    Ok(applied)
}

fn apply_file(
    ctx: &Context<'_>,
    file: &FileWork,
    rows: &Rows,
    is_open: &dyn Fn() -> bool,
    cache: &mut BTreeMap<PathBuf, Seen>,
    applied: &mut Applied,
) -> Result<(), StateError> {
    let Ok(meta) = fs::metadata(&file.path) else {
        return Ok(());
    };
    let read = Read {
        stamp: stamp(&meta),
        appids: file.appids.clone(),
        rows: rows
            .iter()
            .filter(|(appid, _)| file.appids.contains(appid))
            .map(|(appid, row)| (*appid, row.clone()))
            .collect(),
        launcher: ctx.launcher.clone(),
    };
    if let Some(seen) = cache.get(&file.path)
        && seen.read == read
        && (seen.settled || is_open())
    {
        applied.waiting += seen.waiting;
        applied.unreadable += usize::from(seen.unreadable);
        return Ok(());
    }
    cache.remove(&file.path);
    let Ok(before) = fs::read(&file.path) else {
        applied.unreadable += 1;
        return Ok(());
    };
    if file.kind == Kind::Steam && std::str::from_utf8(&before).is_err() {
        applied.unreadable += 1;
        ctx.log.write(&format!(
            "option de lancement : {} contient des caractères invalides, rien n'est écrit",
            file.path.display()
        ));
        cache.insert(
            file.path.clone(),
            Seen {
                read,
                waiting: 0,
                unreadable: true,
                settled: true,
            },
        );
        return Ok(());
    }
    let Some(values) = read_values(file.kind, &before) else {
        return Ok(());
    };
    let mut known: BTreeMap<u32, String> = BTreeMap::new();
    for (appid, value) in values {
        known.entry(appid).or_insert(value);
    }
    let current: Vec<(u32, String)> = file
        .appids
        .iter()
        .filter_map(|appid| match (known.get(appid), file.kind) {
            (Some(value), _) => Some((*appid, value.clone())),
            (None, Kind::Steam) => Some((*appid, String::new())),
            (None, Kind::Shortcut) => None,
        })
        .collect();

    // Fichier plus ancien que notre pose par le client Steam : il ne l'a pas encore écrite, ce n'est pas un refus.
    let written_at = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(i64::MAX, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
    let mut rows = read.rows.clone();
    rows.retain(|appid, row| {
        row.state != OptionState::Set
            || row.updated_at_ms <= written_at.saturating_add(1000)
            || known.get(appid).is_some_and(|value| is_ours(value))
    });

    let mut waiting_refusal = false;
    let mut changes: BTreeMap<u32, (&str, &Decision, &str)> = BTreeMap::new();
    let decisions = decide(&rows, &current, &ctx.launcher);
    for ((appid, decision), (_, value)) in decisions.iter().zip(&current) {
        match decision {
            Decision::Write { value: wanted, .. } => {
                changes.insert(*appid, (value, decision, wanted));
            }
            // Steam ouvert garde ses réglages en mémoire : le fichier peut être en retard sur eux.
            Decision::Refuse if is_open() => waiting_refusal = true,
            Decision::Refuse => {
                record(ctx.state, file.account, *appid, decision)?;
                applied.refused += 1;
            }
            _ => record(ctx.state, file.account, *appid, decision)?,
        }
    }
    let waiting = changes.len();
    if changes.is_empty() || is_open() {
        applied.waiting += waiting;
        cache.insert(
            file.path.clone(),
            Seen {
                read,
                waiting,
                unreadable: false,
                settled: waiting == 0 && !waiting_refusal,
            },
        );
        return Ok(());
    }
    let missing: Vec<(u32, String)> = changes
        .iter()
        .filter(|(appid, _)| !known.contains_key(appid))
        .map(|(appid, (.., wanted))| (*appid, (*wanted).to_owned()))
        .collect();
    let mut pick = |appid: u32, value: &str| {
        changes
            .get(&appid)
            .filter(|(current, ..)| *current == value)
            .map(|(.., wanted)| (*wanted).to_owned())
    };
    let Some(after) = edit_values(file.kind, &before, &mut pick, &missing) else {
        applied.failed += waiting;
        ctx.log.write(&format!(
            "option de lancement : {} n'a pas la forme attendue, rien n'est écrit",
            file.path.display()
        ));
        return Ok(());
    };
    match write_checked(&file.path, &before, read.stamp, &after, ctx.steam_open) {
        Ok(true) => {
            applied.written += waiting;
            for (appid, (_, decision, _)) in &changes {
                record(ctx.state, file.account, *appid, decision)?;
            }
            ctx.log
                .write(&format!("option de lancement posée dans {}", file.path.display()));
        }
        Ok(false) => applied.waiting += waiting,
        Err(error) => {
            applied.failed += waiting;
            ctx.log.write(&format!(
                "option de lancement : écriture de {} impossible ({error})",
                file.path.display()
            ));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveError {
    /// Rien n'a été modifié.
    SteamOpen,
    /// Une autre opération de SaveSync modifie Steam en ce moment.
    Busy,
    Partial {
        removed: usize,
        failed: usize,
    },
}

fn user_accounts(root: &Path) -> BTreeSet<u32> {
    fs::read_dir(root.join("userdata"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| entry.file_name().to_str()?.parse().ok())
        .collect()
}

/// Retire partout, sur demande de l'utilisateur ou à la désinstallation, tout ce qui appelle SaveSync : nos options,
/// connues ici ou non, et celles collées à la main. Steam doit être fermé. Un refus de l'utilisateur reste noté :
/// l'option de ce jeu ne reviendra pas toute seule.
pub fn remove_all(ctx: &Context<'_>, roots: &[PathBuf]) -> Result<Result<usize, RemoveError>, StateError> {
    remove(ctx, roots, true)
}

/// Le réglage est coupé : seules nos options partent, une option collée à la main reste ou revient.
pub fn remove_ours(ctx: &Context<'_>, roots: &[PathBuf]) -> Result<Result<usize, RemoveError>, StateError> {
    remove(ctx, roots, false)
}

fn remove(ctx: &Context<'_>, roots: &[PathBuf], manual_too: bool) -> Result<Result<usize, RemoveError>, StateError> {
    let Some(_lock) = write::lock(ctx.state)? else {
        return Ok(Err(RemoveError::Busy));
    };
    if (ctx.steam_open)() {
        return Ok(Err(RemoveError::SteamOpen));
    }
    let rows = rows_by_account(ctx.state)?;
    let none = Rows::new();
    let (mut removed, mut failed) = (0, 0);
    let mut kept: BTreeSet<u32> = rows.keys().copied().collect();
    let mut incomplete = BTreeSet::new();
    for root in roots {
        for account in user_accounts(root) {
            kept.remove(&account);
            let rows = rows.get(&account).unwrap_or(&none);
            for kind in [Kind::Steam, Kind::Shortcut] {
                let path = file_of(root, account, kind);
                match remove_from(ctx, &path, kind, rows, manual_too) {
                    Ok(Some(count)) => removed += count,
                    Ok(None) => {
                        return Ok(Err(match removed {
                            0 => RemoveError::SteamOpen,
                            _ => RemoveError::Partial { removed, failed },
                        }));
                    }
                    Err((count, error)) => {
                        failed += count;
                        incomplete.insert(account);
                        ctx.log.write(&format!(
                            "option de lancement : retrait impossible dans {} ({error})",
                            path.display()
                        ));
                    }
                }
            }
        }
    }
    for row in rows.values().flat_map(BTreeMap::values) {
        if row.state == OptionState::Set && !kept.contains(&row.account) && !incomplete.contains(&row.account) {
            ctx.state.forget_launch_option(row.account, row.appid)?;
        }
    }
    Ok(match failed {
        0 => Ok(removed),
        _ => Err(RemoveError::Partial { removed, failed }),
    })
}

/// `None` : Steam s'est ouvert entre-temps. `Err` : combien d'options restent, et pourquoi.
fn remove_from(
    ctx: &Context<'_>,
    path: &Path,
    kind: Kind,
    rows: &Rows,
    manual_too: bool,
) -> Result<Option<usize>, (usize, String)> {
    let failed = |error: io::Error| (1, error.to_string());
    let (meta, before) = match fs::metadata(path).and_then(|meta| Ok((meta, fs::read(path)?))) {
        Ok(found) => found,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Some(0)),
        Err(error) => return Err(failed(error)),
    };
    let calls_us = |value: &str| is_ours(value) || (manual_too && is_legacy(value));
    let name = if manual_too { APP_NAME } else { LAUNCHER_NAME };
    if !holds(kind, &before, name, &calls_us) {
        return Ok(Some(0));
    }
    let mut count = 0;
    let mut pick = |appid: u32, value: &str| {
        calls_us(value).then(|| {
            count += 1;
            let original = restored(rows.get(&appid), value);
            if manual_too && is_legacy(&original) {
                strip(&original)
            } else {
                original
            }
        })
    };
    let after = edit_values(kind, &before, &mut pick, &[]);
    let odd = || "forme inattendue, rien n'est écrit".to_owned();
    let after = after.ok_or_else(|| (count.max(1), odd()))?;
    if count > 0 {
        match write_checked(path, &before, stamp(&meta), &after, ctx.steam_open) {
            Ok(true) => {}
            Ok(false) => return Ok(None),
            Err(error) => return Err((count, error.to_string())),
        }
    }
    if holds(kind, &after, name, &calls_us) {
        return Err((1, odd()));
    }
    Ok(Some(count))
}

fn in_any_file(roots: &[PathBuf], unknown: bool, name: &str, wanted: &dyn Fn(&str) -> bool) -> bool {
    roots.iter().any(|root| {
        user_accounts(root).into_iter().any(|account| {
            [Kind::Steam, Kind::Shortcut]
                .into_iter()
                .any(|kind| match fs::read(file_of(root, account, kind)) {
                    Ok(bytes) => holds(kind, &bytes, name, wanted),
                    Err(error) => unknown && error.kind() != io::ErrorKind::NotFound,
                })
        })
    })
}

/// Une option collée à la main appelle SaveSync sans lanceur : sans lui, ces jeux ne démarrent plus.
pub fn manual_in_place(roots: &[PathBuf]) -> bool {
    in_any_file(roots, false, APP_NAME, &is_legacy)
}

/// Vrai si une option nous appelle encore, ou si l'on ne peut pas le savoir.
pub fn in_place(state: &LocalState, roots: &[PathBuf]) -> Result<bool, StateError> {
    if state.launch_options()?.iter().any(|r| r.state == OptionState::Set) {
        return Ok(true);
    }
    Ok(in_any_file(roots, true, LAUNCHER_NAME, &is_ours))
}

/// « Remettre » : le refus est oublié, l'option sera reposée à la prochaine occasion.
pub fn reinstate(state: &LocalState, appid: u32) -> Result<(), StateError> {
    for row in state.launch_options()? {
        if row.appid == appid && row.state == OptionState::Refused {
            state.forget_launch_option(row.account, row.appid)?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LaunchState {
    Active,
    Refused,
    Waiting,
    /// À poser, mais un fichier de Steam n'est pas lisible.
    Unreadable,
    SteamCloud,
    Sandboxed,
    Off,
    None,
}

/// État de chaque jeu, à partir d'une seule lecture des options connues.
pub struct GameStates<'a> {
    home: &'a Path,
    enabled: bool,
    set: BTreeMap<u32, bool>,
}

impl<'a> GameStates<'a> {
    pub fn load(state: &LocalState, home: &'a Path) -> Result<Self, StateError> {
        let mut set = BTreeMap::new();
        for row in state.launch_options()? {
            *set.entry(row.appid).or_insert(false) |= row.state == OptionState::Set;
        }
        Ok(Self {
            home,
            enabled: state.auto_options()?,
            set,
        })
    }

    pub fn of(&self, game: &DetectedGame) -> LaunchState {
        if !matches!(game.source, GameSource::Steam | GameSource::NonSteam) || !game.steam_root.is_absolute() {
            return LaunchState::None;
        }
        let Some(appid) = game.steam_appid else {
            return LaunchState::None;
        };
        if packaging_of(&game.steam_root, self.home).0 != Packaging::Native {
            return LaunchState::Sandboxed;
        }
        if game.steam_cloud {
            return LaunchState::SteamCloud;
        }
        if !game.installed || game.needs_confirmation() || TOOL_APPIDS.contains(&appid) {
            return LaunchState::None;
        }
        if !self.enabled {
            return LaunchState::Off;
        }
        match self.set.get(&appid) {
            Some(true) => LaunchState::Active,
            Some(false) => LaunchState::Refused,
            None => LaunchState::Waiting,
        }
    }
}

/// Doute : Steam est considéré ouvert, rien n'est écrit.
pub fn steam_running() -> bool {
    #[cfg(target_os = "linux")]
    {
        let Ok(entries) = fs::read_dir("/proc") else {
            return true;
        };
        entries.flatten().any(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
                && fs::read_to_string(entry.path().join("comm")).is_ok_and(|c| c.trim_end() == "steam")
        })
    }
    #[cfg(windows)]
    {
        crate::engine::watch::registry::tasklist().map_or(true, |names| names.contains("steam.exe"))
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        true
    }
}

fn steam_program(root: &Path) -> PathBuf {
    if cfg!(windows) {
        root.join("steam.exe")
    } else {
        PathBuf::from("steam")
    }
}

fn steam_command(root: &Path) -> std::process::Command {
    let mut command = std::process::Command::new(steam_program(root));
    crate::launch::leave_appimage(&mut command);
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    command
}

pub fn shutdown_steam(root: &Path) -> io::Result<()> {
    steam_command(root).arg("-shutdown").spawn().map(drop)
}

pub fn start_steam(root: &Path) -> io::Result<()> {
    steam_command(root).spawn().map(drop)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removal {
    /// L'utilisateur coupe la fonction.
    SwitchedOff,
    /// L'app est désinstallée, peut-être pour être réinstallée aussitôt : le réglage reste celui de l'utilisateur.
    Uninstall,
}

/// Retrait complet depuis l'app, la ligne de commande ou la désinstallation. Steam ouvert : rien ne change, réglage
/// compris.
pub fn remove_everywhere(
    ctx: &Context<'_>,
    host: &Host,
    roots: &[PathBuf],
    removal: Removal,
) -> Result<Result<usize, RemoveError>, StateError> {
    if (ctx.steam_open)() {
        return Ok(Err(RemoveError::SteamOpen));
    }
    match removal {
        Removal::SwitchedOff => {
            ctx.state.set_auto_options(false)?;
            ctx.state.set_options_removal(true)?;
        }
        Removal::Uninstall => ctx.state.set_options_paused(true)?,
    }
    let removed = remove_all(ctx, roots)?;
    if removed.is_ok() {
        match removal {
            Removal::SwitchedOff => ctx.state.set_options_removal(false)?,
            Removal::Uninstall if !in_place(ctx.state, roots)? => {
                if let Err(error) = remove_launcher(host) {
                    ctx.log.write(&format!("lanceur laissé en place : {error}"));
                }
            }
            Removal::Uninstall => {}
        }
    }
    Ok(removed)
}

/// Le code que lit la désinstallation Windows : 0 plus rien à retirer, 2 Steam est ouvert et garde nos options, 3 Steam
/// est ouvert et des jeux appellent SaveSync sans lanceur, 4 ces options-là n'ont pas pu être retirées, 1 le reste.
pub fn uninstall_code(ctx: &Context<'_>, host: &Host, roots: &[PathBuf]) -> i32 {
    match remove_everywhere(ctx, host, roots, Removal::Uninstall) {
        Ok(Ok(_)) => 0,
        Ok(Err(RemoveError::SteamOpen)) if manual_in_place(roots) => 3,
        Ok(Err(RemoveError::SteamOpen)) if in_any_file(roots, false, LAUNCHER_NAME, &is_ours) => 2,
        Ok(Err(RemoveError::SteamOpen)) => 0,
        _ if manual_in_place(roots) => 4,
        _ => 1,
    }
}

pub fn steam_roots(host: &Host, chosen: Option<PathBuf>) -> Vec<PathBuf> {
    let candidates = chosen.map_or_else(|| crate::detect::steam::default_roots(host.home()), |root| vec![root]);
    crate::detect::steam::find_installs(&candidates, host.home(), &mut Vec::new())
        .into_iter()
        .map(|install| install.root)
        .collect()
}
