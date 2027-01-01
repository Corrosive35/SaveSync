use std::path::PathBuf;
use std::sync::Arc;

use savesync_agent::detect::MANIFEST_ATTRIBUTION;
use serde::Serialize;
use tauri::{AppHandle, Manager, State};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;

use crate::agent::Agent;
use crate::agent::launch_options::LaunchOptionsView;
use crate::settings::{self, NotifyMode, Theme};
use crate::status::StatusView;
use crate::view::{
    ActionDone, BatchSummary, DashboardView, FirstRunView, FolderPreviewView, FoundServer, GameDetailView, PairingView,
    PreviewView, ReviewView, ServerChoice, SuggestionsView, VersionView,
};

type Agents<'a> = State<'a, Arc<Agent>>;
type Res<T> = Result<T, String>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsView {
    pub linked: bool,
    pub server_name: Option<String>,
    pub server_address: Option<String>,
    pub device_name: String,
    pub autostart: bool,
    pub notifications: NotifyMode,
    pub auto_retrieve: bool,
    pub prefill: bool,
    pub prefill_available: bool,
    pub theme: Theme,
    pub steam_dir: Option<String>,
    pub steam_found: Vec<String>,
    pub data_dir: String,
    pub app_version: String,
    pub attribution: String,
    pub manifest_used: bool,
    pub launch_options: LaunchOptionsView,
}

/// L'AppImage est montée ailleurs à chaque lancement : seul son propre chemin reste valable.
pub fn executable() -> Option<PathBuf> {
    std::env::var_os("APPIMAGE")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::current_exe().ok())
}

pub fn window_theme(theme: Theme) -> Option<tauri::Theme> {
    match theme {
        Theme::System => None,
        Theme::Light => Some(tauri::Theme::Light),
        Theme::Dark => Some(tauri::Theme::Dark),
    }
}

#[tauri::command]
pub fn get_status(agent: Agents<'_>) -> StatusView {
    agent.status()
}

#[tauri::command]
pub async fn discover_servers(agent: Agents<'_>) -> Res<Vec<ServerChoice>> {
    agent.discover().await
}

#[tauri::command]
pub async fn choose_server(agent: Agents<'_>, index: usize) -> Res<FoundServer> {
    agent.choose_discovered(index).await
}

#[tauri::command]
pub async fn check_address(agent: Agents<'_>, address: String) -> Res<FoundServer> {
    agent.check_address(&address).await
}

#[tauri::command]
pub async fn start_pairing(agent: Agents<'_>, device_name: Option<String>) -> Res<PairingView> {
    agent.start_pairing(device_name).await
}

#[tauri::command]
pub fn cancel_pairing(agent: Agents<'_>) {
    agent.cancel_pairing();
}

#[tauri::command]
pub async fn first_run(agent: Agents<'_>) -> Res<FirstRunView> {
    agent.first_run().await
}

#[tauri::command]
pub fn finish_first_run(agent: Agents<'_>) -> Res<()> {
    agent.finish_first_run()
}

#[tauri::command]
pub async fn answer_first_link(agent: Agents<'_>, keep_here: bool) -> Res<BatchSummary> {
    agent.answer_first_link(keep_here).await
}

#[tauri::command]
pub async fn choose_part(agent: Agents<'_>, key: String, keep_here: bool) -> Res<ActionDone> {
    agent.choose_part(&key, keep_here).await
}

#[tauri::command]
pub async fn backup_all(agent: Agents<'_>) -> Res<BatchSummary> {
    agent.backup_all().await
}

#[tauri::command]
pub async fn restore_all(agent: Agents<'_>, keys: Option<Vec<String>>) -> Res<BatchSummary> {
    agent.restore_all(keys).await
}

#[tauri::command]
pub async fn list_games(agent: Agents<'_>) -> Res<DashboardView> {
    Ok(agent.dashboard().await)
}

/// `None` si la fenêtre est fermée sans choix.
#[tauri::command]
pub async fn pick_folder(
    agent: Agents<'_>,
    app: AppHandle,
    window: tauri::WebviewWindow,
    key: Option<String>,
) -> Res<Option<String>> {
    let start = agent.folder_start(key.as_deref()).await;
    let (sender, chosen) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title(crate::text::PICK_FOLDER)
        .set_directory(start)
        .set_parent(&window)
        .pick_folder(move |folder| {
            let _ = sender.send(folder);
        });
    let folder = chosen.await.ok().flatten();
    Ok(folder.and_then(|f| f.into_path().ok()).map(|p| p.display().to_string()))
}

#[tauri::command]
pub async fn add_game(agent: Agents<'_>, name: String, folder: String) -> Res<ActionDone> {
    agent.add_game(&name, &folder).await
}

