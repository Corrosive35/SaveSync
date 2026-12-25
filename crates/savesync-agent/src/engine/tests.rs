use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use savesync_core::pairing::CertFingerprint;
use savesync_core::{GameKey, LogicalPath};

use super::*;
use crate::detect::{Confidence, DetectedGame, EnvKind, GameSource, SaveFile};

pub(crate) fn fake_game(key: &str, files: &[(&str, &Path)]) -> DetectedGame {
    DetectedGame {
        key: key.parse::<GameKey>().unwrap(),
        name: "Celeste".into(),
        source: GameSource::Steam,
        installed: true,
        steam_cloud: false,
        steam_appid: Some(504230),
        steam_root: PathBuf::new(),
        install_dir: None,
        proton_prefix: None,
        manifest_titles: Vec::new(),
        registry_ignored: false,
        confidence: Confidence::Manifest,
        files: files
            .iter()
            .map(|(logical, path)| SaveFile {
                logical: LogicalPath::parse(logical).unwrap(),
                path: path.to_path_buf(),
                size: fs::metadata(path).map(|m| m.len()).unwrap_or_default(),
                modified: None,
                origin: Confidence::Manifest,
                env: EnvKind::LinuxNative,
            })
            .collect(),
        save_locations: Vec::new(),
        truncated: false,
        key_collision: false,
        suggested_key: None,
        classes: Default::default(),
        foreign_prefixes: Vec::new(),
        cloud: Default::default(),
        pending_prefix: None,
        shared: Default::default(),
        incomplete: false,
        aliases: Vec::new(),
    }
}

/// Date ancienne : le fichier n'est plus « à risque » et son empreinte peut aller en cache.
pub(crate) fn write_old(path: &Path, content: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
}

#[test]
fn conflict_only_after_a_moved_head_with_different_content() {
    use SnapshotReason::*;
    assert_eq!(after_head_moved(Auto, false), AfterHeadMoved::Conflict);
    assert_eq!(after_head_moved(Manual, false), AfterHeadMoved::Conflict);
    assert_eq!(after_head_moved(Auto, true), AfterHeadMoved::Adopt);
    assert_eq!(after_head_moved(Manual, true), AfterHeadMoved::Adopt);
    assert_eq!(after_head_moved(Conflict, false), AfterHeadMoved::GiveUp);
    assert_eq!(after_head_moved(PreRestore, false), AfterHeadMoved::GiveUp);
}

#[test]
fn skipped_games_touch_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let state = Arc::new(LocalState::open(&dir.path().join("state")).unwrap());
    let client = ServerClient::new("https://127.0.0.1:1", CertFingerprint::from_der(b"x")).unwrap();
    let engine = Engine::new(Arc::clone(&state), client);
    let save = dir.path().join("save.dat");
    write_old(&save, b"slot");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    let mut collision = fake_game("nonsteam:celeste", &[("<home>/save.dat", &save)]);
    collision.key_collision = true;
    let mut truncated = fake_game("steam:504230", &[("<home>/save.dat", &save)]);
    truncated.truncated = true;
    let mut empty = fake_game("steam:504230", &[]);
    empty.steam_cloud = true;
    for (game, reason) in [
        (collision, SkipReason::KeyCollision),
        (truncated, SkipReason::TooManyFiles),
        (empty, SkipReason::NoSaves),
    ] {
        let outcome = runtime.block_on(engine.backup(&game, SnapshotReason::Manual)).unwrap();
        assert_eq!(outcome, BackupOutcome::Skipped(reason));
    }
    assert_eq!(state.queue_len().unwrap(), 0);
}

