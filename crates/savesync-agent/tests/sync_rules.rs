use std::fs;
use std::path::PathBuf;
#[cfg(unix)]
use std::sync::Arc;
use std::time::Duration;

use savesync_agent::detect::install_fingerprint;
use savesync_agent::restore::{Blocker, RestoreError, RestoreOptions, Restorer, UnusualReason, VersionChoice};
use savesync_agent::state::PreparedVersion;
use savesync_agent::sync::{CheckReport, Checker, SyncOutcome, Syncer};
use savesync_core::api::CreateSnapshotRequest;
use savesync_core::snapshot::Entry;
use savesync_core::{GameKey, LogicalPath, Sha256, SnapshotId, SnapshotReason, UnixMillis};

mod common;

use common::{Linked, SteamTree, find, idle, link, manifest, sent, start_server, stop, versions, write_old};

const CELESTE: &str = "steam:504230";

fn celeste_saves(tree: &SteamTree) -> PathBuf {
    tree.home.join(".local/share/Celeste/Saves")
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

fn outcome<'r>(report: &'r CheckReport, key: &str) -> Option<&'r Result<SyncOutcome, RestoreError>> {
    let key: GameKey = key.parse().unwrap();
    report.outcomes.iter().find(|(k, _, _)| *k == key).map(|(_, _, r)| r)
}

async fn backup(linked: &Linked, tree: &SteamTree, reason: SnapshotReason) {
    let games = tree.scan(&manifest());
    sent(linked.engine.backup(find(&games, CELESTE), reason).await.unwrap());
}

/// Un appareil relié qui envoie ce qu'il veut, sans passer par la détection.
async fn forge(linked: &Linked, parent: SnapshotId, files: &[(&str, &[u8])]) -> SnapshotId {
    let client = linked.engine.client();
    let mut entries = Vec::new();
    for (path, content) in files {
        let sha256 = Sha256::digest(content);
        client.put_blob_bytes(&sha256, content.to_vec()).await.unwrap();
        entries.push(Entry {
            path: LogicalPath::parse(path).unwrap(),
            sha256,
            size: content.len() as u64,
            mtime_ms: UnixMillis(1_700_000_000_000),
        });
    }
    let request = CreateSnapshotRequest {
        parent: Some(parent),
        reason: SnapshotReason::Manual,
        captured_at_ms: UnixMillis::now(),
        game_name: None,
        entries,
    };
    client
        .create_snapshot(&CELESTE.parse().unwrap(), &request)
        .await
        .unwrap()
        .snapshot
        .id
}

