use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use savesync_agent::client::{ServerAddress, ServerClient, probe};
use savesync_agent::detect::{Fetched, LinuxDirs, ManifestFetcher};
use savesync_agent::engine::watch::NoProbe;
use savesync_core::api::{ListSnapshotsQuery, PairingRequestList};
use savesync_core::{SnapshotReason, UnixMillis};
use savesync_server::{Config, RunningServer};
use tempfile::TempDir;

use super::*;
use crate::status::Health;
use crate::view::{FirstRunView, RowState};

const ADMIN_KEY: &str = "test-admin-key-0123456789";
const STEAM_ID64_BASE: u64 = 76_561_197_960_265_728;
const CELESTE: &str = "steam:504230";

#[derive(Default)]
struct Recorder {
    pairings: Mutex<Vec<PairingResult>>,
    notes: Mutex<Vec<String>>,
    progress: Mutex<Vec<ProgressView>>,
}

impl Events for Recorder {
    fn status(&self, _status: &StatusView) {}

    fn games_changed(&self) {}

    fn progress(&self, progress: &ProgressView) {
        self.progress.lock().unwrap().push(progress.clone());
    }

    fn pairing(&self, result: &PairingResult) {
        self.pairings.lock().unwrap().push(result.clone());
    }

    fn notify(&self, body: &str) {
        self.notes.lock().unwrap().push(body.to_owned());
    }
}

struct MiniManifest;

impl ManifestFetcher for MiniManifest {
    fn fetch(&self, _url: &str, _etag: Option<&str>) -> Result<Fetched, String> {
        Ok(Fetched::Modified {
            body: include_bytes!("../../../savesync-agent/testdata/ludusavi-mini.yaml").to_vec(),
            etag: None,
        })
    }
}

fn idle() -> Box<dyn GameProbe> {
    Box::new(NoProbe)
}

/// Date ancienne : comme une vraie save, elle peut aller dans le cache des empreintes.
fn write_old(path: &Path, content: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
}

struct Fixture {
    root: TempDir,
    home: PathBuf,
    steam: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let steam = home.join(".local/share/Steam");
        let users = format!(
            "\"users\"\n{{\n\t\"{}\"\n\t{{\n\t\t\"AccountName\"\t\t\"ana\"\n\t\t\"PersonaName\"\t\t\"Ana\"\n\t\t\
             \"MostRecent\"\t\t\"1\"\n\t}}\n}}\n",
            STEAM_ID64_BASE + 12_345
        );
        write_old(&steam.join("config/loginusers.vdf"), users.as_bytes());
        fs::create_dir_all(steam.join("userdata/12345")).unwrap();
        let acf = "\"AppState\"\n{\n\t\"appid\"\t\t\"504230\"\n\t\"name\"\t\t\"Celeste\"\n\t\"installdir\"\t\t\
                   \"Celeste\"\n\t\"StateFlags\"\t\t\"4\"\n}\n";
        write_old(&steam.join("steamapps/appmanifest_504230.acf"), acf.as_bytes());
        fs::create_dir_all(steam.join("steamapps/common/Celeste")).unwrap();
        let fixture = Self { root, home, steam };
        write_old(&fixture.save(), b"chapitre 1");
        ManifestCache::new(fixture.host().cache_dir())
            .update(&MiniManifest, MANIFEST_URL)
            .unwrap();
        fixture
    }

    fn save(&self) -> PathBuf {
        self.home.join(".local/share/Celeste/Saves/0.celeste")
    }

    fn host(&self) -> Host {
        Host::Linux(LinuxDirs::under_home(&self.home, "deck"))
    }

    fn config(&self) -> AgentConfig {
        let data_dir = self.root.path().join("state");
        AgentConfig {
            host: self.host(),
            tokens: TokenStore::file_only(&data_dir),
            data_dir,
            steam_dir: Some(self.steam.clone()),
            download_manifest: false,
            probe: idle,
            watch: WatchConfig {
                poll: Duration::from_millis(50),
                quiet: Duration::from_millis(100),
                catch_up: Duration::from_secs(3600),
                retry: Duration::from_millis(200),
            },
        }
    }
}

async fn start_server(data: &Path, bind: Option<SocketAddr>) -> RunningServer {
    for _ in 0..40 {
        let mut config = Config::for_tests(data);
        if let Some(bind) = bind {
            config.bind = bind;
        }
        match savesync_server::start(config).await {
            Ok(server) => return server,
            Err(_) => tokio::time::sleep(Duration::from_millis(250)).await,
        }
    }
    panic!("le serveur de test ne démarre pas");
}

