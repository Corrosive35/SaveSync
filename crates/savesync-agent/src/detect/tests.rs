use std::path::Path;

use savesync_core::GameKey;

use super::fixtures::{SteamTree, write_files};
use super::manifest::tests::mini;
use super::paths::PROTON_USER_DIR;
use super::*;

const U: &str = PROTON_USER_DIR;

fn key(text: &str) -> GameKey {
    text.parse().unwrap()
}

fn case_insensitive_fs(dir: &Path) -> bool {
    std::fs::write(dir.join("CaseProbe"), b"").unwrap();
    dir.join("caseprobe").exists()
}

fn linux_options<'a>(tree: &SteamTree, manifest: Option<&'a Manifest>) -> ScanOptions<'a> {
    let mut options = ScanOptions::new(Host::Linux(tree.linux_dirs()));
    options.steam_roots = Some(vec![tree.root.clone()]);
    options.manifest = manifest;
    options
}

fn logical(game: &DetectedGame) -> Vec<String> {
    game.files.iter().map(|f| f.logical.to_string()).collect()
}

fn game<'r>(report: &'r ScanReport, text: &str) -> &'r DetectedGame {
    report.game(&key(text)).unwrap_or_else(|| {
        panic!(
            "{text} absent : {:#?}",
            report.games.iter().map(|g| &g.key).collect::<Vec<_>>()
        )
    })
}

#[test]
fn linux_games_are_found_and_named_like_the_prototype() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = SteamTree::linux(tmp.path());
    tree.login_user(12_345, "Ana", true);
    tree.game(367_520, "Hollow Knight", None);
    tree.prefix(
        367_520,
        &[(
            &format!("{U}/AppData/LocalLow/Team Cherry/Hollow Knight/user1.dat"),
            b"hk",
        )],
    );
    tree.game(620, "Portal 2", None);
    tree.prefix(620, &[]);
    tree.cloud(12_345, 620);
    tree.remote_file(12_345, 620, "save.dat", b"p2");
    tree.shortcut(12_345, 3_000_000_001, "Céleste", "/games/Celeste.exe");
    tree.prefix(
        3_000_000_001,
        &[(&format!("{U}/AppData/Local/Celeste/Saves/0.celeste"), b"c")],
    );
    std::fs::create_dir_all(tree.root.join("steamapps/compatdata/999/pfx")).unwrap();
    tree.prefix(228_980, &[(&format!("{U}/Documents/x.txt"), b"x")]);
    for (appid, name, tool) in [
        (2_805_730, "Proton 9.0", true),
        (1_493_710, "Proton Experimental", true),
        (1_628_350, "Steam Linux Runtime 3.0 (sniper)", false),
        (1_826_330, "Proton EasyAntiCheat Runtime", false),
        (3_658_110, "Proton 10.0", false),
    ] {
        tree.game(appid, name, None);
        if tool {
            tree.tool_manifest(name, None);
        }
        tree.prefix(appid, &[(&format!("{U}/Documents/x.txt"), b"x")]);
    }
    tree.prefix(0, &[(&format!("{U}/AppData/Local/Celeste/Saves/0.celeste"), b"c")]);
    tree.prefix(
        3_000_000_099,
        &[(&format!("{U}/Documents/My Games/Oublié/s.sav"), b"o")],
    );
    let disk = tmp.path().join("disque2");
    tree.library(&disk);
    tree.game(400, "Portal", Some(&disk));
    tree.prefix_in(&disk, 400, &[]);
    tree.prefix(4_242, &[(&format!("{U}/Saved Games/Désinstallé/s.sav"), b"d")]);

    let report = scan(&linux_options(&tree, None));
    let names: Vec<(String, &str)> = report
        .games
        .iter()
        .map(|g| (g.key.to_string(), g.name.as_str()))
        .collect();
    assert_eq!(
        names,
        [
            ("nonsteam:celeste".to_owned(), "Céleste"),
            ("steam:367520".into(), "Hollow Knight"),
            ("steam:4242".into(), "Jeu Steam 4242"),
            ("steam:400".into(), "Portal"),
            ("steam:620".into(), "Portal 2"),
        ]
    );
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);
    assert!(!report.manifest_used);

    let hk = game(&report, "steam:367520");
    assert_eq!(
        logical(hk),
        ["<winLocalAppDataLow>/Team Cherry/Hollow Knight/user1.dat"]
    );
    assert_eq!(hk.confidence, Confidence::Heuristic);
    assert!(hk.needs_confirmation());
    assert_eq!(hk.folder_labels(4), ["Team Cherry/Hollow Knight"]);
    assert_eq!(hk.files[0].env, EnvKind::Proton);
    assert_eq!(hk.files[0].size, 2);
    assert!(hk.installed && !hk.steam_cloud);

    let portal2 = game(&report, "steam:620");
    assert!(portal2.steam_cloud);
    assert_eq!(logical(portal2), ["<root>/userdata/12345/620/remote/save.dat"]);
    assert_eq!(portal2.confidence, Confidence::SteamRemote);
    assert!(!portal2.needs_confirmation());

    let portal = game(&report, "steam:400");
    assert_eq!(portal.confidence, Confidence::Unknown);
    assert!(
        portal
            .proton_prefix
            .as_ref()
            .unwrap()
            .starts_with(host::real_path(&disk).unwrap())
    );

    let celeste = game(&report, "nonsteam:celeste");
    assert_eq!(celeste.source, GameSource::NonSteam);
    assert_eq!(celeste.steam_appid, Some(3_000_000_001));
    assert_eq!(logical(celeste), ["<winLocalAppData>/Celeste/Saves/0.celeste"]);

    let uninstalled = game(&report, "steam:4242");
    assert_eq!(uninstalled.source, GameSource::ProtonPrefix);
    assert!(!uninstalled.installed);
    assert_eq!(logical(uninstalled), ["<home>/Saved Games/Désinstallé/s.sav"]);

    let orphans: Vec<(u32, Vec<String>)> = report
        .orphan_prefixes
        .iter()
        .map(|o| (o.appid, o.folder_labels.clone()))
        .collect();
    assert_eq!(
        orphans,
        [(0, vec!["Celeste".into()]), (3_000_000_099, vec!["Oublié".into()])]
    );
    assert_eq!(report.steam_installs.len(), 1);
    assert_eq!(report.steam_installs[0].users[0].persona_name.as_deref(), Some("Ana"));
}

