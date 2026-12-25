use std::fs;
use std::path::Path;

use savesync_agent::custom;
use savesync_agent::detect::{DetectedGame, Host, LauncherRoots, LinuxDirs, ScanOptions, scan};
use savesync_agent::state::LocalState;
use savesync_agent::sync::{Hold, SyncMode, SyncOutcome, Syncer};
use savesync_core::api::GameSummary;
use savesync_core::{GameKey, SnapshotReason};

mod common;

use common::{find, hand_game, idle, link, sent, start_server, stop, versions, write_old};

fn host(home: &Path) -> Host {
    fs::create_dir_all(home).unwrap();
    Host::Linux(LinuxDirs::under_home(home, "ana"))
}

fn scan_device(host: &Host, state: &LocalState) -> Vec<DetectedGame> {
    let mut options = ScanOptions::new(host.clone());
    options.steam_roots = Some(Vec::new());
    options.launchers = Some(LauncherRoots::default());
    options.custom_games = custom::list(state).unwrap();
    scan(&options).games
}

const BACKGROUND: SyncMode = SyncMode::Background {
    running: false,
    reinstalled: false,
};

async fn summary(linked: &common::Linked, key: &GameKey) -> GameSummary {
    linked.engine.client().game(key).await.unwrap().unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_game_added_by_hand_is_saved_here_and_restored_on_another_device() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = link(&server, "PC Salon").await;
    let deck = link(&server, "Steam Deck").await;
    let pc_host = host(&root.path().join("pc/home"));
    let deck_host = host(&root.path().join("deck/home"));

    let pc_folder = root.path().join("pc/Jeux/Petit Studio/Saves");
    write_old(&pc_folder.join("slot1.sav"), b"partie du PC");
    write_old(&pc_folder.join("Profils/Ана.cfg"), b"volume=3");
    let added = custom::add(&pc.state, &pc_host, "Petit Jeu Indé", &pc_folder, &[], &[]).unwrap();
    assert!(!added.associated);
    let key = added.game.key.clone();
    let games = scan_device(&pc_host, &pc.state);
    sent(
        pc.engine
            .backup(find(&games, &key.to_string()), SnapshotReason::Manual)
            .await
            .unwrap(),
    );

    let list = deck.engine.client().games().await.unwrap().games;
    let deck_games = scan_device(&deck_host, &deck.state);
    let waiting = custom::waiting(&list, &deck_games);
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].name, "Petit Jeu Indé");
    assert_eq!(
        waiting[0].head.as_ref().unwrap().device_name.as_deref(),
        Some("PC Salon")
    );

    let deck_folder = root.path().join("deck/Games/petit jeu/sauvegardes");
    fs::create_dir_all(&deck_folder).unwrap();
    let again = custom::add(
        &deck.state,
        &deck_host,
        "petit jeu indé",
        &deck_folder,
        &list,
        &deck_games,
    )
    .unwrap();
    assert!(again.associated, "même nom qu'un jeu d'un autre appareil : associé");
    assert_eq!(again.game.key, key);
    let deck_games = scan_device(&deck_host, &deck.state);
    assert!(custom::waiting(&list, &deck_games).is_empty());
    let game = find(&deck_games, &key.to_string());
    assert!(game.installed && game.files.is_empty());

    let syncer = Syncer::new(&deck.engine, deck_host.clone(), idle());
    let outcome = syncer
        .sync_game(game, Some(&summary(&deck, &key).await), BACKGROUND)
        .await
        .unwrap();
    assert!(
        matches!(outcome, SyncOutcome::Held(Hold::Unwatched)),
        "rien ne dit si le jeu est ouvert : {outcome:?}"
    );
    assert!(fs::read_dir(&deck_folder).unwrap().next().is_none(), "rien n'est écrit");
    let outcome = syncer
        .sync_game(game, Some(&summary(&deck, &key).await), SyncMode::Requested)
        .await
        .unwrap();
    assert!(matches!(outcome, SyncOutcome::Retrieved(_)), "{outcome:?}");
    assert_eq!(fs::read(deck_folder.join("slot1.sav")).unwrap(), b"partie du PC");
    assert_eq!(fs::read(deck_folder.join("Profils/Ана.cfg")).unwrap(), b"volume=3");

    write_old(&deck_folder.join("slot1.sav"), b"partie continuee sur le Deck");
    let deck_games = scan_device(&deck_host, &deck.state);
    sent(
        deck.engine
            .backup(find(&deck_games, &key.to_string()), SnapshotReason::Auto)
            .await
            .unwrap(),
    );

    let pc_games = scan_device(&pc_host, &pc.state);
    let syncer = Syncer::new(&pc.engine, pc_host.clone(), idle());
    let outcome = syncer
        .sync_game(
            find(&pc_games, &key.to_string()),
            Some(&summary(&pc, &key).await),
            BACKGROUND,
        )
        .await
        .unwrap();
    assert!(matches!(outcome, SyncOutcome::Held(Hold::Unwatched)), "{outcome:?}");
    assert_eq!(fs::read(pc_folder.join("slot1.sav")).unwrap(), b"partie du PC");
    let outcome = syncer
        .sync_game(
            find(&pc_games, &key.to_string()),
            Some(&summary(&pc, &key).await),
            SyncMode::Manual,
        )
        .await
        .unwrap();
    assert!(matches!(outcome, SyncOutcome::Retrieved(_)), "{outcome:?}");
    assert_eq!(
        fs::read(pc_folder.join("slot1.sav")).unwrap(),
        b"partie continuee sur le Deck"
    );

    custom::remove(&deck.state, &key).unwrap();
    assert!(scan_device(&deck_host, &deck.state).iter().all(|g| g.key != key));
    assert!(
        deck_folder.join("slot1.sav").is_file(),
        "rien n'est supprimé sur l'appareil"
    );
    assert_eq!(versions(&pc, &key.to_string()).await.len(), 2, "ni sur le serveur");
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_game_known_under_two_keys_stays_one_game_on_the_server() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = link(&server, "PC Salon").await;
    let deck = link(&server, "Steam Deck").await;
    let file = |device: &str, name: &str, content: &[u8]| {
        let path = root.path().join(device).join(name);
        write_old(&path, content);
        path
    };

    let pc_file = file("pc", "epique.sav", b"partie du PC");
    let shortcut = hand_game(
        "nonsteam:epique-aventure",
        "Épique Aventure",
        &[("<home>/Epique/save.sav", &pc_file)],
    );
    sent(pc.engine.backup(&shortcut, SnapshotReason::Manual).await.unwrap());

    let deck_file = file("deck", "epique.sav", b"partie du Deck, plus longue");
    let mut merged = hand_game(
        "epic:EpiqueApp",
        "Épique Aventure",
        &[("<home>/Epique/save.sav", &deck_file)],
    );
    merged.aliases = vec!["nonsteam:epique-aventure".parse().unwrap()];
    let deck_sent = sent(deck.engine.backup(&merged, SnapshotReason::Manual).await.unwrap());
    assert!(deck_sent.needs_review, "deux parties différentes, toutes deux gardées");

    let list = pc.engine.client().games().await.unwrap().games;
    assert_eq!(list.len(), 1, "{list:#?}");
    assert_eq!(list[0].key.to_string(), "nonsteam:epique-aventure");
    assert_eq!(list[0].aliases, ["epic:EpiqueApp".parse::<GameKey>().unwrap()]);
    assert_eq!(list[0].snapshot_count, 2);

    let deck_file = file("deck", "amazonie.sav", b"amazonie");
    let mut first = hand_game(
        "epic:AmazonieApp",
        "Amazonie",
        &[("<home>/Amazonie/save.sav", &deck_file)],
    );
    first.aliases = vec!["nonsteam:amazonie".parse().unwrap()];
    sent(deck.engine.backup(&first, SnapshotReason::Manual).await.unwrap());
    let created = summary(&deck, &"epic:AmazonieApp".parse().unwrap()).await;
    assert_eq!(created.aliases, ["nonsteam:amazonie".parse::<GameKey>().unwrap()]);

    let pc_file = file("pc", "amazonie.sav", b"amazonie");
    let elsewhere = hand_game(
        "nonsteam:amazonie",
        "Amazonie",
        &[("<home>/Amazonie/save.sav", &pc_file)],
    );
    pc.engine.backup(&elsewhere, SnapshotReason::Manual).await.unwrap();
    let list = pc.engine.client().games().await.unwrap().games;
    assert_eq!(list.len(), 2, "{list:#?}");
    stop(server).await;
}

