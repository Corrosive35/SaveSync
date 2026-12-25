use std::sync::atomic::{AtomicU32, Ordering};

use savesync_core::SnapshotId;

use super::*;
use crate::engine::tests::{fake_game, write_old};
use crate::state::KnownHead;

fn options() -> PrepareOptions {
    PrepareOptions {
        attempts: 3,
        retry_delay: Duration::from_millis(1),
        racy_window: Duration::from_secs(2),
    }
}

fn ready(preparation: Preparation) -> PreparedVersion {
    match preparation {
        Preparation::Ready(version) => version,
        Preparation::Unchanged => panic!("version attendue"),
    }
}

fn staged_files(version: &PreparedVersion) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(&version.staging)
        .map(|dir| {
            dir.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

fn mark_sent(state: &LocalState, version: &PreparedVersion) {
    state
        .set_head(
            &version.game,
            &KnownHead {
                snapshot_id: SnapshotId::generate(),
                seq: 1,
                entries: version.entries.clone(),
                updated_at_ms: UnixMillis::now(),
            },
        )
        .unwrap();
    remove_staging(&version.staging);
}

#[test]
fn first_preparation_freezes_every_file_once() {
    let dir = tempfile::tempdir().unwrap();
    let state = LocalState::open(&dir.path().join("state")).unwrap();
    let saves = dir.path().join("saves");
    write_old(&saves.join("b.sav"), b"meme contenu");
    write_old(&saves.join("a.sav"), b"meme contenu");
    write_old(&saves.join("settings.ini"), b"volume=3");
    let game = fake_game(
        "steam:504230",
        &[
            ("<home>/saves/b.sav", &saves.join("b.sav")),
            ("<home>/saves/a.sav", &saves.join("a.sav")),
            ("<home>/saves/settings.ini", &saves.join("settings.ini")),
        ],
    );
    let version = ready(prepare(&state, &game, SnapshotReason::Manual, &options(), &no_hook).unwrap());
    let paths: Vec<&str> = version.entries.iter().map(|e| e.path.as_str()).collect();
    assert_eq!(
        paths,
        ["<home>/saves/a.sav", "<home>/saves/b.sav", "<home>/saves/settings.ini"]
    );
    assert_eq!(version.reason, SnapshotReason::Manual);
    assert!(version.entries.iter().all(|e| version.owns(e)));
    let same = Sha256::digest(b"meme contenu");
    let mut expected = vec![same.to_hex(), Sha256::digest(b"volume=3").to_hex()];
    expected.sort();
    assert_eq!(staged_files(&version), expected);
    assert_eq!(fs::read(version.staged_path(&same)).unwrap(), b"meme contenu");
    assert_eq!(version.entries[0].size, 12);
}

#[test]
fn unchanged_saves_are_neither_copied_nor_versioned() {
    let dir = tempfile::tempdir().unwrap();
    let state = LocalState::open(&dir.path().join("state")).unwrap();
    let (a, b) = (dir.path().join("a.sav"), dir.path().join("b.sav"));
    write_old(&a, b"slot a");
    write_old(&b, b"slot b");
    let game = fake_game("steam:504230", &[("<home>/a.sav", &a), ("<home>/b.sav", &b)]);
    let first = ready(prepare(&state, &game, SnapshotReason::Auto, &options(), &no_hook).unwrap());
    mark_sent(&state, &first);

    let copies = AtomicU32::new(0);
    let counting = |_: &Path, _: u32| {
        copies.fetch_add(1, Ordering::Relaxed);
    };
    let again = prepare(&state, &game, SnapshotReason::Auto, &options(), &counting).unwrap();
    assert!(matches!(again, Preparation::Unchanged));
    assert_eq!(copies.load(Ordering::Relaxed), 0, "empreintes reprises du cache");
    assert_eq!(fs::read_dir(state.staging_root()).unwrap().count(), 0);

    write_old(&b, b"slot b, plus loin");
    let changed = ready(prepare(&state, &game, SnapshotReason::Auto, &options(), &counting).unwrap());
    assert_eq!(copies.load(Ordering::Relaxed), 1);
    assert_eq!(staged_files(&changed), [Sha256::digest(b"slot b, plus loin").to_hex()]);
    assert_eq!(changed.sources.len(), 2);
    let kept = changed.sources.iter().find(|s| s.path == a).unwrap();
    assert_eq!(kept.sha256, Sha256::digest(b"slot a"));
    let elsewhere = Entry {
        path: "<home>/Autre/c.sav".parse().unwrap(),
        ..changed.entries[0].clone()
    };
    assert!(
        !changed.owns(&elsewhere),
        "même contenu, mais repris d'un autre appareil"
    );
}

#[test]
fn rewriting_identical_content_creates_no_version() {
    let dir = tempfile::tempdir().unwrap();
    let state = LocalState::open(&dir.path().join("state")).unwrap();
    let save = dir.path().join("save.dat");
    write_old(&save, b"progression");
    let game = fake_game("steam:504230", &[("<home>/save.dat", &save)]);
    let first = ready(prepare(&state, &game, SnapshotReason::Auto, &options(), &no_hook).unwrap());
    mark_sent(&state, &first);
    fs::write(&save, b"progression").unwrap();
    let again = prepare(&state, &game, SnapshotReason::Auto, &options(), &no_hook).unwrap();
    assert!(matches!(again, Preparation::Unchanged));
}

#[test]
fn a_file_modified_during_the_copy_is_copied_again() {
    let dir = tempfile::tempdir().unwrap();
    let state = LocalState::open(&dir.path().join("state")).unwrap();
    let save = dir.path().join("save.dat");
    write_old(&save, b"avant");
    let game = fake_game("steam:504230", &[("<home>/save.dat", &save)]);
    let writer = |path: &Path, attempt: u32| {
        if attempt == 1 {
            fs::write(path, b"le jeu vient d'ecrire").unwrap();
        }
    };
    let version = ready(prepare(&state, &game, SnapshotReason::Auto, &options(), &writer).unwrap());
    let fresh = Sha256::digest(b"le jeu vient d'ecrire");
    assert_eq!(version.entries[0].sha256, fresh);
    assert_eq!(version.entries[0].size, 21);
    assert_eq!(staged_files(&version), [fresh.to_hex()], "aucune copie à moitié gardée");
    assert_eq!(
        state
            .cached_hash(&save, 21, fs::metadata(&save).unwrap().modified().unwrap())
            .unwrap(),
        None,
        "fichier tout juste écrit : pas de cache"
    );
}

#[test]
fn a_file_that_keeps_changing_gives_no_version() {
    let dir = tempfile::tempdir().unwrap();
    let state = LocalState::open(&dir.path().join("state")).unwrap();
    let (stable, busy) = (dir.path().join("stable.dat"), dir.path().join("busy.dat"));
    write_old(&stable, b"stable");
    write_old(&busy, b"x");
    let game = fake_game(
        "steam:504230",
        &[("<home>/stable.dat", &stable), ("<home>/busy.dat", &busy)],
    );
    let always = |path: &Path, attempt: u32| {
        if path.ends_with("busy.dat") {
            fs::write(path, "x".repeat(attempt as usize + 1)).unwrap();
        }
    };
    let error = prepare(&state, &game, SnapshotReason::Auto, &options(), &always).unwrap_err();
    assert!(
        matches!(&error, EngineError::FileBusy(path) if path == &busy),
        "{error:?}"
    );
    assert_eq!(fs::read_dir(state.staging_root()).unwrap().count(), 0);
    assert_eq!(state.queue_len().unwrap(), 0);
}

#[test]
fn old_files_go_to_the_hash_cache_and_vanished_ones_are_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let state = LocalState::open(&dir.path().join("state")).unwrap();
    let (kept, gone) = (dir.path().join("kept.dat"), dir.path().join("gone.dat"));
    write_old(&kept, b"garde");
    write_old(&gone, b"parti");
    let game = fake_game(
        "steam:504230",
        &[("<home>/kept.dat", &kept), ("<home>/gone.dat", &gone)],
    );
    fs::remove_file(&gone).unwrap();
    let version = ready(prepare(&state, &game, SnapshotReason::Auto, &options(), &no_hook).unwrap());
    assert_eq!(version.entries.len(), 1);
    let metadata = fs::metadata(&kept).unwrap();
    assert_eq!(
        state
            .cached_hash(&kept, metadata.len(), metadata.modified().unwrap())
            .unwrap(),
        Some(Sha256::digest(b"garde"))
    );
}

#[test]
fn copy_and_hash_matches_the_source() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("big.sav");
    let data: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    fs::write(&source, &data).unwrap();
    let dest = dir.path().join("copy");
    assert_eq!(
        copy_and_hash(&source, &dest).unwrap(),
        (Sha256::digest(&data), data.len() as u64)
    );
    assert_eq!(fs::read(&dest).unwrap(), data);
}

