use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use savesync_core::api::{GameSummary, ListSnapshotsQuery, SnapshotSummary, UpdateSnapshotRequest};
use savesync_core::snapshot::Entry;
use savesync_core::{GameKey, RootToken, Sha256, SnapshotId, SnapshotReason, UnixMillis};

use super::decide::Hold;
use super::{SyncMode, SyncOutcome, Syncer, local_entries};
use crate::detect::steam::{self, SteamUser};
use crate::detect::{DetectedGame, GameSource};
use crate::engine::prepare::same_content;
use crate::engine::watch::too_broad;
use crate::engine::{BackupOutcome, Engine, EngineError, SkipReason};
use crate::restore::{AsideInfo, Blocker, FileAction, RestoreError, RestorePlan, millis};
use crate::state::{AsideKind, BRIEF_LOCK_WAIT, Examination, LocalState, SeenFiles, StateError};

pub const LABEL_LEFTOVERS: &str = "Anciens fichiers trouvés à l'installation";
pub const LABEL_FIRST_LAUNCH: &str = "Partie du premier lancement";
pub const LABEL_UNINSTALLED: &str = "Anciens fichiers trouvés sur cet appareil";
pub const LABEL_TAKEN_LEFTOVERS: &str = "Anciens fichiers repris";
pub const LABEL_TAKEN_FIRST_LAUNCH: &str = "Partie du premier lancement reprise";

pub const MAX_FIRST_SESSION: Duration = Duration::from_secs(15 * 60);
pub const MAX_INSTALL_WAIT: Duration = Duration::from_secs(24 * 3600);
/// Marge pour une horloge décalée ou un double démarrage.
pub const CLOCK_MARGIN: Duration = Duration::from_secs(24 * 3600);
pub use crate::state::SEEN_GAP;
const UNINSTALLED_SENT: &str = "sync.uninstalled_sent";

pub fn label(kind: AsideKind) -> &'static str {
    match kind {
        AsideKind::Leftovers => LABEL_LEFTOVERS,
        AsideKind::FirstLaunch => LABEL_FIRST_LAUNCH,
    }
}

pub fn taken_label(kind: AsideKind) -> &'static str {
    match kind {
        AsideKind::Leftovers => LABEL_TAKEN_LEFTOVERS,
        AsideKind::FirstLaunch => LABEL_TAKEN_FIRST_LAUNCH,
    }
}

/// Pourquoi les fichiers trouvés ne sont pas ceux d'une installation neuve : les deux parties seront gardées.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotNew {
    AutoOff,
    ClockBehind,
    NotInstalledAfter,
    Sessions,
    SessionNotSeen,
    LongSession,
    RecentFile,
    UnknownDate,
    CreatedAfter,
    FileBefore,
    OtherAccount,
    NewFolder,
    CannotPutInPlace,
    StillDownloading,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    New(AsideKind),
    Wait(Hold),
    Not(NotNew),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileFacts {
    pub logical: String,
    pub modified_ms: Option<i64>,
    pub created_ms: Option<i64>,
    pub in_prefix: bool,
}

/// Tout ce que l'examen lit sur cet appareil, pour une décision sans accès au disque.
#[derive(Debug, Clone)]
pub struct Facts<'a> {
    pub exam: &'a Examination,
    pub now_ms: i64,
    pub auto_retrieve: bool,
    /// Dossier d'installation ou prefix créé après T0, date lisible.
    pub created_after: bool,
    pub prefix_created_ms: Option<i64>,
    pub downloading: bool,
    pub running: bool,
    pub files: &'a [FileFacts],
}

