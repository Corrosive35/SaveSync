use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use savesync_core::api::SnapshotSummary;
use savesync_core::logical_path::case_collisions;
use savesync_core::snapshot::Entry;
use savesync_core::{LogicalPath, RootToken, Sha256, UnixMillis};

use super::files::{self, TargetState};
use super::{
    Blocker, FileAction, LocalSaves, PlannedFile, PlannedRemoval, RestoreError, RestoreOptions, RestorePlan,
    UnusualFile, UnusualReason, is_program_name,
};
use crate::detect::{DetectedGame, EnvKind, Environment, Host};
use crate::engine::prepare::{is_racy, same_content};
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
        for entry in &entries {
            if let Some(issue) = entry.path.windows_issues().into_iter().next() {
                blockers.push(Blocker::WindowsName {
                    path: entry.path.clone(),
                    issue,
                });
            }
        }
        for collision in case_collisions(entries.iter().map(|e| &e.path)) {
            blockers.push(Blocker::CaseCollision(collision));
        }
    }

    let mut hashes = Hashes::new(state);
    let mut targets: BTreeMap<String, LogicalPath> = BTreeMap::new();
    let mut prefix_missing = false;
    let mut planned = Vec::with_capacity(entries.len());
    for entry in &entries {
        let Some((env, target)) = resolve(&envs, &entry.path) else {
            if matches!(host, Host::Linux(_)) && is_windows_token(entry.path.root()) {
                prefix_missing = true;
            } else {
                blockers.push(Blocker::Unresolvable(entry.path.clone()));
            }
            planned.push(PlannedFile::unresolved(entry.clone()));
            continue;
        };
        let jail = env
            .jail()
            .filter(|jail| target.starts_with(jail))
            .map(Path::to_path_buf);
        let key = if env.kind().case_insensitive() {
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
                file.action = if same { FileAction::Same } else { FileAction::Replace };
                file.existing = Some(TargetState::File { size, mtime_ns });
            }
            Err(blocker) => blockers.push(blocker),
        }
        planned.push(file);
    }
    if prefix_missing {
        blockers.push(Blocker::PrefixMissing);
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
        let mut changed = !(local.is_empty() || same_content(base, &local)) || !state.queued_for(&game.key)?.is_empty();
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
        for entry in base.iter().filter(|e| !version_paths.contains(e.path.as_str())) {
            let Some((env, target)) = resolve(&envs, &entry.path) else {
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
            let jail = env
                .jail()
                .filter(|jail| target.starts_with(jail))
                .map(Path::to_path_buf);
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
    let unusual = unusual_files(&game, &planned, &removals);
    if options.retrieval || options.guarded {
        if game.save_locations.is_empty() {
            blockers.push(Blocker::UnknownLocations);
        } else if !unusual.is_empty() {
            blockers.push(Blocker::UnusualFiles(unusual.len()));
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
        kept,
        local_saves,
        blockers,
        options,
        detected: game,
        head_entries,
        entries,
    })
}

/// Sans dossiers connus (jeu trouvé par déduction), seuls les programmes sont signalés : tout le reste serait suspect.
fn unusual_files(game: &DetectedGame, planned: &[PlannedFile], removals: &[PlannedRemoval]) -> Vec<UnusualFile> {
    let known = !game.save_locations.is_empty();
    planned
        .iter()
        .filter_map(|f| Some((&f.entry.path, f.target.as_ref()?)))
        .chain(removals.iter().map(|r| (&r.entry.path, &r.target)))
        .filter_map(|(path, target)| {
            let reason = if is_program_name(path.file_name()) || executable_bit(target) {
                UnusualReason::Program
            } else if known && !game.save_locations.iter().any(|l| l.contains(target)) {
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

#[cfg(unix)]
fn executable_bit(target: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::symlink_metadata(target).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn executable_bit(_: &Path) -> bool {
    false
}

fn resolve<'e>(envs: &'e [Environment], path: &LogicalPath) -> Option<(&'e Environment, PathBuf)> {
    envs.iter().find_map(|env| {
        let target = env.resolve(path)?;
        target.is_absolute().then_some((env, target))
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
    let on_server = known.into_iter().flatten().any(|entries| same_content(entries, &local));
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
