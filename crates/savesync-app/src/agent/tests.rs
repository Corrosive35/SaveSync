use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use savesync_agent::client::{ServerAddress, ServerClient, probe};
use savesync_agent::detect::{Fetched, LinuxDirs, ManifestFetcher};
use savesync_agent::engine::watch::NoProbe;
use savesync_agent::sync::{Checker, Syncer, note_installed};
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
pub(crate) struct Recorder {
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

pub(crate) struct Fixture {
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

    pub(crate) fn save(&self) -> PathBuf {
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
                check: Duration::from_millis(300),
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

    let first = detail.versions.last().unwrap().id.clone();
    let preview = agent.plan_restore(CELESTE, &first, false).await.unwrap();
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

async fn linked_agent(fixture: &Fixture, server: &RunningServer, name: &str) -> (Arc<Agent>, Arc<Recorder>) {
    let events = Arc::new(Recorder::default());
    let agent = Agent::new(
        fixture.config(),
        Arc::clone(&events) as Arc<dyn Events>,
        Handle::current(),
    )
    .unwrap();
    agent.start();
    agent
        .check_address(&format!("127.0.0.1:{}", server.local_addr.port()))
        .await
        .unwrap();
    let pairing = agent.start_pairing(Some(name.into())).await.unwrap();
    approve(server, &pairing.code).await;
    wait_for("appairage", || events.pairings.lock().unwrap().last().cloned()).await;
    (agent, events)
}

#[tokio::test(flavor = "multi_thread")]
async fn another_device_saves_are_retrieved_and_two_games_resolved() {
    let pc_fixture = Fixture::new();
    let deck_fixture = Fixture::new();
    let server = start_server(&pc_fixture.root.path().join("server"), None).await;
    let (pc, _) = linked_agent(&pc_fixture, &server, "PC Salon").await;
    pc.first_run().await.unwrap();
    assert_eq!(pc.backup_all().await.unwrap().done, 1);
    pc.finish_first_run().unwrap();

    let (deck, deck_events) = linked_agent(&deck_fixture, &server, "Steam Deck").await;
    deck.first_run().await.unwrap();
    deck.backup_all().await.unwrap();
    deck.finish_first_run().unwrap();
    assert_eq!(
        versions(&deck).await.len(),
        1,
        "même partie des deux côtés : rien de plus"
    );

    write_old(&pc_fixture.save(), b"chapitre 2");
    pc.backup_game(CELESTE).await.unwrap();
    wait_for("récupération automatique", || {
        (fs::read(deck_fixture.save()).unwrap() == b"chapitre 2").then_some(())
    })
    .await;
    assert!(
        deck_events.notes.lock().unwrap().is_empty(),
        "une récupération réussie ne dérange personne"
    );
    let mut row = None;
    for _ in 0..100 {
        row = deck.dashboard().await.games.into_iter().find(|g| g.retrieved.is_some());
        if row.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let row = row.expect("« Récupéré depuis » dans le tableau de bord");
    assert_eq!(
        row.retrieved.as_ref().and_then(|r| r.device_name.as_deref()),
        Some("PC Salon")
    );
    let detail = deck.game_detail(CELESTE).await.unwrap();
    assert!(detail.last_restore.as_ref().is_some_and(|r| r.retrieved));
    assert_eq!(
        detail.last_restore.and_then(|r| r.retrieved_from).as_deref(),
        Some("PC Salon")
    );

    deck.state().set_auto_retrieve(false).unwrap();
    write_old(&pc_fixture.save(), b"chapitre 3 sur le PC");
    pc.backup_game(CELESTE).await.unwrap();
    let pc_version = versions(&pc).await[0].clone();
    write_old(&deck_fixture.save(), b"chapitre 3 sur le Deck");
    let extra_slot = deck_fixture.save().with_file_name("2.celeste");
    write_old(&extra_slot, b"emplacement du Deck");
    deck.backup_game(CELESTE).await.unwrap();
    assert_eq!(
        *deck_events.notes.lock().unwrap(),
        ["Deux parties différentes de « Celeste » sont gardées : ouvrez SaveSync pour choisir laquelle garder."]
    );
    assert_eq!(fs::read(deck_fixture.save()).unwrap(), b"chapitre 3 sur le Deck");
    assert_eq!(deck.game_detail(CELESTE).await.unwrap().state, RowState::Review);
    deck.state().set_auto_retrieve(true).unwrap();

    let review = deck.review(CELESTE).await.unwrap();
    assert!(review.needs_review);
    let sides: Vec<(bool, bool, bool, Option<&str>)> = review
        .sides
        .iter()
        .map(|s| {
            (
                s.version.current,
                s.here,
                s.this_device,
                s.version.device_name.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        sides,
        [
            (true, true, true, Some("Steam Deck")),
            (false, false, false, Some("PC Salon"))
        ]
    );
    let kept = deck.keep_version(CELESTE, &pc_version.id.to_string()).await.unwrap();
    assert_eq!(kept.message, text::KEPT_AND_PUT_BACK);
    assert_eq!(kept.undo_key.as_deref(), Some(CELESTE));
    assert_eq!(fs::read(deck_fixture.save()).unwrap(), b"chapitre 3 sur le PC");
    assert!(
        !extra_slot.exists(),
        "cet appareil a maintenant exactement la partie choisie"
    );
    assert!(!deck.review(CELESTE).await.unwrap().needs_review);
    let all = versions(&deck).await;
    assert_eq!(all.len(), 5, "rien n'est supprimé");
    assert_eq!(all[0].label.as_deref(), Some("Partie de PC Salon gardée"));
    deck.undo_restore(CELESTE).await.unwrap();
    assert_eq!(fs::read(deck_fixture.save()).unwrap(), b"chapitre 3 sur le Deck");
    assert_eq!(fs::read(&extra_slot).unwrap(), b"emplacement du Deck");

    let first = versions(&pc).await.last().unwrap().id.to_string();
    let labelled = pc
        .update_version(CELESTE, &first, Some(true), Some("  avant le boss final ".into()))
        .await
        .unwrap();
    assert!(labelled.pinned);
    assert_eq!(labelled.label.as_deref(), Some("avant le boss final"));
    assert_eq!(
        deck.update_version(CELESTE, &first, Some(false), None)
            .await
            .unwrap_err(),
        text::UNPIN_FORBIDDEN,
        "seul l'appareil qui a épinglé, ou l'administrateur, retire l'épingle"
    );
    assert!(deck.engine().is_ok(), "un refus de droits ne délie pas l'appareil");
    assert_ne!(deck.status().health, Health::NeedsLink);
    let cleared = pc
        .update_version(CELESTE, &first, Some(false), Some(String::new()))
        .await
        .unwrap();
    assert!(!cleared.pinned && cleared.label.is_none());
    assert_eq!(
        pc.update_version(CELESTE, &first, None, Some("x".repeat(81)))
            .await
            .unwrap_err(),
        text::LABEL_TOO_LONG
    );
    pc.shutdown();
    deck.shutdown();
    server.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn two_different_games_are_announced_once_until_the_choice_is_made() {
    let fixture = Fixture::new();
    let events = Arc::new(Recorder::default());
    let agent = Agent::new(
        fixture.config(),
        Arc::clone(&events) as Arc<dyn Events>,
        Handle::current(),
    )
    .unwrap();
    let celeste: GameKey = CELESTE.parse().unwrap();
    let summary = |seq: u64| savesync_core::api::SnapshotSummary {
        id: format!("019ad2a4-6c00-7000-8000-0000000000{seq:02x}").parse().unwrap(),
        game: celeste.clone(),
        seq,
        parent: None,
        device: "6f1c3c4e-1f43-4a6b-9a54-1f0b8a2f6c11".parse().unwrap(),
        device_name: Some("Steam Deck".into()),
        created_at_ms: UnixMillis(seq as i64),
        captured_at_ms: UnixMillis(seq as i64),
        reason: SnapshotReason::Conflict,
        file_count: 1,
        total_size: 1,
        manifest_sha256: savesync_core::Sha256::digest([seq as u8]),
        pinned: false,
        label: None,
    };
    let conflict = |seq: u64| {
        Ok(BackupOutcome::Sent(Box::new(savesync_agent::engine::SentVersion {
            snapshot: summary(seq),
            needs_review: true,
            blobs_sent: 1,
            bytes_sent: 1,
        })))
    };
    agent.record_backup(&celeste, "Celeste", conflict(2), Origin::Auto);
    agent.record_backup(&celeste, "Celeste", conflict(3), Origin::Auto);
    let announced = |notes: &[String]| notes.iter().filter(|n| n.starts_with("Deux parties")).count();
    assert_eq!(
        announced(&events.notes.lock().unwrap()),
        1,
        "une seule fois tant que le choix n'est pas fait"
    );

    let still = Agent::new(
        fixture.config(),
        Arc::clone(&events) as Arc<dyn Events>,
        Handle::current(),
    )
    .unwrap();
    still.record_backup(&celeste, "Celeste", conflict(4), Origin::Auto);
    assert_eq!(announced(&events.notes.lock().unwrap()), 1, "même après un redémarrage");

    let resolved = savesync_core::api::GameSummary {
        key: celeste.clone(),
        name: "Celeste".into(),
        aliases: Vec::new(),
        head: Some(summary(5)),
        snapshot_count: 5,
        needs_review: false,
        keep_last: 20,
    };
    still.forget_resolved_reviews(&[resolved]);
    still.record_backup(&celeste, "Celeste", conflict(6), Origin::Auto);
    assert_eq!(
        announced(&events.notes.lock().unwrap()),
        2,
        "nouveau désaccord après le choix"
    );
}

#[test]
fn server_refreshes_are_spaced_while_events_flow() {
    let mut inner = Inner {
        reachable: Some(true),
        ..Inner::default()
    };
    assert_eq!(refresh_pause(&inner), REFRESH_ONLINE);
    inner.live = true;
    assert_eq!(refresh_pause(&inner), REFRESH_LIVE);
    inner.reachable = Some(false);
    assert_eq!(refresh_pause(&inner), REFRESH_OFFLINE);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_watch_no_longer_counts_as_a_live_stream() {
    let fixture = Fixture::new();
    let agent = Agent::new(fixture.config(), Arc::new(Recorder::default()), Handle::current()).unwrap();
    agent.lock().reachable = Some(true);
    agent.on_watch_event(WatchEvent::Live(true));
    assert_eq!(refresh_pause(&agent.lock()), REFRESH_LIVE);
    agent.shutdown();
    assert_eq!(
        refresh_pause(&agent.lock()),
        REFRESH_ONLINE,
        "un nouveau serveur sans flux d'événements est relu toutes les 5 min"
    );
}

pub(crate) struct Leftovers {
    pub _pc_fixture: Fixture,
    pub deck_fixture: Fixture,
    pub _server: RunningServer,
    pub deck: Arc<Agent>,
    pub events: Arc<Recorder>,
    pub report: Option<CheckReport>,
}

/// Le Deck garde les fichiers d'une ancienne installation de Celeste ; Celeste vient d'y être réinstallé.
pub(crate) async fn deck_with_leftovers() -> Leftovers {
    let pc_fixture = Fixture::new();
    let server = start_server(&pc_fixture.root.path().join("server"), None).await;
    let (pc, _) = linked_agent(&pc_fixture, &server, "PC Salon").await;
    pc.first_run().await.unwrap();
    assert_eq!(pc.backup_all().await.unwrap().done, 1);

    let deck_fixture = Fixture::new();
    let manifest = deck_fixture.steam.join("steamapps/appmanifest_504230.acf");
    let acf = String::from_utf8(fs::read(&manifest).unwrap()).unwrap();
    fs::remove_file(&manifest).unwrap();
    let save = deck_fixture.save();
    fs::write(&save, b"ancienne installation").unwrap();
    fs::File::options()
        .write(true)
        .open(&save)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(3 * 86_400))
        .unwrap();
    let (deck, events) = linked_agent(&deck_fixture, &server, "Steam Deck").await;
    note_installed(deck.state(), &deck.scan_now()).unwrap();
    // Le dossier du jeu date d'avant la liste notée : seule l'installation vue en cours prouve qu'il est neuf ici.
    fs::write(
        &manifest,
        acf.replace("\"StateFlags\"\t\t\"4\"", "\"StateFlags\"\t\t\"1026\""),
    )
    .unwrap();
    note_installed(deck.state(), &deck.scan_now()).unwrap();
    fs::write(&manifest, acf).unwrap();

    let engine = deck.engine().unwrap();
    let syncer = Syncer::new(&engine, deck_fixture.host(), idle());
    let mut checker = Checker::new();
    let report = checker
        .check(&syncer, None, || async { Some(deck.scan_now()) }, |_| false, |_| {})
        .await;
    Leftovers {
        _pc_fixture: pc_fixture,
        deck_fixture,
        _server: server,
        deck,
        events,
        report: Some(report),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn leftovers_found_at_installation_get_a_card_one_notification_and_can_be_taken_back() {
    let mut fx = deck_with_leftovers().await;
    let report = fx.report.take().unwrap();
    let done = match report.outcomes.as_slice() {
        [(_, _, Ok(SyncOutcome::Retrieved(done)))] if done.aside.is_some() => done.clone(),
        other => panic!("mise de côté attendue : {other:?}"),
    };
    assert!(fx.deck.record_check(report));
    assert!(
        fx.events.notes.lock().unwrap().is_empty(),
        "mode « Problèmes » (défaut) : aucune notification, la carte suffit"
    );
    settings::set(fx.deck.state(), settings::NOTIFICATIONS, &NotifyMode::All).unwrap();
    fx.deck.record_check(CheckReport {
        outcomes: vec![(
            CELESTE.parse().unwrap(),
            "Celeste".into(),
            Ok(SyncOutcome::Retrieved(Box::new(*done))),
        )],
        ..CheckReport::default()
    });
    assert_eq!(
        *fx.events.notes.lock().unwrap(),
        [
            "« Celeste » : partie récupérée depuis PC Salon. Les fichiers d'une ancienne installation sont gardés : \
          vous pouvez les reprendre depuis sa fiche."
        ],
        "une seule notification, à la place de « partie récupérée »"
    );

    let detail = fx.deck.game_detail(CELESTE).await.unwrap();
    let aside = detail.aside.clone().expect("carte de la fiche");
    assert_eq!(aside.kind, "leftovers");
    assert!(aside.copy_present && !aside.game_running);
    assert_eq!(aside.copy_size, Some(b"ancienne installation".len() as u64));
    assert_eq!(aside.version_present, Some(true));
    let age = UnixMillis::now().0 - aside.files_modified_ms.unwrap();
    assert!((3 * 86_400_000 - 60_000..3 * 86_400_000 + 60_000).contains(&age));
    assert!(detail.retrieved.is_some(), "ligne « Récupéré depuis » inchangée");
    assert!(
        detail.last_restore.as_ref().is_some_and(|r| r.retrieved && r.aside),
        "« Annuler » de la ligne masqué : la dernière copie est celle de la mise de côté"
    );
    assert_eq!(fs::read(fx.deck_fixture.save()).unwrap(), b"chapitre 1");

    let taken = fx.deck.take_aside(CELESTE).await.unwrap();
    assert_eq!(taken.message, text::ASIDE_TAKEN);
    assert_eq!(taken.undo_key.as_deref(), Some(CELESTE), "« Annuler » proposé");
    assert_eq!(fs::read(fx.deck_fixture.save()).unwrap(), b"ancienne installation");
    assert!(
        fx.deck.game_detail(CELESTE).await.unwrap().aside.is_none(),
        "la carte disparaît"
    );
    assert_eq!(
        fx.deck.take_aside(CELESTE).await.unwrap_err(),
        text::ASIDE_NONE,
        "rien à reprendre deux fois"
    );
    fx.deck.undo_restore(CELESTE).await.unwrap();
    assert_eq!(fs::read(fx.deck_fixture.save()).unwrap(), b"chapitre 1");
}

#[tokio::test(flavor = "multi_thread")]
async fn leftovers_no_longer_kept_leave_the_version_alone() {
    let fx = deck_with_leftovers().await;
    let before = versions(&fx.deck).await;
    let done = fx.deck.forget_aside(CELESTE).await.unwrap();
    assert_eq!(
        done.message,
        "Copie effacée de cet appareil. Ces fichiers restent dans les versions tant que le serveur les garde."
    );
    assert_eq!(done.undo_key, None, "effacement définitif : pas d'« Annuler »");
    assert!(fx.deck.game_detail(CELESTE).await.unwrap().aside.is_none());
    assert_eq!(
        versions(&fx.deck).await,
        before,
        "un appareil ne supprime pas de version"
    );
    assert_eq!(fx.deck.forget_aside(CELESTE).await.unwrap_err(), text::ASIDE_NONE);
}