#[tauri::command]
pub async fn associate_game(agent: Agents<'_>, key: String, folder: String) -> Res<ActionDone> {
    agent.associate_game(&key, &folder).await
}

#[tauri::command]
pub async fn remove_game(agent: Agents<'_>, key: String) -> Res<ActionDone> {
    agent.remove_game(&key).await
}

#[tauri::command]
pub async fn take_aside(agent: Agents<'_>, key: String) -> Res<ActionDone> {
    agent.take_aside(&key).await
}

#[tauri::command]
pub async fn hide_missing(agent: Agents<'_>, key: String) -> Res<ActionDone> {
    agent.hide_missing(&key).await
}

#[tauri::command]
pub async fn check_folder(agent: Agents<'_>, key: String, folder: String) -> Res<FolderPreviewView> {
    agent.check_folder(&key, &folder).await
}

#[tauri::command]
pub async fn suggested_folders(agent: Agents<'_>, key: String) -> Res<SuggestionsView> {
    agent.suggested_folders(&key).await
}

#[tauri::command]
pub async fn choose_folder(
    agent: Agents<'_>,
    key: String,
    folder: String,
    replaced: Option<String>,
) -> Res<ActionDone> {
    agent.choose_folder(&key, &folder, replaced.as_deref()).await
}

#[tauri::command]
pub async fn withdraw_folder(agent: Agents<'_>, key: String, pattern: String) -> Res<ActionDone> {
    agent.withdraw_folder(&key, &pattern).await
}

#[tauri::command]
pub async fn confirm_place(agent: Agents<'_>, key: String, pattern: String) -> Res<ActionDone> {
    agent.confirm_place(&key, &pattern).await
}

#[tauri::command]
pub async fn refuse_place(agent: Agents<'_>, key: String, pattern: String) -> Res<ActionDone> {
    agent.refuse_place(&key, &pattern).await
}

#[tauri::command]
pub async fn forget_aside(agent: Agents<'_>, key: String) -> Res<ActionDone> {
    agent.forget_aside(&key).await
}

#[tauri::command]
pub async fn game_detail(agent: Agents<'_>, key: String) -> Res<GameDetailView> {
    agent.game_detail(&key).await
}

#[tauri::command]
pub async fn game_versions(agent: Agents<'_>, key: String, before_seq: u64) -> Res<Vec<VersionView>> {
    agent.game_versions(&key, before_seq).await
}

#[tauri::command]
pub async fn backup_game(agent: Agents<'_>, key: String) -> Res<ActionDone> {
    agent.backup_game(&key).await
}

#[tauri::command]
pub async fn plan_restore(agent: Agents<'_>, key: String, version: String, steam_cloud: bool) -> Res<PreviewView> {
    agent.plan_restore(&key, &version, steam_cloud).await
}

#[tauri::command]
pub async fn apply_restore(agent: Agents<'_>, plan_id: u64) -> Res<ActionDone> {
    agent.apply_restore(plan_id).await
}

#[tauri::command]
pub async fn undo_restore(agent: Agents<'_>, key: String) -> Res<ActionDone> {
    agent.undo_restore(&key).await
}

#[tauri::command]
pub async fn review_game(agent: Agents<'_>, key: String) -> Res<ReviewView> {
    agent.review(&key).await
}

#[tauri::command]
pub async fn keep_version(agent: Agents<'_>, key: String, version: String) -> Res<ActionDone> {
    agent.keep_version(&key, &version).await
}

#[tauri::command]
pub async fn update_version(
    agent: Agents<'_>,
    key: String,
    version: String,
    pinned: Option<bool>,
    label: Option<String>,
) -> Res<VersionView> {
    agent.update_version(&key, &version, pinned, label).await
}

#[tauri::command]
pub async fn open_save_folder(app: AppHandle, agent: Agents<'_>, key: String) -> Res<()> {
    let folder = agent.save_folder(&key).await?;
    open(&app, folder)
}

