#![forbid(unsafe_code)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod agent;
mod commands;
mod settings;
mod status;
mod text;
mod tray;
mod view;

use std::path::PathBuf;
use std::sync::Arc;

use savesync_agent::detect::Host;
use savesync_agent::engine::watch::{self, WatchConfig};
use savesync_agent::state::{TokenStore, default_data_dir};
use tauri::{App, AppHandle, Emitter, Manager, RunEvent, WindowEvent};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_notification::NotificationExt;

use crate::agent::{Agent, AgentConfig, Events};
use crate::status::StatusView;
use crate::view::{PairingResult, ProgressView};

/// Passé par le lancement avec la session : l'app démarre rangée dans la zone de notification.
const HIDDEN_ARG: &str = "--hidden";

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
    let data_dir = env_dir("SAVESYNC_DATA_DIR").unwrap_or_else(|| default_data_dir(&host));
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
    Ok(())
}

fn main() {
    let runtime = match tokio::runtime::Builder::new_multi_thread().enable_all().build() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("SaveSync ne peut pas démarrer : {error}");
            std::process::exit(1);
        }
    };
    tauri::async_runtime::set(runtime.handle().clone());
    let handle = runtime.handle().clone();
    let hidden = std::env::args().any(|arg| arg == HIDDEN_ARG);
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            tray::show_main(app)
        }))
        .plugin(tauri_plugin_autostart::Builder::new().arg(HIDDEN_ARG).build())
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .invoke_handler(tauri::generate_handler![
            commands::get_status,
            commands::discover_servers,
            commands::choose_server,
            commands::check_address,
            commands::start_pairing,
            commands::cancel_pairing,
            commands::first_run,
            commands::finish_first_run,
            commands::backup_all,
            commands::restore_all,
            commands::list_games,
            commands::game_detail,
            commands::game_versions,
            commands::backup_game,
            commands::plan_restore,
            commands::apply_restore,
            commands::undo_restore,
            commands::open_save_folder,
            commands::open_data_folder,
            commands::get_settings,
            commands::set_autostart,
            commands::set_notifications,
            commands::set_theme,
            commands::set_steam_dir,
            commands::unlink,
        ])
        .setup(move |app| setup(app, handle, hidden))
        .on_window_event(|window, event| {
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
