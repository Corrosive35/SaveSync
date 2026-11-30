use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use savesync_core::{GameKey, SnapshotReason};

use super::{BackupOutcome, Engine, FlushReport};
use crate::detect::{DetectedGame, Host};
use crate::sync::{CHECK_INTERVAL, CheckReport, Checker, Syncer};

/// Observe seulement : jamais de mise en pause de processus (anti-triche).
pub trait GameProbe: Send {
    fn running(&mut self) -> io::Result<BTreeSet<u32>>;
}

#[derive(Debug, Clone)]
pub struct WatchConfig {
    pub poll: Duration,
    pub quiet: Duration,
    pub catch_up: Duration,
    pub retry: Duration,
    pub check: Duration,
}

impl Default for WatchConfig {
    fn default() -> Self {
        Self {
            poll: Duration::from_secs(2),
            quiet: Duration::from_secs(10),
            catch_up: Duration::from_secs(30 * 60),
            retry: Duration::from_secs(60),
            check: CHECK_INTERVAL,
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

#[derive(Debug, Clone)]
pub struct Scheduler {
    config: WatchConfig,
    running: BTreeSet<u32>,
    due: BTreeMap<u32, Instant>,
    next_catch_up: Instant,
    next_flush: Option<Instant>,
    next_check: Instant,
}

impl Scheduler {
    pub fn new(config: WatchConfig, now: Instant) -> Self {
        Self {
            config,
            running: BTreeSet::new(),
            due: BTreeMap::new(),
            next_catch_up: now,
            next_flush: None,
            next_check: now,
        }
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
            actions.push(WatchAction::Started(*appid));
        }
        for appid in self.running.difference(&running) {
            self.due.insert(*appid, now + self.config.quiet);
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
            self.next_check = now + self.config.check;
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
        if !reachable {
            self.next_check = self.next_check.min(now + self.config.retry);
        }
    }

    pub fn check_soon(&mut self, now: Instant) {
        self.next_check = now;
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
    ProbeFailed(String),
    ScanFailed(String),
}

pub type Scan = Arc<dyn Fn() -> Vec<DetectedGame> + Send + Sync>;
pub type Fingerprint = Arc<dyn Fn() -> u64 + Send + Sync>;

pub struct SyncSetup {
    pub host: Host,
    pub probe: fn() -> Box<dyn GameProbe>,
    pub fingerprint: Fingerprint,
}

pub struct Watch {
    pub probe: Box<dyn GameProbe>,
    pub scan: Scan,
    pub config: WatchConfig,
    pub sync: Option<SyncSetup>,
}

const RETRIEVE_LOCK_WAIT: Duration = Duration::from_secs(5);

pub async fn run(engine: &Engine, watch: Watch, mut on_event: impl FnMut(WatchEvent), stop: impl Future<Output = ()>) {
    let Watch {
        mut probe,
        scan,
        config,
        sync,
    } = watch;
    let mut scheduler = Scheduler::new(config.clone(), Instant::now());
    let mut checker = Checker::new();
    let mut probe_failed = false;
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
        for action in scheduler.observe(Instant::now(), running) {
            match action {
                WatchAction::Started(appid) => on_event(WatchEvent::GameStarted(appid)),
                WatchAction::Stopped(appid) => on_event(WatchEvent::GameStopped(appid)),
                WatchAction::Backup(appid) => {
                    let Some(games) = scan_games(&scan, &mut on_event).await else {
                        continue;
                    };
                    for game in games.iter().filter(|g| g.steam_appid == Some(appid)) {
                        backup(engine, game, &mut on_event).await;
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
                    on_event(WatchEvent::Checked(report));
                }
                WatchAction::CatchUp => {
                    if let Some(games) = scan_games(&scan, &mut on_event).await {
                        for game in &games {
                            let busy = game.steam_appid.is_some_and(|id| scheduler.is_pending(id));
                            if !busy {
                                backup(engine, game, &mut on_event).await;
                            }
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
        let waiting = engine.state().queue_len().map(|n| n > 0).unwrap_or(false);
        scheduler.set_waiting(Instant::now(), waiting);
        tokio::select! {
            () = &mut stop => break,
            () = tokio::time::sleep(config.poll) => {}
        }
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

async fn backup(engine: &Engine, game: &DetectedGame, on_event: &mut impl FnMut(WatchEvent)) {
    let result = engine
        .backup(game, SnapshotReason::Auto)
        .await
        .map_err(|e| e.to_string());
    on_event(WatchEvent::Backup {
        game: game.key.clone(),
        name: game.name.clone(),
        result,
    });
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
        Box::new(registry::SteamRegistryProbe)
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
    use std::fs;
    use std::io;
    use std::path::PathBuf;

    use super::{GameProbe, appid_from_environ};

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

    use winreg::RegKey;
    use winreg::enums::HKEY_CURRENT_USER;

    use super::GameProbe;

    #[derive(Debug, Default)]
    pub struct SteamRegistryProbe;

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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
