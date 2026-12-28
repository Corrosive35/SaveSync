use std::fs;
use std::path::Path;

use serde_json::json;

use super::*;
use crate::detect::fixtures::{SteamTree, write_files};
use crate::detect::launchers::LauncherRoots;
use crate::detect::{CustomGame, scan};

const ACCOUNT: u32 = 1_111_111;
const APPID: u32 = 3_000_000_001;
const GAME: &str = "nonsteam:petit-jeu";
const UNITY: &[u8] = b"Studio\nPetit Jeu";

fn manifest() -> Manifest {
    let yaml = "Autre:\n  files: {}\nConnu:\n  steam:\n    id: 4242\n  files:\n    <winAppData>/Connu/<storeUserId>:\n      \
                tags:\n        - save\n    <base>:\n      tags:\n        - save\n";
    Manifest::from_yaml(yaml.as_bytes()).unwrap().manifest
}

struct Machine {
    _tmp: tempfile::TempDir,
    tree: SteamTree,
    host: Host,
    game_dir: PathBuf,
}

impl Machine {
    fn windows() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let tree = SteamTree::windows(tmp.path());
        let host = Host::Windows(tree.windows_dirs());
        Self::with(tmp, tree, host, "C/Jeux/Petit Jeu")
    }

    fn linux() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let tree = SteamTree::linux(tmp.path());
        let host = Host::Linux(tree.linux_dirs());
        Self::with(tmp, tree, host, "home/deck/Games/Petit Jeu")
    }

    fn proton() -> Self {
        let machine = Self::linux();
        machine.tree.prefix(APPID, &[]);
        machine
    }

    fn with(tmp: tempfile::TempDir, tree: SteamTree, host: Host, game: &str) -> Self {
        let game_dir = tmp.path().join(game);
        write_files(&game_dir, &[("jeu.exe", b"MZ")]);
        let machine = Self {
            _tmp: tmp,
            tree,
            host,
            game_dir,
        };
        machine.shortcut(APPID, "Petit Jeu", &machine.game_dir.join("jeu.exe"));
        machine
    }

    fn shortcut(&self, appid: u32, name: &str, exe: &Path) {
        self.tree.shortcut(ACCOUNT, appid, name, &exe.to_string_lossy());
    }

    /// Le profil Windows : le vrai, ou celui du prefix.
    fn profile(&self) -> PathBuf {
        match &self.host {
            Host::Windows(dirs) => dirs.profile.clone(),
            Host::Linux(_) => self
                .tree
                .root
                .join("steamapps/compatdata")
                .join(APPID.to_string())
                .join(super::super::paths::PROTON_USER_DIR),
        }
    }

    fn save(&self, rel: &str) {
        write_files(&self.profile(), &[(rel, b"partie")]);
    }

    fn scan_with(&self, change: impl FnOnce(&mut ScanOptions<'_>)) -> ScanReport {
        let manifest = manifest();
        let mut options = ScanOptions::new(self.host.clone());
        options.steam_roots = Some(vec![self.tree.root.clone()]);
        options.launchers = Some(LauncherRoots::default());
        options.manifest = Some(&manifest);
        change(&mut options);
        scan(&options)
    }

    fn scan(&self) -> ScanReport {
        self.scan_with(|_| {})
    }
}

fn found(report: &ScanReport, key: &str) -> Vec<String> {
    let game = report.game(&key.parse().unwrap()).unwrap();
    assert!(
        game.save_locations.is_empty(),
        "une déduction n'autorise aucune écriture"
    );
    game.files.iter().map(|f| f.logical.to_string()).collect()
}

fn notes(report: &ScanReport, key: &str) -> String {
    report
        .hints
        .get(&key.parse().unwrap())
        .map(|notes| notes.join("\n"))
        .unwrap_or_default()
}

fn confidence(report: &ScanReport, key: &str) -> Confidence {
    report.game(&key.parse().unwrap()).unwrap().confidence
}

