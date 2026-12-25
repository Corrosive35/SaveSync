use std::sync::Arc;

use savesync_core::api::{GameSummary, ListSnapshotsQuery, SnapshotSummary, UpdateSnapshotRequest};
use savesync_core::snapshot::Entry;
use savesync_core::{GameKey, RootToken, SnapshotReason, UnixMillis};

use super::decide::Hold;
use super::{SyncMode, SyncOutcome, Syncer, local_entries};
use crate::detect::steam;
use crate::detect::{DetectedGame, FileClass, FileClasses, GameSource};
use crate::engine::{BackupOutcome, Engine, EngineError, SkipReason};
use crate::restore::{AsideInfo, Blocker, FileAction, RestoreError, RestorePlan};
use crate::state::{AsideKind, BRIEF_LOCK_WAIT, KnownHead, LocalState};

pub const LABEL_TAKEN: &str = "Fichiers repris";

pub fn found_label(device: &str) -> String {
    format!("Fichiers trouvés sur {device}")
}

fn device_name(state: &LocalState) -> String {
    state
        .server_link()
        .ok()
        .flatten()
        .map_or_else(|| "cet appareil".into(), |link| link.device_name)
}

pub(crate) fn installing(game: &DetectedGame) -> bool {
    match (game.source, game.steam_appid, &game.install_dir) {
        (GameSource::Steam, Some(appid), Some(dir)) => steam::installing(dir, appid),
        _ => false,
    }
}

fn downloading(game: &DetectedGame) -> bool {
    match (game.source, game.steam_appid, &game.install_dir) {
        (GameSource::Steam, Some(appid), Some(dir)) => steam::downloading(dir, appid),
        _ => false,
    }
}

/// Un fichier livré par Steam dans le dossier du jeu remplacerait la version mise en place.
pub(crate) fn touches_base_while_downloading(game: &DetectedGame, plan: &RestorePlan) -> bool {
    let base = |path: &savesync_core::LogicalPath| matches!(path.root(), RootToken::Base);
    downloading(game)
        && (plan
            .files
            .iter()
            .any(|f| f.action != FileAction::Same && base(&f.entry.path))
            || plan.removals.iter().any(|r| base(&r.entry.path)))
}

/// Fichiers d'ici sans version connue ici, différents de la tête : ce que la table en fait.
pub(crate) enum Found {
    /// Le serveur garde déjà ces fichiers.
    Recover(Box<(SnapshotSummary, Vec<Entry>)>),
    /// Partie jouée ici, ou mise en place impossible : les deux parties sont gardées, rien n'est écrasé.
    BothKept,
    SetAside(Box<AsidePlan>),
    Wait(Hold),
}

#[derive(Debug, Clone)]
pub(crate) struct AsidePlan {
    pub found: Vec<Entry>,
    pub steam_cloud: bool,
    /// Déjà envoyée par cet appareil : une coupure avant la mise en place ne fait pas perdre la copie d'un an.
    pub sent: Option<SnapshotSummary>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DryRun {
    Ready,
    SteamCloud,
    Wait(Hold),
    Fails,
}

/// Version du serveur qui a déjà le contenu d'ici.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kept {
    No,
    /// Mise de côté envoyée par cet appareil, pas encore mise en place.
    OwnAside,
    Other,
}

/// Ce que la table sait d'un jeu sans version connue ici, avant l'essai de mise en place.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Facts {
    pub kept: Kept,
    pub played_here: bool,
    pub auto: bool,
    pub choice_pending: bool,
    pub first_link_pending: bool,
    /// Lancement du jeu ou choix donné dans l'app pour ce jeu : la réponse par défaut s'applique sans attendre.
    pub launching: bool,
    pub installing: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Table {
    Recover,
    BothKept,
    Wait(Hold),
    /// Essayer la mise en place, sans rien écrire, puis conclure avec `after_dry_run`.
    TrySetAside,
}

pub(crate) fn table(facts: Facts) -> Table {
    if facts.kept == Kept::Other {
        return Table::Recover;
    }
    if facts.played_here || !facts.auto {
        return Table::BothKept;
    }
    if facts.choice_pending {
        return Table::Wait(Hold::ChoicePending);
    }
    if facts.first_link_pending && !facts.launching {
        return Table::Wait(Hold::FirstLinkPending);
    }
    if facts.installing {
        return Table::Wait(Hold::Installing);
    }
    Table::TrySetAside
}

