use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::future::Future;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use savesync_core::api::SnapshotSummary;
use savesync_core::{SnapshotReason, UnixMillis};

use crate::client::ServerClient;
use crate::detect::{DetectedGame, Host};
use crate::engine::watch::{NoProbe, ProcessHints, appid_from_environ, system_probe};
use crate::engine::{BackupOutcome, Engine, SkipReason};
use crate::restore::{Blocker, RestoreError, safety};
use crate::state::{LaunchSession, LocalState, SessionKind};
use crate::sync::{Decision, Hold, Step, SyncMode, SyncOutcome, Syncer, note_installed};

/// Après la partie, Steam attend que SaveSync rende la main : au-delà, abandon sans rien écrire.
pub const AFTER_LIMIT: Duration = Duration::from_secs(30);
pub const LOG_FILE: &str = "launch.log";
pub const PROGRESS_FILE: &str = "launch-progress.json";
/// Sortie de `run` quand le jeu n'a pas pu être lancé par SaveSync : le lanceur le démarre lui-même.
pub const NOT_LAUNCHED: i32 = 125;

/// Délais avant le jeu. Le jeu démarre toujours à la fin, et un abandon n'écrit rien.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub connect: Duration,
    /// Scan du jeu et décision, depuis le lancement.
    pub prepare: Duration,
    /// Transfert qui avance, depuis le lancement.
    pub transfer: Duration,
    /// Transfert sans un octet reçu.
    pub stall: Duration,
    pub after: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(5),
            prepare: Duration::from_secs(20),
            transfer: Duration::from_secs(180),
            stall: Duration::from_secs(20),
            after: AFTER_LIMIT,
        }
    }
}

/// Au-delà, l'utilisateur voit que la partie est en cours de récupération.
pub const SHOW_AFTER: Duration = Duration::from_secs(2);
const LOG_LIMIT: u64 = 256 * 1024;

pub type Connect = Box<dyn FnOnce() -> Result<ServerClient, String> + Send>;
pub type Scan = Arc<dyn Fn() -> Vec<DetectedGame> + Send + Sync>;

pub struct Launcher {
    pub host: Host,
    pub state: Arc<LocalState>,
    /// Lu dans le temps imparti : le trousseau du système peut attendre un déverrouillage.
    pub connect: Connect,
    pub scan: Scan,
    pub limits: Limits,
}

#[derive(Debug, Clone, Default)]
pub struct LaunchRequest {
    pub game: Option<String>,
    pub command: Vec<OsString>,
}

pub struct Log {
    path: PathBuf,
}

impl Log {
    pub fn new(data_dir: &Path) -> Self {
        Self::named(data_dir, LOG_FILE)
    }

