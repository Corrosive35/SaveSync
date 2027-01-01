use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use savesync_core::{GameKey, SnapshotReason, UnixMillis};

use super::{BackupOutcome, Engine, FlushReport, SkipReason};
use crate::detect::{DetectedGame, GameSource, Host, observed};
use crate::state::LocalState;
use crate::sync::aside::keep_uninstalled;
use crate::sync::live::{self, Live, LiveConfig};
use crate::sync::{CHECK_INTERVAL, CheckReport, Checker, Hold, SyncOutcome, Syncer, note_installed};

/// Observe seulement : jamais de mise en pause de processus (anti-triche).
pub trait GameProbe: Send {
    fn running(&mut self) -> io::Result<BTreeSet<u32>>;

    /// Jeu lancé hors de Steam : un programme rangé sous l'un de `dirs`, ou Wine sur l'un des `prefixes`.
    fn running_from(&mut self, _dirs: &[PathBuf], _prefixes: &[PathBuf]) -> io::Result<bool> {
        Ok(false)
    }

    /// Faux si `running_from` ne voit rien ici : un jeu lancé hors de Steam n'est alors jamais récupéré tout seul.
    fn sees_processes(&self) -> bool {
        false
    }

    /// Plusieurs jeux en un passage : une sonde qui le peut ne liste les processus qu'une fois.
    fn running_among(&mut self, games: &[ProcessHints]) -> io::Result<Vec<bool>> {
        games.iter().map(|h| self.running_from(&h.dirs, &h.prefixes)).collect()
    }
}

/// Ce qui trahit le jeu ouvert hors de Steam : son dossier d'installation et son prefix.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProcessHints {
    pub dirs: Vec<PathBuf>,
    pub prefixes: Vec<PathBuf>,
}

impl ProcessHints {
    /// Ni le dossier d'un raccourci Steam (`/usr/bin`, un lanceur), ni celui d'un jeu ajouté à la main (ses saves).
    pub fn of(game: &DetectedGame, host: &Host) -> Self {
        let usable = |dir: &&PathBuf| !too_broad(dir, host);
        let dirs = game
            .install_dir
            .iter()
            .filter(|_| !matches!(game.source, GameSource::Manual | GameSource::NonSteam))
            .filter(usable)
            .cloned()
            .collect();
        let prefixes = game.proton_prefix.iter().filter(usable).cloned().collect();
        Self { dirs, prefixes }
    }

    pub fn is_empty(&self) -> bool {
        self.dirs.is_empty() && self.prefixes.is_empty()
    }
}

pub(crate) fn too_broad(dir: &Path, host: &Host) -> bool {
    let system: Vec<PathBuf> = match host {
        Host::Windows(dirs) => vec![dirs.windows.clone()],
        Host::Linux(_) => ["/usr", "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/etc"]
            .into_iter()
            .map(PathBuf::from)
            .collect(),
    };
    !dir.is_absolute()
        || dir.parent().is_none()
        || host.home().starts_with(dir)
        || system.iter().any(|s| dir.starts_with(s))
}

/// Jeu Steam ou raccourci Steam : `RunningAppID` ou l'environnement des processus disent s'il est ouvert.
pub fn launched_by_steam(game: &DetectedGame) -> bool {
    game.steam_appid.is_some()
        && matches!(
            game.source,
            GameSource::Steam | GameSource::NonSteam | GameSource::ProtonPrefix
        )
}

#[derive(Debug, Clone)]
pub struct WatchConfig {
    pub poll: Duration,
    pub quiet: Duration,
    pub catch_up: Duration,
    pub retry: Duration,
    pub check: Duration,
    /// Un jeu ajouté doit être noté avant son premier lancement : c'est la seule preuve qu'il n'avait rien avant.
    pub installs: Duration,
}