fn unreal(dir: &Path, settings: &[u8], log: bool) -> DetectedGame {
    let saved = dir.join("Saved");
    write_old(&saved.join("SaveGames/0.sav"), b"partie");
    write_old(&saved.join("Config/Windows/GameUserSettings.ini"), settings);
    let mut files = vec![
        ("<home>/Jeu/Saved/SaveGames/0.sav", saved.join("SaveGames/0.sav")),
        (
            "<home>/Jeu/Saved/Config/Windows/GameUserSettings.ini",
            saved.join("Config/Windows/GameUserSettings.ini"),
        ),
    ];
    if log {
        write_old(&saved.join("Logs/Jeu.log"), b"journal");
        files.push(("<home>/Jeu/Saved/Logs/Jeu.log", saved.join("Logs/Jeu.log")));
    }
    let refs: Vec<(&str, &Path)> = files.iter().map(|(l, p)| (*l, p.as_path())).collect();
    fake_game("steam:1", &refs)
}

#[test]
fn a_beta4_base_with_a_log_raises_no_wave_after_the_update() {
    let dir = tempfile::tempdir().unwrap();
    let state = LocalState::open(&dir.path().join("state")).unwrap();
    let old = unreal(&dir.path().join("a"), b"1080p", true);
    let sent = ready(prepare(&state, &old, SnapshotReason::Manual, &options(), &no_hook).unwrap());
    mark_sent(&state, &sent);
    state
        .set_setting("sync.device_local_sent.steam:1", &UnixMillis::now().0.to_string())
        .unwrap();

    let now = unreal(&dir.path().join("b"), b"4k", false);
    assert!(matches!(
        prepare(&state, &now, SnapshotReason::Auto, &options(), &no_hook).unwrap(),
        Preparation::Unchanged
    ));
}

