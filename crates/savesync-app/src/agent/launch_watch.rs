use std::sync::Arc;
use std::time::Duration;

use savesync_agent::launch::{self, LaunchPhase, LaunchProgress, SHOW_AFTER};
use savesync_core::UnixMillis;

use super::Agent;
use crate::settings::Notice;
use crate::text;

const POLL: Duration = Duration::from_millis(500);
/// Fichier laissé par un lancement plus ancien : rien à annoncer.
const STALE_AFTER_MS: i64 = 10_000;

#[derive(Debug, Default)]
pub(super) struct Announced {
    started_ms: Option<i64>,
    retrieving: bool,
    failed: bool,
}

/// Une récupération instantanée ne dit rien ; un échec est toujours dit, une seule fois par lancement.
pub(super) fn announce(progress: &LaunchProgress, now_ms: i64, seen: &mut Announced) -> Option<String> {
    if now_ms - progress.updated_ms > STALE_AFTER_MS {
        return None;
    }
    if seen.started_ms != Some(progress.started_ms) {
        *seen = Announced {
            started_ms: Some(progress.started_ms),
            ..Announced::default()
        };
    }
    let device = progress.device.as_deref();
    match progress.phase {
        LaunchPhase::Retrieving
            if !seen.retrieving && now_ms - progress.started_ms >= SHOW_AFTER.as_millis() as i64 =>
        {
            seen.retrieving = true;
            Some(text::notify_launch_retrieving(&progress.name, device))
        }
        LaunchPhase::Failed if !seen.failed => {
            seen.failed = true;
            let reason = progress
                .reason
                .as_deref()
                .unwrap_or("elle n'a pas pu être mise en place");
            Some(text::notify_launch_failed(&progress.name, device, reason))
        }
        _ => None,
    }
}

/// En mode Jeu, le plugin Decky affiche déjà l'avancement.
fn game_mode() -> bool {
    std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|desktop| desktop.to_lowercase().contains("gamescope"))
}

impl Agent {
    pub(super) async fn launch_progress_loop(self: Arc<Self>) {
        if game_mode() {
            return;
        }
        let mut seen = Announced::default();
        loop {
            tokio::time::sleep(POLL).await;
            let Some(progress) = launch::read_progress(self.data_dir()) else {
                continue;
            };
            // L'attente se voit : sans ce message, on croirait que le jeu ne démarre pas.
            if let Some(body) = announce(&progress, UnixMillis::now().0, &mut seen) {
                self.notify(Notice::Problem, body);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn progress(phase: LaunchPhase, started_ms: i64, updated_ms: i64) -> LaunchProgress {
        LaunchProgress {
            game: "steam:504230".into(),
            name: "Celeste".into(),
            device: Some("PC Salon".into()),
            phase,
            percent: None,
            reason: Some("le serveur est injoignable".into()),
            started_ms,
            updated_ms,
        }
    }

    #[test]
    fn only_a_retrieval_longer_than_two_seconds_or_a_failure_is_announced() {
        let mut seen = Announced::default();
        let quick = progress(LaunchPhase::Retrieving, 1_000, 1_000);
        assert_eq!(announce(&quick, 2_500, &mut seen), None);
        assert!(announce(&quick, 3_000, &mut seen).unwrap().contains("PC Salon"));
        assert_eq!(announce(&quick, 3_500, &mut seen), None, "une seule fois");
        assert_eq!(
            announce(&progress(LaunchPhase::Done, 1_000, 4_000), 4_000, &mut seen),
            None
        );

        let failed = progress(LaunchPhase::Failed, 10_000, 10_500);
        let body = announce(&failed, 10_500, &mut seen).unwrap();
        assert!(body.contains("injoignable"), "{body}");
        assert_eq!(announce(&failed, 11_000, &mut seen), None);

        let mut fresh = Announced::default();
        assert_eq!(announce(&failed, 60_000, &mut fresh), None, "lancement ancien");
    }
}