impl Default for WatchConfig {
    fn default() -> Self {
        Self {
            poll: Duration::from_secs(2),
            quiet: Duration::from_secs(10),
            catch_up: Duration::from_secs(30 * 60),
            retry: Duration::from_secs(60),
            check: CHECK_INTERVAL,
            installs: Duration::from_secs(5),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchAction {
    Started(u32),
    Stopped(u32),
    Backup(u32),
    Check,
    CatchUp,
    Flush,
}

/// Flux d'événements ouvert : la vérification périodique ne sert plus que de filet de sécurité.
pub const LIVE_CHECK_FACTOR: u32 = 5;

#[derive(Debug, Clone)]
pub struct Scheduler {
    config: WatchConfig,
    live: bool,
    running: BTreeSet<u32>,
    due: BTreeMap<u32, Instant>,
    next_catch_up: Instant,
    next_flush: Option<Instant>,
    next_check: Instant,
    last_check: Option<Instant>,
    played: BTreeMap<u32, SystemTime>,
    started: BTreeMap<u32, SystemTime>,
    ended: BTreeMap<u32, SystemTime>,
}

impl Scheduler {
    pub fn new(config: WatchConfig, now: Instant) -> Self {
        Self {
            config,
            live: false,
            running: BTreeSet::new(),
            due: BTreeMap::new(),
            next_catch_up: now,
            next_flush: None,
            next_check: now,
            last_check: None,
            played: BTreeMap::new(),
            started: BTreeMap::new(),
            ended: BTreeMap::new(),
        }
    }

    /// Une partie a été vue ouverte puis fermée depuis la dernière sauvegarde de ce jeu : quand elle a commencé.
    pub fn take_played(&mut self, appid: u32) -> Option<SystemTime> {
        self.played.remove(&appid)
    }

    /// Fin de la dernière partie vue de ce jeu.
    pub fn take_ended(&mut self, appid: u32) -> Option<SystemTime> {
        self.ended.remove(&appid)
    }

    pub fn running(&self) -> &BTreeSet<u32> {
        &self.running
    }

    pub fn is_pending(&self, appid: u32) -> bool {
        self.running.contains(&appid) || self.due.contains_key(&appid)
    }

    pub fn pending(&self) -> BTreeSet<u32> {
        self.running.iter().chain(self.due.keys()).copied().collect()
    }

    pub fn observe(&mut self, now: Instant, running: BTreeSet<u32>) -> Vec<WatchAction> {
        let mut actions = Vec::new();
        for appid in running.difference(&self.running) {
            self.due.remove(appid);
            self.started.insert(*appid, SystemTime::now());
            actions.push(WatchAction::Started(*appid));
        }
        for appid in self.running.difference(&running) {
            self.due.insert(*appid, now + self.config.quiet);
            let started = self.started.remove(appid).unwrap_or_else(SystemTime::now);
            self.played.insert(*appid, started);
            self.ended.insert(*appid, SystemTime::now());
            actions.push(WatchAction::Stopped(*appid));
        }
        self.running = running;
        let ready: Vec<u32> = self
            .due
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(appid, _)| *appid)
            .collect();
        for appid in ready {
            self.due.remove(&appid);
            actions.push(WatchAction::Backup(appid));
        }
        if now >= self.next_check {
            self.next_check = now + self.check_interval();
            actions.push(WatchAction::Check);
        }
        if now >= self.next_catch_up {
            self.next_catch_up = now + self.config.catch_up;
            self.next_flush = None;
            actions.push(WatchAction::CatchUp);
        } else if self.next_flush.is_some_and(|at| now >= at) {
            self.next_flush = None;
            actions.push(WatchAction::Flush);
        }
        actions
    }

    pub fn checked(&mut self, now: Instant, reachable: bool) {
        self.last_check = Some(now);
        if !reachable {
            self.next_check = self.next_check.min(now + self.config.retry);
        }
    }

    pub fn check_soon(&mut self, now: Instant) {
        self.next_check = now;
    }

    pub fn check_after_event(&mut self, now: Instant, gap: Duration) {
        let earliest = self.last_check.map_or(now, |at| (at + gap).max(now));
        self.next_check = self.next_check.min(earliest);
    }

    fn check_interval(&self) -> Duration {
        if self.live {
            self.config.check * LIVE_CHECK_FACTOR
        } else {
            self.config.check
        }
    }

    pub fn set_live(&mut self, now: Instant, live: bool) {
        self.live = live;
        self.next_check = self.next_check.min(now + self.check_interval());
    }

    pub fn set_waiting(&mut self, now: Instant, waiting: bool) {
        self.next_flush = match (waiting, self.next_flush) {
            (false, _) => None,
            (true, Some(at)) => Some(at),
            (true, None) => Some(now + self.config.retry),
        };
    }
}

#[derive(Debug)]
pub enum WatchEvent {
    GameStarted(u32),
    GameStopped(u32),
    Backup {
        game: GameKey,
        name: String,
        result: Result<BackupOutcome, String>,
    },
    Flushed(FlushReport),
    Retrieving {
        game: GameKey,
        name: String,
    },
    Checked(CheckReport),
    /// Flux d'événements du serveur ouvert ou fermé : les vérifications périodiques peuvent s'espacer.
    Live(bool),
    ProbeFailed(String),
    ScanFailed(String),
    /// Des dossiers sont proposés pour un jeu sans sauvegarde trouvée : une fois au plus par jeu, après sa fermeture.
    Suggested {
        game: GameKey,
        name: String,
    },
}

pub type Scan = Arc<dyn Fn() -> Vec<DetectedGame> + Send + Sync>;
pub type Fingerprint = Arc<dyn Fn() -> u64 + Send + Sync>;

pub struct SyncSetup {
    pub host: Host,
    pub probe: fn() -> Box<dyn GameProbe>,
    pub fingerprint: Fingerprint,
    pub live: Option<LiveConfig>,
}

pub struct Watch {
    pub probe: Box<dyn GameProbe>,
    pub scan: Scan,
    pub config: WatchConfig,
    pub sync: Option<SyncSetup>,
}

const RETRIEVE_LOCK_WAIT: Duration = Duration::from_secs(5);
/// À relever sur l'appareil : dans la boucle, un scan plus long peut faire manquer le début ou la fin d'une partie ;
/// en tâche de fond, il concurrence le jeu qu'on lance.
const SLOW_SCAN: Duration = Duration::from_secs(2);

fn timed(scan: Scan, data_dir: PathBuf) -> Scan {
    Arc::new(move || {
        let started = Instant::now();
        let games = scan();
        let took = started.elapsed();
        if took > SLOW_SCAN {
            crate::launch::Log::new(&data_dir).write(&format!(
                "recherche des jeux lente : {} jeux en {:.1} s",
                games.len(),
                took.as_secs_f64()
            ));
        }
        games
    })
}

pub async fn run(engine: &Engine, watch: Watch, mut on_event: impl FnMut(WatchEvent), stop: impl Future<Output = ()>) {
    let Watch {
        mut probe,
        scan,
        config,
        sync,
    } = watch;
    let scan = timed(scan, engine.state().dir().to_path_buf());
    let mut scheduler = Scheduler::new(config.clone(), Instant::now());
    let mut checker = Checker::new();
    let mut installs = Installs::default();
    if let Some(sync) = &sync {
        let fingerprint = Arc::clone(&sync.fingerprint);
        installs.known = tokio::task::spawn_blocking(move || fingerprint()).await.ok();
    }
    let mut probe_failed = false;
    let state = engine.state();
    let mut observing = Observing::new(Instant::now(), sync.as_ref().map(|s| (s.probe)()));
    let mut live = false;
    let check_gap = sync
        .as_ref()
        .and_then(|s| s.live.as_ref())
        .map_or(Duration::ZERO, |live| live.check_gap);
    let (mut signals, _listener) = match sync.as_ref().and_then(|s| s.live.clone()) {
        Some(live_config) => {
            let (sender, receiver) = tokio::sync::mpsc::channel(32);
            let task = tokio::spawn(live::listen(engine.client().clone(), sender, live_config));
            (Some(receiver), Some(AbortOnDrop(task)))
        }
        None => (None, None),
    };
    tokio::pin!(stop);
    loop {
        let running = match probe.running() {
            Ok(running) => {
                probe_failed = false;
                running
            }
            Err(error) => {
                if !probe_failed {
                    on_event(WatchEvent::ProbeFailed(error.to_string()));
                }
                probe_failed = true;
                scheduler.running().clone()
            }
        };
        let actions = scheduler.observe(Instant::now(), running);
        for action in actions {
            match action {
                WatchAction::Started(appid) => {
                    observing.started(state, |g| g.steam_appid == Some(appid));
                    on_event(WatchEvent::GameStarted(appid));
                }
                WatchAction::Stopped(appid) => on_event(WatchEvent::GameStopped(appid)),
                WatchAction::Backup(appid) => {
                    let played = scheduler.take_played(appid);
                    let ended = scheduler.take_ended(appid);
                    let Some(games) = scan_games(&scan, &mut on_event).await else {
                        continue;
                    };
                    observing.seen(&games);
                    checker.saw_appeared(note_installed(state, &games).unwrap_or_default());
                    for game in games.iter().filter(|g| g.steam_appid == Some(appid)) {
                        if let Some(started) = played {
                            let _ = engine.note_session(game, Some(started)).await;
                            if let Some(sync) = &sync {
                                observing.walk(state, &sync.host, game, started, ended.unwrap_or_else(SystemTime::now));
                            }
                        }
                        let pending = state.pending_pull(&game.key).ok().flatten().is_some();
                        if backup(engine, game, &mut on_event).await || pending {
                            checker.examine_soon(game.key.clone());
                            scheduler.check_soon(Instant::now());
                        }
                    }
                }
                WatchAction::Check => {
                    let Some(sync) = &sync else {
                        continue;
                    };
                    let fingerprint = Arc::clone(&sync.fingerprint);
                    let fingerprint = tokio::task::spawn_blocking(move || fingerprint()).await.ok();
                    let syncer =
                        Syncer::new(engine, sync.host.clone(), (sync.probe)()).with_lock_wait(RETRIEVE_LOCK_WAIT);
                    let pending = scheduler.pending();
                    let report = checker
                        .check(
                            &syncer,
                            fingerprint,
                            || scan_quietly(&scan),
                            |game| game.steam_appid.is_some_and(|id| pending.contains(&id)),
                            |game| {
                                on_event(WatchEvent::Retrieving {
                                    game: game.key.clone(),
                                    name: game.name.clone(),
                                })
                            },
                        )
                        .await;
                    scheduler.checked(Instant::now(), report.reachable());
                    // Retenue passagère (sauvegarde tout juste écrite, fichier verrouillé) : nouvel essai dès sa fin.
                    let mut waiting = false;
                    for (key, _, outcome) in &report.outcomes {
                        if matches!(outcome, Ok(SyncOutcome::Held(Hold::RecentWrite | Hold::Locked))) {
                            checker.examine_soon(key.clone());
                            waiting = true;
                        }
                    }
                    if waiting {
                        scheduler.check_after_event(Instant::now(), crate::sync::RECENT_WRITE + Duration::from_secs(5));
                    }
                    on_event(WatchEvent::Checked(report));
                }
                WatchAction::CatchUp => {
                    if let Some(games) = scan_games(&scan, &mut on_event).await {
                        observing.seen(&games);
                        checker.saw_appeared(note_installed(state, &games).unwrap_or_default());
                        let mut examine = false;
                        for game in &games {
                            engine.remember_classes(game);
                            let busy = game.steam_appid.is_some_and(|id| scheduler.is_pending(id));
                            if busy {
                                continue;
                            }
                            // Sans partie vue, un envoi ne part que sur la tête : sinon la vérification décide.
                            let blind = game.installed && !engine.catch_up_allowed(game).await.unwrap_or(false);
                            let held = if blind {
                                true
                            } else if game.installed {
                                backup(engine, game, &mut on_event).await
                            } else {
                                keep(engine, game, &mut on_event).await
                            };
                            if held && game.installed {
                                checker.examine_soon(game.key.clone());
                                examine = true;
                            }
                        }
                        if examine {
                            scheduler.check_soon(Instant::now());
                        }
                    }
                    if flush(engine, &mut on_event).await {
                        scheduler.check_soon(Instant::now());
                    }
                }
                WatchAction::Flush => {
                    if flush(engine, &mut on_event).await {
                        scheduler.check_soon(Instant::now());
                    }
                }
            }
        }
        if let Some(sync) = &sync {
            for (game, name) in observing.upkeep(state, &sync.host, scheduler.running()).await {
                on_event(WatchEvent::Suggested { game, name });
            }
        }
        let waiting = engine.state().queue_len().map(|n| n > 0).unwrap_or(false);
        scheduler.set_waiting(Instant::now(), waiting);
        // Un jeu ajouté pendant une partie est noté à sa fin, avec le scan de la sauvegarde.
        if let Some(sync) = sync.as_ref().filter(|_| scheduler.running().is_empty()) {
            installs.start(Instant::now(), &config, &sync.fingerprint, &scan);
        }
        tokio::select! {
            () = &mut stop => break,
            () = tokio::time::sleep(config.poll) => {}
            done = installs.scanned() => {
                if let Some((print, at, games)) = done {
                    observing.seen(&games);
                    let appeared = note_installed(state, &games).unwrap_or_default();
                    if !appeared.is_empty() {
                        checker.saw_appeared(appeared);
                        checker.reuse_scan(at, print, games);
                        scheduler.check_soon(Instant::now());
                    }
                }
            }
            signal = next_signal(&mut signals) => match signal {
                Some(first) => {
                    let now = Instant::now();
                    let mut batch = vec![first];
                    if let Some(receiver) = signals.as_mut() {
                        while let Ok(more) = receiver.try_recv() {
                            batch.push(more);
                        }
                    }
                    for signal in batch {
                        if signal.wants_check() {
                            scheduler.check_after_event(now, check_gap);
                        }
                        let open = match signal {
                            Live::Open => true,
                            Live::Closed | Live::Unsupported | Live::Refused(_) => false,
                            Live::Event(_) => continue,
                        };
                        scheduler.set_live(now, open);
                        if open != live {
                            live = open;
                            on_event(WatchEvent::Live(open));
                        }
                    }
                }
                None => signals = None,
            },
        }
    }
}

/// Jeu lancé hors de Steam : la sonde est plus coûteuse que `running`, elle passe moins souvent.
const OUTSIDE_POLL: Duration = Duration::from_secs(15);
const LOOK_EVERY: Duration = Duration::from_secs(30);

type OutsidePass = (
    observed::OutsideSteam,
    Box<dyn GameProbe>,
    Vec<GameKey>,
    Vec<(GameKey, SystemTime)>,
);

/// Dossiers modifiés pendant une partie, pour les jeux sans sauvegarde trouvée : tout se lit hors de la boucle, la
/// sonde des jeux lancés hors de Steam comprise. Elle a sa propre instance : `running` reste à la boucle.
struct Observing {
    games: Arc<Vec<DetectedGame>>,
    /// Absent pendant un passage : il n'y en a jamais deux à la fois.
    outside: Option<(observed::OutsideSteam, Box<dyn GameProbe>)>,
    passing: Option<tokio::task::JoinHandle<OutsidePass>>,
    open: BTreeSet<GameKey>,
    next_outside: Instant,
    next_look: Instant,
    looking: Option<tokio::task::JoinHandle<Vec<(GameKey, String)>>>,
}

impl Observing {
    fn new(now: Instant, probe: Option<Box<dyn GameProbe>>) -> Self {
        Self {
            games: Arc::new(Vec::new()),
            outside: probe
                .filter(|p| p.sees_processes())
                .map(|p| (observed::OutsideSteam::default(), p)),
            passing: None,
            open: BTreeSet::new(),
            next_outside: now + OUTSIDE_POLL,
            next_look: now + LOOK_EVERY,
            looking: None,
        }
    }

    fn seen(&mut self, games: &[DetectedGame]) {
        self.games = Arc::new(games.to_vec());
    }

    fn started(&self, state: &Arc<LocalState>, which: impl Fn(&DetectedGame) -> bool) {
        for game in self.games.iter().filter(|g| which(g) && observed::eligible(g)) {
            let _ = observed::started(state, &game.key);
        }
    }

    fn walk(&self, state: &Arc<LocalState>, host: &Host, game: &DetectedGame, started: SystemTime, ended: SystemTime) {
        if !observed::eligible(game) {
            return;
        }
        let (state, host, game) = (Arc::clone(state), host.clone(), game.clone());
        tokio::task::spawn_blocking(move || {
            let walked = observed::walk(
                &state,
                &host,
                &game,
                started,
                ended,
                SystemTime::now(),
                observed::WalkLimits::default(),
            );
            let _ = observed::record_part(&state, &game.key, walked, ended);
        });
    }

    async fn upkeep(
        &mut self,
        state: &Arc<LocalState>,
        host: &Host,
        steam_running: &BTreeSet<u32>,
    ) -> Vec<(GameKey, String)> {
        let now = Instant::now();
        if self.passing.as_ref().is_some_and(tokio::task::JoinHandle::is_finished)
            && let Some(task) = self.passing.take()
            && let Ok((outside, probe, opened, ended)) = task.await
        {
            self.open = outside.open_games();
            self.outside = Some((outside, probe));
            self.started(state, |g| opened.contains(&g.key));
            let games = Arc::clone(&self.games);
            for (key, started) in ended {
                if let Some(game) = games.iter().find(|g| g.key == key) {
                    self.walk(state, host, game, started, SystemTime::now());
                }
            }
        }
        if now >= self.next_outside
            && let Some((mut outside, mut probe)) = self.outside.take()
        {
            self.next_outside = now + OUTSIDE_POLL;
            let (host, games) = (host.clone(), Arc::clone(&self.games));
            self.passing = Some(tokio::task::spawn_blocking(move || {
                let (opened, ended) = outside.poll(
                    &host,
                    &games,
                    &mut |hints| probe.running_among(hints).ok(),
                    SystemTime::now(),
                );
                (outside, probe, opened, ended)
            }));
        }
        let mut announce = Vec::new();
        if self.looking.as_ref().is_some_and(tokio::task::JoinHandle::is_finished)
            && let Some(task) = self.looking.take()
        {
            announce = task.await.unwrap_or_default();
        }
        if self.looking.is_none() && now >= self.next_look && !self.games.is_empty() {
            self.next_look = now + LOOK_EVERY;
            let (state, host, games) = (Arc::clone(state), host.clone(), Arc::clone(&self.games));
            let running = steam_running.clone();
            let open = self.open.clone();
            self.looking = Some(tokio::task::spawn_blocking(move || {
                let busy = |game: &DetectedGame| {
                    game.steam_appid.is_some_and(|id| running.contains(&id)) || open.contains(&game.key)
                };
                observed::second_look(&state, &host, &games, &busy, SystemTime::now()).unwrap_or_default()
            }));
        }
        announce
    }
}

type Scanned = (u64, Option<(UnixMillis, Vec<DetectedGame>)>);

/// Hors de la boucle : un scan au lancement d'un jeu ne doit pas faire manquer le début de la partie.
#[derive(Default)]
struct Installs {
    next: Option<Instant>,
    known: Option<u64>,
    pending: Option<tokio::task::JoinHandle<Scanned>>,
}

impl Installs {
    fn start(&mut self, now: Instant, config: &WatchConfig, fingerprint: &Fingerprint, scan: &Scan) {
        if self.pending.is_some() || self.next.is_some_and(|next| now < next) {
            return;
        }
        self.next = Some(now + config.installs);
        let (fingerprint, scan, known) = (Arc::clone(fingerprint), Arc::clone(scan), self.known);
        self.pending = Some(tokio::task::spawn_blocking(move || {
            let print = fingerprint();
            let games = (known != Some(print)).then(|| (UnixMillis::now(), scan()));
            (print, games)
        }));
    }

    async fn scanned(&mut self) -> Option<(u64, UnixMillis, Vec<DetectedGame>)> {
        let Some(task) = self.pending.as_mut() else {
            return std::future::pending().await;
        };
        let done = task.await.ok();
        self.pending = None;
        let (print, games) = done?;
        self.known = Some(print);
        games.map(|(at, games)| (print, at, games))
    }
}

struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

async fn next_signal(signals: &mut Option<tokio::sync::mpsc::Receiver<Live>>) -> Option<Live> {
    match signals {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

async fn scan_games(scan: &Scan, on_event: &mut impl FnMut(WatchEvent)) -> Option<Vec<DetectedGame>> {
    let scan = Arc::clone(scan);
    match tokio::task::spawn_blocking(move || scan()).await {
        Ok(games) => Some(games),
        Err(error) => {
            on_event(WatchEvent::ScanFailed(error.to_string()));
            None
        }
    }
}

async fn scan_quietly(scan: &Scan) -> Option<Vec<DetectedGame>> {
    let scan = Arc::clone(scan);
    tokio::task::spawn_blocking(move || scan()).await.ok()
}

/// Vrai quand la sauvegarde attend l'examen du jeu : une vérification doit suivre tout de suite.
async fn backup(engine: &Engine, game: &DetectedGame, on_event: &mut impl FnMut(WatchEvent)) -> bool {
    let result = engine
        .backup(game, SnapshotReason::Auto)
        .await
        .map_err(|e| e.to_string());
    announce(game, result, on_event)
}

/// Jeu désinstallé (prefix seul) : jamais une sauvegarde ordinaire, qui finirait en deux parties à départager.
async fn keep(engine: &Engine, game: &DetectedGame, on_event: &mut impl FnMut(WatchEvent)) -> bool {
    let result = keep_uninstalled(engine, game).await.map_err(|e| e.to_string());
    announce(game, result, on_event)
}

fn announce(game: &DetectedGame, result: Result<BackupOutcome, String>, on_event: &mut impl FnMut(WatchEvent)) -> bool {
    let examining = matches!(result, Ok(BackupOutcome::Skipped(SkipReason::Examining)));
    on_event(WatchEvent::Backup {
        game: game.key.clone(),
        name: game.name.clone(),
        result,
    });
    examining
}

/// Vrai quand le serveur vient de revenir.
async fn flush(engine: &Engine, on_event: &mut impl FnMut(WatchEvent)) -> bool {
    if engine.state().queue_len().unwrap_or(0) == 0 {
        return false;
    }
    match engine.flush_queue().await {
        Ok(report) => {
            let back = !report.sent.is_empty() && report.waiting.is_none();
            on_event(WatchEvent::Flushed(report));
            back
        }
        Err(error) => {
            on_event(WatchEvent::ScanFailed(error.to_string()));
            false
        }
    }
}

pub fn system_probe() -> Box<dyn GameProbe> {
    #[cfg(target_os = "linux")]
    {
        Box::new(proc::ProcProbe::new())
    }
    #[cfg(windows)]
    {
        Box::new(registry::SteamRegistryProbe::default())
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    {
        Box::new(NoProbe)
    }
}

#[derive(Debug, Default)]
pub struct NoProbe;

impl GameProbe for NoProbe {
    fn running(&mut self) -> io::Result<BTreeSet<u32>> {
        Ok(BTreeSet::new())
    }
}

/// Raccourci non-Steam : `SteamAppId` vaut 0 et l'appid est dans les 32 bits de poids fort de `SteamGameId`.
pub fn appid_from_environ(environ: &[u8]) -> Option<u32> {
    let (mut app, mut game, mut compat) = (None, None, None);
    for var in environ.split(|b| *b == 0) {
        let Ok(var) = std::str::from_utf8(var) else {
            continue;
        };
        if let Some(value) = var.strip_prefix("SteamAppId=") {
            app = value.parse::<u32>().ok().filter(|id| *id != 0);
        } else if let Some(value) = var.strip_prefix("SteamGameId=") {
            game = value.parse::<u64>().ok().and_then(|id| {
                let appid = if id > u64::from(u32::MAX) { id >> 32 } else { id };
                u32::try_from(appid).ok().filter(|id| *id != 0)
            });
        } else if let Some(value) = var.strip_prefix("STEAM_COMPAT_DATA_PATH=") {
            compat = value
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .and_then(|last| last.parse::<u32>().ok())
                .filter(|id| *id != 0);
        }
    }
    app.or(game).or(compat)
}

#[cfg(target_os = "linux")]
pub mod proc {
    use std::collections::{BTreeSet, HashMap};
    use std::ffi::OsStr;
    use std::fs;
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    use super::{GameProbe, ProcessHints, appid_from_environ};

    /// L'environnement n'est lu qu'une fois par processus ; la date de démarrage déjoue la réutilisation d'un pid.
    #[derive(Debug)]
    pub struct ProcProbe {
        root: PathBuf,
        known: HashMap<u32, (u64, Option<u32>)>,
    }

    impl ProcProbe {
        pub fn new() -> Self {
            Self::with_root("/proc")
        }

        pub fn with_root(root: impl Into<PathBuf>) -> Self {
            Self {
                root: root.into(),
                known: HashMap::new(),
            }
        }
    }

    impl Default for ProcProbe {
        fn default() -> Self {
            Self::new()
        }
    }

    impl GameProbe for ProcProbe {
        fn running(&mut self) -> io::Result<BTreeSet<u32>> {
            let mut alive = HashMap::with_capacity(self.known.len());
            let mut running = BTreeSet::new();
            for entry in fs::read_dir(&self.root)?.flatten() {
                let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
                    continue;
                };
                let dir = entry.path();
                let Some(start) = fs::read_to_string(dir.join("stat")).ok().and_then(|s| start_time(&s)) else {
                    continue;
                };
                let appid = match self.known.get(&pid) {
                    Some((known_start, appid)) if *known_start == start => *appid,
                    _ => fs::read(dir.join("environ"))
                        .ok()
                        .and_then(|environ| appid_from_environ(&environ)),
                };
                if let Some(appid) = appid {
                    running.insert(appid);
                }
                alive.insert(pid, (start, appid));
            }
            self.known = alive;
            Ok(running)
        }

        fn running_from(&mut self, dirs: &[PathBuf], prefixes: &[PathBuf]) -> io::Result<bool> {
            running_from(&self.root, dirs, prefixes)
        }

        fn sees_processes(&self) -> bool {
            true
        }

        fn running_among(&mut self, games: &[ProcessHints]) -> io::Result<Vec<bool>> {
            running_among(&self.root, games)
        }
    }

    fn real(path: &Path) -> PathBuf {
        fs::canonicalize(path).unwrap_or_else(|_| path.components().collect())
    }

    /// Programme ou dossier courant sous `dirs` (jeu natif, Java, scripts), ou `WINEPREFIX` sur l'un des `prefixes`.
    pub fn running_from(root: &Path, dirs: &[PathBuf], prefixes: &[PathBuf]) -> io::Result<bool> {
        let hints = ProcessHints {
            dirs: dirs.to_vec(),
            prefixes: prefixes.to_vec(),
        };
        Ok(running_among(root, std::slice::from_ref(&hints))?[0])
    }

    /// Une seule lecture de `root` pour tous les jeux.
    pub fn running_among(root: &Path, games: &[ProcessHints]) -> io::Result<Vec<bool>> {
        let mut found = vec![false; games.len()];
        if games.iter().all(ProcessHints::is_empty) {
            return Ok(found);
        }
        let wanted: Vec<(Vec<PathBuf>, Vec<PathBuf>)> = games
            .iter()
            .map(|h| {
                let dirs = h.dirs.iter().flat_map(|d| [d.clone(), real(d)]).collect();
                let prefixes = h
                    .prefixes
                    .iter()
                    .flat_map(|p| [real(p), real(&p.join("pfx"))])
                    .collect();
                (dirs, prefixes)
            })
            .collect();
        let any_prefix = wanted.iter().any(|(_, p)| !p.is_empty());
        let me = std::process::id();
        // Lancés par Steam, ce processus et ses parents ont le dossier du jeu pour dossier courant.
        let ancestors = ancestors(root, me);
        for entry in fs::read_dir(root)?.flatten() {
            let Some(pid) = entry.file_name().to_str().and_then(|n| n.parse::<u32>().ok()) else {
                continue;
            };
            if pid == me || ancestors.contains(&pid) {
                continue;
            }
            let dir = entry.path();
            let links: Vec<PathBuf> = ["exe", "cwd"]
                .iter()
                .filter_map(|link| fs::read_link(dir.join(link)).ok())
                .collect();
            let prefix = any_prefix
                .then(|| fs::read(dir.join("environ")).ok())
                .flatten()
                .and_then(|environ| {
                    environ
                        .split(|b| *b == 0)
                        .find_map(|var| var.strip_prefix(b"WINEPREFIX="))
                        .filter(|value| !value.is_empty())
                        .map(|value| real(Path::new(OsStr::from_bytes(value))))
                });
            for (index, (dirs, prefixes)) in wanted.iter().enumerate() {
                found[index] |= links.iter().any(|t| dirs.iter().any(|d| t.starts_with(d)))
                    || prefix.as_ref().is_some_and(|p| prefixes.contains(p));
            }
            if found.iter().all(|f| *f) {
                break;
            }
        }
        Ok(found)
    }

    fn ancestors(root: &Path, me: u32) -> BTreeSet<u32> {
        let mut found = BTreeSet::new();
        let mut pid = me;
        while let Some(parent) = fs::read_to_string(root.join(pid.to_string()).join("stat"))
            .ok()
            .and_then(|stat| parent_pid(&stat))
        {
            if parent == 0 || !found.insert(parent) {
                break;
            }
            pid = parent;
        }
        found
    }

    pub fn parent_pid(stat: &str) -> Option<u32> {
        let after = &stat[stat.rfind(')')? + 1..];
        after.split_whitespace().nth(1)?.parse().ok()
    }

    /// Compté après la parenthèse fermante : le nom du processus peut contenir espaces et parenthèses.
    pub fn start_time(stat: &str) -> Option<u64> {
        let after = &stat[stat.rfind(')')? + 1..];
        after.split_whitespace().nth(19)?.parse().ok()
    }
}

#[cfg(windows)]
pub mod registry {
    use std::collections::BTreeSet;
    use std::io;
    use std::os::windows::process::CommandExt;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    use super::{GameProbe, ProcessHints, exe_names, tasklist_names};

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    /// La liste des processus sert quelques secondes : un aperçu de 50 jeux ne lance pas 50 fois `tasklist`.
    #[derive(Debug, Default)]
    pub struct SteamRegistryProbe {
        processes: Option<(Instant, BTreeSet<String>)>,
        /// Programmes de chaque dossier de jeu : relus au plus toutes les dix minutes, pas à chaque passage.
        exes: std::collections::HashMap<Vec<PathBuf>, (Instant, BTreeSet<String>)>,
    }

    impl SteamRegistryProbe {
        fn processes(&mut self) -> io::Result<&BTreeSet<String>> {
            let recent = self
                .processes
                .take()
                .filter(|(at, _)| at.elapsed() <= Duration::from_secs(5));
            let listed = match recent {
                Some(listed) => listed,
                None => (Instant::now(), tasklist()?),
            };
            Ok(&self.processes.insert(listed).1)
        }
    }

    pub(crate) fn tasklist() -> io::Result<BTreeSet<String>> {
        let windows = std::env::var_os("SystemRoot").map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from);
        let output = Command::new(windows.join("System32").join("tasklist.exe"))
            .args(["/fo", "csv", "/nh"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other("liste des processus indisponible"));
        }
        Ok(tasklist_names(&String::from_utf8_lossy(&output.stdout)))
    }

    impl GameProbe for SteamRegistryProbe {
        fn running(&mut self) -> io::Result<BTreeSet<u32>> {
            let key = match RegKey::predef(HKEY_CURRENT_USER).open_subkey("Software\\Valve\\Steam") {
                Ok(key) => key,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
                Err(error) => return Err(error),
            };
            let running: u32 = key.get_value("RunningAppID").unwrap_or(0);
            Ok(if running == 0 {
                BTreeSet::new()
            } else {
                BTreeSet::from([running])
            })
        }

        fn running_from(&mut self, dirs: &[PathBuf], _: &[PathBuf]) -> io::Result<bool> {
            if dirs.is_empty() {
                return Ok(false);
            }
            let names = exe_names(dirs);
            if names.is_empty() {
                return Err(io::Error::other("aucun programme trouvé dans le dossier du jeu"));
            }
            Ok(!self.processes()?.is_disjoint(&names))
        }

        fn sees_processes(&self) -> bool {
            true
        }

        fn running_among(&mut self, games: &[ProcessHints]) -> io::Result<Vec<bool>> {
            let mut names = Vec::with_capacity(games.len());
            for hints in games {
                let fresh = self
                    .exes
                    .get(&hints.dirs)
                    .filter(|(at, _)| at.elapsed() <= Duration::from_secs(600))
                    .map(|(_, names)| names.clone());
                let found = fresh.unwrap_or_else(|| {
                    let found = exe_names(&hints.dirs);
                    self.exes.insert(hints.dirs.clone(), (Instant::now(), found.clone()));
                    found
                });
                names.push(found);
            }
            let processes = self.processes()?;
            Ok(names.iter().map(|n| !processes.is_disjoint(n)).collect())
        }
    }
}

/// Présents dans le dossier de presque chaque jeu Unity, Unreal ou Chromium : ils trahiraient n'importe quel autre jeu ouvert.
#[cfg(any(windows, test))]
const SHARED_HELPERS: &[&str] = &["unitycrashhandler", "crashreportclient", "unins0", "crashpad_handler"];

/// Le nom suffit : aucune poignée n'est ouverte sur le processus du jeu (anti-triche).
#[cfg(any(windows, test))]
fn exe_names(dirs: &[PathBuf]) -> BTreeSet<String> {
    const MAX_DEPTH: usize = 6;
    const MAX_ENTRIES: usize = 50_000;
    let mut names = BTreeSet::new();
    let mut seen = 0;
    let mut pending: Vec<(PathBuf, usize)> = dirs.iter().map(|d| (d.clone(), 0)).collect();
    while let Some((dir, depth)) = pending.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            seen += 1;
            if seen > MAX_ENTRIES {
                return names;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let name = entry.file_name().to_string_lossy().to_lowercase();
            if kind.is_dir() && depth < MAX_DEPTH {
                pending.push((entry.path(), depth + 1));
            } else if kind.is_file() && name.ends_with(".exe") && !SHARED_HELPERS.iter().any(|h| name.starts_with(h)) {
                names.insert(name);
            }
        }
    }
    names
}

#[cfg(any(windows, test))]
fn tasklist_names(csv: &str) -> BTreeSet<String> {
    csv.lines()
        .filter_map(|line| Some(line.strip_prefix('"')?.split_once('"')?.0.to_lowercase()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sonde des jeux hors de Steam qui ne rend la main que libérée : la boucle ne doit jamais l'attendre.
    struct Stuck {
        calls: Arc<std::sync::atomic::AtomicUsize>,
        free: Arc<(std::sync::Mutex<bool>, std::sync::Condvar)>,
    }

    impl GameProbe for Stuck {
        fn running(&mut self) -> io::Result<BTreeSet<u32>> {
            Ok(BTreeSet::new())
        }

        fn sees_processes(&self) -> bool {
            true
        }

        fn running_among(&mut self, games: &[ProcessHints]) -> io::Result<Vec<bool>> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let (lock, freed) = &*self.free;
            let mut free = lock.lock().unwrap();
            while !*free {
                free = freed.wait(free).unwrap();
            }
            Ok(vec![false; games.len()])
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_slow_outside_probe_never_holds_the_loop() {
        use crate::detect::fixtures::SteamTree;
        use crate::detect::{LauncherRoots, ScanOptions, scan};
        use std::sync::atomic::Ordering;

        let tmp = tempfile::tempdir().unwrap();
        let tree = SteamTree::linux(tmp.path());
        tree.game(700_100, "Hollow Dream", None);
        let host = Host::Linux(tree.linux_dirs());
        let state = Arc::new(LocalState::open(&tmp.path().join("etat")).unwrap());
        let mut options = ScanOptions::new(host.clone());
        options.steam_roots = Some(vec![tree.root.clone()]);
        options.launchers = Some(LauncherRoots::default());
        let mut game = scan(&options)
            .games
            .into_iter()
            .find(|g| g.steam_appid == Some(700_100))
            .unwrap();
        game.steam_appid = None;
        game.source = GameSource::HeroicGog;

        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let free = Arc::new((std::sync::Mutex::new(false), std::sync::Condvar::new()));
        let probe = Stuck {
            calls: Arc::clone(&calls),
            free: Arc::clone(&free),
        };
        let mut observing = Observing::new(Instant::now(), Some(Box::new(probe)));
        observing.seen(&[game]);
        let none = BTreeSet::new();
        for _ in 0..3 {
            observing.next_outside = Instant::now();
            let pass = observing.upkeep(&state, &host, &none);
            assert!(
                tokio::time::timeout(Duration::from_secs(5), pass).await.is_ok(),
                "la boucle attend la sonde"
            );
        }
        for _ in 0..5_000 {
            if calls.load(Ordering::SeqCst) > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1, "jamais deux passages à la fois");
        assert!(observing.outside.is_none() && observing.passing.is_some());

        *free.0.lock().unwrap() = true;
        free.1.notify_all();
        for _ in 0..5_000 {
            if observing
                .passing
                .as_ref()
                .is_some_and(tokio::task::JoinHandle::is_finished)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        observing.next_outside = Instant::now() + OUTSIDE_POLL;
        observing.upkeep(&state, &host, &none).await;
        assert!(observing.outside.is_some(), "la sonde revient pour le passage suivant");
    }

    fn set(ids: &[u32]) -> BTreeSet<u32> {
        ids.iter().copied().collect()
    }

    #[test]
    fn backup_comes_after_the_quiet_delay() {
        let start = Instant::now();
        let config = WatchConfig::default();
        let mut scheduler = Scheduler::new(config, start);
        assert_eq!(
            scheduler.observe(start, set(&[])),
            [WatchAction::Check, WatchAction::CatchUp]
        );
        let t = |s: u64| start + Duration::from_secs(s);
        assert_eq!(scheduler.observe(t(2), set(&[504230])), [WatchAction::Started(504230)]);
        assert!(scheduler.observe(t(4), set(&[504230])).is_empty());
        assert_eq!(scheduler.observe(t(6), set(&[])), [WatchAction::Stopped(504230)]);
        assert!(scheduler.is_pending(504230));
        assert!(scheduler.observe(t(14), set(&[])).is_empty());
        assert_eq!(scheduler.observe(t(16), set(&[])), [WatchAction::Backup(504230)]);
        assert!(!scheduler.is_pending(504230));
        assert!(scheduler.observe(t(18), set(&[])).is_empty());
    }

    #[test]
    fn a_closed_game_counts_as_played_once() {
        let start = Instant::now();
        let mut scheduler = Scheduler::new(WatchConfig::default(), start);
        let t = |s: u64| start + Duration::from_secs(s);
        scheduler.observe(t(0), set(&[]));
        scheduler.observe(t(2), set(&[7]));
        assert!(scheduler.take_played(7).is_none(), "encore ouvert");
        scheduler.observe(t(150), set(&[]));
        assert!(scheduler.take_played(7).is_some());
        assert!(scheduler.take_played(7).is_none());
    }

    #[test]
    fn relaunch_cancels_the_pending_backup() {
        let start = Instant::now();
        let mut scheduler = Scheduler::new(WatchConfig::default(), start);
        let t = |s: u64| start + Duration::from_secs(s);
        scheduler.observe(t(0), set(&[7]));
        scheduler.observe(t(2), set(&[]));
        assert_eq!(scheduler.observe(t(4), set(&[7])), [WatchAction::Started(7)]);
        assert!(scheduler.observe(t(30), set(&[7])).is_empty());
    }

    #[test]
    fn catch_up_every_half_hour_and_retry_while_waiting() {
        let start = Instant::now();
        let config = WatchConfig {
            check: Duration::from_secs(3600),
            ..WatchConfig::default()
        };
        let mut scheduler = Scheduler::new(config, start);
        let t = |s: u64| start + Duration::from_secs(s);
        assert_eq!(
            scheduler.observe(t(0), set(&[])),
            [WatchAction::Check, WatchAction::CatchUp]
        );
        scheduler.set_waiting(t(0), true);
        assert!(scheduler.observe(t(30), set(&[])).is_empty());
        scheduler.set_waiting(t(30), true);
        assert_eq!(scheduler.observe(t(60), set(&[])), [WatchAction::Flush]);
        scheduler.set_waiting(t(60), false);
        assert!(scheduler.observe(t(200), set(&[])).is_empty());
        assert_eq!(scheduler.observe(t(1800), set(&[])), [WatchAction::CatchUp]);
    }

    #[test]
    fn server_checked_every_two_minutes_sooner_when_unreachable() {
        let start = Instant::now();
        let config = WatchConfig {
            catch_up: Duration::from_secs(24 * 3600),
            ..WatchConfig::default()
        };
        let mut scheduler = Scheduler::new(config, start);
        let t = |s: u64| start + Duration::from_secs(s);
        assert_eq!(
            scheduler.observe(t(0), set(&[])),
            [WatchAction::Check, WatchAction::CatchUp]
        );
        scheduler.checked(t(0), true);
        assert!(scheduler.observe(t(60), set(&[])).is_empty());
        assert_eq!(scheduler.observe(t(120), set(&[])), [WatchAction::Check]);
        scheduler.checked(t(121), false);
        assert!(scheduler.observe(t(150), set(&[])).is_empty());
        assert_eq!(
            scheduler.observe(t(181), set(&[])),
            [WatchAction::Check],
            "injoignable : nouvel essai après une minute"
        );
        scheduler.checked(t(181), true);
        scheduler.check_soon(t(190));
        assert_eq!(
            scheduler.observe(t(190), set(&[])),
            [WatchAction::Check],
            "retour du réseau"
        );
    }

    #[test]
    fn a_burst_of_events_checks_once() {
        let start = Instant::now();
        let config = WatchConfig {
            catch_up: Duration::from_secs(24 * 3600),
            ..WatchConfig::default()
        };
        let mut scheduler = Scheduler::new(config, start);
        let t = |s: u64| start + Duration::from_secs(s);
        let gap = Duration::from_secs(10);
        scheduler.observe(t(0), set(&[]));
        scheduler.checked(t(0), true);
        scheduler.check_after_event(t(30), gap);
        assert_eq!(scheduler.observe(t(30), set(&[])), [WatchAction::Check]);
        scheduler.checked(t(31), true);
        for second in 31..36 {
            scheduler.check_after_event(t(second), gap);
            assert!(scheduler.observe(t(second), set(&[])).is_empty(), "{second}");
        }
        assert_eq!(scheduler.observe(t(41), set(&[])), [WatchAction::Check]);
        scheduler.checked(t(41), true);
        assert!(scheduler.observe(t(60), set(&[])).is_empty());
    }

    #[test]
    fn pending_games_include_the_quiet_delay() {
        let start = Instant::now();
        let mut scheduler = Scheduler::new(WatchConfig::default(), start);
        let t = |s: u64| start + Duration::from_secs(s);
        scheduler.observe(t(0), set(&[7, 9]));
        scheduler.observe(t(2), set(&[9]));
        assert_eq!(scheduler.pending(), set(&[7, 9]));
        scheduler.observe(t(20), set(&[]));
        assert_eq!(scheduler.pending(), set(&[9]), "fermé il y a moins de 10 s");
        scheduler.observe(t(40), set(&[]));
        assert!(scheduler.pending().is_empty());
    }

    #[test]
    fn steam_environment() {
        let env = |vars: &[&str]| vars.join("\0").into_bytes();
        assert_eq!(
            appid_from_environ(&env(&["HOME=/home/deck", "SteamAppId=504230"])),
            Some(504230)
        );
        assert_eq!(
            appid_from_environ(&env(&["SteamAppId=0", "SteamGameId=13258082980678598656"])),
            Some(0xb7fe_2c3a)
        );
        assert_eq!(appid_from_environ(&env(&["SteamGameId=1145360"])), Some(1145360));
        assert_eq!(
            appid_from_environ(&env(&[
                "STEAM_COMPAT_DATA_PATH=/home/deck/.local/share/Steam/steamapps/compatdata/3000000001/"
            ])),
            Some(3_000_000_001)
        );
        assert_eq!(appid_from_environ(&env(&["PATH=/usr/bin", "SteamAppId=abc"])), None);
        assert_eq!(appid_from_environ(b""), None);
    }

    fn hints_game(source: GameSource, install: Option<PathBuf>, prefix: Option<PathBuf>) -> DetectedGame {
        DetectedGame {
            key: "nonsteam:jeu".parse().unwrap(),
            name: "Jeu".into(),
            source,
            installed: true,
            steam_cloud: false,
            steam_appid: None,
            steam_root: PathBuf::new(),
            install_dir: install,
            proton_prefix: prefix,
            manifest_titles: Vec::new(),
            registry_ignored: false,
            confidence: crate::detect::Confidence::Manifest,
            files: Vec::new(),
            save_locations: Vec::new(),
            truncated: false,
            key_collision: false,
            suggested_key: None,
            classes: Default::default(),
            foreign_prefixes: Vec::new(),
            cloud: Default::default(),
            pending_prefix: None,
            shared: Default::default(),
            incomplete: false,
            aliases: Vec::new(),
        }
    }

    #[test]
    fn only_a_real_game_folder_tells_the_game_is_open() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home/deck");
        let host = Host::Linux(crate::detect::LinuxDirs::under_home(&home, "deck"));
        let hints = |game: &DetectedGame| ProcessHints::of(game, &host);
        let install = home.join("Games/Heroic/Jeu");
        let prefix = home.join("Games/Heroic/Prefixes/Jeu");
        let heroic = hints_game(GameSource::HeroicEpic, Some(install.clone()), Some(prefix.clone()));
        assert_eq!(
            hints(&heroic),
            ProcessHints {
                dirs: vec![install],
                prefixes: vec![prefix],
            }
        );
        assert!(!launched_by_steam(&heroic));
        let root = home.ancestors().last().unwrap().to_path_buf();
        for (source, dir) in [
            (GameSource::Manual, home.join("Jeux/Saves")),
            (GameSource::NonSteam, tmp.path().join("opt/heroic")),
            (GameSource::Lutris, home.clone()),
            (GameSource::Lutris, home.parent().unwrap().to_path_buf()),
            (GameSource::Lutris, root),
            (GameSource::Lutris, PathBuf::from("/usr/games")),
            (GameSource::Lutris, PathBuf::from("Jeux/relatif")),
        ] {
            assert!(
                hints(&hints_game(source, Some(dir.clone()), None)).is_empty(),
                "{source:?} {dir:?}"
            );
        }
        let mut shortcut = hints_game(GameSource::NonSteam, Some(PathBuf::from("/usr/bin")), None);
        assert!(!launched_by_steam(&shortcut));
        shortcut.steam_appid = Some(3_000_000_001);
        assert!(launched_by_steam(&shortcut));
    }

    #[test]
    fn windows_programs_are_recognised_by_name() {
        let root = tempfile::tempdir().unwrap();
        let game = root.path().join("Jeu");
        for file in [
            "Jeu.exe",
            "Binaries/Win64/Jeu-Win64-Shipping.EXE",
            "readme.txt",
            "a/b/c/d/e/f/g/loin.exe",
            "UnityCrashHandler64.exe",
            "unins000.exe",
        ] {
            let path = game.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, b"MZ").unwrap();
        }
        assert_eq!(
            exe_names(std::slice::from_ref(&game)),
            BTreeSet::from(["jeu.exe".to_owned(), "jeu-win64-shipping.exe".to_owned()])
        );
        let csv = "\"System Idle Process\",\"0\",\"Services\",\"0\",\"8 K\"\r\n\"Jeu-Win64-Shipping.exe\",\"4242\",\"Console\",\"1\",\"1 024 K\"\r\n\r\n";
        let running = tasklist_names(csv);
        assert!(running.contains("jeu-win64-shipping.exe"));
        assert!(running.contains("system idle process"));
        assert_eq!(running.len(), 2);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_game_started_outside_steam_is_seen() {
        use std::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let proc_root = root.path().join("proc");
        let install = root.path().join("Jeux/Jeu");
        let prefix = root.path().join("Prefixes/Jeu");
        std::fs::create_dir_all(install.join("bin")).unwrap();
        std::fs::create_dir_all(prefix.join("pfx")).unwrap();
        let process = |pid: u32, exe: &std::path::Path, cwd: &std::path::Path, environ: &[u8]| {
            let dir = proc_root.join(pid.to_string());
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            symlink(exe, dir.join("exe")).unwrap();
            symlink(cwd, dir.join("cwd")).unwrap();
            std::fs::write(dir.join("environ"), environ).unwrap();
        };
        let dirs = std::slice::from_ref(&install);
        let prefixes = std::slice::from_ref(&prefix);
        process(
            10,
            std::path::Path::new("/usr/bin/bash"),
            root.path(),
            b"HOME=/home/deck",
        );
        assert!(!proc::running_from(&proc_root, dirs, prefixes).unwrap());
        assert!(!proc::running_from(&proc_root, &[], &[]).unwrap());

        process(11, &install.join("bin/jeu (deleted)"), root.path(), b"");
        assert!(proc::running_from(&proc_root, dirs, &[]).unwrap(), "programme du jeu");
        process(11, std::path::Path::new("/usr/bin/java"), &install.join("bin"), b"");
        assert!(
            proc::running_from(&proc_root, dirs, &[]).unwrap(),
            "lancé depuis son dossier"
        );
        assert!(!proc::running_from(&proc_root, &[], prefixes).unwrap());

        let wine = |value: &std::path::Path| format!("WINEPREFIX={}/\0HOME=/home/deck", value.display()).into_bytes();
        process(
            11,
            std::path::Path::new("/usr/bin/wine64-preloader"),
            root.path(),
            &wine(&prefix.join("pfx")),
        );
        assert!(proc::running_from(&proc_root, &[], prefixes).unwrap(), "Proton");
        process(
            11,
            std::path::Path::new("/usr/bin/wine64-preloader"),
            root.path(),
            &wine(&prefix),
        );
        assert!(proc::running_from(&proc_root, &[], prefixes).unwrap(), "Wine ou umu");
        process(
            11,
            std::path::Path::new("/usr/bin/wine64-preloader"),
            root.path(),
            &wine(&root.path().join("Prefixes/Autre")),
        );
        assert!(!proc::running_from(&proc_root, dirs, prefixes).unwrap());

        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .current_dir(&install)
            .spawn()
            .unwrap();
        let seen = proc::running_from(std::path::Path::new("/proc"), dirs, &[]);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(seen.unwrap(), "vrai /proc");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn proc_probe_reads_each_process_once() {
        use std::fs;

        let root = tempfile::tempdir().unwrap();
        let add = |pid: u32, start: u64, environ: &[u8]| {
            let dir = root.path().join(pid.to_string());
            fs::create_dir_all(&dir).unwrap();
            let fields: Vec<String> = (3..=21).map(|i| i.to_string()).collect();
            let stat = format!("{pid} (jeu (x) ok) S {} {start} 0 0", fields[1..].join(" "));
            fs::write(dir.join("stat"), stat).unwrap();
            fs::write(dir.join("environ"), environ).unwrap();
        };
        add(100, 5000, b"SteamAppId=504230\0HOME=/home/deck");
        add(101, 5001, b"HOME=/home/deck");
        fs::create_dir_all(root.path().join("self")).unwrap();
        let mut probe = proc::ProcProbe::with_root(root.path());
        assert_eq!(probe.running().unwrap(), set(&[504230]));

        fs::write(root.path().join("100/environ"), b"SteamAppId=1").unwrap();
        assert_eq!(
            probe.running().unwrap(),
            set(&[504230]),
            "même processus : environnement en cache"
        );

        add(100, 9000, b"SteamAppId=1145360");
        assert_eq!(probe.running().unwrap(), set(&[1145360]), "pid réutilisé : relu");

        fs::remove_dir_all(root.path().join("100")).unwrap();
        assert!(probe.running().unwrap().is_empty());
        assert_eq!(
            proc::start_time("1 (a) S 1 2 3 4 5 6 7 8 9 10 11 12 13 14 15 16 17 18 777"),
            Some(777)
        );
        assert_eq!(proc::start_time("pas de parenthèse"), None);
    }
}
