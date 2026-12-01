use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use savesync_core::Sha256;
use savesync_core::registry::{RegistryExport, RegistryKeyPath};

use super::apply::Staged;
use super::safety::Pending;
use super::{Blocker, RestoreError};
use crate::registry::wine::{self, Edit, MergeError};
use crate::registry::{Link, RegistryAccess, Target, build_export};

pub(crate) const USER_REG_COPY: &str = "user.reg";

#[derive(Debug)]
pub(crate) struct Change {
    target: Target,
    key: RegistryKeyPath,
    before: Option<(Sha256, RegistryExport)>,
    after: Option<RegistryExport>,
}

/// L'état d'avant vient de la copie de sécurité, l'état visé des fichiers préparés : rien n'est relu du réseau.
pub(crate) fn changes(links: &[Link], staged: &Staged, pending: &Pending) -> Result<Vec<Change>, RestoreError> {
    let mut changes = Vec::new();
    for link in links {
        let key = RegistryKeyPath::from_logical(&link.logical).map_err(|e| invalid(&link.logical.to_string(), &e))?;
        let after = if let Some(write) = staged.writes.iter().find(|w| w.target == link.mirror) {
            Some(read_export(&write.temp, &key)?)
        } else if staged.removes.iter().any(|r| r.target == link.mirror) {
            None
        } else {
            continue;
        };
        let before = match pending.saved_for(&link.mirror) {
            Some(saved) => Some((saved.sha256, read_export(&pending.dir.join(&saved.stored), &key)?)),
            None => None,
        };
        changes.push(Change {
            target: link.target.clone(),
            key,
            before,
            after,
        });
    }
    Ok(changes)
}

/// Le contenu d'une version ne peut viser que la clé que son chemin désigne.
fn read_export(path: &Path, key: &RegistryKeyPath) -> Result<RegistryExport, RestoreError> {
    let bytes = fs::read(path).map_err(|source| RestoreError::Io {
        context: format!("lecture de {}", path.display()),
        source,
    })?;
    let export = RegistryExport::parse(&bytes).map_err(|e| invalid(&key.to_string(), &e))?;
    if !export.root().same_key(key) {
        return Err(invalid(&key.to_string(), &"clé différente de son emplacement"));
    }
    Ok(export)
}

fn invalid(what: &str, error: &dyn std::fmt::Display) -> RestoreError {
    RestoreError::Io {
        context: format!("registre : {what}"),
        source: io::Error::new(io::ErrorKind::InvalidData, error.to_string()),
    }
}

struct Failure {
    error: RestoreError,
    /// Faux si l'état d'avant n'a pas pu être remis.
    clean: bool,
}

fn groups(changes: &[Change]) -> Vec<(&Target, Vec<&Change>)> {
    let mut groups: Vec<(&Target, Vec<&Change>)> = Vec::new();
    for change in changes {
        match groups.iter_mut().find(|(target, _)| *target == &change.target) {
            Some((_, group)) => group.push(change),
            None => groups.push((&change.target, vec![change])),
        }
    }
    groups
}

/// Rien n'est écrit si le registre a changé depuis l'aperçu ; un échec remet l'état d'avant.
pub(crate) fn apply(access: &RegistryAccess, changes: &[Change], safety_dir: &Path) -> Result<(), RestoreError> {
    let groups = groups(changes);
    for (index, (target, group)) in groups.iter().enumerate() {
        let result = match target {
            Target::Windows => apply_windows(access, group, true),
            Target::Wine { compat } => apply_wine(compat, group, true, Some(&safety_dir.join(USER_REG_COPY))),
        };
        if let Err(Failure { error, mut clean }) = result {
            for (target, group) in groups[..index].iter().rev() {
                clean &= revert_group(access, target, group).is_ok();
            }
            return Err(if clean {
                error
            } else {
                RestoreError::RollbackFailed {
                    cause: Box::new(error),
                    safety_copy: safety_dir.to_path_buf(),
                }
            });
        }
    }
    Ok(())
}

