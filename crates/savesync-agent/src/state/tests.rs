use std::collections::BTreeMap;
use std::time::{Duration, SystemTime};

use savesync_core::LogicalPath;

use super::*;

fn entry(path: &str, content: &[u8]) -> Entry {
    Entry {
        path: LogicalPath::parse(path).unwrap(),
        sha256: Sha256::digest(content),
        size: content.len() as u64,
        mtime_ms: UnixMillis(1_764_424_800_000),
    }
}

fn link(server: ServerId) -> ServerLink {
    ServerLink {
        url: "https://192.168.1.20:7420".into(),
        fingerprint: CertFingerprint::from_der(b"cert"),
        server_id: server,
        server_name: "Tower".into(),
        device_id: DeviceId::generate(),
        device_name: "PC Salon".into(),
        linked_at_ms: UnixMillis(5),
    }
}

fn version(state: &LocalState, game: &str, name: &str) -> PreparedVersion {
    PreparedVersion {
        game: game.parse().unwrap(),
        game_name: name.into(),
        reason: SnapshotReason::Auto,
        captured_at_ms: UnixMillis(42),
        staging: state.staging_root().join(name),
        entries: vec![entry("<home>/Celeste/0.celeste", b"slot 0")],
        sources: vec![BlobSource {
            sha256: Sha256::digest(b"slot 0"),
            size: 6,
            path: PathBuf::from("/home/deck/Celeste/0.celeste"),
        }],
    }
}

#[test]
fn link_survives_reopening_and_resets_heads_for_another_server() {
    let dir = tempfile::tempdir().unwrap();
    let game: GameKey = "steam:504230".parse().unwrap();
    let first = link(ServerId::generate());
    {
        let state = LocalState::open(dir.path()).unwrap();
        assert_eq!(state.server_link().unwrap(), None);
        state.set_server_link(&first).unwrap();
        state
            .set_head(
                &game,
                &KnownHead {
                    snapshot_id: SnapshotId::generate(),
                    seq: 3,
                    entries: vec![entry("<home>/a", b"a")],
                    updated_at_ms: UnixMillis(9),
                },
            )
            .unwrap();
    }
    let state = LocalState::open(dir.path()).unwrap();
    assert_eq!(state.server_link().unwrap(), Some(first.clone()));
    assert_eq!(state.head(&game).unwrap().unwrap().seq, 3);

    let mut renamed = first.clone();
    renamed.device_name = "Deck".into();
    state.set_server_link(&renamed).unwrap();
    assert!(state.head(&game).unwrap().is_some(), "même serveur : têtes gardées");

    state.set_server_link(&link(ServerId::generate())).unwrap();
    assert_eq!(state.head(&game).unwrap(), None);
    state.clear_server_link().unwrap();
    assert_eq!(state.server_link().unwrap(), None);
}

#[test]
fn hash_cache_matches_size_and_mtime() {
    let dir = tempfile::tempdir().unwrap();
    let state = LocalState::open(dir.path()).unwrap();
    let path = dir.path().join("save.dat");
    let mtime = SystemTime::UNIX_EPOCH + Duration::from_nanos(1_764_424_800_123_456_789);
    let hash = Sha256::digest(b"contenu");
    assert_eq!(state.cached_hash(&path, 7, mtime).unwrap(), None);
    state.store_hash(&path, 7, mtime, &hash).unwrap();
    assert_eq!(state.cached_hash(&path, 7, mtime).unwrap(), Some(hash));
    assert_eq!(state.cached_hash(&path, 8, mtime).unwrap(), None);
    // Windows : les dates n'ont qu'une précision de 100 ns.
    let later = mtime + Duration::from_micros(1);
    assert_eq!(state.cached_hash(&path, 7, later).unwrap(), None);
    let other = Sha256::digest(b"autre");
    state.store_hash(&path, 5, later, &other).unwrap();
    assert_eq!(state.cached_hash(&path, 5, later).unwrap(), Some(other));
    assert_eq!(state.cached_hash(&path, 7, mtime).unwrap(), None);
    let before_epoch = SystemTime::UNIX_EPOCH - Duration::from_secs(10);
    state.store_hash(&path, 1, before_epoch, &hash).unwrap();
    assert_eq!(state.cached_hash(&path, 1, before_epoch).unwrap(), Some(hash));
}