    pub fn named(data_dir: &Path, file: &str) -> Self {
        Self {
            path: data_dir.join(file),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn write(&self, message: &str) {
        let _ = writeln!(std::io::stderr(), "SaveSync : {message}");
        if fs::metadata(&self.path).is_ok_and(|m| m.len() > LOG_LIMIT) {
            let _ = fs::rename(&self.path, self.path.with_extension("log.1"));
        }
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = writeln!(file, "{} UTC {message}", safety::stamp(UnixMillis::now()));
        }
    }
}

/// Ne bloque jamais le jeu : toute erreur est notée et le jeu démarre quand même.
pub async fn run(launcher: Launcher, request: LaunchRequest) -> i32 {
    let through_launcher = std::env::var_os(savesync_run::STARTED_VAR).is_some();
    run_from(launcher, request, through_launcher).await
}

/// `through_launcher` : appelé par une option que SaveSync a posée, et non par une commande de l'utilisateur.
pub async fn run_from(launcher: Launcher, request: LaunchRequest, through_launcher: bool) -> i32 {
    let log = Log::new(launcher.state.dir());
    let Some((program, args)) = request.command.split_first() else {
        log.write("aucune commande à lancer");
        return 2;
    };
    if !crate::launch_options::retrieves(&launcher.state, through_launcher) {
        log.write("récupération au lancement coupée : le jeu est lancé directement");
        return launch_plain(&request.command);
    }
    let Launcher {
        host,
        state,
        connect,
        scan,
        limits,
    } = launcher;
    let started = tokio::time::Instant::now();
    let started_at = std::time::SystemTime::now();
    let connected = tokio::time::timeout(limits.connect, tokio::task::spawn_blocking(connect)).await;
    let client = match connected {
        Ok(Ok(Ok(client))) => Ok(client),
        Ok(Ok(Err(message))) => Err(message),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err("serveur injoignable".into()),
    };
    let mut scanning = {
        let scan = Arc::clone(&scan);
        tokio::task::spawn_blocking(move || scan())
    };
    let scanned = tokio::time::timeout_at(started + limits.prepare, &mut scanning).await;
    let mut reinstalled = false;
    // Sans récupération réussie avant la partie, ce qui sera joué est une progression faite ici.
    let mut played_here_risk = true;
    // Scan trop long : il continue pendant la partie, pour noter l'attente et sauvegarder ensuite.
    let mut late_scan = None;
    let (engine, game) = match scanned {
        Err(_) => {
            log.write("SaveSync n'a pas pu se préparer à temps : lancement sans récupération");
            late_scan = Some((scanning, client.ok()));
            (None, None)
        }
        Ok(Ok(games)) => {
            let game = identify(&games, request.game.as_deref());
            if game.is_none() {
                log.write("jeu non reconnu : lancement sans récupération");
            }
            let appeared = note_installed(&state, &games).unwrap_or_default();
            reinstalled = game.as_ref().is_some_and(|g| appeared.contains(&g.key));
            match client {
                Ok(client) => (Some(Engine::new(Arc::clone(&state), client)), game),
                Err(message) => {
                    match &game {
                        Some(game) => offline(&state, game, &log, &message),
                        None => log.write(&format!("{message} : lancement sans récupération")),
                    }
                    (None, game)
                }
            }
        }
        Ok(Err(_)) => {
            log.write("recherche des jeux interrompue : lancement sans récupération");
            (None, None)
        }
    };
    let engine = engine.map(Arc::new);
    if let (Some(engine), Some(game)) = (&engine, &game) {
        let (engine, game, dir, host) = (
            Arc::clone(engine),
            game.clone(),
            state.dir().to_path_buf(),
            host.clone(),
        );
        // Isolée dans sa tâche : même une erreur imprévue (panique) laisse le jeu démarrer.
        let task = tokio::spawn(async move {
            let log = Log::new(&dir);
            before(&engine, &host, &game, reinstalled, started, limits, &log).await
        });
        match task.await {
            Ok(played_here) => played_here_risk = played_here,
            Err(_) => log.write("récupération interrompue : lancement quand même"),
        }
    }

    log.write(&format!("lancement de {}", program.to_string_lossy()));
    let command = game_command(program, args);
    let status = tokio::task::spawn_blocking(move || savesync_run::play(command)).await;
    if let Some(game) = game.as_ref().filter(|g| played_here_risk || g.steam_cloud) {
        let _ = state.note_played_here(&game.key);
    }
    let code = match status {
        Ok(Ok(code)) => code,
        Ok(Err(error)) => {
            log.write(&format!("impossible de lancer {} : {error}", program.to_string_lossy()));
            return NOT_LAUNCHED;
        }
        Err(error) => {
            log.write(&format!("lancement interrompu : {error}"));
            return NOT_LAUNCHED;
        }
    };
    log.write(&format!("partie terminée (code de sortie {code})"));

    let late_start = late_scan.as_ref().map(|_| started_at);
    let (engine, game) = match late_scan {
        Some((scanning, client)) => {
            late(
                &state,
                &log,
                scanning,
                client,
                request.game.as_deref(),
                started_at,
                limits,
            )
            .await
        }
        None => (engine, game),
    };
    if let (Some(engine), Some(game)) = (engine, game) {
        let dir = state.dir().to_path_buf();
        let task = tokio::spawn(async move {
            after(&engine, &host, &scan, &game, late_start, limits.after, &Log::new(&dir)).await;
        });
        if task.await.is_err() {
            log.write("sauvegarde après la partie interrompue");
        }
    }
    code
}

pub fn launch_plain(command: &[OsString]) -> i32 {
    let Some((program, args)) = command.split_first() else {
        return 2;
    };
    match savesync_run::play(game_command(program, args)) {
        Ok(code) => code,
        Err(error) => {
            let _ = writeln!(
                std::io::stderr(),
                "SaveSync : impossible de lancer {} : {error}",
                program.to_string_lossy()
            );
            127
        }
    }
}

fn game_command(program: &OsStr, args: &[OsString]) -> Command {
    let mut command = Command::new(program);
    command.args(args);
    leave_appimage(&mut command);
    command
}

pub(crate) fn leave_appimage(command: &mut Command) {
    if let Some(appdir) = std::env::var_os("APPDIR").filter(|dir| !dir.is_empty()) {
        for (name, value) in appimage_cleanup(std::env::vars_os(), &appdir) {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
    }
}

/// Vrai si ce qui sera joué peut être une progression faite ici, sur une partie qui n'est pas la dernière.
async fn before(
    engine: &Engine,
    host: &Host,
    game: &DetectedGame,
    reinstalled: bool,
    started: tokio::time::Instant,
    limits: Limits,
    log: &Log,
) -> bool {
    let state = engine.state();
    let progress = Progress::new(state.dir(), game);
    let deadline = started + limits.prepare;
    // Le processus lancé par Steam porte déjà l'identifiant du jeu : la sonde le croirait ouvert. Le verrou peut être
    // tenu par un téléchargement de l'app : son avancement compte, dans la limite du transfert.
    let syncer = Syncer::new(engine, host.clone(), Box::new(NoProbe)).with_lock_wait(limits.transfer);
    let mode = SyncMode::BeforeLaunch { reinstalled };
    let summary = match tokio::time::timeout_at(deadline, engine.client().game(&game.key)).await {
        Ok(Ok(summary)) => summary,
        Ok(Err(error)) if error.is_unreachable() => {
            offline(state, game, log, &error.to_string());
            return true;
        }
        Ok(Err(error)) => {
            log.write(&format!(
                "« {} » : vérification impossible ({error}), rien n'a été écrit : lancement quand même",
                game.name
            ));
            return true;
        }
        Err(_) => {
            log.write(&format!(
                "« {} » : pas prêt à temps (serveur lent), rien n'a été écrit : lancement quand même",
                game.name
            ));
            return true;
        }
    };
    let late = |detail: &str| {
        log.write(&format!(
            "« {} » : {detail}, rien n'a été écrit : lancement quand même",
            game.name
        ));
        let base = state.head(&game.key).ok().flatten().map(|b| b.snapshot_id);
        if let Some(head) = summary
            .as_ref()
            .and_then(|s| s.head.as_ref())
            .filter(|h| Some(h.id) != base)
        {
            stale(state, game, head, NOT_READY, true, log);
            progress.failed(head.device_name.as_deref(), NOT_READY);
        }
    };
    let evaluation = match tokio::time::timeout_at(deadline, syncer.evaluate(game, summary.as_ref(), mode)).await {
        Ok(Ok(evaluation)) => evaluation,
        Ok(Err(RestoreError::Client(error))) if error.is_unreachable() => {
            offline(state, game, log, &error.to_string());
            return true;
        }
        Ok(Err(error)) => {
            late(&format!("vérification impossible ({error})"));
            return true;
        }
        Err(_) => {
            late("pas prêt à temps");
            return true;
        }
    };
    let head = evaluation.head.clone();
    let device = head.as_ref().and_then(|h| h.device_name.clone());
    let total = head.as_ref().map_or(0, |h| h.total_size);
    let retrieving = matches!(
        evaluation.decision,
        Decision::Retrieve | Decision::Recover | Decision::SetAside
    ) && evaluation.hold.is_none();
    if retrieving {
        log.write(&format!(
            "« {} » : récupération de la version la plus récente…",
            game.name
        ));
        progress.retrieving(device.as_deref(), percent(0, total));
    }
    let busy = retrieving && matches!(state.try_lock_game(&game.key), Ok(None));
    let client = engine.client().clone();
    let staging = state.staging_root();
    let act = syncer.prepare_act(game, summary.as_ref(), evaluation, mode);
    let prepared = watch_transfer(act, &client, &staging, started, limits, |received| {
        if retrieving {
            progress.retrieving(device.as_deref(), percent(received, total));
        }
    })
    .await;
    let outcome = match prepared {
        Err(_) if busy => Err(BUSY.to_owned()),
        Err(reason) => Err(reason.to_owned()),
        Ok(Err(RestoreError::Client(error))) if error.is_unreachable() => Err("le serveur est injoignable".into()),
        Ok(Err(RestoreError::Busy)) => Err(BUSY.to_owned()),
        Ok(Err(error)) => Err(not_placed(game, &error, log)),
        Ok(Ok(Step::Done(outcome))) => Ok(outcome),
        Ok(Ok(Step::Ready(prepared))) => syncer
            .finish(game, *prepared)
            .await
            .map_err(|error| not_placed(game, &error, log)),
    };
    if let Ok(outcome) = &outcome {
        log.write(&format!("« {} » : {}", game.name, describe(outcome)));
    }
    // Premier lancement attendu (prefix pas encore créé) : ce qui sera joué ne compte pas comme une progression.
    // La question de première liaison n'est jamais une partie jouée ici.
    let first_launch = matches!(&outcome, Ok(SyncOutcome::Blocked(blockers)) if blockers.iter().all(Blocker::is_waiting))
        || matches!(&outcome, Ok(SyncOutcome::Held(Hold::FirstLinkPending)));
    let base = state.head(&game.key).ok().flatten().map(|b| b.snapshot_id);
    if let Some(head) = head.as_ref().filter(|h| Some(h.id) != base && !first_launch) {
        // Fichiers inhabituels, dossiers à confirmer, jeu non suivi : rien ne se fera seul, la fiche l'explique.
        let manual = matches!(&outcome, Ok(SyncOutcome::Held(Hold::Unwatched)))
            || matches!(&outcome, Ok(SyncOutcome::Blocked(blockers))
                if blockers.iter().any(|b| matches!(b, Blocker::UnusualFiles(_) | Blocker::UnknownLocations)));
        let reason = match &outcome {
            Err(reason) => Some(reason.clone()),
            Ok(SyncOutcome::Held(hold)) if !matches!(hold, Hold::SteamCloud | Hold::Disabled) => {
                Some(hold_text(*hold).to_owned())
            }
            Ok(outcome @ SyncOutcome::Blocked(_)) => Some(describe(outcome)),
            _ => None,
        };
        if let Some(reason) = reason {
            stale(state, game, head, &reason, !manual, log);
            progress.failed(device.as_deref(), &reason);
        }
    } else if retrieving {
        progress.done();
    }
    !first_launch && state.head(&game.key).ok().flatten().is_none()
}

/// Scan fini pendant la partie : ce qui a été joué l'a été sans la dernière partie du serveur, s'il en avait une.
async fn late(
    state: &Arc<LocalState>,
    log: &Log,
    scanning: tokio::task::JoinHandle<Vec<DetectedGame>>,
    client: Option<ServerClient>,
    query: Option<&str>,
    started: std::time::SystemTime,
    limits: Limits,
) -> (Option<Arc<Engine>>, Option<DetectedGame>) {
    let Ok(Ok(games)) = tokio::time::timeout(limits.after, scanning).await else {
        return (None, None);
    };
    let Some(game) = identify(&games, query) else {
        return (None, None);
    };
    let Some(client) = client else {
        let _ = crate::engine::note_session(state, &game, Some(started));
        offline(state, &game, log, "serveur injoignable");
        return (None, Some(game));
    };
    let engine = Arc::new(Engine::new(Arc::clone(state), client));
    let base = state.head(&game.key).ok().flatten().map(|b| b.snapshot_id);
    if let Ok(Ok(Some(summary))) = tokio::time::timeout(limits.connect, engine.client().game(&game.key)).await
        && let Some(head) = summary.head.filter(|h| Some(h.id) != base)
    {
        stale(state, &game, &head, NOT_READY, true, log);
    }
    (Some(engine), Some(game))
}

const BUSY: &str = "SaveSync s'occupait déjà de ce jeu";
const NOT_READY: &str = "SaveSync n'a pas pu se préparer à temps";

fn not_placed(game: &DetectedGame, error: &RestoreError, log: &Log) -> String {
    log.write(&format!("« {} » : récupération impossible ({error})", game.name));
    "elle n'a pas pu être mise en place".into()
}

/// Taille de la version entière : seuls les fichiers changés sont téléchargés, d'où le plafond avant la fin.
fn percent(received: u64, total: u64) -> Option<u8> {
    (total > 0).then(|| (received.saturating_mul(100) / total).min(99) as u8)
}

/// Seuls les téléchargements de restauration comptent : une copie ou un envoi d'un autre jeu n'est pas un progrès.
fn staged_bytes(root: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(root) else {
        return 0;
    };
    entries
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("restore-"))
        .map(|entry| dir_bytes(&entry.path()))
        .sum()
}

fn dir_bytes(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.file_type() {
            Ok(kind) if kind.is_dir() => dir_bytes(&entry.path()),
            Ok(_) => entry.metadata().map_or(0, |m| m.len()),
            Err(_) => 0,
        })
        .sum()
}