#[test]
fn offline_backup_stays_queued_without_duplicates() {
    let dir = tempfile::tempdir().unwrap();
    let state = Arc::new(LocalState::open(&dir.path().join("state")).unwrap());
    let client = ServerClient::new("https://127.0.0.1:1", CertFingerprint::from_der(b"x"))
        .unwrap()
        .with_token(savesync_core::pairing::DeviceToken::from_bytes([1; 32]));
    let engine = Engine::new(Arc::clone(&state), client);
    let save = dir.path().join("Celeste/0.celeste");
    write_old(&save, b"slot 0");
    let game = fake_game("steam:504230", &[("<home>/Celeste/0.celeste", &save)]);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    assert_eq!(
        runtime.block_on(engine.backup(&game, SnapshotReason::Auto)).unwrap(),
        BackupOutcome::Skipped(SkipReason::Examining),
        "sans base ni serveur, sans partie jouée : la vérification décidera"
    );
    state.note_played_here(&game.key).unwrap();
    let outcome = runtime.block_on(engine.backup(&game, SnapshotReason::Auto)).unwrap();
    assert!(matches!(outcome, BackupOutcome::Queued { .. }), "{outcome:?}");
    let queued = state.queued().unwrap();
    assert_eq!(queued.len(), 1);
    assert_eq!(queued[0].attempts, 1);
    let staged = queued[0].version.staged_path(&Sha256::digest(b"slot 0"));
    assert_eq!(fs::read(&staged).unwrap(), b"slot 0");

    let again = runtime.block_on(engine.backup(&game, SnapshotReason::Auto)).unwrap();
    assert!(matches!(again, BackupOutcome::Queued { .. }), "{again:?}");
    assert_eq!(
        state.queue_len().unwrap(),
        1,
        "même contenu : pas de deuxième version en file"
    );

    write_old(&save, b"slot 0, chapitre 2");
    runtime.block_on(engine.backup(&game, SnapshotReason::Auto)).unwrap();
    assert_eq!(state.queue_len().unwrap(), 2);

    // Le jeu réécrit la save d'origine : la version en file garde sa copie figée.
    fs::write(&save, b"autre chose").unwrap();
    assert_eq!(fs::read(&staged).unwrap(), b"slot 0");

    let report = runtime.block_on(engine.flush_queue()).unwrap();
    assert!(report.sent.is_empty());
    assert!(report.waiting.as_ref().is_some_and(ClientError::is_unreachable));
    assert_eq!(report.remaining, 2);
}

#[test]
fn a_game_being_restored_is_not_backed_up() {
    let dir = tempfile::tempdir().unwrap();
    let state = Arc::new(LocalState::open(&dir.path().join("state")).unwrap());
    let client = ServerClient::new("https://127.0.0.1:1", CertFingerprint::from_der(b"x")).unwrap();
    let engine = Engine::new(Arc::clone(&state), client);
    let save = dir.path().join("save.dat");
    write_old(&save, b"slot");
    let game = fake_game("steam:504230", &[("<home>/save.dat", &save)]);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let lock = state.try_lock_game(&game.key).unwrap().unwrap();
    let outcome = runtime.block_on(engine.backup(&game, SnapshotReason::Manual)).unwrap();
    assert_eq!(outcome, BackupOutcome::Skipped(SkipReason::Busy));
    assert_eq!(state.queue_len().unwrap(), 0);
    drop(lock);
    let outcome = runtime.block_on(engine.backup(&game, SnapshotReason::Manual)).unwrap();
    assert!(matches!(outcome, BackupOutcome::Queued { .. }), "{outcome:?}");
}

#[test]
fn a_refusal_of_rights_keeps_the_version_waiting_and_the_device_linked() {
    let api = |status: u16, code: ErrorCode| ClientError::Api {
        status,
        body: savesync_core::api::ErrorBody::new(code, "refus"),
    };
    let forbidden = api(403, ErrorCode::Forbidden);
    assert!(!forbidden.needs_user(), "un 403 ne délie pas l'appareil");
    assert!(
        matches!(Failure::from(forbidden), Failure::Refused(_)),
        "la version reste en file, sans retenir les autres jeux"
    );
    assert!(matches!(
        Failure::from(api(422, ErrorCode::InvalidManifest)),
        Failure::Refused(_)
    ));
    assert!(api(401, ErrorCode::Unauthorized).needs_user());
    assert!(matches!(
        Failure::from(api(401, ErrorCode::Unauthorized)),
        Failure::Wait(_)
    ));
    assert!(matches!(Failure::from(api(503, ErrorCode::Internal)), Failure::Wait(_)));
    assert!(
        matches!(Failure::from(api(422, ErrorCode::HashMismatch)), Failure::Drop(_)),
        "copie abîmée en préparation : la prochaine sauvegarde la refait"
    );
}
