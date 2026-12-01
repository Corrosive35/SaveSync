use std::path::{Path, PathBuf};

use serde_json::json;

use super::*;
use crate::detect::fixtures::{SteamTree, write_files};
use crate::detect::host::{LinuxDirs, WindowsDirs};
use crate::detect::paths::Environment;
use crate::detect::{EnvKind, Manifest, install_fingerprint, scan};

fn manifest() -> Manifest {
    Manifest::from_yaml(include_bytes!("../../../testdata/ludusavi-launchers.yaml"))
        .expect("manifeste de test")
        .manifest
}

fn write_json(path: &Path, value: serde_json::Value) {
    write_files(
        path.parent().unwrap(),
        &[(
            path.file_name().unwrap().to_str().unwrap(),
            serde_json::to_vec_pretty(&value).unwrap().as_slice(),
        )],
    );
}

fn wine_prefix(dir: &Path, user: &str, files: &[(&str, &[u8])]) {
    write_files(dir, &[("system.reg", b"sys"), ("user.reg", b"usr")]);
    std::fs::create_dir_all(dir.join("drive_c/users/Public")).unwrap();
    let home = dir.join("drive_c/users").join(user);
    std::fs::create_dir_all(&home).unwrap();
    write_files(&home, files);
}

fn proton_prefix(dir: &Path, files: &[(&str, &[u8])]) {
    write_files(dir, &[("pfx/system.reg", b"sys"), ("pfx/user.reg", b"usr")]);
    let home = dir.join("pfx/drive_c/users/steamuser");
    std::fs::create_dir_all(&home).unwrap();
    write_files(&home, files);
}

fn game_settings(heroic: &Path, app: &str, prefix: &Path) {
    write_json(
        &heroic.join("GamesConfig").join(format!("{app}.json")),
        json!({ app: { "winePrefix": prefix, "wineVersion": { "type": "wine" } }, "version": "v0" }),
    );
}

fn key(text: &str) -> GameKey {
    text.parse().unwrap()
}

fn game<'r>(report: &'r ScanReport, text: &str) -> &'r DetectedGame {
    report.game(&key(text)).unwrap_or_else(|| {
        panic!(
            "{text} absent : {:?}",
            report.games.iter().map(|g| g.key.to_string()).collect::<Vec<_>>()
        )
    })
}

fn slashes(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn logical(game: &DetectedGame) -> Vec<String> {
    game.files.iter().map(|f| f.logical.to_string()).collect()
}

fn linux_options<'m>(home: &Path, manifest: Option<&'m Manifest>) -> ScanOptions<'m> {
    let mut options = ScanOptions::new(Host::Linux(LinuxDirs::under_home(home, "deck")));
    options.steam_roots = Some(Vec::new());
    options.manifest = manifest;
    options
}