fn address(server: &RunningServer) -> ServerAddress {
    ServerAddress::from_ip(IpAddr::V4(Ipv4Addr::LOCALHOST), server.local_addr.port())
}

async fn approve(server: &RunningServer, code: &str) {
    let found = probe(&address(server)).await.unwrap();
    let client = ServerClient::from_probe(&found).unwrap();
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
    let request = list
        .requests
        .iter()
        .find(|r| r.verification_code.grouped() == code)
        .expect("même code des deux côtés");
    let response = client
        .http()
        .post(format!(
            "{}/api/v1/pairing-requests/{}/approve",
            found.base_url, request.id
        ))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
}

async fn wait_for<T>(what: &str, check: impl Fn() -> Option<T>) -> T {
    for _ in 0..200 {
        if let Some(value) = check() {
            return value;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("délai dépassé : {what}");
}

async fn versions(agent: &Agent) -> Vec<savesync_core::api::SnapshotSummary> {
    agent
        .engine()
        .unwrap()
        .client()
        .snapshots(&CELESTE.parse().unwrap(), &ListSnapshotsQuery::default())
        .await
        .unwrap()
        .snapshots
}

#[tokio::test(flavor = "multi_thread")]
async fn link_back_up_restore_undo_and_unlink() {
    let fixture = Fixture::new();
    let server = start_server(&fixture.root.path().join("server"), None).await;
    let events = Arc::new(Recorder::default());
    let agent = Agent::new(
        fixture.config(),
        Arc::clone(&events) as Arc<dyn Events>,
        Handle::current(),
    )
    .unwrap();
    agent.start();
    assert_eq!(agent.status().health, Health::Unlinked);

    let error = agent.check_address("tow er").await.unwrap_err();
    assert!(error.starts_with("« tow er »"), "{error}");
    let found = agent
        .check_address(&format!("https://127.0.0.1:{}/", server.local_addr.port()))
        .await
        .unwrap();
    assert_eq!(found.name, "Test");
    assert_eq!(found.address, format!("127.0.0.1:{}", server.local_addr.port()));

    let pairing = agent.start_pairing(Some("PC Test".into())).await.unwrap();
    assert_eq!((pairing.device_name.as_str(), pairing.code.len()), ("PC Test", 7));
    approve(&server, &pairing.code).await;
    let result = wait_for("appairage", || events.pairings.lock().unwrap().last().cloned()).await;
    assert_eq!(
        result,
        PairingResult::Approved {
            server_name: "Test".into()
        }
    );
    let status = agent.status();
    assert_eq!(
        status.health,
        Health::Setup,
        "rien ne part avant la fin du premier lancement"
    );
    assert_eq!(status.device_name.as_deref(), Some("PC Test"));

    let first = agent.first_run().await.unwrap();
    assert_eq!(
        first,
        FirstRunView::Backup {
            server_name: "Test".into(),
            with_saves: 1
        }
    );
    let summary = agent.backup_all().await.unwrap();
    assert_eq!((summary.done, summary.queued, summary.failed.len()), (1, 0, 0));
    let last = events.progress.lock().unwrap().last().cloned().unwrap();
    assert_eq!((last.done, last.total), (1, 1));
    assert!(
        events.notes.lock().unwrap().is_empty(),
        "l'interface montre déjà le résultat"
    );

    let dashboard = agent.dashboard().await;
    assert_eq!(dashboard.games.len(), 1);
    assert_eq!(
        (dashboard.games[0].name.as_str(), dashboard.games[0].state),
        ("Celeste", RowState::Ok)
    );

    write_old(&fixture.save(), b"chapitre 2");
    let done = agent.backup_game(CELESTE).await.unwrap();
    assert_eq!(done.message, "« Celeste » est sauvegardé.");
    let detail = agent.game_detail(CELESTE).await.unwrap();
    assert_eq!(detail.version_count, Some(2));
    assert_eq!(
        detail
            .versions
            .iter()
            .map(|v| (v.seq, v.current, v.reason))
            .collect::<Vec<_>>(),
        [(2, true, "manual"), (1, false, "manual")]
    );
    assert_eq!(
        detail.folder.as_deref().map(PathBuf::from),
        fixture.save().parent().map(Path::to_path_buf)
    );

    let preview = agent.plan_restore(CELESTE, 1, false).await.unwrap();
    assert!(preview.ready && preview.has_changes && preview.current_kept);
    assert_eq!((preview.added, preview.replaced), (0, 1));
    let restored = agent.apply_restore(preview.plan_id).await.unwrap();
    assert_eq!(restored.undo_key.as_deref(), Some(CELESTE));
    assert_eq!(fs::read(fixture.save()).unwrap(), b"chapitre 1");
    assert_eq!(
        agent.apply_restore(preview.plan_id).await.unwrap_err(),
        text::PLAN_EXPIRED
    );
    let detail = agent.game_detail(CELESTE).await.unwrap();
    assert_eq!(detail.last_restore.as_ref().and_then(|r| r.version_seq), Some(1));

    agent.undo_restore(CELESTE).await.unwrap();
    assert_eq!(fs::read(fixture.save()).unwrap(), b"chapitre 2");

    let bind = server.local_addr;
    server.shutdown().await.unwrap();
    write_old(&fixture.save(), b"chapitre 3");
    let done = agent.backup_game(CELESTE).await.unwrap();
    assert_eq!(
        done.message,
        "Serveur injoignable : la sauvegarde partira dès son retour."
    );
    let status = agent.status();
    assert_eq!((status.health, status.queued_games), (Health::Setup, 1));
    agent.finish_first_run().unwrap();
    assert_eq!(agent.status().health, Health::Offline);
    assert_eq!(agent.dashboard().await.games[0].state, RowState::Queued);

    let server = start_server(&fixture.root.path().join("server"), Some(bind)).await;
    wait_for("envoi au retour du serveur", || {
        (agent.state.queue_len().unwrap() == 0).then_some(())
    })
    .await;
    let all = versions(&agent).await;
    assert_eq!(all[0].reason, SnapshotReason::Manual);
    assert_eq!(all.len(), 3);
    wait_for("état à jour", || {
        (agent.status().health == Health::UpToDate).then_some(())
    })
    .await;

    agent.unlink().await.unwrap();
    assert_eq!(agent.status().health, Health::Unlinked);
    assert!(agent.engine().is_err());
    assert!(agent.state.server_link().unwrap().is_none());
    server.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn notifications_stay_quiet() {
    let fixture = Fixture::new();
    let events = Arc::new(Recorder::default());
    let agent = Agent::new(
        fixture.config(),
        Arc::clone(&events) as Arc<dyn Events>,
        Handle::current(),
    )
    .unwrap();
    let knight: GameKey = "steam:367520".parse().unwrap();
    let offline = || {
        Ok(BackupOutcome::Queued {
            server_unreachable: true,
            reason: "serveur injoignable".into(),
        })
    };
    agent.record_backup(&knight, "Hollow Knight", offline(), Origin::Auto);
    agent.record_backup(&knight, "Hollow Knight", offline(), Origin::Auto);
    agent.record_backup(&knight, "Hollow Knight", offline(), Origin::Manual);
    assert_eq!(
        *events.notes.lock().unwrap(),
        ["« Hollow Knight » n'a pas pu être sauvegardé : serveur injoignable, nouvel essai automatique."]
    );

    agent.record_backup(&knight, "Hollow Knight", Err("disque plein".into()), Origin::Auto);
    agent.record_backup(&knight, "Hollow Knight", Err("disque plein".into()), Origin::Auto);
    assert_eq!(events.notes.lock().unwrap().len(), 2);
    assert_eq!(agent.status().problems, 1);
    agent.record_backup(&knight, "Hollow Knight", Ok(BackupOutcome::UpToDate), Origin::Auto);
    assert_eq!(agent.status().problems, 0);

    settings::set(agent.state(), settings::NOTIFICATIONS, &NotifyMode::None).unwrap();
    let celeste: GameKey = CELESTE.parse().unwrap();
    agent.record_backup(&celeste, "Celeste", offline(), Origin::Auto);
    assert_eq!(events.notes.lock().unwrap().len(), 2, "aucune notification");

    settings::set(agent.state(), settings::NOTIFICATIONS, &NotifyMode::Problems).unwrap();
    agent.record_sent(&celeste, "Celeste", Origin::Auto);
    agent.record_sent(&celeste, "Celeste", Origin::Auto);
    let notes = events.notes.lock().unwrap().clone();
    assert_eq!(notes.len(), 3, "seule la première sauvegarde réussie est annoncée");
    assert!(notes[2].starts_with("Première sauvegarde réussie : « Celeste »"));
    let last = settings::get::<Option<i64>>(agent.state(), settings::LAST_BACKUP_MS).unwrap();
    assert!(last <= UnixMillis::now().0);
}