#[test]
fn manifest_locations_on_linux_proton_and_native() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = SteamTree::linux(tmp.path());
    let manifest = mini();
    tree.login_user(12_345, "Ana", true);

    let base = tree.game(504_230, "Celeste", None);
    write_files(&base, &[("Saves/a.celeste", b"a"), ("Saves/readme.txt", b"r")]);
    tree.prefix(
        504_230,
        &[
            (&format!("{U}/AppData/Local/Celeste/Saves/0.celeste"), b"0"),
            (&format!("{U}/AppData/Local/Celeste/Settings.celeste"), b"s"),
            (&format!("{U}/Documents/autre-jeu/x.sav"), b"x"),
        ],
    );
    tree.remote_file(12_345, 504_230, "cloud.dat", b"c");
    tree.cloud(12_345, 504_230);

    tree.game(367_520, "Hollow Knight", None);
    write_files(
        &tree.home,
        &[(".config/unity3d/Team Cherry/Hollow Knight/user1.dat", b"hk")],
    );

    tree.shortcut(12_345, 3_000_000_010, "Pokémon Fan Game", "/jeux/poke/Game.exe");
    tree.prefix(
        3_000_000_010,
        &[(&format!("{U}/AppData/Roaming/PokeFan/steamuser/save.dat"), b"p")],
    );
    tree.shortcut(12_345, 3_000_000_011, "Ведьмак", "/jeux/w/w.exe");
    tree.prefix(3_000_000_011, &[(&format!("{U}/Documents/Ведьмак/saves/1.sav"), b"w")]);

    tree.game(7, "Glob Game", None);
    tree.prefix(
        7,
        &[
            (&format!("{U}/AppData/Roaming/globgame/slot1.sav"), b"1"),
            (&format!("{U}/AppData/Roaming/GlobGame/slot2.sav"), b"2"),
            (&format!("{U}/AppData/Roaming/GlobGame/slot10.sav"), b"x"),
            (&format!("{U}/AppData/Escape/x.sav"), b"x"),
            (&format!("{U}/Saved Games/GlobGame/a/b/c.sav"), b"c"),
            (&format!("{U}/Saved Games/GlobGame/a/b/c.txt"), b"x"),
        ],
    );

    tree.game(8, "GameFolderX", None);
    tree.prefix(8, &[(&format!("{U}/Documents/My Games/GameFolderX/save.dat"), b"g")]);

    tree.game(6, "Unity Prefs", None);
    tree.prefix(
        6,
        &[(&format!("{U}/AppData/LocalLow/Studio/Unity Prefs/prefs.dat"), b"u")],
    );

    let report = scan(&linux_options(&tree, Some(&manifest)));
    assert!(report.manifest_used);

    let celeste = game(&report, "steam:504230");
    assert_eq!(
        logical(celeste),
        [
            "<base>/Saves/a.celeste",
            "<root>/userdata/12345/504230/remote/cloud.dat",
            "<winLocalAppData>/Celeste/Saves/0.celeste",
        ]
    );
    assert_eq!(celeste.confidence, Confidence::Manifest);
    assert!(celeste.files.iter().all(|f| f.origin == Confidence::Manifest));
    assert!(celeste.steam_cloud);
    assert_eq!(celeste.manifest_titles, ["Celeste"]);

    let mut with_config = linux_options(&tree, Some(&manifest));
    with_config.include_config = true;
    let report_config = scan(&with_config);
    assert!(
        logical(game(&report_config, "steam:504230")).contains(&"<winLocalAppData>/Celeste/Settings.celeste".into())
    );

    let hk = game(&report, "steam:367520");
    assert_eq!(logical(hk), ["<xdgConfig>/unity3d/Team Cherry/Hollow Knight/user1.dat"]);
    assert_eq!(hk.files[0].env, EnvKind::LinuxNative);

    assert_eq!(
        logical(game(&report, "nonsteam:pokemon-fan-game")),
        ["<winAppData>/PokeFan/steamuser/save.dat"]
    );
    let witcher = game(&report, "nonsteam:ведьмак");
    assert_eq!(logical(witcher), ["<winDocuments>/Ведьмак/saves/1.sav"]);
    assert_eq!(witcher.name, "Ведьмак");

    let expected: &[&str] = if case_insensitive_fs(&tree.root) {
        // NTFS : `globgame` et `GlobGame` sont un seul et même dossier.
        &[
            "<home>/Saved Games/GlobGame/a/b/c.sav",
            "<winAppData>/globgame/slot1.sav",
            "<winAppData>/globgame/slot2.sav",
        ]
    } else {
        &[
            "<home>/Saved Games/GlobGame/a/b/c.sav",
            "<winAppData>/GlobGame/slot2.sav",
            "<winAppData>/globgame/slot1.sav",
        ]
    };
    assert_eq!(logical(game(&report, "steam:7")), expected);
    assert_eq!(
        logical(game(&report, "steam:8")),
        ["<winDocuments>/My Games/GameFolderX/save.dat"]
    );

    let prefs = game(&report, "steam:6");
    assert!(prefs.registry_ignored);
    assert_eq!(prefs.confidence, Confidence::Heuristic);
    assert_eq!(logical(prefs), ["<winLocalAppDataLow>/Studio/Unity Prefs/prefs.dat"]);
}

