use savesync_core::LogicalPath;

use super::*;
use crate::state::Session;

const DAY: i64 = 86_400_000;
const MIN: i64 = 60_000;
const T0: i64 = 1_800_000_000_000;

fn exam() -> Examination {
    Examination {
        t0_ms: T0,
        appeared_ms: Some(T0 + MIN),
        installing: false,
        sessions: 0,
        session: None,
        seen: None,
        pending: None,
    }
}

fn leftover(name: &str) -> FileFacts {
    FileFacts {
        logical: format!("<winLocalAppData>/Pearl Abyss/CD/save/{name}"),
        modified_ms: Some(T0 - 300 * DAY),
        created_ms: Some(T0 - 400 * DAY),
        in_prefix: false,
    }
}

fn facts<'a>(exam: &'a Examination, files: &'a [FileFacts]) -> Facts<'a> {
    Facts {
        exam,
        now_ms: T0 + 2 * MIN,
        auto_retrieve: true,
        created_after: true,
        prefix_created_ms: None,
        downloading: false,
        running: false,
        files,
    }
}

fn session(start: i64, minutes: i64) -> Session {
    Session {
        start_ms: start,
        end_ms: start + minutes * MIN,
        duration_ms: minutes * MIN,
        complete: true,
    }
}

#[test]
fn leftovers_of_an_old_installation_are_new_here() {
    let exam = exam();
    let files = [leftover("slot0.sav"), leftover("slot1.sav")];
    assert_eq!(examine(&facts(&exam, &files)), Verdict::New(AsideKind::Leftovers));
    let installing = Examination {
        installing: true,
        ..exam.clone()
    };
    let unknown_dir = Facts {
        created_after: false,
        ..facts(&installing, &files)
    };
    assert_eq!(
        examine(&unknown_dir),
        Verdict::New(AsideKind::Leftovers),
        "installation en cours vue : preuve suffisante"
    );
    let no_creation = [FileFacts {
        created_ms: None,
        ..leftover("slot0.sav")
    }];
    assert_eq!(
        examine(&facts(&exam, &no_creation)),
        Verdict::New(AsideKind::Leftovers),
        "une date de création illisible n'exclut rien"
    );
}

