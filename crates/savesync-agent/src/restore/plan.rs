use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use savesync_core::api::SnapshotSummary;
use savesync_core::logical_path::case_collisions;
use savesync_core::registry::RegistryKeyPath;
use savesync_core::save_location::is_sensitive_path;
use savesync_core::snapshot::Entry;
use savesync_core::{LogicalPath, RootToken, Sha256, UnixMillis};

use super::files::{self, TargetState};
use super::{
    Blocker, FileAction, LocalSaves, PlannedFile, PlannedRemoval, RestoreError, RestoreOptions, RestorePlan,
    SCRIPT_OR_SAVE, UnusualFile, UnusualReason, is_program_name,
};
use crate::detect::shared::link_below;
use crate::detect::{DetectedGame, EnvKind, Environment, FileClass, Host, SCAN_LOG_FILE, SaveLocation};
use crate::engine::prepare::is_racy;
use crate::launch::Log;
use crate::registry::{self, Link, RegistryAccess, Target};
use crate::state::LocalState;

pub(crate) const RACY_WINDOW: std::time::Duration = std::time::Duration::from_secs(2);

pub(crate) struct PlanInput {
    pub game: DetectedGame,
    pub host: Host,
    pub version: SnapshotSummary,
    pub server_head: Option<SnapshotSummary>,
    pub entries: Vec<Entry>,
    pub head_entries: Option<Vec<Entry>>,
    pub known_head: Option<Vec<Entry>>,
    pub running: Result<bool, String>,
    pub options: RestoreOptions,
    pub registry: RegistryAccess,
}