#[test]
fn windows_machine_and_portability_with_proton() {
    let tmp = tempfile::tempdir().unwrap();
    let manifest = mini();

    let win = SteamTree::windows(&tmp.path().join("pc"));
    win.login_user(12_345, "Ana", true);
    win.game(504_230, "Celeste", None);
    win.game(1_145_360, "Hades", None);
    win.remote_file(12_345, 504_230, "cloud.dat", b"c");
    let mut dirs = win.windows_dirs();
    dirs.documents = dirs.profile.join("OneDrive/Documents");
    write_files(&dirs.local_app_data, &[("Celeste/Saves/0.celeste", b"0")]);
    write_files(&dirs.documents, &[("Saved Games/Hades/Profile1.sav", b"h")]);
    win.shortcut(12_345, 3_000_000_001, "Ведьмак", "C:\\Jeux\\Witcher\\w.exe");
    write_files(&dirs.documents, &[("Ведьмак/saves/1.sav", b"w")]);
    win.prefix(
        504_230,
        &[(&format!("{U}/AppData/Local/Celeste/Saves/proton-only.celeste"), b"x")],
    );

    let mut options = ScanOptions::new(Host::Windows(dirs.clone())).with_manifest(&manifest);
    options.steam_roots = Some(vec![win.root.clone()]);
    let report = scan(&options);
    let celeste_win = game(&report, "steam:504230");
    assert_eq!(
        logical(celeste_win),
        [
            "<root>/userdata/12345/504230/remote/cloud.dat",
            "<winLocalAppData>/Celeste/Saves/0.celeste",
        ]
    );
    assert!(celeste_win.files.iter().all(|f| f.env == EnvKind::WindowsNative));
    assert!(celeste_win.proton_prefix.is_none());
    assert_eq!(
        logical(game(&report, "steam:1145360")),
        ["<winDocuments>/Saved Games/Hades/Profile1.sav"]
    );
    assert_eq!(
        logical(game(&report, "nonsteam:ведьмак")),
        ["<winDocuments>/Ведьмак/saves/1.sav"]
    );
    assert!(report.orphan_prefixes.is_empty());

    let deck = SteamTree::linux(&tmp.path().join("deck"));
    deck.login_user(12_345, "Ana", true);
    deck.game(504_230, "Celeste", None);
    deck.game(1_145_360, "Hades", None);
    deck.remote_file(12_345, 504_230, "cloud.dat", b"c");
    deck.prefix(
        504_230,
        &[(&format!("{U}/AppData/Local/Celeste/Saves/0.celeste"), b"0")],
    );
    deck.prefix(
        1_145_360,
        &[(&format!("{U}/Documents/Saved Games/Hades/Profile1.sav"), b"h")],
    );
    let report_deck = scan(&linux_options(&deck, Some(&manifest)));
    for key in ["steam:504230", "steam:1145360"] {
        assert_eq!(logical(game(&report, key)), logical(game(&report_deck, key)), "{key}");
    }

    let proton = Environment::proton(game(&report_deck, "steam:504230").proton_prefix.as_ref().unwrap());
    for file in &celeste_win.files {
        if file.logical.root() == &savesync_core::RootToken::WinLocalAppData {
            let target = proton.resolve(&file.logical).unwrap();
            assert!(target.ends_with("pfx/drive_c/users/steamuser/AppData/Local/Celeste/Saves/0.celeste"));
            assert!(target.is_file());
        }
    }
}

