#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod commands;
mod covers;
mod invite;
mod local_api;
mod settings;
mod status;
mod text;
mod tray;
mod updates;
mod view;

use std::ffi::OsString;
use std::path::PathBuf;
use std::sync::Arc;

use savesync_agent::client::ServerClient;
use savesync_agent::detect::{Host, ManifestCache, ScanOptions, scan_remembering};
use savesync_agent::engine::watch::{self, WatchConfig};
use savesync_agent::launch::{self, LaunchRequest, Launcher};
use savesync_agent::launch_options;
use savesync_agent::state::{LocalState, TokenStore, default_data_dir};
use tauri::{App, AppHandle, Emitter, Manager, RunEvent, WindowEvent};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_notification::NotificationExt;

use crate::agent::{Agent, AgentConfig, Events};
use crate::status::StatusView;
use crate::view::{PairingResult, ProgressView};

/// Passé par le lancement avec la session : l'app démarre rangée dans la zone de notification.
const HIDDEN_ARG: &str = "--hidden";
pub const RUN_ARG: &str = "run";
const LAUNCH_OPTIONS_ARG: &str = "launch-options";

struct TauriEvents(AppHandle);

impl Events for TauriEvents {
    fn status(&self, status: &StatusView) {
        let _ = self.0.emit("status", status);
        tray::update(&self.0, status);
    }

    fn games_changed(&self) {
        let _ = self.0.emit("games-changed", ());
    }

    fn progress(&self, progress: &ProgressView) {
        let _ = self.0.emit("progress", progress);
    }

    fn pairing(&self, result: &PairingResult) {
        let _ = self.0.emit("pairing", result);
    }

    /// Sans service de notifications (session minimale), l'appel peut bloquer : jamais sur le fil appelant.
    fn notify(&self, body: &str) {
        let app = self.0.clone();
        let body = body.to_owned();
        std::thread::spawn(move || {
            let _ = app.notification().builder().title(text::APP).body(body).show();
        });
    }
}

fn env_dir(name: &str) -> Option<PathBuf> {
    std::env::var_os(name).map(PathBuf::from).filter(|p| p.is_absolute())
}

fn setup(app: &mut App, runtime: tokio::runtime::Handle, hidden: bool) -> Result<(), Box<dyn std::error::Error>> {
    let handle = app.handle().clone();
    let host = Host::current()?;
    let data_dir = data_dir(&host);
    let config = AgentConfig {
        tokens: TokenStore::system(&data_dir),
        host,
        data_dir,
        steam_dir: env_dir("SAVESYNC_STEAM_DIR"),
        download_manifest: true,
        probe: watch::system_probe,
        watch: WatchConfig::default(),
    };
    let agent = Agent::new(config, Arc::new(TauriEvents(handle.clone())), runtime)?;
    app.manage(Arc::clone(&agent));
    let covers = Arc::new(covers::Covers::new(Host::current()?, &agent));
    app.manage(Arc::clone(&covers));
    invite::setup(app);
    let hidden = updates::setup(app, &agent, hidden);

    match tray::create(&handle) {
        Ok(ready) => {
            app.manage(ready);
        }
        Err(error) => eprintln!("Icône de notification indisponible : {error}"),
    }
    if !cfg!(debug_assertions) && !settings::flag(agent.state(), settings::AUTOSTART_SET) {
        let _ = app.autolaunch().enable();
        let _ = settings::set(agent.state(), settings::AUTOSTART_SET, &true);
    }
    if let Some(window) = app.get_webview_window("main") {
        let theme = settings::get(agent.state(), settings::THEME);
        let _ = window.set_theme(commands::window_theme(theme));
        if !hidden || !agent.is_linked() || !agent.first_run_done() {
            let _ = window.show();
        }
    }
    agent.start();
    agent.changed();
    // Seul client : le plugin Decky du Steam Deck.
    if cfg!(target_os = "linux") {
        let local = Arc::clone(&agent);
        tauri::async_runtime::spawn(async move {
            if let Err(error) = local_api::start(local, covers, commands::executable()).await {
                eprintln!("Accès pour le mode Jeu indisponible : {error}");
            }
        });
    }
    Ok(())
}

fn data_dir(host: &Host) -> PathBuf {
    env_dir("SAVESYNC_DATA_DIR").unwrap_or_else(|| default_data_dir(host))
}

fn remove_launch_options() -> i32 {
    let Ok(host) = Host::current() else {
        return 1;
    };
    let dir = data_dir(&host);
    let steam = env_dir("SAVESYNC_STEAM_DIR");
    let Ok(state) = LocalState::open(&dir) else {
        let manual = launch_options::manual_in_place(&launch_options::steam_roots(&host, steam));
        return if manual { 4 } else { 1 };
    };
    let steam =
        steam.or_else(|| settings::get::<Option<PathBuf>>(&state, settings::STEAM_DIR).filter(|p| p.is_absolute()));
    let log = launch::Log::named(&dir, "launch-options.log");
    let context = launch_options::Context {
        state: &state,
        home: host.home(),
        launcher: launch_options::launcher_path(&host),
        steam_open: &launch_options::steam_running,
        log: &log,
    };
    let roots = launch_options::steam_roots(&host, steam);
    launch_options::uninstall_code(&context, &host, &roots)
}

fn game_and_command(args: Vec<OsString>) -> (Option<String>, Vec<OsString>) {
    match args.iter().position(|a| a == "--") {
        Some(split) => (
            args[..split].first().and_then(|g| g.to_str()).map(str::to_owned),
            args[split + 1..].to_vec(),
        ),
        None => (None, args),
    }
}

