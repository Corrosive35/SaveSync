use std::path::{Path, PathBuf};

use savesync_agent::detect::{Confidence, EnvKind, GameSource, SaveFile};
use savesync_agent::restore::OverviewEntry;
use savesync_agent::state::AsideKind;
use savesync_core::ids::DeviceId;
use savesync_core::{LogicalPath, Sha256, UnixMillis};

use super::*;

fn game(key: &str, name: &str, files: &[&str]) -> DetectedGame {
    let key: GameKey = key.parse().unwrap();
    DetectedGame {
        steam_appid: key.to_string().strip_prefix("steam:").and_then(|id| id.parse().ok()),
        key,
        name: name.into(),
        source: GameSource::Steam,
        installed: true,
        steam_cloud: false,
        steam_root: PathBuf::from("/home/deck/.local/share/Steam"),
        install_dir: Some(PathBuf::from("/home/deck/.local/share/Steam/steamapps/common").join(name)),
        proton_prefix: None,
        manifest_titles: Vec::new(),
        registry_ignored: false,
        confidence: Confidence::Manifest,
        files: files
            .iter()
            .map(|path| SaveFile {
                logical: LogicalPath::parse(&format!("<home>/{}", path.trim_start_matches("/home/deck/"))).unwrap(),
                path: PathBuf::from(path),
                size: 10,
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

fn snapshot(key: &str, seq: u64, at: i64, reason: SnapshotReason) -> SnapshotSummary {
    SnapshotSummary {
        id: SnapshotId::generate(),
        game: key.parse().unwrap(),
        seq,
        parent: None,
        device: DeviceId::generate(),
        device_name: Some("PC Salon".into()),
        created_at_ms: UnixMillis(at),
        captured_at_ms: UnixMillis(at),
        reason,
        file_count: 2,
        total_size: 4096,
        manifest_sha256: Sha256::digest(b"manifeste"),
        pinned: false,
        label: None,
    }
}

fn summary(key: &str, head: Option<SnapshotSummary>, needs_review: bool) -> GameSummary {
    GameSummary {
        key: key.parse().unwrap(),
        name: "x".into(),
        aliases: Vec::new(),
        snapshot_count: u64::from(head.is_some()),
        head,
        needs_review,
        keep_last: 20,
        save_locations: Vec::new(),
    }
}

#[test]
fn dashboard_rows_and_untracked_games() {
    let hades = game("steam:1145360", "Hades", &["/home/deck/hades/Profile1.sav"]);
    let celeste = game("steam:504230", "Celeste", &["/home/deck/celeste/0.celeste"]);
    let elden = game("steam:1245620", "Elden Ring", &["/home/deck/elden/ER0000.sl2"]);
    let stardew = game("steam:413150", "Stardew Valley", &["/home/deck/stardew/Farm"]);
    let fresh = game("steam:620", "Portal 2", &["/home/deck/portal/save.dat"]);
    let empty = game("steam:400", "Portal", &[]);
    let mut twins = game("nonsteam:doom", "DOOM", &["/home/deck/doom/save"]);
    twins.key_collision = true;
    let server = vec![
        summary(
            "steam:1145360",
            Some(snapshot("steam:1145360", 3, 3_000, SnapshotReason::Auto)),
            false,
        ),
        summary(
            "steam:504230",
            Some(snapshot("steam:504230", 9, 1_000, SnapshotReason::Auto)),
            false,
        ),
        summary(
            "steam:1245620",
            Some(snapshot("steam:1245620", 2, 2_000, SnapshotReason::Conflict)),
            true,
        ),
    ];
    let mut facts = GameFacts::default();
    facts.busy.insert(stardew.key.clone());
    facts.local_heads.insert(stardew.key.clone(), 500);
    let view = dashboard(&[hades, celeste, elden, stardew, fresh, empty, twins], &server, &facts);

    let rows: Vec<(&str, RowState, Option<i64>)> = view
        .games
        .iter()
        .map(|r| (r.name.as_str(), r.state, r.last_backup_ms))
        .collect();
    assert_eq!(
        rows,
        [
            ("Elden Ring", RowState::Review, Some(2_000)),
            ("Hades", RowState::Ok, Some(3_000)),
            ("Celeste", RowState::Ok, Some(1_000)),
            ("Stardew Valley", RowState::Busy, Some(500)),
            ("Portal 2", RowState::New, None),
        ]
    );
    let untracked: Vec<(&str, &str)> = view
        .untracked
        .iter()
        .map(|r| (r.name.as_str(), r.reason.as_str()))
        .collect();
    assert_eq!(
        untracked,
        [
            ("Portal", "Aucune sauvegarde trouvée"),
            ("DOOM", "Deux jeux portent ce nom")
        ]
    );
}

/// Geoplanetical sans règles lisibles sur le PC de bureau : il reste dans la liste, signalé.
#[test]
fn a_game_tracked_here_never_leaves_the_list_in_silence() {
    use savesync_agent::detect::Presence;

    let key = "steam:940230";
    let geo = game(key, "Geoplanetical", &[]);
    let server = vec![summary(
        key,
        Some(snapshot(key, 15, 2_000, SnapshotReason::Auto)),
        false,
    )];
    let mut facts = GameFacts::default();
    facts.local_heads.insert(geo.key.clone(), 1_000);
    let once = Presence {
        last_seen_ms: Some(500),
        empty_scans: 1,
        ..Presence::default()
    };
    facts.presence.insert(geo.key.clone(), once.clone());
    let view = dashboard(std::slice::from_ref(&geo), &server, &facts);
    assert!(view.untracked.is_empty(), "{:?}", view.untracked);
    assert_ne!(
        view.games[0].state,
        RowState::Missing,
        "un seul scan vide ne suffit pas"
    );

    facts.presence.insert(
        geo.key.clone(),
        Presence {
            empty_scans: 2,
            ..once.clone()
        },
    );
    let hades = game("steam:1145360", "Hades", &["/home/deck/hades/Profile1.sav"]);
    let view = dashboard(&[hades, geo.clone()], &server, &facts);
    assert_eq!(view.games[0].state, RowState::Missing, "en tête de liste");
    assert_eq!(view.games[0].last_seen_ms, Some(500));
    assert_eq!(
        view.games[0].message.as_deref(),
        Some("Vos versions sont intactes sur le serveur.")
    );
    let view = dashboard(std::slice::from_ref(&geo), &[], &facts);
    assert_eq!(view.games[0].state, RowState::Missing);
    assert_eq!(view.games[0].message, None, "aucune version sur le serveur");

    facts.presence.insert(
        geo.key.clone(),
        Presence {
            empty_scans: 2,
            hidden: true,
            ..once
        },
    );
    let view = dashboard(std::slice::from_ref(&geo), &server, &facts);
    assert_ne!(view.games[0].state, RowState::Missing, "alerte masquée");
    assert!(view.untracked.is_empty());

    let view = dashboard(std::slice::from_ref(&geo), &server, &GameFacts::default());
    assert_eq!(view.untracked.len(), 1, "jamais suivi ici");
    assert_eq!(view.untracked[0].reason, "Aucune sauvegarde trouvée");

    let mut uninstalled = geo.clone();
    uninstalled.installed = false;
    let view = dashboard(&[uninstalled], &server, &facts);
    assert_eq!(view.untracked.len(), 1, "un jeu désinstallé n'est pas introuvable");
}

#[test]
fn row_state_priorities() {
    let hades = game("steam:1145360", "Hades", &["/home/deck/hades/Profile1.sav"]);
    let server = summary(
        "steam:1145360",
        Some(snapshot("steam:1145360", 1, 10, SnapshotReason::Auto)),
        true,
    );
    let mut facts = GameFacts::default();
    facts.queued.insert(hades.key.clone());
    assert_eq!(row_state(&hades, None, &facts).0, RowState::Queued);
    assert_eq!(row_state(&hades, Some(&server), &facts).0, RowState::Review);
    facts.errors.insert(hades.key.clone(), "disque plein".into());
    let (state, last, message) = row_state(&hades, Some(&server), &facts);
    assert_eq!(
        (state, last, message.as_deref()),
        (RowState::Error, Some(10), Some("Disque plein."))
    );
    facts.busy.insert(hades.key.clone());
    assert_eq!(row_state(&hades, Some(&server), &facts).0, RowState::Busy);

    let mut aliased = summary("nonsteam:hades", None, false);
    aliased.aliases.push(hades.key.clone());
    assert!(server_game(std::slice::from_ref(&aliased), &hades.key).is_some());
}

#[test]
fn versions_carry_their_reason_and_the_current_one() {
    let head = snapshot("steam:1145360", 3, 3_000, SnapshotReason::Auto);
    let mut pinned = snapshot("steam:1145360", 2, 2_000, SnapshotReason::PreRestore);
    pinned.pinned = true;
    let current = version_view(&head, Some(&head.id));
    assert!(current.current);
    assert_eq!(current.reason, "auto");
    let older = version_view(&pinned, Some(&head.id));
    assert!(!older.current && older.pinned);
    assert_eq!(older.reason, "pre_restore");
    assert_eq!(reason_code(SnapshotReason::Conflict), "conflict");
    assert_eq!(reason_code(SnapshotReason::Manual), "manual");

    let json = serde_json::to_value(&current).unwrap();
    assert_eq!(json["createdAtMs"], 3_000);
    assert_eq!(json["deviceName"], "PC Salon");
    assert_eq!(json["archive"], false);

    let mut archive = snapshot("steam:1145360", 4, 4_000, SnapshotReason::Auto);
    archive.label = Some(savesync_agent::engine::ARCHIVE_LABEL.into());
    assert!(
        version_view(&archive, None).archive,
        "l'écran masque alors le renommage"
    );
}

#[test]
fn save_folder_is_the_common_parent() {
    let one = game(
        "steam:504230",
        "Celeste",
        &[
            "/home/deck/.local/share/Celeste/Saves/0.celeste",
            "/home/deck/.local/share/Celeste/Saves/backup/1.celeste",
        ],
    );
    assert_eq!(
        save_folder(&one),
        Some(PathBuf::from("/home/deck/.local/share/Celeste/Saves"))
    );
    let spread = game(
        "steam:367520",
        "Hollow Knight",
        &[
            "/home/deck/.config/unity3d/Team Cherry/Hollow Knight/user1.dat",
            "/home/deck/.local/share/Steam/userdata/1/367520/remote/user2.dat",
        ],
    );
    assert_eq!(
        save_folder(&spread),
        Some(PathBuf::from("/home/deck/.config/unity3d/Team Cherry/Hollow Knight")),
        "un dossier qui contient Steam est trop large"
    );
    assert_eq!(save_folder(&game("steam:400", "Portal", &[])), None);
}

#[test]
fn pairing_and_first_run_serialize_for_the_interface() {
    let approved = serde_json::to_value(PairingResult::Approved {
        server_name: "Tower".into(),
    })
    .unwrap();
    assert_eq!(
        approved,
        serde_json::json!({"outcome": "approved", "serverName": "Tower"})
    );
    let backup = serde_json::to_value(FirstRunView::Backup {
        server_name: "Tower".into(),
        with_saves: 23,
    })
    .unwrap();
    assert_eq!(
        backup,
        serde_json::json!({"kind": "backup", "serverName": "Tower", "withSaves": 23})
    );
    let (status, detail) = overview_status(&OverviewStatus::Waiting(Blocker::PrefixNeeded));
    assert_eq!(status, "first_launch");
    assert!(detail.unwrap().starts_with("Elle sera mise en place"));
    assert_eq!(overview_status(&OverviewStatus::Ready), ("ready", None));
    assert_eq!(
        overview_status(&OverviewStatus::Waiting(Blocker::NotInstalled)).0,
        "not_installed"
    );
}

#[test]
fn a_trapped_version_is_left_out_of_restore_all() {
    let entry = |key: &str, name: &str, status: OverviewStatus| OverviewEntry {
        key: key.parse().unwrap(),
        name: name.into(),
        version: snapshot(key, 3, 3_000, SnapshotReason::Auto),
        status,
        plan: None,
    };
    let overview = NewDeviceOverview {
        games: vec![
            entry(
                "steam:504230",
                "Celeste",
                OverviewStatus::Blocked(vec![Blocker::UnusualFiles(1)]),
            ),
            entry("steam:367520", "Hollow Knight", OverviewStatus::Ready),
        ],
    };
    let FirstRunView::Restore {
        total,
        restorable,
        games,
        ..
    } = overview_view("Tower", &overview)
    else {
        panic!("vue de restauration attendue");
    };
    assert_eq!((total, restorable), (2, 1));
    let celeste = &games[0];
    assert_eq!((celeste.status, celeste.restorable), ("blocked", false));
    assert_eq!(
        celeste.detail.as_deref(),
        Some(text::blocker(&Blocker::UnusualFiles(1)).as_str())
    );
    assert!(celeste.detail.as_deref().unwrap().contains("après votre vérification"));
}

#[test]
fn games_added_by_hand_elsewhere_wait_for_a_folder_here() {
    let custom = "custom:4f0c2a1e-1111-4222-8333-944455556666";
    let other = "custom:4f0c2a1e-1111-4222-8333-000000000000";
    let mut mine = game(other, "Mon jeu", &[]);
    mine.source = GameSource::Manual;
    let mut merged = game("epic:EpiqueApp", "Épique Aventure", &["/home/deck/epique/s.sav"]);
    merged.aliases = vec!["nonsteam:epique-aventure".parse().unwrap()];
    let mut named = summary(custom, Some(snapshot(custom, 1, 1_000, SnapshotReason::Manual)), false);
    named.name = "Petit Jeu".into();
    let server = vec![
        named,
        summary(custom.replace("6666", "7777").as_str(), None, false),
        summary(other, Some(snapshot(other, 1, 1_000, SnapshotReason::Manual)), false),
        summary(
            "nonsteam:epique-aventure",
            Some(snapshot("nonsteam:epique-aventure", 4, 4_000, SnapshotReason::Auto)),
            false,
        ),
    ];
    let view = dashboard(&[mine, merged], &server, &GameFacts::default());
    assert_eq!(
        view.to_associate,
        [AssociateRow {
            key: custom.into(),
            name: "Petit Jeu".into(),
            device_name: Some("PC Salon".into()),
            last_backup_ms: Some(1_000),
        }]
    );
    let rows: Vec<(&str, RowState, Option<i64>)> = view
        .games
        .iter()
        .map(|r| (r.name.as_str(), r.state, r.last_backup_ms))
        .collect();
    assert_eq!(
        rows,
        [
            ("Épique Aventure", RowState::Ok, Some(4_000)),
            ("Mon jeu", RowState::Ok, Some(1_000)),
        ],
        "un jeu ajouté à la main sans fichier reste dans la liste"
    );
    assert!(view.untracked.is_empty());
}

#[test]
fn the_card_shows_until_the_deadline_while_the_copy_or_the_version_exists() {
    let aside = SetAside {
        snapshot_id: Some(SnapshotId::generate()),
        seq: 42,
        kind: AsideKind::FirstLaunch,
        copy: Some(PathBuf::from("/copie")),
        files_modified_ms: None,
        until_ms: 1_000,
        at_ms: 1,
        from_device: Some("PC Bureau".into()),
    };
    let card = aside_view(&aside, Some("PC Bureau".into()), Some(12), Some(true), true, 999).unwrap();
    assert_eq!(card.from_device.as_deref(), Some("PC Bureau"));
    assert_eq!(card.version_seq, 42);
    assert!(card.copy_present && card.game_running);
    assert!(
        aside_view(&aside, None, Some(12), Some(true), false, 1_000).is_none(),
        "échéance"
    );
    assert!(
        aside_view(&aside, None, None, Some(true), false, 5).is_some(),
        "version seule"
    );
    assert!(
        aside_view(&aside, None, Some(3), Some(false), false, 5).is_some(),
        "copie seule"
    );
    assert!(
        aside_view(&aside, None, None, Some(false), false, 5).is_none(),
        "ni copie ni version"
    );
    assert!(
        aside_view(&aside, None, None, None, false, 5).is_none(),
        "copie absente, serveur injoignable : rien à reprendre"
    );
}

#[test]
fn notifications_name_the_device_the_part_comes_from() {
    assert_eq!(
        text::notify_aside("Geoplanetical", Some("PC Bureau")),
        "Geoplanetical : partie de PC Bureau récupérée. Les fichiers qui étaient ici sont gardés : vous pouvez les \
         reprendre depuis sa fiche."
    );
    assert!(
        text::notify_aside("Crimson Desert", None).starts_with("Crimson Desert : partie la plus récente récupérée.")
    );
    assert_eq!(text::aside_forgotten(false), "Copie effacée de cet appareil.");
}

#[test]
fn drives_are_named_as_steam_names_them() {
    assert_eq!(
        support_name(Path::new("/run/media/mmcblk0p1/steamapps/compatdata/1")),
        "la carte SD"
    );
    assert_eq!(
        support_name(Path::new("/run/media/deck/Jeux/steamapps/compatdata/1")),
        "le disque « Jeux »"
    );
    assert_eq!(
        support_name(Path::new("/media/ana/Disque2/SteamLibrary")),
        "le disque « Disque2 »"
    );
    assert_eq!(support_name(Path::new("/mnt/ssd/SteamLibrary")), "le disque « ssd »");
    assert_eq!(
        support_name(Path::new("/home/deck/.local/share/Steam/steamapps/compatdata/1")),
        "le disque interne"
    );
}

#[test]
fn games_with_a_possible_folder_come_first_and_say_so() {
    let hades = game("steam:1145360", "Hades", &["/home/deck/hades/Profile1.sav"]);
    let quiet = game("steam:400", "Avant", &[]);
    let found = game("steam:700009", "Petit Jeu", &[]);
    let mut facts = GameFacts::default();
    facts.suggested.insert(found.key.clone());
    let view = dashboard(&[hades, quiet, found], &[], &facts);
    let rows: Vec<(&str, &str, bool)> = view
        .untracked
        .iter()
        .map(|r| (r.name.as_str(), r.reason.as_str(), r.suggested))
        .collect();
    assert_eq!(
        rows,
        [
            ("Petit Jeu", "Dossier possible trouvé : à vérifier", true),
            ("Avant", "Aucune sauvegarde trouvée", false),
        ]
    );
}

fn suggestion(folder: &Path, pattern: &str) -> Suggestion {
    Suggestion {
        folder: folder.to_path_buf(),
        pattern: pattern.into(),
        files: 2,
        modified: UNIX_EPOCH + std::time::Duration::from_millis(1_800_000_000_000),
    }
}

#[test]
fn suggested_folders_are_shown_without_the_proton_or_personal_folder() {
    let game = game("steam:700009", "Petit Jeu", &[]);
    let user = Path::new("/home/deck/.local/share/Steam/steamapps/compatdata/700009/pfx/drive_c/users/steamuser");
    let short = |folder: &Path, pattern: &str| {
        let [view] = suggestion_views(&game, &[suggestion(folder, pattern)])
            .try_into()
            .unwrap();
        assert_eq!(view.folder, folder.display().to_string(), "complet dans l'aperçu");
        assert_eq!((view.files, view.modified_ms), (2, Some(1_800_000_000_000)));
        view.short.replace(MAIN_SEPARATOR_STR, "/")
    };
    for (folder, pattern, expected) in [
        (
            user.join("AppData/LocalLow/Petit Studio/Petit Jeu"),
            "<winLocalAppDataLow>/Petit Studio/Petit Jeu",
            "Petit Studio/Petit Jeu",
        ),
        (
            user.join("Documents/My Games/Petit Jeu"),
            "<winDocuments>/My Games/Petit Jeu",
            "Documents/My Games/Petit Jeu",
        ),
        (
            user.join("Saved Games/Petit Jeu"),
            "<home>/Saved Games/Petit Jeu",
            "Saved Games/Petit Jeu",
        ),
        (
            PathBuf::from("/home/deck/.config/unity3d/Studio"),
            "<xdgConfig>/unity3d/Studio",
            "unity3d/Studio",
        ),
        (
            game.install_dir.clone().unwrap().join("Saves"),
            "<base>/Saves",
            "Petit Jeu/Saves",
        ),
        (game.install_dir.clone().unwrap(), "<base>", "Petit Jeu"),
    ] {
        assert_eq!(short(&folder, pattern), expected);
    }
    let kept = Path::new("/ailleurs/Saves");
    assert_eq!(short(kept, "<root>/Saves"), "/ailleurs/Saves");
}

#[cfg(windows)]
#[test]
fn suggested_folders_on_windows_keep_its_separators() {
    let game = game("steam:700009", "Petit Jeu", &[]);
    let folder = Path::new(r"D:\Mes documents\My Games\Petit Jeu");
    let views = suggestion_views(&game, &[suggestion(folder, "<winDocuments>/My Games/Petit Jeu")]);
    assert_eq!(views[0].short, r"Documents\My Games\Petit Jeu");
}

#[test]
fn two_suggested_folders_never_look_the_same() {
    let game = game("steam:700009", "Petit Jeu", &[]);
    let data = Path::new("/pfx/drive_c/users/steamuser/AppData");
    let found = [
        suggestion(&data.join("Roaming/Petit Jeu"), "<winAppData>/Petit Jeu"),
        suggestion(&data.join("Local/Petit Jeu"), "<winLocalAppData>/Petit Jeu"),
    ];
    let views = suggestion_views(&game, &found);
    for (view, suggestion) in views.iter().zip(&found) {
        assert_eq!(view.short, suggestion.folder.display().to_string());
    }
}
