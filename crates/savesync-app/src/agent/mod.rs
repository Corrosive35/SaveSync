use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock};
use std::time::{Duration, Instant};

use savesync_agent::client::manifest::HttpManifestFetcher;
use savesync_agent::client::{ClientError, DiscoveredServer, Probe, ServerClient};
use savesync_agent::custom;
use savesync_agent::detect::{
    DetectedGame, Host, MANIFEST_URL, Manifest, ManifestCache, ScanOptions, SteamInstall, install_fingerprint,
    scan_remembering,
};
use savesync_agent::diagnose;
use savesync_agent::engine::watch::{self, GameProbe, SyncSetup, Watch, WatchConfig, WatchEvent};
use savesync_agent::engine::{BackupOutcome, Engine, FlushReport, SentVersion};
use savesync_agent::registry;
use savesync_agent::restore::{Blocker, NewDeviceOverview, RestoreError, RestorePlan};
use savesync_agent::state::{LocalState, ServerLink, SessionKind, TokenStore};
use savesync_agent::sync::live::LiveConfig;
use savesync_agent::sync::{CheckReport, Hold, SyncOutcome};
use savesync_core::api::GameSummary;
use savesync_core::pairing::DeviceToken;
use savesync_core::{GameKey, SnapshotId, SnapshotReason, UnixMillis};
use tokio::runtime::Handle;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use crate::settings::{self, Notice, NotifyMode};
use crate::status::{self, Facts, StatusView};
use crate::text;
use crate::view::{PairingResult, ProgressView, untracked_reason};

mod added;
mod covers;
mod first_link;
mod folders;
pub(crate) mod games;
pub(crate) mod invite;
pub mod launch_options;
mod launch_watch;
mod setup;
#[cfg(test)]
pub(crate) mod tests;

const MANIFEST_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);
const MANIFEST_RECHECK: Duration = Duration::from_secs(6 * 3600);
const REFRESH_ONLINE: Duration = Duration::from_secs(5 * 60);
/// Flux d'événements ouvert : la surveillance relit déjà la liste des jeux à chaque changement.
const REFRESH_LIVE: Duration = Duration::from_secs(30 * 60);
const REFRESH_OFFLINE: Duration = Duration::from_secs(60);
const SERVER_FRESH: Duration = Duration::from_secs(30);
/// Au-delà, une partie fermée sans sauvegarde (jeu sans saves connues) ne compte plus comme « en cours ».
const STOPPED_GRACE: Duration = Duration::from_secs(60);

fn refresh_pause(inner: &Inner) -> Duration {
    match (inner.reachable, inner.live) {
        (Some(false), _) => REFRESH_OFFLINE,
        (_, true) => REFRESH_LIVE,
        _ => REFRESH_ONLINE,
    }
}

pub trait Events: Send + Sync + 'static {
    fn status(&self, status: &StatusView);
    fn games_changed(&self);
    fn progress(&self, progress: &ProgressView);
    fn pairing(&self, result: &PairingResult);
    fn notify(&self, body: &str);
}