pub(crate) fn revert(access: &RegistryAccess, changes: &[Change]) -> bool {
    groups(changes)
        .iter()
        .rev()
        .all(|(target, group)| revert_group(access, target, group).is_ok())
}

fn revert_group(access: &RegistryAccess, target: &Target, group: &[&Change]) -> Result<(), ()> {
    let result = match target {
        Target::Windows => apply_windows(access, group, false),
        Target::Wine { compat } => apply_wine(compat, group, false, None),
    };
    result.map_err(|_| ())
}

fn states(change: &Change, forward: bool) -> (Option<Sha256>, Option<&RegistryExport>) {
    let before = change.before.as_ref();
    let after = change.after.as_ref();
    if forward {
        (before.map(|(hash, _)| *hash), after)
    } else {
        (after.map(RegistryExport::sha256), before.map(|(_, export)| export))
    }
}

fn current_windows(access: &RegistryAccess, key: &RegistryKeyPath) -> io::Result<Option<Sha256>> {
    Ok(access
        .windows()
        .read(key)?
        .map(|raw| build_export(key, raw).export.sha256()))
}

fn apply_windows(access: &RegistryAccess, group: &[&Change], forward: bool) -> Result<(), Failure> {
    let registry = access.windows();
    let failed = |key: &RegistryKeyPath, source: io::Error, clean: bool| Failure {
        error: RestoreError::Io {
            context: format!("écriture de {key}"),
            source,
        },
        clean,
    };
    for change in group {
        let (expected, _) = states(change, forward);
        let current = current_windows(access, &change.key).map_err(|e| failed(&change.key, e, true))?;
        if current != expected {
            return Err(Failure {
                error: RestoreError::Changed(PathBuf::from(change.key.to_string())),
                clean: true,
            });
        }
    }
    for (index, change) in group.iter().enumerate() {
        let (_, target) = states(change, forward);
        let written = registry.write(&change.key, target).and_then(|()| {
            if current_windows(access, &change.key)? == target.map(RegistryExport::sha256) {
                Ok(())
            } else {
                Err(io::Error::other("le registre relu ne correspond pas à la version"))
            }
        });
        if let Err(error) = written {
            let clean = group[..=index].iter().rev().all(|done| {
                let (_, previous) = states(done, !forward);
                registry.write(&done.key, previous).is_ok()
            });
            return Err(failed(&change.key, error, clean));
        }
    }
    Ok(())
}

fn apply_wine(compat: &Path, group: &[&Change], forward: bool, safety_copy: Option<&Path>) -> Result<(), Failure> {
    let edits: Vec<Edit<'_>> = group
        .iter()
        .map(|change| {
            let (expected, export) = states(change, forward);
            Edit {
                key: &change.key,
                expected,
                export,
            }
        })
        .collect();
    let user_reg = wine::user_reg(compat);
    wine::merge(compat, &edits, safety_copy).map_err(|error| match error {
        MergeError::InUse => Failure {
            error: RestoreError::Blocked(vec![Blocker::GameRunning]),
            clean: true,
        },
        MergeError::Unreadable => Failure {
            error: RestoreError::Io {
                context: format!("lecture de {}", user_reg.display()),
                source: io::Error::new(io::ErrorKind::InvalidData, "registre de Wine illisible"),
            },
            clean: true,
        },
        MergeError::Changed(what) => Failure {
            error: RestoreError::Changed(PathBuf::from(what)),
            clean: true,
        },
        MergeError::Integrity => Failure {
            error: RestoreError::Integrity(user_reg.clone()),
            clean: false,
        },
        MergeError::Io(source) => Failure {
            error: RestoreError::Io {
                context: format!("écriture de {}", user_reg.display()),
                source,
            },
            clean: true,
        },
    })
}
