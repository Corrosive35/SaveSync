use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use savesync_core::UnixMillis;
use serde::{Deserialize, Serialize};
use tauri::utils::config::BundleType;
use tauri::{App, AppHandle, Emitter, Manager, State, Url};
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_updater::{Update, UpdaterExt};
use tokio::sync::Notify;

use crate::agent::{Agent, Events};
use crate::settings::{self, NotifyMode};

#[cfg(test)]
mod tests;

pub const STABLE_ENDPOINT: &str = "https://github.com/Corrosive35/SaveSync/releases/latest/download/latest.json";
pub const PRERELEASE_ENDPOINT: &str =
    "https://github.com/Corrosive35/SaveSync/releases/download/prerelease-channel/latest.json";
const RELEASES: &str = "https://github.com/Corrosive35/SaveSync/releases";

const PRERELEASE: &str = "app.prerelease";
const RELAUNCH: &str = "app.update_relaunch";
const NOTIFIED: &str = "app.update_notified";

const FIRST_CHECK: Duration = Duration::from_secs(2 * 60);
const CHECK_EVERY: Duration = Duration::from_secs(12 * 3600);
const RETRY_AFTER: Duration = Duration::from_secs(3600);
const QUIET_POLL: Duration = Duration::from_secs(10 * 60);
const CHECK_TIMEOUT: Duration = Duration::from_secs(30);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(30 * 60);
const RELAUNCH_MAX_AGE_MS: i64 = 10 * 60 * 1000;
const RELAUNCH_POLL: Duration = Duration::from_secs(30);

const CHECK_FAILED: &str = "Impossible de vérifier les mises à jour pour l'instant : vérifiez la connexion à Internet.";
const DOWNLOAD_FAILED: &str = "Téléchargement de la mise à jour impossible pour l'instant : réessayez plus tard.";
const REJECTED: &str = "La mise à jour téléchargée n'est pas authentique : elle a été refusée.";
const INSTALL_FAILED: &str =
    "Installation de la mise à jour impossible : téléchargez la nouvelle version depuis sa page.";
const NOTHING_TO_INSTALL: &str = "Aucune mise à jour à installer : recherchez-en une d'abord.";
const ALREADY_INSTALLING: &str = "La mise à jour est déjà en cours d'installation.";
const WAIT_GAME: &str = "Un jeu est ouvert : SaveSync se mettra à jour après la partie.";
const WAIT_BUSY: &str = "Une sauvegarde, une récupération ou une restauration est en cours : SaveSync se mettra à jour \
                         juste après.";

fn updated_text(version: &str) -> String {
    format!("SaveSync a été mis à jour en {version}.")
}

fn available_text(version: &str) -> String {
    format!("Une nouvelle version de SaveSync ({version}) est disponible : téléchargez-la depuis Réglages › Avancé.")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Channel {
    Stable,
    Prerelease,
}

impl Channel {
    /// Sans choix explicite, l'appareil suit le canal de la version installée.
    pub fn of(choice: Option<bool>, installed: &str) -> Self {
        if choice.unwrap_or_else(|| is_prerelease(installed)) {
            Self::Prerelease
        } else {
            Self::Stable
        }
    }

    pub fn endpoint(self) -> &'static str {
        match self {
            Self::Stable => STABLE_ENDPOINT,
            Self::Prerelease => PRERELEASE_ENDPOINT,
        }
    }
}

pub fn is_prerelease(version: &str) -> bool {
    version.split('+').next().unwrap_or(version).contains('-')
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Install,
    /// Paquet géré par le système (`.deb`…) ou binaire hors installeur : on prévient, sans rien remplacer.
    Notify,
}

pub fn mode(bundle: Option<BundleType>) -> Mode {
    match bundle {
        Some(BundleType::AppImage | BundleType::Nsis) => Mode::Install,
        _ => Mode::Notify,
    }
}

/// Le manifeste ne connaît que l'AppImage et NSIS : un autre paquet lit l'une de ces entrées pour connaître la version.
fn notify_target() -> Option<String> {
    let package = if cfg!(windows) { "nsis" } else { "appimage" };
    tauri_plugin_updater::target().map(|target| format!("{target}-{package}"))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Activity {
    pub game_running: bool,
    pub busy: bool,
    pub window_open: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    Game,
    Busy,
    Window,
}

impl Wait {
    fn text(self) -> Option<&'static str> {
        match self {
            Self::Game => Some(WAIT_GAME),
            Self::Busy => Some(WAIT_BUSY),
            Self::Window => None,
        }
    }
}

