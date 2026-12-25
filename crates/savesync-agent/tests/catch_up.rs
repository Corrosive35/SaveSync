use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use savesync_agent::detect::install_fingerprint;
use savesync_agent::engine::watch::{self, SyncSetup, Watch, WatchConfig};
use savesync_agent::sync::{Checker, Syncer};
use savesync_core::SnapshotReason;

mod common;
use common::{Linked, SteamTree, find, idle, link, manifest, sent, start_server, stop, versions, write_old};

const CELESTE: &str = "steam:504230";

fn saves(tree: &SteamTree) -> PathBuf {
    tree.home.join(".local/share/Celeste/Saves/0.celeste")
}

async fn backup(linked: &Linked, tree: &SteamTree) {
    let games = tree.scan(&manifest());
    sent(
        linked
            .engine
            .backup(find(&games, CELESTE), SnapshotReason::Auto)
            .await
            .unwrap(),
    );
}

async fn watch_for(linked: &Linked, tree: &Arc<SteamTree>, time: Duration) {
    let (scan_tree, print_tree) = (Arc::clone(tree), Arc::clone(tree));
    let setup = Watch {
        probe: idle(),
        scan: Arc::new(move || scan_tree.scan(&manifest())),
        config: WatchConfig {
            poll: Duration::from_millis(100),
            catch_up: Duration::from_secs(1),
            check: Duration::from_secs(1),
            ..WatchConfig::default()
        },
        sync: Some(SyncSetup {
            host: tree.host(),
            probe: idle,
            fingerprint: Arc::new(move || {
                install_fingerprint(&print_tree.host(), Some(std::slice::from_ref(&print_tree.root)))
            }),
            live: None,
        }),
    };
    watch::run(&linked.engine, setup, |_| {}, tokio::time::sleep(time)).await;
}

/// PC et Deck partent de la même version ; le Deck l'a récupérée.
async fn devices(
    root: &std::path::Path,
) -> (
    savesync_server::RunningServer,
    Linked,
    SteamTree,
    Linked,
    Arc<SteamTree>,
) {
    let server = start_server(&root.join("data"), None).await;
    let pc = link(&server, "PC Salon").await;
    let pc_tree = SteamTree::new(&pc.dir.path().join("home"));
    pc_tree.game(504230, "Celeste");
    write_old(&saves(&pc_tree), b"chapitre 1");
    backup(&pc, &pc_tree).await;
    let deck = link(&server, "Steam Deck").await;
    let deck_tree = SteamTree::new(&deck.dir.path().join("home"));
    deck_tree.game(504230, "Celeste");
    let manifest = manifest();
    let syncer = Syncer::new(&deck.engine, deck_tree.host(), idle());
    Checker::new()
        .check(
            &syncer,
            None,
            || async { Some(deck_tree.scan(&manifest)) },
            |_| false,
            |_| {},
        )
        .await;
    assert_eq!(fs::read(saves(&deck_tree)).unwrap(), b"chapitre 1");
    (server, pc, pc_tree, deck, Arc::new(deck_tree))
}

/// Fin de partie jamais vue (app fermée, jeu hors Steam) pendant que le PC avançait : les deux parties sont gardées,
/// une seule fois.
#[tokio::test(flavor = "multi_thread")]
async fn a_part_played_unseen_reaches_the_server_once_when_the_head_moved() {
    let root = tempfile::tempdir().unwrap();
    let (server, pc, pc_tree, deck, deck_tree) = devices(root.path()).await;
    write_old(&saves(&pc_tree), b"partie du PC");
    backup(&pc, &pc_tree).await;
    write_old(&saves(&deck_tree), b"partie du Deck, jamais envoyee");

    watch_for(&deck, &deck_tree, Duration::from_secs(8)).await;
    let all = versions(&deck, CELESTE).await;
    stop(server).await;
    assert_eq!(
        all.len(),
        3,
        "{:?}",
        all.iter().map(|v| (v.seq, v.reason)).collect::<Vec<_>>()
    );
    assert_eq!(all[0].reason, SnapshotReason::Conflict);
    assert_eq!(fs::read(saves(&deck_tree)).unwrap(), b"partie du Deck, jamais envoyee");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_part_played_unseen_is_queued_while_the_server_is_away() {
    let root = tempfile::tempdir().unwrap();
    let (server, _pc, _pc_tree, deck, deck_tree) = devices(root.path()).await;
    stop(server).await;
    write_old(&saves(&deck_tree), b"partie du Deck hors ligne");
    watch_for(&deck, &deck_tree, Duration::from_secs(5)).await;
    assert_eq!(deck.state.queue_len().unwrap(), 1, "gardée en file");
}