/// Attend la préparation tant que des octets arrivent, ici ou dans la zone de préparation (téléchargement de l'app
/// qui tient le verrou du jeu), dans la limite du transfert.
async fn watch_transfer<T>(
    work: impl Future<Output = T>,
    client: &ServerClient,
    staging: &Path,
    started: tokio::time::Instant,
    limits: Limits,
    mut on_progress: impl FnMut(u64),
) -> Result<T, &'static str> {
    tokio::pin!(work);
    let first = client.received();
    let moved = || client.received().wrapping_add(staged_bytes(staging));
    let mut last = (moved(), tokio::time::Instant::now());
    let mut ticker = tokio::time::interval(Duration::from_millis(500));
    loop {
        tokio::select! {
            done = &mut work => return Ok(done),
            _ = ticker.tick() => {
                let now = tokio::time::Instant::now();
                let seen = moved();
                if seen != last.0 {
                    last = (seen, now);
                    on_progress(client.received().saturating_sub(first));
                } else if now.duration_since(last.1) >= limits.stall {
                    return Err("le téléchargement a pris trop de temps");
                }
                if now.duration_since(started) >= limits.transfer {
                    return Err("le téléchargement a pris trop de temps");
                }
            }
        }
    }
}

fn offline(state: &LocalState, game: &DetectedGame, log: &Log, error: &str) {
    log.write(&format!(
        "« {} » : serveur injoignable ({error}) : lancement sans récupération",
        game.name
    ));
    let _ = state.set_launch_session(
        &game.key,
        &LaunchSession {
            kind: SessionKind::Offline,
            head: None,
            device: None,
            at_ms: UnixMillis::now().0,
        },
    );
}