/// Heroic natif (Epic sous Wine, GOG natif) et Heroic Flatpak (Amazon sous Proton, jeu ajouté sans prefix).
fn heroic_linux(home: &Path) -> (PathBuf, PathBuf) {
    let native = home.join(".config/heroic");
    let games = home.join("Games/Heroic");
    let epic = games.join("EpiqueAventure");
    write_files(&epic, &[("Profiles/p1.sav", b"p1"), ("Profiles/readme.txt", b"r")]);
    write_json(
        &native.join("legendaryConfig/legendary/installed.json"),
        json!({
            "EpiqueApp": { "app_name": "EpiqueApp", "title": "Épique Aventure", "install_path": epic,
                           "platform": "Windows", "is_dlc": false },
            "EpiqueDlc": { "app_name": "EpiqueDlc", "title": "Épique Aventure : bonus", "install_path": epic,
                           "platform": "Windows", "is_dlc": true },
            "MacSeul": { "app_name": "MacSeul", "title": "Mac seulement", "install_path": epic, "platform": "Mac" },
            "Parti": { "app_name": "Parti", "title": "Désinstallé à la main", "install_path": games.join("Parti"),
                       "platform": "Windows" }
        }),
    );
    let epic_prefix = games.join("Prefixes/default/Épique Aventure");
    wine_prefix(
        &epic_prefix,
        "deck",
        &[("AppData/Local/EpiqueAventure/Saved/SaveGames/slot1.sav", b"s1")],
    );
    game_settings(&native, "EpiqueApp", &epic_prefix);

    let knight = games.join("Chevalier");
    std::fs::create_dir_all(&knight).unwrap();
    write_json(
        &native.join("gog_store/installed.json"),
        json!({ "installed": [{ "appName": "1234", "install_path": knight, "platform": "linux", "is_dlc": false }] }),
    );
    write_json(
        &native.join("store_cache/gog_library.json"),
        json!({ "games": [{ "app_name": "1234", "title": "Chevalier Creux", "runner": "gog" }] }),
    );
    write_files(
        &home.join(".config/unity3d/Team Cherry/Chevalier"),
        &[("user1.dat", b"k")],
    );

    let flatpak = home.join(".var/app/com.heroicgameslauncher.hgl/config/heroic");
    let amazon = games.join("Amazonie");
    std::fs::create_dir_all(&amazon).unwrap();
    write_json(
        &flatpak.join("nile_config/nile/installed.json"),
        json!([{ "id": "amzn1.adg.product.abc", "version": "1", "path": amazon, "size": 10 }]),
    );
    write_json(
        &flatpak.join("nile_config/nile/library.json"),
        json!([{ "id": "amzn1.adg.product.abc", "product": { "title": "Amazonie" } }]),
    );
    let amazon_prefix = games.join("Prefixes/default/Amazonie");
    proton_prefix(
        &amazon_prefix,
        &[
            ("Documents/My Games/Amazonie/a.sav", b"a"),
            ("Documents/My Games/Amazonie Steam/x.sav", b"x"),
        ],
    );
    game_settings(&flatpak, "amzn1.adg.product.abc", &amazon_prefix);
    let small = games.join("Petit Jeu");
    write_files(&small, &[("jeu.exe", b"MZ")]);
    write_json(
        &flatpak.join("sideload_apps/library.json"),
        json!({ "games": [{ "runner": "sideload", "app_name": "side1", "title": "Petit Jeu",
                             "install": { "executable": small.join("jeu.exe"), "platform": "Windows" },
                             "folder_name": small, "is_installed": true }] }),
    );
    (native, flatpak)
}

#[test]
fn heroic_native_and_flatpak_on_linux() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home/deck");
    heroic_linux(&home);
    let manifest = manifest();
    let report = scan(&linux_options(&home, Some(&manifest)));
    let keys: Vec<(String, GameSource)> = report.games.iter().map(|g| (g.key.to_string(), g.source)).collect();
    assert_eq!(
        keys,
        [
            ("nonsteam:amazonie".to_owned(), GameSource::HeroicAmazon),
            ("gog:1234".into(), GameSource::HeroicGog),
            ("nonsteam:petit-jeu".into(), GameSource::HeroicSideload),
            ("epic:EpiqueApp".into(), GameSource::HeroicEpic),
        ]
    );
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);

    let epic = game(&report, "epic:EpiqueApp");
    assert_eq!(epic.name, "Épique Aventure");
    assert_eq!(
        logical(epic),
        [
            "<base>/Profiles/p1.sav",
            "<winLocalAppData>/EpiqueAventure/Saved/SaveGames/slot1.sav"
        ]
    );
    let in_prefix = epic
        .files
        .iter()
        .find(|f| f.logical.as_str().starts_with("<win"))
        .unwrap();
    assert_eq!(in_prefix.env, EnvKind::Proton);
    assert!(slashes(&in_prefix.path).contains("drive_c/users/deck/AppData/Local"));
    assert_eq!(epic.confidence, Confidence::Manifest);
    let fresh = epic
        .proton_prefix
        .as_ref()
        .unwrap()
        .join("drive_c/users/deck/AppData/Local/EpiqueAventure/Saved/SaveGames/slot2.sav");
    assert!(epic.save_locations.iter().any(|l| l.contains(&fresh)));
    let envs = epic.environments(&Host::Linux(LinuxDirs::under_home(&home, "deck")));
    assert_eq!(envs[0].os_user_name(), "deck");

    let knight = game(&report, "gog:1234");
    assert_eq!(knight.name, "Chevalier Creux");
    assert!(knight.proton_prefix.is_none());
    assert_eq!(logical(knight), ["<xdgConfig>/unity3d/Team Cherry/Chevalier/user1.dat"]);

    let amazon = game(&report, "nonsteam:amazonie");
    assert_eq!(
        logical(amazon),
        ["<winDocuments>/My Games/Amazonie/a.sav"],
        "règle réservée à Steam ignorée"
    );
    assert!(slashes(&amazon.files[0].path).contains("pfx/drive_c/users/steamuser"));

    let small = game(&report, "nonsteam:petit-jeu");
    assert!(small.files.is_empty() && small.proton_prefix.is_none());
    assert_eq!(small.confidence, Confidence::Unknown);
}