#[test]
fn colliding_non_steam_names_get_a_custom_key_suggestion() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = SteamTree::linux(tmp.path());
    tree.shortcut(1, 3_000_000_001, "Celeste", "/a/Celeste.exe");
    tree.shortcut(1, 3_000_000_002, "Céleste!", "/b/Celeste.exe");
    tree.shortcut(1, 3_000_000_003, "Autre", "/c/autre.exe");
    tree.shortcut(2, 3_000_000_003, "Autre", "/c/autre.exe");

    let report = scan(&linux_options(&tree, None));
    assert_eq!(report.key_collisions.len(), 1);
    let collision = &report.key_collisions[0];
    assert_eq!(collision.key, key("nonsteam:celeste"));
    assert_eq!(
        collision.games,
        [
            (Some(3_000_000_001), "Celeste".to_owned()),
            (Some(3_000_000_002), "Céleste!".to_owned())
        ]
    );
    let flagged: Vec<&DetectedGame> = report.games.iter().filter(|g| g.key_collision).collect();
    assert_eq!(flagged.len(), 2);
    assert!(flagged.iter().all(|g| g.needs_confirmation()));
    let suggestion = flagged[0].suggested_key.clone().unwrap();
    assert!(matches!(suggestion, GameKey::Custom(_)));
    assert_ne!(flagged[0].suggested_key, flagged[1].suggested_key);
    assert!(!game(&report, "nonsteam:autre").key_collision);

    let mut options = linux_options(&tree, None);
    options.key_overrides.insert(3_000_000_002, suggestion.clone());
    let report = scan(&options);
    assert!(report.key_collisions.is_empty());
    assert_eq!(game(&report, &suggestion.to_string()).name, "Céleste!");
}

#[test]
fn file_limit_is_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = SteamTree::linux(tmp.path());
    tree.game(10, "Gros Jeu", None);
    let files: Vec<String> = (0..5).map(|i| format!("{U}/Documents/Gros/{i}.sav")).collect();
    let entries: Vec<(&str, &[u8])> = files.iter().map(|f| (f.as_str(), &b"x"[..])).collect();
    tree.prefix(10, &entries);
    let mut options = linux_options(&tree, None);
    options.max_files_per_game = 2;
    let report = scan(&options);
    let big = game(&report, "steam:10");
    assert_eq!(big.files.len(), 2);
    assert!(big.truncated);
    assert!(report.warnings.contains(&ScanWarning::TooManyFiles {
        game: key("steam:10"),
        limit: 2
    }));
}