#[test]
fn unity_names_lead_to_the_saves_on_windows_proton_and_linux() {
    for machine in [Machine::windows(), Machine::proton()] {
        write_files(&machine.game_dir, &[("jeu_Data/app.info", UNITY)]);
        let report = machine.scan();
        assert_eq!(found(&report, GAME), [""; 0]);
        assert!(
            notes(&report, GAME).contains("Petit Jeu : aucun fichier"),
            "{}",
            notes(&report, GAME)
        );

        machine.save("AppData/LocalLow/Studio/Petit Jeu/slot1.sav");
        machine.save("AppData/LocalLow/Studio/Petit Jeu/Player.log");
        machine.save("AppData/LocalLow/Studio/Petit Jeu/Unity/abc/Analytics/values");
        let report = machine.scan();
        assert_eq!(
            found(&report, GAME),
            ["<winLocalAppDataLow>/Studio/Petit Jeu/slot1.sav"]
        );
        assert_eq!(confidence(&report, GAME), Confidence::Heuristic);
        assert!(notes(&report, GAME).contains("Unity (Studio / Petit Jeu)"));
        assert!(notes(&report, GAME).contains("utilisé, 1 fichier"));
        let game = report.game(&GAME.parse().unwrap()).unwrap();
        assert!(game.shared.to_confirm.iter().any(|p| p.found_here));
    }

    let machine = Machine::linux();
    write_files(&machine.game_dir, &[("jeu_Data/app.info", UNITY)]);
    write_files(
        &machine.tree.home,
        &[(".config/unity3d/Studio/Petit Jeu/slot1.sav", b"partie")],
    );
    assert_eq!(
        found(&machine.scan(), GAME),
        ["<xdgConfig>/unity3d/Studio/Petit Jeu/slot1.sav"]
    );
}

#[test]
fn a_trapped_app_info_leads_nowhere() {
    let machine = Machine::windows();
    for rel in [
        "AppData/LocalLow/Microsoft/Credentials/secret",
        "AppData/LocalLow/Mozilla/Firefox/logins.json",
        "AppData/LocalLow/Studio/autre.sav",
        "AppData/Roaming/Notes/journal.txt",
        "AppData/Local/Google/Chrome/Cookies",
        "Documents/lettre.txt",
        ".ssh/id_ed25519",
    ] {
        machine.save(rel);
    }
    let long = "x".repeat(5000);
    let traps: [&[u8]; 15] = [
        b"..\\Roaming\nNotes",
        b"../Roaming\nNotes",
        b"..\n..",
        b"Studio\n..",
        b"Studio\n",
        b"Studio\n.",
        b"\nPetit Jeu",
        b"",
        b"Microsoft\nCredentials",
        b"Mozilla\nFirefox",
        b"Studio\n../../Local/Google/Chrome",
        b"C:\\Users\nAna",
        b"Studio\0\nPetit",
        b"\xff\xfe\nPetit",
        long.as_bytes(),
    ];
    for trap in traps {
        write_files(&machine.game_dir, &[("jeu_Data/app.info", trap)]);
        let report = machine.scan();
        assert_eq!(found(&report, GAME), [""; 0], "{:?}", String::from_utf8_lossy(trap));
        assert_eq!(confidence(&report, GAME), Confidence::Unknown);
        assert!(!notes(&report, GAME).is_empty());
    }
}

#[test]
fn only_reliable_names_become_folders() {
    for name in ["Petit Jeu", " Hollow Knight ", "Baba-Is-You", "東方"] {
        assert_eq!(engines::reliable(name).as_deref(), Some(name.trim()));
    }
    for name in [
        "",
        " ",
        ".",
        "..",
        "a",
        "...",
        "a/b",
        "a\\b",
        "C:",
        "%APPDATA%",
        "Saves",
        "data",
        "Game",
        "Win64",
        "Microsoft",
        "Steam",
        "steam",
        "Google",
        "New Unity Project",
        ".config",
        "a\nb",
        "a\u{0}b",
        "Jeu.",
        "a*",
    ] {
        assert_eq!(engines::reliable(name), None, "{name:?}");
    }
}

