use savesync_core::LogicalPath;

use super::*;

fn entry(path: &str) -> Entry {
    Entry {
        path: LogicalPath::parse(path).unwrap(),
        sha256: savesync_core::Sha256::digest(path.as_bytes()),
        size: 1,
        mtime_ms: UnixMillis(1),
    }
}

#[test]
fn labels_name_the_device_the_files_were_found_on() {
    assert_eq!(found_label("Steam Deck"), "Fichiers trouvés sur Steam Deck");
    assert_eq!(LABEL_TAKEN, "Fichiers repris");
    assert_eq!(newest(&[entry("<home>/a")]), Some(1));
    let mut undated = entry("<home>/a");
    undated.mtime_ms = UnixMillis(0);
    assert_eq!(newest(&[undated]), None, "date illisible : pas de parenthèse");
}

fn facts() -> Facts {
    Facts {
        kept: Kept::No,
        played_here: false,
        auto: true,
        choice_pending: false,
        first_link_pending: false,
        launching: false,
        installing: false,
    }
}

#[test]
fn nothing_in_the_way_tries_the_set_aside() {
    assert_eq!(table(facts()), Table::TrySetAside);
    assert_eq!(
        table(Facts {
            launching: true,
            ..facts()
        }),
        Table::TrySetAside
    );
}

#[test]
fn files_the_server_already_keeps_are_recovered_before_anything_else() {
    for played_here in [false, true] {
        for auto in [false, true] {
            for first_link_pending in [false, true] {
                let facts = Facts {
                    kept: Kept::Other,
                    played_here,
                    auto,
                    first_link_pending,
                    choice_pending: true,
                    installing: true,
                    ..facts()
                };
                assert_eq!(table(facts), Table::Recover, "{facts:?}");
            }
        }
    }
}

#[test]
fn an_own_set_aside_not_yet_done_goes_on_through_the_table() {
    let own = Facts {
        kept: Kept::OwnAside,
        ..facts()
    };
    assert_eq!(table(own), Table::TrySetAside);
    assert_eq!(
        table(Facts {
            played_here: true,
            ..own
        }),
        Table::BothKept
    );
}

#[test]
fn a_part_played_here_keeps_both() {
    let played = Facts {
        played_here: true,
        ..facts()
    };
    assert_eq!(table(played), Table::BothKept);
    assert_eq!(
        table(Facts {
            choice_pending: true,
            first_link_pending: true,
            installing: true,
            ..played
        }),
        Table::BothKept,
        "jouée ici avant toute question"
    );
}

#[test]
fn automatic_retrieval_off_keeps_both() {
    let off = Facts { auto: false, ..facts() };
    assert_eq!(table(off), Table::BothKept);
    assert_eq!(
        table(Facts {
            launching: true,
            first_link_pending: true,
            ..off
        }),
        Table::BothKept
    );
}

#[test]
fn a_pending_choice_waits_for_the_answer() {
    let pending = Facts {
        choice_pending: true,
        ..facts()
    };
    assert_eq!(table(pending), Table::Wait(Hold::ChoicePending));
    assert_eq!(
        table(Facts {
            launching: true,
            ..pending
        }),
        Table::Wait(Hold::ChoicePending),
        "un choix demandé ne reçoit pas de réponse par défaut"
    );
}

#[test]
fn an_unanswered_first_link_question_waits_in_the_background() {
    assert_eq!(
        table(Facts {
            first_link_pending: true,
            ..facts()
        }),
        Table::Wait(Hold::FirstLinkPending)
    );
}

#[test]
fn launching_applies_the_default_answer_to_the_first_link_question() {
    assert_eq!(
        table(Facts {
            first_link_pending: true,
            launching: true,
            ..facts()
        }),
        Table::TrySetAside
    );
}

#[test]
fn launching_still_waits_for_an_installation() {
    assert_eq!(
        table(Facts {
            first_link_pending: true,
            launching: true,
            installing: true,
            ..facts()
        }),
        Table::Wait(Hold::Installing)
    );
}

