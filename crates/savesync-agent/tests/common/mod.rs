#![allow(dead_code)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use reqwest::StatusCode;
use savesync_agent::client::{DeviceIdentity, PairingOutcome, ServerAddress, ServerClient, probe};
use savesync_agent::engine::{BackupOutcome, Engine, SentVersion};
use savesync_agent::state::{LocalState, ServerLink, TokenStore};
use savesync_core::UnixMillis;
use savesync_core::api::PairingRequestList;
use savesync_server::{Config, RunningServer};
use tempfile::TempDir;

pub const ADMIN_KEY: &str = "test-admin-key-0123456789";

pub async fn start_server(data: &Path, bind: Option<SocketAddr>) -> RunningServer {
    let mut attempts = 0;
    loop {
        let mut config = Config::for_tests(data);
        if let Some(bind) = bind {
            config.bind = bind;
        }
        match savesync_server::start(config).await {
            Ok(server) => return server,
            Err(error) if attempts < 20 => {
                attempts += 1;
                eprintln!("redémarrage du serveur : {error}");
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            Err(error) => panic!("démarrage du serveur : {error}"),
        }
    }
}

pub fn address(server: &RunningServer) -> ServerAddress {
    ServerAddress::from_ip(IpAddr::V4(Ipv4Addr::LOCALHOST), server.local_addr.port())
}

pub struct Linked {
    pub dir: TempDir,
    pub state: Arc<LocalState>,
    pub engine: Engine,
}

pub async fn link(server: &RunningServer, name: &str) -> Linked {
    let found = probe(&address(server)).await.expect("prise de contact");
    assert_eq!(found.fingerprint, server.info.tls_fingerprint);
    assert_eq!(found.info.server_id, server.info.server_id);
    let client = ServerClient::from_probe(&found).unwrap();
    let pending = client
        .start_pairing(&DeviceIdentity::current().with_name(name))
        .await
        .expect("demande d'appairage");

    let list: PairingRequestList = client
        .http()
        .get(format!("{}/api/v1/pairing-requests", found.base_url))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let request = list.requests.iter().find(|r| r.id == pending.request_id).unwrap();
    assert_eq!(request.verification_code, pending.code, "même code des deux côtés");
    assert_eq!(request.device_name, name);
    let approved = client
        .http()
        .post(format!(
            "{}/api/v1/pairing-requests/{}/approve",
            found.base_url, pending.request_id
        ))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(approved.status(), StatusCode::NO_CONTENT);

    let PairingOutcome::Approved { device_id, token } = client
        .wait_for_approval_every(&pending, Duration::from_millis(50))
        .await
        .unwrap()
    else {
        panic!("appairage non approuvé");
    };

    let dir = tempfile::tempdir().unwrap();
    let state = Arc::new(LocalState::open(&dir.path().join("state")).unwrap());
    state
        .set_server_link(&ServerLink {
            url: found.base_url.clone(),
            fingerprint: found.fingerprint,
            server_id: found.info.server_id,
            server_name: found.info.name.clone(),
            device_id,
            device_name: name.into(),
            linked_at_ms: UnixMillis::now(),
        })
        .unwrap();
    let tokens = TokenStore::file_only(state.dir());
    tokens.save(&device_id, &token).unwrap();

    let link = state.server_link().unwrap().unwrap();
    let token = tokens.load(&link.device_id).unwrap().unwrap();
    let client = ServerClient::new(link.url, link.fingerprint).unwrap().with_token(token);
    let engine = Engine::new(Arc::clone(&state), client);
    Linked { dir, state, engine }
}

pub fn sent(outcome: BackupOutcome) -> SentVersion {
    match outcome {
        BackupOutcome::Sent(sent) => *sent,
        other => panic!("version envoyée attendue : {other:?}"),
    }
}