type Change = fn(&mut Facts<'_>);

/// Chaque critère qui échoue mène au cas 4 ; seuls le téléchargement et le jeu ouvert font attendre.
#[test]
fn each_criterion_leads_to_both_kept() {
    let base = exam();
    let files = [leftover("slot0.sav")];
    let check = |exam: &Examination, change: Change, files: &[FileFacts], expected: Verdict, why: &str| {
        let mut f = facts(exam, files);
        change(&mut f);
        assert_eq!(examine(&f), expected, "{why}");
    };
    let same: Change = |_| {};
    check(
        &base,
        |f| f.auto_retrieve = false,
        &files,
        Verdict::Not(NotNew::AutoOff),
        "réglage coupé",
    );
    check(
        &base,
        |f| f.now_ms = T0 - MIN,
        &files,
        Verdict::Not(NotNew::ClockBehind),
        "heure actuelle avant T0",
    );
    check(
        &base,
        |f| f.created_after = false,
        &files,
        Verdict::Not(NotNew::NotInstalledAfter),
        "dossier ancien, date illisible ou dossier absent sans téléchargement en cours",
    );
    let recent = [FileFacts {
        modified_ms: Some(T0 - 23 * 3_600_000),
        ..leftover("slot0.sav")
    }];
    check(
        &base,
        same,
        &recent,
        Verdict::Not(NotNew::RecentFile),
        "reste daté entre T0 − 24 h et T0",
    );
    let copied = [FileFacts {
        created_ms: Some(T0 + MIN),
        ..leftover("slot0.sav")
    }];
    check(
        &base,
        same,
        &copied,
        Verdict::Not(NotNew::CreatedAfter),
        "copié après T0 avec sa date (migration, OneDrive)",
    );
    let undated = [FileFacts {
        modified_ms: None,
        ..leftover("slot0.sav")
    }];
    check(
        &base,
        same,
        &undated,
        Verdict::Not(NotNew::UnknownDate),
        "date illisible",
    );
    let twice = Examination {
        sessions: 2,
        session: Some(session(T0 + MIN, 3)),
        ..base.clone()
    };
    check(&twice, same, &files, Verdict::Not(NotNew::Sessions), "deux parties");
    let long = Examination {
        sessions: 1,
        session: Some(session(T0 + MIN, 16)),
        ..base.clone()
    };
    check(&long, same, &files, Verdict::Not(NotNew::LongSession), "16 min");
    let late = Examination {
        sessions: 1,
        session: Some(Session {
            complete: false,
            ..session(T0 + MIN, 3)
        }),
        ..base.clone()
    };
    check(
        &late,
        same,
        &files,
        Verdict::Not(NotNew::SessionNotSeen),
        "début vu en retard ou app redémarrée pendant la partie",
    );
    check(
        &base,
        |f| f.downloading = true,
        &files,
        Verdict::Wait(Hold::Installing),
        "téléchargement en cours : rien sous <base> avant la fin",
    );
    check(
        &base,
        |f| {
            f.downloading = true;
            f.now_ms = T0 + 25 * 3_600_000;
        },
        &files,
        Verdict::Not(NotNew::StillDownloading),
        "téléchargement figé depuis plus d'un jour : envoi ordinaire",
    );
    let away = Examination {
        t0_ms: T0 - 3 * DAY,
        appeared_ms: Some(T0 - 30 * MIN),
        ..base.clone()
    };
    check(
        &away,
        |f| f.downloading = true,
        &files,
        Verdict::Wait(Hold::Installing),
        "app arrêtée trois jours, téléchargement commencé il y a 30 min : l'attente part de l'apparition",
    );
    check(
        &away,
        |f| {
            f.downloading = true;
            f.now_ms = T0 + 24 * 3_600_000;
        },
        &files,
        Verdict::Not(NotNew::StillDownloading),
        "puis 24 h au plus",
    );
    let played = Examination {
        sessions: 5,
        session: Some(session(T0 + MIN, 120)),
        ..base.clone()
    };
    check(
        &played,
        |f| f.downloading = true,
        &files,
        Verdict::Not(NotNew::Sessions),
        "`downloading/<appid>` resté après plusieurs parties : les exclusions d'abord",
    );
    check(
        &base,
        |f| f.running = true,
        &files,
        Verdict::Wait(Hold::Running),
        "jeu ouvert",
    );
}

#[test]
fn a_first_launch_of_at_most_fifteen_minutes_without_leftovers_is_new_here() {
    let start = T0 + 5 * MIN;
    let first = Examination {
        sessions: 1,
        session: Some(session(start, 3)),
        seen: Some(SeenFiles {
            at_ms: T0 + MIN,
            paths: vec!["<winDocuments>/Saved Games/Hades/Old.sav".into()],
        }),
        ..exam()
    };
    let born = |name: &str, created: Option<i64>, in_prefix: bool| FileFacts {
        logical: format!("<winDocuments>/Saved Games/Hades/{name}"),
        modified_ms: Some(start + MIN),
        created_ms: created,
        in_prefix,
    };
    let in_prefix = [born("Profile1.sav", None, true)];
    let proton = Facts {
        prefix_created_ms: Some(start + 1_000),
        ..facts(&first, &in_prefix)
    };
    assert_eq!(
        examine(&proton),
        Verdict::New(AsideKind::FirstLaunch),
        "prefix né pendant la partie"
    );
    let files = [born("Profile1.sav", None, false)];
    assert_eq!(
        examine(&facts(&first, &files)),
        Verdict::New(AsideKind::FirstLaunch),
        "absent à l'examen d'avant la partie"
    );
    let created = [born("Profile1.sav", Some(start + MIN), false)];
    assert_eq!(
        examine(&facts(&first, &created)),
        Verdict::New(AsideKind::FirstLaunch),
        "créé pendant la partie, absent à l'examen d'avant"
    );
    let renamed = [born("Old.sav", Some(start + MIN), false)];
    assert_eq!(
        examine(&facts(&first, &renamed)),
        Verdict::Not(NotNew::FileBefore),
        "reste réécrit par renommage pendant une partie de 12 min : sa date de création ne suffit pas"
    );
    let at_fifteen = Examination {
        session: Some(session(start, 15)),
        ..first.clone()
    };
    assert_eq!(
        examine(&facts(&at_fifteen, &created)),
        Verdict::New(AsideKind::FirstLaunch)
    );

    let resumed = [born("Old.sav", None, false)];
    assert_eq!(
        examine(&facts(&first, &resumed)),
        Verdict::Not(NotNew::FileBefore),
        "reste repris pendant la partie"
    );
    let before = [born("Profile1.sav", Some(T0 - DAY), false)];
    assert_eq!(examine(&facts(&first, &before)), Verdict::Not(NotNew::FileBefore));
    let between = [born("Profile1.sav", Some(T0 + 2 * MIN), false)];
    assert_eq!(
        examine(&facts(&first, &between)),
        Verdict::Not(NotNew::CreatedAfter),
        "créé après T0, hors de la partie vue"
    );
    let unseen = Examination {
        seen: None,
        ..first.clone()
    };
    assert_eq!(
        examine(&facts(&unseen, &files)),
        Verdict::Not(NotNew::FileBefore),
        "rien ne dit qu'il n'existait pas avant"
    );
    assert_eq!(
        examine(&facts(&unseen, &created)),
        Verdict::Not(NotNew::FileBefore),
        "une date de création dans la partie ne suffit pas seule"
    );
    let installing = Facts {
        downloading: true,
        ..facts(&first, &files)
    };
    assert_eq!(
        examine(&installing),
        Verdict::New(AsideKind::FirstLaunch),
        "partie vue : un téléchargement resté affiché ne retient rien"
    );
    let seen_during = Examination {
        seen: Some(SeenFiles {
            at_ms: start + MIN,
            paths: Vec::new(),
        }),
        ..first.clone()
    };
    assert_eq!(
        examine(&facts(&seen_during, &files)),
        Verdict::Not(NotNew::FileBefore),
        "un examen fait pendant la partie ne prouve rien"
    );
    let old_prefix = Facts {
        prefix_created_ms: Some(T0 - DAY),
        ..facts(&unseen, &in_prefix)
    };
    assert_eq!(
        examine(&old_prefix),
        Verdict::Not(NotNew::FileBefore),
        "carte SD : prefix ancien"
    );
}

fn entry(path: &str) -> Entry {
    Entry {
        path: LogicalPath::parse(path).unwrap(),
        sha256: Sha256::digest(path.as_bytes()),
        size: 1,
        mtime_ms: UnixMillis(1),
    }
}

fn user(account_id: u32, most_recent: bool) -> SteamUser {
    SteamUser {
        account_id,
        persona_name: None,
        most_recent,
    }
}

#[test]
fn only_the_active_steam_account_and_folders_the_head_has() {
    let users = [user(12_345, true), user(777, false)];
    let head = [
        entry("<winLocalAppData>/Pearl Abyss/CD/save/slot0.sav"),
        entry("<root>/userdata/12345/3321460/remote/slot.sav"),
    ];
    let found = [entry("<winLocalAppData>/Pearl Abyss/CD/save/old.sav")];
    assert!(accounts_ok(&found, &head, &users));
    assert!(accounts_ok(
        &[entry("<winLocalAppData>/pearl abyss/cd/SAVE/old.sav")],
        &head,
        &users
    ));

    let other = [entry("<root>/userdata/777/3321460/remote/slot.sav")];
    assert!(
        !accounts_ok(&other, &head, &users),
        "fichiers trouvés d'un autre compte"
    );
    let every_account = [
        entry("<root>/userdata/12345/3321460/remote/slot.sav"),
        entry("<root>/userdata/777/3321460/remote/slot.sav"),
        entry("<root>/userdata/4242/3321460/remote/slot.sav"),
    ];
    assert!(
        !accounts_ok(&found, &every_account, &users),
        "tête d'un appareil compromis remplie de tous les comptes"
    );
    let by_id64 = [entry(&format!(
        "<winAppData>/Jeu/{}/profile.sav",
        users[1].steam_id64()
    ))];
    assert!(
        !accounts_ok(&[], &by_id64, &users),
        "<storeUserId> d'un autre compte d'ici"
    );
    assert!(!accounts_ok(
        &[entry("<winLocalAppData>/Pearl Abyss/CD/autre/old.sav")],
        &head,
        &users
    ));
    assert!(
        !accounts_ok(&[], &head, &[user(12_345, true), user(777, true)]),
        "deux comptes « MostRecent » : aucun compte actif sûr"
    );
    assert!(
        accounts_ok(&found, &head[..1], &[]),
        "sans dossier de compte, rien à vérifier"
    );
}

#[test]
fn labels_never_carry_device_names() {
    assert_eq!(label(AsideKind::Leftovers), "Anciens fichiers trouvés à l'installation");
    assert_eq!(label(AsideKind::FirstLaunch), "Partie du premier lancement");
    assert_eq!(taken_label(AsideKind::Leftovers), "Anciens fichiers repris");
    assert_eq!(
        taken_label(AsideKind::FirstLaunch),
        "Partie du premier lancement reprise"
    );
    let mut a = vec![entry("<home>/b"), entry("<home>/a")];
    let digest = content_digest(&a);
    a.reverse();
    assert_eq!(
        content_digest(&a),
        digest,
        "même contenu, même empreinte, quel que soit l'ordre"
    );
    assert_eq!(newest(&[entry("<home>/a")]), Some(1));
    let mut undated = entry("<home>/a");
    undated.mtime_ms = UnixMillis(0);
    assert_eq!(newest(&[undated]), None, "date illisible : pas de parenthèse");
}

fn shortcut(dir: &str) -> DetectedGame {
    DetectedGame {
        key: "nonsteam:jeu".parse().unwrap(),
        name: "Jeu".into(),
        source: GameSource::NonSteam,
        installed: true,
        steam_cloud: false,
        steam_appid: Some(3_000_000_001),
        steam_root: std::path::PathBuf::new(),
        install_dir: Some(std::path::PathBuf::from(dir)),
        proton_prefix: None,
        manifest_titles: Vec::new(),
        registry_ignored: false,
        confidence: crate::detect::Confidence::Manifest,
        files: Vec::new(),
        save_locations: Vec::new(),
        truncated: false,
        key_collision: false,
        suggested_key: None,
        aliases: Vec::new(),
    }
}

/// Chemins de Linux : `/home/deck` n'est pas un chemin absolu sous Windows.
#[cfg(unix)]
#[test]
fn the_folder_of_a_launcher_or_too_broad_never_proves_an_installation() {
    let host = crate::detect::Host::Linux(crate::detect::LinuxDirs::under_home(Path::new("/home/deck"), "deck"));
    let dirs = |dir: &str| install_dirs(&shortcut(dir), &host);
    assert_eq!(
        dirs("/home/deck/Jeux/Celeste"),
        [std::path::PathBuf::from("/home/deck/Jeux/Celeste")]
    );
    for dir in [
        "/usr/bin",
        "/home/deck",
        "/home",
        "/",
        "/home/deck/.local/share/BoilR",
        "/home/deck/Applications/steam-rom-manager",
        "/home/deck/Games/Heroic",
        "/var/lib/flatpak/exports/bin",
        "Jeux/relatif",
    ] {
        assert!(dirs(dir).is_empty(), "{dir}");
    }
    let mut steam = shortcut("/home/deck/Games/Heroic/Celeste");
    steam.source = GameSource::Steam;
    assert_eq!(
        install_dirs(&steam, &host).len(),
        1,
        "seul un raccourci peut viser un lanceur"
    );
}

#[cfg(windows)]
#[test]
fn the_folder_of_a_launcher_or_too_broad_never_proves_an_installation_on_windows() {
    let dirs = crate::detect::WindowsDirs::under_profile(Path::new(r"C:\Users\Ana"), Path::new(r"C:\"), "Ana");
    let host = crate::detect::Host::Windows(dirs);
    let found = |dir: &str| install_dirs(&shortcut(dir), &host);
    assert_eq!(
        found(r"C:\Jeux\Celeste"),
        [std::path::PathBuf::from(r"C:\Jeux\Celeste")]
    );
    for dir in [
        r"C:\Windows\System32",
        r"C:\Users\Ana",
        r"C:\Users",
        r"C:\",
        r"C:\Users\Ana\AppData\Roaming\BoilR",
        r"C:\Program Files\Heroic",
        r"Jeux\relatif",
    ] {
        assert!(found(dir).is_empty(), "{dir}");
    }
    let mut steam = shortcut(r"C:\Jeux\Heroic\Celeste");
    steam.source = GameSource::Steam;
    assert_eq!(
        install_dirs(&steam, &host).len(),
        1,
        "seul un raccourci peut viser un lanceur"
    );
}
