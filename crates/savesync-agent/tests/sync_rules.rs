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
        limits: launch::Limits {
            prepare: Duration::from_secs(2),
            transfer: Duration::from_secs(2),
            ..launch::Limits::default()
        },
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

#[cfg(unix)]
fn launcher_for(
    linked: &Linked,
    tree: Arc<SteamTree>,
    limits: savesync_agent::launch::Limits,
) -> savesync_agent::launch::Launcher {
    let client = linked.engine.client().clone();
    let manifest = Arc::new(manifest());
    let scan_tree = Arc::clone(&tree);
    savesync_agent::launch::Launcher {
        host: tree.host(),
        state: Arc::clone(&linked.state),
        connect: Box::new(move || Ok(client)),
        scan: Arc::new(move || scan_tree.scan(&manifest)),
        limits,
    }
}

#[cfg(unix)]
fn play(save: &std::path::Path, seen: &std::path::Path, write: Option<&str>) -> savesync_agent::launch::LaunchRequest {
    let mut script = format!("cat '{}' > '{}'", save.display(), seen.display());
    if let Some(content) = write {
        script.push_str(&format!("; printf '{content}' > '{}'", save.display()));
    }
    savesync_agent::launch::LaunchRequest {
        game: Some("Celeste".into()),
        command: vec!["sh".into(), "-c".into(), script.into()],
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_game_launched_after_another_device_played_continues_its_part_without_conflict() {
    use savesync_agent::launch;

    let root = tempfile::tempdir().unwrap();
    let (server, pc, pc_tree, deck, deck_tree) = two_devices(root.path()).await;
    write_old(&celeste_saves(&pc_tree).join("0.celeste"), b"chapitre 2");
    backup(&pc, &pc_tree, SnapshotReason::Auto).await;
    let head = versions(&deck, CELESTE).await[0].id;

    let save = celeste_saves(&deck_tree).join("0.celeste");
    let seen = root.path().join("vu-par-le-jeu");
    let tree = Arc::new(deck_tree);
    let code = launch::run(
        launcher_for(&deck, tree, launch::Limits::default()),
        play(&save, &seen, Some("chapitre 3")),
    )
    .await;
    assert_eq!(code, 0);
    assert_eq!(fs::read(&seen).unwrap(), b"chapitre 2", "récupérée avant le jeu");
    let all = versions(&deck, CELESTE).await;
    assert_eq!(all[0].parent, Some(head), "la partie continue la tête");
    assert!(all.iter().all(|v| v.reason != SnapshotReason::Conflict));
    assert!(deck.state.pending_pulls().unwrap().is_empty());
    assert_eq!(deck.state.launch_session(&CELESTE.parse().unwrap()).unwrap(), None);
    stop(server).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_retrieval_that_takes_too_long_writes_nothing_and_waits_for_after_the_game() {
    use savesync_agent::launch;
    use savesync_agent::state::SessionKind;

    let root = tempfile::tempdir().unwrap();
    let (server, pc, pc_tree, deck, deck_tree) = two_devices(root.path()).await;
    write_old(&celeste_saves(&pc_tree).join("0.celeste"), b"chapitre 2");
    backup(&pc, &pc_tree, SnapshotReason::Auto).await;
    let head = versions(&deck, CELESTE).await[0].id;

    let save = celeste_saves(&deck_tree).join("0.celeste");
    let seen = root.path().join("vu-par-le-jeu");
    let tree = Arc::new(deck_tree);
    let limits = launch::Limits {
        transfer: Duration::from_millis(1),
        ..launch::Limits::default()
    };
    let code = launch::run(launcher_for(&deck, Arc::clone(&tree), limits), play(&save, &seen, None)).await;
    assert_eq!(code, 0);
    assert_eq!(fs::read(&seen).unwrap(), b"chapitre 1", "lancé sans attendre");
    assert_eq!(fs::read(&save).unwrap(), b"chapitre 1", "rien d'écrit");
    let key: GameKey = CELESTE.parse().unwrap();
    let pending = deck.state.pending_pull(&key).unwrap().expect("récupération notée");
    assert_eq!(pending.snapshot_id, head);
    assert_eq!(pending.reason, "le téléchargement a pris trop de temps");
    let session = deck.state.launch_session(&key).unwrap().unwrap();
    assert_eq!(
        (session.kind, session.device.as_deref()),
        (SessionKind::Stale, Some("PC Salon"))
    );

    let mut checker = Checker::new();
    let report = check(&deck, &tree, &mut checker).await;
    assert!(
        matches!(outcome(&report, CELESTE), Some(Ok(SyncOutcome::Retrieved(_)))),
        "{:?}",
        report.outcomes
    );
    assert_eq!(fs::read(&save).unwrap(), b"chapitre 2", "mise en place après la partie");
    assert_eq!(deck.state.pending_pull(&key).unwrap(), None);
    stop(server).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn an_unreachable_server_lets_the_game_start_at_once() {
    use savesync_agent::launch;
    use savesync_agent::state::SessionKind;

    let root = tempfile::tempdir().unwrap();
    let (server, _pc, _pc_tree, deck, deck_tree) = two_devices(root.path()).await;
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = closed.local_addr().unwrap().port();
    drop(closed);
    let link = deck.state.server_link().unwrap().unwrap();
    let token = savesync_agent::state::TokenStore::file_only(deck.state.dir())
        .load(&link.device_id)
        .unwrap()
        .unwrap();
    let tree = Arc::new(deck_tree);
    let mut launcher = launcher_for(&deck, Arc::clone(&tree), launch::Limits::default());
    launcher.connect = Box::new(move || {
        savesync_agent::client::ServerClient::new(format!("https://127.0.0.1:{port}"), link.fingerprint)
            .map(|client| client.with_token(token))
            .map_err(|e| e.to_string())
    });
    let save = celeste_saves(&tree).join("0.celeste");
    let seen = root.path().join("vu-par-le-jeu");
    let started = std::time::Instant::now();
    let code = launch::run(launcher, play(&save, &seen, None)).await;
    assert_eq!(code, 0);
    assert!(fs::read(&seen).is_ok());
    let session = deck.state.launch_session(&CELESTE.parse().unwrap()).unwrap().unwrap();
    assert_eq!(session.kind, SessionKind::Offline);
    assert!(started.elapsed() < Duration::from_secs(6), "{:?}", started.elapsed());
    stop(server).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_just_written_by_another_program_delays_the_retrieval() {
    let root = tempfile::tempdir().unwrap();
    let (server, pc, pc_tree, deck, deck_tree) = two_devices(root.path()).await;
    write_old(&celeste_saves(&pc_tree).join("0.celeste"), b"chapitre 2");
    backup(&pc, &pc_tree, SnapshotReason::Auto).await;

    let save = celeste_saves(&deck_tree).join("0.celeste");
    let touch = |at: std::time::SystemTime| {
        fs::File::options()
            .write(true)
            .open(&save)
            .unwrap()
            .set_modified(at)
            .unwrap();
    };
    touch(std::time::SystemTime::now() - Duration::from_secs(30));
    let mut checker = Checker::new();
    let report = check(&deck, &deck_tree, &mut checker).await;
    assert!(
        matches!(
            outcome(&report, CELESTE),
            Some(Ok(SyncOutcome::Held(savesync_agent::sync::Hold::RecentWrite)))
        ),
        "{:?}",
        report.outcomes
    );
    assert_eq!(fs::read(&save).unwrap(), b"chapitre 1");
    let key: GameKey = CELESTE.parse().unwrap();
    assert_eq!(
        deck.state.pending_pull(&key).unwrap().unwrap().reason,
        "le jeu vient d'écrire ses sauvegardes"
    );

    touch(std::time::SystemTime::now() + Duration::from_secs(3600));
    let mut checker = Checker::new();
    let report = check(&deck, &deck_tree, &mut checker).await;
    assert!(
        matches!(outcome(&report, CELESTE), Some(Ok(SyncOutcome::Retrieved(_)))),
        "date future : pas de retenue sans fin {:?}",
        report.outcomes
    );
    assert_eq!(fs::read(&save).unwrap(), b"chapitre 2");
    assert_eq!(deck.state.pending_pull(&key).unwrap(), None);
    stop(server).await;
}

/// C n'a rien joué depuis l'ancêtre commun d'un conflit non départagé, que B a continué : il prend la tête. A, dont la
/// partie est l'un des deux côtés, reste retenu.
#[tokio::test(flavor = "multi_thread")]
async fn a_device_two_versions_behind_an_open_review_still_takes_the_head() {
    let root = tempfile::tempdir().unwrap();
    let (server, a, a_tree, b, b_tree) = two_devices(root.path()).await;
    let c = link(&server, "C").await;
    let c_tree = SteamTree::new(&c.dir.path().join("home"));
    c_tree.game(504230, "Celeste");
    check(&c, &c_tree, &mut Checker::new()).await;

    write_old(&celeste_saves(&a_tree).join("0.celeste"), b"partie de A");
    backup(&a, &a_tree, SnapshotReason::Auto).await;
    write_old(&celeste_saves(&b_tree).join("0.celeste"), b"partie de B");
    backup(&b, &b_tree, SnapshotReason::Auto).await;
    write_old(&celeste_saves(&b_tree).join("0.celeste"), b"suite de B");
    backup(&b, &b_tree, SnapshotReason::Auto).await;
    let key: GameKey = CELESTE.parse().unwrap();
    assert!(c.engine.client().game(&key).await.unwrap().unwrap().needs_review);

    let report = check(&c, &c_tree, &mut Checker::new()).await;
    assert!(
        matches!(outcome(&report, CELESTE), Some(Ok(SyncOutcome::Retrieved(_)))),
        "{:?}",
        report.outcomes
    );
    assert_eq!(
        fs::read(celeste_saves(&c_tree).join("0.celeste")).unwrap(),
        b"suite de B"
    );

    let report = check(&a, &a_tree, &mut Checker::new()).await;
    assert!(
        matches!(
            outcome(&report, CELESTE),
            Some(Ok(SyncOutcome::Held(savesync_agent::sync::Hold::Review)))
        ),
        "{:?}",
        report.outcomes
    );
    assert_eq!(
        fs::read(celeste_saves(&a_tree).join("0.celeste")).unwrap(),
        b"partie de A"
    );
    stop(server).await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_pending_part_is_forgotten_once_the_base_reaches_the_head() {
    use savesync_agent::launch;

    let root = tempfile::tempdir().unwrap();
    let (server, pc, pc_tree, deck, deck_tree) = two_devices(root.path()).await;
    write_old(&celeste_saves(&pc_tree).join("0.celeste"), b"chapitre 2");
    backup(&pc, &pc_tree, SnapshotReason::Auto).await;
    let save = celeste_saves(&deck_tree).join("0.celeste");
    let seen = root.path().join("vu-par-le-jeu");
    let tree = Arc::new(deck_tree);
    let limits = launch::Limits {
        transfer: Duration::from_millis(1),
        ..launch::Limits::default()
    };
    launch::run(
        launcher_for(&deck, Arc::clone(&tree), limits),
        play(&save, &seen, Some("chapitre 1 bis")),
    )
    .await;
    let key: GameKey = CELESTE.parse().unwrap();
    assert_eq!(
        deck.state.pending_pull(&key).unwrap(),
        None,
        "partie d'ici envoyée : plus rien en attente"
    );
    assert_eq!(deck.state.launch_session(&key).unwrap(), None);

    let mine = deck.state.head(&key).unwrap().unwrap().snapshot_id;
    let games = tree.scan(&manifest());
    Syncer::new(&deck.engine, tree.host(), idle())
        .keep_version(find(&games, CELESTE), mine)
        .await
        .unwrap();
    check(&deck, &tree, &mut Checker::new()).await;
    assert_eq!(deck.state.pending_pull(&key).unwrap(), None);
    stop(server).await;
}

/// Un téléchargement de l'app tient le verrou du jeu sans avancer : le jeu part, avec sa propre raison.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_game_held_by_another_saving_task_starts_with_its_own_reason() {
    use savesync_agent::launch;

    let root = tempfile::tempdir().unwrap();
    let (server, pc, pc_tree, deck, deck_tree) = two_devices(root.path()).await;
    write_old(&celeste_saves(&pc_tree).join("0.celeste"), b"chapitre 2");
    backup(&pc, &pc_tree, SnapshotReason::Auto).await;
    let key: GameKey = CELESTE.parse().unwrap();
    let lock = deck.state.try_lock_game(&key).unwrap().unwrap();
    let save = celeste_saves(&deck_tree).join("0.celeste");
    let seen = root.path().join("vu-par-le-jeu");
    let limits = launch::Limits {
        stall: Duration::from_secs(1),
        ..launch::Limits::default()
    };
    let code = launch::run(
        launcher_for(&deck, Arc::new(deck_tree), limits),
        play(&save, &seen, None),
    )
    .await;
    drop(lock);
    assert_eq!(code, 0);
    assert_eq!(fs::read(&seen).unwrap(), b"chapitre 1");
    assert_eq!(
        deck.state.pending_pull(&key).unwrap().unwrap().reason,
        "SaveSync s'occupait déjà de ce jeu"
    );
    let progress = launch::read_progress(deck.state.dir()).unwrap();
    assert_eq!(progress.phase, launch::LaunchPhase::Failed);
    stop(server).await;
}
