use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::time::Duration;

use savesync_agent::client::ServerClient;
use savesync_agent::detect::DetectedGame;
use savesync_agent::engine::{BackupOutcome, Engine, UploadTuning};
use savesync_agent::state::{LocalState, TokenStore};
use savesync_core::{Sha256, SnapshotReason};
use savesync_server::{Config, RunningServer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

mod common;

use common::{hand_game, link, sent, start_server, stop};

const KIB: u64 = 1024;
const MIB: u64 = 1024 * KIB;

/// Proxy TCP : la connexion est coupée net quand le budget d'octets envoyés vers le serveur est épuisé.
struct Proxy {
    port: u16,
    refuse: Arc<AtomicBool>,
    forwarded: Arc<AtomicU64>,
    cuts: Arc<AtomicU64>,
    task: tokio::task::JoinHandle<()>,
}

impl Proxy {
    async fn start(target: SocketAddr, budget: u64, refuse_after_cut: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let shared = Shared {
            budget: Arc::new(AtomicI64::new(i64::try_from(budget).unwrap())),
            refuse: Arc::new(AtomicBool::new(false)),
            refuse_after_cut: Arc::new(AtomicBool::new(refuse_after_cut)),
            forwarded: Arc::new(AtomicU64::new(0)),
            cuts: Arc::new(AtomicU64::new(0)),
        };
        let accepting = shared.clone();
        let task = tokio::spawn(async move {
            while let Ok((client, _)) = listener.accept().await {
                if accepting.refuse.load(Ordering::SeqCst) {
                    continue;
                }
                let Ok(server) = TcpStream::connect(target).await else {
                    continue;
                };
                tokio::spawn(accepting.clone().pipe(client, server));
            }
        });
        Self {
            port,
            refuse: shared.refuse,
            forwarded: shared.forwarded,
            cuts: shared.cuts,
            task,
        }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[derive(Clone)]
struct Shared {
    budget: Arc<AtomicI64>,
    refuse: Arc<AtomicBool>,
    refuse_after_cut: Arc<AtomicBool>,
    forwarded: Arc<AtomicU64>,
    cuts: Arc<AtomicU64>,
}

impl Shared {
    async fn pipe(self, client: TcpStream, server: TcpStream) {
        let (mut from_client, mut to_client) = client.into_split();
        let (mut from_server, mut to_server) = server.into_split();
        let up = async {
            let mut buffer = vec![0u8; 16 * 1024];
            loop {
                let read = from_client.read(&mut buffer).await.ok().filter(|n| *n > 0)?;
                let left = self.budget.fetch_sub(read as i64, Ordering::SeqCst);
                let allowed = usize::try_from(left.clamp(0, read as i64)).unwrap();
                to_server.write_all(&buffer[..allowed]).await.ok()?;
                self.forwarded.fetch_add(allowed as u64, Ordering::SeqCst);
                if allowed < read {
                    self.cuts.fetch_add(1, Ordering::SeqCst);
                    self.budget.store(i64::MAX / 2, Ordering::SeqCst);
                    if self.refuse_after_cut.load(Ordering::SeqCst) {
                        self.refuse.store(true, Ordering::SeqCst);
                    }
                    return None::<()>;
                }
            }
        };
        let down = tokio::io::copy(&mut from_server, &mut to_client);
        tokio::select! {
            _ = up => {}
            _ = down => {}
        }
    }
}

fn tuning() -> UploadTuning {
    UploadTuning {
        threshold: MIB,
        chunk: 256 * KIB,
        retry_pauses: vec![Duration::from_millis(20); 2],
    }
}

fn engine_via(state: &Arc<LocalState>, port: u16, tuning: UploadTuning) -> Engine {
    let link = state.server_link().unwrap().unwrap();
    let token = TokenStore::file_only(state.dir())
        .load(&link.device_id)
        .unwrap()
        .unwrap();
    let client = ServerClient::new(format!("https://127.0.0.1:{port}"), link.fingerprint)
        .unwrap()
        .with_token(token);
    Engine::new(Arc::clone(state), client).with_upload_tuning(tuning)
}

fn write_save(home: &Path, size: u64) -> (PathBuf, Sha256) {
    let path = home.join("Gros/partie.sav");
    let content: Vec<u8> = (0..size).map(|i| (i * 31 % 253) as u8).collect();
    common::write_old(&path, &content);
    (path, Sha256::digest(&content))
}

fn game(path: &Path) -> DetectedGame {
    hand_game("steam:620", "Gros jeu", &[("<home>/Gros/partie.sav", path)])
}

fn opened(server: &RunningServer) -> u64 {
    server.state.counters.uploads_opened.load(Ordering::SeqCst)
}

async fn on_server(engine: &Engine, hash: Sha256) -> bool {
    engine.client().missing_blobs(&[hash]).await.unwrap().is_empty()
}

#[tokio::test(flavor = "multi_thread")]
async fn cut_in_the_middle_resumes_in_the_same_process() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let linked = link(&server, "Steam Deck").await;
    let proxy = Proxy::start(server.local_addr, 3 * MIB / 2, false).await;
    let engine = engine_via(&linked.state, proxy.port, tuning());
    let size = 4 * MIB;
    let (path, hash) = write_save(&linked.dir.path().join("home"), size);

    let version = sent(engine.backup(&game(&path), SnapshotReason::Auto).await.unwrap());
    assert_eq!(version.blobs_sent, 1);
    assert_eq!(proxy.cuts.load(Ordering::SeqCst), 1, "une coupure");
    let forwarded = proxy.forwarded.load(Ordering::SeqCst);
    assert!(
        forwarded < 3 * MIB / 2 + size - 256 * KIB,
        "reprise, pas un nouvel envoi complet : {forwarded}"
    );
    assert_eq!(opened(&server), 1, "la même session est reprise");
    assert!(on_server(&linked.engine, hash).await);
    assert_eq!(linked.state.pending_upload(&hash).unwrap(), None);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn resumes_after_an_app_restart() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let linked = link(&server, "Steam Deck").await;
    let proxy = Proxy::start(server.local_addr, 3 * MIB / 2, true).await;
    let size = 4 * MIB;
    let (path, hash) = write_save(&linked.dir.path().join("home"), size);
    let state_dir = linked.state.dir().to_path_buf();

    let engine = engine_via(&linked.state, proxy.port, tuning());
    match engine.backup(&game(&path), SnapshotReason::Auto).await.unwrap() {
        BackupOutcome::Queued {
            server_unreachable: true,
            ..
        } => {}
        other => panic!("version en file attendue : {other:?}"),
    }
    let pending = linked.state.pending_upload(&hash).unwrap().expect("position notée");
    assert_eq!(pending.size, size);
    assert!(pending.position >= 256 * KIB, "{pending:?}");
    drop(engine);
    let common::Linked {
        dir,
        state,
        engine: direct,
    } = linked;
    drop((state, direct));

    proxy.refuse.store(false, Ordering::SeqCst);
    proxy.forwarded.store(0, Ordering::SeqCst);
    let state = Arc::new(LocalState::open(&state_dir).unwrap());
    assert_eq!(state.pending_upload(&hash).unwrap(), Some(pending));
    let engine = engine_via(&state, proxy.port, tuning());
    let report = engine.flush_queue().await.unwrap();
    assert_eq!(report.sent.len(), 1, "{report:?}");
    assert_eq!(report.remaining, 0);
    let forwarded = proxy.forwarded.load(Ordering::SeqCst);
    assert!(
        forwarded < size - pending.position + 64 * KIB,
        "{forwarded} octets après le redémarrage"
    );
    assert_eq!(opened(&server), 1);
    assert!(on_server(&engine, hash).await);
    assert_eq!(state.pending_upload(&hash).unwrap(), None);
    drop(dir);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn altered_staged_copy_is_never_accepted() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let linked = link(&server, "PC").await;
    let proxy = Proxy::start(server.local_addr, u64::MAX / 4, false).await;
    proxy.refuse.store(true, Ordering::SeqCst);
    let engine = engine_via(&linked.state, proxy.port, tuning());
    let (path, hash) = write_save(&linked.dir.path().join("home"), 2 * MIB);
    linked.state.note_played_here(&game(&path).key).unwrap();
    let outcome = engine.backup(&game(&path), SnapshotReason::Auto).await.unwrap();
    assert!(matches!(outcome, BackupOutcome::Queued { .. }), "{outcome:?}");

    let queued = linked.state.queued().unwrap();
    let staged = queued[0].version.staged_path(&hash);
    let mut bytes = fs::read(&staged).unwrap();
    bytes[MIB as usize] ^= 0xff;
    fs::write(&staged, &bytes).unwrap();
    proxy.refuse.store(false, Ordering::SeqCst);

    let report = engine.flush_queue().await.unwrap();
    assert_eq!(report.sent.len(), 0);
    assert_eq!(report.failed.len(), 1, "{report:?}");
    assert!(!on_server(&linked.engine, hash).await);
    assert!(!on_server(&linked.engine, Sha256::digest(&bytes)).await);
    assert_eq!(linked.state.pending_upload(&hash).unwrap(), None);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn server_without_the_feature_gets_a_plain_put() {
    let root = tempfile::tempdir().unwrap();
    let server = savesync_server::start(Config {
        resumable_uploads: false,
        ..Config::for_tests(root.path().join("data"))
    })
    .await
    .unwrap();
    let linked = link(&server, "PC").await;
    let engine = engine_via(&linked.state, server.local_addr.port(), tuning());
    let (path, hash) = write_save(&linked.dir.path().join("home"), 2 * MIB);
    sent(engine.backup(&game(&path), SnapshotReason::Auto).await.unwrap());
    assert_eq!(opened(&server), 0);
    assert!(on_server(&engine, hash).await);
    assert_eq!(linked.state.pending_upload(&hash).unwrap(), None);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn hundred_mib_file_goes_in_chunks() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let linked = link(&server, "PC").await;
    let size = 100 * MIB;
    let path = linked.dir.path().join("home/Gros/partie.sav");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    {
        let mut file = fs::File::create(&path).unwrap();
        file.set_len(size).unwrap();
        std::io::Write::write_all(&mut file, b"debut de partie").unwrap();
        file.set_modified(std::time::SystemTime::now() - Duration::from_secs(3600))
            .unwrap();
    }
    let hash = {
        let mut hasher = savesync_core::Sha256Hasher::new();
        let mut file = fs::File::open(&path).unwrap();
        let mut buffer = vec![0u8; MIB as usize];
        loop {
            let read = std::io::Read::read(&mut file, &mut buffer).unwrap();
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
        hasher.finalize()
    };
    let engine = engine_via(
        &linked.state,
        server.local_addr.port(),
        UploadTuning {
            retry_pauses: Vec::new(),
            ..UploadTuning::default()
        },
    );
    let version = sent(engine.backup(&game(&path), SnapshotReason::Manual).await.unwrap());
    assert_eq!(version.bytes_sent, size);
    assert_eq!(opened(&server), 1);
    assert_eq!(server.state.counters.bytes_received.load(Ordering::SeqCst), size);
    assert!(on_server(&engine, hash).await);
    stop(server).await;
}