#[test]
fn flatpak_steam_native_games_use_the_sandbox_home_and_are_listed_once() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home/deck");
    let sandbox = home.join(".var/app/com.valvesoftware.Steam");
    let tree = SteamTree::at(&sandbox.join(".local/share/Steam"), &home);
    tree.game(367_520, "Hollow Knight", None);
    write_files(
        &sandbox,
        &[(".config/unity3d/Team Cherry/Hollow Knight/user1.dat", b"hk")],
    );
    write_files(&home, &[(".config/unity3d/Team Cherry/Hollow Knight/other.dat", b"x")]);
    let manifest = mini();
    let mut options = linux_options(&tree, Some(&manifest));
    options.steam_roots = Some(vec![tree.root.clone(), tree.root.join("steamapps/..")]);
    let report = scan(&options);
    assert_eq!(report.steam_installs.len(), 1);
    assert_eq!(report.steam_installs[0].packaging, Packaging::Flatpak);
    assert_eq!(report.games.len(), 1);
    assert_eq!(
        logical(&report.games[0]),
        ["<xdgConfig>/unity3d/Team Cherry/Hollow Knight/user1.dat"]
    );
    assert!(
        report.games[0].files[0]
            .path
            .starts_with(host::real_path(&sandbox).unwrap())
    );
}

#[test]
fn no_steam_at_all_gives_an_empty_report() {
    let tmp = tempfile::tempdir().unwrap();
    let mut options = ScanOptions::new(Host::Linux(LinuxDirs::under_home(tmp.path(), "x")));
    options.steam_roots = Some(vec![
        tmp.path().join("absent"),
        Path::new("relative/steam").to_path_buf(),
    ]);
    let report = scan(&options);
    assert!(report.games.is_empty() && report.steam_installs.is_empty() && report.warnings.is_empty());
    let report = scan(&ScanOptions::new(Host::Linux(LinuxDirs::under_home(tmp.path(), "x"))));
    if !cfg!(windows) {
        assert!(report.games.is_empty());
    }
}

#[cfg(unix)]
#[test]
fn symlinks_in_a_prefix_are_never_followed_during_a_scan() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = SteamTree::linux(tmp.path());
    tree.game(10, "Jeu", None);
    let compat = tree.prefix(10, &[(&format!("{U}/Documents/save.dat"), b"s")]);
    let outside = tmp.path().join("ailleurs");
    write_files(&outside, &[("perso.txt", b"hors du jeu")]);
    std::os::unix::fs::symlink(&outside, compat.join(U).join("Documents/lien")).unwrap();
    std::os::unix::fs::symlink("/", compat.join("pfx/dosdevices-z")).unwrap();
    let report = scan(&linux_options(&tree, None));
    assert_eq!(logical(game(&report, "steam:10")), ["<winDocuments>/save.dat"]);
}

#[test]
fn save_locations_follow_the_manifest_patterns_even_before_the_first_save() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = SteamTree::linux(tmp.path());
    let manifest = mini();
    tree.login_user(12_345, "Ana", true);
    tree.game(367_520, "Hollow Knight", None);
    let report = scan(&linux_options(&tree, Some(&manifest)));
    let knight = game(&report, "steam:367520");
    assert!(knight.files.is_empty(), "pas encore de save");
    let saves = tree.home.join(".config/unity3d/Team Cherry/Hollow Knight");
    let found = |path: &Path| knight.save_locations.iter().any(|l| l.contains(path));
    assert!(found(&saves.join("user1.dat")), "{:?}", knight.save_locations);
    assert!(!found(&tree.home.join(".config/unity3d/Team Cherry/Autre/user1.dat")));
    assert!(!found(&tree.home.join(".config/autostart/x.desktop")));
}

