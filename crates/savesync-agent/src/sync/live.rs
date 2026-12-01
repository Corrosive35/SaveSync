use std::time::{Duration, Instant};

use savesync_core::api::{ErrorCode, ServerEvent};
use tokio::sync::mpsc;

use crate::client::{ClientError, ServerClient};

#[derive(Debug, Clone)]
pub struct LiveConfig {
    pub first_delay: Duration,
    pub max_delay: Duration,
    /// Serveur sans flux d'événements (v0.1) : on ne redemande pas avant longtemps.
    pub unsupported_delay: Duration,
    /// Un flux resté ouvert aussi longtemps remet le délai de reconnexion à zéro.
    pub stable: Duration,
    /// Une rafale d'événements (« Tout sauvegarder » sur un autre appareil) ne lance qu'une vérification.
    pub check_gap: Duration,
}

impl Default for LiveConfig {
    fn default() -> Self {
        Self {
            first_delay: Duration::from_secs(2),
            max_delay: Duration::from_secs(5 * 60),
            unsupported_delay: Duration::from_secs(3600),
            stable: Duration::from_secs(60),
            check_gap: Duration::from_secs(10),
        }
    }
}

#[derive(Debug)]
pub enum Live {
    /// Rien n'est rejoué : relire la liste des jeux.
    Open,
    Event(ServerEvent),
    Closed,
    Unsupported,
    /// 401 ou certificat changé : l'écoute s'arrête, la vérification suivante le signalera.
    Refused(ClientError),
}

impl Live {
    /// Ce qui demande une vérification tout de suite ; le reste (types inconnus compris) est ignoré.
    pub fn wants_check(&self) -> bool {
        match self {
            Self::Open | Self::Refused(_) => true,
            Self::Event(event) => matches!(
                event,
                ServerEvent::HeadChanged { .. }
                    | ServerEvent::NeedsReview { .. }
                    | ServerEvent::GamesChanged
                    | ServerEvent::Resync
            ),
            Self::Closed | Self::Unsupported => false,
        }
    }
}

#[derive(Debug)]
struct Backoff {
    config: LiveConfig,
    next: Duration,
}

impl Backoff {
    fn new(config: LiveConfig) -> Self {
        Self {
            next: config.first_delay,
            config,
        }
    }

    fn failed(&mut self) -> Duration {
        let delay = self.next;
        self.next = (self.next * 2).min(self.config.max_delay);
        delay
    }

    fn reset(&mut self) {
        self.next = self.config.first_delay;
    }
}

/// Se termine quand `sender` est fermé ou quand l'appareil n'est plus reconnu (un 403 n'en est pas la preuve).
pub async fn listen(client: ServerClient, sender: mpsc::Sender<Live>, config: LiveConfig) {
    let mut backoff = Backoff::new(config.clone());
    loop {
        let delay = match client.open_events().await {
            Ok(mut stream) => {
                if sender.send(Live::Open).await.is_err() {
                    return;
                }
                let opened = Instant::now();
                while let Some(Ok(event)) = stream.next().await {
                    if sender.send(Live::Event(event)).await.is_err() {
                        return;
                    }
                }
                if opened.elapsed() >= config.stable {
                    backoff.reset();
                }
                if sender.send(Live::Closed).await.is_err() {
                    return;
                }
                backoff.failed()
            }
            Err(error) if error.needs_user() => {
                let _ = sender.send(Live::Refused(error)).await;
                return;
            }
            Err(error) if error.code() == Some(ErrorCode::NotFound) => {
                if sender.send(Live::Unsupported).await.is_err() {
                    return;
                }
                config.unsupported_delay
            }
            Err(_) => backoff.failed(),
        };
        tokio::select! {
            () = sender.closed() => return,
            () = tokio::time::sleep(delay) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delays_grow_then_reset() {
        let mut backoff = Backoff::new(LiveConfig::default());
        let delays: Vec<u64> = (0..10).map(|_| backoff.failed().as_secs()).collect();
        assert_eq!(delays, [2, 4, 8, 16, 32, 64, 128, 256, 300, 300]);
        backoff.reset();
        assert_eq!(backoff.failed(), Duration::from_secs(2));
    }

    #[test]
    fn only_useful_events_trigger_a_check() {
        let head = ServerEvent::HeadChanged {
            game: "steam:504230".parse().unwrap(),
            head: None,
        };
        assert!(Live::Event(head).wants_check());
        assert!(Live::Event(ServerEvent::Resync).wants_check());
        assert!(Live::Event(ServerEvent::GamesChanged).wants_check());
        assert!(Live::Open.wants_check());
        assert!(!Live::Event(ServerEvent::Unknown).wants_check());
        assert!(!Live::Event(ServerEvent::DevicesChanged).wants_check());
        assert!(!Live::Closed.wants_check());
    }
}