pub struct AgentConfig {
    pub host: Host,
    pub data_dir: PathBuf,
    pub tokens: TokenStore,
    pub steam_dir: Option<PathBuf>,
    pub download_manifest: bool,
    pub probe: fn() -> Box<dyn GameProbe>,
    pub watch: WatchConfig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Origin {
    Auto,
    Manual,
    Batch,
}

#[derive(Default)]
struct Inner {
    link: Option<ServerLink>,
    engine: Option<Arc<Engine>>,
    watch: Option<(oneshot::Sender<()>, JoinHandle<()>)>,
    games: Option<Arc<Vec<DetectedGame>>>,
    /// Début du scan affiché : un scan plus ancien qui finit après lui ne le remplace pas.
    games_read: Option<Instant>,
    steam_roots: Vec<PathBuf>,
    launch: launch_options::Launch,
    server: Option<(Vec<GameSummary>, Instant)>,
    server_stale: bool,
    reachable: Option<bool>,
    live: bool,
    needs_user: Option<String>,
    busy: BTreeMap<GameKey, String>,
    retrieving: BTreeMap<GameKey, String>,
    stopped: BTreeMap<u32, Instant>,
    restoring: Option<String>,
    errors: BTreeMap<GameKey, String>,
    manual_waiting: BTreeMap<GameKey, (SnapshotId, bool)>,
    notified_offline: BTreeSet<GameKey>,
    notified_error: BTreeSet<GameKey>,
    plans: HashMap<u64, RestorePlan>,
    next_plan: u64,
    overview: Option<NewDeviceOverview>,
    discovered: Vec<DiscoveredServer>,
    chosen: Option<Probe>,
    pairing: Option<JoinHandle<()>>,
}

pub struct Agent {
    host: Host,
    state: Arc<LocalState>,
    tokens: TokenStore,
    events: Arc<dyn Events>,
    rt: Handle,
    steam_env: Option<PathBuf>,
    download_manifest: bool,
    probe: fn() -> Box<dyn GameProbe>,
    watch_config: WatchConfig,
    manifest: RwLock<Option<Arc<Manifest>>>,
    manifest_ready: tokio::sync::Mutex<bool>,
    inner: Mutex<Inner>,
    batch: AtomicBool,
    live_closed: tokio::sync::Notify,
}

struct BatchGuard<'a>(&'a AtomicBool);

impl Drop for BatchGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

impl Agent {
    pub fn new(config: AgentConfig, events: Arc<dyn Events>, rt: Handle) -> Result<Arc<Self>, String> {
        let state = LocalState::open(&config.data_dir).map_err(|e| e.to_string())?;
        let link = state.server_link().map_err(|e| e.to_string())?;
        let agent = Arc::new(Self {
            host: config.host,
            state: Arc::new(state),
            tokens: config.tokens,
            events,
            rt,
            steam_env: config.steam_dir,
            download_manifest: config.download_manifest,
            probe: config.probe,
            watch_config: config.watch,
            manifest: RwLock::new(None),
            manifest_ready: tokio::sync::Mutex::new(false),
            inner: Mutex::new(Inner::default()),
            batch: AtomicBool::new(false),
            live_closed: tokio::sync::Notify::new(),
        });
        agent.lock().link = link;
        Ok(agent)
    }

    pub fn start(self: &Arc<Self>) {
        let agent = Arc::clone(self);
        self.rt.spawn(async move { agent.background().await });
    }

    pub fn state(&self) -> &LocalState {
        &self.state
    }

    pub fn home(&self) -> &Path {
        self.host.home()
    }