#[test]
fn unreal_projects_are_read_from_the_root_or_from_the_program() {
    for machine in [Machine::windows(), Machine::proton()] {
        let dir = &machine.game_dir;
        write_files(
            dir,
            &[
                ("Pepite.exe", b"MZ"),
                ("Pepite/Binaries/Win64/Pepite-Win64-Shipping.exe", b"MZ"),
                ("Pepite/Content/Paks/a.pak", b"x"),
                ("Engine/Binaries/Win64/CrashReportClient.exe", b"MZ"),
                ("Engine/Content/a", b"x"),
            ],
        );
        machine.save("AppData/Local/Pepite/Saved/SaveGames/slot.sav");
        machine.save("AppData/Local/Engine/Saved/SaveGames/slot.sav");
        machine.save("AppData/Local/Pepite/Saved/Config/Game.ini");
        let expected = "<winLocalAppData>/Pepite/Saved/SaveGames/slot.sav".to_owned();
        let report = machine.scan();
        assert!(found(&report, GAME).contains(&expected));
        assert!(
            notes(&report, GAME).contains("Unreal (Pepite)"),
            "{}",
            notes(&report, GAME)
        );
    }

    let machine = Machine::windows();
    let program = machine.game_dir.join("Pepite/Binaries/Win64");
    write_files(
        &program,
        &[("Pepite-Win64-Shipping.exe", b"MZ"), ("steam_appid.txt", b"4242")],
    );
    fs::create_dir_all(machine.game_dir.join("Pepite/Content/Paks")).unwrap();
    machine.shortcut(APPID + 1, "Autre Nom", &program.join("Pepite-Win64-Shipping.exe"));
    machine.save("AppData/Local/Pepite/Saved/SaveGames/slot.sav");
    let report = machine.scan();
    assert_eq!(
        found(&report, "nonsteam:autre-nom"),
        ["<winLocalAppData>/Pepite/Saved/SaveGames/slot.sav"]
    );
    assert!(notes(&report, "nonsteam:autre-nom").contains("steam_appid.txt (4242)"));
}

#[test]
fn steam_appid_finds_the_rules_of_the_manifest() {
    for machine in [Machine::windows(), Machine::proton()] {
        write_files(
            &machine.game_dir,
            &[("steam_appid.txt", b"4242\r\n"), ("data.pak", b"x")],
        );
        machine.save("AppData/Roaming/Connu/76561198000000000/a.sav");
        let report = machine.scan();
        assert_eq!(found(&report, GAME), ["<winAppData>/Connu/76561198000000000/a.sav"]);
        assert_eq!(confidence(&report, GAME), Confidence::Heuristic);
        assert!(notes(&report, GAME).contains("steam_appid.txt (4242) : utilisé"));
    }

    let machine = Machine::windows();
    machine.save("AppData/Roaming/Connu/1/a.sav");
    for (content, note) in [
        (&b"480"[..], "aucun moteur"),
        (b"999999", "aucune règle connue"),
        (b"../4242", "aucun moteur"),
        (b"", "aucun moteur"),
    ] {
        write_files(&machine.game_dir, &[("steam_appid.txt", content)]);
        let report = machine.scan();
        assert_eq!(found(&report, GAME), [""; 0]);
        assert!(notes(&report, GAME).contains(note), "{}", notes(&report, GAME));
    }
}