/// Une installation ferme l'app : jamais pendant une partie ni pendant qu'elle touche aux sauvegardes.
pub fn wait_reason(activity: Activity, manual: bool) -> Option<Wait> {
    if activity.game_running {
        Some(Wait::Game)
    } else if activity.busy {
        Some(Wait::Busy)
    } else if activity.window_open && !manual {
        Some(Wait::Window)
    } else {
        None
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relaunch {
    pub version: String,
    pub hidden: bool,
    pub at_ms: i64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Resume {
    pub updated: bool,
    pub hidden: Option<bool>,
}

/// Une note trop ancienne ou d'une autre version vient d'une installation ratée : la fenêtre n'est alors pas cachée.
pub fn resume(note: Option<&Relaunch>, installed: &str, now_ms: i64) -> Resume {
    let Some(note) = note.filter(|n| n.version == installed) else {
        return Resume::default();
    };
    let recent = (0..RELAUNCH_MAX_AGE_MS).contains(&(now_ms - note.at_ms));
    Resume {
        updated: true,
        hidden: recent.then_some(note.hidden),
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Idle,
    Checking,
    UpToDate,
    Available,
    Downloading,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateView {
    pub mode: Mode,
    pub prerelease: bool,
    pub phase: Phase,
    pub version: Option<String>,
    pub message: Option<String>,
}

#[derive(Default)]
struct Inner {
    phase: Phase,
    available: Option<Update>,
    message: Option<String>,
    failed: Option<String>,
    installing: bool,
}

pub struct Updates {
    mode: Mode,
    installed: String,
    inner: Mutex<Inner>,
    wake: Notify,
}

impl Updates {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn channel(&self, agent: &Agent) -> Channel {
        Channel::of(settings::get(agent.state(), PRERELEASE), &self.installed)
    }

    fn view(&self, agent: &Agent) -> UpdateView {
        let inner = self.lock();
        UpdateView {
            mode: self.mode,
            prerelease: self.channel(agent) == Channel::Prerelease,
            phase: inner.phase,
            version: inner.available.as_ref().map(|u| u.version.clone()),
            message: inner.message.clone(),
        }
    }

    fn publish(&self, app: &AppHandle, agent: &Agent) -> UpdateView {
        let view = self.view(agent);
        let _ = app.emit("update", &view);
        view
    }

    fn set(&self, phase: Phase, message: Option<&str>) {
        let mut inner = self.lock();
        inner.phase = phase;
        inner.message = message.map(str::to_owned);
    }
}

fn activity(app: &AppHandle, agent: &Agent, game_running: bool) -> Activity {
    Activity {
        game_running,
        busy: !agent.idle(),
        window_open: app
            .get_webview_window("main")
            .and_then(|w| w.is_visible().ok())
            .unwrap_or(false),
    }
}

async fn game_running(agent: &Arc<Agent>) -> bool {
    let agent = Arc::clone(agent);
    tokio::task::spawn_blocking(move || agent.game_running())
        .await
        .unwrap_or(true)
}

async fn wait(app: &AppHandle, agent: &Arc<Agent>, manual: bool) -> Option<Wait> {
    let running = game_running(agent).await;
    wait_reason(activity(app, agent, running), manual)
}

/// Faux si le fichier de mise à jour n'a pas pu être lu.
async fn check(app: &AppHandle, agent: &Arc<Agent>, updates: &Updates) -> bool {
    updates.set(Phase::Checking, None);
    updates.publish(app, agent);
    let found = find(app, updates.channel(agent), updates.mode).await;
    let done = match found {
        Ok(Some(update)) => {
            let version = update.version.clone();
            {
                let mut inner = updates.lock();
                let failed = inner.failed.as_deref() == Some(version.as_str());
                inner.available = Some(update);
                inner.phase = if failed { Phase::Failed } else { Phase::Available };
                inner.message = failed.then(|| INSTALL_FAILED.to_owned());
            }
            if updates.mode == Mode::Notify {
                notify_available(app, agent, &version);
            }
            true
        }
        Ok(None) => {
            updates.lock().available = None;
            updates.set(Phase::UpToDate, None);
            true
        }
        Err(error) => {
            eprintln!("Recherche de mise à jour impossible : {error}");
            updates.lock().available = None;
            updates.set(Phase::Failed, Some(CHECK_FAILED));
            false
        }
    };
    updates.publish(app, agent);
    done
}

async fn find(app: &AppHandle, channel: Channel, mode: Mode) -> Result<Option<Update>, tauri_plugin_updater::Error> {
    let endpoint: Url = channel.endpoint().parse()?;
    let mut builder = app.updater_builder().endpoints(vec![endpoint])?.timeout(CHECK_TIMEOUT);
    if mode == Mode::Notify
        && let Some(target) = notify_target()
    {
        builder = builder.target(target);
    }
    builder.build()?.check().await
}

fn notify(app: &AppHandle, agent: &Agent, body: &str) {
    if agent.notify_mode() != NotifyMode::None {
        crate::TauriEvents(app.clone()).notify(body);
    }
}

fn notify_available(app: &AppHandle, agent: &Agent, version: &str) {
    let already: Option<String> = settings::get(agent.state(), NOTIFIED);
    if already.as_deref() != Some(version) {
        let _ = settings::set(agent.state(), NOTIFIED, &Some(version));
        notify(app, agent, &available_text(version));
    }
}

fn failure_text(error: &tauri_plugin_updater::Error) -> &'static str {
    use tauri_plugin_updater::Error;
    match error {
        Error::Minisign(_)
        | Error::SignedVersionMismatch { .. }
        | Error::MissingSignedVersion
        | Error::Base64(_)
        | Error::SignatureUtf8(_) => REJECTED,
        _ => DOWNLOAD_FAILED,
    }
}

struct Installing<'a>(&'a Updates);

impl Drop for Installing<'_> {
    fn drop(&mut self) {
        self.0.lock().installing = false;
    }
}

/// Sous Windows, l'installeur ferme l'app puis la relance ; ailleurs, l'app se relance elle-même.
async fn install(app: &AppHandle, agent: &Arc<Agent>, updates: &Updates, manual: bool) -> Result<(), String> {
    let update = {
        let mut inner = updates.lock();
        let Some(update) = inner.available.clone() else {
            return Err(NOTHING_TO_INSTALL.into());
        };
        if inner.installing {
            return Err(ALREADY_INSTALLING.into());
        }
        if !manual && inner.failed.as_deref() == Some(update.version.as_str()) {
            return Ok(());
        }
        inner.installing = true;
        update
    };
    let _guard = Installing(updates);
    if let Some(reason) = wait(app, agent, manual).await {
        return reason.text().map_or(Ok(()), |text| Err(text.into()));
    }
    updates.set(Phase::Downloading, None);
    updates.publish(app, agent);
    let mut update = update;
    update.timeout = Some(DOWNLOAD_TIMEOUT);
    let bytes = match update.download(|_, _| {}, || {}).await {
        Ok(bytes) => bytes,
        Err(error) => {
            eprintln!(
                "Téléchargement de la mise à jour {} impossible : {error}",
                update.version
            );
            let text = failure_text(&error);
            {
                let mut inner = updates.lock();
                inner.message = Some(text.into());
                inner.phase = if text == REJECTED {
                    inner.failed = Some(update.version.clone());
                    Phase::Failed
                } else {
                    Phase::Available
                };
            }
            updates.publish(app, agent);
            return Err(text.into());
        }
    };
    if let Some(reason) = wait(app, agent, manual).await {
        updates.set(Phase::Available, reason.text());
        updates.publish(app, agent);
        return reason.text().map_or(Ok(()), |text| Err(text.into()));
    }
    let window_open = activity(app, agent, false).window_open;
    let note = Relaunch {
        version: update.version.clone(),
        hidden: !window_open,
        at_ms: UnixMillis::now().0,
    };
    let _ = settings::set(agent.state(), RELAUNCH, &Some(note.clone()));
    let version = update.version.clone();
    let env = app.env();
    let installed = tokio::task::spawn_blocking(move || install_package(&update, &bytes, env)).await;
    match installed {
        Ok(Ok(())) => {
            // Le nouveau fichier est en place : la relance attend qu'une opération lancée entre-temps se termine.
            while let Some(reason) = wait(app, agent, true).await {
                updates.set(Phase::Downloading, reason.text());
                updates.publish(app, agent);
                tokio::time::sleep(RELAUNCH_POLL).await;
            }
            let note = Relaunch {
                at_ms: UnixMillis::now().0,
                ..note
            };
            let _ = settings::set(agent.state(), RELAUNCH, &Some(note));
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || relaunch(&handle));
            Ok(())
        }
        failed => {
            if let Ok(Err(error)) = &failed {
                eprintln!("Installation de la mise à jour {version} impossible : {error}");
            }
            let _ = settings::set(agent.state(), RELAUNCH, &None::<Relaunch>);
            {
                let mut inner = updates.lock();
                inner.failed = Some(version);
                inner.phase = Phase::Failed;
                inner.message = Some(INSTALL_FAILED.into());
            }
            updates.publish(app, agent);
            Err(INSTALL_FAILED.into())
        }
    }
}

#[cfg(target_os = "linux")]
fn install_package(update: &Update, bytes: &[u8], env: tauri::Env) -> Result<(), String> {
    update.verify(bytes).map_err(|e| e.to_string())?;
    let path = env.appimage.ok_or("AppImage introuvable (variable APPIMAGE absente)")?;
    replace_appimage(std::path::Path::new(&path), bytes).map_err(|e| e.to_string())
}

#[cfg(not(target_os = "linux"))]
fn install_package(update: &Update, bytes: &[u8], _env: tauri::Env) -> Result<(), String> {
    update.install(bytes).map_err(|e| e.to_string())
}

/// Écrite à côté puis renommée : une coupure laisse l'ancienne AppImage ou la nouvelle, jamais un fichier tronqué.
#[cfg(target_os = "linux")]
pub fn replace_appimage(target: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::fs;
    use std::io::{Error, ErrorKind, Write};
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    if !bytes.starts_with(b"\x7fELF") {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "le fichier reçu n'est pas une AppImage",
        ));
    }
    let dir = target
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .ok_or_else(|| Error::other("dossier de l'AppImage inconnu"))?;
    let name = target
        .file_name()
        .ok_or_else(|| Error::other("nom de l'AppImage inconnu"))?;
    let mode = fs::metadata(target)?.permissions().mode() & 0o7777;
    let mut temp_name = std::ffi::OsString::from(".");
    temp_name.push(name);
    temp_name.push(".new");
    let temp = dir.join(temp_name);
    let _ = fs::remove_file(&temp);
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o700)
        .open(&temp)
        .and_then(|mut file| {
            file.write_all(bytes)?;
            file.set_permissions(fs::Permissions::from_mode(mode))?;
            file.sync_all()
        })
        .and_then(|()| fs::rename(&temp, target));
    if written.is_err() {
        let _ = fs::remove_file(&temp);
    }
    written?;
    let _ = fs::File::open(dir).and_then(|d| d.sync_all());
    Ok(())
}