/// Sans disque ni serveur : le compte Steam et la mise en place possible se vérifient à part.
pub fn examine(facts: &Facts<'_>) -> Verdict {
    let exam = facts.exam;
    if !facts.auto_retrieve {
        return Verdict::Not(NotNew::AutoOff);
    }
    if facts.now_ms < exam.t0_ms {
        return Verdict::Not(NotNew::ClockBehind);
    }
    if !(exam.installing || facts.created_after) {
        return Verdict::Not(NotNew::NotInstalledAfter);
    }
    if facts.running {
        return Verdict::Wait(Hold::Running);
    }
    let session = match (exam.sessions, exam.session) {
        (0, _) => None,
        (1, Some(session)) if !session.complete => return Verdict::Not(NotNew::SessionNotSeen),
        (1, Some(session)) if session.duration_ms > millis(MAX_FIRST_SESSION) => {
            return Verdict::Not(NotNew::LongSession);
        }
        (1, Some(session)) => Some(session),
        (1, None) => return Verdict::Not(NotNew::SessionNotSeen),
        _ => return Verdict::Not(NotNew::Sessions),
    };
    let t0 = exam.t0_ms;
    for file in facts.files {
        match session {
            None => {
                let Some(modified) = file.modified_ms else {
                    return Verdict::Not(NotNew::UnknownDate);
                };
                if modified >= t0.saturating_sub(millis(CLOCK_MARGIN)) {
                    return Verdict::Not(NotNew::RecentFile);
                }
                if file.created_ms.is_some_and(|created| created > t0) {
                    return Verdict::Not(NotNew::CreatedAfter);
                }
            }
            Some(session) => {
                let during = |at: i64| session.start_ms <= at && at <= session.end_ms;
                // Un reste réécrit par renommage pendant la partie a une date de création neuve : le nom seul compte.
                if exam
                    .seen
                    .as_ref()
                    .is_some_and(|seen| seen.paths.contains(&file.logical))
                {
                    return Verdict::Not(NotNew::FileBefore);
                }
                let born = file.in_prefix && facts.prefix_created_ms.is_some_and(during);
                let absent = exam.seen.as_ref().is_some_and(|seen| seen.at_ms <= session.start_ms);
                match file.created_ms {
                    Some(created) if !during(created) && created > t0 => return Verdict::Not(NotNew::CreatedAfter),
                    Some(created) if !during(created) => return Verdict::Not(NotNew::FileBefore),
                    _ if !(born || absent) => return Verdict::Not(NotNew::FileBefore),
                    _ => {}
                }
            }
        }
    }
    // Sans partie vue, des fichiers livrés par Steam passeraient pour des restes ; un téléchargement figé n'attend pas.
    if session.is_none() && facts.downloading {
        let since = exam.appeared_ms.unwrap_or(t0);
        return if facts.now_ms > since.saturating_add(millis(MAX_INSTALL_WAIT)) {
            Verdict::Not(NotNew::StillDownloading)
        } else {
            Verdict::Wait(Hold::Installing)
        };
    }
    Verdict::New(if session.is_some() {
        AsideKind::FirstLaunch
    } else {
        AsideKind::Leftovers
    })
}

/// Compte Steam d'un chemin : `<root>/userdata/<compte>`, ou un dossier au nom d'un compte connu ici.
fn account_of(path: &str, known: &[SteamUser]) -> Option<u32> {
    let parts: Vec<&str> = path.split('/').collect();
    if let ["<root>", "userdata", id, ..] = parts.as_slice() {
        return Some(id.parse().unwrap_or(u32::MAX));
    }
    parts.iter().find_map(|part| {
        let number: u64 = part.parse().ok()?;
        known
            .iter()
            .find(|u| u64::from(u.account_id) == number || u.steam_id64() == number)
            .map(|u| u.account_id)
    })
}

/// Le compte actif est un fait local : la tête peut venir d'un appareil compromis qui couvrirait tous les comptes.
pub fn accounts_ok(found: &[Entry], head: &[Entry], users: &[SteamUser]) -> bool {
    let recent: Vec<u32> = users.iter().filter(|u| u.most_recent).map(|u| u.account_id).collect();
    let active = match recent.as_slice() {
        [one] => Some(*one),
        _ => None,
    };
    let foreign = |entry: &Entry| account_of(entry.path.as_str(), users).is_some_and(|id| Some(id) != active);
    if found.iter().chain(head).any(foreign) {
        return false;
    }
    let folder = |entry: &Entry| {
        let path = entry.path.as_str();
        path.rsplit_once('/').map_or("", |(dir, _)| dir).to_lowercase()
    };
    let head_folders: BTreeSet<String> = head.iter().map(folder).collect();
    found.iter().all(|entry| head_folders.contains(&folder(entry)))
}

