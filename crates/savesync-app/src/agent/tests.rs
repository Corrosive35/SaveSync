use std::fs;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use savesync_agent::client::{ServerAddress, ServerClient, probe};
use savesync_agent::detect::{Fetched, LinuxDirs, ManifestFetcher, observed};
use savesync_agent::engine::ARCHIVE_LABEL;
use savesync_agent::engine::watch::NoProbe;
use savesync_agent::sync::{Checker, Syncer, note_installed};
use savesync_core::api::{ListSnapshotsQuery, PairingRequestList, UpdateGameRequest};
use savesync_core::save_location::{LocationSource, NewSaveLocation, SaveLocationKind, SavePattern};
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
        write_old(
            &steam.join("appcache/appinfo.vdf"),
            &[
                0x29, 0x44, 0x56, 0x07, 1, 0, 0, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        );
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
                installs: Duration::from_millis(100),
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
async fn a_place_found_by_another_device_is_confirmed_from_the_game_page() {
    let pc_fixture = Fixture::new();
    let deck_fixture = Fixture::new();
    let server = start_server(&pc_fixture.root.path().join("server"), None).await;
    let (pc, _) = linked_agent(&pc_fixture, &server, "PC Salon").await;
    pc.first_run().await.unwrap();
    assert_eq!(pc.backup_all().await.unwrap().done, 1);
    pc.finish_first_run().unwrap();
    let pattern = "<home>/Celeste Extra/*.sav";
    let request = UpdateGameRequest {
        add_save_locations: Some(vec![NewSaveLocation {
            pattern: SavePattern::parse(pattern).unwrap(),
            kind: SaveLocationKind::Save,
            source: LocationSource::Manifest,
            confirmed: true,
        }]),
        ..UpdateGameRequest::default()
    };
    let key: GameKey = CELESTE.parse().unwrap();
    let engine = pc.engine().unwrap();
    engine.client().update_game(&key, &request).await.unwrap();

    let (deck, _) = linked_agent(&deck_fixture, &server, "Steam Deck").await;
    deck.first_run().await.unwrap();
    deck.finish_first_run().unwrap();
    let extra = deck_fixture.home.join("Celeste Extra/1.sav");
    write_old(&extra, b"extra du Deck");
    let mut detail = deck.game_detail(CELESTE).await.unwrap();
    for _ in 0..100 {
        if !detail.to_confirm.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        deck.scan_now();
        detail = deck.game_detail(CELESTE).await.unwrap();
    }
    assert_eq!(detail.to_confirm.len(), 1, "{:?}", detail.to_confirm);
    let place = &detail.to_confirm[0];
    assert_eq!(place.pattern, pattern);
    assert_eq!(place.device_name.as_deref(), Some("PC Salon"));
    assert_eq!(
        PathBuf::from(&place.path),
        deck_fixture.home.join("Celeste Extra").join("*.sav")
    );
    assert!(detail.locations.iter().all(|l| !l.logical.contains("Extra")));

    assert_eq!(
        deck.confirm_place(CELESTE, "<home>/Autre/*.sav").await.unwrap_err(),
        text::PLACE_GONE
    );
    deck.confirm_place(CELESTE, pattern).await.unwrap();
    let detail = deck.game_detail(CELESTE).await.unwrap();
    assert!(detail.to_confirm.is_empty());
    assert!(detail.locations.iter().any(|l| l.logical.contains("Extra")));
    assert_eq!(fs::read(&extra).unwrap(), b"extra du Deck");
}

async fn wait_for_place(agent: &Arc<Agent>) -> bool {
    for _ in 0..100 {
        agent.scan_now();
        if !agent.game_detail(CELESTE).await.unwrap().to_confirm.is_empty() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    false
}

/// La dernière partie d'abord, puis le nouvel emplacement, sans attendre la vérification suivante.
#[tokio::test(flavor = "multi_thread")]
async fn a_place_confirmed_after_the_head_moved_is_filled_at_once() {
    let pc_fixture = Fixture::new();
    let deck_fixture = Fixture::new();
    let server = start_server(&pc_fixture.root.path().join("server"), None).await;
    let (pc, _) = linked_agent(&pc_fixture, &server, "PC Salon").await;
    pc.first_run().await.unwrap();
    pc.backup_all().await.unwrap();
    pc.finish_first_run().unwrap();
    let pattern = "<home>/Celeste Extra/*.sav";
    let request = UpdateGameRequest {
        add_save_locations: Some(vec![NewSaveLocation {
            pattern: SavePattern::parse(pattern).unwrap(),
            kind: SaveLocationKind::Save,
            source: LocationSource::Manifest,
            confirmed: true,
        }]),
        ..UpdateGameRequest::default()
    };
    let key: GameKey = CELESTE.parse().unwrap();
    let engine = pc.engine().unwrap();
    engine.client().update_game(&key, &request).await.unwrap();
    let extra = |fixture: &Fixture| fixture.home.join("Celeste Extra/1.sav");
    write_old(&extra(&pc_fixture), b"extra 1");
    assert!(wait_for_place(&pc).await);
    pc.confirm_place(CELESTE, pattern).await.unwrap();
    pc.backup_game(CELESTE).await.unwrap();

    let (deck, _) = linked_agent(&deck_fixture, &server, "Steam Deck").await;
    deck.first_run().await.unwrap();
    deck.backup_all().await.unwrap();
    deck.finish_first_run().unwrap();
    assert!(wait_for_place(&deck).await);
    deck.state().set_auto_retrieve(false).unwrap();
    write_old(&pc_fixture.save(), b"chapitre 2");
    write_old(&extra(&pc_fixture), b"extra 2, plus grand");
    pc.backup_game(CELESTE).await.unwrap();
    assert!(!extra(&deck_fixture).exists());

    deck.state().set_auto_retrieve(true).unwrap();
    deck.confirm_place(CELESTE, pattern).await.unwrap();
    wait_for("nouvel emplacement", || {
        (fs::read(extra(&deck_fixture)).ok()? == b"extra 2, plus grand").then_some(())
    })
    .await;
    assert_eq!(fs::read(deck_fixture.save()).unwrap(), b"chapitre 2");
    assert!(
        versions(&deck)
            .await
            .iter()
            .all(|v| v.reason != SnapshotReason::Conflict)
    );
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
    let key: GameKey = CELESTE.parse().unwrap();
    // Sans lire la save : sous Windows, elle passerait pour utilisée par un autre programme.
    wait_for("récupération automatique", || {
        deck.state().last_retrieval(&key).unwrap()
    })
    .await;
    assert_eq!(fs::read(deck_fixture.save()).unwrap(), b"chapitre 2");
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
    assert_eq!(
        pc.update_version(CELESTE, &first, None, Some(ARCHIVE_LABEL.into()))
            .await
            .unwrap_err(),
        text::ARCHIVE_LABEL_FIXED
    );
    write_old(&pc_fixture.save(), b"chapitre 4 sous Steam Cloud");
    let mut game = pc
        .scan_now()
        .into_iter()
        .find(|g| g.key.to_string() == CELESTE)
        .unwrap();
    game.steam_cloud = true;
    let engine = pc.engine().unwrap();
    engine.backup(&game, SnapshotReason::Auto).await.unwrap();
    let archive = versions(&pc).await[0].clone();
    assert_eq!(archive.label.as_deref(), Some(ARCHIVE_LABEL));
    assert_eq!(
        pc.update_version(CELESTE, &archive.id.to_string(), None, Some("ma partie".into()))
            .await
            .unwrap_err(),
        text::ARCHIVE_LABEL_FIXED,
        "le marqueur d'archive ne se renomme pas"
    );
    let pinned = pc
        .update_version(CELESTE, &archive.id.to_string(), Some(true), None)
        .await
        .unwrap();
    assert!(pinned.pinned, "l'épingle reste possible");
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
            restarted: false,
            session: None,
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
        save_locations: Vec::new(),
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

#[tokio::test(flavor = "multi_thread")]
async fn a_possible_folder_is_announced_unless_notifications_are_off() {
    let fixture = Fixture::new();
    let events = Arc::new(Recorder::default());
    let agent = Agent::new(
        fixture.config(),
        Arc::clone(&events) as Arc<dyn Events>,
        Handle::current(),
    )
    .unwrap();
    let suggested = || WatchEvent::Suggested {
        game: UNKNOWN.parse().unwrap(),
        name: "Sans Règle".into(),
    };
    settings::set(agent.state(), settings::NOTIFICATIONS, &NotifyMode::None).unwrap();
    agent.on_watch_event(suggested());
    assert!(events.notes.lock().unwrap().is_empty());
    settings::set(agent.state(), settings::NOTIFICATIONS, &NotifyMode::Problems).unwrap();
    agent.on_watch_event(suggested());
    assert_eq!(
        *events.notes.lock().unwrap(),
        ["SaveSync a peut-être trouvé les sauvegardes de « Sans Règle » : ouvrez l'app pour vérifier."]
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
    leftovers_on_deck(true).await
}

/// `answered` : la question de la première liaison a eu sa réponse par défaut, puis une vérification a eu lieu.
async fn leftovers_on_deck(answered: bool) -> Leftovers {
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
    if !answered {
        return Leftovers {
            _pc_fixture: pc_fixture,
            deck_fixture,
            _server: server,
            deck,
            events,
            report: None,
        };
    }
    deck.state()
        .set_first_link_choice(savesync_agent::state::FirstLinkChoice::Server)
        .unwrap();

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
async fn the_first_link_question_lists_the_games_and_the_default_answer_sets_them_aside() {
    let fx = leftovers_on_deck(false).await;
    let FirstRunView::Question { games, .. } = fx.deck.first_run().await.unwrap() else {
        panic!("question attendue");
    };
    assert_eq!(games.len(), 1);
    assert_eq!(games[0].name, "Celeste");
    assert_eq!(games[0].server_device.as_deref(), Some("PC Salon"));
    assert!(games[0].here_ms.is_some());
    let summary = fx.deck.answer_first_link(false).await.unwrap();
    assert_eq!((summary.done, summary.failed.len()), (1, 0));
    assert!(
        fx.events.notes.lock().unwrap().is_empty(),
        "l'écran de fin résume, pas de notification"
    );
    assert!(fx.deck.state().set_aside(&CELESTE.parse().unwrap()).unwrap().is_some());
    assert!(
        !matches!(fx.deck.first_run().await.unwrap(), FirstRunView::Question { .. }),
        "jamais reposée"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn keeping_the_parts_of_this_device_at_the_first_link_sends_them_over_the_head() {
    let fx = leftovers_on_deck(false).await;
    let summary = fx.deck.answer_first_link(true).await.unwrap();
    assert_eq!(summary.done, 1);
    let engine = fx.deck.engine().unwrap();
    let game = engine.client().game(&CELESTE.parse().unwrap()).await.unwrap().unwrap();
    assert!(!game.needs_review, "parent = tête : pas de conflit");
    assert_eq!(game.head.unwrap().device_name.as_deref(), Some("Steam Deck"));
    assert!(fx.deck.state().set_aside(&CELESTE.parse().unwrap()).unwrap().is_none());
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
            "Celeste : partie de PC Salon récupérée. Les fichiers qui étaient ici sont gardés : vous pouvez les \
             reprendre depuis sa fiche."
        ],
        "une seule notification, à la place de « partie récupérée »"
    );

    let detail = fx.deck.game_detail(CELESTE).await.unwrap();
    let aside = detail.aside.clone().expect("carte de la fiche");
    assert_eq!(aside.from_device.as_deref(), Some("PC Salon"));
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

/// La carte « Choisir » est une réponse : même un jeu sans sonde reçoit la partie du serveur, sans conflit.
#[tokio::test(flavor = "multi_thread")]
async fn choosing_the_server_part_puts_it_in_place_for_a_game_without_probe() {
    let pc_fixture = Fixture::new();
    let server = start_server(&pc_fixture.root.path().join("server"), None).await;
    let (pc, _) = linked_agent(&pc_fixture, &server, "PC Salon").await;
    let pc_folder = pc_fixture.root.path().join("Jeux/Saves");
    write_old(&pc_folder.join("slot1.sav"), b"partie du PC");
    let key = savesync_agent::custom::add(pc.state(), &pc_fixture.host(), "Petit Jeu Indé", &pc_folder, &[], &[])
        .unwrap()
        .game
        .key;
    let engine = pc.engine().unwrap();
    let games = pc.scan_now();
    let game = games.iter().find(|g| g.key == key).unwrap();
    assert!(matches!(
        engine.backup(game, SnapshotReason::Manual).await.unwrap(),
        BackupOutcome::Sent(_)
    ));

    let deck_fixture = Fixture::new();
    let deck_folder = deck_fixture.root.path().join("Jeux/Saves");
    write_old(&deck_folder.join("slot1.sav"), b"reste d'une ancienne installation");
    let (deck, _) = linked_agent(&deck_fixture, &server, "Steam Deck").await;
    let list = deck.engine().unwrap().client().games().await.unwrap().games;
    savesync_agent::custom::add(
        deck.state(),
        &deck_fixture.host(),
        "Petit Jeu Indé",
        &deck_folder,
        &list,
        &deck.scan_now(),
    )
    .unwrap();
    deck.state()
        .set_setting("sync.choices", &serde_json::to_string(&[key.to_string()]).unwrap())
        .unwrap();

    let done = deck.choose_part(&key.to_string(), false).await.unwrap();
    assert_eq!(done.message, text::CHOICE_SERVER);
    assert_eq!(fs::read(deck_folder.join("slot1.sav")).unwrap(), b"partie du PC");
    let set = deck.state().set_aside(&key).unwrap().unwrap();
    assert!(set.copy.is_some_and(|copy| copy.exists()), "copie gardée ici");
    let summary = deck.engine().unwrap().client().game(&key).await.unwrap().unwrap();
    assert!(!summary.needs_review, "aucun conflit");
}

/// Joué ici : « Celles du serveur » garde les deux parties et le dit.
#[tokio::test(flavor = "multi_thread")]
async fn choosing_the_server_part_after_playing_here_keeps_both_parts() {
    let pc_fixture = Fixture::new();
    let server = start_server(&pc_fixture.root.path().join("server"), None).await;
    let (pc, _) = linked_agent(&pc_fixture, &server, "PC Salon").await;
    let pc_folder = pc_fixture.root.path().join("Jeux/Saves");
    write_old(&pc_folder.join("slot1.sav"), b"partie du PC");
    let key = savesync_agent::custom::add(pc.state(), &pc_fixture.host(), "Petit Jeu Indé", &pc_folder, &[], &[])
        .unwrap()
        .game
        .key;
    let engine = pc.engine().unwrap();
    let games = pc.scan_now();
    let game = games.iter().find(|g| g.key == key).unwrap();
    assert!(matches!(
        engine.backup(game, SnapshotReason::Manual).await.unwrap(),
        BackupOutcome::Sent(_)
    ));

    let deck_fixture = Fixture::new();
    let deck_folder = deck_fixture.root.path().join("Jeux/Saves");
    write_old(&deck_folder.join("slot1.sav"), b"reste d'une ancienne installation");
    let (deck, _) = linked_agent(&deck_fixture, &server, "Steam Deck").await;
    let list = deck.engine().unwrap().client().games().await.unwrap().games;
    savesync_agent::custom::add(
        deck.state(),
        &deck_fixture.host(),
        "Petit Jeu Indé",
        &deck_folder,
        &list,
        &deck.scan_now(),
    )
    .unwrap();
    deck.state()
        .set_setting("sync.choices", &serde_json::to_string(&[key.to_string()]).unwrap())
        .unwrap();

    deck.state().note_played_here(&key).unwrap();
    let done = deck.choose_part(&key.to_string(), false).await.unwrap();
    assert_eq!(done.message, text::CHOICE_BOTH_KEPT);
    assert_eq!(
        fs::read(deck_folder.join("slot1.sav")).unwrap(),
        b"reste d'une ancienne installation",
        "rien d'écrasé"
    );
    assert!(deck.state().set_aside(&key).unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_launch_options_state_reads_without_blocking() {
    let fixture = Fixture::new();
    let agent = Agent::new(
        fixture.config(),
        Arc::new(Recorder::default()) as Arc<dyn Events>,
        Handle::current(),
    )
    .unwrap();
    agent.games(true).await;
    // Un fil à part : un verrou repris par lui-même ferait échouer le test au lieu de le bloquer.
    let reader = Arc::clone(&agent);
    let (sent, received) = std::sync::mpsc::channel();
    std::thread::spawn(move || drop(sent.send(reader.launch_options_view())));
    let view = received
        .recv_timeout(Duration::from_secs(10))
        .expect("lecture de l'état de l'option de lancement bloquée");
    assert!(!view.enabled, "coupé par défaut");
    assert!(view.offer && !view.sandboxed);
    assert!(!view.launcher_missing, "rien à installer tant que le réglage est coupé");
    assert_eq!((view.waiting, view.active), (0, 0));
}

const LAUNCH_CONFIG: &str = "\"UserLocalConfigStore\"\n{\n\t\"Software\"\n\t{\n\t\t\"Valve\"\n\t\t{\n\t\t\t\"Steam\"\n\
                             \t\t\t{\n\t\t\t\t\"apps\"\n\t\t\t\t{\n\t\t\t\t\t\"504230\"\n\t\t\t\t\t{\n\
                             \t\t\t\t\t\t\"LaunchOptions\"\t\t\"-novid\"\n\t\t\t\t\t}\n\t\t\t\t}\n\t\t\t}\n\t\t}\n\t}\n}\n";

/// Steam fermé et ouvert sont simulés : la liste des processus de la machine n'est pas lue.
async fn launch_agent(fixture: &Fixture) -> (Arc<Agent>, PathBuf) {
    let config = fixture.steam.join("userdata/12345/config/localconfig.vdf");
    write_old(&config, LAUNCH_CONFIG.as_bytes());
    let recorder = Arc::new(Recorder::default()) as Arc<dyn Events>;
    let agent = Agent::new(fixture.config(), recorder, Handle::current()).unwrap();
    steam(&agent, false);
    agent.games(true).await;
    (agent, config)
}

fn steam(agent: &Arc<Agent>, open: bool) {
    let probe: fn() -> bool = if open { || true } else { || false };
    agent.lock().launch.steam_open = launch_options::SteamOpen(probe);
}

#[tokio::test(flavor = "multi_thread")]
async fn switching_the_launch_option_off_gives_steam_back_as_it_was() {
    let fixture = Fixture::new();
    let (agent, config) = launch_agent(&fixture).await;
    let read = || fs::read_to_string(&config).unwrap();
    agent.set_auto_options(true).await.unwrap();
    assert!(read().contains("savesync-run"));
    let view = agent.launch_options_view();
    assert!(view.enabled && !view.offer && !view.removing && !view.launcher_missing);
    assert_eq!((view.waiting, view.active), (0, 1));

    steam(&agent, true);
    agent.set_auto_options(false).await.unwrap();
    assert!(read().contains("savesync-run"), "Steam est ouvert");
    let view = agent.launch_options_view();
    assert!(view.removing && !view.enabled && !view.offer);
    steam(&agent, false);
    agent.finish_removal().await;
    assert_eq!(read(), LAUNCH_CONFIG);
    assert!(!agent.launch_options_view().removing);

    agent.set_auto_options(true).await.unwrap();
    steam(&agent, true);
    let refused = agent.remove_launch_options().await;
    assert_eq!(refused, Err(text::LAUNCH_STEAM_OPEN.to_owned()));
    assert!(agent.state().auto_options().unwrap(), "rien n'a changé");
    steam(&agent, false);
    assert_eq!(agent.remove_launch_options().await, Ok(1));
    assert_eq!(read(), LAUNCH_CONFIG);
    assert_eq!(agent.state().auto_options_choice().unwrap(), Some(false));

    // Désinstallation abandonnée après le retrait, app restée ouverte.
    agent.state().set_options_paused(true).unwrap();
    assert!(agent.apply_launch_options().await.is_none());
    agent.set_auto_options(true).await.unwrap();
    assert!(read().contains("savesync-run"), "recocher lève la pause");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_steam_file_that_cannot_be_changed_is_shown() {
    let fixture = Fixture::new();
    let (agent, config) = launch_agent(&fixture).await;
    let mut bytes = LAUNCH_CONFIG.as_bytes().to_vec();
    bytes.extend_from_slice(b"// Jos\xc3\n");
    fs::write(&config, &bytes).unwrap();
    agent.set_auto_options(true).await.unwrap();
    assert!(agent.launch_options_view().unreadable);
    let games = agent.games(false).await;
    let game = games.iter().find(|g| g.key.to_string() == CELESTE).unwrap();
    assert_eq!(
        agent.launch_state(game),
        savesync_agent::launch_options::LaunchState::Unreadable
    );
    assert_eq!(fs::read(&config).unwrap(), bytes);
}

#[tokio::test(flavor = "multi_thread")]
async fn game_mode_only_confirms_what_was_proposed() {
    let fixture = Fixture::new();
    let (agent, config) = launch_agent(&fixture).await;
    let current = |options: &str| {
        vec![launch_options::CurrentOption {
            appid: 504_230,
            options: options.to_owned(),
        }]
    };
    assert!(agent.deck_decide(current("-novid")).await.unwrap().is_empty(), "coupé");
    let plan = agent.deck_plan().await;
    assert!(!plan.enabled && !plan.removing);

    steam(&agent, true);
    agent.set_auto_options(true).await.unwrap();
    assert_eq!(fs::read_to_string(&config).unwrap(), LAUNCH_CONFIG);
    let mut planned = agent.deck_decide(current("-novid")).await.unwrap();
    assert_eq!(planned.len(), 1);
    let ours = planned[0].options.clone();
    assert!(ours.ends_with(" %command% -novid"), "{ours}");
    let forged = launch_options::PlannedOption {
        appid: 10,
        original: "rm -rf ~".into(),
        options: "rm -rf ~".into(),
    };
    planned[0].original = "autre chose".into();
    planned.push(forged);
    agent.deck_applied(planned).unwrap();
    let rows = agent.state().launch_options().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].appid, rows[0].original.as_str()), (504_230, "-novid"));

    agent.set_auto_options(false).await.unwrap();
    let plan = agent.deck_plan().await;
    assert!(plan.removing && plan.appids.contains(&504_230));
    let planned = agent.deck_decide(current(&ours)).await.unwrap();
    assert_eq!(planned[0].options, "-novid");
    agent.deck_applied(planned).unwrap();
    assert!(agent.state().launch_options().unwrap().is_empty());
    agent.finish_removal().await;
    assert!(!agent.launch_options_view().removing);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_game_prevents_restarting_steam() {
    let fixture = Fixture::new();
    let (agent, _) = launch_agent(&fixture).await;
    agent.state().set_auto_options(true).unwrap();
    let applied = agent.activate_launch_options_now().await.unwrap();
    assert_eq!(applied.written, 1, "Steam fermé : rien à fermer ni à relancer");

    let mut config = fixture.config();
    config.probe = || Box::new(BusyProbe);
    let busy = Agent::new(config, Arc::new(Recorder::default()), Handle::current()).unwrap();
    busy.games(true).await;
    let refused = busy.activate_launch_options_now().await;
    assert_eq!(refused, Err(text::LAUNCH_GAME_OPEN.to_owned()));
}

struct BusyProbe;

impl GameProbe for BusyProbe {
    fn running(&mut self) -> std::io::Result<BTreeSet<u32>> {
        Ok(BTreeSet::from([504_230]))
    }
}

const UNKNOWN: &str = "steam:700009";

/// Un jeu installé que le manifeste ne connaît pas.
fn unknown_game(fixture: &Fixture) -> PathBuf {
    let acf = "\"AppState\"\n{\n\t\"appid\"\t\t\"700009\"\n\t\"name\"\t\t\"Sans Règle\"\n\t\"installdir\"\t\t\
               \"Sans Regle\"\n\t\"StateFlags\"\t\t\"4\"\n}\n";
    write_old(&fixture.steam.join("steamapps/appmanifest_700009.acf"), acf.as_bytes());
    fs::create_dir_all(fixture.steam.join("steamapps/common/Sans Regle")).unwrap();
    fixture.home.join(".local/share/Petit Studio/Sans Regle")
}

#[tokio::test(flavor = "multi_thread")]
async fn a_game_without_saves_gets_its_folder_and_loses_it_without_losing_versions() {
    let fixture = Fixture::new();
    let folder = unknown_game(&fixture);
    write_old(&folder.join("a.sav"), b"partie 1");
    let server = start_server(&fixture.root.path().join("server"), None).await;
    let (agent, events) = linked_agent(&fixture, &server, "PC Salon").await;
    agent.first_run().await.unwrap();
    agent.backup_all().await.unwrap();
    agent.finish_first_run().unwrap();

    let dashboard = agent.dashboard().await;
    let row = dashboard.untracked.iter().find(|r| r.key == UNKNOWN).unwrap();
    assert!(row.can_choose);
    let detail = agent.game_detail(UNKNOWN).await.unwrap();
    assert!(detail.untracked.is_some() && detail.can_choose);

    let text = folder.display().to_string();
    let preview = agent.check_folder(UNKNOWN, &text).await.unwrap();
    assert_eq!((preview.files, preview.size, preview.on_server), (1, 8, false));
    assert_eq!(preview.names, ["a.sav"]);
    assert!(preview.newest_ms.is_some_and(|ms| ms > 0) && !preview.replaces);
    let refused = agent
        .check_folder(UNKNOWN, &fixture.home.display().to_string())
        .await
        .unwrap_err();
    assert!(refused.starts_with("Ce dossier ne convient pas"), "{refused}");
    let used = fixture.save().parent().unwrap().display().to_string();
    let refused = agent.choose_folder(UNKNOWN, &used, None).await.unwrap_err();
    assert_eq!(refused, "Ce dossier est déjà sauvegardé pour « Celeste ».");

    let done = agent.choose_folder(UNKNOWN, &text, None).await.unwrap();
    assert_eq!(done.message, text::folder_saved("Sans Règle"));
    let detail = agent.game_detail(UNKNOWN).await.unwrap();
    assert_eq!((detail.version_count, detail.untracked), (Some(1), None));
    assert_eq!(detail.chosen.len(), 1);
    assert_eq!(Path::new(&detail.chosen[0].path), folder);
    assert!(!detail.added_by_hand);
    assert!(agent.dashboard().await.games.iter().any(|r| r.key == UNKNOWN));

    let second = fixture.home.join(".config/Petit Studio");
    fs::create_dir_all(&second).unwrap();
    let done = agent
        .choose_folder(UNKNOWN, &second.display().to_string(), None)
        .await
        .unwrap();
    assert_eq!(done.message, text::folder_empty("Sans Règle"));
    let detail = agent.game_detail(UNKNOWN).await.unwrap();
    let added = detail.chosen.iter().find(|c| Path::new(&c.path) == second).unwrap();
    agent.withdraw_folder(UNKNOWN, &added.pattern).await.unwrap();

    let first = detail.chosen.iter().find(|c| Path::new(&c.path) == folder).unwrap();
    assert!(!first.kept);
    let pattern = first.pattern.clone();
    let done = agent.withdraw_folder(UNKNOWN, &pattern).await.unwrap();
    assert_eq!(done.message, text::FOLDER_WITHDRAWN);
    assert_eq!(
        agent.withdraw_folder(UNKNOWN, &pattern).await.unwrap_err(),
        text::FOLDER_GONE
    );
    for _ in 0..3 {
        agent.scan_now();
        agent.rescan().await;
    }
    let dashboard = agent.dashboard().await;
    assert!(dashboard.untracked.iter().any(|r| r.key == UNKNOWN && r.can_choose));
    let detail = agent.game_detail(UNKNOWN).await.unwrap();
    assert_eq!(detail.version_count, Some(1), "les versions restent");
    assert!(folder.join("a.sav").exists());
    let notes = events.notes.lock().unwrap().clone();
    assert!(notes.iter().all(|n| !n.contains("ne trouve plus")), "{notes:?}");
}

/// Une partie de dix minutes, finie il y a cinq minutes, qui a écrit ces fichiers.
async fn play(agent: &Agent, written: &[PathBuf]) {
    let now = SystemTime::now();
    let ago = |minutes: u64| now - Duration::from_secs(minutes * 60);
    for path in written {
        write_old(path, b"partie");
        let file = fs::File::options().write(true).open(path).unwrap();
        file.set_modified(ago(8)).unwrap();
    }
    let games = agent.games(true).await;
    let game = games.iter().find(|g| g.key.to_string() == UNKNOWN).unwrap();
    let (state, host) = (agent.state(), &agent.host);
    let walked = observed::walk(state, host, game, ago(15), ago(5), ago(5), Default::default());
    observed::record_part(state, &game.key, walked, ago(5)).unwrap();
    let announced = observed::second_look(state, host, &games, &|_| false, now).unwrap();
    assert_eq!(announced.len(), 1);
    agent.rescan().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn folders_changed_during_a_part_are_offered_then_leave_the_list_once_one_is_chosen() {
    let fixture = Fixture::new();
    unknown_game(&fixture);
    let server = start_server(&fixture.root.path().join("server"), None).await;
    let (agent, _) = linked_agent(&fixture, &server, "PC Salon").await;
    agent.first_run().await.unwrap();
    agent.finish_first_run().unwrap();
    let before = agent.suggested_folders(UNKNOWN).await.unwrap();
    assert!(before.folders.is_empty() && before.watched && before.from_steam && !before.found_nothing);
    assert!(
        !agent.suggested_folders(CELESTE).await.unwrap().watched,
        "déjà sauvegardé"
    );

    let data = fixture.home.join(".local/share");
    play(
        &agent,
        &[data.join("Petit Studio/Carnet/a.sav"), data.join("Moteur/etat.dat")],
    )
    .await;
    let dashboard = agent.dashboard().await;
    let row = &dashboard.untracked[0];
    assert_eq!((row.key.as_str(), row.suggested), (UNKNOWN, true));
    assert_eq!(row.reason, text::REASON_SUGGESTED);
    let detail = agent.game_detail(UNKNOWN).await.unwrap();
    assert!(detail.suggested);
    assert_eq!(detail.untracked.as_deref(), Some(text::REASON_SUGGESTED));

    let found = agent.suggested_folders(UNKNOWN).await.unwrap().folders;
    let mut shorts: Vec<String> = found.iter().map(|f| f.short.replace('\\', "/")).collect();
    shorts.sort();
    assert_eq!(shorts, ["Moteur", "Petit Studio/Carnet"]);
    let wanted = found.iter().find(|f| f.short.ends_with("Carnet")).unwrap();
    let preview = agent.check_folder(UNKNOWN, &wanted.folder).await.unwrap();
    assert_eq!((preview.files, preview.names), (1, vec!["a.sav".to_owned()]));

    agent.choose_folder(UNKNOWN, &wanted.folder, None).await.unwrap();
    assert!(agent.suggested_folders(UNKNOWN).await.unwrap().folders.is_empty());
    let dashboard = agent.dashboard().await;
    let row = dashboard.games.iter().find(|r| r.key == UNKNOWN).unwrap();
    assert_eq!((row.state, row.message.as_deref()), (RowState::Ok, None));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_named_after_the_game_is_offered_but_never_saved_alone() {
    let fixture = Fixture::new();
    let folder = unknown_game(&fixture);
    let server = start_server(&fixture.root.path().join("server"), None).await;
    let (agent, _) = linked_agent(&fixture, &server, "PC Salon").await;
    agent.first_run().await.unwrap();
    agent.finish_first_run().unwrap();

    play(&agent, &[folder.join("a.sav")]).await;
    agent.backup_all().await.unwrap();
    let detail = agent.game_detail(UNKNOWN).await.unwrap();
    assert!(detail.suggested && detail.to_confirm.is_empty() && detail.locations.is_empty());
    assert_eq!(detail.version_count, None, "rien n'est envoyé sans un choix");
    assert_eq!(agent.suggested_folders(UNKNOWN).await.unwrap().folders.len(), 1);
}

/// Deviné d'après les noms que Unity laisse dans le dossier du jeu.
fn guessed_game(fixture: &Fixture) -> PathBuf {
    unknown_game(fixture);
    let info = fixture.steam.join("steamapps/common/Sans Regle/jeu_Data/app.info");
    write_old(&info, b"Petit Studio\nPetit Jeu");
    let save = fixture.home.join(".config/unity3d/Petit Studio/Petit Jeu/slot1.sav");
    write_old(&save, b"partie");
    save
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_place_stops_alone_and_another_folder_can_be_chosen() {
    let fixture = Fixture::new();
    let save = guessed_game(&fixture);
    let other = save.with_file_name("private.dat");
    write_old(&other, b"autre");
    let server = start_server(&fixture.root.path().join("server"), None).await;
    let (agent, events) = linked_agent(&fixture, &server, "PC Salon").await;
    agent.first_run().await.unwrap();
    agent.backup_all().await.unwrap();
    agent.finish_first_run().unwrap();
    let detail = agent.game_detail(UNKNOWN).await.unwrap();
    assert_eq!((detail.version_count, detail.untracked.as_deref()), (Some(1), None));
    assert!(
        detail
            .to_confirm
            .iter()
            .all(|p| p.found_here && p.device_name.is_none())
    );
    let place = |ext: &str| detail.to_confirm.iter().find(|p| p.path.ends_with(ext)).unwrap();
    let (sav, dat) = (place("*.sav").pattern.clone(), place("*.dat").pattern.clone());

    let done = agent.refuse_place(UNKNOWN, &dat).await.unwrap();
    assert_eq!(done.message, text::PLACE_REFUSED);
    assert_eq!(agent.refuse_place(UNKNOWN, &dat).await.unwrap_err(), text::PLACE_GONE);
    let detail = agent.game_detail(UNKNOWN).await.unwrap();
    assert_eq!(detail.locations.len(), 1, "{:?}", detail.locations);
    assert!(detail.resumed.is_empty(), "{:?}", detail.resumed);
    assert_eq!(detail.to_confirm[0].pattern, sav, "l'autre carte reste");

    agent.refuse_place(UNKNOWN, &sav).await.unwrap();
    write_old(&save, b"partie suivante");
    for _ in 0..3 {
        agent.scan_now();
        agent.rescan().await;
        agent.backup_all().await.unwrap();
    }
    let dashboard = agent.dashboard().await;
    let row = dashboard.untracked.iter().find(|r| r.key == UNKNOWN).unwrap();
    assert!(row.can_choose && !row.suggested);
    let detail = agent.game_detail(UNKNOWN).await.unwrap();
    assert!(detail.to_confirm.is_empty() && detail.locations.is_empty());
    assert_eq!(
        detail.version_count,
        Some(1),
        "la version envoyée reste, aucune ne suit"
    );
    assert_eq!(fs::read(&save).unwrap(), b"partie suivante");
    let notes = events.notes.lock().unwrap().clone();
    assert!(notes.iter().all(|n| !n.contains("ne trouve plus")), "{notes:?}");

    let good = fixture.home.join(".local/share/Bon Dossier");
    write_old(&good.join("a.sav"), b"la bonne partie");
    agent
        .choose_folder(UNKNOWN, &good.display().to_string(), None)
        .await
        .unwrap();
    let detail = agent.game_detail(UNKNOWN).await.unwrap();
    assert_eq!((detail.version_count, detail.untracked.as_deref()), (Some(2), None));
    assert_eq!(detail.locations.len(), 1, "{:?}", detail.locations);
    assert!(agent.dashboard().await.games.iter().any(|r| r.key == UNKNOWN));
}

#[tokio::test(flavor = "multi_thread")]
async fn another_folder_only_replaces_the_place_it_was_asked_from() {
    let good = |fixture: &Fixture| {
        let folder = fixture.home.join(".local/share/Bon Dossier");
        write_old(&folder.join("a.sav"), b"la bonne partie");
        folder.display().to_string()
    };
    for replaces in [false, true] {
        let fixture = Fixture::new();
        let save = guessed_game(&fixture);
        write_old(&save.with_file_name("private.dat"), b"autre");
        let agent = Agent::new(
            fixture.config(),
            Arc::new(Recorder::default()) as Arc<dyn Events>,
            Handle::current(),
        )
        .unwrap();
        let places = agent.game_detail(UNKNOWN).await.unwrap().to_confirm;
        assert_eq!(places.len(), 2, "{places:?}");
        let dat = places.iter().find(|p| p.path.ends_with("*.dat")).unwrap();
        let replaced = replaces.then_some(dat.pattern.as_str());
        agent.choose_folder(UNKNOWN, &good(&fixture), replaced).await.unwrap();
        let detail = agent.game_detail(UNKNOWN).await.unwrap();
        let kept = detail.locations.iter().any(|l| l.path.ends_with("private.dat"));
        assert_eq!(kept, !replaces, "{:?}", detail.locations);
        for name in ["slot1.sav", "a.sav"] {
            assert!(detail.locations.iter().any(|l| l.path.ends_with(name)), "{name}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_place_known_later_by_the_manifest_is_announced() {
    let fixture = Fixture::new();
    guessed_game(&fixture);
    let agent = Agent::new(
        fixture.config(),
        Arc::new(Recorder::default()) as Arc<dyn Events>,
        Handle::current(),
    )
    .unwrap();
    let place = agent.game_detail(UNKNOWN).await.unwrap().to_confirm.remove(0);
    agent.refuse_place(UNKNOWN, &place.pattern).await.unwrap();
    let detail = agent.game_detail(UNKNOWN).await.unwrap();
    assert!(detail.locations.is_empty() && detail.resumed.is_empty());

    let yaml = "Sans Règle:\n  files:\n    \"<xdgConfig>/unity3d/Petit Studio/Petit Jeu\":\n      tags:\n        - save\n  \
                steam:\n    id: 700009\n";
    let manifest = Manifest::from_yaml(yaml.as_bytes()).unwrap().manifest;
    *agent.manifest.write().unwrap() = Some(Arc::new(manifest));
    agent.rescan().await;
    let detail = agent.game_detail(UNKNOWN).await.unwrap();
    assert_eq!(detail.locations.len(), 1, "{:?}", detail.locations);
    assert_eq!(detail.resumed, [place.path]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refusal_waits_for_the_backup_in_progress() {
    let fixture = Fixture::new();
    guessed_game(&fixture);
    let agent = Agent::new(
        fixture.config(),
        Arc::new(Recorder::default()) as Arc<dyn Events>,
        Handle::current(),
    )
    .unwrap();
    let pattern = agent.game_detail(UNKNOWN).await.unwrap().to_confirm[0].pattern.clone();
    let key: GameKey = UNKNOWN.parse().unwrap();
    let lock = agent.state().try_lock_game(&key).unwrap().unwrap();
    let asked = {
        let (agent, pattern) = (Arc::clone(&agent), pattern.clone());
        tokio::spawn(async move { agent.refuse_place(UNKNOWN, &pattern).await })
    };
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(!asked.is_finished());
    drop(lock);
    assert_eq!(asked.await.unwrap().unwrap().message, text::PLACE_REFUSED);
}

#[tokio::test(flavor = "multi_thread")]
async fn withdrawing_a_folder_that_savesync_knows_says_it_is_still_saved() {
    let fixture = Fixture::new();
    let agent = Agent::new(
        fixture.config(),
        Arc::new(Recorder::default()) as Arc<dyn Events>,
        Handle::current(),
    )
    .unwrap();
    let known = fixture.save().parent().unwrap().to_path_buf();
    let refused = agent.choose_folder(CELESTE, &known.display().to_string(), None).await;
    assert_eq!(refused.unwrap_err(), "Ce dossier est déjà sauvegardé pour ce jeu.");

    let around = known.parent().unwrap().display().to_string();
    agent.choose_folder(CELESTE, &around, None).await.unwrap();
    let detail = agent.game_detail(CELESTE).await.unwrap();
    assert!(detail.chosen[0].kept, "l'avertissement précède la confirmation");
    let done = agent.withdraw_folder(CELESTE, &detail.chosen[0].pattern).await.unwrap();
    assert_eq!(done.message, text::FOLDER_STILL_SAVED);
    let detail = agent.game_detail(CELESTE).await.unwrap();
    assert!(detail.chosen.is_empty() && !detail.locations.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_folder_picker_starts_in_the_proton_folder_of_the_game() {
    let fixture = Fixture::new();
    unknown_game(&fixture);
    let agent = Agent::new(
        fixture.config(),
        Arc::new(Recorder::default()) as Arc<dyn Events>,
        Handle::current(),
    )
    .unwrap();
    assert_eq!(agent.folder_start(Some(UNKNOWN)).await, agent.home(), "jamais lancé");
    let pfx = fixture.steam.join("steamapps/compatdata/700009/pfx");
    for registry in ["system.reg", "user.reg"] {
        write_old(&pfx.join(registry), b"WINE REGISTRY Version 2\n");
    }
    let user = pfx.join("drive_c/users/steamuser");
    fs::create_dir_all(&user).unwrap();
    agent.rescan().await;
    let start = agent.folder_start(Some(UNKNOWN)).await;
    assert_eq!(start.canonicalize().unwrap(), user.canonicalize().unwrap());
    for key in [None, Some("steam:1"), Some("pas une clé")] {
        assert_eq!(agent.folder_start(key).await, agent.home());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chosen_folder_receives_the_part_of_the_server_or_keeps_both() {
    let pc_fixture = Fixture::new();
    let server = start_server(&pc_fixture.root.path().join("server"), None).await;
    let start = async |fixture: &Fixture, name: &str| {
        let (agent, _) = linked_agent(fixture, &server, name).await;
        agent.first_run().await.unwrap();
        agent.backup_all().await.unwrap();
        agent.finish_first_run().unwrap();
        agent
    };
    let folder = unknown_game(&pc_fixture);
    write_old(&folder.join("a.sav"), b"partie du PC");
    let pc = start(&pc_fixture, "PC Salon").await;
    pc.choose_folder(UNKNOWN, &folder.display().to_string(), None)
        .await
        .unwrap();

    let empty_fixture = Fixture::new();
    let folder = unknown_game(&empty_fixture);
    fs::create_dir_all(&folder).unwrap();
    let empty = start(&empty_fixture, "Portable").await;
    let text = folder.display().to_string();
    let preview = empty.check_folder(UNKNOWN, &text).await.unwrap();
    assert_eq!((preview.files, preview.on_server), (0, true));
    let done = empty.choose_folder(UNKNOWN, &text, None).await.unwrap();
    assert_eq!(done.message, text::associated_restored("Sans Règle"));
    assert_eq!(fs::read(folder.join("a.sav")).unwrap(), b"partie du PC");

    let other_fixture = Fixture::new();
    let folder = unknown_game(&other_fixture);
    write_old(&folder.join("a.sav"), b"une autre partie");
    let other = start(&other_fixture, "Steam Deck").await;
    let done = other
        .choose_folder(UNKNOWN, &folder.display().to_string(), None)
        .await
        .unwrap();
    assert_eq!(done.message, text::associated_both("Sans Règle"));
    assert_eq!(fs::read(folder.join("a.sav")).unwrap(), b"une autre partie");
    let detail = other.game_detail(UNKNOWN).await.unwrap();
    assert_eq!(detail.state, RowState::Review);
    assert_eq!(detail.version_count, Some(2));
}