fn stale(state: &LocalState, game: &DetectedGame, head: &SnapshotSummary, reason: &str, pending: bool, log: &Log) {
    let device = head.device_name.clone();
    log.write(&format!(
        "« {} » démarre sans la partie de {} : {reason}. Rien n'est perdu, elle sera mise en place après la partie \
         si possible.",
        game.name,
        device.as_deref().unwrap_or("votre autre appareil")
    ));
    if pending {
        let _ = state.note_pending_pull(&game.key, head.id, head.seq, reason);
    }
    let _ = state.set_launch_session(
        &game.key,
        &LaunchSession {
            kind: SessionKind::Stale,
            head: Some(head.id),
            device,
            at_ms: UnixMillis::now().0,
        },
    );
}

/// État de la récupération avant le jeu, lu par l'app et le plugin pour l'afficher.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchProgress {
    pub game: String,
    pub name: String,
    pub device: Option<String>,
    pub phase: LaunchPhase,
    pub percent: Option<u8>,
    pub reason: Option<String>,
    pub started_ms: i64,
    pub updated_ms: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum LaunchPhase {
    Retrieving,
    Failed,
    Done,
}

struct Progress {
    path: PathBuf,
    game: String,
    name: String,
    started_ms: i64,
}

impl Progress {
    fn new(data_dir: &Path, game: &DetectedGame) -> Self {
        Self {
            path: data_dir.join(PROGRESS_FILE),
            game: game.key.to_string(),
            name: game.name.clone(),
            started_ms: UnixMillis::now().0,
        }
    }

