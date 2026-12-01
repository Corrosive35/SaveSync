use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use savesync_agent::client::ServerAddress;
use savesync_agent::detect::{Host, LinuxDirs};
use savesync_agent::engine::watch::{GameProbe, NoProbe, WatchConfig};
use savesync_agent::state::TokenStore;
use savesync_server::{Config, RunningServer};
use tokio::runtime::Handle;

use super::*;
use crate::agent::{AgentConfig, Events};
use crate::status::{Health, StatusView};
use crate::view::{PairingResult, ProgressView};

const ADMIN_KEY: &str = "test-admin-key-0123456789";

struct Silent;

impl Events for Silent {
    fn status(&self, _status: &StatusView) {}
    fn games_changed(&self) {}
    fn progress(&self, _progress: &ProgressView) {}
    fn pairing(&self, _result: &PairingResult) {}
    fn notify(&self, _body: &str) {}
}

fn idle() -> Box<dyn GameProbe> {
    Box::new(NoProbe)
}

fn agent(root: &std::path::Path) -> Arc<Agent> {
    let data_dir = root.join("state");
    let config = AgentConfig {
        host: Host::Linux(LinuxDirs::under_home(&root.join("home"), "deck")),
        tokens: TokenStore::file_only(&data_dir),
        data_dir,
        steam_dir: None,
        download_manifest: false,
        probe: idle,
        watch: WatchConfig::default(),
    };
    Agent::new(config, Arc::new(Silent), Handle::current()).unwrap()
}

async fn server(data: &std::path::Path) -> RunningServer {
    savesync_server::start(Config::for_tests(data)).await.unwrap()
}

fn address(server: &RunningServer) -> ServerAddress {
    ServerAddress::from_ip(IpAddr::V4(Ipv4Addr::LOCALHOST), server.local_addr.port())
}

async fn invite(server: &RunningServer) -> (InviteCode, InviteLink) {
    let found = client::probe(&address(server)).await.unwrap();
    let client = ServerClient::from_probe(&found).unwrap();
    let created: serde_json::Value = client
        .http()
        .post(format!("{}/admin/api/invitations", found.base_url))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    (
        created["code"].as_str().unwrap().parse().unwrap(),
        created["link"].as_str().unwrap().parse().unwrap(),
    )
}

async fn audit_actions(server: &RunningServer) -> Vec<String> {
    let found = client::probe(&address(server)).await.unwrap();
    let client = ServerClient::from_probe(&found).unwrap();
    let audit: serde_json::Value = client
        .http()
        .get(format!("{}/admin/api/audit", found.base_url))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    audit["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn pasted_text_is_recognised() {
    let fp = CertFingerprint::from_der(b"cert");
    let link = format!("  savesync://invite?server=tower:7420&fp={fp}&code=7K3QDM9XAB ");
    assert_eq!(
        preview(&link).unwrap(),
        InvitePreview {
            is_link: true,
            server: Some("tower:7420".into())
        }
    );
    assert_eq!(
        preview("7k3qd m9xab").unwrap(),
        InvitePreview {
            is_link: false,
            server: None
        }
    );
    for bad in [
        "",
        "bonjour",
        "https://tower:7420",
        "savesync://invite?code=7K3QDM9XAB",
        "7K3QD",
    ] {
        assert_eq!(preview(bad).unwrap_err(), UNREADABLE, "{bad}");
    }
    let padded = format!(
        "savesync://invite?fp={fp}&code=7K3QDM9XAB&x={}",
        "a".repeat(MAX_TEXT_LEN)
    );
    assert_eq!(preview(&padded).unwrap_err(), UNREADABLE, "lien démesuré");
    let spaced = format!("{}7K3QDM9XAB", " ".repeat(MAX_TEXT_LEN));
    assert_eq!(preview(&spaced).unwrap_err(), UNREADABLE);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_never_replaces_the_server_without_confirmation() {
    let root = tempfile::tempdir().unwrap();
    let first = server(&root.path().join("premier")).await;
    let second = server(&root.path().join("second")).await;
    let agent = agent(root.path());
    let (_, mut link) = invite(&first).await;
    link.server = Some(address(&first).to_string());
    agent.accept_invitation(&link.to_string(), None, false).await.unwrap();
    let linked = agent.link().unwrap();
    assert_eq!(linked.server_id, first.info.server_id);

    let (_, mut other) = invite(&second).await;
    other.server = Some(address(&second).to_string());
    let refused = agent
        .accept_invitation(&other.to_string(), None, false)
        .await
        .unwrap_err();
    assert_eq!(refused, REPLACE_UNCONFIRMED);
    assert_eq!(agent.link(), Some(linked), "rien n'a changé");
    assert!(
        !audit_actions(&second)
            .await
            .iter()
            .any(|a| a == "invitation_used" || a == "invitation_failed"),
        "aucun essai avant la confirmation"
    );

    agent.accept_invitation(&other.to_string(), None, true).await.unwrap();
    assert_eq!(agent.link().unwrap().server_id, second.info.server_id);
    tokio::time::sleep(Duration::from_millis(10)).await;
    first.shutdown().await.unwrap();
    second.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_link_links_the_device_without_approval_and_only_once() {
    let root = tempfile::tempdir().unwrap();
    let server = server(&root.path().join("server")).await;
    let agent = agent(root.path());
    let (_, mut link) = invite(&server).await;
    assert!(link.server.as_deref().is_some_and(|s| s.starts_with("127.0.0.1:")));
    link.server = Some(address(&server).to_string());

    let done = agent
        .accept_invitation(&link.to_string(), Some("Steam Deck".into()), false)
        .await
        .unwrap();
    assert_eq!(done.server_name, "Test");
    assert!(agent.is_linked());
    assert_eq!(agent.link().unwrap().device_name, "Steam Deck");
    assert_eq!(agent.status().health, Health::Setup, "premier lancement ensuite");
    agent.engine().unwrap().client().games().await.unwrap();

    let again = agent
        .accept_invitation(&link.to_string(), None, true)
        .await
        .unwrap_err();
    assert_eq!(again, REFUSED);
    server.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn another_server_never_receives_the_code_of_a_link_and_cannot_use_a_typed_one() {
    let root = tempfile::tempdir().unwrap();
    let genuine = server(&root.path().join("vrai")).await;
    let impostor = server(&root.path().join("faux")).await;
    let agent = agent(root.path());
    let (code, link) = invite(&genuine).await;
    let identity = DeviceIdentity::current();

    let wrong = agent
        .try_invitation(&address(&impostor), &code, Some(link.fingerprint), &identity)
        .await
        .unwrap_err();
    assert_eq!(wrong, Miss::WrongServer);
    assert!(
        !audit_actions(&impostor)
            .await
            .iter()
            .any(|a| a.starts_with("invitation")),
        "rien envoyé au mauvais serveur"
    );

    let typed = agent
        .try_invitation(&address(&impostor), &code, None, &identity)
        .await
        .unwrap_err();
    assert_eq!(typed, Miss::Refused, "le faux serveur ne connaît pas le code");
    assert!(!agent.is_linked());

    agent
        .try_invitation(&address(&genuine), &code, None, &identity)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(agent.link().unwrap().server_id, genuine.info.server_id);
    tokio::time::sleep(Duration::from_millis(10)).await;
    genuine.shutdown().await.unwrap();
    impostor.shutdown().await.unwrap();
}