#[test]
fn heroic_epic_launcher_and_gog_galaxy_on_windows() {
    let tmp = tempfile::tempdir().unwrap();
    let drive = tmp.path().join("C");
    let dirs = WindowsDirs::under_profile(&drive.join("Users/Ana"), &drive, "Ana");
    let epic = drive.join("Program Files/Epic Games/EpiqueAventure");
    std::fs::create_dir_all(&epic).unwrap();
    let manifests = dirs.program_data.join("Epic/EpicGamesLauncher/Data/Manifests");
    let item = |name: &str, value: serde_json::Value| write_json(&manifests.join(name), value);
    item(
        "A1.item",
        json!({ "AppName": "EpiqueApp", "MainGameAppName": "EpiqueApp", "DisplayName": "Épique Aventure",
                "InstallLocation": epic, "bIsIncompleteInstall": false, "AppCategories": ["public", "games"] }),
    );
    item(
        "A2.item",
        json!({ "AppName": "EpiqueDlc", "MainGameAppName": "EpiqueApp", "DisplayName": "Bonus",
                "InstallLocation": epic }),
    );
    item(
        "A3.item",
        json!({ "AppName": "UE_5", "DisplayName": "Unreal Engine", "InstallLocation": epic,
                "AppCategories": ["engines"] }),
    );
    item(
        "A4.item",
        json!({ "AppName": "Encours", "DisplayName": "En cours", "InstallLocation": epic,
                "bIsIncompleteInstall": true }),
    );
    write_files(&manifests, &[("cassé.item", b"{ pas du json")]);
    write_files(
        &dirs.local_app_data,
        &[("EpiqueAventure/Saved/SaveGames/slot1.sav", b"s")],
    );
    let heroic = dirs.roaming_app_data.join("heroic");
    write_json(
        &heroic.join("legendaryConfig/legendary/installed.json"),
        json!({ "EpiqueApp": { "app_name": "EpiqueApp", "title": "Épique Aventure", "install_path": epic,
                               "platform": "Windows" } }),
    );
    write_json(
        &heroic.join("gog_store/installed.json"),
        json!({ "installed": [{ "appName": "999", "install_path": epic, "platform": "linux" }] }),
    );
    let knight = drive.join("GOG Games/Chevalier Creux");
    std::fs::create_dir_all(&knight).unwrap();
    write_files(&dirs.local_app_data_low, &[("Team Cherry/Chevalier/user1.dat", b"k")]);

    let manifest = manifest();
    let mut options = ScanOptions::new(Host::Windows(dirs.clone()));
    options.steam_roots = Some(Vec::new());
    options.manifest = Some(&manifest);
    let mut roots = LauncherRoots::from_host(&options.host);
    roots.gog_galaxy = vec![
        GalaxyEntry {
            id: "1234".into(),
            name: "Chevalier Creux".into(),
            path: knight.clone(),
            depends_on: String::new(),
        },
        GalaxyEntry {
            id: "1235".into(),
            name: "Chevalier Creux : extension".into(),
            path: knight,
            depends_on: "1234".into(),
        },
    ];
    options.launchers = Some(roots);
    let report = scan(&options);
    let keys: Vec<(String, GameSource)> = report.games.iter().map(|g| (g.key.to_string(), g.source)).collect();
    assert_eq!(
        keys,
        [
            ("gog:1234".to_owned(), GameSource::GogGalaxy),
            ("epic:EpiqueApp".into(), GameSource::HeroicEpic),
        ],
        "même jeu vu par Heroic et Epic Games Launcher : un seul"
    );
    let epic_game = game(&report, "epic:EpiqueApp");
    assert!(epic_game.aliases.is_empty());
    assert_eq!(
        logical(epic_game),
        ["<winLocalAppData>/EpiqueAventure/Saved/SaveGames/slot1.sav"]
    );
    assert!(epic_game.files.iter().all(|f| f.env == EnvKind::WindowsNative));
    assert_eq!(
        logical(game(&report, "gog:1234")),
        ["<winLocalAppDataLow>/Team Cherry/Chevalier/user1.dat"]
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|w| matches!(w, ScanWarning::LauncherFile { path, .. } if path.ends_with("cassé.item")))
    );
}