fn steam_users(game: &DetectedGame) -> Vec<SteamUser> {
    if !game.steam_root.is_absolute() {
        return Vec::new();
    }
    steam::users(&game.steam_root, &mut Vec::new())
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

const LAUNCHER_DIRS: [&str; 8] = [
    "boilr",
    "steam-rom-manager",
    "steam rom manager",
    "steamrommanager",
    "heroic",
    "lutris",
    "legendary",
    "flatpak",
];

/// Le dossier d'un lanceur (raccourci créé par BoilR ou SRM) ou un dossier trop large n'appartient pas au jeu.
fn install_dirs(game: &DetectedGame, host: &crate::detect::Host) -> Vec<std::path::PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = &game.install_dir {
        let launcher = game.source == GameSource::NonSteam && {
            let text = dir.to_string_lossy().to_lowercase();
            LAUNCHER_DIRS.iter().any(|name| text.contains(name))
        };
        if !launcher && !too_broad(dir, host) {
            dirs.push(dir.clone());
        }
    }
    dirs.extend(game.proton_prefix.iter().filter(|p| !too_broad(p, host)).cloned());
    dirs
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

fn created_ms(path: &Path) -> Option<i64> {
    let created = std::fs::symlink_metadata(path).and_then(|m| m.created()).ok()?;
    Some(UnixMillis::from_system_time(created).0)
}

pub(crate) fn eligible(state: &LocalState, games: &[DetectedGame]) -> Result<BTreeMap<GameKey, bool>, StateError> {
    let watched: BTreeSet<GameKey> = state.examinations()?.into_iter().collect();
    let before = state.installed_games()?.unwrap_or_default();
    Ok(games
        .iter()
        .filter(|g| g.installed && g.source != GameSource::Manual)
        .map(|g| {
            let candidate = watched.contains(&g.key) || !before.contains(&g.key);
            (g.key.clone(), candidate && installing(g))
        })
        .collect())
}

pub(crate) enum Origin {
    Unknown(Option<NotNew>),
    OnServer(Box<(SnapshotSummary, Vec<Entry>)>),
    NewHere(Box<AsidePlan>),
    Wait(Hold),
}

#[derive(Debug, Clone)]
pub(crate) struct AsidePlan {
    pub kind: AsideKind,
    pub found: Vec<Entry>,
    pub steam_cloud: bool,
    /// Déjà envoyée par cet appareil : une coupure avant la mise en place ne fait pas perdre la copie d'un an.
    pub sent: Option<SnapshotSummary>,
}

/// Prefix pris dans une autre bibliothèque que l'appmanifest : celui d'une ancienne installation.
fn foreign_prefix(game: &DetectedGame) -> bool {
    let library = |path: &Path| {
        path.parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
            .map(Path::to_path_buf)
    };
    match (game.source, &game.install_dir, &game.proton_prefix) {
        (GameSource::Steam, Some(dir), Some(prefix)) => library(dir) != library(prefix),
        _ => false,
    }
}

enum DryRun {
    Ready,
    SteamCloud,
    Wait(Hold),
    Fails,
}

impl Syncer<'_> {
    /// Fichiers locaux sans version connue ici et différents de la tête : d'où viennent-ils ?
    pub(super) async fn origin(
        &self,
        game: &DetectedGame,
        summary: &GameSummary,
        local: &[Entry],
        head: &[Entry],
        mode: SyncMode,
    ) -> Result<Origin, RestoreError> {
        let state = Arc::clone(self.state());
        if !state.auto_retrieve()? {
            return Ok(Origin::Unknown(Some(NotNew::AutoOff)));
        }
        let users = steam_users(game);
        let device = state.server_link()?.map(|link| link.device_id);
        let foreign = foreign_prefix(game);
        let exam = state.examination(&game.key)?;
        if let Some((version, entries)) = self.kept_version(summary, local).await?
            && accounts_ok(local, head, &users)
        {
            let sent_here = exam
                .as_ref()
                .and_then(|e| e.pending)
                .filter(|(id, _)| *id == version.id)
                .map(|(_, kind)| kind)
                .or_else(|| {
                    let uninstalled = uninstalled_sent(&state).ok()?;
                    let (_, id) = uninstalled.get(&game.key.to_string())?;
                    (*id == version.id).then_some(AsideKind::Leftovers)
                });
            let own = sent_here.is_some() && device.is_some_and(|device| is_own_aside(&version, device));
            if own && foreign {
                state.forget_examination(&game.key)?;
                return Ok(Origin::Unknown(Some(NotNew::CannotPutInPlace)));
            }
            match self.dry_run(game, summary, entries.clone(), mode).await? {
                dry @ (DryRun::Ready | DryRun::SteamCloud) if own => {
                    return Ok(Origin::NewHere(Box::new(AsidePlan {
                        kind: sent_here.unwrap_or(AsideKind::Leftovers),
                        found: local.to_vec(),
                        steam_cloud: matches!(dry, DryRun::SteamCloud),
                        sent: Some(version),
                    })));
                }
                DryRun::Ready | DryRun::SteamCloud => return Ok(Origin::OnServer(Box::new((version, entries)))),
                DryRun::Wait(hold) => return Ok(Origin::Wait(hold)),
                DryRun::Fails => {}
            }
        }
        let Some(exam) = exam else {
            return Ok(Origin::Unknown(None));
        };
        let verdict = match self.verdict(game, &exam, local, mode)? {
            Verdict::New(_) if foreign => Verdict::Not(NotNew::CannotPutInPlace),
            Verdict::New(_) if !accounts_ok(local, head, &users) => {
                let reason = if local
                    .iter()
                    .chain(head)
                    .any(|e| account_of(e.path.as_str(), &users).is_some())
                {
                    NotNew::OtherAccount
                } else {
                    NotNew::NewFolder
                };
                Verdict::Not(reason)
            }
            Verdict::New(kind) => match self.dry_run(game, summary, local.to_vec(), mode).await? {
                dry @ (DryRun::Ready | DryRun::SteamCloud) => {
                    return Ok(Origin::NewHere(Box::new(AsidePlan {
                        kind,
                        found: local.to_vec(),
                        steam_cloud: matches!(dry, DryRun::SteamCloud),
                        sent: None,
                    })));
                }
                DryRun::Wait(hold) => Verdict::Wait(hold),
                DryRun::Fails => Verdict::Not(NotNew::CannotPutInPlace),
            },
            other => other,
        };
        match verdict {
            Verdict::Wait(hold) => Ok(Origin::Wait(hold)),
            Verdict::Not(reason) => {
                state.forget_examination(&game.key)?;
                Ok(Origin::Unknown(Some(reason)))
            }
            Verdict::New(_) => Ok(Origin::Unknown(None)),
        }
    }

    fn verdict(
        &self,
        game: &DetectedGame,
        exam: &Examination,
        local: &[Entry],
        mode: SyncMode,
    ) -> Result<Verdict, RestoreError> {
        let state = self.state();
        let host = self.restorer.host();
        let t0 = exam.t0_ms;
        let created_after = installing(game)
            || install_dirs(game, host)
                .iter()
                .any(|dir| created_ms(dir).is_some_and(|created| created > t0));
        let prefix = game.proton_prefix.as_deref();
        let mut files = Vec::with_capacity(game.files.len());
        for file in &game.files {
            if !local.iter().any(|e| e.path == file.logical) {
                continue;
            }
            let metadata = std::fs::metadata(&file.path).map_err(|source| RestoreError::Io {
                context: format!("lecture de {}", file.path.display()),
                source,
            })?;
            files.push(FileFacts {
                logical: file.logical.to_string(),
                modified_ms: metadata.modified().ok().map(|t| UnixMillis::from_system_time(t).0),
                created_ms: metadata.created().ok().map(|t| UnixMillis::from_system_time(t).0),
                in_prefix: prefix.is_some_and(|p| file.path.starts_with(p)),
            });
        }
        let running = match mode {
            SyncMode::Background { running, .. } => running || self.restorer.running(game).unwrap_or(true),
            _ => false,
        };
        let facts = Facts {
            exam,
            now_ms: UnixMillis::now().0,
            auto_retrieve: state.auto_retrieve()?,
            created_after,
            prefix_created_ms: prefix.and_then(created_ms),
            downloading: downloading(game),
            running,
            files: &files,
        };
        Ok(examine(&facts))
    }

    /// Une version que le serveur garde a exactement ce contenu (première page seulement).
    async fn kept_version(
        &self,
        summary: &GameSummary,
        local: &[Entry],
    ) -> Result<Option<(SnapshotSummary, Vec<Entry>)>, RestoreError> {
        let client = self.engine.client();
        let list = client
            .snapshots(&summary.key, &ListSnapshotsQuery::default())
            .await?
            .snapshots;
        let size: u64 = local.iter().map(|e| e.size).sum();
        let head = summary.head.as_ref().map(|h| h.id);
        for version in list {
            if Some(version.id) == head || version.file_count != local.len() as u64 || version.total_size != size {
                continue;
            }
            let entries = self.restorer.version_entries(&version).await?;
            if same_content(&entries, local) {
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
        if game.truncated
            || game.key_collision
            || summary.needs_review
            || !state.queued_for(&game.key)?.is_empty()
            || matches!(mode, SyncMode::Background { .. }) && !self.restorer.watches(game)
        {
            return Ok(DryRun::Fails);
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
            kind,
            found,
            steam_cloud,
            sent,
        } = plan;
        let state = Arc::clone(self.state());
        let Some(lock) = state.lock_game_within(&game.key, BRIEF_LOCK_WAIT).await? else {
            return Ok(Step::Done(SyncOutcome::Held(Hold::Busy)));
        };
        if !same_content(&local_entries(&state, game).await?, &found) {
            return Ok(Step::Done(SyncOutcome::Held(Hold::Busy)));
        }
        let version = match sent {
            Some(version) => version,
            None => {
                let Some(version) = self.engine.send_aside(game, &found, &lock).await? else {
                    return Ok(Step::Done(SyncOutcome::Held(Hold::Busy)));
                };
                state.update_examination(&game.key, |exam| exam.pending = Some((version.id, kind)))?;
                let update = UpdateSnapshotRequest {
                    label: Some(label(kind).into()),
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
            state.forget_examination(&game.key)?;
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

    /// Les fichiers vus avant toute partie : un fichier absent alors n'existait pas avant la première partie.
    pub(super) fn remember_seen(&self, game: &DetectedGame, local: &[Entry], mode: SyncMode) -> Result<(), StateError> {
        if matches!(mode, SyncMode::Background { running: true, .. }) {
            return Ok(());
        }
        if self
            .state()
            .examination(&game.key)?
            .is_none_or(|exam| exam.sessions > 0)
        {
            return Ok(());
        }
        let paths: Vec<String> = local.iter().map(|e| e.path.to_string()).collect();
        self.state().update_examination(&game.key, |exam| {
            if exam.sessions == 0 {
                exam.seen = Some(SeenFiles {
                    at_ms: UnixMillis::now().0,
                    paths,
                });
            }
        })?;
        Ok(())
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
    let digest = content_digest(&local).to_hex();
    let mut sent = uninstalled_sent(state)?;
    if local.is_empty()
        || sent
            .get(&game.key.to_string())
            .is_some_and(|(known, _)| *known == digest)
    {
        return Ok(BackupOutcome::UpToDate);
    }
    let summary = match engine.client().game(&game.key).await {
        Ok(summary) => summary,
        Err(_) => return Ok(BackupOutcome::Skipped(SkipReason::Examining)),
    };
    if summary.as_ref().is_none_or(|s| s.head.is_none()) {
        return engine.backup(game, SnapshotReason::Auto).await;
    }
    let Some(lock) = state.lock_game_within(&game.key, BRIEF_LOCK_WAIT).await? else {
        return Ok(BackupOutcome::Skipped(SkipReason::Busy));
    };
    let Some(version) = engine.send_aside(game, &local, &lock).await? else {
        return Ok(BackupOutcome::Skipped(SkipReason::Busy));
    };
    let update = UpdateSnapshotRequest {
        label: Some(LABEL_UNINSTALLED.into()),
        pinned: None,
    };
    let _ = engine.client().update_snapshot(&game.key, &version.id, &update).await;
    sent.insert(game.key.to_string(), (digest, version.id));
    let text = serde_json::to_string(&sent).map_err(|e| EngineError::Task(e.to_string()))?;
    state.set_setting(UNINSTALLED_SENT, &text)?;
    Ok(BackupOutcome::Sent(Box::new(crate::engine::SentVersion {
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

pub(crate) fn forget_uninstalled_sent(state: &LocalState, game: &GameKey) -> Result<(), StateError> {
    let mut sent = uninstalled_sent(state)?;
    if sent.remove(&game.to_string()).is_some() {
        let text = serde_json::to_string(&sent).map_err(|e| StateError::Corrupt(e.to_string()))?;
        state.set_setting(UNINSTALLED_SENT, &text)?;
    }
    Ok(())
}

fn uninstalled_sent(state: &LocalState) -> Result<BTreeMap<String, (String, SnapshotId)>, StateError> {
    Ok(state
        .setting(UNINSTALLED_SENT)?
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default())
}

fn content_digest(entries: &[Entry]) -> Sha256 {
    let mut lines: Vec<String> = entries
        .iter()
        .map(|e| format!("{}\t{}", e.path.as_str(), e.sha256.to_hex()))
        .collect();
    lines.sort();
    Sha256::digest(lines.join("\n").as_bytes())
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