pub(crate) fn after_dry_run(dry: DryRun) -> Result<bool, Option<Hold>> {
    match dry {
        DryRun::Ready => Ok(false),
        DryRun::SteamCloud => Ok(true),
        DryRun::Wait(hold) => Err(Some(hold)),
        DryRun::Fails => Err(None),
    }
}

impl Syncer<'_> {
    pub(super) async fn without_base(
        &self,
        game: &DetectedGame,
        summary: &GameSummary,
        local: &[Entry],
        mode: SyncMode,
    ) -> Result<Found, RestoreError> {
        let state = Arc::clone(self.state());
        let device = state.server_link()?.map(|link| link.device_id);
        let mut sent = None;
        let mut kept = Kept::No;
        if let Some((version, entries)) = self.kept_version(summary, local, &game.classes).await? {
            if !device.is_some_and(|device| is_own_aside(&version, device)) {
                return Ok(Found::Recover(Box::new((version, entries))));
            }
            kept = Kept::OwnAside;
            sent = Some(version);
        }
        let facts = Facts {
            kept,
            played_here: state.played_here(&game.key)? || self.engine.played_since_link(game)?,
            auto: state.auto_retrieve()?,
            choice_pending: state.choices_pending()?.contains(&game.key),
            first_link_pending: state.first_link_pending(UnixMillis::now())?,
            launching: matches!(mode, SyncMode::BeforeLaunch { .. } | SyncMode::Answered),
            installing: installing(game),
        };
        match table(facts) {
            Table::Recover | Table::BothKept => return Ok(Found::BothKept),
            Table::Wait(hold) => return Ok(Found::Wait(hold)),
            Table::TrySetAside => {}
        }
        Ok(
            match after_dry_run(self.dry_run(game, summary, local.to_vec(), mode).await?) {
                Ok(steam_cloud) => Found::SetAside(Box::new(AsidePlan {
                    found: local.to_vec(),
                    steam_cloud,
                    sent,
                })),
                Err(Some(hold)) => Found::Wait(hold),
                Err(None) => Found::BothKept,
            },
        )
    }

    /// « Celle de cet appareil » : la tête devient la dernière version connue, puis la partie d'ici part par-dessus.
    pub async fn keep_here(&self, game: &DetectedGame, summary: &GameSummary) -> Result<BackupOutcome, RestoreError> {
        let Some(head) = &summary.head else {
            return Ok(self.engine.backup(game, SnapshotReason::Manual).await?);
        };
        let entries = self.restorer.version_entries(head).await?;
        {
            let Some(_lock) = self.state().lock_game_within(&game.key, BRIEF_LOCK_WAIT).await? else {
                return Err(RestoreError::Busy);
            };
            self.state().set_head(
                &game.key,
                &KnownHead {
                    snapshot_id: head.id,
                    seq: head.seq,
                    entries,
                    updated_at_ms: UnixMillis::now(),
                },
            )?;
            // Choix de l'utilisateur : un emplacement tout juste suivi part aussi par-dessus, sans nouveau conflit.
            self.state().update_shared(&game.key, |shared| {
                shared
                    .unfollowed
                    .joining
                    .retain(|path| !game.shared.joining.iter().any(|f| f.logical.as_str() == path));
            })?;
        }
        Ok(self.engine.backup(&game.joined_here(), SnapshotReason::Manual).await?)
    }

    /// Une version que le serveur garde a ce contenu, journaux mis à part (première page seulement) : une version
    /// d'avant le tri des fichiers peut contenir un journal que le local n'a plus.
    async fn kept_version(
        &self,
        summary: &GameSummary,
        local: &[Entry],
        classes: &FileClasses,
    ) -> Result<Option<(SnapshotSummary, Vec<Entry>)>, RestoreError> {
        let client = self.engine.client();
        let list = client
            .snapshots(&summary.key, &ListSnapshotsQuery::default())
            .await?
            .snapshots;
        let kept: Vec<&Entry> = local
            .iter()
            .filter(|e| classes.class(&e.path) != FileClass::Junk)
            .collect();
        let size: u64 = kept.iter().map(|e| e.size).sum();
        let head = summary.head.as_ref().map(|h| h.id);
        for version in list {
            if Some(version.id) == head || version.file_count < kept.len() as u64 || version.total_size < size {
                continue;
            }
            let entries = self.restorer.version_entries(&version).await?;
            if classes.same_except_junk(&entries, local) {
                return Ok(Some((version, entries)));
            }
        }
        Ok(None)
    }

    /// La récupération pourrait se faire maintenant, avec `base` comme dernière version connue.
    async fn dry_run(
        &self,
        game: &DetectedGame,
        summary: &GameSummary,
        base: Vec<Entry>,
        mode: SyncMode,
    ) -> Result<DryRun, RestoreError> {
        let state = self.state();
        if game.truncated || game.key_collision || summary.needs_review || !state.queued_for(&game.key)?.is_empty() {
            return Ok(DryRun::Fails);
        }
        // Rien ne dit si le jeu est ouvert : il attend son lancement ou la réponse donnée dans l'app.
        if matches!(mode, SyncMode::Background { .. }) && !self.restorer.watches(game) {
            return Ok(DryRun::Wait(Hold::Unwatched));
        }
        if matches!(mode, SyncMode::Background { running: true, .. }) {
            return Ok(DryRun::Wait(Hold::Running));
        }
        let plan = self.restorer.plan_aside(game, summary, base, None).await?;
        let running = |b: &Blocker| matches!(b, Blocker::GameRunning | Blocker::RunningUnknown(_));
        Ok(if plan.blockers.is_empty() {
            DryRun::Ready
        } else if plan.blockers.iter().all(|b| running(b) || *b == Blocker::SteamCloud) {
            if plan.blockers.iter().any(running) {
                DryRun::Wait(Hold::Running)
            } else {
                DryRun::SteamCloud
            }
        } else {
            DryRun::Fails
        })
    }

    /// Envoi direct de la mise de côté puis préparation de la mise en place ; rien n'est écrit chez le jeu ici.
    pub(super) async fn prepare_aside(
        &self,
        game: &DetectedGame,
        summary: &GameSummary,
        plan: AsidePlan,
    ) -> Result<super::Step, RestoreError> {
        use super::Step;
        let AsidePlan {
            found,
            steam_cloud,
            sent,
        } = plan;
        let kind = AsideKind::Leftovers;
        let state = Arc::clone(self.state());
        let Some(lock) = state.lock_game_within(&game.key, BRIEF_LOCK_WAIT).await? else {
            return Ok(Step::Done(SyncOutcome::Held(Hold::Busy)));
        };
        if !game.classes.same_saves(&local_entries(&state, game).await?, &found) {
            return Ok(Step::Done(SyncOutcome::Held(Hold::Busy)));
        }
        let version = match sent {
            Some(version) => version,
            None => {
                let Some(version) = self.engine.send_aside(game, &found, &lock).await? else {
                    return Ok(Step::Done(SyncOutcome::Held(Hold::Busy)));
                };
                let update = UpdateSnapshotRequest {
                    label: Some(found_label(&device_name(&state))),
                    pinned: None,
                };
                let _ = self
                    .engine
                    .client()
                    .update_snapshot(&game.key, &version.id, &update)
                    .await;
                version
            }
        };
        let done = Box::new(super::AsideDone {
            kind,
            version: version.clone(),
        });
        if steam_cloud {
            state.set_head(
                &game.key,
                &crate::state::KnownHead {
                    snapshot_id: version.id,
                    seq: version.seq,
                    entries: found,
                    updated_at_ms: UnixMillis::now(),
                },
            )?;
            return Ok(Step::Done(SyncOutcome::SetAside {
                done,
                then: Box::new(SyncOutcome::Held(Hold::SteamCloud)),
            }));
        }
        let info = AsideInfo { version, kind };
        let plan = self.restorer.plan_aside(game, summary, found, Some(info)).await?;
        let held = |then: SyncOutcome| {
            Step::Done(SyncOutcome::SetAside {
                done: done.clone(),
                then: Box::new(then),
            })
        };
        if !plan.blockers.is_empty() {
            return Ok(held(SyncOutcome::Blocked(plan.blockers)));
        }
        if touches_base_while_downloading(game, &plan) {
            return Ok(held(SyncOutcome::Held(Hold::Installing)));
        }
        match self.restorer.prepare_locked(&plan, lock).await {
            Ok(prepared) => Ok(Step::Ready(Box::new(prepared))),
            Err(RestoreError::Blocked(blockers)) => Ok(held(SyncOutcome::Blocked(blockers))),
            Err(RestoreError::Busy) => Ok(held(SyncOutcome::Held(Hold::Busy))),
            Err(error) => Err(error),
        }
    }
}