type LutrisRow<'a> = (
    &'a str,
    &'a str,
    &'a str,
    Option<&'a Path>,
    i64,
    Option<&'a str>,
    Option<&'a str>,
);

fn lutris_db(path: &Path, rows: &[LutrisRow<'_>]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = rusqlite::Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE games (id INTEGER PRIMARY KEY, name TEXT, slug TEXT, installer_slug TEXT, platform TEXT,
         runner TEXT, executable TEXT, directory TEXT, installed INTEGER, configpath TEXT, service TEXT,
         service_id TEXT)",
    )
    .unwrap();
    for (name, slug, runner, directory, installed, config, service_id) in rows {
        conn.execute(
            "INSERT INTO games (name, slug, runner, directory, installed, configpath, service, service_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                name,
                slug,
                runner,
                directory.map(|d| d.to_string_lossy().into_owned()),
                installed,
                config,
                service_id.map(|_| "gog"),
                service_id
            ],
        )
        .unwrap();
    }
}

#[test]
fn lutris_native_and_flatpak_with_their_prefixes() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home/deck");
    let ori = home.join("Games/ori");
    wine_prefix(&ori, "deck", &[("AppData/Roaming/Ori/deck/save.dat", b"o")]);
    write_files(&ori, &[("drive_c/Program Files/Ori/ori.exe", b"MZ")]);
    let native_linux = home.join("Games/jeu-linux");
    write_files(&native_linux, &[("saves/a.sav", b"a")]);
    lutris_db(
        &home.join(".local/share/lutris/pga.db"),
        &[
            (
                "Ори",
                "ori-lutris",
                "wine",
                Some(&ori),
                1,
                Some("ori-lutris-1700"),
                None,
            ),
            ("Jeu Linux", "jeu-linux", "linux", Some(&native_linux), 1, None, None),
            ("Désinstallé", "parti", "wine", Some(&ori), 0, None, None),
            ("Émulé", "emule", "snes9x", Some(&ori), 1, None, None),
        ],
    );
    write_files(
        &home.join(".config/lutris/games"),
        &[(
            "ori-lutris-1700.yml",
            format!(
                "game:\n  exe: {}\n  prefix: {}\nwine:\n  version: lutris-GE-Proton8-26\n",
                ori.join("drive_c/Program Files/Ori/ori.exe").display(),
                ori.display()
            )
            .as_bytes(),
        )],
    );

    let sandbox = home.join(".var/app/net.lutris.Lutris");
    let knight = home.join("Games/chevalier");
    proton_prefix(&knight, &[("AppData/LocalLow/Team Cherry/Chevalier/user1.dat", b"k")]);
    lutris_db(
        &sandbox.join("data/lutris/pga.db"),
        &[(
            "Chevalier (GOG)",
            "chevalier",
            "wine",
            Some(&knight),
            1,
            Some("chevalier-1"),
            Some("1234"),
        )],
    );
    write_files(
        &sandbox.join("data/lutris/games"),
        &[("chevalier-1.yml", b"game:\n  exe: jeu.exe\n")],
    );

    let manifest = manifest();
    let report = scan(&linux_options(&home, Some(&manifest)));
    let keys: Vec<String> = report.games.iter().map(|g| g.key.to_string()).collect();
    assert_eq!(keys, ["nonsteam:chevalier-gog", "nonsteam:jeu-linux", "nonsteam:ори"]);
    assert!(report.games.iter().all(|g| g.source == GameSource::Lutris));
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);

    let ori_game = game(&report, "nonsteam:ори");
    assert_eq!(logical(ori_game), ["<winAppData>/Ori/deck/save.dat"]);
    assert!(
        ori_game
            .install_dir
            .as_ref()
            .unwrap()
            .ends_with("drive_c/Program Files/Ori")
    );
    let knight_game = game(&report, "nonsteam:chevalier-gog");
    assert_eq!(
        logical(knight_game),
        ["<winLocalAppDataLow>/Team Cherry/Chevalier/user1.dat"]
    );
    assert_eq!(knight_game.manifest_titles, ["Chevalier Creux"]);
    let linux_game = game(&report, "nonsteam:jeu-linux");
    assert!(linux_game.proton_prefix.is_none());
    assert_eq!(linux_game.confidence, Confidence::Unknown);
}