pub(crate) fn build(state: &LocalState, input: PlanInput) -> Result<RestorePlan, RestoreError> {
    let PlanInput {
        game,
        host,
        version,
        server_head,
        entries,
        head_entries,
        known_head,
        running,
        options,
        registry: access,
    } = input;
    let mut blockers = Vec::new();
    match running {
        Ok(true) => blockers.push(Blocker::GameRunning),
        Ok(false) => {}
        Err(error) => blockers.push(Blocker::RunningUnknown(error)),
    }
    if !game.installed {
        blockers.push(Blocker::NotInstalled);
    }
    if game.key_collision {
        blockers.push(Blocker::KeyCollision);
    }
    if game.steam_cloud && !options.steam_cloud {
        blockers.push(Blocker::SteamCloud);
    }

    let envs = game.environments(&host);
    if envs.iter().any(|env| env.kind() == EnvKind::WindowsNative) {
        for entry in entries.iter().filter(|e| is_file_path(&e.path)) {
            if let Some(issue) = entry.path.windows_issues().into_iter().next() {
                blockers.push(Blocker::WindowsName {
                    path: entry.path.clone(),
                    issue,
                });
            }
        }
        for collision in case_collisions(entries.iter().map(|e| &e.path).filter(|p| is_file_path(p))) {
            blockers.push(Blocker::CaseCollision(collision));
        }
    }

    // Les copies miroir reflètent le registre d'à présent : copie de sécurité et vérifications portent sur lui.
    let mut keys: Vec<registry::Resolved> = Vec::new();
    for path in entries
        .iter()
        .map(|e| &e.path)
        .chain(game.files.iter().map(|f| &f.logical))
    {
        if let Some(found) = registry::resolve(&host, &game.key, &envs, path)
            && is_known(&game, &found.mirror)
            && !keys.iter().any(|k| k.mirror == found.mirror)
        {
            keys.push(found);
        }
    }
    if let Err((path, error)) = registry::refresh(&access, &keys) {
        blockers.push(Blocker::Unreadable { path, error });
    }

    let unattended = options.retrieval || options.guarded;
    let mut hashes = Hashes::new(state);
    let mut targets: BTreeMap<String, LogicalPath> = BTreeMap::new();
    let mut prefix_missing = false;
    let mut planned = Vec::with_capacity(entries.len());
    let mut ignored = Vec::new();
    let mut links = Vec::new();
    for entry in &entries {
        let class = game.classes.class(&entry.path);
        if class == FileClass::Junk || matches!(class, FileClass::DeviceLocal | FileClass::Elsewhere) && unattended {
            planned.push(PlannedFile::ignored(entry.clone()));
            continue;
        }
        let only_shared = is_file_path(&entry.path) && game.classes.only_shared(&entry.path);
        if only_shared && is_sensitive_path(&entry.path) {
            Log::named(state.dir(), SCAN_LOG_FILE).write(&format!(
                "« {} » : fichier refusé (sensible), jamais écrit ici : {}",
                game.name, entry.path
            ));
            ignored.push(entry.path.clone());
            planned.push(PlannedFile::ignored(entry.clone()));
            continue;
        }
        let mut link = None;
        let place = match entry.path.root() {
            RootToken::Other(_) => Place::Ignored,
            RootToken::WinRegistry if RegistryKeyPath::from_logical(&entry.path).is_err() => Place::Ignored,
            RootToken::WinRegistry => match registry::resolve(&host, &game.key, &envs, &entry.path) {
                Some(found) if is_known(&game, &found.mirror) => {
                    link = Some(Link {
                        mirror: found.mirror.clone(),
                        logical: entry.path.clone(),
                        target: found.target,
                    });
                    Place::Found(Located {
                        target: found.mirror,
                        jail: None,
                        case_insensitive: true,
                    })
                }
                Some(_) => Place::Ignored,
                None => Place::Missing,
            },
            _ => locate(&envs, &entry.path).map_or(Place::Missing, Place::Found),
        };
        let Located {
            target,
            jail,
            case_insensitive,
        } = match place {
            Place::Found(located) => located,
            Place::Ignored => {
                ignored.push(entry.path.clone());
                planned.push(PlannedFile::ignored(entry.clone()));
                continue;
            }
            Place::Missing => {
                if matches!(host, Host::Linux(_)) && is_windows_token(entry.path.root()) {
                    prefix_missing = true;
                } else {
                    blockers.push(Blocker::Unresolvable(entry.path.clone()));
                }
                planned.push(PlannedFile::unresolved(entry.clone()));
                continue;
            }
        };
        let leaves = envs
            .iter()
            .filter(|_| only_shared)
            .filter_map(|env| env.root_dir(entry.path.root()))
            .find_map(|root| link_below(root, &target));
        if let Some(leaves) = leaves {
            blockers.push(Blocker::Symlink(leaves));
        }
        let key = if case_insensitive {
            target.to_string_lossy().to_lowercase()
        } else {
            target.to_string_lossy().into_owned()
        };
        if let Some(first) = targets.insert(key, entry.path.clone()) {
            blockers.push(Blocker::SameTarget {
                first,
                second: entry.path.clone(),
            });
        }
        let mut file = PlannedFile {
            entry: entry.clone(),
            target: Some(target.clone()),
            action: FileAction::Add,
            existing: None,
            jail: jail.clone(),
        };
        match files::inspect_target(&target, jail.as_deref()) {
            Ok(TargetState::Absent) => {}
            Ok(TargetState::File { size, mtime_ns }) => {
                let same = size == entry.size && hashes.get(&target)? == Some(entry.sha256);
                // Un réglage de cet appareil n'est écrit que s'il manque ici.
                file.action = if same || class == FileClass::DeviceLocal {
                    FileAction::Same
                } else {
                    FileAction::Replace
                };
                file.existing = Some(TargetState::File { size, mtime_ns });
            }
            Err(blocker) => blockers.push(blocker),
        }
        if file.action != FileAction::Same {
            links.extend(link);
        }
        planned.push(file);
    }
    if prefix_missing {
        blockers.push(Blocker::PrefixNeeded);
    }
    let mut wine: Vec<&Target> = links
        .iter()
        .map(|l| &l.target)
        .filter(|t| matches!(t, Target::Wine { .. }))
        .collect();
    wine.dedup();
    if wine.into_iter().any(registry::in_use) && !blockers.contains(&Blocker::GameRunning) {
        blockers.push(Blocker::GameRunning);
    }

    let version_paths: BTreeSet<&str> = entries.iter().map(|e| e.path.as_str()).collect();
    let (local_saves, local) = local_saves(
        &game,
        &mut hashes,
        [Some(&entries), head_entries.as_ref(), known_head.as_ref()],
    )?;
    let mut removals = Vec::new();
    let base = known_head.as_deref().unwrap_or_default();
    if options.retrieval {
        let changed_here = game.classes.has_saves(&local) && !game.classes.same_saves(base, &local);
        let mut changed = changed_here || !state.queued_for(&game.key)?.is_empty();
        // Le scan peut manquer des fichiers : un fichier remplacé doit avoir un contenu que le serveur garde déjà.
        let in_base: BTreeSet<Sha256> = base.iter().map(|e| e.sha256).collect();
        for file in planned.iter().filter(|f| f.action == FileAction::Replace) {
            if changed {
                break;
            }
            if let Some(target) = &file.target {
                changed = hashes.get(target)?.is_none_or(|hash| !in_base.contains(&hash));
            }
        }
        if changed {
            blockers.push(Blocker::LocalChanged);
        }
    }
    if options.retrieval || options.prune {
        // Une clé de registre absente de la version n'est jamais supprimée : un appareil plus ancien ne l'efface pas.
        for entry in base
            .iter()
            .filter(|e| !version_paths.contains(e.path.as_str()) && is_file_path(&e.path))
            .filter(|e| game.classes.removable(&e.path))
        {
            let Some(Located { target, jail, .. }) = locate(&envs, &entry.path) else {
                continue;
            };
            // Même fichier sous une autre casse (Windows, exFAT) : la version vient de le remplacer.
            let folded = target.to_string_lossy().to_lowercase();
            if planned.iter().any(|f| {
                f.existing.is_some()
                    && f.target
                        .as_ref()
                        .is_some_and(|t| t.to_string_lossy().to_lowercase() == folded)
            }) {
                continue;
            }
            match files::inspect_target(&target, jail.as_deref()) {
                Ok(TargetState::Absent) => {}
                Ok(existing @ TargetState::File { .. }) => {
                    if hashes.get(&target)? == Some(entry.sha256) {
                        removals.push(PlannedRemoval {
                            entry: entry.clone(),
                            target,
                            existing,
                            jail,
                        });
                    } else if options.retrieval && !blockers.contains(&Blocker::LocalChanged) {
                        blockers.push(Blocker::LocalChanged);
                    }
                }
                Err(blocker) => blockers.push(blocker),
            }
        }
    }
    let kept = game
        .files
        .iter()
        .filter(|f| !version_paths.contains(f.logical.as_str()) && f.path.is_file())
        .filter(|f| !removals.iter().any(|r| r.target == f.path))
        .map(|f| f.path.clone())
        .collect();
    let known: Vec<&SaveLocation> = game
        .save_locations
        .iter()
        .filter(|l| !(unattended && l.on_shared_root(&envs)))
        .collect();
    let unusual = unusual_files(
        &game,
        (!game.save_locations.is_empty()).then_some(known.as_slice()),
        &planned,
        &removals,
    );
    if unattended {
        let nothing_to_place = base.is_empty() && !game.classes.has_saves(&entries);
        if game.save_locations.is_empty() || nothing_to_place && game.classes.has_elsewhere(&entries) {
            blockers.push(Blocker::UnknownLocations);
        } else if !unusual.is_empty() || !ignored.is_empty() {
            blockers.push(Blocker::UnusualFiles(unusual.len() + ignored.len()));
        }
    }

    Ok(RestorePlan {
        game: game.key.clone(),
        game_name: game.name.clone(),
        version,
        server_head,
        files: planned,
        removals,
        unusual,
        ignored,
        kept,
        local_saves,
        blockers,
        options,
        detected: game,
        head_entries,
        entries,
        registry: links,
        base: None,
        aside: None,
    })
}