/// Le jeu démarre quoi qu'il arrive : sans SaveSync utilisable, il est lancé tel quel.
fn run_game(runtime: &tokio::runtime::Runtime, args: Vec<OsString>) -> i32 {
    let (game, command) = game_and_command(args);
    let Ok(host) = Host::current() else {
        return launch::launch_plain(&command);
    };
    let dir = data_dir(&host);
    let Ok(state) = LocalState::open(&dir) else {
        return launch::launch_plain(&command);
    };
    let state = Arc::new(state);
    let tokens = TokenStore::system(&dir);
    let link = state.server_link().ok().flatten();
    let connect: launch::Connect = Box::new(move || {
        let link = link.ok_or("cet appareil n'est relié à aucun serveur")?;
        let token = tokens
            .load(&link.device_id)
            .map_err(|e| e.to_string())?
            .ok_or("l'accès de cet appareil au serveur est introuvable")?;
        ServerClient::new(link.url, link.fingerprint)
            .map(|client| client.with_token(token))
            .map_err(|e| e.to_string())
    });
    let steam = env_dir("SAVESYNC_STEAM_DIR")
        .or_else(|| settings::get::<Option<PathBuf>>(&state, settings::STEAM_DIR).filter(|p| p.is_absolute()));
    let scan_host = host.clone();
    let access = savesync_agent::registry::scan_access(&state);
    let scan_state = Arc::clone(&state);
    let launcher = Launcher {
        host,
        state,
        connect,
        // Lu dans le temps imparti : un gros manifeste ne doit pas retarder le jeu au-delà.
        scan: Arc::new(move || {
            let manifest = ManifestCache::new(scan_host.cache_dir()).load().ok().flatten();
            let mut options = ScanOptions::new(scan_host.clone());
            options.manifest = manifest.as_ref();
            options.registry = access.clone();
            options.steam_roots = steam.clone().map(|root| vec![root]);
            scan_remembering(options, &scan_state).games
        }),
        limits: launch::Limits::default(),
    };
    runtime.block_on(launch::run(launcher, LaunchRequest { game, command }))
}

fn main() {
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("SaveSync ne peut pas démarrer : {error}");
            let mut args = std::env::args_os().skip(1);
            let code = match args.next() {
                Some(first) if first == RUN_ARG => launch::launch_plain(&game_and_command(args.collect()).1),
                _ => 1,
            };
            std::process::exit(code);
        }
    };
    let mut args = std::env::args_os().skip(1);
    match args.next() {
        Some(first) if first == RUN_ARG => {
            let code = run_game(&runtime, args.collect());
            // Une lecture du trousseau restée bloquée ne doit pas retenir la fin du jeu côté Steam.
            std::process::exit(code);
        }
        Some(first) if first == LAUNCH_OPTIONS_ARG && args.next().is_some_and(|a| a == "--remove-all") => {
            std::process::exit(remove_launch_options());
        }
        _ => {}
    }
    tauri::async_runtime::set(runtime.handle().clone());
    let handle = runtime.handle().clone();
    let hidden = std::env::args().any(|arg| arg == HIDDEN_ARG);
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            tray::show_main(app)
        }))
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_autostart::Builder::new().arg(HIDDEN_ARG).build())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .register_asynchronous_uri_scheme_protocol(covers::SCHEME, covers::protocol)
        .invoke_handler(tauri::generate_handler![
            commands::get_status,
            commands::discover_servers,
            commands::choose_server,
            commands::check_address,
            commands::start_pairing,
            commands::cancel_pairing,
            commands::first_run,
            commands::finish_first_run,
            commands::answer_first_link,
            commands::choose_part,
            commands::backup_all,
            commands::restore_all,
            commands::list_games,
            commands::game_detail,
            commands::pick_folder,
            commands::add_game,
            commands::associate_game,
            commands::remove_game,
            commands::game_versions,
            commands::backup_game,
            commands::plan_restore,
            commands::apply_restore,
            commands::undo_restore,
            commands::review_game,
            commands::keep_version,
            commands::take_aside,
            commands::forget_aside,
            commands::hide_missing,
            commands::confirm_place,
            commands::refuse_place,
            commands::check_folder,
            commands::suggested_folders,
            commands::choose_folder,
            commands::withdraw_folder,
            commands::update_version,
            commands::open_save_folder,
            commands::open_foreign_folder,
            commands::export_diagnostic,
            commands::game_diagnostic,
            commands::open_diagnostic_folder,
            commands::open_data_folder,
            commands::get_settings,
            commands::set_autostart,
            commands::set_notifications,
            commands::set_auto_retrieve,
            commands::set_prefill,
            commands::set_auto_options,
            commands::remove_launch_options,
            commands::reinstate_launch_option,
            commands::activate_launch_options,
            commands::set_theme,
            commands::set_steam_dir,
            commands::unlink,
            invite::take_pending_invite,
            invite::preview_invitation,
            invite::accept_invitation,
            covers::cover_settings,
            covers::set_steamgriddb_key,
            updates::update_status,
            updates::check_update,
            updates::install_update,
            updates::set_prerelease,
        ])
        .setup(move |app| setup(app, handle, hidden))
        .on_window_event(|window, event| {
            if matches!(event, WindowEvent::CloseRequested { .. } | WindowEvent::Destroyed)
                && let Some(agent) = window.app_handle().try_state::<Arc<Agent>>()
            {
                agent.window_closed();
            }
            if let WindowEvent::CloseRequested { api, .. } = event
                && window.app_handle().try_state::<tray::TrayReady>().is_some()
            {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .build(tauri::generate_context!());
    match app {
        Ok(app) => app.run(|app, event| {
            if let RunEvent::Exit = event
                && let Some(agent) = app.try_state::<Arc<Agent>>()
            {
                agent.shutdown();
            }
        }),
        Err(error) => {
            eprintln!("SaveSync ne peut pas démarrer : {error}");
            std::process::exit(1);
        }
    }
}