#[test]
fn save_location_patterns() {
    let location = |pattern: &[&str], case_insensitive| SaveLocation {
        root: PathBuf::from("/jeux/racine"),
        pattern: pattern.iter().map(|p| (*p).to_owned()).collect(),
        case_insensitive,
    };
    let path = |rel: &str| PathBuf::from("/jeux/racine").join(rel);
    let saves = location(&["Saves", "*.sav"], false);
    assert!(saves.contains(&path("Saves/1.sav")));
    assert!(!saves.contains(&path("Saves/1.exe")));
    assert!(!saves.contains(&path("saves/1.sav")), "sensible à la casse sous Linux");
    assert!(location(&["Saves", "*.sav"], true).contains(&path("saves/1.SAV")));
    let deep = location(&["**", "profile"], false);
    assert!(deep.contains(&path("profile/a.dat")));
    assert!(deep.contains(&path("x/y/profile/a.dat")));
    assert!(!deep.contains(&path("x/y/autre/a.dat")));
    assert!(SaveLocation::dir("/jeux/racine").contains(&path("n'importe/quoi")));
    assert!(!saves.contains(Path::new("/jeux/autre/Saves/1.sav")));
    assert!(!saves.contains(&path("Saves/../../x.sav")), "jamais de remontée");
}

#[test]
fn only_a_name_proper_to_one_game_makes_a_shared_root_a_save_folder() {
    let windows = Environment::windows_native(&WindowsDirs::under_profile(
        Path::new("/C/Users/Ana"),
        Path::new("/C"),
        "Ana",
    ));
    let linux = Environment::linux_native(&LinuxDirs::under_home(Path::new("/home/deck"), "deck"));
    let shared = |env: &Environment, rule: &str| {
        let (token, rest) = rule.strip_prefix('<').unwrap().split_once('>').unwrap();
        let location = SaveLocation {
            root: env
                .root_dir(&RootToken::from_name(token).unwrap())
                .unwrap()
                .to_path_buf(),
            pattern: rest.split('/').filter(|p| !p.is_empty()).map(str::to_owned).collect(),
            case_insensitive: env.kind().case_insensitive(),
        };
        location.on_shared_root(std::slice::from_ref(env))
    };
    for (env, rule) in [
        (&windows, "<home>/ACH_*.DAT"),
        (&linux, "<xdgConfig>/Vampire_Survivors_*/SaveData.sav"),
        (&linux, "<home>/.local/share/fs.json*"),
        (&windows, "<home>/AppData/LocalLow/Team Cherry/*"),
        (&windows, "<winLocalAppData>/Packages/poncle.VampireSurvivors/*"),
        (&windows, "<winDocuments>/[S]ave*"),
        (&linux, "<home>/.factorio"),
    ] {
        assert!(!shared(env, rule), "{rule} : dossier de saves");
    }
    for (env, rule) in [
        (&linux, "<home>/*"),
        (&linux, "<home>/**/*"),
        (&linux, "<home>/.bas*"),
        (&windows, "<home>/ACH*"),
        (&windows, "<winAppData>/Micro*"),
        (&windows, "<home>/AppD*"),
        (&windows, "<home>/appdata/ROAMING/*"),
        (&linux, "<xdgConfig>/syst*"),
        (&linux, "<xdgConfig>/AUTO*"),
        (&linux, "<xdgData>/Stea*"),
        (&linux, "<home>/.config"),
        (&linux, "<home>"),
    ] {
        assert!(shared(env, rule), "{rule} : écarté sans aperçu");
    }
}

/// Écrit à la main : jamais d'extrait du vrai manifeste.
const FOLDERS: &str = r#"---
Skyrim Special Edition:
  files:
    <winDocuments>/My Games/Skyrim Special Edition/Saves:
      when:
        - os: windows
  installDir:
    Skyrim Special Edition: {}
  steam:
    id: 489830
Jeu Fictif:
  files:
    <winDocuments>/Jeu Fictif:
      when:
        - os: windows
  installDir:
    Win64: {}
    Binaries: {}
Mon Jeu:
  files:
    <winLocalAppData>/MonJeu/Saved/SaveGames:
      when:
        - os: windows
  installDir:
    MonJeu: {}
  launch:
    <base>/Binaries/Win64/MonJeu-Win64-Shipping.exe:
      - when:
          - os: windows
Jeu Base:
  files:
    <base>/Saved:
      when:
        - os: windows
  installDir:
    JeuBase: {}
  launch:
    <base>/JeuBase/Binaries/Win64/JeuBase-Win64-Shipping.exe:
      - when:
          - os: windows
Sans Règle:
  registry:
    HKEY_CURRENT_USER/Software/SansRegle:
      tags:
        - save
  installDir:
    SansRegle: {}
"#;