#[test]
fn offline_queue_is_durable_and_ordered() {
    let dir = tempfile::tempdir().unwrap();
    let ids = {
        let state = LocalState::open(dir.path()).unwrap();
        assert_eq!(state.queue_len().unwrap(), 0);
        let a = state.enqueue(&version(&state, "steam:504230", "Celeste")).unwrap();
        let b = state.enqueue(&version(&state, "nonsteam:hades", "Hades")).unwrap();
        let c = state.enqueue(&version(&state, "steam:504230", "Celeste 2")).unwrap();
        (a, b, c)
    };
    let state = LocalState::open(dir.path()).unwrap();
    let queued = state.queued().unwrap();
    assert_eq!(queued.iter().map(|q| q.id).collect::<Vec<_>>(), [ids.0, ids.1, ids.2]);
    assert_eq!(queued[0].version, version(&state, "steam:504230", "Celeste"));
    let celeste = state.queued_for(&"steam:504230".parse().unwrap()).unwrap();
    assert_eq!(celeste.len(), 2);
    assert_eq!(celeste[1].version.game_name, "Celeste 2");

    state.record_attempt(ids.0, "serveur injoignable").unwrap();
    let first = &state.queued().unwrap()[0];
    assert_eq!(first.attempts, 1);
    assert_eq!(first.last_error.as_deref(), Some("serveur injoignable"));

    fs::create_dir_all(&first.version.staging).unwrap();
    state.remove_queued(first).unwrap();
    assert!(!first.version.staging.exists());
    assert_eq!(state.queue_len().unwrap(), 2);
}

#[test]
fn orphan_staging_is_removed_only_when_old() {
    let dir = tempfile::tempdir().unwrap();
    let state = LocalState::open(dir.path()).unwrap();
    let kept = version(&state, "steam:504230", "Celeste");
    state.enqueue(&kept).unwrap();
    let orphan = state.staging_root().join("interrompu");
    for path in [&kept.staging, &orphan] {
        fs::create_dir_all(path).unwrap();
    }
    state.remove_orphan_staging(ORPHAN_STAGING_AGE).unwrap();
    assert!(orphan.exists(), "préparation peut-être en cours");
    state.remove_orphan_staging(Duration::ZERO).unwrap();
    assert!(kept.staging.exists());
    assert!(!orphan.exists());
}

#[test]
fn newer_schema_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    {
        let conn = Connection::open(dir.path().join(DB_FILE)).unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
    }
    assert!(matches!(LocalState::open(dir.path()), Err(StateError::TooNew(99))));
}

#[test]
fn a_game_lock_is_exclusive_until_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let state = LocalState::open(dir.path()).unwrap();
    let other = LocalState::open(dir.path()).unwrap();
    let celeste: GameKey = "steam:504230".parse().unwrap();
    let hades: GameKey = "nonsteam:hades".parse().unwrap();
    let lock = state.try_lock_game(&celeste).unwrap().expect("libre");
    assert!(other.try_lock_game(&celeste).unwrap().is_none(), "déjà pris");
    assert!(state.try_lock_game(&celeste).unwrap().is_none(), "même processus aussi");
    let hades_lock = other.try_lock_game(&hades).unwrap();
    assert!(hades_lock.is_some(), "un jeu ne bloque pas les autres");
    drop(lock);
    assert!(other.try_lock_game(&celeste).unwrap().is_some());
    assert!(dir.path().join("locks/steam_504230.lock").is_file());
}

#[test]
fn a_briefly_held_game_lock_is_waited_for() {
    let dir = tempfile::tempdir().unwrap();
    let state = LocalState::open(dir.path()).unwrap();
    let celeste: GameKey = "steam:504230".parse().unwrap();
    let held = state.try_lock_game(&celeste).unwrap().unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let released = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        drop(held);
    });
    let lock = runtime.block_on(state.lock_game_within(&celeste, Duration::from_secs(5)));
    assert!(lock.unwrap().is_some());
    released.join().unwrap();
    let _kept = state.try_lock_game(&celeste).unwrap();
    let busy = runtime.block_on(state.lock_game_within(&celeste, Duration::from_millis(100)));
    assert!(busy.unwrap().is_none());
}

#[test]
fn forgetting_the_server_keeps_the_queue() {
    let dir = tempfile::tempdir().unwrap();
    let state = LocalState::open(dir.path()).unwrap();
    let game: GameKey = "steam:504230".parse().unwrap();
    state.set_server_link(&link(ServerId::generate())).unwrap();
    state
        .set_head(
            &game,
            &KnownHead {
                snapshot_id: SnapshotId::generate(),
                seq: 1,
                entries: vec![entry("<home>/a", b"a")],
                updated_at_ms: UnixMillis(9),
            },
        )
        .unwrap();
    state.enqueue(&version(&state, "steam:504230", "Celeste")).unwrap();
    state.forget_server().unwrap();
    assert_eq!(state.server_link().unwrap(), None);
    assert_eq!(state.head(&game).unwrap(), None);
    assert_eq!(state.queue_len().unwrap(), 1);
}

