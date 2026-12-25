use savesync_core::api::SnapshotSummary;
use savesync_core::snapshot::Entry;
use savesync_core::{LogicalPath, Sha256, SnapshotId, SnapshotReason, UnixMillis};

use super::decide::{self, Decision, Guards, Hold, LocalSide, ServerSide};
use super::review::other_side;
use crate::detect::FileClasses;

fn entry(path: &str, content: &[u8]) -> Entry {
    Entry {
        path: LogicalPath::parse(path).unwrap(),
        sha256: Sha256::digest(content),
        size: content.len() as u64,
        mtime_ms: UnixMillis(1),
    }
}

fn id(n: u8) -> SnapshotId {
    format!("019ad2a4-6c00-7000-8000-0000000000{n:02x}").parse().unwrap()
}

#[test]
fn local_side_compares_contents_only() {
    let base = vec![entry("<home>/a.sav", b"1"), entry("<home>/b.sav", b"2")];
    let mut touched_dates = base.clone();
    touched_dates[0].mtime_ms = UnixMillis(999);
    assert_eq!(
        decide::local_side(&[], Some(&base), &FileClasses::default()),
        LocalSide::Empty
    );
    assert_eq!(decide::local_side(&[], None, &FileClasses::default()), LocalSide::Empty);
    assert_eq!(
        decide::local_side(&touched_dates, Some(&base), &FileClasses::default()),
        LocalSide::SameAsBase,
        "une date différente seule ne compte pas"
    );
    assert_eq!(
        decide::local_side(&base[..1], Some(&base), &FileClasses::default()),
        LocalSide::Changed
    );
    assert_eq!(
        decide::local_side(
            &[entry("<home>/a.sav", b"x")],
            Some(&base[..1]),
            &FileClasses::default()
        ),
        LocalSide::Changed
    );
    assert_eq!(
        decide::local_side(&base, None, &FileClasses::default()),
        LocalSide::Changed,
        "jamais vu ici"
    );
}

#[test]
fn a_beta4_base_with_a_log_and_settings_stays_the_same() {
    let classes = FileClasses::default();
    let base = vec![
        entry("<winLocalAppData>/Jeu/Saved/Logs/Jeu.log", b"journal"),
        entry(
            "<winLocalAppData>/Jeu/Saved/Config/Windows/GameUserSettings.ini",
            b"1080p",
        ),
        entry("<winLocalAppData>/Jeu/Saved/SaveGames/0.sav", b"partie"),
    ];
    let mut local = vec![base[2].clone()];
    assert_eq!(decide::local_side(&local, Some(&base), &classes), LocalSide::SameAsBase);
    local.push(entry(
        "<winLocalAppData>/Jeu/Saved/Config/Windows/GameUserSettings.ini",
        b"4k",
    ));
    assert_eq!(decide::local_side(&local, Some(&base), &classes), LocalSide::SameAsBase);
    assert_eq!(
        decide::local_side(&local[1..], Some(&base), &classes),
        LocalSide::Empty,
        "un réglage seul n'est pas une partie"
    );
}

#[test]
fn server_side_compares_ids_only() {
    assert_eq!(decide::server_side(None, None), ServerSide::NoVersion);
    assert_eq!(decide::server_side(None, Some(id(1))), ServerSide::NoVersion);
    assert_eq!(decide::server_side(Some(id(1)), None), ServerSide::Moved);
    assert_eq!(decide::server_side(Some(id(3)), Some(id(3))), ServerSide::SameAsBase);
    assert_eq!(
        decide::server_side(Some(id(2)), Some(id(3))),
        ServerSide::Moved,
        "numéros renumérotés après une fusion : seule l'identité compte"
    );
}

#[test]
fn decision_table() {
    use Decision::*;
    use LocalSide as L;
    use ServerSide as S;
    let cases = [
        (L::Empty, S::NoVersion, false, false, Nothing),
        (L::SameAsBase, S::NoVersion, false, false, Nothing),
        (L::Changed, S::NoVersion, false, false, Send),
        (L::Empty, S::SameAsBase, false, false, Nothing),
        (L::SameAsBase, S::SameAsBase, false, false, Nothing),
        (L::Changed, S::SameAsBase, false, false, Send),
        (L::Changed, S::SameAsBase, true, false, Send),
        (L::Empty, S::Moved, false, false, Retrieve),
        (L::SameAsBase, S::Moved, false, false, Retrieve),
        (L::Changed, S::Moved, false, false, BothChanged),
        (L::Changed, S::Moved, true, false, Adopt),
        (L::Empty, S::SameAsBase, false, true, Retrieve),
        (L::SameAsBase, S::SameAsBase, false, true, Nothing),
        (L::Changed, S::SameAsBase, false, true, Send),
        (L::Empty, S::NoVersion, false, true, Nothing),
    ];
    for (local, server, local_is_head, reinstalled, expected) in cases {
        assert_eq!(
            decide::decide(local, server, local_is_head, reinstalled),
            expected,
            "{local:?} / {server:?} / {local_is_head} / réinstallé : {reinstalled}"
        );
    }
}

#[test]
fn guards_also_hold_a_set_aside() {
    use Decision::*;
    let steam_cloud = Guards {
        steam_cloud: true,
        ..Guards::default()
    };
    assert_eq!(decide::hold(Recover, steam_cloud), Some(Hold::SteamCloud));
    assert_eq!(decide::hold(SetAside, steam_cloud), Some(Hold::SteamCloud));
    let review = Guards {
        review: true,
        ..Guards::default()
    };
    assert_eq!(decide::hold(SetAside, review), Some(Hold::Review));
    assert_eq!(decide::hold(BothChanged, review), None);
    assert!(Hold::Installing.is_temporary());
    assert!(
        Hold::FirstLinkPending.is_temporary(),
        "la règle par défaut s'applique au bout de 24 h"
    );
    assert!(!Hold::ChoicePending.is_temporary());
}