/// Les variables posées par l'ancienne AppImage pointent vers un montage qui disparaît avec elle.
#[cfg(target_os = "linux")]
fn relaunch(app: &AppHandle) {
    let env = app.env();
    let Some(program) = env
        .appimage
        .clone()
        .map(std::path::PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
    else {
        app.restart();
    };
    let mut command = std::process::Command::new(program);
    command.args(env.args_os.iter().skip(1));
    if let Some(appdir) = &env.appdir {
        for (name, value) in savesync_agent::launch::appimage_cleanup(std::env::vars_os(), appdir) {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
    }
    app.cleanup_before_exit();
    if let Err(error) = command.spawn() {
        eprintln!("Redémarrage de SaveSync impossible : {error}");
    }
    std::process::exit(0);
}

#[cfg(not(target_os = "linux"))]
fn relaunch(app: &AppHandle) {
    app.restart();
}

async fn run(app: AppHandle, agent: Arc<Agent>, updates: Arc<Updates>) {
    tokio::time::sleep(FIRST_CHECK).await;
    // Heure murale : l'horloge monotone s'arrête pendant la veille d'un Deck.
    let mut next_check = SystemTime::now();
    loop {
        let now = SystemTime::now();
        if now >= next_check {
            next_check = now
                + if check(&app, &agent, &updates).await {
                    CHECK_EVERY
                } else {
                    RETRY_AFTER
                };
        }
        if updates.mode == Mode::Install && updates.lock().available.is_some() {
            let _ = install(&app, &agent, &updates, false).await;
        }
        tokio::select! {
            () = tokio::time::sleep(QUIET_POLL) => {}
            () = updates.wake.notified() => next_check = SystemTime::now(),
        }
    }
}

/// Retourne l'état de la fenêtre au démarrage : relancée après une mise à jour, elle reste comme elle était.
pub fn setup(app: &App, agent: &Arc<Agent>, hidden: bool) -> bool {
    let installed = app.package_info().version.to_string();
    let updates = Arc::new(Updates {
        mode: mode(tauri::utils::platform::bundle_type()),
        installed: installed.clone(),
        inner: Mutex::new(Inner::default()),
        wake: Notify::new(),
    });
    app.manage(Arc::clone(&updates));
    let note: Option<Relaunch> = settings::get(agent.state(), RELAUNCH);
    let resumed = resume(note.as_ref(), &installed, UnixMillis::now().0);
    if note.is_some() {
        let _ = settings::set(agent.state(), RELAUNCH, &None::<Relaunch>);
    }
    if resumed.updated {
        notify(app.handle(), agent, &updated_text(&installed));
    }
    if !cfg!(debug_assertions) {
        let handle = app.handle().clone();
        let agent = Arc::clone(agent);
        tauri::async_runtime::spawn(run(handle, agent, updates));
    }
    resumed.hidden.unwrap_or(hidden)
}

type Agents<'a> = State<'a, Arc<Agent>>;
type Updaters<'a> = State<'a, Arc<Updates>>;

#[tauri::command]
pub fn update_status(agent: Agents<'_>, updates: Updaters<'_>) -> UpdateView {
    updates.view(&agent)
}

/// L'échec est dans la vue renvoyée, comme pour une recherche automatique.
#[tauri::command]
pub async fn check_update(app: AppHandle, agent: Agents<'_>, updates: Updaters<'_>) -> Result<UpdateView, String> {
    check(&app, &agent, &updates).await;
    Ok(updates.view(&agent))
}

#[tauri::command]
pub async fn install_update(app: AppHandle, agent: Agents<'_>, updates: Updaters<'_>) -> Result<UpdateView, String> {
    let failed = {
        let inner = updates.lock();
        inner.failed.is_some() && inner.failed == inner.available.as_ref().map(|u| u.version.clone())
    };
    if updates.mode == Mode::Notify || failed {
        return open_release_page(app, updates);
    }
    if let Err(text) = install(&app, &agent, &updates, true).await {
        updates.lock().message = Some(text);
    }
    Ok(updates.publish(&app, &agent))
}

#[tauri::command]
pub fn set_prerelease(
    app: AppHandle,
    agent: Agents<'_>,
    updates: Updaters<'_>,
    enabled: bool,
) -> Result<UpdateView, String> {
    settings::set(agent.state(), PRERELEASE, &Some(enabled))?;
    {
        let mut inner = updates.lock();
        inner.available = None;
        inner.phase = Phase::Idle;
        inner.message = None;
    }
    updates.wake.notify_one();
    Ok(updates.publish(&app, &agent))
}

pub fn release_page(version: Option<&str>) -> String {
    match version.filter(|v| v.chars().all(|c| c.is_ascii_alphanumeric() || ".-+".contains(c))) {
        Some(version) => format!("{RELEASES}/tag/v{version}"),
        None => format!("{RELEASES}/latest"),
    }
}

fn open_release_page(app: AppHandle, updates: Updaters<'_>) -> Result<UpdateView, String> {
    let version = updates.lock().available.as_ref().map(|u| u.version.clone());
    app.opener()
        .open_url(release_page(version.as_deref()), None::<&str>)
        .map_err(|e| format!("Ouverture de la page impossible : {e}"))?;
    let agent = app.state::<Arc<Agent>>();
    Ok(updates.view(&agent))
}