#[tauri::command]
pub async fn open_foreign_folder(app: AppHandle, agent: Agents<'_>, key: String) -> Res<()> {
    let folder = agent.foreign_folder(&key).await?;
    open(&app, folder)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticSaved {
    pub folder: String,
    pub file_name: String,
}

#[tauri::command]
pub async fn export_diagnostic(agent: Agents<'_>, key: Option<String>) -> Res<DiagnosticSaved> {
    let game = key.as_deref().map(crate::agent::games::parse_key).transpose()?;
    let path = agent.export_diagnostic(game).await?;
    Ok(DiagnosticSaved {
        folder: path.parent().map(|p| p.display().to_string()).unwrap_or_default(),
        file_name: path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
    })
}

#[tauri::command]
pub async fn game_diagnostic(agent: Agents<'_>, key: String) -> Res<String> {
    Ok(agent.diagnostic(Some(crate::agent::games::parse_key(&key)?)).await)
}

#[tauri::command]
pub fn open_diagnostic_folder(app: AppHandle, agent: Agents<'_>) -> Res<()> {
    open(&app, agent.diagnostic_dir())
}

#[tauri::command]
pub fn open_data_folder(app: AppHandle, agent: Agents<'_>) -> Res<()> {
    open(&app, agent.data_dir().to_path_buf())
}

fn open(app: &AppHandle, folder: PathBuf) -> Res<()> {
    app.opener()
        .open_path(folder.display().to_string(), None::<&str>)
        .map_err(|e| format!("Ouverture du dossier impossible : {e}"))
}

#[tauri::command]
pub fn get_settings(app: AppHandle, agent: Agents<'_>) -> SettingsView {
    let link = agent.link();
    let state = agent.state();
    SettingsView {
        linked: link.is_some(),
        server_name: link.as_ref().map(|l| l.server_name.clone()),
        server_address: link.as_ref().map(|l| l.url.trim_start_matches("https://").to_owned()),
        device_name: link
            .as_ref()
            .map_or_else(|| agent.default_device_name(), |l| l.device_name.clone()),
        autostart: app.autolaunch().is_enabled().unwrap_or(false),
        notifications: settings::get(state, settings::NOTIFICATIONS),
        auto_retrieve: state.auto_retrieve().unwrap_or(true),
        prefill: state.prefill().unwrap_or(false),
        prefill_available: cfg!(target_os = "linux"),
        theme: settings::get(state, settings::THEME),
        steam_dir: agent.steam_override().map(|p| p.display().to_string()),
        steam_found: agent.steam_roots().iter().map(|p| p.display().to_string()).collect(),
        data_dir: agent.data_dir().display().to_string(),
        app_version: env!("CARGO_PKG_VERSION").into(),
        attribution: MANIFEST_ATTRIBUTION.into(),
        manifest_used: agent.manifest_used(),
        launch_options: agent.launch_options_view(),
    }
}

#[tauri::command]
pub fn set_autostart(app: AppHandle, agent: Agents<'_>, enabled: bool) -> Res<()> {
    let manager = app.autolaunch();
    let result = if enabled { manager.enable() } else { manager.disable() };
    result.map_err(|e| format!("Réglage impossible : {e}"))?;
    settings::set(agent.state(), settings::AUTOSTART_SET, &true)
}

#[tauri::command]
pub fn set_notifications(agent: Agents<'_>, mode: NotifyMode) -> Res<()> {
    settings::set(agent.state(), settings::NOTIFICATIONS, &mode)
}

#[tauri::command]
pub fn set_auto_retrieve(agent: Agents<'_>, enabled: bool) -> Res<()> {
    agent
        .state()
        .set_auto_retrieve(enabled)
        .map_err(|e| format!("Réglage impossible : {e}"))
}

#[tauri::command]
pub fn set_prefill(agent: Agents<'_>, enabled: bool) -> Res<()> {
    agent
        .state()
        .set_prefill(enabled)
        .map_err(|e| format!("Réglage impossible : {e}"))
}

#[tauri::command]
pub async fn set_auto_options(agent: Agents<'_>, enabled: bool) -> Res<()> {
    agent.set_auto_options(enabled).await
}

#[tauri::command]
pub async fn remove_launch_options(agent: Agents<'_>) -> Res<usize> {
    agent.remove_launch_options().await
}

#[tauri::command]
pub async fn reinstate_launch_option(agent: Agents<'_>, key: String) -> Res<()> {
    let key = key.parse().map_err(|_| crate::text::UNKNOWN_GAME.to_owned())?;
    agent.reinstate_launch_option(&key).await
}

#[tauri::command]
pub async fn activate_launch_options(agent: Agents<'_>) -> Res<()> {
    agent.activate_launch_options_now().await.map(drop)
}

#[tauri::command]
pub fn set_theme(app: AppHandle, agent: Agents<'_>, theme: Theme) -> Res<()> {
    settings::set(agent.state(), settings::THEME, &theme)?;
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_theme(window_theme(theme));
    }
    Ok(())
}

#[tauri::command]
pub async fn set_steam_dir(agent: Agents<'_>, path: Option<String>) -> Res<()> {
    let path = path.map(|p| p.trim().to_owned()).filter(|p| !p.is_empty());
    let value = match path {
        Some(text) => {
            let dir = PathBuf::from(&text);
            if !dir.is_absolute() || !dir.is_dir() {
                return Err(format!("« {text} » n'est pas un dossier de cet appareil."));
            }
            Some(dir)
        }
        None => None,
    };
    settings::set(agent.state(), settings::STEAM_DIR, &value)?;
    agent.rescan().await;
    Ok(())
}

#[tauri::command]
pub async fn unlink(agent: Agents<'_>) -> Res<()> {
    agent.unlink().await
}
