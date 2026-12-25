use std::sync::Arc;

use savesync_agent::client::{
    self, AddressHost, ClientError, DISCOVERY_TIMEOUT, DeviceIdentity, PairingOutcome, Probe, ServerAddress,
    ServerClient,
};
use savesync_agent::engine::BackupOutcome;
use savesync_agent::restore::{NewDeviceOverview, RestoreAllReport, Restorer};
use savesync_agent::state::{FirstLinkChoice, ServerLink};
use savesync_core::api::DEFAULT_PORT;
use savesync_core::ids::DeviceId;
use savesync_core::pairing::DeviceToken;
use savesync_core::{GameKey, UnixMillis};

use super::{Agent, BatchGuard};
use crate::settings;
use crate::text;
use crate::view::{
    BatchSummary, FailureView, FirstRunView, FoundServer, PairingResult, PairingView, ProgressView, ServerChoice,
    overview_view, untracked_reason,
};

pub fn display_address(address: &ServerAddress) -> String {
    let host = match &address.host {
        AddressHost::Ip(std::net::IpAddr::V6(ip)) if address.port != DEFAULT_PORT => format!("[{ip}]"),
        AddressHost::Ip(ip) => ip.to_string(),
        AddressHost::Name(name) => name.clone(),
    };
    if address.port == DEFAULT_PORT {
        host
    } else {
        format!("{host}:{}", address.port)
    }
}

fn address_of(probe: &Probe) -> String {
    let host = probe.base_url.trim_start_matches("https://");
    host.strip_suffix(&format!(":{DEFAULT_PORT}"))
        .unwrap_or(host)
        .to_owned()
}

impl Agent {
    pub fn default_device_name(&self) -> String {
        DeviceIdentity::current().name
    }

    pub async fn discover(&self) -> Result<Vec<ServerChoice>, String> {
        let servers = client::discover(DISCOVERY_TIMEOUT)
            .await
            .map_err(|e| text::sentence(&e.to_string()))?;
        let linked = self.link().map(|l| l.server_id);
        let choices = servers
            .iter()
            .enumerate()
            .filter_map(|(index, server)| {
                Some(ServerChoice {
                    index,
                    name: server.name.clone(),
                    address: display_address(&server.address()?),
                    linked: server.txt.as_ref().is_some_and(|txt| Some(txt.server_id) == linked),
                })
            })
            .collect();
        self.lock().discovered = servers;
        Ok(choices)
    }

    pub async fn choose_discovered(&self, index: usize) -> Result<FoundServer, String> {
        let candidates = self
            .lock()
            .discovered
            .get(index)
            .map(|server| server.all_addresses())
            .ok_or(text::NO_SERVER_CHOSEN)?;
        self.contact(&candidates).await
    }

    pub async fn check_address(&self, address: &str) -> Result<FoundServer, String> {
        let parsed = ServerAddress::parse(address).map_err(|e| text::address_error(&e))?;
        self.contact(&parsed.candidates()).await
    }

    async fn contact(&self, candidates: &[ServerAddress]) -> Result<FoundServer, String> {
        let mut last: Option<(&ServerAddress, ClientError)> = None;
        for candidate in candidates {
            match client::probe(candidate).await {
                Ok(found) => {
                    let view = FoundServer {
                        name: found.info.name.clone(),
                        address: address_of(&found),
                        device_name: self.default_device_name(),
                    };
                    self.lock().chosen = Some(found);
                    return Ok(view);
                }
                Err(error) => last = Some((candidate, error)),
            }
        }
        Err(match last {
            Some((address, error)) => text::contact_error(&display_address(address), &error),
            None => text::NO_SERVER_CHOSEN.into(),
        })
    }

    pub async fn start_pairing(self: &Arc<Self>, device_name: Option<String>) -> Result<PairingView, String> {
        let found = self.lock().chosen.clone().ok_or(text::NO_SERVER_CHOSEN)?;
        let identity = match device_name.as_deref() {
            Some(name) => DeviceIdentity::current().with_name(name),
            None => DeviceIdentity::current(),
        };
        let client = ServerClient::from_probe(&found).map_err(|e| text::client_error(&e))?;
        let pending = client
            .start_pairing(&identity)
            .await
            .map_err(|e| text::client_error(&e))?;
        let view = PairingView {
            code: pending.code.grouped(),
            device_name: identity.name.clone(),
            server_name: found.info.name.clone(),
            expires_at_ms: pending.expires_at_ms.0,
        };
        let agent = Arc::clone(self);
        let handle = self.rt.spawn(async move {
            let result = match client.wait_for_approval(&pending).await {
                Ok(PairingOutcome::Approved { device_id, token }) => {
                    match agent.finish_link(&found, &identity, device_id, token).await {
                        Ok(()) => PairingResult::Approved {
                            server_name: found.info.name.clone(),
                        },
                        Err(message) => PairingResult::Failed { message },
                    }
                }
                Ok(PairingOutcome::Rejected) => PairingResult::Rejected,
                Ok(PairingOutcome::Expired) => PairingResult::Expired,
                Err(error) => PairingResult::Failed {
                    message: text::client_error(&error),
                },
            };
            agent.events.pairing(&result);
        });
        if let Some(previous) = self.lock().pairing.replace(handle) {
            previous.abort();
        }
        Ok(view)
    }