#[test]
fn a_game_seen_twice_becomes_one_game_with_an_alias() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home/deck");
    heroic_linux(&home);
    let tree = SteamTree::at(&home.join(".local/share/Steam"), &home);
    tree.login_user(12_345, "Ana", true);
    tree.shortcut(12_345, 3_000_000_001, "Épique Aventure", "/usr/bin/heroic");
    let small = home.join("Games/Heroic/Petit Jeu");
    tree.shortcut(
        12_345,
        3_000_000_002,
        "Mon raccourci",
        &small.join("jeu.exe").to_string_lossy(),
    );
    tree.shortcut(12_345, 3_000_000_003, "Sans rapport", "/games/autre.exe");
    let amazon = home.join("Games/Heroic/Amazonie");
    lutris_db(
        &home.join(".local/share/lutris/pga.db"),
        &[("Amazonie", "amazonie", "wine", Some(&amazon), 1, None, None)],
    );

    let manifest = manifest();
    let mut options = linux_options(&home, Some(&manifest));
    options.steam_roots = Some(vec![tree.root.clone()]);
    let report = scan(&options);
    let keys: Vec<String> = report.games.iter().map(|g| g.key.to_string()).collect();
    assert_eq!(
        keys,
        [
            "nonsteam:amazonie",
            "gog:1234",
            "nonsteam:petit-jeu",
            "nonsteam:sans-rapport",
            "epic:EpiqueApp",
        ]
    );
    assert!(report.key_collisions.is_empty());
    let epic = game(&report, "epic:EpiqueApp");
    assert_eq!(epic.aliases, [key("nonsteam:epique-aventure")]);
    assert_eq!(epic.steam_appid, Some(3_000_000_001), "fin de partie suivie par Steam");
    assert_eq!(epic.source, GameSource::HeroicEpic);
    assert_eq!(logical(epic).len(), 2);
    let small = game(&report, "nonsteam:petit-jeu");
    assert_eq!(small.aliases, [key("nonsteam:mon-raccourci")]);
    let amazon = game(&report, "nonsteam:amazonie");
    assert!(amazon.aliases.is_empty());
    assert_eq!(amazon.source, GameSource::HeroicAmazon);
    assert_eq!(game(&report, "nonsteam:sans-rapport").source, GameSource::NonSteam);
}

#[cfg(unix)]
#[test]
fn a_shortcut_through_a_link_still_finds_its_game() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home/deck");
    heroic_linux(&home);
    std::os::unix::fs::symlink(home.join("Games/Heroic"), home.join("Lien")).unwrap();
    let tree = SteamTree::at(&home.join(".local/share/Steam"), &home);
    tree.login_user(12_345, "Ana", true);
    let through_link = home.join("Lien/Petit Jeu/jeu.exe");
    tree.shortcut(12_345, 3_000_000_002, "Mon raccourci", &through_link.to_string_lossy());

    let manifest = manifest();
    let mut options = linux_options(&home, Some(&manifest));
    options.steam_roots = Some(vec![tree.root.clone()]);
    let report = scan(&options);
    assert!(!report.games.iter().any(|g| g.key == key("nonsteam:mon-raccourci")));
    assert_eq!(
        game(&report, "nonsteam:petit-jeu").aliases,
        [key("nonsteam:mon-raccourci")]
    );
}

