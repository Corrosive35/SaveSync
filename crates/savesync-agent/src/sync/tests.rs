use savesync_core::api::SnapshotSummary;
use savesync_core::snapshot::Entry;
use savesync_core::{LogicalPath, Sha256, SnapshotId, SnapshotReason, UnixMillis};

use super::decide::{self, Decision, Guards, Hold, LocalOrigin, LocalSide, ServerSide};
use super::review::other_side;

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
    assert_eq!(decide::local_side(&[], Some(&base)), LocalSide::Empty);
    assert_eq!(decide::local_side(&[], None), LocalSide::Empty);
    assert_eq!(
        decide::local_side(&touched_dates, Some(&base)),
        LocalSide::SameAsBase,
        "une date différente seule ne compte pas"
    );
    assert_eq!(decide::local_side(&base[..1], Some(&base)), LocalSide::Changed);
    assert_eq!(
        decide::local_side(&[entry("<home>/a.sav", b"x")], Some(&base[..1])),
        LocalSide::Changed
    );
    assert_eq!(decide::local_side(&base, None), LocalSide::Changed, "jamais vu ici");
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
            decide::decide(local, server, local_is_head, reinstalled, LocalOrigin::Unknown),
            expected,
            "{local:?} / {server:?} / {local_is_head} / réinstallé : {reinstalled}"
        );
    }
}

#[test]
fn changed_without_base_is_split_in_four_cases_in_order() {
    use Decision::*;
    use LocalOrigin as O;
    let changed =
        |local_is_head, origin| decide::decide(LocalSide::Changed, ServerSide::Moved, local_is_head, false, origin);
    assert_eq!(
        changed(true, O::OnServer),
        Adopt,
        "1. contenu = tête, avant tout le reste"
    );
    assert_eq!(changed(true, O::NewHere), Adopt);
    assert_eq!(
        changed(false, O::OnServer),
        Recover,
        "2. une version gardée par le serveur"
    );
    assert_eq!(changed(false, O::NewHere), SetAside, "3. jeu neuf ici");
    assert_eq!(changed(false, O::Unknown), BothChanged, "4. sinon, les deux ont changé");
    for origin in [O::OnServer, O::NewHere] {
        for (local, server) in [
            (LocalSide::Empty, ServerSide::Moved),
            (LocalSide::SameAsBase, ServerSide::Moved),
            (LocalSide::Changed, ServerSide::NoVersion),
            (LocalSide::Changed, ServerSide::SameAsBase),
        ] {
            assert_eq!(
                decide::decide(local, server, false, false, origin),
                decide::decide(local, server, false, false, O::Unknown),
                "seule la ligne « changé » face à une tête qui a bougé change : {local:?} {server:?}"
            );
        }
    }
    let all = Guards {
        steam_cloud: true,
        ..Guards::default()
    };
    assert_eq!(
        decide::hold(Recover, all),
        Some(Hold::SteamCloud),
        "le cas 2 récupère avec ses conditions"
    );
    assert_eq!(
        decide::hold(SetAside, all),
        None,
        "la mise de côté a ses propres critères"
    );
    assert!(Hold::Installing.is_temporary());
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
            Some(Hold::Review),
        ),
        (
            Guards {
                steam_cloud: false,
                review: false,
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