    pub fn cancel_pairing(&self) {
        if let Some(pairing) = self.lock().pairing.take() {
            pairing.abort();
        }
    }

    pub(super) async fn finish_link(
        self: &Arc<Self>,
        found: &Probe,
        identity: &DeviceIdentity,
        device_id: DeviceId,
        token: DeviceToken,
    ) -> Result<(), String> {
        let previous = self.state.server_link().map_err(|e| e.to_string())?;
        let tokens = self.tokens.clone();
        let saved = token.clone();
        tokio::task::spawn_blocking(move || {
            if let Some(previous) = &previous {
                let _ = tokens.delete(&previous.device_id);
            }
            tokens.save(&device_id, &saved).map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| e.to_string())??;
        let link = ServerLink {
            url: found.base_url.clone(),
            fingerprint: found.fingerprint,
            server_id: found.info.server_id,
            server_name: found.info.name.clone(),
            device_id,
            device_name: identity.name.clone(),
            linked_at_ms: UnixMillis::now(),
        };
        self.state.set_server_link(&link).map_err(|e| e.to_string())?;
        settings::set(&self.state, settings::FIRST_RUN_DONE, &false)?;
        {
            let mut inner = self.lock();
            inner.server = None;
            inner.reachable = Some(true);
            inner.pairing = None;
        }
        self.install(link, Ok(token));
        self.changed();
        Ok(())
    }

    pub async fn first_run(&self) -> Result<FirstRunView, String> {
        let engine = self.engine()?;
        let link = self.link().ok_or(text::NOT_LINKED)?;
        let list = match engine.client().games().await {
            Ok(list) => list,
            Err(error) => {
                self.client_failed(&error);
                self.changed();
                return Err(text::client_error(&error));
            }
        };
        let games = self.games(true).await;
        if self.state.first_link_choice().map_err(|e| e.to_string())?.is_none() {
            let found = self.first_link_games(&engine, &list.games, &games).await;
            if !found.is_empty() {
                return Ok(FirstRunView::Question {
                    server_name: link.server_name,
                    games: Self::first_link_view(&found),
                });
            }
            self.state
                .set_first_link_choice(FirstLinkChoice::Server)
                .map_err(|e| e.to_string())?;
        }
        if !list.games.iter().any(|g| g.head.is_some()) {
            let with_saves = games.iter().filter(|g| untracked_reason(g).is_none()).count();
            return Ok(FirstRunView::Backup {
                server_name: link.server_name,
                with_saves,
            });
        }
        let restorer = Restorer::new(&engine, self.host.clone(), (self.probe)());
        let overview = restorer
            .new_device_overview(&games)
            .await
            .map_err(|e| text::restore_error(&e))?;
        let view = overview_view(&link.server_name, &overview);
        self.lock().overview = Some(overview);
        Ok(view)
    }

    /// Fermer la fenêtre sur la question, de n'importe quelle façon, vaut la réponse par défaut.
    pub fn window_closed(&self) {
        if self.link().is_some() && matches!(self.state.first_link_choice(), Ok(None)) {
            let _ = self.state.set_first_link_choice(FirstLinkChoice::Server);
        }
    }

    pub fn finish_first_run(self: &Arc<Self>) -> Result<(), String> {
        self.window_closed();
        settings::set(&self.state, settings::FIRST_RUN_DONE, &true)?;
        self.lock().overview = None;
        if self.lock().watch.is_none() {
            self.spawn_watch();
        }
        self.changed();
        Ok(())
    }

    pub async fn restore_all(&self, keys: Option<Vec<String>>) -> Result<BatchSummary, String> {
        if self.batch.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return Err(text::ALREADY_RUNNING.into());
        }
        let _guard = BatchGuard(&self.batch);
        let engine = self.engine()?;
        let mut overview = self.lock().overview.clone().ok_or(text::NOTHING_TO_RESTORE)?;
        if let Some(keys) = keys {
            let wanted: Vec<GameKey> = keys.iter().filter_map(|k| k.parse().ok()).collect();
            overview.games.retain(|g| wanted.contains(&g.key));
        }
        let total = overview.restorable();
        let restorer = Restorer::new(&engine, self.host.clone(), (self.probe)());
        let mut done = 0;
        let first = overview
            .games
            .iter()
            .find(|g| g.status.is_restorable())
            .map(|g| g.name.clone());
        self.progress("restore", 0, total, first.clone());
        self.lock().restoring = first;
        self.changed();
        let report = restorer
            .restore_all(&overview, |entry, _| {
                done += 1;
                let next = overview
                    .games
                    .iter()
                    .filter(|g| g.status.is_restorable())
                    .nth(done)
                    .map(|g| g.name.clone());
                self.lock().restoring = next.clone();
                self.progress("restore", done, total, next.or_else(|| Some(entry.name.clone())));
                self.changed();
            })
            .await;
        self.lock().restoring = None;
        let summary = BatchSummary {
            done: report.restored.len(),
            queued: 0,
            failed: report
                .failed
                .iter()
                .map(|(_, name, error)| FailureView {
                    name: name.clone(),
                    message: text::restore_error(error),
                })
                .collect(),
            offline: false,
            waiting: Vec::new(),
        };
        self.lock().overview = Some(remaining(overview, &report));
        self.refresh_server().await;
        self.rescan().await;
        Ok(summary)
    }