#[test]
fn a_prefix_shared_by_several_games_is_never_guessed() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home/deck");
    let heroic = home.join(".config/heroic");
    let shared = home.join("Games/Prefixes/commun");
    proton_prefix(&shared, &[("Documents/My Games/Quelque chose/s.sav", b"s")]);
    let (a, b) = (home.join("Games/A"), home.join("Games/B"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    write_json(
        &heroic.join("legendaryConfig/legendary/installed.json"),
        json!({
            "AppA": { "title": "Jeu A", "install_path": a, "platform": "Windows" },
            "AppB": { "title": "Jeu B", "install_path": b, "platform": "Windows" },
            "AppC": { "title": "Jeu C", "install_path": b.join("..").join("B"), "platform": "Windows" }
        }),
    );
    game_settings(&heroic, "AppA", &shared);
    game_settings(&heroic, "AppB", &shared);
    let report = scan(&linux_options(&home, None));
    assert_eq!(report.games.len(), 2, "même dossier d'installation : un seul jeu");
    for game in &report.games {
        assert!(game.files.is_empty(), "{}", game.key);
        assert_eq!(game.confidence, Confidence::Unknown);
    }

    let solo = home.join("Games/Prefixes/solo");
    proton_prefix(&solo, &[("Documents/My Games/Quelque chose/s.sav", b"s")]);
    game_settings(&heroic, "AppA", &solo);
    let report = scan(&linux_options(&home, None));
    let a = game(&report, "epic:AppA");
    assert_eq!(a.confidence, Confidence::Heuristic);
    assert_eq!(logical(a), ["<winDocuments>/My Games/Quelque chose/s.sav"]);
}

#[test]
fn wine_prefix_layouts() {
    let tmp = tempfile::tempdir().unwrap();
    let wine = tmp.path().join("wine");
    wine_prefix(&wine, "deck", &[("Documents/a.txt", b"a")]);
    let env = Environment::wine_prefix(&wine, "deck");
    assert_eq!(env.kind(), EnvKind::Proton);
    assert_eq!(env.os_user_name(), "deck");
    assert_eq!(env.jail(), Some(wine.as_path()));
    let file = wine.join("drive_c/users/deck/Documents/a.txt");
    assert_eq!(env.to_logical(&file).unwrap().to_string(), "<winDocuments>/a.txt");

    let copied = tmp.path().join("copied");
    wine_prefix(&copied, "ancien", &[]);
    assert_eq!(Environment::wine_prefix(&copied, "deck").os_user_name(), "ancien");

    let proton = tmp.path().join("proton");
    proton_prefix(&proton, &[]);
    assert_eq!(Environment::wine_prefix(&proton, "deck"), Environment::proton(&proton));

    #[cfg(unix)]
    {
        let umu = tmp.path().join("umu");
        wine_prefix(&umu, "steamuser", &[("AppData/Roaming/X/s.dat", b"s")]);
        std::os::unix::fs::symlink(&umu, umu.join("pfx")).unwrap();
        std::os::unix::fs::symlink("steamuser", umu.join("drive_c/users/deck")).unwrap();
        let env = Environment::wine_prefix(&umu, "deck");
        assert_eq!(env.os_user_name(), "steamuser");
        let file = umu.join("drive_c/users/steamuser/AppData/Roaming/X/s.dat");
        assert_eq!(env.to_logical(&file).unwrap().to_string(), "<winAppData>/X/s.dat");
    }
}

#[test]
fn installing_a_game_elsewhere_changes_the_fingerprint() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home/deck");
    let host = Host::Linux(LinuxDirs::under_home(&home, "deck"));
    let before = install_fingerprint(&host, Some(&[]));
    assert_eq!(before, install_fingerprint(&host, Some(&[])));
    heroic_linux(&home);
    let after = install_fingerprint(&host, Some(&[]));
    assert_ne!(before, after);
    let prefix = home.join("Games/Heroic/Prefixes/default/Épique Aventure");
    std::fs::remove_file(prefix.join("system.reg")).unwrap();
    assert_ne!(after, install_fingerprint(&host, Some(&[])), "prefix pas encore prêt");
}