fn keys(names: &[&str]) -> BTreeSet<GameKey> {
    names.iter().map(|n| n.parse().unwrap()).collect()
}

fn eligible(names: &[&str], installing: bool) -> BTreeMap<GameKey, bool> {
    names.iter().map(|n| (n.parse().unwrap(), installing)).collect()
}

#[test]
fn the_installed_list_and_games_to_examine_are_noted_together() {
    let dir = tempfile::tempdir().unwrap();
    let state = LocalState::open(dir.path()).unwrap();
    let crimson: GameKey = "steam:3321460".parse().unwrap();
    let hades: GameKey = "steam:1145360".parse().unwrap();
    let both = ["steam:3321460", "steam:1145360"];
    assert!(
        state
            .note_installed_at(&keys(&both[..1]), &eligible(&both[..1], false), UnixMillis(100))
            .unwrap()
            .is_empty(),
        "premier scan : rien n'apparaît"
    );
    assert_eq!(
        state.examination(&crimson).unwrap(),
        None,
        "jeu présent au premier scan"
    );

    state
        .set_head(
            &hades,
            &KnownHead {
                snapshot_id: SnapshotId::generate(),
                seq: 1,
                entries: Vec::new(),
                updated_at_ms: UnixMillis(1),
            },
        )
        .unwrap();
    let appeared = state
        .note_installed_at(&keys(&both), &eligible(&both, false), UnixMillis(200))
        .unwrap();
    assert_eq!(appeared, keys(&both[1..]));
    assert_eq!(state.examination(&hades).unwrap(), None, "version déjà connue ici");

    state
        .note_installed_at(&keys(&[]), &eligible(&[], false), UnixMillis(300))
        .unwrap();
    let appeared = state
        .note_installed_at(&keys(&both[..1]), &eligible(&both[..1], false), UnixMillis(400))
        .unwrap();
    assert_eq!(appeared, keys(&both[..1]));
    let exam = state.examination(&crimson).unwrap().unwrap();
    assert_eq!(exam.t0_ms, 300, "T0 : date de la liste où il manquait");
    assert_eq!(exam.appeared_ms, Some(400), "date du scan où il est apparu");
    assert!(!exam.installing);
    state
        .note_installed_at(&keys(&both[..1]), &eligible(&both[..1], true), UnixMillis(500))
        .unwrap();
    assert!(state.examination(&crimson).unwrap().unwrap().installing);
    let session = Session {
        start_ms: 510,
        end_ms: 520,
        duration_ms: 10,
        complete: true,
    };
    let another = Session {
        start_ms: 60_000,
        end_ms: 70_000,
        duration_ms: 10_000,
        complete: true,
    };
    assert!(state.record_session(&crimson, session).unwrap());
    assert!(state.record_session(&crimson, another).unwrap());
    let exam = state.examination(&crimson).unwrap().unwrap();
    assert_eq!((exam.sessions, exam.session), (2, Some(session)));
    assert!(!state.record_session(&hades, session).unwrap(), "rien à examiner");

    state
        .note_installed_at(&keys(&both[..1]), &eligible(&[], false), UnixMillis(600))
        .unwrap();
    assert_eq!(
        state.examination(&crimson).unwrap(),
        None,
        "plus examinable (ajouté à la main…)"
    );
    state
        .note_installed_at(&keys(&[]), &eligible(&[], false), UnixMillis(700))
        .unwrap();
    state
        .note_installed_at(&keys(&both[..1]), &eligible(&both[..1], false), UnixMillis(800))
        .unwrap();
    state
        .note_installed_at(&keys(&[]), &eligible(&[], false), UnixMillis(900))
        .unwrap();
    assert_eq!(
        state.examination(&crimson).unwrap(),
        None,
        "désinstallé : plus rien à examiner"
    );
}