    pub async fn backup_all(&self) -> Result<BatchSummary, String> {
        if self.batch.swap(true, std::sync::atomic::Ordering::SeqCst) {
            return Err(text::ALREADY_RUNNING.into());
        }
        let _guard = BatchGuard(&self.batch);
        let engine = self.engine()?;
        let games = self.games(true).await;
        self.events.games_changed();
        let targets: Vec<_> = games.iter().filter(|g| untracked_reason(g).is_none()).collect();
        let total = targets.len();
        let was_first = !settings::flag(&self.state, settings::FIRST_BACKUP_DONE);
        let mut summary = BatchSummary::default();
        for (index, game) in targets.iter().enumerate() {
            self.progress("backup", index, total, Some(game.name.clone()));
            self.set_busy(game, true);
            let result = engine
                .backup(game, savesync_core::SnapshotReason::Manual)
                .await
                .map_err(|e| e.to_string());
            self.set_busy(game, false);
            match &result {
                Ok(BackupOutcome::Sent(_) | BackupOutcome::UpToDate) => summary.done += 1,
                Ok(BackupOutcome::Queued { .. }) => summary.queued += 1,
                Ok(BackupOutcome::Skipped(_)) => {}
                Err(error) => summary.failed.push(FailureView {
                    name: game.name.clone(),
                    message: text::sentence(error),
                }),
            }
            self.record_backup(&game.key, &game.name, result, super::Origin::Batch);
        }
        if summary.queued == 0
            && let Ok(report) = engine.flush_queue().await
        {
            self.record_flush(&report);
        }
        self.progress("backup", total, total, None);
        summary.offline = self.lock().reachable == Some(false);
        if was_first && summary.done > 0 && summary.queued == 0 {
            let _ = settings::set(&self.state, settings::FIRST_BACKUP_DONE, &true);
        }
        self.refresh_server().await;
        Ok(summary)
    }

    pub(super) fn progress(&self, kind: &'static str, done: usize, total: usize, current: Option<String>) {
        self.events.progress(&ProgressView {
            kind,
            done,
            total,
            current,
        });
    }

    pub async fn unlink(&self) -> Result<(), String> {
        self.stop_watch();
        self.cancel_pairing();
        if let Some(link) = self.state.server_link().map_err(|e| e.to_string())? {
            self.tokens.delete(&link.device_id).map_err(|e| e.to_string())?;
        }
        self.state.forget_server().map_err(|e| e.to_string())?;
        settings::set(&self.state, settings::FIRST_RUN_DONE, &false)?;
        {
            let mut inner = self.lock();
            let games = inner.games.take();
            let roots = std::mem::take(&mut inner.steam_roots);
            *inner = super::Inner::default();
            inner.games = games;
            inner.steam_roots = roots;
        }
        self.changed();
        self.events.games_changed();
        Ok(())
    }
}

/// Les jeux restaurés quittent l'aperçu : un second « Tout restaurer » ne reprend que les échecs.
fn remaining(mut overview: NewDeviceOverview, report: &RestoreAllReport) -> NewDeviceOverview {
    overview
        .games
        .retain(|g| !report.restored.iter().any(|r| r.game == g.key));
    overview
}