#[test]
fn files_of_another_game_are_never_taken() {
    let machine = Machine::windows();
    write_files(&machine.game_dir, &[("steam_appid.txt", b"4242")]);
    machine.save("AppData/Roaming/Connu/1/a.sav");
    machine.tree.game(4242, "Connu", None);
    let report = machine.scan();
    assert_eq!(found(&report, GAME), [""; 0]);
    assert!(
        notes(&report, GAME).contains("déjà suivi pour « Connu »"),
        "{}",
        notes(&report, GAME)
    );

    let machine = Machine::windows();
    write_files(&machine.game_dir, &[("jeu_Data/app.info", UNITY)]);
    machine.save("AppData/LocalLow/Studio/Petit Jeu/slot1.sav");
    let folder = machine.profile().join("AppData/LocalLow/Studio/Petit Jeu");
    let report = machine.scan_with(|options| {
        options.custom_games = vec![CustomGame {
            key: "custom:0190b5a1-4f1c-7c3e-8d2a-1b2c3d4e5f60".parse().unwrap(),
            name: "Ajouté".into(),
            folder,
        }];
    });
    assert_eq!(found(&report, GAME), [""; 0]);
    assert!(
        notes(&report, GAME).contains("déjà suivi pour « Ajouté »"),
        "{}",
        notes(&report, GAME)
    );

    let other = machine.game_dir.with_file_name("Copie");
    write_files(&other, &[("copie.exe", b"MZ"), ("copie_Data/app.info", UNITY)]);
    machine.shortcut(APPID + 1, "Copie", &other.join("copie.exe"));
    let report = machine.scan();
    for key in [GAME, "nonsteam:copie"] {
        assert_eq!(found(&report, key), [""; 0]);
        assert!(notes(&report, key).contains("aussi désigné par"));
    }
    let report = machine.scan_with(|options| options.based = [GAME.parse().unwrap()].into());
    assert_eq!(found(&report, GAME).len(), 1, "celui qui les suivait déjà les garde");
    assert_eq!(found(&report, "nonsteam:copie"), [""; 0]);
}

#[test]
fn a_folder_with_several_games_designates_none() {
    let machine = Machine::windows();
    write_files(
        &machine.game_dir,
        &[("jeu_Data/app.info", UNITY), ("RPG_RT.ldb", b"x"), ("Save01.lsd", b"x")],
    );
    machine.save("AppData/LocalLow/Studio/Petit Jeu/slot1.sav");
    let report = machine.scan();
    assert_eq!(found(&report, GAME), [""; 0]);
    assert!(notes(&report, GAME).contains("plusieurs jeux reconnus"));

    // Le dossier d'un raccourci peut contenir ceux d'autres jeux : eux ne sont pas lus.
    let machine = Machine::windows();
    write_files(&machine.game_dir, &[("Autre/autre_Data/app.info", UNITY)]);
    machine.save("AppData/LocalLow/Studio/Petit Jeu/slot1.sav");
    assert_eq!(found(&machine.scan(), GAME), [""; 0]);
}

#[test]
fn saves_kept_beside_the_program() {
    type Case = (&'static [&'static str], &'static [&'static str]);
    let cases: [Case; 6] = [
        (
            &["www/js/rpg_core.js", "www/save/file1.rpgsave"],
            &["<base>/www/save/file1.rpgsave"],
        ),
        (
            &["js/rmmz_core.js", "save/file0.rmmzsave"],
            &["<base>/save/file0.rmmzsave"],
        ),
        (
            &["Game.rgss3a", "Game.ini", "Save01.rvdata2", "notes.txt"],
            &["<base>/Save01.rvdata2"],
        ),
        (&["RPG_RT.ldb", "Save01.lsd", "Map0001.lmu"], &["<base>/Save01.lsd"]),
        (
            &[
                "renpy/a.rpyc",
                "lib/a",
                "game/script.rpyc",
                "game/saves/1-1-LT1.save",
                "jeu.py",
            ],
            &["<base>/game/saves/1-1-LT1.save"],
        ),
        (&["save/file1.sav"], &[]),
    ];
    for (files, expected) in cases {
        for machine in [Machine::windows(), Machine::proton()] {
            let files: Vec<(&str, &[u8])> = files.iter().map(|f| (*f, &b"x"[..])).collect();
            write_files(&machine.game_dir, &files);
            assert_eq!(found(&machine.scan(), GAME), expected);
        }
    }
}