#[test]
fn only_retrieval_can_be_held_and_steam_cloud_first() {
    let all = Guards {
        auto_disabled: true,
        steam_cloud: true,
        review: true,
        running: true,
        queued: true,
        unwatched: true,
        incomplete_scan: true,
        missing: true,
        recent_write: true,
    };
    for decision in [
        Decision::Nothing,
        Decision::Send,
        Decision::Adopt,
        Decision::BothChanged,
    ] {
        assert_eq!(decide::hold(decision, all), None, "{decision:?}");
    }
    let cases = [
        (all, Some(Hold::SteamCloud)),
        (
            Guards {
                steam_cloud: false,
                ..all
            },
            Some(Hold::Missing),
        ),
        (
            Guards {
                steam_cloud: false,
                missing: false,
                ..all
            },
            Some(Hold::IncompleteScan),
        ),
        (
            Guards {
                steam_cloud: false,
                incomplete_scan: false,
                missing: false,
                ..all
            },
            Some(Hold::Review),
        ),
        (
            Guards {
                steam_cloud: false,
                review: false,
                incomplete_scan: false,
                missing: false,
                ..all
            },
            Some(Hold::Disabled),
        ),
        (
            Guards {
                running: true,
                queued: true,
                ..Guards::default()
            },
            Some(Hold::Queued),
        ),
        (
            Guards {
                running: true,
                ..Guards::default()
            },
            Some(Hold::Running),
        ),
        (
            Guards {
                unwatched: true,
                ..Guards::default()
            },
            Some(Hold::Unwatched),
        ),
        (
            Guards {
                recent_write: true,
                ..Guards::default()
            },
            Some(Hold::RecentWrite),
        ),
        (Guards::default(), None),
    ];
    for (guards, expected) in cases {
        assert_eq!(decide::hold(Decision::Retrieve, guards), expected, "{guards:?}");
    }
    assert!(Hold::Running.is_temporary());
    assert!(Hold::Disabled.is_temporary());
    assert!(!Hold::SteamCloud.is_temporary());
    assert!(!Hold::Review.is_temporary(), "levé par un changement côté serveur");
    assert!(
        !Hold::Unwatched.is_temporary(),
        "rien ne changera seul : pas de nouvel essai toutes les 2 min"
    );
}

fn snapshot(n: u8, parent: Option<u8>, reason: SnapshotReason) -> SnapshotSummary {
    SnapshotSummary {
        id: id(n),
        game: "steam:504230".parse().unwrap(),
        seq: u64::from(n),
        parent: parent.map(id),
        device: "6f1c3c4e-1f43-4a6b-9a54-1f0b8a2f6c11".parse().unwrap(),
        device_name: None,
        created_at_ms: UnixMillis(i64::from(n)),
        captured_at_ms: UnixMillis(i64::from(n)),
        reason,
        file_count: 1,
        total_size: 1,
        manifest_sha256: Sha256::digest([n]),
        pinned: false,
        label: None,
    }
}

#[test]
fn the_other_side_is_the_latest_version_outside_the_head_line() {
    use SnapshotReason::*;
    let base = snapshot(1, None, Auto);
    let pc = snapshot(2, Some(1), Auto);
    let deck_backup = snapshot(3, Some(1), PreRestore);
    let deck = snapshot(4, Some(1), Conflict);
    let list = vec![deck.clone(), deck_backup, pc.clone(), base];
    assert_eq!(other_side(&deck, &list).map(|s| s.id), Some(pc.id));

    let deck_again = snapshot(5, Some(4), Auto);
    let mut longer = vec![deck_again.clone()];
    longer.extend(list.clone());
    assert_eq!(
        other_side(&deck_again, &longer).map(|s| s.id),
        Some(pc.id),
        "la partie gagnante a continué : l'autre reste celle du PC"
    );

    let pc_again = snapshot(6, Some(2), Conflict);
    let mut both = vec![pc_again.clone()];
    both.extend(longer);
    assert_eq!(other_side(&pc_again, &both).map(|s| s.id), Some(deck_again.id));

    assert_eq!(other_side(&pc, &[pc.clone(), snapshot(1, None, Auto)]), None);
}

#[test]
fn the_save_lock_is_probed_only_before_a_retrieval_free_to_write() {
    use super::{SyncMode, probes_lock};
    let closed = SyncMode::Background {
        running: false,
        reinstalled: false,
    };
    for decision in [Decision::Retrieve, Decision::Recover, Decision::SetAside] {
        assert!(probes_lock(decision, None, closed), "{decision:?}");
        assert!(probes_lock(decision, None, SyncMode::Answered), "{decision:?}");
    }
    for decision in [
        Decision::Nothing,
        Decision::Send,
        Decision::Adopt,
        Decision::BothChanged,
    ] {
        assert!(!probes_lock(decision, None, closed), "{decision:?}");
    }
    assert!(!probes_lock(Decision::Retrieve, Some(Hold::Review), closed));
    assert!(!probes_lock(Decision::Retrieve, Some(Hold::RecentWrite), closed));
    let running = SyncMode::Background {
        running: true,
        reinstalled: false,
    };
    assert!(!probes_lock(Decision::Retrieve, None, running));
    assert!(!probes_lock(
        Decision::Retrieve,
        None,
        SyncMode::BeforeLaunch { reinstalled: false }
    ));
    assert!(!probes_lock(Decision::Retrieve, None, SyncMode::Manual));
}
