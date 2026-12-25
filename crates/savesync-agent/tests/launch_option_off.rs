#![cfg(unix)]

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use savesync_agent::launch::{self, LaunchRequest, Launcher, Limits};
use savesync_core::SnapshotReason;

mod common;

use common::{Linked, SteamTree, find, link, manifest, sent, start_server, stop, versions, write_old};

const CELESTE: &str = "steam:504230";

fn save(tree: &SteamTree) -> PathBuf {
    tree.home.join(".local/share/Celeste/Saves/0.celeste")
}

/// Ce que le jeu voit à son démarrage.
async fn play(linked: &Linked, tree: &Arc<SteamTree>, through_launcher: bool) -> String {
    let client = linked.engine.client().clone();
    let (scan_tree, manifest) = (Arc::clone(tree), Arc::new(manifest()));
    let seen = linked.dir.path().join("vu");
    let script = format!("cat '{}' >> '{}'; exit 7", save(tree).display(), seen.display());
    let launcher = Launcher {
        host: tree.host(),
        state: Arc::clone(&linked.state),
        connect: Box::new(move || Ok(client)),
        scan: Arc::new(move || scan_tree.scan(&manifest)),
        limits: Limits::default(),
    };
    let request = LaunchRequest {
        game: Some("Celeste".into()),
        command: vec!["sh".into(), "-c".into(), script.into()],
    };
    assert_eq!(launch::run_from(launcher, request, through_launcher).await, 7);
    let got = fs::read_to_string(&seen).unwrap();
    fs::remove_file(seen).unwrap();
    got
}

async fn send(linked: &Linked, tree: &SteamTree, content: &[u8]) {
    write_old(&save(tree), content);
    let games = tree.scan(&manifest());
    let game = find(&games, CELESTE);
    sent(linked.engine.backup(game, SnapshotReason::Auto).await.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn the_setting_rules_our_options_and_not_the_one_pasted_by_hand() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = link(&server, "PC").await;
    let pc_tree = SteamTree::new(&pc.dir.path().join("home"));
    pc_tree.game(504_230, "Celeste");
    send(&pc, &pc_tree, b"chapitre 1").await;

    let deck = link(&server, "Deck").await;
    let tree = Arc::new(SteamTree::new(&deck.dir.path().join("home")));
    tree.game(504_230, "Celeste");
    assert_eq!(play(&deck, &tree, true).await, "", "aucun choix enregistré");
    deck.state.set_auto_options(false).unwrap();
    assert_eq!(play(&deck, &tree, true).await, "", "réglage coupé");
    assert!(!save(&tree).exists());
    assert_eq!(play(&deck, &tree, false).await, "chapitre 1", "option collée à la main");

    send(&pc, &pc_tree, b"chapitre 2").await;
    deck.state.set_auto_options(true).unwrap();
    assert_eq!(play(&deck, &tree, true).await, "chapitre 2");
    assert_eq!(versions(&deck, CELESTE).await.len(), 2);
    stop(server).await;
}