#[test]
fn renpy_saves_in_the_profile() {
    let machine = Machine::windows();
    write_files(
        &machine.game_dir,
        &[("renpy/a", b"x"), ("lib/a", b"x"), ("game/a", b"x"), ("Roman.py", b"x")],
    );
    machine.save("AppData/Roaming/RenPy/Roman-1577836800/persistent");
    machine.save("AppData/Roaming/RenPy/Autre-1/persistent");
    let expected = ["<winAppData>/RenPy/Roman-1577836800/persistent"];
    assert_eq!(found(&machine.scan(), GAME), expected);

    machine.save("AppData/Roaming/RenPy/Roman-1600000000/persistent");
    let report = machine.scan();
    assert_eq!(found(&report, GAME), [""; 0], "lequel des deux ?");
    let options = "## Options\ndefine config.save_directory = \"Roman-1577836800\"\n";
    write_files(&machine.game_dir, &[("game/options.rpy", options.as_bytes())]);
    assert_eq!(found(&machine.scan(), GAME), expected);
    write_files(
        &machine.game_dir,
        &[("game/options.rpy", b"define config.save_directory = '../../Roaming'\n")],
    );
    assert_eq!(found(&machine.scan(), GAME), [""; 0]);
}

fn le32(value: usize) -> [u8; 4] {
    u32::try_from(value).unwrap().to_le_bytes()
}

fn godot_text(text: &str) -> Vec<u8> {
    [&le32(4)[..], &le32(text.len()), text.as_bytes()].concat()
}

fn godot_settings(values: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut out = [&b"ECFG"[..], &le32(values.len())].concat();
    for (key, value) in values {
        out.extend([&le32(key.len())[..], key.as_bytes(), &le32(value.len()), value].concat());
    }
    out
}

/// Paquet minimal : en-tête, puis répertoire, puis `project.binary`.
fn godot_pack(version: usize, settings: &[u8], flags: usize) -> Vec<u8> {
    let entry = |at: u64| {
        let path = b"res://project.binary";
        let mut out = [&le32(1)[..], &le32(path.len()), path].concat();
        out.extend(at.to_le_bytes());
        out.extend((settings.len() as u64).to_le_bytes());
        out.extend([0; 16]);
        if version > 1 {
            out.extend(le32(0));
        }
        out
    };
    let mut head = [&b"GDPC"[..], &le32(version), &[0; 12]].concat();
    match version {
        1 => {
            head.extend([0; 64]);
            let at = head.len() + entry(0).len();
            head.extend(entry(at as u64));
        }
        2 => {
            head.extend(le32(flags | 2));
            let base = head.len() + 8 + 64 + entry(0).len();
            head.extend((base as u64).to_le_bytes());
            head.extend([0; 64]);
            head.extend(entry(0));
        }
        _ => {
            head.extend(le32(flags | 2));
            let directory = head.len() + 16 + 4;
            let base = directory + entry(0).len();
            head.extend((base as u64).to_le_bytes());
            head.extend((directory as u64).to_le_bytes());
            head.extend([0; 4]);
            head.extend(entry(0));
        }
    }
    [head, settings.to_vec()].concat()
}