/// Lancé par Heroic ou Lutris, le jeu échappe à Steam : une version récupérée pendant la partie serait recouverte.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread")]
async fn a_game_started_outside_steam_is_never_written_while_it_runs() {
    use savesync_agent::detect::{GameSource, SaveLocation};
    use savesync_agent::engine::watch::proc::ProcProbe;
    use savesync_agent::restore::Blocker;

    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = link(&server, "PC Salon").await;
    let deck = link(&server, "Steam Deck").await;
    let lutris = |device: &str, content: Option<&[u8]>| {
        let home = root.path().join(device).join("home");
        let saves = home.join("JeuLutris");
        if let Some(content) = content {
            write_old(&saves.join("save.sav"), content);
        }
        let install = root.path().join(device).join("Games/jeu-lutris");
        fs::create_dir_all(install.join("bin")).unwrap();
        let mut game = hand_game("nonsteam:jeu-lutris", "Jeu Lutris", &[]);
        if content.is_some() {
            game = hand_game(
                "nonsteam:jeu-lutris",
                "Jeu Lutris",
                &[("<home>/JeuLutris/save.sav", &saves.join("save.sav"))],
            );
        }
        game.source = GameSource::Lutris;
        game.install_dir = Some(install.clone());
        game.save_locations = vec![SaveLocation::dir(&saves)];
        (host(&home), game, saves, install)
    };
    let (_, pc_game, _, _) = lutris("pc", Some(b"partie du PC"));
    sent(pc.engine.backup(&pc_game, SnapshotReason::Manual).await.unwrap());

    let (deck_host, game, saves, install) = lutris("deck", None);
    let proc_root = root.path().join("proc");
    let playing = proc_root.join("4242");
    fs::create_dir_all(&playing).unwrap();
    std::os::unix::fs::symlink(install.join("bin/jeu"), playing.join("exe")).unwrap();
    let syncer = Syncer::new(
        &deck.engine,
        deck_host.clone(),
        Box::new(ProcProbe::with_root(&proc_root)),
    );
    let key: GameKey = "nonsteam:jeu-lutris".parse().unwrap();
    let outcome = syncer
        .sync_game(&game, Some(&summary(&deck, &key).await), BACKGROUND)
        .await
        .unwrap();
    assert!(
        matches!(&outcome, SyncOutcome::Blocked(b) if b == &[Blocker::GameRunning]),
        "{outcome:?}"
    );
    assert!(outcome.retry(), "réessayé à la fin de la partie");
    assert!(!saves.exists(), "rien n'est écrit pendant la partie");

    fs::remove_dir_all(&playing).unwrap();
    let outcome = syncer
        .sync_game(&game, Some(&summary(&deck, &key).await), BACKGROUND)
        .await
        .unwrap();
    assert!(matches!(outcome, SyncOutcome::Retrieved(_)), "{outcome:?}");
    assert_eq!(fs::read(saves.join("save.sav")).unwrap(), b"partie du PC");
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_game_added_by_hand_and_played_here_since_the_link_keeps_both_parts() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = link(&server, "PC Salon").await;
    let pc_host = host(&root.path().join("pc/home"));
    let pc_folder = root.path().join("pc/Saves");
    write_old(&pc_folder.join("slot1.sav"), b"partie du PC");
    let key = custom::add(&pc.state, &pc_host, "Petit Jeu Indé", &pc_folder, &[], &[])
        .unwrap()
        .game
        .key;
    let games = scan_device(&pc_host, &pc.state);
    sent(
        pc.engine
            .backup(find(&games, &key.to_string()), SnapshotReason::Manual)
            .await
            .unwrap(),
    );

    let deck = link(&server, "Steam Deck").await;
    let deck_host = host(&root.path().join("deck/home"));
    let deck_folder = root.path().join("deck/Saves");
    let list = deck.engine.client().games().await.unwrap().games;
    let deck_games = scan_device(&deck_host, &deck.state);
    fs::create_dir_all(&deck_folder).unwrap();
    custom::add(
        &deck.state,
        &deck_host,
        "Petit Jeu Indé",
        &deck_folder,
        &list,
        &deck_games,
    )
    .unwrap();
    fs::write(deck_folder.join("slot1.sav"), b"5 h de jeu sur le Deck").unwrap();

    let deck_games = scan_device(&deck_host, &deck.state);
    let outcome = deck
        .engine
        .backup(find(&deck_games, &key.to_string()), SnapshotReason::Auto)
        .await
        .unwrap();
    let played = sent(outcome);
    assert!(
        played.needs_review,
        "partie jouée ici sans sonde de session : envoyée en conflit, pas laissée en examen"
    );
    assert_eq!(
        fs::read(deck_folder.join("slot1.sav")).unwrap(),
        b"5 h de jeu sur le Deck"
    );
    assert_eq!(versions(&deck, &key.to_string()).await.len(), 2);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_server_answer_puts_the_part_of_a_game_without_probe_in_place() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = link(&server, "PC Salon").await;
    let pc_host = host(&root.path().join("pc/home"));
    let pc_folder = root.path().join("pc/Saves");
    write_old(&pc_folder.join("slot1.sav"), b"partie du PC");
    let key = custom::add(&pc.state, &pc_host, "Petit Jeu Indé", &pc_folder, &[], &[])
        .unwrap()
        .game
        .key;
    let games = scan_device(&pc_host, &pc.state);
    sent(
        pc.engine
            .backup(find(&games, &key.to_string()), SnapshotReason::Manual)
            .await
            .unwrap(),
    );

    let deck_folder = root.path().join("deck/Saves");
    write_old(&deck_folder.join("slot1.sav"), b"reste d'une ancienne installation");
    let deck = link(&server, "Steam Deck").await;
    let deck_host = host(&root.path().join("deck/home"));
    let list = deck.engine.client().games().await.unwrap().games;
    let deck_games = scan_device(&deck_host, &deck.state);
    custom::add(
        &deck.state,
        &deck_host,
        "Petit Jeu Indé",
        &deck_folder,
        &list,
        &deck_games,
    )
    .unwrap();
    let deck_games = scan_device(&deck_host, &deck.state);
    let game = find(&deck_games, &key.to_string());
    let syncer = Syncer::new(&deck.engine, deck_host.clone(), idle());

    let outcome = syncer
        .sync_game(game, Some(&summary(&deck, &key).await), BACKGROUND)
        .await
        .unwrap();
    assert!(matches!(outcome, SyncOutcome::Held(Hold::Unwatched)), "{outcome:?}");
    assert!(
        !deck.state.played_here(&key).unwrap(),
        "une attente, pas une cause durable"
    );

    let outcome = syncer
        .sync_game(game, Some(&summary(&deck, &key).await), SyncMode::Answered)
        .await
        .unwrap();
    assert!(
        matches!(&outcome, SyncOutcome::Retrieved(done) if done.aside.is_some()),
        "{outcome:?}"
    );
    assert_eq!(fs::read(deck_folder.join("slot1.sav")).unwrap(), b"partie du PC");
    let set = deck.state.set_aside(&key).unwrap().unwrap();
    assert!(set.copy.is_some_and(|copy| copy.exists()), "copie gardée ici");
    assert!(!deck.state.played_here(&key).unwrap());
    let list = versions(&deck, &key.to_string()).await;
    assert_eq!(list.len(), 2, "partie du PC et mise de côté");
    assert!(
        !deck.engine.client().game(&key).await.unwrap().unwrap().needs_review,
        "aucun conflit"
    );
    stop(server).await;
}