/// PC et Deck ont la même version n° 1 de Celeste ; le Deck l'a récupérée.
async fn two_devices(root: &std::path::Path) -> (savesync_server::RunningServer, Linked, SteamTree, Linked, SteamTree) {
    let server = start_server(&root.join("data"), None).await;
    let pc = link(&server, "PC Salon").await;
    let pc_tree = SteamTree::new(&pc.dir.path().join("home"));
    pc_tree.game(504230, "Celeste");
    write_old(&celeste_saves(&pc_tree).join("0.celeste"), b"chapitre 1");
    backup(&pc, &pc_tree, SnapshotReason::Manual).await;
    let deck = link(&server, "Steam Deck").await;
    let deck_tree = SteamTree::new(&deck.dir.path().join("home"));
    deck_tree.game(504230, "Celeste");
    let mut checker = Checker::new();
    let first = check(&deck, &deck_tree, &mut checker).await;
    assert!(matches!(outcome(&first, CELESTE), Some(Ok(SyncOutcome::Retrieved(_)))));
    (server, pc, pc_tree, deck, deck_tree)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_version_with_programs_or_files_elsewhere_waits_for_a_manual_restore() {
    let root = tempfile::tempdir().unwrap();
    let (server, pc, _pc_tree, deck, deck_tree) = two_devices(root.path()).await;
    let head = versions(&deck, CELESTE).await[0].id;
    forge(
        &pc,
        head,
        &[
            ("<xdgData>/Celeste/Saves/0.celeste", b"chapitre 2"),
            ("<xdgData>/Celeste/Saves/run.sh", b"#!/bin/sh\nrm -rf ~"),
            ("<xdgConfig>/autostart/celeste.txt", b"ailleurs"),
        ],
    )
    .await;

    let saves = celeste_saves(&deck_tree);
    let copies = savesync_agent::restore::safety_copies(&deck.state).len();
    let mut checker = Checker::new();
    let report = check(&deck, &deck_tree, &mut checker).await;
    assert!(
        matches!(outcome(&report, CELESTE), Some(Ok(SyncOutcome::Blocked(b))) if b == &[Blocker::UnusualFiles(2)]),
        "{:?}",
        report.outcomes
    );
    assert_eq!(
        fs::read(saves.join("0.celeste")).unwrap(),
        b"chapitre 1",
        "rien n'est écrit d'office"
    );
    assert!(!saves.join("run.sh").exists());
    assert!(!deck_tree.home.join(".config/autostart").exists());
    assert_eq!(savesync_agent::restore::safety_copies(&deck.state).len(), copies);
    assert!(
        check(&deck, &deck_tree, &mut checker).await.outcomes.is_empty(),
        "pas réessayé en boucle"
    );

    let games = deck_tree.scan(&manifest());
    let restorer = Restorer::new(&deck.engine, deck_tree.host(), idle());
    let plan = restorer
        .plan_restore(find(&games, CELESTE), VersionChoice::Latest, RestoreOptions::default())
        .await
        .unwrap();
    let reasons: Vec<(&str, UnusualReason)> = plan.unusual.iter().map(|u| (u.path.file_name(), u.reason)).collect();
    assert_eq!(
        reasons,
        [
            ("celeste.txt", UnusualReason::OutsideSaves),
            ("run.sh", UnusualReason::Program)
        ]
    );
    assert!(plan.is_ready(), "la restauration manuelle reste possible");
    restorer.apply(&plan).await.unwrap();
    assert_eq!(fs::read(saves.join("0.celeste")).unwrap(), b"chapitre 2");
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reinstalled_game_gets_its_saves_back_but_saves_deleted_on_purpose_stay_deleted() {
    let root = tempfile::tempdir().unwrap();
    let (server, _pc, _pc_tree, deck, deck_tree) = two_devices(root.path()).await;
    let saves = celeste_saves(&deck_tree);
    let mut checker = Checker::new();
    check(&deck, &deck_tree, &mut checker).await;

    fs::remove_dir_all(&saves).unwrap();
    assert!(check(&deck, &deck_tree, &mut checker).await.outcomes.is_empty());
    deck_tree.game(620, "Portal 2");
    let other_install = check(&deck, &deck_tree, &mut checker).await;
    assert!(other_install.scanned);
    assert!(
        outcome(&other_install, CELESTE).is_none(),
        "jeu resté installé : on recommence à zéro"
    );
    assert!(!saves.exists());

    fs::remove_file(deck_tree.root.join("steamapps/appmanifest_504230.acf")).unwrap();
    assert!(check(&deck, &deck_tree, &mut checker).await.outcomes.is_empty());
    deck_tree.game(504230, "Celeste");
    let reinstalled = check(&deck, &deck_tree, &mut checker).await;
    assert!(
        matches!(outcome(&reinstalled, CELESTE), Some(Ok(SyncOutcome::Retrieved(_)))),
        "{:?}",
        reinstalled.outcomes
    );
    assert_eq!(fs::read(saves.join("0.celeste")).unwrap(), b"chapitre 1");

    fs::remove_dir_all(&saves).unwrap();
    fs::remove_file(deck_tree.root.join("steamapps/appmanifest_504230.acf")).unwrap();
    let mut restarted = Checker::new();
    check(&deck, &deck_tree, &mut restarted).await;
    deck_tree.game(504230, "Celeste");
    let mut again = Checker::new();
    let after_restart = check(&deck, &deck_tree, &mut again).await;
    assert!(
        matches!(outcome(&after_restart, CELESTE), Some(Ok(SyncOutcome::Retrieved(_)))),
        "la liste des jeux installés est gardée entre deux démarrages : {:?}",
        after_restart.outcomes
    );
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restore_abandoned_before_putting_files_in_place_writes_nothing() {
    let root = tempfile::tempdir().unwrap();
    let (server, pc, pc_tree, deck, deck_tree) = two_devices(root.path()).await;
    write_old(&celeste_saves(&pc_tree).join("0.celeste"), b"chapitre 2");
    backup(&pc, &pc_tree, SnapshotReason::Auto).await;

    let games = deck_tree.scan(&manifest());
    let restorer = Restorer::new(&deck.engine, deck_tree.host(), idle());
    let options = RestoreOptions {
        retrieval: true,
        ..RestoreOptions::default()
    };
    let plan = restorer
        .plan_restore(find(&games, CELESTE), VersionChoice::Latest, options)
        .await
        .unwrap();
    let staging_root = deck.state.staging_root();
    let prepared = restorer.prepare(&plan).await.unwrap();
    let staged = fs::read_dir(&staging_root).unwrap().count();
    assert_eq!(staged, 1, "téléchargé dans la zone de préparation");
    let save = celeste_saves(&deck_tree).join("0.celeste");
    assert_eq!(
        fs::read(&save).unwrap(),
        b"chapitre 1",
        "rien chez le jeu avant la mise en place"
    );
    drop(prepared);
    assert_eq!(
        fs::read_dir(&staging_root).unwrap().count(),
        0,
        "abandon : zone de préparation vidée"
    );
    assert_eq!(fs::read(&save).unwrap(), b"chapitre 1");
    assert!(
        deck.state.try_lock_game(&CELESTE.parse().unwrap()).unwrap().is_some(),
        "verrou rendu"
    );

    let prepared = restorer.prepare(&plan).await.unwrap();
    restorer.finish(prepared).await.unwrap();
    assert_eq!(fs::read(&save).unwrap(), b"chapitre 2");
    stop(server).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_game_starts_without_any_write_when_the_budget_runs_out() {
    use savesync_agent::launch::{self, LaunchRequest, Launcher};

    let root = tempfile::tempdir().unwrap();
    let (server, pc, pc_tree, deck, deck_tree) = two_devices(root.path()).await;
    write_old(&celeste_saves(&pc_tree).join("0.celeste"), b"chapitre 2");
    backup(&pc, &pc_tree, SnapshotReason::Auto).await;

    let save = celeste_saves(&deck_tree).join("0.celeste");
    let seen = root.path().join("vu-par-le-jeu");
    let busy = deck.state.try_lock_game(&CELESTE.parse().unwrap()).unwrap().unwrap();
    let tree = Arc::new(deck_tree);
    let scan_tree = Arc::clone(&tree);
    let client = deck.engine.client().clone();
    let manifest = Arc::new(manifest());
    let launcher = Launcher {
        host: tree.host(),
        state: Arc::clone(&deck.state),
        connect: Box::new(move || Ok(client)),
        scan: Arc::new(move || scan_tree.scan(&manifest)),
        budget: Duration::from_secs(2),
        after_budget: launch::AFTER_LIMIT,
    };
    let started = std::time::Instant::now();
    let code = launch::run(
        launcher,
        LaunchRequest {
            game: Some("Celeste".into()),
            command: vec![
                "sh".into(),
                "-c".into(),
                format!("cat '{}' > '{}'; exit 4", save.display(), seen.display()).into(),
            ],
        },
    )
    .await;
    assert_eq!(code, 4);
    assert!(started.elapsed() < Duration::from_secs(10));
    assert_eq!(fs::read(&seen).unwrap(), b"chapitre 1", "lancé sans attendre ni écrire");
    assert_eq!(fs::read(&save).unwrap(), b"chapitre 1");
    assert_eq!(fs::read_dir(deck.state.staging_root()).unwrap().count(), 0);
    drop(busy);
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_version_stays_queued_without_holding_back_other_games() {
    let root = tempfile::tempdir().unwrap();
    let server = start_server(&root.path().join("data"), None).await;
    let pc = link(&server, "PC Salon").await;
    let queue = |key: &str, content: &[u8], announced: u64| {
        let staging = pc.state.staging_root().join(key.replace(':', "_"));
        fs::create_dir_all(&staging).unwrap();
        let sha256 = Sha256::digest(content);
        fs::write(staging.join(sha256.to_hex()), content).unwrap();
        pc.state
            .enqueue(&PreparedVersion {
                game: key.parse().unwrap(),
                game_name: key.into(),
                reason: SnapshotReason::Auto,
                captured_at_ms: UnixMillis::now(),
                staging,
                entries: vec![Entry {
                    path: LogicalPath::parse("<home>/jeu/save.dat").unwrap(),
                    sha256,
                    size: announced,
                    mtime_ms: UnixMillis(1),
                }],
                sources: Vec::new(),
            })
            .unwrap();
    };
    queue("steam:620", b"taille annoncee fausse", 999);
    queue(CELESTE, b"partie", 6);

    let report = pc.engine.flush_queue().await.unwrap();
    assert_eq!(report.refused.len(), 1, "{:?}", report.refused);
    assert_eq!(report.refused[0].0.to_string(), "steam:620");
    assert!(!report.refused[0].2.needs_user());
    assert_eq!(report.sent.len(), 1, "le jeu suivant part quand même");
    assert!(report.waiting.is_none());
    assert_eq!(report.remaining, 1, "la version refusée reste en file");

    let again = pc.engine.flush_queue().await.unwrap();
    assert!(
        again.refused.is_empty() && again.sent.is_empty(),
        "nouvel essai plus tard, pas tout de suite"
    );
    assert_eq!(again.remaining, 1);
    stop(server).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_persistent_error_is_retried_later_and_sooner_when_something_changes() {
    use std::os::unix::fs::PermissionsExt;

    let root = tempfile::tempdir().unwrap();
    let (server, pc, pc_tree, deck, deck_tree) = two_devices(root.path()).await;
    let saves = celeste_saves(&deck_tree);
    fs::set_permissions(&saves, fs::Permissions::from_mode(0o555)).unwrap();
    if fs::write(saves.join("essai"), b"x").is_ok() {
        eprintln!("droits d'administration : dossier en lecture seule impossible à simuler");
        stop(server).await;
        return;
    }
    let mut checker = Checker::new();
    check(&deck, &deck_tree, &mut checker).await;
    write_old(&celeste_saves(&pc_tree).join("0.celeste"), b"chapitre 2");
    backup(&pc, &pc_tree, SnapshotReason::Auto).await;

    let failed = check(&deck, &deck_tree, &mut checker).await;
    assert!(
        matches!(outcome(&failed, CELESTE), Some(Err(_))),
        "{:?}",
        failed.outcomes
    );
    let soon = check(&deck, &deck_tree, &mut checker).await;
    assert!(outcome(&soon, CELESTE).is_none(), "délai avant le prochain essai");

    fs::set_permissions(&saves, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(outcome(&check(&deck, &deck_tree, &mut checker).await, CELESTE).is_none());
    write_old(&celeste_saves(&pc_tree).join("0.celeste"), b"chapitre 3");
    backup(&pc, &pc_tree, SnapshotReason::Auto).await;
    let changed = check(&deck, &deck_tree, &mut checker).await;
    assert!(
        matches!(outcome(&changed, CELESTE), Some(Ok(SyncOutcome::Retrieved(_)))),
        "une nouvelle version remet le délai à zéro : {:?}",
        changed.outcomes
    );
    assert_eq!(fs::read(saves.join("0.celeste")).unwrap(), b"chapitre 3");
    stop(server).await;
}