    fn write(&self, phase: LaunchPhase, device: Option<&str>, percent: Option<u8>, reason: Option<&str>) {
        let progress = LaunchProgress {
            game: self.game.clone(),
            name: self.name.clone(),
            device: device.map(str::to_owned),
            phase,
            percent,
            reason: reason.map(str::to_owned),
            started_ms: self.started_ms,
            updated_ms: UnixMillis::now().0,
        };
        if let Ok(bytes) = serde_json::to_vec(&progress) {
            let tmp = self.path.with_extension("json.tmp");
            if fs::write(&tmp, bytes).is_ok() {
                let _ = fs::rename(&tmp, &self.path);
            }
        }
    }

    fn retrieving(&self, device: Option<&str>, percent: Option<u8>) {
        self.write(LaunchPhase::Retrieving, device, percent, None);
    }

    fn failed(&self, device: Option<&str>, reason: &str) {
        self.write(LaunchPhase::Failed, device, None, Some(reason));
    }

    fn done(&self) {
        self.write(LaunchPhase::Done, None, None, None);
    }
}

pub fn read_progress(data_dir: &Path) -> Option<LaunchProgress> {
    serde_json::from_slice(&fs::read(data_dir.join(PROGRESS_FILE)).ok()?).ok()
}

enum After {
    Step(Result<Step, RestoreError>),
    Backup(Result<BackupOutcome, crate::engine::EngineError>),
    StillOpen,
}

