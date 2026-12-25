use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use savesync_agent::detect::{DetectedGame, GameSource, Host, LinuxDirs, SaveLocation, install_fingerprint};
use savesync_agent::engine::watch::{self, GameProbe, SyncSetup, Watch, WatchConfig};
#[cfg(unix)]
use savesync_agent::launch::{self, LaunchRequest, Launcher, Limits};
use savesync_agent::sync::{CheckReport, Checker, Hold, SyncMode, SyncOutcome, Syncer};
use savesync_core::{GameKey, SnapshotReason, UnixMillis};

mod common;
use common::{Linked, SteamTree, find, hand_game, idle, link, manifest, sent, start_server, stop, versions, write_old};

const CELESTE: &str = "steam:504230";
#[cfg(unix)]
const HADES: &str = "steam:1145360";

fn dir(tree: &SteamTree) -> PathBuf {
    tree.home.join(".local/share/Celeste/Saves")
}

fn key() -> GameKey {
    CELESTE.parse().unwrap()
}

async fn check(linked: &Linked, tree: &SteamTree, checker: &mut Checker) -> CheckReport {
    let manifest = manifest();
    let syncer = Syncer::new(&linked.engine, tree.host(), idle()).with_lock_wait(Duration::from_secs(5));
    let fingerprint = install_fingerprint(&tree.host(), Some(std::slice::from_ref(&tree.root)));
    checker
        .check(
            &syncer,
            Some(fingerprint),
            || async { Some(tree.scan(&manifest)) },
            |_| false,
            |_| {},
        )
        .await
}

