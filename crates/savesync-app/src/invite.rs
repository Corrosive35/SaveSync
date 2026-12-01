use std::sync::{Arc, Mutex, PoisonError};

use savesync_core::invite::LINK_PREFIX;
use tauri::{App, AppHandle, Emitter, Manager, State};
use tauri_plugin_deep_link::DeepLinkExt;

use crate::agent::Agent;
use crate::agent::invite::{InviteDone, InvitePreview, MAX_TEXT_LEN};
use crate::tray;

/// Lien reçu avant que l'interface soit prête (app lancée par le lien) : elle le reprend au démarrage.
#[derive(Default)]
pub struct PendingInvite(Mutex<Option<String>>);

fn is_invite(url: &str) -> bool {
    url.len() <= MAX_TEXT_LEN
        && url
            .get(..LINK_PREFIX.len())
            .is_some_and(|p| p.eq_ignore_ascii_case(LINK_PREFIX))
}

/// Jamais relié d'office : une page web peut ouvrir ce lien, l'utilisateur confirme dans l'app.
fn received(app: &AppHandle, url: &str) {
    if !is_invite(url) {
        return;
    }
    if let Some(pending) = app.try_state::<PendingInvite>() {
        *pending.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(url.to_owned());
    }
    let _ = app.emit("invite", url.to_owned());
    tray::show_main(app);
}

pub fn setup(app: &mut App) {
    app.manage(PendingInvite::default());
    let handle = app.handle().clone();
    // Les installeurs inscrivent le schéma ; une AppImage ou un lancement hors installeur s'inscrit ici.
    if !cfg!(debug_assertions) {
        let _ = app.deep_link().register_all();
    }
    if let Ok(Some(urls)) = app.deep_link().get_current() {
        for url in urls {
            received(&handle, url.as_str());
        }
    }
    let listener = handle.clone();
    app.deep_link().on_open_url(move |event| {
        for url in event.urls() {
            received(&listener, url.as_str());
        }
    });
}

#[tauri::command]
pub fn take_pending_invite(pending: State<'_, PendingInvite>) -> Option<String> {
    pending.0.lock().unwrap_or_else(PoisonError::into_inner).take()
}

#[tauri::command]
pub fn preview_invitation(text: String) -> Result<InvitePreview, String> {
    crate::agent::invite::preview(&text)
}

#[tauri::command]
pub async fn accept_invitation(
    agent: State<'_, Arc<Agent>>,
    text: String,
    device_name: Option<String>,
    replace_server: Option<bool>,
) -> Result<InviteDone, String> {
    agent
        .accept_invitation(&text, device_name, replace_server.unwrap_or(false))
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_invitation_links_are_taken() {
        assert!(is_invite("savesync://invite?fp=x&code=y"));
        assert!(is_invite("SAVESYNC://invite"));
        assert!(!is_invite("savesync://autre"));
        assert!(!is_invite("https://exemple.fr"));
        assert!(!is_invite(&format!("savesync://invite?x={}", "a".repeat(MAX_TEXT_LEN))));
    }
}
