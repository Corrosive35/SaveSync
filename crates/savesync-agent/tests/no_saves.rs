use std::fs;
use std::path::{Path, PathBuf};

use savesync_agent::detect::{DetectedGame, Host, LinuxDirs};
use savesync_agent::engine::{BackupOutcome, SkipReason};
use savesync_agent::sync::{Decision, Hold, SyncMode, SyncOutcome, Syncer};
use savesync_core::SnapshotReason;

mod common;

use common::{Linked, hand_game, idle, link, sent, start_server, stop, versions};

const GAME: &str = "steam:1";
const SAVE: &str = "<home>/Jeu/Saved/SaveGames/0.sav";
const SETTINGS: &str = "<home>/Jeu/Saved/Config/Windows/GameUserSettings.ini";

fn files(home: &Path) -> (PathBuf, PathBuf) {
    (
        home.join("Jeu/Saved/SaveGames/0.sav"),
        home.join("Jeu/Saved/Config/Windows/GameUserSettings.ini"),
    )
}

fn write(path: &Path, content: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn game(home: &Path) -> DetectedGame {
    let (save, settings) = files(home);
    let mut found: Vec<(&str, &Path)> = Vec::new();
    if save.exists() {
        found.push((SAVE, save.as_path()));
    }
    if settings.exists() {
        found.push((SETTINGS, settings.as_path()));
    }
    hand_game(GAME, "Jeu", &found)
}

fn home(linked: &Linked) -> PathBuf {
    linked.dir.path().join("home")
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_left_alone_never_make_a_version_automatically() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = link(&server, "PC").await;

    let (save, settings) = files(&home(&pc));
    write(&save, b"partie");
    write(&settings, b"1080p");
    sent(pc.engine.backup(&game(&home(&pc)), SnapshotReason::Auto).await.unwrap());

    // Le jeu a effacé ou déplacé ses saves ; le réglage reste et change.
    fs::remove_file(&save).unwrap();
    write(&settings, b"4k");
    for reason in [SnapshotReason::Auto, SnapshotReason::PreRestore] {
        let outcome = pc.engine.backup(&game(&home(&pc)), reason).await.unwrap();
        assert!(
            matches!(outcome, BackupOutcome::Skipped(SkipReason::NoSaves)),
            "{reason:?} : {outcome:?}"
        );
    }
    assert_eq!(versions(&pc, GAME).await.len(), 1);
    let manual = pc
        .engine
        .backup(&game(&home(&pc)), SnapshotReason::Manual)
        .await
        .unwrap();
    assert!(matches!(manual, BackupOutcome::Sent(_)), "{manual:?}");

    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_late_device_keeps_its_saves_when_the_head_has_none() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = link(&server, "PC").await;
    let deck = link(&server, "Steam Deck").await;

    let (save, settings) = files(&home(&pc));
    write(&save, b"partie");
    write(&settings, b"1080p");
    sent(pc.engine.backup(&game(&home(&pc)), SnapshotReason::Auto).await.unwrap());

    let (deck_save, deck_settings) = files(&home(&deck));
    write(&deck_save, b"partie");
    write(&deck_settings, b"1080p");
    let host = Host::Linux(LinuxDirs::under_home(&home(&deck), "deck"));
    let syncer = Syncer::new(&deck.engine, host, idle());
    let summary = deck.engine.client().game(&GAME.parse().unwrap()).await.unwrap();
    let adopted = syncer
        .sync_game(
            &game(&home(&deck)),
            summary.as_ref(),
            SyncMode::BeforeLaunch { reinstalled: false },
        )
        .await
        .unwrap();
    assert!(matches!(adopted, SyncOutcome::Adopted), "{adopted:?}");

    fs::remove_file(&save).unwrap();
    sent(
        pc.engine
            .backup(&game(&home(&pc)), SnapshotReason::Manual)
            .await
            .unwrap(),
    );

    let summary = deck.engine.client().game(&GAME.parse().unwrap()).await.unwrap();
    let evaluation = syncer
        .evaluate(
            &game(&home(&deck)),
            summary.as_ref(),
            SyncMode::BeforeLaunch { reinstalled: false },
        )
        .await
        .unwrap();
    assert_eq!(evaluation.decision, Decision::Retrieve);
    assert_eq!(evaluation.hold, Some(Hold::NoSavesInVersion));
    let outcome = syncer
        .sync_game(
            &game(&home(&deck)),
            summary.as_ref(),
            SyncMode::BeforeLaunch { reinstalled: false },
        )
        .await
        .unwrap();
    assert!(
        matches!(outcome, SyncOutcome::Held(Hold::NoSavesInVersion)),
        "{outcome:?}"
    );
    assert_eq!(fs::read(&deck_save).unwrap(), b"partie", "aucune save retirée");
    stop(server).await;
}