#[test]
fn a_device_setting_alone_is_sent_once_a_day() {
    let dir = tempfile::tempdir().unwrap();
    let state = LocalState::open(&dir.path().join("state")).unwrap();
    let first = unreal(&dir.path().join("a"), b"1080p", false);
    mark_sent(
        &state,
        &ready(prepare(&state, &first, SnapshotReason::Auto, &options(), &no_hook).unwrap()),
    );

    let changed = unreal(&dir.path().join("b"), b"4k", false);
    let once = ready(prepare(&state, &changed, SnapshotReason::Auto, &options(), &no_hook).unwrap());
    remove_staging(&once.staging);
    let other = unreal(&dir.path().join("c"), b"1440p", false);
    assert!(
        matches!(
            prepare(&state, &other, SnapshotReason::Auto, &options(), &no_hook).unwrap(),
            Preparation::Unchanged
        ),
        "pas deux envois le même jour"
    );
    let yesterday = UnixMillis::now().0 - 25 * 3600 * 1000;
    state
        .set_setting("sync.device_local_sent.steam:1", &yesterday.to_string())
        .unwrap();
    assert!(matches!(
        prepare(&state, &other, SnapshotReason::Auto, &options(), &no_hook).unwrap(),
        Preparation::Ready(_)
    ));
}

#[test]
fn a_device_that_lacks_the_setting_never_sends_its_absence() {
    let dir = tempfile::tempdir().unwrap();
    let state = LocalState::open(&dir.path().join("state")).unwrap();
    let with = unreal(&dir.path().join("b"), b"4k", false);
    mark_sent(
        &state,
        &ready(prepare(&state, &with, SnapshotReason::Auto, &options(), &no_hook).unwrap()),
    );
    let saves = dir.path().join("a/Saved/SaveGames/0.sav");
    write_old(&saves, b"partie");
    let without = fake_game("steam:1", &[("<home>/Jeu/Saved/SaveGames/0.sav", &saves)]);
    for _ in 0..3 {
        assert!(matches!(
            prepare(&state, &without, SnapshotReason::Auto, &options(), &no_hook).unwrap(),
            Preparation::Unchanged
        ));
        assert!(matches!(
            prepare(&state, &with, SnapshotReason::Auto, &options(), &no_hook).unwrap(),
            Preparation::Unchanged
        ));
    }
}