fn folders() -> Manifest {
    Manifest::from_yaml(FOLDERS.as_bytes()).unwrap().manifest
}

/// Chemins de Linux : `/jeux` n'est pas un chemin absolu sous Windows.
#[cfg(unix)]
#[test]
fn a_shortcut_named_freely_is_found_by_its_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = SteamTree::linux(tmp.path());
    let manifest = mini();
    tree.login_user(12_345, "Ana", true);
    tree.shortcut(
        12_345,
        3_000_000_021,
        "Mon jeu de montagne",
        "/jeux/Celeste/Celeste.exe",
    );
    tree.shortcut(
        12_345,
        3_000_000_022,
        "Lancé par Heroic",
        "/home/deck/Games/Heroic/Celeste/Celeste.exe",
    );
    tree.shortcut(12_345, 3_000_000_023, "Hollow Knight", "/jeux/Celeste/hk.exe");
    tree.shortcut(12_345, 3_000_000_024, "Rien de connu", "/jeux/Inconnu/jeu.exe");
    let report = scan(&linux_options(&tree, Some(&manifest)));
    let titles = |text: &str| game(&report, text).manifest_titles.clone();
    assert_eq!(
        titles("nonsteam:mon-jeu-de-montagne"),
        ["Celeste"],
        "dossier d'installation"
    );
    assert!(titles("nonsteam:lance-par-heroic").is_empty(), "dossier d'un lanceur");
    assert_eq!(
        titles("nonsteam:hollow-knight"),
        ["Hollow Knight"],
        "le nom passe d'abord"
    );
    assert!(titles("nonsteam:rien-de-connu").is_empty());
    assert!(!game(&report, "nonsteam:rien-de-connu").incomplete);
    let without = scan(&linux_options(&tree, None));
    assert!(game(&without, "nonsteam:rien-de-connu").incomplete, "sans manifeste");
}

/// Un jeu Unreal ajouté par son exe de `Binaries/Win64` : ni « Win64 » ni « Binaries » ne désignent un jeu, et une
/// correspondance douteuse ne coupe pas l'heuristique qui trouve déjà ses saves.
#[cfg(unix)]
#[test]
fn generic_folders_never_designate_a_game() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = SteamTree::linux(tmp.path());
    let manifest = folders();
    tree.login_user(12_345, "Ana", true);
    tree.shortcut(
        12_345,
        3_000_000_031,
        "Mon jeu UE",
        "/jeux/Autre/Binaries/Win64/Autre-Win64-Shipping.exe",
    );
    tree.prefix(
        3_000_000_031,
        &[(&format!("{U}/AppData/Local/MonJeu/Saved/SaveGames/slot.sav"), b"s")],
    );
    tree.shortcut(
        12_345,
        3_000_000_032,
        "Unreal du manifeste",
        "/jeux/MonJeu/Binaries/Win64/MonJeu-Win64-Shipping.exe",
    );
    tree.shortcut(12_345, 3_000_000_033, "Autre programme", "/jeux/MonJeu/outil.exe");
    tree.shortcut(12_345, 3_000_000_034, "Registre seul", "/jeux/SansRegle/jeu.exe");
    tree.shortcut(
        12_345,
        3_000_000_035,
        "Nom libre",
        "/jeux/JeuBase/Binaries/Win64/JeuBase-Win64-Shipping.exe",
    );
    tree.prefix(
        3_000_000_035,
        &[(&format!("{U}/AppData/Local/JeuBase/Saved/SaveGames/partie.sav"), b"p")],
    );
    let report = scan(&linux_options(&tree, Some(&manifest)));

    let unreal = game(&report, "nonsteam:mon-jeu-ue");
    assert!(unreal.manifest_titles.is_empty(), "{:?}", unreal.manifest_titles);
    assert_eq!(logical(unreal), ["<winLocalAppData>/MonJeu/Saved/SaveGames/slot.sav"]);
    assert_eq!(unreal.confidence, Confidence::Heuristic, "toujours à confirmer");
    assert_eq!(
        game(&report, "nonsteam:unreal-du-manifeste").manifest_titles,
        ["Mon Jeu"],
        "deux niveaux génériques remontés, programme de lancement reconnu"
    );
    assert!(
        game(&report, "nonsteam:autre-programme").manifest_titles.is_empty(),
        "un autre programme du dossier"
    );
    assert!(
        game(&report, "nonsteam:registre-seul").manifest_titles.is_empty(),
        "sans règle de fichiers"
    );
    let based = game(&report, "nonsteam:nom-libre");
    assert!(
        based.manifest_titles.is_empty(),
        "dossier remonté, règles <base> : elles viseraient Binaries/Win64"
    );
    assert_eq!(
        logical(based),
        ["<winLocalAppData>/JeuBase/Saved/SaveGames/partie.sav"],
        "l'heuristique trouve toujours la partie"
    );
}