/// Jeu désinstallé dont il reste des fichiers (prefix seul) : gardés une fois par contenu, sans devenir l'actuelle.
pub async fn keep_uninstalled(engine: &Engine, game: &DetectedGame) -> Result<BackupOutcome, EngineError> {
    let state = engine.state();
    if game.installed || game.files.is_empty() || state.head(&game.key)?.is_some() {
        return engine.backup(game, SnapshotReason::Auto).await;
    }
    let local = local_entries(state, game)
        .await
        .map_err(|e| EngineError::Task(e.to_string()))?;
    if local.is_empty() {
        return Ok(BackupOutcome::UpToDate);
    }
    let summary = match engine.client().game(&game.key).await {
        Ok(summary) => summary,
        Err(_) => return Ok(BackupOutcome::Skipped(SkipReason::Examining)),
    };
    let Some(summary) = summary.filter(|s| s.head.is_some()) else {
        return engine.backup(game, SnapshotReason::Auto).await;
    };
    let list = engine
        .client()
        .snapshots(&summary.key, &ListSnapshotsQuery::default())
        .await?
        .snapshots;
    for version in &list {
        let entries = engine
            .client()
            .snapshot(&summary.key, &version.id)
            .await?
            .manifest
            .entries;
        if game.classes.same_except_junk(&entries, &local) {
            return Ok(BackupOutcome::UpToDate);
        }
    }
    let Some(lock) = state.lock_game_within(&game.key, BRIEF_LOCK_WAIT).await? else {
        return Ok(BackupOutcome::Skipped(SkipReason::Busy));
    };
    let Some(version) = engine.send_aside(game, &local, &lock).await? else {
        return Ok(BackupOutcome::Skipped(SkipReason::Busy));
    };
    let update = UpdateSnapshotRequest {
        label: Some(found_label(&device_name(state))),
        pinned: None,
    };
    let _ = engine.client().update_snapshot(&game.key, &version.id, &update).await;
    Ok(BackupOutcome::Sent(Box::new(crate::engine::SentVersion {
        restarted: false,
        session: None,
        snapshot: version,
        needs_review: false,
        blobs_sent: 0,
        bytes_sent: 0,
    })))
}