/// Clé du manifeste de ce jeu ici, même à la main : pas un fichier d'un dossier de saves qui contiendrait le cache.
fn is_known(game: &DetectedGame, mirror: &Path) -> bool {
    game.save_locations
        .iter()
        .any(|l| l.pattern.is_empty() && l.root == mirror)
}

fn is_file_path(path: &LogicalPath) -> bool {
    !matches!(path.root(), RootToken::WinRegistry | RootToken::Other(_))
}

/// Sans dossiers connus (jeu trouvé par déduction), seuls les programmes sont signalés : tout le reste serait suspect.
fn unusual_files(
    game: &DetectedGame,
    locations: Option<&[&SaveLocation]>,
    planned: &[PlannedFile],
    removals: &[PlannedRemoval],
) -> Vec<UnusualFile> {
    planned
        .iter()
        .filter_map(|f| Some((&f.entry.path, f.target.as_ref()?, f.action != FileAction::Same)))
        .chain(removals.iter().map(|r| (&r.entry.path, &r.target, true)))
        .filter_map(|(path, target, changes)| {
            let program = is_file_path(path) && is_program_name(path.file_name()) && !named_by_a_rule(game, path);
            let reason = if changes && (program || executable_bit(target)) {
                UnusualReason::Program
            } else if locations.is_some_and(|known| !known.iter().any(|l| l.contains(target)))
                || is_short_name(path, target)
            {
                UnusualReason::OutsideSaves
            } else {
                return None;
            };
            Some(UnusualFile {
                path: path.clone(),
                target: target.clone(),
                reason,
            })
        })
        .collect()
}

/// `SAUVEG~1` désigne un autre dossier sous Windows : le chemin affiché ne serait pas celui qui est écrit. Seule compte
/// la partie qui vient de la version : un dossier de cet appareil peut avoir un nom court (`C:\Users\JEANDU~1`).
fn is_short_name(path: &LogicalPath, target: &Path) -> bool {
    target
        .ancestors()
        .take(path.components().count())
        .filter_map(|path| Some((path, path.file_name()?.to_str()?)))
        .filter(|(_, name)| {
            let (stem, ext) = name.split_once('.').unwrap_or((name, ""));
            let digits = stem.rsplit_once('~').map(|(_, digits)| digits).unwrap_or_default();
            stem.len() <= 8 && ext.len() <= 3 && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
        })
        .any(|(path, name)| {
            fs::canonicalize(path).is_ok_and(|real| {
                real.file_name()
                    .is_none_or(|real| !real.to_string_lossy().eq_ignore_ascii_case(name))
            })
        })
}