#[test]
fn godot_projects_tell_their_folder() {
    let named = godot_settings(&[
        ("application/run/main_scene", godot_text("res://a.tscn")),
        ("application/config/name", godot_text("Lune: le départ")),
    ]);
    let custom = godot_settings(&[
        ("application/config/name", godot_text("Lune")),
        ("application/config/use_custom_user_dir", [le32(1), le32(1)].concat()),
        (
            "application/config/custom_user_dir_name",
            godot_text("Studio Lune/Lune"),
        ),
    ]);
    let usual = "AppData/Roaming/Godot/app_userdata/Lune- le départ/save.dat";
    for (version, embedded) in [(1, false), (2, false), (3, false), (4, false), (2, true), (3, true)] {
        let machine = Machine::windows();
        let pack = godot_pack(version, &named, 0);
        if embedded {
            let size = (pack.len() as u64).to_le_bytes();
            let program = [&b"MZ programme"[..], &pack, &size, b"GDPC"].concat();
            write_files(&machine.game_dir, &[("jeu.exe", &program)]);
        } else {
            write_files(&machine.game_dir, &[("jeu.pck", &pack)]);
        }
        machine.save(usual);
        assert_eq!(
            found(&machine.scan(), GAME),
            ["<winAppData>/Godot/app_userdata/Lune- le départ/save.dat"],
            "version {version}"
        );
    }

    let machine = Machine::windows();
    write_files(&machine.game_dir, &[("jeu.pck", &godot_pack(2, &custom, 0))]);
    machine.save("AppData/Roaming/Studio Lune/Lune/save.dat");
    assert_eq!(found(&machine.scan(), GAME), ["<winAppData>/Studio Lune/Lune/save.dat"]);

    let trap = godot_settings(&[
        ("application/config/name", godot_text("Lune")),
        ("application/config/use_custom_user_dir", [le32(1), le32(1)].concat()),
        ("application/config/custom_user_dir_name", godot_text("../Local/Notes")),
    ]);
    machine.save("AppData/Local/Notes/journal.txt");
    let broken = godot_pack(2, &custom, 1);
    let mut huge = godot_pack(1, &named, 0);
    huge[88..92].copy_from_slice(&u32::MAX.to_le_bytes());
    for pack in [godot_pack(2, &trap, 0), broken, huge, b"GDPC".to_vec()] {
        write_files(&machine.game_dir, &[("jeu.pck", &pack)]);
        let report = machine.scan();
        assert_eq!(found(&report, GAME), [""; 0]);
        assert!(!notes(&report, GAME).is_empty());
    }
}

#[test]
fn game_maker_names_its_folder() {
    let data = |name: &str| {
        let mut out = [&b"FORM"[..], &le32(200), b"GEN8", &le32(100), &[0; 4]].concat();
        out.extend(le32(64));
        out.resize(56, 0);
        out.extend(le32(64));
        out.extend(le32(name.len()));
        out.extend(name.as_bytes());
        out
    };
    let machine = Machine::windows();
    write_files(&machine.game_dir, &[("data.win", &data("Souterrain"))]);
    machine.save("AppData/Local/Souterrain/file0");
    machine.save("AppData/Local/Google/Chrome/Cookies");
    assert_eq!(found(&machine.scan(), GAME), ["<winLocalAppData>/Souterrain/file0"]);
    for trap in ["Google", "..", "Steam", "", "Google/Chrome"] {
        write_files(&machine.game_dir, &[("data.win", &data(trap))]);
        let report = machine.scan();
        assert_eq!(found(&report, GAME), [""; 0], "{trap}");
        assert!(notes(&report, GAME).contains("GameMaker : nom vide"));
    }
}

#[cfg(unix)]
#[test]
fn links_are_never_followed() {
    use std::os::unix::fs::symlink;

    let machine = Machine::windows();
    let elsewhere = machine.tree.home.parent().unwrap().join("ailleurs");
    write_files(&elsewhere, &[("app.info", UNITY), ("secret.sav", b"x")]);
    symlink(&elsewhere, machine.game_dir.join("jeu_Data")).unwrap();
    machine.save("AppData/LocalLow/Studio/Petit Jeu/slot1.sav");
    assert_eq!(found(&machine.scan(), GAME), [""; 0]);

    fs::remove_file(machine.game_dir.join("jeu_Data")).unwrap();
    write_files(&machine.game_dir, &[("jeu_Data/app.info", UNITY)]);
    fs::remove_dir_all(machine.profile().join("AppData/LocalLow/Studio/Petit Jeu")).unwrap();
    symlink(&elsewhere, machine.profile().join("AppData/LocalLow/Studio/Petit Jeu")).unwrap();
    assert_eq!(found(&machine.scan(), GAME), [""; 0]);
}