const OPEN_CHECKS: u32 = 5;

/// Un lanceur (Ubisoft, EA…) peut rendre la main alors que le jeu tourne : Steam ne le dit pas, les processus si.
async fn still_open(host: &Host, game: &DetectedGame) -> bool {
    let hints = ProcessHints::of(game, host);
    if hints.is_empty() {
        return true;
    }
    for attempt in 0..OPEN_CHECKS {
        let (dirs, prefixes) = (hints.dirs.clone(), hints.prefixes.clone());
        let open = tokio::task::spawn_blocking(move || system_probe().running_from(&dirs, &prefixes)).await;
        if matches!(open, Ok(Ok(false))) {
            return false;
        }
        if attempt + 1 < OPEN_CHECKS {
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    }
    true
}

/// Seule la mise en place locale, sans réseau, peut dépasser le budget une fois commencée.
/// `late_start` : partie lancée sans scan préalable ; le scan d'après la partie dit si elle a créé le prefix.
async fn after(
    engine: &Engine,
    host: &Host,
    scan: &Scan,
    game: &DetectedGame,
    late_start: Option<std::time::SystemTime>,
    budget: Duration,
    log: &Log,
) {
    let deadline = tokio::time::Instant::now() + budget;
    let syncer = Syncer::new(engine, host.clone(), Box::new(NoProbe));
    let mode = SyncMode::BeforeLaunch { reinstalled: false };
    let key = game.key.clone();
    let state = engine.state();
    let step = tokio::time::timeout_at(deadline, async {
        let scan = Arc::clone(scan);
        let games = tokio::task::spawn_blocking(move || scan()).await.ok()?;
        let game = games.into_iter().find(|g| g.key == key)?;
        if let Some(started) = late_start {
            let _ = engine.note_session(&game, Some(started)).await;
        }
        let no_base = !game.steam_cloud && state.head(&key).ok().flatten().is_none();
        if no_base && still_open(host, &game).await {
            return Some((game, After::StillOpen));
        }
        if no_base
            && !state.played_here(&key).unwrap_or(true)
            && let Ok(Some(summary)) = engine.client().game(&key).await
        {
            match syncer.evaluate(&game, Some(&summary), mode).await {
                Ok(evaluation) if matches!(evaluation.decision, Decision::SetAside | Decision::Recover) => {
                    let step = syncer.prepare_act(&game, Some(&summary), evaluation, mode).await;
                    return Some((game, After::Step(step)));
                }
                Ok(_) => {}
                Err(error) => return Some((game, After::Step(Err(error)))),
            }
        }
        let backup = engine.backup(&game, SnapshotReason::Auto).await;
        Some((game, After::Backup(backup)))
    })
    .await;
    let (game, after) = match step {
        Err(_) => {
            log.write(&format!(
                "« {} » : pas fini à temps (serveur lent ou injoignable), rien n'a été écrit : SaveSync reprendra \
                 plus tard",
                game.name
            ));
            return;
        }
        Ok(None) => return,
        Ok(Some(done)) => done,
    };
    let outcome = match after {
        After::Step(Ok(Step::Done(outcome))) => outcome,
        After::StillOpen => {
            log.write(&still_open_text(&game));
            return;
        }
        After::Step(Ok(Step::Ready(_))) if still_open(host, &game).await => {
            log.write(&still_open_text(&game));
            return;
        }
        After::Step(Ok(Step::Ready(prepared))) => match syncer.finish(&game, *prepared).await {
            Ok(outcome) => outcome,
            Err(error) => {
                log.write(&format!("« {} » : récupération impossible ({error})", game.name));
                return;
            }
        },
        After::Step(Err(error)) => {
            log.write(&format!(
                "« {} » : vérification impossible ({error}), rien n'a été écrit",
                game.name
            ));
            return;
        }
        After::Backup(outcome) => {
            log.write(&format!("« {} » : {}", game.name, backup_text(outcome)));
            return;
        }
    };
    log.write(&format!("« {} » : {}", game.name, describe(&outcome)));
}

fn still_open_text(game: &DetectedGame) -> String {
    format!(
        "« {} » : le jeu tourne encore après la fin du lanceur, rien n'a été écrit : SaveSync s'en chargera",
        game.name
    )
}

fn backup_text(outcome: Result<BackupOutcome, crate::engine::EngineError>) -> String {
    match outcome {
        Ok(BackupOutcome::Sent(sent)) if sent.needs_review => {
            "sauvegardé ; deux parties différentes sont gardées, à vérifier dans SaveSync".into()
        }
        Ok(BackupOutcome::Sent(_)) => "sauvegardé".into(),
        Ok(BackupOutcome::UpToDate) => "rien de nouveau à sauvegarder".into(),
        Ok(BackupOutcome::Queued { .. }) => "serveur injoignable : la sauvegarde partira plus tard".into(),
        Ok(BackupOutcome::Skipped(SkipReason::Busy)) => "sauvegarde déjà en cours".into(),
        Ok(BackupOutcome::Skipped(SkipReason::Examining)) => {
            "le serveur a une autre partie de ce jeu : SaveSync décidera à sa prochaine vérification".into()
        }
        Ok(BackupOutcome::Skipped(_)) => "rien à sauvegarder".into(),
        Err(error) => format!("sauvegarde impossible ({error})"),
    }
}

pub fn describe(outcome: &SyncOutcome) -> String {
    match outcome {
        SyncOutcome::UpToDate | SyncOutcome::Adopted => "déjà à jour".into(),
        SyncOutcome::Retrieved(done) => {
            let retrieved = match &done.from_device {
                Some(device) => format!("version de « {device} » récupérée"),
                None => "version la plus récente récupérée".into(),
            };
            match &done.aside {
                Some(aside) => format!(
                    "fichiers qui étaient ici gardés dans les versions (n° {}), {retrieved}",
                    aside.version.seq
                ),
                None => retrieved,
            }
        }
        SyncOutcome::SetAside { done, then } => format!(
            "fichiers qui étaient ici gardés dans les versions (n° {}) ; {}",
            done.version.seq,
            describe(then)
        ),
        SyncOutcome::Held(hold) => hold_text(*hold).into(),
        SyncOutcome::Blocked(blockers) => blockers.iter().map(ToString::to_string).collect::<Vec<_>>().join(" ; "),
        SyncOutcome::NeedsSend => "sauvegarde après la partie".into(),
        SyncOutcome::BothChanged => {
            "cet appareil et le serveur ont chacun une partie différente : les deux seront gardées".into()
        }
        SyncOutcome::Sent(_) => "sauvegardé".into(),
    }
}

pub fn hold_text(hold: Hold) -> &'static str {
    match hold {
        Hold::Disabled => "récupération automatique coupée dans les réglages",
        Hold::SteamCloud => "Steam Cloud remet lui-même les sauvegardes de ce jeu en place",
        Hold::Review => "deux parties de ce jeu sont à départager",
        Hold::Running => "le jeu est encore ouvert",
        Hold::Queued => "une sauvegarde de cet appareil attend d'être envoyée",
        Hold::Busy => BUSY,
        Hold::TooManyFiles => "trop de fichiers",
        Hold::Unwatched => "SaveSync ne peut pas savoir si ce jeu est ouvert : restaurez cette version depuis sa fiche",
        Hold::Installing => "Steam installe ou met à jour le jeu",
        Hold::IncompleteScan => "les informations de Steam n'ont pas pu être lues",
        Hold::Missing => "les sauvegardes de ce jeu sont introuvables sur cet appareil",
        Hold::NoSavesInVersion => "la dernière version du serveur ne contient aucune sauvegarde",
        Hold::FirstLinkPending => {
            "cet appareil a déjà une partie de ce jeu : choisissez laquelle continuer dans SaveSync"
        }
        Hold::RecentWrite => "le jeu vient d'écrire ses sauvegardes",
        Hold::Locked => "un fichier de sauvegarde est utilisé par un autre programme",
        Hold::ChoicePending => "vous devez d'abord choisir laquelle continuer, dans la fiche du jeu",
    }
}

