use std::sync::Arc;

use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, Wry};

use crate::agent::Agent;
use crate::status::{StatusView, TrayIcon};
use crate::text;

const TRAY_ID: &str = "main";

pub struct TrayReady {
    status: MenuItem<Wry>,
}

fn icon(kind: TrayIcon) -> Option<Image<'static>> {
    let bytes: &[u8] = match kind {
        TrayIcon::Ok => include_bytes!("../icons/tray/ok.png"),
        TrayIcon::Busy => include_bytes!("../icons/tray/busy.png"),
        TrayIcon::Attention => include_bytes!("../icons/tray/attention.png"),
        TrayIcon::Offline => include_bytes!("../icons/tray/offline.png"),
    };
    Image::from_bytes(bytes).ok()
}

pub fn create(app: &AppHandle) -> tauri::Result<TrayReady> {
    let status = MenuItem::with_id(app, "status", text::STATUS_UNLINKED, false, None::<&str>)?;
    let open = MenuItem::with_id(app, "open", text::MENU_OPEN, true, None::<&str>)?;
    let backup = MenuItem::with_id(app, "backup", text::MENU_BACKUP, true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", text::MENU_QUIT, true, None::<&str>)?;
    let menu = Menu::with_items(
        app,
        &[
            &status,
            &PredefinedMenuItem::separator(app)?,
            &open,
            &backup,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;
    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip(text::APP)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show_main(app),
            "backup" => backup_now(app),
            "quit" => quit_app(app),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main(tray.app_handle());
            }
        });
    if let Some(image) = icon(TrayIcon::Attention) {
        builder = builder.icon(image);
    }
    builder.build(app)?;
    Ok(TrayReady { status })
}

pub fn update(app: &AppHandle, status: &StatusView) {
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_icon(icon(status.tray_icon()));
        let _ = tray.set_tooltip(Some(status.tooltip()));
    }
    if let Some(ready) = app.try_state::<TrayReady>() {
        let _ = ready.status.set_text(&status.headline);
    }
}

pub fn show_main(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn backup_now(app: &AppHandle) {
    let Some(agent) = app.try_state::<Arc<Agent>>().map(|a| Arc::clone(&a)) else {
        return;
    };
    if !agent.is_linked() || !agent.first_run_done() {
        show_main(app);
        return;
    }
    tauri::async_runtime::spawn(async move {
        let _ = agent.backup_all().await;
    });
}

fn quit_app(app: &AppHandle) {
    if let Some(agent) = app.try_state::<Arc<Agent>>() {
        agent.shutdown();
    }
    app.exit(0);
}