#[test]
fn folders_noted_by_heroic() {
    let machine = Machine::windows();
    let heroic = machine.profile().join("AppData/Roaming/heroic");
    let install = machine.game_dir.with_file_name("Epopee");
    fs::create_dir_all(&install).unwrap();
    let legendary = heroic.join("legendaryConfig/legendary");
    let write = |path: PathBuf, value: serde_json::Value| {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, value.to_string()).unwrap();
    };
    write(
        legendary.join("installed.json"),
        json!({ "Merle": { "app_name": "Merle", "title": "Épopée", "install_path": install, "platform": "Windows",
                           "save_path": null } }),
    );
    let announce = |folder: &str| {
        write(
            legendary.join("metadata/Merle.json"),
            json!({ "app_name": "Merle",
                    "metadata": { "customAttributes": { "CloudSaveFolder": { "type": "STRING", "value": folder } } } }),
        );
    };
    let scan = || {
        machine.scan_with(|options| {
            options.launchers = Some(LauncherRoots {
                heroic: vec![heroic.clone()],
                ..LauncherRoots::default()
            });
        })
    };
    let key = "epic:Merle";
    machine.save("AppData/LocalLow/Studio/Epopee/abc123/p.sav");
    announce("{AppData}/../LocalLow/Studio/Epopee/{EpicID}/");
    assert_eq!(found(&scan(), key), ["<winLocalAppDataLow>/Studio/Epopee/abc123/p.sav"]);

    announce("{AppData}/../../../");
    assert_eq!(found(&scan(), key), [""; 0]);
    assert!(notes(&scan(), key).contains("forme inconnue"));

    announce("");
    machine.save("Saved Games/Epopee/p.sav");
    let settings = |path: &Path| {
        write(
            heroic.join("GamesConfig/Merle.json"),
            json!({ "Merle": { "savesPath": path, "winePrefix": "" } }),
        );
    };
    settings(&machine.profile().join("Saved Games/Epopee"));
    assert_eq!(found(&scan(), key), ["<home>/Saved Games/Epopee/p.sav"]);
    machine.save(".ssh/id_ed25519");
    for refused in ["", "Documents", "AppData/Roaming", ".ssh", "Saved Games/Absent"] {
        settings(&machine.profile().join(refused));
        let report = scan();
        assert_eq!(found(&report, key), [""; 0], "{refused}");
        assert!(notes(&report, key).contains("dossier"), "{}", notes(&report, key));
    }
}

#[test]
fn epic_folder_templates() {
    let place = |text: &str| epic_place(text).map(|p| format!("{}/{}", p.root, p.parts.join("/")));
    assert_eq!(
        place("{AppData}/Jeu/Saved").as_deref(),
        Some("<winLocalAppData>/Jeu/Saved")
    );
    assert_eq!(
        place("{appdata}\\..\\Roaming\\Jeu").as_deref(),
        Some("<winAppData>/Jeu")
    );
    assert_eq!(
        place("{UserDir}/My Games/Jeu/{EpicID}").as_deref(),
        Some("<winDocuments>/My Games/Jeu/*")
    );
    assert_eq!(place("{UserSavedGames}/Jeu").as_deref(), Some("<home>/Saved Games/Jeu"));
    assert_eq!(place("{InstallDir}/Saves").as_deref(), Some("<base>/Saves"));
    for refused in [
        "",
        "{AppData}",
        "C:/Jeu",
        "{AppData}/../../x",
        "{UserDir}/../x",
        "{Autre}/x",
        "{AppData}/{x}",
    ] {
        assert_eq!(place(refused), None, "{refused}");
    }
}