/// L'option de lancement et l'app notent la liste au même moment : l'apparition est vue une fois, l'examen reste.
#[test]
fn two_processes_noting_at_once_never_lose_the_game_to_examine() {
    let dir = tempfile::tempdir().unwrap();
    let first = LocalState::open(dir.path()).unwrap();
    first
        .note_installed_at(&keys(&[]), &eligible(&[], false), UnixMillis(100))
        .unwrap();
    let game = ["steam:3321460"];
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
    let handles: Vec<_> = (0..2)
        .map(|i| {
            let (path, barrier) = (dir.path().to_path_buf(), std::sync::Arc::clone(&barrier));
            std::thread::spawn(move || {
                let state = LocalState::open(&path).unwrap();
                barrier.wait();
                state
                    .note_installed_at(&keys(&game), &eligible(&game, false), UnixMillis(200 + i))
                    .unwrap()
                    .len()
            })
        })
        .collect();
    let seen: usize = handles.into_iter().map(|h| h.join().unwrap()).sum();
    assert_eq!(seen, 1, "une seule apparition");
    let exam = first.examination(&game[0].parse().unwrap()).unwrap().unwrap();
    assert_eq!(exam.t0_ms, 100);
}

#[test]
fn a_set_aside_closes_the_examination_and_goes_with_the_server() {
    let dir = tempfile::tempdir().unwrap();
    let state = LocalState::open(dir.path()).unwrap();
    let server = ServerId::generate();
    state.set_server_link(&link(server)).unwrap();
    let game: GameKey = "steam:3321460".parse().unwrap();
    state
        .note_installed_at(&keys(&[]), &eligible(&[], false), UnixMillis(1))
        .unwrap();
    state
        .note_installed_at(
            &keys(&["steam:3321460"]),
            &eligible(&["steam:3321460"], false),
            UnixMillis(2),
        )
        .unwrap();
    assert!(state.examination(&game).unwrap().is_some());
    let copy = dir.path().join("kept/steam_3321460/copie");
    std::fs::create_dir_all(&copy).unwrap();
    let aside = SetAside {
        snapshot_id: Some(SnapshotId::generate()),
        seq: 42,
        kind: AsideKind::Leftovers,
        copy: Some(copy.clone()),
        files_modified_ms: Some(3),
        until_ms: 4,
        at_ms: 5,
    };
    state.record_set_aside(&game, &aside).unwrap();
    assert_eq!(state.set_aside(&game).unwrap(), Some(aside.clone()));
    assert_eq!(state.examination(&game).unwrap(), None);
    let gone: GameKey = "steam:1145360".parse().unwrap();
    let without_copy = SetAside {
        copy: Some(dir.path().join("absente")),
        ..aside.clone()
    };
    state.record_set_aside(&gone, &without_copy).unwrap();
    state.note_server_time(UnixMillis(7)).unwrap();

    state.set_server_link(&link(ServerId::generate())).unwrap();
    assert_eq!(
        state.set_aside(&game).unwrap(),
        Some(SetAside {
            snapshot_id: None,
            ..aside
        }),
        "un autre serveur ne connaît pas la version : la copie reste reprenable"
    );
    assert_eq!(state.set_aside(&gone).unwrap(), None, "ni copie ni version");
    assert_eq!(state.server_time().unwrap(), None, "heure de l'ancien serveur oubliée");
}

#[test]
fn the_same_session_seen_by_the_launch_option_and_the_app_counts_once() {
    let dir = tempfile::tempdir().unwrap();
    let state = LocalState::open(dir.path()).unwrap();
    let game: GameKey = "steam:940230".parse().unwrap();
    state
        .note_installed_at(&keys(&[]), &eligible(&[], false), UnixMillis(1))
        .unwrap();
    state
        .note_installed_at(
            &keys(&["steam:940230"]),
            &eligible(&["steam:940230"], false),
            UnixMillis(2),
        )
        .unwrap();
    let by_run = Session {
        start_ms: 10_000,
        end_ms: 190_000,
        duration_ms: 180_000,
        complete: true,
    };
    let by_app = Session {
        start_ms: 8_000,
        end_ms: 192_000,
        duration_ms: 184_000,
        complete: false,
    };
    state.record_session(&game, by_run).unwrap();
    state.record_session(&game, by_app).unwrap();
    let exam = state.examination(&game).unwrap().unwrap();
    assert_eq!(exam.sessions, 1, "à 2 s près, une seule partie");
    assert_eq!(
        exam.session,
        Some(Session {
            start_ms: 8_000,
            end_ms: 192_000,
            duration_ms: 184_000,
            complete: true,
        })
    );
    let later = Session {
        start_ms: 300_000,
        end_ms: 400_000,
        duration_ms: 100_000,
        complete: true,
    };
    state.record_session(&game, later).unwrap();
    assert_eq!(
        state.examination(&game).unwrap().unwrap().sessions,
        2,
        "une autre partie"
    );
}