/// Deux raccourcis vers le même dossier suivraient les mêmes fichiers : aucun des deux n'est rattaché, quel que soit
/// l'ordre de `shortcuts.vdf`.
#[cfg(unix)]
#[test]
fn two_shortcuts_to_the_same_folder_are_both_left_alone() {
    for order in [[0, 1], [1, 0]] {
        let tmp = tempfile::tempdir().unwrap();
        let tree = SteamTree::linux(tmp.path());
        let manifest = mini();
        tree.login_user(12_345, "Ana", true);
        let shortcuts = [
            (3_000_000_051, "Mon jeu A", "/jeux/Celeste/Celeste.exe"),
            (3_000_000_052, "Mon jeu B", "/jeux/Celeste/Celeste.exe"),
        ];
        for index in order {
            let (appid, name, exe) = shortcuts[index];
            tree.shortcut(12_345, appid, name, exe);
        }
        let report = scan(&linux_options(&tree, Some(&manifest)));
        for key in ["nonsteam:mon-jeu-a", "nonsteam:mon-jeu-b"] {
            assert!(game(&report, key).manifest_titles.is_empty(), "{key}, ordre {order:?}");
        }
    }
}

/// Un nom de fichier illisible : ne rien trouver ne prouve plus qu'il n'y a rien.
#[cfg(unix)]
#[test]
fn an_unreadable_file_name_makes_the_scan_incomplete() {
    use std::os::unix::ffi::OsStrExt;

    let tmp = tempfile::tempdir().unwrap();
    let tree = SteamTree::linux(tmp.path());
    let manifest = mini();
    tree.login_user(12_345, "Ana", true);
    tree.game(504_230, "Celeste", None);
    let saves = tree.home.join(".local/share/Celeste/Saves");
    std::fs::create_dir_all(&saves).unwrap();
    std::fs::write(saves.join(std::ffi::OsStr::from_bytes(b"slot\xff.celeste")), b"x").unwrap();
    let report = scan(&linux_options(&tree, Some(&manifest)));
    assert!(game(&report, "steam:504230").incomplete);
}

/// SKSE ajouté à Steam depuis le dossier de Skyrim : il ne suit pas les saves de Skyrim sous une seconde clé.
#[test]
fn a_mod_launcher_never_follows_the_files_of_its_steam_game() {
    let tmp = tempfile::tempdir().unwrap();
    let manifest = folders();
    let win = SteamTree::windows(&tmp.path().join("pc"));
    win.login_user(12_345, "Ana", true);
    let skyrim = win.game(489_830, "Skyrim Special Edition", None);
    let dirs = win.windows_dirs();
    write_files(
        &dirs.documents,
        &[("My Games/Skyrim Special Edition/Saves/Save1.ess", b"s")],
    );
    let loader = |dir: &Path| dir.join("skse64_loader.exe").to_string_lossy().into_owned();
    win.shortcut(12_345, 3_000_000_041, "SKSE", &loader(&skyrim));
    let copy = tmp.path().join("Mods/Skyrim Special Edition");
    std::fs::create_dir_all(&copy).unwrap();
    win.shortcut(12_345, 3_000_000_042, "SKSE copie", &loader(&copy));
    let mut options = ScanOptions::new(Host::Windows(dirs)).with_manifest(&manifest);
    options.steam_roots = Some(vec![win.root.clone()]);
    let report = scan(&options);

    assert_eq!(
        logical(game(&report, "steam:489830")),
        ["<winDocuments>/My Games/Skyrim Special Edition/Saves/Save1.ess"]
    );
    for key in ["nonsteam:skse", "nonsteam:skse-copie"] {
        let shortcut = game(&report, key);
        assert!(
            shortcut.manifest_titles.is_empty(),
            "{key} : {:?}",
            shortcut.manifest_titles
        );
        assert!(shortcut.files.is_empty(), "{key}");
    }
}