#[test]
fn an_installation_in_progress_waits() {
    assert_eq!(
        table(Facts {
            installing: true,
            ..facts()
        }),
        Table::Wait(Hold::Installing)
    );
}

#[test]
fn the_first_link_question_comes_before_the_installation() {
    assert_eq!(
        table(Facts {
            first_link_pending: true,
            installing: true,
            ..facts()
        }),
        Table::Wait(Hold::FirstLinkPending)
    );
}

#[test]
fn a_pending_choice_comes_before_the_first_link_question() {
    assert_eq!(
        table(Facts {
            choice_pending: true,
            first_link_pending: true,
            ..facts()
        }),
        Table::Wait(Hold::ChoicePending)
    );
}

#[test]
fn no_wait_of_the_table_is_ever_both_kept() {
    for choice_pending in [false, true] {
        for first_link_pending in [false, true] {
            for launching in [false, true] {
                for installing in [false, true] {
                    let facts = Facts {
                        choice_pending,
                        first_link_pending,
                        launching,
                        installing,
                        ..facts()
                    };
                    assert_ne!(table(facts), Table::BothKept, "{facts:?}");
                    assert_ne!(table(facts), Table::Recover, "{facts:?}");
                }
            }
        }
    }
}

#[test]
fn a_ready_dry_run_sets_aside_and_puts_the_server_part_in_place() {
    assert_eq!(after_dry_run(DryRun::Ready), Ok(false));
}

#[test]
fn a_steam_cloud_dry_run_sets_aside_without_putting_anything_in_place() {
    assert_eq!(after_dry_run(DryRun::SteamCloud), Ok(true));
}

#[test]
fn a_dry_run_that_must_wait_passes_its_hold_on() {
    for hold in [Hold::Running, Hold::Unwatched, Hold::Busy, Hold::IncompleteScan] {
        assert_eq!(after_dry_run(DryRun::Wait(hold)), Err(Some(hold)));
    }
}

#[test]
fn a_dry_run_that_fails_keeps_both() {
    assert_eq!(after_dry_run(DryRun::Fails), Err(None));
}

#[test]
fn only_holds_no_one_lifts_stop_waiting_for_a_set_aside() {
    assert!(Hold::TooManyFiles.never_lifts());
    assert!(Hold::NoSavesInVersion.never_lifts());
    assert!(
        Hold::Review.never_lifts(),
        "une tête à vérifier peut le rester des mois"
    );
    for hold in [
        Hold::Running,
        Hold::Unwatched,
        Hold::Installing,
        Hold::IncompleteScan,
        Hold::FirstLinkPending,
        Hold::ChoicePending,
    ] {
        assert!(!hold.never_lifts(), "{hold:?}");
    }
}

#[test]
fn the_first_link_question_is_temporary_and_a_choice_is_not() {
    assert!(Hold::FirstLinkPending.is_temporary());
    assert!(!Hold::ChoicePending.is_temporary());
}

#[test]
fn only_a_set_aside_sent_by_this_device_is_its_own() {
    use savesync_core::ids::{DeviceId, SnapshotId};
    let here = DeviceId::generate();
    let version = SnapshotSummary {
        id: SnapshotId::generate(),
        game: "steam:504230".parse().unwrap(),
        seq: 3,
        parent: None,
        device: here,
        device_name: None,
        created_at_ms: UnixMillis(1),
        captured_at_ms: UnixMillis(1),
        reason: SnapshotReason::PreRestore,
        file_count: 1,
        total_size: 1,
        manifest_sha256: savesync_core::Sha256::digest(b"m"),
        pinned: true,
        label: Some(found_label("Bazzite")),
    };
    assert!(is_own_aside(&version, here));
    assert!(
        !is_own_aside(&version, DeviceId::generate()),
        "mise de côté d'un autre appareil"
    );
    let played = SnapshotSummary {
        reason: SnapshotReason::Manual,
        ..version
    };
    assert!(!is_own_aside(&played, here), "une partie envoyée, pas une mise de côté");
}