/// « Ne plus les garder » : seule la copie gardée ici est effacée ; la version reste sur le serveur.
pub fn forget_aside(state: &LocalState, game: &GameKey) -> Result<Option<crate::state::SetAside>, RestoreError> {
    let Some(aside) = state.set_aside(game)? else {
        return Ok(None);
    };
    if let Some(dir) = &aside.copy {
        crate::restore::forget_copy(dir).map_err(|source| RestoreError::Io {
            context: format!("effacement de {}", dir.display()),
            source,
        })?;
    }
    state.forget_set_aside(game)?;
    Ok(Some(aside))
}

pub fn copy_size(aside: &crate::state::SetAside) -> Option<u64> {
    let files = crate::restore::aside_entries(aside.copy.as_deref()?)?;
    Some(files.iter().map(|(entry, _)| entry.size).sum())
}

/// Jamais l'étiquette, que tout appareil peut changer.
pub fn is_own_aside(version: &SnapshotSummary, device: savesync_core::ids::DeviceId) -> bool {
    version.device == device && version.reason == SnapshotReason::PreRestore
}

pub(crate) fn newest(entries: &[Entry]) -> Option<i64> {
    entries.iter().map(|e| e.mtime_ms.0).filter(|ms| *ms > 0).max()
}

#[cfg(test)]
mod tests;
