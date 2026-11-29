use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use reqwest::StatusCode;
use savesync_agent::client::{ClientError, DeviceIdentity, PairingOutcome, ServerAddress, ServerClient, probe};
use savesync_agent::detect::{Confidence, DetectedGame, EnvKind, GameSource, SaveFile};
use savesync_agent::engine::{BackupOutcome, Engine, SentVersion};
use savesync_agent::state::{LocalState, ServerLink, TokenStore};
use savesync_core::api::{ErrorCode, ListSnapshotsQuery, PairingRequestList};
use savesync_core::pairing::{CertFingerprint, DeviceToken};
use savesync_core::{GameKey, LogicalPath, Sha256, SnapshotReason, UnixMillis};
use savesync_server::{Config, RunningServer};
use tempfile::TempDir;

const ADMIN_KEY: &str = "test-admin-key-0123456789";
const CELESTE: &str = "steam:504230";

async fn start_server(data: &Path, bind: Option<SocketAddr>) -> RunningServer {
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

fn address(server: &RunningServer) -> ServerAddress {
    ServerAddress::from_ip(IpAddr::V4(Ipv4Addr::LOCALHOST), server.local_addr.port())
}

struct Device {
    dir: TempDir,
    state: Arc<LocalState>,
    engine: Engine,
}

impl Device {
    fn saves(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    fn game(&self) -> DetectedGame {
        let files = ["Celeste/Saves/0.celeste", "Celeste/Saves/settings.celeste"]
            .iter()
            .map(|rel| self.saves().join(rel))
            .filter(|path| path.is_file())
            .map(|path| SaveFile {
                logical: LogicalPath::parse(&format!(
                    "<home>/{}",
                    path.strip_prefix(self.saves())
                        .unwrap()
                        .to_string_lossy()
                        .replace('\\', "/")
                ))
                .unwrap(),
                size: fs::metadata(&path).unwrap().len(),
                path,
                modified: None,
                origin: Confidence::Manifest,
                env: EnvKind::LinuxNative,
            })
            .collect();
        DetectedGame {
            key: CELESTE.parse().unwrap(),
            name: "Celeste".into(),
            source: GameSource::Steam,
            installed: true,
            steam_cloud: true,
            steam_appid: Some(504230),
            steam_root: PathBuf::new(),
            install_dir: None,
            proton_prefix: None,
            manifest_titles: vec!["Celeste".into()],
            registry_ignored: false,
            confidence: Confidence::Manifest,
            files,
            truncated: false,
            key_collision: false,
            suggested_key: None,
        }
    }

    /// Date ancienne : comme une vraie save, elle peut aller dans le cache des empreintes.
    fn write(&self, rel: &str, content: &[u8]) {
        let path = self.saves().join(rel);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, content).unwrap();
        let file = fs::File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
    }

    async fn backup(&self, reason: SnapshotReason) -> BackupOutcome {
        self.engine.backup(&self.game(), reason).await.expect("sauvegarde")
    }
}

async fn link_device(server: &RunningServer, name: &str) -> Device {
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
    Device { dir, state, engine }
}

fn sent(outcome: BackupOutcome) -> SentVersion {
    match outcome {
        BackupOutcome::Sent(sent) => *sent,
        other => panic!("version envoyée attendue : {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn backup_round_trip_with_the_real_server() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let device = link_device(&server, "PC Salon").await;
    let client = device.engine.client().clone();
    let key: GameKey = CELESTE.parse().unwrap();
    device.write("Celeste/Saves/0.celeste", b"slot 0");
    device.write("Celeste/Saves/settings.celeste", b"settings");

    let first = sent(device.backup(SnapshotReason::Manual).await);
    assert_eq!(first.blobs_sent, 2);
    assert_eq!(first.bytes_sent, 14);
    assert_eq!(first.snapshot.seq, 1);
    assert_eq!(first.snapshot.reason, SnapshotReason::Manual);
    assert_eq!(first.snapshot.parent, None);
    assert!(!first.needs_review);

    let detail = client.snapshot(&key, &first.snapshot.id).await.unwrap();
    let on_server: Vec<(&str, Sha256, u64)> = detail
        .manifest
        .entries
        .iter()
        .map(|e| (e.path.as_str(), e.sha256, e.size))
        .collect();
    assert_eq!(
        on_server,
        [
            ("<home>/Celeste/Saves/0.celeste", Sha256::digest(b"slot 0"), 6),
            ("<home>/Celeste/Saves/settings.celeste", Sha256::digest(b"settings"), 8),
        ]
    );
    let game = client.game(&key).await.unwrap().expect("jeu créé");
    assert_eq!(game.name, "Celeste");
    assert_eq!(game.head.as_ref().map(|h| h.id), Some(first.snapshot.id));
    assert_eq!(client.fetch_blob(&Sha256::digest(b"slot 0")).await.unwrap(), b"slot 0");
    let downloaded = root.path().join("telechargement");
    assert_eq!(
        client
            .download_blob(&Sha256::digest(b"settings"), &downloaded)
            .await
            .unwrap(),
        8
    );
    assert_eq!(fs::read(&downloaded).unwrap(), b"settings");

    assert_eq!(device.backup(SnapshotReason::Auto).await, BackupOutcome::UpToDate);
    let versions = client.snapshots(&key, &ListSnapshotsQuery::default()).await.unwrap();
    assert_eq!(
        versions.snapshots.len(),
        1,
        "aucune version ni aucun envoi sans changement"
    );

    device.write("Celeste/Saves/0.celeste", b"slot 0, chapitre 2");
    let second = sent(device.backup(SnapshotReason::Auto).await);
    assert_eq!(second.blobs_sent, 1, "seul le fichier modifié part");
    assert_eq!(second.snapshot.seq, 2);
    assert_eq!(second.snapshot.parent, Some(first.snapshot.id));
    assert_eq!(second.snapshot.reason, SnapshotReason::Auto);
    assert_eq!(device.state.queue_len().unwrap(), 0);
    assert_eq!(fs::read_dir(device.state.staging_root()).unwrap().count(), 0);

    let impostor = ServerClient::new(client.base_url(), CertFingerprint::from_der(b"autre certificat"))
        .unwrap()
        .with_token(DeviceToken::from_bytes([3; 32]));
    let error = impostor.games().await.unwrap_err();
    assert!(
        matches!(error, ClientError::FingerprintMismatch { seen, .. } if seen == server.info.tls_fingerprint),
        "{error:?}"
    );
    assert!(error.needs_user());

    let revoked = ServerClient::new(client.base_url(), client.fingerprint())
        .unwrap()
        .with_token(DeviceToken::from_bytes([4; 32]));
    let error = revoked.games().await.unwrap_err();
    assert_eq!(error.code(), Some(ErrorCode::Unauthorized));
    assert!(error.needs_user());

    server.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_moved_head_gives_a_conflict_version() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = link_device(&server, "PC Salon").await;
    let deck = link_device(&server, "Steam Deck").await;
    let key: GameKey = CELESTE.parse().unwrap();

    pc.write("Celeste/Saves/0.celeste", b"partie du PC");
    let v1 = sent(pc.backup(SnapshotReason::Auto).await);

    deck.write("Celeste/Saves/0.celeste", b"partie du PC");
    assert_eq!(
        deck.backup(SnapshotReason::Auto).await,
        BackupOutcome::UpToDate,
        "même contenu que la version actuelle : rien de nouveau"
    );
    assert_eq!(deck.state.head(&key).unwrap().unwrap().snapshot_id, v1.snapshot.id);

    deck.write("Celeste/Saves/0.celeste", b"partie du Deck");
    let v2 = sent(deck.backup(SnapshotReason::Auto).await);
    assert_eq!(v2.snapshot.parent, Some(v1.snapshot.id));
    assert_eq!(v2.snapshot.reason, SnapshotReason::Auto);
    assert!(!v2.needs_review);

    pc.write("Celeste/Saves/0.celeste", b"le PC a continue de son cote");
    let v3 = sent(pc.backup(SnapshotReason::Auto).await);
    assert_eq!(v3.snapshot.reason, SnapshotReason::Conflict);
    assert_eq!(v3.snapshot.parent, Some(v1.snapshot.id), "lignée gardée");
    assert!(v3.needs_review);

    let client = pc.engine.client();
    let game = client.game(&key).await.unwrap().unwrap();
    assert!(game.needs_review, "« À vérifier »");
    assert_eq!(game.head.unwrap().id, v3.snapshot.id);
    let versions = client.snapshots(&key, &ListSnapshotsQuery::default()).await.unwrap();
    let ids: Vec<_> = versions.snapshots.iter().map(|s| s.id).collect();
    assert!(ids.contains(&v2.snapshot.id), "la partie du Deck reste une version");
    assert_eq!(ids.len(), 3);
    assert_eq!(pc.state.head(&key).unwrap().unwrap().snapshot_id, v3.snapshot.id);

    pc.write("Celeste/Saves/0.celeste", b"le PC encore");
    let v4 = sent(pc.backup(SnapshotReason::Auto).await);
    assert_eq!(v4.snapshot.reason, SnapshotReason::Auto);
    assert_eq!(v4.snapshot.parent, Some(v3.snapshot.id));

    server.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_queued_version_leaves_when_the_server_returns() {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let server = start_server(&data, None).await;
    let bind = server.local_addr;
    let device = link_device(&server, "PC Salon").await;
    server.shutdown().await.unwrap();

    device.write("Celeste/Saves/0.celeste", b"hors ligne");
    let outcome = device.backup(SnapshotReason::Auto).await;
    assert!(matches!(outcome, BackupOutcome::Queued { .. }), "{outcome:?}");
    assert_eq!(device.state.queue_len().unwrap(), 1);
    device.write("Celeste/Saves/0.celeste", b"hors ligne, plus loin");
    assert!(matches!(
        device.backup(SnapshotReason::Auto).await,
        BackupOutcome::Queued { .. }
    ));
    assert_eq!(device.state.queue_len().unwrap(), 2);

    let server = start_server(&data, Some(bind)).await;
    let mut report = device.engine.flush_queue().await.unwrap();
    for _ in 0..10 {
        if report.remaining == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        report = device.engine.flush_queue().await.unwrap();
    }
    assert_eq!(report.remaining, 0, "{:?}", report.waiting);
    assert!(report.failed.is_empty());

    let key: GameKey = CELESTE.parse().unwrap();
    let versions = device
        .engine
        .client()
        .snapshots(&key, &ListSnapshotsQuery::default())
        .await
        .unwrap();
    assert_eq!(versions.snapshots.len(), 2, "les deux versions préparées hors ligne");
    let head = device.state.head(&key).unwrap().unwrap();
    assert_eq!(head.seq, 2);
    assert_eq!(head.entries[0].sha256, Sha256::digest(b"hors ligne, plus loin"));
    assert_eq!(fs::read_dir(device.state.staging_root()).unwrap().count(), 0);

    server.shutdown().await.unwrap();
}