/// Lutris peut tourner : sa base est lue sans jamais être écrite, ni ses journaux créés.
#[test]
fn lutris_database_is_only_read() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home/dé ck #1 %20");
    let game_dir = home.join("Games/jeu-linux");
    write_files(&game_dir, &[("saves/a.sav", b"a")]);
    let data = home.join(".local/share/lutris");
    let db = data.join("pga.db");
    lutris_db(
        &db,
        &[("Jeu Linux", "jeu-linux", "linux", Some(&game_dir), 1, None, None)],
    );
    let wal = rusqlite::Connection::open(&db).unwrap();
    wal.pragma_update(None, "journal_mode", "WAL").unwrap();
    drop(wal);
    let listing = || {
        let mut names: Vec<String> = std::fs::read_dir(&data)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    };
    let before = (
        listing(),
        std::fs::read(&db).unwrap(),
        std::fs::metadata(&db).unwrap().modified().unwrap(),
    );
    assert_eq!(before.0, ["pga.db"]);
    let report = scan(&linux_options(&home, None));
    assert!(
        report.game(&key("nonsteam:jeu-linux")).is_some(),
        "{:?}",
        report.warnings
    );
    let after = (
        listing(),
        std::fs::read(&db).unwrap(),
        std::fs::metadata(&db).unwrap().modified().unwrap(),
    );
    assert!(before == after, "{:?}", after.0);

    let other_dir = home.join("Games/autre");
    std::fs::create_dir_all(&other_dir).unwrap();
    let lutris = rusqlite::Connection::open(&db).unwrap();
    lutris
        .execute(
            "INSERT INTO games (name, slug, runner, directory, installed) VALUES ('Autre', 'autre', 'linux', ?1, 1)",
            [other_dir.to_string_lossy()],
        )
        .unwrap();
    let report = scan(&linux_options(&home, None));
    assert!(
        report.game(&key("nonsteam:autre")).is_some(),
        "Lutris ouvert : son journal est lu"
    );
    drop(lutris);
}

#[test]
fn the_manifest_tells_two_launchers_apart_or_together() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home/deck");
    heroic_linux(&home);
    let remake = home.join("Games/amazonie-remake");
    std::fs::create_dir_all(remake.join("EpiqueAventure")).unwrap();
    let knight = home.join("Games/hollow");
    write_files(&knight, &[("jeu.x86_64", b"ELF")]);
    lutris_db(
        &home.join(".local/share/lutris/pga.db"),
        &[
            (
                "Amazonie",
                "amazonie-1999",
                "linux",
                Some(&remake.join("EpiqueAventure")),
                1,
                None,
                None,
            ),
            (
                "Hollow Knight",
                "hollow-knight",
                "linux",
                Some(&knight),
                1,
                None,
                Some("1234"),
            ),
        ],
    );
    let manifest = manifest();
    let report = scan(&linux_options(&home, Some(&manifest)));
    let amazon = game(&report, "nonsteam:amazonie");
    assert_eq!(amazon.source, GameSource::HeroicAmazon);
    assert_eq!(
        amazon.manifest_titles,
        ["Amazonie"],
        "même nom, autre jeu du manifeste : jamais réunis"
    );
    assert!(amazon.aliases.is_empty());
    let epic = game(&report, "epic:EpiqueApp");
    assert_eq!(epic.manifest_titles, ["Épique Aventure"]);
    assert!(
        epic.aliases.is_empty(),
        "la clé « amazonie » est déjà celle d'un autre jeu : {:?}",
        epic.aliases
    );
    let gog = game(&report, "gog:1234");
    assert_eq!(gog.aliases, [key("nonsteam:hollow-knight")], "même jeu du manifeste");
    assert!(report.game(&key("nonsteam:hollow-knight")).is_none());
}