    pub fn data_dir(&self) -> &Path {
        self.state.dir()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn link(&self) -> Option<ServerLink> {
        self.lock().link.clone()
    }

    pub fn is_linked(&self) -> bool {
        self.lock().link.is_some()
    }

    pub fn first_run_done(&self) -> bool {
        settings::flag(&self.state, settings::FIRST_RUN_DONE)
    }

    pub fn notify_mode(&self) -> NotifyMode {
        settings::get(&self.state, settings::NOTIFICATIONS)
    }

    pub fn engine(&self) -> Result<Arc<Engine>, String> {
        let inner = self.lock();
        if let Some(engine) = &inner.engine {
            return Ok(Arc::clone(engine));
        }
        Err(match (&inner.link, &inner.needs_user) {
            (Some(_), Some(message)) => message.clone(),
            (Some(_), None) => text::CONNECTING.into(),
            _ => text::NOT_LINKED.into(),
        })
    }

    /// Le trousseau du système peut attendre une saisie (déverrouillage) : jamais sur le fil de l'interface.
    fn connect(&self, link: ServerLink) {
        let token = match self.tokens.load(&link.device_id) {
            Ok(Some(token)) => Ok(token),
            Ok(None) => Err(text::TOKEN_MISSING.to_owned()),
            Err(error) => Err(text::sentence(&error.to_string())),
        };
        self.install(link, token);
    }

    fn install(&self, link: ServerLink, token: Result<DeviceToken, String>) {
        let engine = token.and_then(|token| {
            ServerClient::new(link.url.clone(), link.fingerprint)
                .map(|client| Arc::new(Engine::new(Arc::clone(&self.state), client.with_token(token))))
                .map_err(|e| text::client_error(&e))
        });
        let mut inner = self.lock();
        inner.link = Some(link);
        match engine {
            Ok(engine) => {
                inner.engine = Some(engine);
                inner.needs_user = None;
            }
            Err(message) => {
                inner.engine = None;
                inner.needs_user = Some(message);
            }
        }
    }

    async fn background(self: Arc<Self>) {
        if let Some(link) = self.link() {
            let agent = Arc::clone(&self);
            let _ = tokio::task::spawn_blocking(move || agent.connect(link)).await;
            self.changed();
        }
        self.ensure_manifest().await;
        if self.is_linked() && self.first_run_done() {
            self.spawn_watch();
        }
        self.rt.spawn(Arc::clone(&self).launch_options_loop());
        self.rt.spawn(Arc::clone(&self).launch_progress_loop());
        let mut manifest_checked = Instant::now();
        loop {
            self.refresh_server().await;
            let pause = refresh_pause(&self.lock());
            tokio::select! {
                () = tokio::time::sleep(pause) => {}
                () = self.live_closed.notified() => {}
            }
            if manifest_checked.elapsed() >= MANIFEST_RECHECK {
                manifest_checked = Instant::now();
                self.load_manifest().await;
            }
        }
    }

    pub fn spawn_watch(self: &Arc<Self>) {
        let Ok(engine) = self.engine() else {
            return;
        };
        let (stop, stopped) = oneshot::channel::<()>();
        let agent = Arc::clone(self);
        let scanner = Arc::clone(self);
        let scan: watch::Scan = Arc::new(move || scanner.scan_now());
        let printer = Arc::clone(self);
        let fingerprint: watch::Fingerprint = Arc::new(move || printer.install_fingerprint());
        let setup = Watch {
            probe: (self.probe)(),
            scan,
            config: self.watch_config.clone(),
            sync: Some(SyncSetup {
                host: self.host.clone(),
                probe: self.probe,
                fingerprint,
                live: Some(LiveConfig::default()),
            }),
        };
        let handle = self.rt.spawn(async move {
            agent.ensure_manifest().await;
            let stop = async move {
                let _ = stopped.await;
            };
            watch::run(&engine, setup, |event| agent.on_watch_event(event), stop).await;
        });
        if let Some((previous, _)) = self.lock().watch.replace((stop, handle)) {
            let _ = previous.send(());
        }
    }

    fn stop_watch(&self) {
        let mut inner = self.lock();
        inner.live = false;
        if let Some((stop, handle)) = inner.watch.take() {
            let _ = stop.send(());
            handle.abort();
        }
    }

    pub fn shutdown(&self) {
        self.stop_watch();
    }

    async fn ensure_manifest(&self) {
        let mut ready = self.manifest_ready.lock().await;
        if !*ready {
            self.load_manifest().await;
            *ready = true;
        }
    }

    /// Mis en cache, jamais embarqué : licence CC BY-NC-SA des données PCGamingWiki.
    async fn load_manifest(&self) {
        let cache = ManifestCache::new(self.host.cache_dir());
        let download = self.download_manifest;
        let handle = self.rt.clone();
        let loaded = tokio::task::spawn_blocking(move || {
            let fresh = std::fs::metadata(cache.path())
                .and_then(|m| m.modified())
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|age| age < MANIFEST_MAX_AGE)
                && cache.is_current();
            if download && !fresh {
                let updated = HttpManifestFetcher::new(handle)
                    .and_then(|fetcher| cache.update(&fetcher, MANIFEST_URL).map_err(|e| e.to_string()));
                if let Err(error) = updated {
                    eprintln!("Liste des emplacements de sauvegarde non mise à jour : {error}");
                }
            }
            cache.load()
        })
        .await;
        match loaded {
            Ok(Ok(Some(manifest))) => {
                *self.manifest.write().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(manifest));
            }
            Ok(Err(error)) => eprintln!("Liste des emplacements de sauvegarde illisible : {error}"),
            _ => {}
        }
    }

    pub fn steam_override(&self) -> Option<PathBuf> {
        self.steam_env
            .clone()
            .or_else(|| settings::get::<Option<PathBuf>>(&self.state, settings::STEAM_DIR).filter(|p| p.is_absolute()))
    }

    fn install_fingerprint(&self) -> u64 {
        let root = self.steam_override().map(|root| vec![root]);
        install_fingerprint(&self.host, root.as_deref())
    }

    pub fn steam_roots(&self) -> Vec<PathBuf> {
        self.lock().steam_roots.clone()
    }

    pub fn scan_now(&self) -> Vec<DetectedGame> {
        let manifest = self.manifest.read().unwrap_or_else(PoisonError::into_inner).clone();
        let mut options = ScanOptions::new(self.host.clone());
        options.manifest = manifest.as_deref();
        options.custom_games = custom::list(&self.state).unwrap_or_default();
        options.registry = registry::scan_access(&self.state);
        if let Some(root) = self.steam_override() {
            options.steam_roots = Some(vec![root]);
        }
        let started = Instant::now();
        let report = scan_remembering(options, &self.state);
        if self.show_games(started, Arc::new(report.games.clone()), &report.steam_installs) {
            self.events.games_changed();
        }
        self.notify_missing(&report.games);
        report.games
    }

    /// Une seule fois par disparition, même avec le réglage « Problèmes seulement ».
    fn notify_missing(&self, games: &[DetectedGame]) {
        let presences = self.state.presences().unwrap_or_default();
        let based = self.state.head_keys().unwrap_or_default();
        for game in games {
            let Some(presence) = presences.get(&game.key) else {
                continue;
            };
            if !presence.notified
                && !presence.hidden
                && presence.missing(game, based.contains(&game.key))
                && self.state.note_missing_notified(&game.key).unwrap_or(false)
            {
                self.notify(Notice::Problem, text::notify_missing(&game.name));
            }
        }
    }

    fn show_games(&self, started: Instant, games: Arc<Vec<DetectedGame>>, installs: &[SteamInstall]) -> bool {
        let mut inner = self.lock();
        if inner.games_read.is_some_and(|read| read > started) {
            return false;
        }
        inner.games_read = Some(started);
        inner.games = Some(games);
        inner.steam_roots = installs.iter().map(|i| i.root.clone()).collect();
        true
    }

    pub async fn games(&self, fresh: bool) -> Arc<Vec<DetectedGame>> {
        if !fresh && let Some(games) = self.lock().games.clone() {
            return games;
        }
        self.ensure_manifest().await;
        let manifest = self.manifest.read().unwrap_or_else(PoisonError::into_inner).clone();
        let host = self.host.clone();
        let root = self.steam_override();
        let custom_games = custom::list(&self.state).unwrap_or_default();
        let access = registry::scan_access(&self.state);
        let state = Arc::clone(&self.state);
        let started = Instant::now();
        let report = tokio::task::spawn_blocking(move || {
            let mut options = ScanOptions::new(host);
            options.manifest = manifest.as_deref();
            options.custom_games = custom_games;
            options.registry = access;
            if let Some(root) = root {
                options.steam_roots = Some(vec![root]);
            }
            scan_remembering(options, &state)
        })
        .await
        .unwrap_or_default();
        let games = Arc::new(report.games);
        self.show_games(started, Arc::clone(&games), &report.steam_installs);
        self.notify_missing(&games);
        games
    }

    pub async fn diagnostic(&self, game: Option<GameKey>) -> String {
        let server_version = match self.engine() {
            Ok(engine) => tokio::time::timeout(Duration::from_secs(5), engine.client().info())
                .await
                .ok()
                .and_then(Result::ok)
                .map(|info| info.server_version),
            Err(_) => None,
        };
        let context = diagnose::Context {
            app_version: env!("CARGO_PKG_VERSION").into(),
            server_version,
            server_games: self.cached_server_games(),
            game,
        };
        self.ensure_manifest().await;
        let manifest = self.manifest.read().unwrap_or_else(PoisonError::into_inner).clone();
        let host = self.host.clone();
        let root = self.steam_override();
        let custom_games = custom::list(&self.state).unwrap_or_default();
        let access = registry::scan_access(&self.state);
        let state = Arc::clone(&self.state);
        tokio::task::spawn_blocking(move || {
            let mut options = ScanOptions::new(host);
            options.manifest = manifest.as_deref();
            options.custom_games = custom_games;
            options.registry = access;
            if let Some(root) = root {
                options.steam_roots = Some(vec![root]);
            }
            diagnose::diagnose(options, &state, &context)
        })
        .await
        .unwrap_or_default()
    }

    pub fn diagnostic_dir(&self) -> PathBuf {
        diagnose::documents_dir(&self.host)
    }

    pub async fn export_diagnostic(&self, game: Option<GameKey>) -> Result<PathBuf, String> {
        let report = self.diagnostic(game).await;
        diagnose::export(&self.diagnostic_dir(), &report).map_err(|e| e.to_string())
    }

    pub async fn rescan(&self) {
        self.games(true).await;
        self.events.games_changed();
    }

    pub fn manifest_used(&self) -> bool {
        self.manifest.read().unwrap_or_else(PoisonError::into_inner).is_some()
    }

    pub async fn server_games(&self, max_age: Duration) -> Vec<GameSummary> {
        let cached = {
            let inner = self.lock();
            inner
                .server
                .as_ref()
                .filter(|(_, at)| !inner.server_stale && at.elapsed() < max_age)
                .map(|(games, _)| games.clone())
        };
        match cached {
            Some(games) => games,
            None => {
                self.refresh_server().await;
                self.cached_server_games()
            }
        }
    }

    fn cached_server_games(&self) -> Vec<GameSummary> {
        self.lock()
            .server
            .as_ref()
            .map(|(games, _)| games.clone())
            .unwrap_or_default()
    }

    pub async fn refresh_server(&self) {
        let Ok(engine) = self.engine() else {
            return;
        };
        // Un serveur mis à jour accepte le registre : il est lu dès le scan suivant.
        let _ = registry::refresh_server_support(engine.client(), &self.state).await;
        let result = engine.client().games().await;
        match result {
            Ok(list) => {
                self.forget_resolved_reviews(&list.games);
                let mut inner = self.lock();
                inner.server = Some((list.games, Instant::now()));
                inner.server_stale = false;
                inner.reachable = Some(true);
                inner.needs_user = None;
                inner.notified_offline.clear();
            }
            Err(error) => self.client_failed(&error),
        }
        self.changed();
        self.events.games_changed();
    }

    pub(crate) fn client_failed(&self, error: &ClientError) {
        if error.is_unreachable() {
            self.lock().reachable = Some(false);
        } else if error.needs_user() {
            let message = text::client_error(error);
            let first = self.lock().needs_user.replace(message).is_none();
            if first {
                self.notify(Notice::Problem, text::NOTIFY_NEEDS_LINK.into());
            }
        }
    }

    fn notify(&self, notice: Notice, body: String) {
        if settings::allowed(self.notify_mode(), notice) {
            self.events.notify(&body);
        }
    }

    pub fn status(&self) -> StatusView {
        let queued_games = self
            .state
            .queued()
            .map(|queue| queue.iter().map(|q| &q.version.game).collect::<BTreeSet<_>>().len())
            .unwrap_or(0);
        let first_run_done = self.first_run_done();
        let last_backup = settings::get::<Option<i64>>(&self.state, settings::LAST_BACKUP_MS);
        let mut inner = self.lock();
        inner
            .stopped
            .retain(|_, at| at.elapsed() < self.watch_config.quiet + STOPPED_GRACE);
        let games = inner.games.clone();
        let local: Option<BTreeSet<&GameKey>> = games.as_deref().map(|games| {
            games
                .iter()
                .filter(|g| untracked_reason(g).is_none())
                .map(|g| &g.key)
                .collect()
        });
        let server = inner
            .server
            .as_ref()
            .map(|(games, _)| games.as_slice())
            .unwrap_or_default();
        let review = server
            .iter()
            .filter(|s| s.needs_review)
            .filter(|s| local.as_ref().is_none_or(|keys| keys.contains(&s.key)))
            .count();
        let mut busy: Vec<String> = inner.busy.values().cloned().collect();
        if let Some(games) = &games {
            for appid in inner.stopped.keys() {
                for game in games
                    .iter()
                    .filter(|g| g.steam_appid == Some(*appid) && untracked_reason(g).is_none())
                {
                    busy.push(game.name.clone());
                }
            }
        }
        busy.extend(inner.restoring.clone());
        busy.sort();
        busy.dedup();
        let retrieving: Vec<String> = inner.retrieving.values().cloned().collect();
        let last_backup_ms = last_backup.or_else(|| {
            server
                .iter()
                .filter(|s| local.as_ref().is_some_and(|keys| keys.contains(&s.key)))
                .filter_map(|s| s.head.as_ref().map(|h| h.created_at_ms.0))
                .max()
        });
        let facts = Facts {
            linked: inner.link.is_some(),
            setup: inner.link.is_some() && !first_run_done,
            reachable: inner.reachable,
            needs_user: inner.needs_user.clone(),
            busy,
            retrieving,
            queued_games,
            review,
            problems: inner.errors.len(),
        };
        let (server_name, device_name) = match &inner.link {
            Some(link) => (Some(link.server_name.clone()), Some(link.device_name.clone())),
            None => (None, None),
        };
        status::view(&facts, server_name, device_name, last_backup_ms)
    }

    pub fn changed(&self) {
        let status = self.status();
        self.events.status(&status);
    }

    /// Ni sauvegarde, ni récupération, ni restauration en cours, ni partie tout juste fermée.
    pub fn idle(&self) -> bool {
        let mut inner = self.lock();
        inner
            .stopped
            .retain(|_, at| at.elapsed() < self.watch_config.quiet + STOPPED_GRACE);
        inner.busy.is_empty()
            && inner.retrieving.is_empty()
            && inner.restoring.is_none()
            && inner.stopped.is_empty()
            && !self.batch.load(Ordering::SeqCst)
    }

    /// Une sonde en échec compte comme un jeu ouvert.
    pub fn game_running(&self) -> bool {
        (self.probe)().running().map_or(true, |running| !running.is_empty())
    }

    fn set_busy(&self, game: &DetectedGame, busy: bool) {
        {
            let mut inner = self.lock();
            if busy {
                inner.busy.insert(game.key.clone(), game.name.clone());
            } else {
                inner.busy.remove(&game.key);
            }
        }
        self.changed();
        self.events.games_changed();
    }

    fn on_watch_event(&self, event: WatchEvent) {
        match event {
            WatchEvent::GameStarted(_) => return,
            WatchEvent::GameStopped(appid) => {
                self.lock().stopped.insert(appid, Instant::now());
            }
            WatchEvent::Backup { game, name, result } => {
                {
                    let mut inner = self.lock();
                    let appids: Vec<u32> = inner
                        .games
                        .iter()
                        .flat_map(|games| games.iter())
                        .filter(|g| g.key == game)
                        .filter_map(|g| g.steam_appid)
                        .collect();
                    for appid in appids {
                        inner.stopped.remove(&appid);
                    }
                }
                self.record_backup(&game, &name, result, Origin::Auto);
            }
            WatchEvent::Flushed(report) => self.record_flush(&report),
            WatchEvent::Retrieving { game, name } => {
                self.lock().retrieving.insert(game, name);
            }
            WatchEvent::Checked(report) => {
                if !self.record_check(report) {
                    return;
                }
            }
            WatchEvent::Live(open) => {
                let was = std::mem::replace(&mut self.lock().live, open);
                if was && !open {
                    self.live_closed.notify_one();
                }
                return;
            }
            WatchEvent::Suggested { name, .. } => self.notify(Notice::Problem, text::notify_suggested(&name)),
            WatchEvent::ProbeFailed(error) => eprintln!("Surveillance des parties impossible : {error}"),
            WatchEvent::ScanFailed(error) => eprintln!("Recherche des jeux impossible : {error}"),
        }
        self.changed();
        self.events.games_changed();
    }

    pub(crate) fn record_backup(
        &self,
        game: &GameKey,
        name: &str,
        result: Result<BackupOutcome, String>,
        origin: Origin,
    ) {
        match result {
            Ok(BackupOutcome::Sent(sent)) => {
                self.record_sent(game, name, origin);
                self.record_conflict(game, name, &sent);
            }
            Ok(BackupOutcome::UpToDate) => {
                let mut inner = self.lock();
                inner.errors.remove(game);
                inner.notified_error.remove(game);
            }
            Ok(BackupOutcome::Queued {
                server_unreachable: true,
                ..
            }) => {
                let first = {
                    let mut inner = self.lock();
                    inner.reachable = Some(false);
                    inner.notified_offline.insert(game.clone())
                };
                if first && origin == Origin::Auto {
                    self.notify(Notice::Problem, text::notify_offline(name));
                }
            }
            Ok(BackupOutcome::Queued { reason, .. }) | Err(reason) => {
                let first = {
                    let mut inner = self.lock();
                    inner.errors.insert(game.clone(), reason.clone());
                    inner.notified_error.insert(game.clone())
                };
                if first && origin == Origin::Auto {
                    self.notify(Notice::Problem, text::notify_failed(name, &reason));
                }
            }
            Ok(BackupOutcome::Skipped(_)) => {}
        }
    }

    fn record_sent(&self, game: &GameKey, name: &str, origin: Origin) {
        {
            let mut inner = self.lock();
            inner.reachable = Some(true);
            inner.server_stale = true;
            inner.errors.remove(game);
            inner.notified_error.remove(game);
            inner.notified_offline.clear();
        }
        let _ = settings::set(&self.state, settings::LAST_BACKUP_MS, &UnixMillis::now().0);
        if origin == Origin::Batch {
            return;
        }
        if !settings::flag(&self.state, settings::FIRST_BACKUP_DONE) {
            let _ = settings::set(&self.state, settings::FIRST_BACKUP_DONE, &true);
            let server = self.link().map(|l| l.server_name).unwrap_or_default();
            self.notify(Notice::FirstBackup, text::notify_first(name, &server));
        } else if origin == Origin::Auto {
            self.notify(Notice::Saved, text::notify_saved(name));
        }
    }

    /// Seul cas où le choix revient à l'utilisateur : sa partie vient d'être gardée à côté d'une autre.
    fn record_conflict(&self, game: &GameKey, name: &str, sent: &SentVersion) {
        if !(sent.needs_review && sent.snapshot.reason == SnapshotReason::Conflict) {
            return;
        }
        self.lock().server_stale = true;
        let mut notified: BTreeSet<String> = settings::get(&self.state, settings::REVIEW_NOTIFIED);
        if notified.insert(game.to_string()) {
            let _ = settings::set(&self.state, settings::REVIEW_NOTIFIED, &notified);
            let body = match &sent.session {
                Some(session) if session.kind == SessionKind::Stale => {
                    text::notify_stale(name, session.device.as_deref())
                }
                Some(session) => text::notify_played_offline(name, session.device.as_deref()),
                None if sent.restarted => text::notify_restarted(name),
                None => text::notify_conflict(name),
            };
            self.notify(Notice::Problem, body);
        }
    }

    fn forget_resolved_reviews(&self, list: &[GameSummary]) {
        let notified: BTreeSet<String> = settings::get(&self.state, settings::REVIEW_NOTIFIED);
        let still: BTreeSet<String> = notified
            .iter()
            .filter(|key| list.iter().any(|g| g.needs_review && &g.key.to_string() == *key))
            .cloned()
            .collect();
        if still != notified {
            let _ = settings::set(&self.state, settings::REVIEW_NOTIFIED, &still);
        }
    }

    /// Le booléen : rien ne dit ici si le jeu est ouvert.
    pub(crate) fn manual_waiting(&self, game: &GameKey) -> Option<(SnapshotId, bool)> {
        self.lock().manual_waiting.get(game).copied()
    }

    /// Faux quand rien n'a bougé : la plupart des vérifications ne doivent pas faire recharger l'interface.
    pub(crate) fn record_check(&self, report: CheckReport) -> bool {
        let was_reachable = self.lock().reachable;
        match &report.error {
            Some(error) => self.client_failed(error),
            None => {
                if let Some(list) = &report.list {
                    self.forget_resolved_reviews(list);
                }
                let mut inner = self.lock();
                inner.reachable = Some(true);
                inner.needs_user = None;
                match report.list.clone() {
                    Some(list) => {
                        inner.server = Some((list, Instant::now()));
                        inner.server_stale = false;
                    }
                    None => {
                        if let Some((_, at)) = &mut inner.server {
                            *at = Instant::now();
                        }
                    }
                }
            }
        }
        let quiet = report.list.is_none() && report.outcomes.is_empty() && self.lock().reachable == was_reachable;
        let mut retrieved = false;
        for (key, name, result) in &report.outcomes {
            {
                let mut inner = self.lock();
                inner.retrieving.remove(key);
                let unwatched = matches!(result, Ok(SyncOutcome::Held(Hold::Unwatched)));
                let manual = unwatched
                    || matches!(result, Ok(SyncOutcome::Blocked(blockers))
                    if blockers.iter().any(|b| matches!(b, Blocker::UnusualFiles(_) | Blocker::UnknownLocations)));
                let head = inner
                    .server
                    .as_ref()
                    .and_then(|(games, _)| games.iter().find(|g| &g.key == key))
                    .and_then(|g| g.head.as_ref())
                    .map(|h| h.id);
                match head.filter(|_| manual) {
                    Some(head) => inner.manual_waiting.insert(key.clone(), (head, unwatched)),
                    None => inner.manual_waiting.remove(key),
                };
            }
            match result {
                Ok(SyncOutcome::Retrieved(done)) => {
                    retrieved = true;
                    let body = match &done.aside {
                        Some(_) => text::notify_aside(name, done.from_device.as_deref()),
                        None if done.prefilled => text::notify_prefilled(name, done.from_device.as_deref()),
                        None => text::notify_retrieved(name, done.from_device.as_deref()),
                    };
                    self.notify(Notice::Saved, body);
                }
                Err(error @ (RestoreError::RollbackFailed { .. } | RestoreError::SafetyCopyDamaged(_))) => {
                    let message = text::restore_error(error);
                    self.lock().errors.insert(key.clone(), message.clone());
                    self.notify(Notice::Problem, text::notify_retrieve_failed(name, &message));
                }
                Ok(SyncOutcome::Sent(outcome)) => self.record_backup(key, name, Ok(outcome.clone()), Origin::Auto),
                Err(error) => eprintln!("Récupération de « {name} » impossible pour l'instant : {error}"),
                Ok(_) => {}
            }
        }
        self.lock().retrieving.clear();
        if retrieved {
            let mut inner = self.lock();
            inner.games = None;
            inner.server_stale = true;
        }
        !quiet
    }

    pub(crate) fn record_flush(&self, report: &FlushReport) {
        for (key, name, sent) in &report.sent {
            self.record_sent(key, name, Origin::Auto);
            self.record_conflict(key, name, sent);
        }
        for (key, name, error) in &report.failed {
            self.record_backup(key, name, Err(error.to_string()), Origin::Auto);
        }
        for (key, name, error) in &report.refused {
            self.record_backup(key, name, Err(text::client_error(error)), Origin::Auto);
        }
        if let Some(error) = &report.waiting {
            self.client_failed(error);
        }
    }
}