fn only(report: &CheckReport) -> String {
    format!("{:?}", report.outcomes)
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

/// Seulement ceux de cet appareil : les envois du PC, fin de partie vue, gardent leur propre règle.
async fn conflicts(linked: &Linked) -> usize {
    versions(linked, CELESTE)
        .await
        .iter()
        .filter(|v| v.reason == SnapshotReason::Conflict && v.device_name.as_deref() == Some("Steam Deck"))
        .count()
}

/// PC et Deck ont la même version ; le Deck l'a récupérée.
async fn devices(root: &Path) -> (savesync_server::RunningServer, Linked, SteamTree, Linked, SteamTree) {
    let server = start_server(&root.join("data"), None).await;
    let pc = link(&server, "PC Salon").await;
    let pc_tree = SteamTree::new(&pc.dir.path().join("home"));
    pc_tree.game(504230, "Celeste");
    write_old(&dir(&pc_tree).join("0.celeste"), b"chapitre 1");
    write_old(&dir(&pc_tree).join("1.celeste"), b"index 1");
    backup(&pc, &pc_tree).await;
    let deck = link(&server, "Steam Deck").await;
    let deck_tree = SteamTree::new(&deck.dir.path().join("home"));
    deck_tree.game(504230, "Celeste");
    check(&deck, &deck_tree, &mut Checker::new()).await;
    assert_eq!(fs::read(dir(&deck_tree).join("0.celeste")).unwrap(), b"chapitre 1");
    (server, pc, pc_tree, deck, deck_tree)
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

#[tokio::test(flavor = "multi_thread")]
async fn with_retrieval_switched_off_an_unseen_part_is_still_sent() {
    let root = tempfile::tempdir().unwrap();
    let (server, pc, pc_tree, deck, deck_tree) = devices(root.path()).await;
    write_old(&dir(&pc_tree).join("0.celeste"), b"partie du PC");
    backup(&pc, &pc_tree).await;
    write_old(&dir(&deck_tree).join("0.celeste"), b"partie du Deck");
    deck.state.set_auto_retrieve(false).unwrap();
    watch_for(&deck, &Arc::new(deck_tree), Duration::from_secs(6)).await;
    let all = versions(&deck, CELESTE).await;
    stop(server).await;
    assert_eq!(all.len(), 3);
}

/// Syncthing, copie à la main : la partie du serveur arrive fichier par fichier, sans faux conflit.
#[tokio::test(flavor = "multi_thread")]
async fn a_save_just_written_waits_and_the_head_brought_by_another_tool_is_adopted() {
    let root = tempfile::tempdir().unwrap();
    let (server, pc, pc_tree, deck, deck_tree) = devices(root.path()).await;
    write_old(&dir(&pc_tree).join("0.celeste"), b"chapitre 2");
    write_old(&dir(&pc_tree).join("1.celeste"), b"index 2");
    backup(&pc, &pc_tree).await;
    let mut checker = Checker::new();
    fs::write(dir(&deck_tree).join("0.celeste"), b"chapitre 2").unwrap();
    let first = check(&deck, &deck_tree, &mut checker).await;
    assert!(
        matches!(
            first.outcomes.as_slice(),
            [(_, _, Ok(SyncOutcome::Held(Hold::RecentWrite)))]
        ),
        "{}",
        only(&first)
    );
    assert_eq!(versions(&deck, CELESTE).await.len(), 2);
    write_old(&dir(&deck_tree).join("0.celeste"), b"chapitre 2");
    write_old(&dir(&deck_tree).join("1.celeste"), b"index 2");
    checker.examine_soon(key());
    let second = check(&deck, &deck_tree, &mut checker).await;
    let review = deck.engine.client().game(&key()).await.unwrap().unwrap().needs_review;
    stop(server).await;
    assert!(!review, "{}", only(&second));
}

/// Fichier réécrit sans arrêt : un envoi en conflit au plus par période, pas un par passage.
#[tokio::test(flavor = "multi_thread")]
async fn a_save_rewritten_endlessly_makes_at_most_one_conflict_per_period() {
    let root = tempfile::tempdir().unwrap();
    let (server, pc, pc_tree, deck, deck_tree) = devices(root.path()).await;
    let save = dir(&deck_tree).join("0.celeste");
    let mut checker = Checker::new();
    for round in 0..3 {
        write_old(
            &dir(&pc_tree).join("0.celeste"),
            format!("partie du PC {round}").as_bytes(),
        );
        backup(&pc, &pc_tree).await;
        for _ in 0..3 {
            fs::write(&save, format!("Deck {round}")).unwrap();
            checker.examine_soon(key());
            check(&deck, &deck_tree, &mut checker).await;
        }
        if round == 1 {
            let past = UnixMillis::now().0 - savesync_agent::sync::FORCED_SEND_EVERY.as_millis() as i64 - 1_000;
            let setting = format!("{}{}", savesync_agent::sync::FORCED_SEND_KEY, key());
            deck.state.set_setting(&setting, &past.to_string()).unwrap();
            fs::write(&save, "Deck 1 encore").unwrap();
            checker.examine_soon(key());
            check(&deck, &deck_tree, &mut checker).await;
        }
    }
    let count = conflicts(&deck).await;
    stop(server).await;
    assert_eq!(count, 1);
}

struct Open;
impl GameProbe for Open {
    fn running(&mut self) -> io::Result<BTreeSet<u32>> {
        Ok(BTreeSet::new())
    }
    fn running_from(&mut self, _: &[PathBuf], _: &[PathBuf]) -> io::Result<bool> {
        Ok(true)
    }
    fn sees_processes(&self) -> bool {
        true
    }
}

const SAVE: &str = "<xdgData>/Jeu/save.dat";

fn heroic(linked: &Linked) -> (PathBuf, DetectedGame) {
    let home = linked.dir.path().join("home");
    let file = home.join(".local/share/Jeu/save.dat");
    let install = home.join("Games/Heroic/Jeu");
    fs::create_dir_all(&install).unwrap();
    let mut game = hand_game(CELESTE, "Jeu", &[(SAVE, &file)]);
    game.steam_appid = None;
    game.source = GameSource::HeroicGog;
    game.install_dir = Some(install);
    game.save_locations = vec![SaveLocation::dir(file.parent().unwrap())];
    (file, game)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_game_open_outside_steam_is_not_sent_during_the_part() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let (pc, deck) = (link(&server, "PC").await, link(&server, "Deck").await);
    let (pc_file, pc_game) = heroic(&pc);
    let (deck_file, deck_game) = heroic(&deck);
    write_old(&pc_file, b"commun");
    write_old(&deck_file, b"commun");
    sent(pc.engine.backup(&pc_game, SnapshotReason::Manual).await.unwrap());
    deck.engine.backup(&deck_game, SnapshotReason::Manual).await.unwrap();
    write_old(&pc_file, b"partie du PC");
    sent(pc.engine.backup(&pc_game, SnapshotReason::Auto).await.unwrap());
    write_old(&deck_file, b"milieu de la partie du Deck");
    let host = Host::Linux(LinuxDirs::under_home(&deck.dir.path().join("home"), "deck"));
    for mode in [
        SyncMode::Background {
            running: false,
            reinstalled: false,
        },
        SyncMode::Answered,
    ] {
        let syncer = Syncer::new(&deck.engine, host.clone(), Box::new(Open));
        let summary = deck.engine.client().game(&key()).await.unwrap();
        let outcome = syncer.sync_game(&deck_game, summary.as_ref(), mode).await;
        assert!(
            matches!(outcome, Ok(SyncOutcome::Held(Hold::Running))),
            "{mode:?} {outcome:?}"
        );
    }
    let all = versions(&deck, CELESTE).await;
    stop(server).await;
    assert_eq!(all.len(), 2);
}

/// Un PC sous Steam Cloud a archivé deux parties depuis ; l'appareil hors Steam Cloud n'a rien joué.
#[tokio::test(flavor = "multi_thread")]
async fn two_archives_behind_is_still_a_retrieval() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let (pc, deck) = (link(&server, "PC").await, link(&server, "Bazzite").await);
    let (pc_file, mut pc_game) = heroic(&pc);
    let (deck_file, mut deck_game) = heroic(&deck);
    for game in [&mut pc_game, &mut deck_game] {
        game.steam_appid = Some(504230);
        game.source = GameSource::Steam;
    }
    write_old(&pc_file, b"commun");
    write_old(&deck_file, b"commun");
    sent(deck.engine.backup(&deck_game, SnapshotReason::Manual).await.unwrap());
    pc.engine.backup(&pc_game, SnapshotReason::Manual).await.unwrap();
    pc_game.steam_cloud = true;
    for part in ["archive 1", "archive 2"] {
        write_old(&pc_file, part.as_bytes());
        pc.state.note_played_here(&key()).unwrap();
        sent(pc.engine.backup(&pc_game, SnapshotReason::Auto).await.unwrap());
    }
    let host = Host::Linux(LinuxDirs::under_home(&deck.dir.path().join("home"), "deck"));
    let syncer = Syncer::new(&deck.engine, host, idle());
    let summary = deck.engine.client().game(&key()).await.unwrap();
    let mode = SyncMode::Background {
        running: false,
        reinstalled: false,
    };
    let outcome = syncer.sync_game(&deck_game, summary.as_ref(), mode).await;
    stop(server).await;
    assert!(matches!(outcome, Ok(SyncOutcome::Retrieved(_))), "{outcome:?}");
    assert_eq!(fs::read(&deck_file).unwrap(), b"archive 2");
}

/// Appareil neuf : premier lancement sous Proton, bibliothèque trop longue à parcourir avant le jeu.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_first_launch_after_a_slow_scan_makes_no_conflict() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let hades: GameKey = HADES.parse().unwrap();
    let inside = "pfx/drive_c/users/steamuser/Documents/Saved Games/Hades/Profile1.sav";
    let pc = link(&server, "PC").await;
    let pc_tree = SteamTree::new(&pc.dir.path().join("home"));
    pc_tree.game(1145360, "Hades");
    write_old(&pc_tree.prefix(1145360).join(inside), b"60 h de jeu");
    sent(
        pc.engine
            .backup(find(&pc_tree.scan(&manifest()), HADES), SnapshotReason::Manual)
            .await
            .unwrap(),
    );

    let deck = link(&server, "Deck").await;
    let tree = SteamTree::new(&deck.dir.path().join("home"));
    tree.game(1145360, "Hades");
    let compat = tree.root.join("steamapps/compatdata/1145360");
    let file = compat.join(inside);
    let script = format!(
        "mkdir -p '{}' '{}'; echo r > '{}'; echo r > '{}'; printf 'partie vide' > '{}'; sleep 3",
        file.parent().unwrap().display(),
        compat.join("pfx/drive_c/windows").display(),
        compat.join("pfx/system.reg").display(),
        compat.join("pfx/user.reg").display(),
        file.display()
    );
    let client = deck.engine.client().clone();
    let (scan_tree, manifest) = (Arc::new(tree), Arc::new(manifest()));
    let launcher = Launcher {
        host: scan_tree.host(),
        state: Arc::clone(&deck.state),
        connect: Box::new(move || Ok(client)),
        scan: Arc::new(move || {
            let games = scan_tree.scan(&manifest);
            std::thread::sleep(Duration::from_millis(1500));
            games
        }),
        limits: Limits {
            prepare: Duration::from_millis(400),
            ..Limits::default()
        },
    };
    launch::run(
        launcher,
        LaunchRequest {
            game: Some("Hades".into()),
            command: vec!["sh".into(), "-c".into(), script.into()],
        },
    )
    .await;
    let review = deck.engine.client().game(&hades).await.unwrap().unwrap().needs_review;
    stop(server).await;
    assert!(!review);
}
