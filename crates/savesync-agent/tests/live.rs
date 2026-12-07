use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use savesync_agent::detect::install_fingerprint;
use savesync_agent::engine::watch::{self, SyncSetup, Watch, WatchConfig, WatchEvent};
use savesync_agent::sync::SyncOutcome;
use savesync_agent::sync::live::LiveConfig;
use savesync_core::SnapshotReason;
use savesync_core::api::{ErrorCode, ServerEvent};
use tokio::sync::{mpsc, oneshot};

mod common;

use common::{ADMIN_KEY, SteamTree, find, idle, link, manifest, sent, start_server, stop, write_old};

const CELESTE: &str = "steam:504230";

fn saves(tree: &SteamTree) -> PathBuf {
    tree.home.join(".local/share/Celeste/Saves")
}

async fn eventually(what: &str, limit: Duration, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < limit, "{what} : délai dépassé");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn content(path: &Path) -> Vec<u8> {
    fs::read(path).unwrap_or_default()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_device_retrieves_at_once_when_the_server_says_so() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = link(&server, "PC Salon").await;
    let pc_tree = SteamTree::new(&pc.dir.path().join("home"));
    pc_tree.game(504230, "Celeste");
    write_old(&saves(&pc_tree).join("0.celeste"), b"chapitre 1");
    let games = pc_tree.scan(&manifest());
    sent(
        pc.engine
            .backup(find(&games, CELESTE), SnapshotReason::Manual)
            .await
            .unwrap(),
    );

    let deck = link(&server, "Steam Deck").await;
    let deck_tree = Arc::new(SteamTree::new(&deck.dir.path().join("home")));
    deck_tree.game(504230, "Celeste");
    let scan_tree = Arc::clone(&deck_tree);
    let print_tree = Arc::clone(&deck_tree);
    let setup = Watch {
        probe: idle(),
        scan: Arc::new(move || scan_tree.scan(&manifest())),
        config: WatchConfig {
            poll: Duration::from_millis(100),
            check: Duration::from_secs(3600),
            ..WatchConfig::default()
        },
        sync: Some(SyncSetup {
            host: deck_tree.host(),
            probe: idle,
            fingerprint: Arc::new(move || {
                install_fingerprint(&print_tree.host(), Some(std::slice::from_ref(&print_tree.root)))
            }),
            live: Some(LiveConfig {
                first_delay: Duration::from_millis(100),
                check_gap: Duration::from_millis(200),
                ..LiveConfig::default()
            }),
        }),
    };
    let (events, mut received) = mpsc::unbounded_channel();
    let (halt, halted) = oneshot::channel::<()>();
    let engine = deck.engine;
    let watcher = tokio::spawn(async move {
        let stop = async move {
            let _ = halted.await;
        };
        watch::run(&engine, setup, |event| drop(events.send(event)), stop).await;
    });

    let deck_save = saves(&deck_tree).join("0.celeste");
    eventually("première récupération", Duration::from_secs(20), || {
        content(&deck_save) == b"chapitre 1"
    })
    .await;
    let state = server.state.clone();
    eventually("flux d'événements ouvert", Duration::from_secs(10), || {
        state.events.clients() == 1
    })
    .await;

    write_old(&saves(&pc_tree).join("0.celeste"), b"chapitre 2");
    let games = pc_tree.scan(&manifest());
    sent(
        pc.engine
            .backup(find(&games, CELESTE), SnapshotReason::Auto)
            .await
            .unwrap(),
    );
    let sent_at = Instant::now();
    eventually("récupération sur événement", Duration::from_secs(10), || {
        content(&deck_save) == b"chapitre 2"
    })
    .await;
    assert!(
        sent_at.elapsed() < Duration::from_secs(10),
        "bien avant la vérification périodique (1 h)"
    );
    let mut retrieved = 0;
    let mut live = Vec::new();
    while retrieved < 2 {
        let event = tokio::time::timeout(Duration::from_secs(10), received.recv())
            .await
            .expect("compte rendu des récupérations")
            .unwrap();
        if let WatchEvent::Live(open) = event {
            live.push(open);
        }
        if let WatchEvent::Checked(report) = event {
            retrieved += report
                .outcomes
                .iter()
                .filter(|(_, _, result)| matches!(result, Ok(SyncOutcome::Retrieved(_))))
                .count();
        }
    }

    let devices: serde_json::Value = pc
        .engine
        .client()
        .http()
        .get(format!("{}/api/v1/devices", pc.engine.client().base_url()))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let deck_id = devices["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["name"] == "Steam Deck")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let revoked = pc
        .engine
        .client()
        .http()
        .delete(format!("{}/api/v1/devices/{deck_id}", pc.engine.client().base_url()))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert!(revoked.status().is_success());
    assert_eq!(live, [true], "l'agent apprend que le flux est ouvert");
    let start = Instant::now();
    let unauthorized = loop {
        let event = tokio::time::timeout(Duration::from_secs(10), received.recv())
            .await
            .expect("vérification après le retrait")
            .unwrap();
        if let WatchEvent::Live(open) = event {
            live.push(open);
        }
        if let WatchEvent::Checked(report) = event
            && let Some(error) = report.error
        {
            break error;
        }
    };
    assert_eq!(unauthorized.code(), Some(ErrorCode::Unauthorized));
    assert!(unauthorized.needs_user(), "401 : appareil retiré");
    assert!(start.elapsed() < Duration::from_secs(10));
    eventually("écoute arrêtée", Duration::from_secs(5), || {
        state.events.clients() == 0
    })
    .await;
    while live.last() != Some(&false) {
        let event = tokio::time::timeout(Duration::from_secs(10), received.recv())
            .await
            .expect("fermeture du flux signalée")
            .unwrap();
        if let WatchEvent::Live(open) = event {
            live.push(open);
        }
    }

    let _ = halt.send(());
    watcher.await.unwrap();
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_burst_of_server_events_triggers_a_single_check() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let deck = link(&server, "Steam Deck").await;
    let tree = Arc::new(SteamTree::new(&deck.dir.path().join("home")));
    let (scan_tree, print_tree) = (Arc::clone(&tree), Arc::clone(&tree));
    let setup = Watch {
        probe: idle(),
        scan: Arc::new(move || scan_tree.scan(&manifest())),
        config: WatchConfig {
            poll: Duration::from_millis(50),
            check: Duration::from_secs(3600),
            ..WatchConfig::default()
        },
        sync: Some(SyncSetup {
            host: tree.host(),
            probe: idle,
            fingerprint: Arc::new(move || {
                install_fingerprint(&print_tree.host(), Some(std::slice::from_ref(&print_tree.root)))
            }),
            live: Some(LiveConfig {
                first_delay: Duration::from_millis(100),
                check_gap: Duration::from_secs(2),
                ..LiveConfig::default()
            }),
        }),
    };
    let (events, mut received) = mpsc::unbounded_channel();
    let (halt, halted) = oneshot::channel::<()>();
    let engine = deck.engine;
    let watcher = tokio::spawn(async move {
        let stop = async move {
            let _ = halted.await;
        };
        watch::run(&engine, setup, |event| drop(events.send(event)), stop).await;
    });
    let state = server.state.clone();
    eventually("flux d'événements ouvert", Duration::from_secs(10), || {
        state.events.clients() == 1
    })
    .await;
    tokio::time::sleep(Duration::from_secs(3)).await;
    while received.try_recv().is_ok() {}

    for _ in 0..20 {
        state.events.publish(ServerEvent::GamesChanged);
    }
    let window = Instant::now() + Duration::from_millis(1500);
    let mut checks = 0;
    while let Ok(Some(event)) = tokio::time::timeout_at(window.into(), received.recv()).await {
        if matches!(event, WatchEvent::Checked(_)) {
            checks += 1;
        }
    }
    assert_eq!(checks, 1, "une seule vérification pour la rafale");

    let _ = halt.send(());
    watcher.await.unwrap();
    stop(server).await;
}