fn identify(games: &[DetectedGame], query: Option<&str>) -> Option<DetectedGame> {
    if let Some(query) = query {
        let wanted = query.trim().to_lowercase();
        return games
            .iter()
            .find(|g| g.key.to_string() == query.trim() || g.name.to_lowercase() == wanted)
            .cloned();
    }
    let mut environ = Vec::new();
    for (name, value) in std::env::vars_os() {
        environ.extend_from_slice(name.as_encoded_bytes());
        environ.push(b'=');
        environ.extend_from_slice(value.as_encoded_bytes());
        environ.push(0);
    }
    let appid = appid_from_environ(&environ)?;
    games
        .iter()
        .filter(|g| g.steam_appid == Some(appid))
        .max_by_key(|g| g.installed)
        .cloned()
}

/// L'AppImage ajoute ses propres bibliothèques et modules d'interface : le jeu doit retrouver l'environnement de Steam.
pub fn appimage_cleanup(
    vars: impl Iterator<Item = (OsString, OsString)>,
    appdir: &std::ffi::OsStr,
) -> Vec<(OsString, Option<OsString>)> {
    let appdir = appdir.to_string_lossy().trim_end_matches('/').to_owned();
    let inside = |part: &str| part == appdir || part.starts_with(&format!("{appdir}/"));
    let mut fixes = Vec::new();
    for (name, value) in vars {
        let text = value.to_string_lossy();
        if !text.contains(&appdir) {
            continue;
        }
        let parts: Vec<&str> = text.split(':').filter(|part| !part.is_empty()).collect();
        let kept: Vec<&str> = parts.iter().copied().filter(|part| !inside(part)).collect();
        if kept.len() == parts.len() {
            continue;
        }
        fixes.push((name, (!kept.is_empty()).then(|| OsString::from(kept.join(":")))));
    }
    fixes
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appimage_variables_do_not_reach_the_game() {
        let vars = [
            (
                "XDG_DATA_DIRS",
                "/tmp/.mount_SaveSy/usr/share:/usr/local/share:/usr/share",
            ),
            ("GTK_PATH", "/tmp/.mount_SaveSy/usr/lib/gtk-3.0"),
            ("APPDIR", "/tmp/.mount_SaveSy"),
            ("HOME", "/home/deck"),
            ("SteamAppId", "1145360"),
            ("NOTE", "/tmp/.mount_SaveSyX/autre"),
        ]
        .map(|(k, v)| (OsString::from(k), OsString::from(v)));
        let fixes = appimage_cleanup(vars.into_iter(), std::ffi::OsStr::new("/tmp/.mount_SaveSy/"));
        assert_eq!(
            fixes,
            [
                ("XDG_DATA_DIRS".into(), Some("/usr/local/share:/usr/share".into())),
                ("GTK_PATH".into(), None),
                ("APPDIR".into(), None),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn exit_codes_are_relayed() {
        assert_eq!(launch_plain(&["sh".into(), "-c".into(), "exit 4".into()]), 4);
        assert_eq!(launch_plain(&["/nulle/part/jeu".into()]), 127);
        assert_eq!(launch_plain(&[]), 2);
    }
}