/// `*.rpy` peut être un script ou une partie enregistrée : la règle de ce jeu tranche, si elle écrit l'extension.
fn named_by_a_rule(game: &DetectedGame, path: &LogicalPath) -> bool {
    let name = path.file_name();
    name.rsplit_once('.')
        .is_some_and(|(_, ext)| SCRIPT_OR_SAVE.contains(&ext.to_lowercase().as_str()))
        && game.classes.local_rule_names(path)
}

#[cfg(unix)]
fn executable_bit(target: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::symlink_metadata(target).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn executable_bit(_: &Path) -> bool {
    false
}

enum Place {
    Found(Located),
    Missing,
    Ignored,
}

struct Located {
    target: PathBuf,
    jail: Option<PathBuf>,
    case_insensitive: bool,
}

fn locate(envs: &[Environment], path: &LogicalPath) -> Option<Located> {
    envs.iter().find_map(|env| {
        let target = env.resolve(path)?;
        target.is_absolute().then(|| Located {
            jail: env
                .jail()
                .filter(|jail| target.starts_with(jail))
                .map(Path::to_path_buf),
            case_insensitive: env.kind().case_insensitive(),
            target,
        })
    })
}

fn is_windows_token(token: &RootToken) -> bool {
    matches!(
        token,
        RootToken::WinAppData
            | RootToken::WinLocalAppData
            | RootToken::WinLocalAppDataLow
            | RootToken::WinDocuments
            | RootToken::WinPublic
            | RootToken::WinProgramData
            | RootToken::WinDir
            | RootToken::WinRegistry
    )
}

fn local_saves(
    game: &DetectedGame,
    hashes: &mut Hashes<'_>,
    known: [Option<&Vec<Entry>>; 3],
) -> Result<(LocalSaves, Vec<Entry>), RestoreError> {
    let mut local = Vec::new();
    for file in &game.files {
        let Ok(metadata) = fs::metadata(&file.path) else {
            continue;
        };
        let Some(sha256) = hashes.get(&file.path)? else {
            continue;
        };
        local.push(Entry {
            path: file.logical.clone(),
            sha256,
            size: metadata.len(),
            mtime_ms: metadata
                .modified()
                .map(UnixMillis::from_system_time)
                .unwrap_or_default(),
        });
    }
    if local.is_empty() {
        return Ok((LocalSaves::None, local));
    }
    let on_server = known
        .into_iter()
        .flatten()
        .any(|entries| game.classes.same_saves(entries, &local));
    let saves = if on_server {
        LocalSaves::OnServer
    } else {
        LocalSaves::NotOnServer
    };
    Ok((saves, local))
}

struct Hashes<'s> {
    state: &'s LocalState,
    known: HashMap<PathBuf, Option<Sha256>>,
}

impl<'s> Hashes<'s> {
    fn new(state: &'s LocalState) -> Self {
        Self {
            state,
            known: HashMap::new(),
        }
    }

    fn get(&mut self, path: &Path) -> Result<Option<Sha256>, RestoreError> {
        if let Some(known) = self.known.get(path) {
            return Ok(*known);
        }
        let hash = hash_with_cache(self.state, path)?;
        self.known.insert(path.to_path_buf(), hash);
        Ok(hash)
    }
}

pub(crate) fn hash_with_cache(state: &LocalState, path: &Path) -> Result<Option<Sha256>, RestoreError> {
    let context = || format!("lecture de {}", path.display());
    let before = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(RestoreError::Io {
                context: context(),
                source,
            });
        }
    };
    let modified = before.modified().map_err(|source| RestoreError::Io {
        context: context(),
        source,
    })?;
    if let Some(hash) = state.cached_hash(path, before.len(), modified)? {
        return Ok(Some(hash));
    }
    let (hash, size) = match files::hash_file(path) {
        Ok(done) => done,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(RestoreError::Io {
                context: context(),
                source,
            });
        }
    };
    let unchanged =
        fs::metadata(path).is_ok_and(|after| after.len() == size && after.modified().ok() == Some(modified));
    if unchanged && size == before.len() && !is_racy(modified, RACY_WINDOW) {
        state.store_hash(path, size, modified, &hash)?;
    }
    Ok(Some(hash))
}
