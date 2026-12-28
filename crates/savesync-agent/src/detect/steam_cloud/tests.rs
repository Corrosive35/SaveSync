use savesync_core::{GameKey, LogicalPath};

use super::*;
use crate::detect::fixtures::{SteamTree, write_files};
use crate::detect::host::real_path;
use crate::detect::manifest::tests::mini;
use crate::detect::paths::PROTON_USER_DIR;
use crate::detect::vdf;
use crate::detect::{EnvKind, Host, Manifest, ScanOptions, ScanReport, ScanWarning, scan};

const U: &str = PROTON_USER_DIR;
const GEO: u32 = 940_230;

fn kv(table: &Table, strings: &mut Option<Vec<String>>, out: &mut Vec<u8>) {
    for (key, value) in &table.0 {
        out.push(match value {
            Value::Table(_) => 0x00,
            Value::Str(_) => 0x01,
            Value::Int(_) => 0x02,
            Value::Float(_) => 0x03,
            Value::UInt64(_) => 0x07,
        });
        match strings {
            Some(list) => {
                let index = list.iter().position(|s| s == key).unwrap_or_else(|| {
                    list.push(key.clone());
                    list.len() - 1
                });
                out.extend_from_slice(&(index as u32).to_le_bytes());
            }
            None => {
                out.extend_from_slice(key.as_bytes());
                out.push(0);
            }
        }
        match value {
            Value::Table(child) => kv(child, strings, out),
            Value::Str(text) => {
                out.extend_from_slice(text.as_bytes());
                out.push(0);
            }
            Value::Int(v) => out.extend_from_slice(&v.to_le_bytes()),
            Value::Float(v) => out.extend_from_slice(&v.to_le_bytes()),
            Value::UInt64(v) => out.extend_from_slice(&v.to_le_bytes()),
        }
    }
    out.push(0x08);
}

/// `None` : entrée corrompue (KeyValues illisible, taille juste).
fn appinfo(magic: u32, apps: &[(u32, Option<Table>)]) -> Vec<u8> {
    let mut strings = (magic == MAGIC_V29).then(Vec::new);
    let mut body = Vec::new();
    for (appid, ufs) in apps {
        let data = match ufs {
            Some(ufs) => {
                let info = vdf::table([
                    ("appid", Value::Int(*appid as i32)),
                    (
                        "common",
                        Value::Table(vdf::table([("name", Value::Str(format!("Jeu {appid}")))])),
                    ),
                    ("ufs", Value::Table(ufs.clone())),
                ]);
                let mut data = Vec::new();
                kv(&vdf::table([("appinfo", Value::Table(info))]), &mut strings, &mut data);
                data
            }
            None => vec![0x00, 0xFF, 0xFF, 0xFF, 0x7F, 0x01, 0x42],
        };
        let mut entry = Vec::new();
        entry.extend_from_slice(&2u32.to_le_bytes());
        entry.extend_from_slice(&1_700_000_000u32.to_le_bytes());
        entry.extend_from_slice(&0u64.to_le_bytes());
        entry.extend_from_slice(&[0; 20]);
        entry.extend_from_slice(&7u32.to_le_bytes());
        if magic != MAGIC_V27 {
            entry.extend_from_slice(&[0; 20]);
        }
        entry.extend_from_slice(&data);
        body.extend_from_slice(&appid.to_le_bytes());
        body.extend_from_slice(&(entry.len() as u32).to_le_bytes());
        body.extend_from_slice(&entry);
    }
    body.extend_from_slice(&0u32.to_le_bytes());
    let mut out = Vec::new();
    out.extend_from_slice(&magic.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    if magic == MAGIC_V29 {
        out.extend_from_slice(&(16 + body.len() as u64).to_le_bytes());
    }
    out.extend_from_slice(&body);
    if let Some(strings) = strings {
        out.extend_from_slice(&(strings.len() as u32).to_le_bytes());
        for text in strings {
            out.extend_from_slice(text.as_bytes());
            out.push(0);
        }
    }
    out
}

fn entry(pairs: &[(&str, &str)]) -> Value {
    Value::Table(vdf::table(pairs.iter().map(|(k, v)| {
        let value = match *k {
            "platforms" => Value::Table(vdf::table(
                v.split(',')
                    .enumerate()
                    .map(|(i, p)| ((i + 1).to_string(), Value::Str(p.into()))),
            )),
            "recursive" => Value::Int(v.parse().unwrap()),
            _ => Value::Str((*v).into()),
        };
        (*k, value)
    })))
}

fn ufs(saves: &[&[(&str, &str)]], overrides: &[&[(&str, &str)]]) -> Table {
    let list = |items: &[&[(&str, &str)]]| {
        Value::Table(vdf::table(
            items.iter().enumerate().map(|(i, pairs)| (i.to_string(), entry(pairs))),
        ))
    };
    vdf::table([
        ("quota", Value::Str("100000000".into())),
        ("savefiles", list(saves)),
        ("rootoverrides", list(overrides)),
    ])
}

/// Jeu Unity en accès anticipé, absent du manifeste : ses saves sont sous LocalLow, rien dans `remote`.
fn geoplanetical() -> Table {
    ufs(
        &[&[
            ("root", "WinAppDataLocalLow"),
            ("path", "Rewind Games/Geoplanetical"),
            ("pattern", "*"),
            ("recursive", "1"),
        ]],
        &[&[
            ("root", "WinAppDataLocalLow"),
            ("os", "MacOS"),
            ("oscompare", "="),
            ("useinstead", "MacAppSupport"),
            ("addpath", "unity.Rewind Games.Geoplanetical"),
        ]],
    )
}

fn write_appinfo(tree: &SteamTree, bytes: &[u8]) {
    write_files(&tree.root, &[("appcache/appinfo.vdf", bytes)]);
}

fn logical(report: &ScanReport, key: &str) -> Vec<String> {
    let key: GameKey = key.parse().unwrap();
    report
        .game(&key)
        .unwrap_or_else(|| panic!("{key} absent"))
        .files
        .iter()
        .map(|f| f.logical.to_string())
        .collect()
}

fn options<'a>(tree: &SteamTree, host: Host, manifest: Option<&'a Manifest>) -> ScanOptions<'a> {
    let mut options = ScanOptions::new(host);
    options.steam_roots = Some(vec![tree.root.clone()]);
    options.manifest = manifest;
    options.launchers = Some(Default::default());
    options
}

#[test]
fn auto_cloud_game_is_found_on_windows_and_in_a_proton_prefix() {
    for magic in [MAGIC_V27, MAGIC_V28, MAGIC_V29] {
        let tmp = tempfile::tempdir().unwrap();
        let manifest = mini();
        let win = SteamTree::windows(&tmp.path().join("pc"));
        win.login_user(12_345, "Ana", true);
        win.game(GEO, "Geoplanetical", None);
        win.cloud(12_345, GEO);
        write_appinfo(&win, &appinfo(magic, &[(GEO, Some(geoplanetical()))]));
        let dirs = win.windows_dirs();
        write_files(
            &dirs.local_app_data_low,
            &[
                ("Rewind Games/Geoplanetical/save0.dat", b"0"),
                ("Rewind Games/Geoplanetical/Slots/slot1.sav", b"1"),
                ("Rewind Games/Autre jeu/x.dat", b"x"),
            ],
        );
        let report = scan(&options(&win, Host::Windows(dirs.clone()), Some(&manifest)));
        assert_eq!(
            logical(&report, "steam:940230"),
            [
                "<winLocalAppDataLow>/Rewind Games/Geoplanetical/Slots/slot1.sav",
                "<winLocalAppDataLow>/Rewind Games/Geoplanetical/save0.dat",
            ],
            "format {magic:#x}"
        );
        let game = report.game(&"steam:940230".parse().unwrap()).unwrap();
        assert_eq!(game.confidence, Confidence::SteamCloud);
        assert!(game.files.iter().all(|f| f.origin == Confidence::SteamCloud));
        assert!(game.steam_cloud, "jamais récupéré automatiquement");
        assert!(!game.needs_confirmation());
        let target = dirs.local_app_data_low.join("Rewind Games/Geoplanetical/Slots/new.sav");
        assert!(game.save_locations.iter().any(|l| l.contains(&target)));

        let deck = SteamTree::linux(&tmp.path().join("deck"));
        deck.login_user(12_345, "Ana", true);
        deck.game(GEO, "Geoplanetical", None);
        deck.prefix(
            GEO,
            &[(
                &format!("{U}/AppData/LocalLow/Rewind Games/Geoplanetical/save0.dat"),
                b"0",
            )],
        );
        write_appinfo(&deck, &appinfo(magic, &[(GEO, Some(geoplanetical()))]));
        let report = scan(&options(&deck, Host::Linux(deck.linux_dirs()), Some(&manifest)));
        assert_eq!(
            logical(&report, "steam:940230"),
            ["<winLocalAppDataLow>/Rewind Games/Geoplanetical/save0.dat"]
        );
        let game = report.game(&"steam:940230".parse().unwrap()).unwrap();
        assert_eq!(game.files[0].env, EnvKind::Proton);
        assert_eq!(game.confidence, Confidence::SteamCloud);
    }
}

#[test]
fn game_folder_and_linux_override_with_one_rule_per_account() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = SteamTree::linux(tmp.path());
    tree.login_user(12_345, "Ana", true);
    tree.login_user(777, "Léo", false);
    let install = tree.game(1_000, "Forêt Lointaine", None);
    let rules = ufs(
        &[
            &[
                ("root", "gameinstall"),
                ("path", "saves"),
                ("pattern", "*.sav"),
                ("recursive", "1"),
            ],
            &[
                ("root", "WinAppDataRoaming"),
                ("path", "Studio/{64BitSteamID}"),
                ("pattern", "*"),
                ("platforms", "All"),
            ],
            &[
                ("root", "WinMyDocuments"),
                ("path", "Windows seulement"),
                ("platforms", "Windows"),
            ],
        ],
        &[&[
            ("root", "WinAppDataRoaming"),
            ("os", "Linux"),
            ("useinstead", "LinuxXdgDataHome"),
            ("addpath", "studio-linux"),
        ]],
    );
    write_appinfo(
        &tree,
        &appinfo(MAGIC_V29, &[(1, None), (1_000, Some(rules)), (2, None)]),
    );
    write_files(&install, &[("saves/a/b.sav", b"b"), ("saves/notes.txt", b"n")]);
    let dirs = tree.linux_dirs();
    let ana = STEAM_ID64_BASE + 12_345;
    write_files(
        &dirs.xdg_data,
        &[(&format!("studio-linux/Studio/{ana}/profile.dat"), b"p")],
    );
    let report = scan(&options(&tree, Host::Linux(dirs), None));
    assert_eq!(
        logical(&report, "steam:1000"),
        [
            "<base>/saves/a/b.sav".to_owned(),
            format!("<xdgData>/studio-linux/Studio/{ana}/profile.dat"),
        ]
    );
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);

    let mut errors = Vec::new();
    let installs = crate::detect::steam::find_installs(std::slice::from_ref(&tree.root), &tree.home, &mut errors);
    let cloud = CloudRules::load(&installs[0], [1_000], None, false, &mut errors, &mut Vec::new());
    let paths: Vec<(String, String)> = cloud.games[&1_000]
        .rules
        .files
        .iter()
        .map(|r| (r.when[0].os.clone().unwrap(), r.path.clone()))
        .collect();
    let leo = STEAM_ID64_BASE + 777;
    let expected: Vec<(String, String)> = [
        ("windows", "<base>/saves/**/*.sav".to_owned()),
        ("linux", "<base>/saves/**/*.sav".to_owned()),
        ("windows", format!("<winAppData>/Studio/{leo}/*")),
        ("windows", format!("<winAppData>/Studio/{ana}/*")),
        ("linux", format!("<xdgData>/studio-linux/Studio/{leo}/*")),
        ("linux", format!("<xdgData>/studio-linux/Studio/{ana}/*")),
        ("windows", "<winDocuments>/Windows seulement/*".to_owned()),
    ]
    .into_iter()
    .map(|(os, path)| (os.to_owned(), path))
    .collect();
    assert_eq!(paths, expected);
}

#[test]
fn a_game_known_to_the_manifest_keeps_its_rules() {
    let tmp = tempfile::tempdir().unwrap();
    let manifest = mini();
    let win = SteamTree::windows(tmp.path());
    win.login_user(12_345, "Ana", true);
    win.game(504_230, "Celeste", None);
    let rules = ufs(
        &[&[("root", "WinAppDataLocal"), ("path", "Ailleurs"), ("pattern", "*")]],
        &[],
    );
    write_appinfo(&win, &appinfo(MAGIC_V28, &[(504_230, Some(rules))]));
    let dirs = win.windows_dirs();
    write_files(
        &dirs.local_app_data,
        &[("Celeste/Saves/0.celeste", b"0"), ("Ailleurs/x.dat", b"x")],
    );
    let report = scan(&options(&win, Host::Windows(dirs), Some(&manifest)));
    assert_eq!(
        logical(&report, "steam:504230"),
        ["<winLocalAppData>/Celeste/Saves/0.celeste"]
    );
    let game = report.game(&"steam:504230".parse().unwrap()).unwrap();
    assert_eq!(game.confidence, Confidence::Manifest);
}

fn cloud_paths(tree: &SteamTree, appid: u32) -> Option<(Vec<String>, bool)> {
    let mut errors = Vec::new();
    let installs = crate::detect::steam::find_installs(std::slice::from_ref(&tree.root), &tree.home, &mut errors);
    let cloud = CloudRules::load(&installs[0], [appid], None, false, &mut errors, &mut Vec::new());
    let game = cloud.games.get(&appid)?;
    Some((
        game.rules.files.iter().map(|r| r.path.clone()).collect(),
        game.to_confirm,
    ))
}

#[test]
fn a_rule_without_a_path_never_covers_a_whole_user_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = SteamTree::linux(tmp.path());
    tree.login_user(12_345, "Ana", true);
    tree.game(GEO, "Geoplanetical", None);
    let rules = ufs(
        &[
            &[
                ("root", "LinuxHome"),
                ("path", ""),
                ("pattern", "*"),
                ("recursive", "1"),
            ],
            &[("root", "WinAppDataLocal"), ("path", "/"), ("pattern", "*")],
            &[("root", "WinSavedGames"), ("pattern", "*.sav")],
            &[
                ("root", "LinuxXdgDataHome"),
                ("path", "Rewind Games/Geoplanetical"),
                ("pattern", "*"),
            ],
        ],
        &[&[
            ("root", "WinAppDataLocal"),
            ("os", "Linux"),
            ("useinstead", "LinuxHome"),
        ]],
    );
    write_appinfo(&tree, &appinfo(MAGIC_V29, &[(GEO, Some(rules))]));
    assert_eq!(
        cloud_paths(&tree, GEO),
        Some((vec!["<xdgData>/Rewind Games/Geoplanetical/*".to_owned()], false))
    );

    let dirs = tree.linux_dirs();
    write_files(&dirs.home, &[(".bashrc", b"alias ll='ls -l'")]);
    write_files(&dirs.xdg_data, &[("Rewind Games/Geoplanetical/save0.dat", b"0")]);
    let report = scan(&options(&tree, Host::Linux(dirs.clone()), None));
    assert_eq!(
        logical(&report, "steam:940230"),
        ["<xdgData>/Rewind Games/Geoplanetical/save0.dat"]
    );
    let game = report.game(&"steam:940230".parse().unwrap()).unwrap();
    assert_eq!(game.confidence, Confidence::SteamCloud);
    assert!(!game.needs_confirmation());
    let bashrc = dirs.home.join(".bashrc");
    assert!(!game.save_locations.iter().any(|l| l.contains(&bashrc)));

    let only_home = ufs(&[&[("root", "LinuxHome"), ("pattern", "*")]], &[]);
    write_appinfo(&tree, &appinfo(MAGIC_V29, &[(GEO, Some(only_home))]));
    assert_eq!(cloud_paths(&tree, GEO), None, "plus aucune règle");
}

#[test]
fn the_whole_game_folder_is_only_a_guess() {
    let tmp = tempfile::tempdir().unwrap();
    let tree = SteamTree::linux(tmp.path());
    tree.login_user(12_345, "Ana", true);
    let install = tree.game(GEO, "Geoplanetical", None);
    write_files(
        &install,
        &[("save0.sav", b"0"), ("Plugins/mod.asi", b"x"), ("data.pak", b"d")],
    );
    // Les emplacements partent de la racine Steam canonique ; un dossier temporaire Windows peut avoir un nom court.
    let install = real_path(&install).unwrap();
    let key = "steam:940230".parse().unwrap();
    // Longueurs différentes d'un tour à l'autre : le cache d'`appinfo.vdf` se fie à la taille et à la date.
    for (pattern, recursive, to_confirm) in [
        ("*", "0", true),
        ("*.sav", "1", true),
        ("*.*", "0", true),
        ("*.sav", "0", false),
    ] {
        let rules = ufs(
            &[&[
                ("root", "gameinstall"),
                ("path", ""),
                ("pattern", pattern),
                ("recursive", recursive),
            ]],
            &[],
        );
        write_appinfo(&tree, &appinfo(MAGIC_V29, &[(GEO, Some(rules))]));
        let (_, confirm) = cloud_paths(&tree, GEO).unwrap();
        assert_eq!(confirm, to_confirm, "{pattern} {recursive}");
        let report = scan(&options(&tree, Host::Linux(tree.linux_dirs()), None));
        let game = report.game(&key).unwrap();
        assert!(!game.files.is_empty(), "{pattern} {recursive}");
        if to_confirm {
            assert_eq!(game.confidence, Confidence::Heuristic, "{pattern} {recursive}");
            assert!(game.needs_confirmation());
            assert!(game.save_locations.is_empty(), "aucune écriture d'office");
            assert!(game.files.iter().all(|f| f.origin == Confidence::Heuristic));
        } else {
            assert_eq!(game.confidence, Confidence::SteamCloud);
            assert!(!game.needs_confirmation());
            assert!(
                game.save_locations
                    .iter()
                    .any(|l| l.contains(&install.join("save0.sav")))
            );
            assert!(
                !game
                    .save_locations
                    .iter()
                    .any(|l| l.contains(&install.join("data.pak")))
            );
        }
    }
}

#[test]
fn broken_files_never_panic() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("appinfo.vdf");
    let wanted: BTreeSet<u32> = [GEO, 5].into();
    let good = appinfo(MAGIC_V29, &[(5, None), (GEO, Some(geoplanetical()))]);
    std::fs::write(&path, &good).unwrap();
    assert_eq!(
        read_ufs(&path, &wanted).unwrap().found.keys().collect::<Vec<_>>(),
        [&GEO]
    );

    let v28 = appinfo(MAGIC_V28, &[(5, None), (GEO, Some(geoplanetical()))]);
    for cut in [0, 3, 8, 30, v28.len() / 2, v28.len() - 5] {
        std::fs::write(&path, &v28[..cut]).unwrap();
        let _ = read_ufs(&path, &wanted);
    }
    for cut in [16, 24, good.len() - 3] {
        std::fs::write(&path, &good[..cut]).unwrap();
        let _ = read_ufs(&path, &wanted);
    }
    std::fs::write(&path, b"pas un appinfo").unwrap();
    assert!(read_ufs(&path, &wanted).is_err());
    let mut huge = v28.clone();
    huge[8..12].copy_from_slice(&GEO.to_le_bytes());
    huge[12..16].copy_from_slice(&u32::MAX.to_le_bytes());
    std::fs::write(&path, &huge).unwrap();
    let read = read_ufs(&path, &wanted).unwrap();
    assert!(read.found.is_empty() && read.cut);

    let mut many = good[..good.len() - 1].to_vec();
    let table = u64::from_le_bytes(good[8..16].try_into().unwrap()) as usize;
    many.truncate(table);
    many.extend_from_slice(&(5u32 << 20).to_le_bytes());
    many.resize(many.len() + (5 << 20), 0);
    std::fs::write(&path, &many).unwrap();
    assert!(read_ufs(&path, &wanted).is_err(), "nombre de chaînes démesuré");

    let tree = SteamTree::linux(&tmp.path().join("deck"));
    tree.game(GEO, "Geoplanetical", None);
    write_appinfo(
        &tree,
        b"\x29\x44\x56\x07\x01\x00\x00\x00\xff\xff\xff\xff\xff\xff\xff\x7f",
    );
    let report = scan(&options(&tree, Host::Linux(tree.linux_dirs()), None));
    assert!(report.game(&"steam:940230".parse().unwrap()).is_some());
    assert!(
        report
            .warnings
            .iter()
            .any(|w| matches!(w, ScanWarning::SteamFile { path, .. } if path.ends_with("appinfo.vdf")))
    );
}

/// Octets au hasard (graine fixe) derrière un en-tête valide : jamais de panique ni d'allocation démesurée.
#[test]
fn random_bytes_never_panic() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("appinfo.vdf");
    let mut seed: u64 = 0x5eed_5a7e_5a7e_0001;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let good = appinfo(MAGIC_V29, &[(5, None), (GEO, Some(geoplanetical()))]);
    for round in 0..600 {
        let mut bytes = match round % 4 {
            0 => Vec::new(),
            1 => MAGIC_V27.to_le_bytes().to_vec(),
            2 => MAGIC_V28.to_le_bytes().to_vec(),
            _ => good.clone(),
        };
        if round % 4 == 3 {
            for _ in 0..1 + next() % 8 {
                let at = (next() as usize) % bytes.len();
                bytes[at] = next() as u8;
            }
        } else {
            let len = (next() % 600) as usize;
            bytes.extend((0..len).map(|_| next() as u8));
        }
        std::fs::write(&path, &bytes).unwrap();
        let wanted: BTreeSet<u32> = [GEO, 5, (next() % 8) as u32].into();
        let _ = read_ufs(&path, &wanted);
    }
}

/// Règle `ufs` réelle de Geoplanetical (940230) : `%APPDATA%\Geoplanetical\saves\*.gsav`, non récursive.
fn geoplanetical_real() -> Table {
    ufs(
        &[
            &[
                ("root", "WinAppDataRoaming"),
                ("path", "Geoplanetical/saves"),
                ("pattern", "*.gsav"),
                ("platforms", "Windows"),
            ],
            &[
                ("root", "MacAppSupport"),
                ("path", "Geoplanetical/saves"),
                ("pattern", "*.gsav"),
                ("platforms", "MacOS"),
            ],
        ],
        &[],
    )
}

const GEO_SAVES: [&str; 2] = [
    "<winAppData>/Geoplanetical/saves/319maw_autosave_1.gsav",
    "<winAppData>/Geoplanetical/saves/France.gsav",
];

fn geo_key() -> GameKey {
    "steam:940230".parse().unwrap()
}

/// Comme Steam depuis fin 2026 : 256 fichiers `appcache/appinfo/appinfo_XX.vdf`.
fn shard(index: u32, apps: &[(u32, Option<Table>)]) -> Vec<u8> {
    let mut strings = Some(Vec::new());
    let mut index_bytes = Vec::new();
    let mut data = Vec::new();
    for (appid, ufs) in apps {
        let mut vdf_bytes = Vec::new();
        match ufs {
            Some(ufs) => {
                let info = vdf::table([("appid", Value::Int(*appid as i32)), ("ufs", Value::Table(ufs.clone()))]);
                kv(
                    &vdf::table([("appinfo", Value::Table(info))]),
                    &mut strings,
                    &mut vdf_bytes,
                );
            }
            None => vdf_bytes.extend_from_slice(&[0x00, 0xFF, 0xFF, 0xFF, 0x7F, 0x01, 0x42]),
        }
        let offset = data.len() as u32;
        data.extend_from_slice(&[0; 20]);
        data.extend_from_slice(&vdf_bytes);
        let mut summary = Vec::new();
        summary.extend_from_slice(&7u32.to_le_bytes());
        summary.extend_from_slice(&1_700_000_000u32.to_le_bytes());
        summary.extend_from_slice(&0u64.to_le_bytes());
        summary.push(0);
        summary.extend_from_slice(&[0; 20]);
        summary.extend_from_slice(&1u32.to_le_bytes());
        summary.extend_from_slice(&0u32.to_le_bytes());
        summary.push(0);
        summary.extend_from_slice(&1u32.to_le_bytes());
        summary.extend_from_slice(&appid.to_le_bytes());
        summary.extend_from_slice(&[0; 13]);
        summary.extend_from_slice(b"FR\0");
        index_bytes.extend_from_slice(&appid.to_le_bytes());
        index_bytes.extend_from_slice(&offset.to_le_bytes());
        index_bytes.extend_from_slice(&((20 + vdf_bytes.len()) as u32).to_le_bytes());
        index_bytes.extend_from_slice(&(summary.len() as u32).to_le_bytes());
        index_bytes.extend_from_slice(&summary);
    }
    let strings = strings.unwrap();
    let mut table = Vec::new();
    for text in &strings {
        table.extend_from_slice(text.as_bytes());
        table.push(0);
    }
    let mut out = Vec::new();
    for field in [
        MAGIC_SHARD,
        1,
        index,
        256,
        apps.len() as u32,
        index_bytes.len() as u32,
        strings.len() as u32,
        table.len() as u32,
        data.len() as u32,
        0,
        0,
    ] {
        out.extend_from_slice(&field.to_le_bytes());
    }
    out.extend_from_slice(&index_bytes);
    out.extend_from_slice(&table);
    out.extend_from_slice(&data);
    out
}

fn write_shard(tree: &SteamTree, index: u32, bytes: &[u8]) {
    write_files(
        &tree.root,
        &[(&format!("appcache/appinfo/appinfo_{index:02x}.vdf"), bytes)],
    );
}

fn geo_windows(dir: &std::path::Path) -> (SteamTree, crate::detect::WindowsDirs) {
    let win = SteamTree::windows(dir);
    win.login_user(12_345, "Ana", true);
    win.game(GEO, "Geoplanetical", None);
    win.cloud_switches(12_345, true, &[(GEO, false)]);
    let dirs = win.windows_dirs();
    write_files(
        &dirs.roaming_app_data,
        &[
            ("Geoplanetical/saves/France.gsav", b"f"),
            ("Geoplanetical/saves/319maw_autosave_1.gsav", b"a"),
            ("Geoplanetical/saves/backup/x.gsav", b"b"),
            ("Geoplanetical/saves/x.gsav.bak", b"k"),
        ],
    );
    (win, dirs)
}

#[test]
fn geoplanetical_real_rule_on_windows_and_proton() {
    let tmp = tempfile::tempdir().unwrap();
    let manifest = mini();
    let (win, dirs) = geo_windows(&tmp.path().join("pc"));
    write_appinfo(&win, &appinfo(MAGIC_V29, &[(GEO, Some(geoplanetical_real()))]));
    let report = scan(&options(&win, Host::Windows(dirs), Some(&manifest)));
    assert_eq!(
        logical(&report, "steam:940230"),
        GEO_SAVES,
        "ni sous-dossier ni autre extension"
    );
    let game = report.game(&geo_key()).unwrap();
    assert_eq!(game.confidence, Confidence::SteamCloud);
    assert!(!game.incomplete);
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);

    let deck = SteamTree::linux(&tmp.path().join("deck"));
    deck.login_user(12_345, "Ana", true);
    deck.game(GEO, "Geoplanetical", None);
    write_appinfo(&deck, &appinfo(MAGIC_V29, &[(GEO, Some(geoplanetical_real()))]));
    let report = scan(&options(&deck, Host::Linux(deck.linux_dirs()), Some(&manifest)));
    assert!(
        report.game(&geo_key()).unwrap().files.is_empty(),
        "pas encore de prefix"
    );
    deck.prefix(
        GEO,
        &[
            (&format!("{U}/AppData/Roaming/Geoplanetical/saves/France.gsav"), b"f"),
            (
                &format!("{U}/AppData/Roaming/Geoplanetical/saves/319maw_autosave_1.gsav"),
                b"a",
            ),
        ],
    );
    let report = scan(&options(&deck, Host::Linux(deck.linux_dirs()), Some(&manifest)));
    assert_eq!(logical(&report, "steam:940230"), GEO_SAVES);
    let game = report.game(&geo_key()).unwrap();
    assert!(game.files.iter().all(|f| f.env == EnvKind::Proton));
    let root = real_path(&deck.root).unwrap();
    let user = root.join("steamapps/compatdata/940230/pfx/drive_c/users/steamuser");
    assert!(game.files[0].path.starts_with(user), "{:?}", game.files[0].path);
}

#[test]
fn appinfo_shards_of_late_2026_are_read() {
    let tmp = tempfile::tempdir().unwrap();
    let manifest = mini();
    let (win, dirs) = geo_windows(tmp.path());
    std::fs::remove_file(win.root.join("appcache/appinfo.vdf")).unwrap();
    assert_eq!(shard_of(GEO), {
        let mut h = GEO;
        h ^= h >> 16;
        h = h.wrapping_mul(0x85EB_CA6B);
        h ^= h >> 13;
        h = h.wrapping_mul(0xC2B2_AE35);
        h ^= h >> 16;
        h & 0xFF
    });
    let own = shard_of(GEO);
    write_shard(&win, own, &shard(own, &[(5, None), (GEO, Some(geoplanetical_real()))]));
    write_shard(&win, (own + 1) % 256, &shard((own + 1) % 256, &[(7, None)]));
    let report = scan(&options(&win, Host::Windows(dirs.clone()), Some(&manifest)));
    assert_eq!(logical(&report, "steam:940230"), GEO_SAVES);
    assert!(!report.game(&geo_key()).unwrap().incomplete);
    assert!(report.warnings.is_empty(), "{:#?}", report.warnings);

    // Rangé ailleurs que là où le calcul l'attend : les autres fichiers sont lus.
    std::fs::remove_dir_all(win.root.join("appcache/appinfo")).unwrap();
    let other = (own + 7) % 256;
    write_shard(&win, other, &shard(other, &[(GEO, Some(geoplanetical_real()))]));
    let report = scan(&options(&win, Host::Windows(dirs), Some(&manifest)));
    assert_eq!(logical(&report, "steam:940230"), GEO_SAVES);

    let path = tmp.path().join("shard.vdf");
    let good = shard(own, &[(5, None), (GEO, Some(geoplanetical_real()))]);
    for cut in [0, 10, 44, 60, good.len() / 2, good.len() - 1] {
        std::fs::write(&path, &good[..cut]).unwrap();
        let _ = read_ufs(&path, &[GEO, 5].into());
    }
    std::fs::write(&path, &good).unwrap();
    let read = read_ufs(&path, &[GEO, 5].into()).unwrap();
    assert_eq!(read.found.keys().collect::<Vec<_>>(), [&GEO]);
    assert!(read.broken.contains(&5), "entrée illisible signalée");
}

#[test]
fn a_newer_unknown_appinfo_format_falls_back_on_the_saved_rules() {
    let tmp = tempfile::tempdir().unwrap();
    let manifest = mini();
    let data = tmp.path().join("donnees");
    let (win, dirs) = geo_windows(&tmp.path().join("pc"));
    write_appinfo(&win, &appinfo(MAGIC_V29, &[(GEO, Some(geoplanetical_real()))]));
    let mut opts = options(&win, Host::Windows(dirs), Some(&manifest));
    opts.data_dir = Some(data.clone());
    let report = scan(&opts);
    assert_eq!(logical(&report, "steam:940230"), GEO_SAVES);
    assert!(data.join(RULES_FILE).is_file(), "règles gardées");

    let mut bytes = b"\x37\x44\x56\x07\x01\x00\x00\x00".to_vec();
    bytes.extend_from_slice(&[0xAB; 64]);
    write_appinfo(&win, &bytes);
    let report = scan(&opts);
    assert_eq!(logical(&report, "steam:940230"), GEO_SAVES, "règles reprises");
    let game = report.game(&geo_key()).unwrap();
    assert!(game.incomplete, "règles d'une lecture précédente");
    assert!(
        report.notes.iter().any(|n| n.contains("reprises de la lecture du")),
        "{:?}",
        report.notes
    );
    assert!(
        report
            .warnings
            .iter()
            .any(|w| w.describe().contains("plus récent que ceux que SaveSync sait lire")),
        "{:#?}",
        report.warnings
    );

    let mut opts = options(&win, Host::Windows(win.windows_dirs()), Some(&manifest));
    opts.data_dir = Some(tmp.path().join("vide"));
    let report = scan(&opts);
    let game = report.game(&geo_key()).unwrap();
    assert!(game.files.is_empty());
    assert!(game.incomplete, "rien trouvé ne prouve rien sans règles");

    std::fs::remove_file(win.root.join("appcache/appinfo.vdf")).unwrap();
    let report = scan(&opts);
    assert!(report.game(&geo_key()).unwrap().incomplete, "fichier absent");
    assert!(
        report
            .warnings
            .iter()
            .any(|w| matches!(w, ScanWarning::SteamFile { path, .. } if path.ends_with("appinfo.vdf")))
    );
}

#[test]
fn incomplete_only_when_nothing_else_knows_the_game() {
    let tmp = tempfile::tempdir().unwrap();
    let manifest = mini();
    let win = SteamTree::windows(tmp.path());
    win.login_user(12_345, "Ana", true);
    win.game(504_230, "Celeste", None);
    win.game(GEO, "Geoplanetical", None);
    write_appinfo(&win, b"pas un appinfo");
    let dirs = win.windows_dirs();
    write_files(&dirs.local_app_data, &[("Celeste/Saves/0.celeste", b"0")]);
    let report = scan(&options(&win, Host::Windows(dirs), Some(&manifest)));
    assert!(
        !report.game(&"steam:504230".parse().unwrap()).unwrap().incomplete,
        "connu du manifeste"
    );
    assert!(report.game(&geo_key()).unwrap().incomplete);
}

fn known_patterns(known: &[crate::detect::KnownLocation]) -> Vec<&str> {
    known.iter().map(|k| k.pattern.as_str()).collect()
}

#[test]
fn a_game_with_a_base_is_still_found_where_its_saves_were() {
    let tmp = tempfile::tempdir().unwrap();
    let manifest = mini();
    let (win, dirs) = geo_windows(tmp.path());
    let base: Vec<LogicalPath> = GEO_SAVES.iter().map(|p| LogicalPath::parse(p).unwrap()).collect();
    let from_base = crate::detect::known::from_entries(&base, savesync_core::UnixMillis(1));
    assert_eq!(known_patterns(&from_base), {
        let mut names = GEO_SAVES.to_vec();
        names.sort();
        names
    });
    let mut opts = options(&win, Host::Windows(dirs.clone()), Some(&manifest));
    opts.known.insert(geo_key(), from_base);
    opts.based.insert(geo_key());

    // appinfo.vdf illisible, aucune règle gardée : seulement les noms exacts de la base.
    write_appinfo(&win, b"pas un appinfo");
    let report = scan(&opts);
    let mut found = logical(&report, "steam:940230");
    found.sort();
    let mut expected = GEO_SAVES.to_vec();
    expected.sort();
    assert_eq!(found, expected);
    let game = report.game(&geo_key()).unwrap();
    assert!(game.files.iter().all(|f| f.origin == Confidence::Remembered));
    assert!(
        report.notes.iter().any(|n| n.contains("emplacement mémorisé")),
        "{:?}",
        report.notes
    );

    // Une lecture correcte mémorise la règle elle-même, pas son dossier.
    write_appinfo(&win, &appinfo(MAGIC_V29, &[(GEO, Some(geoplanetical_real()))]));
    let good = scan(&opts);
    let learned = crate::detect::known::from_game(good.game(&geo_key()).unwrap(), &opts, savesync_core::UnixMillis(2));
    assert_eq!(known_patterns(&learned), ["<winAppData>/Geoplanetical/saves/*.gsav"]);

    write_files(&dirs.roaming_app_data, &[("Geoplanetical/saves/new.gsav", b"n")]);
    write_appinfo(&win, b"pas un appinfo");
    opts.known.insert(geo_key(), learned);
    let report = scan(&opts);
    assert_eq!(
        logical(&report, "steam:940230").len(),
        3,
        "{:?}",
        logical(&report, "steam:940230")
    );
    assert!(!logical(&report, "steam:940230").iter().any(|p| p.ends_with(".bak")));
    let target = dirs.roaming_app_data.join("Geoplanetical/saves/other.gsav");
    assert!(
        report
            .game(&geo_key())
            .unwrap()
            .save_locations
            .iter()
            .any(|l| l.contains(&target)),
        "la restauration sait où écrire"
    );

    // Sans base, rien n'est cherché ailleurs.
    opts.based.clear();
    let report = scan(&opts);
    assert!(report.game(&geo_key()).unwrap().files.is_empty());
}

#[test]
fn remembered_locations_add_nothing_when_the_rules_are_read() {
    let tmp = tempfile::tempdir().unwrap();
    let manifest = mini();
    let (win, dirs) = geo_windows(tmp.path());
    write_appinfo(&win, &appinfo(MAGIC_V29, &[(GEO, Some(geoplanetical_real()))]));
    let mut opts = options(&win, Host::Windows(dirs), Some(&manifest));
    opts.known.insert(
        geo_key(),
        vec![crate::detect::KnownLocation {
            pattern: "<winAppData>/Geoplanetical/saves/*".into(),
            source: crate::detect::KnownSource::Manifest,
            at_ms: 1,
        }],
    );
    opts.based.insert(geo_key());
    let report = scan(&opts);
    assert_eq!(
        logical(&report, "steam:940230"),
        GEO_SAVES,
        "ni .gsav.bak ni sous-dossier"
    );
}

#[test]
fn the_game_folder_never_brings_its_programs() {
    let tmp = tempfile::tempdir().unwrap();
    let win = SteamTree::windows(tmp.path());
    let install = win.game(GEO, "Geoplanetical", None);
    write_files(
        &install,
        &[
            ("Geoplanetical.exe", b"MZ"),
            ("UnityPlayer.dll", b"MZ"),
            ("readme.txt", b"r"),
            ("slot1.sav", b"s"),
        ],
    );
    let rules = ufs(&[&[("root", "gameinstall"), ("path", ""), ("pattern", "*.sav")]], &[]);
    write_appinfo(&win, &appinfo(MAGIC_V29, &[(GEO, Some(rules))]));
    let dirs = win.windows_dirs();
    let mut opts = options(&win, Host::Windows(dirs), None);
    let good = scan(&opts);
    let learned = crate::detect::known::from_game(good.game(&geo_key()).unwrap(), &opts, savesync_core::UnixMillis(2));
    assert_eq!(known_patterns(&learned), ["<base>/*.sav"]);

    opts.known.insert(
        geo_key(),
        vec![
            crate::detect::KnownLocation {
                pattern: "<base>/*".into(),
                source: crate::detect::KnownSource::Manifest,
                at_ms: 1,
            },
            crate::detect::KnownLocation {
                pattern: "<base>/**/*".into(),
                source: crate::detect::KnownSource::SteamCloud,
                at_ms: 1,
            },
        ],
    );
    opts.based.insert(geo_key());
    write_appinfo(&win, b"pas un appinfo");
    let report = scan(&opts);
    assert!(
        report.game(&geo_key()).unwrap().files.is_empty(),
        "{:?}",
        logical(&report, "steam:940230")
    );
}

#[test]
fn a_remembered_folder_too_broad_is_never_scanned_whole() {
    let tmp = tempfile::tempdir().unwrap();
    let win = SteamTree::windows(tmp.path());
    win.game(GEO, "Geoplanetical", None);
    let dirs = win.windows_dirs();
    write_files(&dirs.roaming_app_data, &[("geo.gsav", b"g"), ("autre.ini", b"x")]);
    let base = [LogicalPath::parse("<winAppData>/geo.gsav").unwrap()];
    let mut opts = options(&win, Host::Windows(dirs), None);
    opts.known.insert(
        geo_key(),
        crate::detect::known::from_entries(&base, savesync_core::UnixMillis(1)),
    );
    opts.based.insert(geo_key());
    let report = scan(&opts);
    assert_eq!(logical(&report, "steam:940230"), ["<winAppData>/geo.gsav"]);
}

#[test]
fn steam_cloud_wins_over_a_manifest_folder_left_empty() {
    let tmp = tempfile::tempdir().unwrap();
    let manifest = Manifest::from_yaml(
        br#"---
Geoplanetical:
  files:
    <winLocalAppDataLow>/Polytale Games/Geoplanetical:
      tags:
        - save
  steam:
    id: 940230
"#,
    )
    .unwrap()
    .manifest;
    let (win, dirs) = geo_windows(tmp.path());
    write_appinfo(&win, &appinfo(MAGIC_V29, &[(GEO, Some(geoplanetical_real()))]));
    let report = scan(&options(&win, Host::Windows(dirs.clone()), Some(&manifest)));
    assert_eq!(logical(&report, "steam:940230"), GEO_SAVES);
    let game = report.game(&geo_key()).unwrap();
    assert_eq!(game.confidence, Confidence::SteamCloud);
    assert_eq!(game.manifest_titles, ["Geoplanetical"]);

    write_files(
        &dirs.local_app_data_low,
        &[("Polytale Games/Geoplanetical/slot.sav", b"s")],
    );
    let report = scan(&options(&win, Host::Windows(dirs), Some(&manifest)));
    assert_eq!(
        logical(&report, "steam:940230"),
        ["<winLocalAppDataLow>/Polytale Games/Geoplanetical/slot.sav"],
        "le manifeste reste prioritaire quand il trouve des fichiers"
    );
}

#[test]
fn a_unity_game_under_a_recursive_rule_keeps_only_its_saves_on_windows_and_proton() {
    const UNITY: u32 = 1_234_560;
    let rules = ufs(
        &[
            &[
                ("root", "WinAppDataLocalLow"),
                ("path", "Studio/Jeu"),
                ("pattern", "*"),
                ("recursive", "1"),
                ("platforms", "Windows"),
            ],
            &[
                ("root", "WinAppDataRoaming"),
                ("path", "Studio/Journal"),
                ("pattern", "*.log"),
                ("platforms", "Windows"),
            ],
        ],
        &[],
    );
    let files: [(&str, &[u8]); 6] = [
        ("LocalLow/Studio/Jeu/Player.log", b"j"),
        ("LocalLow/Studio/Jeu/Player-prev.log", b"p"),
        ("LocalLow/Studio/Jeu/Unity/0c6f9a3e/Analytics/values", b"v"),
        ("LocalLow/Studio/Jeu/save0.dat", b"s"),
        ("Roaming/Studio/Journal/carnet.log", b"c"),
        ("Roaming/Studio/Journal/crash.dmp", b"d"),
    ];
    let expected = [
        "<winAppData>/Studio/Journal/carnet.log",
        "<winLocalAppDataLow>/Studio/Jeu/save0.dat",
    ];
    let key = format!("steam:{UNITY}");
    let manifest = mini();
    let tmp = tempfile::tempdir().unwrap();

    let win = SteamTree::windows(&tmp.path().join("pc"));
    win.login_user(12_345, "Ana", true);
    win.game(UNITY, "Jeu", None);
    let dirs = win.windows_dirs();
    let app_data = dirs.roaming_app_data.parent().unwrap().to_path_buf();
    write_files(&app_data, &files);
    write_appinfo(&win, &appinfo(MAGIC_V29, &[(UNITY, Some(rules.clone()))]));
    let report = scan(&options(&win, Host::Windows(dirs), Some(&manifest)));
    assert_eq!(logical(&report, &key), expected);

    let deck = SteamTree::linux(&tmp.path().join("deck"));
    deck.login_user(12_345, "Ana", true);
    deck.game(UNITY, "Jeu", None);
    let in_prefix: Vec<(String, &[u8])> = files
        .iter()
        .map(|(rel, content)| (format!("{U}/AppData/{rel}"), *content))
        .collect();
    let in_prefix: Vec<(&str, &[u8])> = in_prefix.iter().map(|(p, c)| (p.as_str(), *c)).collect();
    deck.prefix(UNITY, &in_prefix);
    write_appinfo(&deck, &appinfo(MAGIC_V29, &[(UNITY, Some(rules))]));
    let report = scan(&options(&deck, Host::Linux(deck.linux_dirs()), Some(&manifest)));
    assert_eq!(logical(&report, &key), expected, "même classement sous Proton");
}

#[test]
fn saves_found_only_where_they_used_to_be_raise_a_warning() {
    let tmp = tempfile::tempdir().unwrap();
    let (win, dirs) = geo_windows(tmp.path());
    let manifest = mini();
    write_appinfo(&win, &appinfo(MAGIC_V29, &[(GEO, Some(geoplanetical()))]));
    let mut opts = options(&win, Host::Windows(dirs), Some(&manifest));
    opts.known.insert(
        geo_key(),
        vec![crate::detect::KnownLocation {
            pattern: "<winAppData>/Geoplanetical/saves/*.gsav".into(),
            source: crate::detect::KnownSource::SteamCloud,
            at_ms: 1,
        }],
    );
    opts.based.insert(geo_key());
    let report = scan(&opts);
    assert_eq!(logical(&report, "steam:940230").len(), 2);
    assert!(
        report
            .warnings
            .iter()
            .any(|w| matches!(w, ScanWarning::RulesChanged { game } if *game == geo_key())),
        "{:?}",
        report.warnings
    );

    write_appinfo(&win, b"pas un appinfo");
    let unread = scan(&opts);
    assert!(
        !unread
            .warnings
            .iter()
            .any(|w| matches!(w, ScanWarning::RulesChanged { .. })),
        "des règles illisibles n'ont pas « changé »"
    );
}

#[test]
fn saves_in_the_prefix_of_another_library_are_pointed_out() {
    let tmp = tempfile::tempdir().unwrap();
    let deck = SteamTree::linux(tmp.path());
    deck.login_user(12_345, "Ana", true);
    let sd = tmp.path().join("run/media/mmcblk0p1");
    deck.library(&sd);
    deck.game(GEO, "Geoplanetical", Some(&sd));
    deck.prefix_in(&sd, GEO, &[]);
    let old = deck.prefix(
        GEO,
        &[(
            "pfx/drive_c/users/steamuser/AppData/Roaming/Geoplanetical/saves/France.gsav",
            b"f",
        )],
    );
    write_appinfo(&deck, &appinfo(MAGIC_V29, &[(GEO, Some(geoplanetical_real()))]));
    let opts = options(&deck, Host::Linux(deck.linux_dirs()), None);
    let report = scan(&opts);
    let game = report.game(&geo_key()).unwrap();
    let old = real_path(&old).unwrap();
    assert!(game.files.is_empty(), "rien n'est pris dans l'autre prefix");
    assert_eq!(game.foreign_prefixes, std::slice::from_ref(&old));
    assert!(
        report
            .warnings
            .iter()
            .any(|w| matches!(w, ScanWarning::ForeignPrefix { path, .. } if *path == old))
    );

    deck.prefix_in(
        &sd,
        GEO,
        &[(
            "pfx/drive_c/users/steamuser/AppData/Roaming/Geoplanetical/saves/Ici.gsav",
            b"i",
        )],
    );
    let report = scan(&opts);
    let game = report.game(&geo_key()).unwrap();
    assert_eq!(game.files.len(), 1);
    assert!(game.foreign_prefixes.is_empty());
}

#[test]
fn a_fresh_install_with_steam_cloud_rules_counts_as_steam_cloud() {
    let tmp = tempfile::tempdir().unwrap();
    let deck = SteamTree::linux(tmp.path());
    deck.login_user(12_345, "Ana", true);
    deck.game(GEO, "Geoplanetical", None);
    let opts = options(&deck, Host::Linux(deck.linux_dirs()), None);
    write_appinfo(&deck, &appinfo(MAGIC_V29, &[(GEO, Some(ufs(&[], &[])))]));
    assert!(!scan(&opts).game(&geo_key()).unwrap().steam_cloud, "aucune règle");

    write_appinfo(&deck, &appinfo(MAGIC_V29, &[(GEO, Some(geoplanetical()))]));
    assert!(
        scan(&opts).game(&geo_key()).unwrap().steam_cloud,
        "règles ufs, pas encore de remotecache.vdf"
    );

    write_appinfo(&deck, b"pas un appinfo");
    let game = scan(&opts).game(&geo_key()).cloned().unwrap();
    assert!(!game.steam_cloud, "le doute n'étiquette rien");
    assert!(game.cloud.doubt, "ni save ni base : la récupération attend");
    let mut based = options(&deck, Host::Linux(deck.linux_dirs()), None);
    based.based = [geo_key()].into();
    let game = scan(&based).game(&geo_key()).cloned().unwrap();
    assert!(!game.steam_cloud && !game.cloud.doubt, "une base ici : aucun doute");

    write_appinfo(&deck, &appinfo(MAGIC_V29, &[(GEO, Some(geoplanetical()))]));
    deck.cloud_switches(12_345, true, &[(GEO, false)]);
    assert!(!scan(&opts).game(&geo_key()).unwrap().steam_cloud, "coupé pour ce jeu");
}

/// Geoplanetical sur le PC du porteur : Steam Cloud coupé pour le jeu, un second compte sans le jeu, des saves
/// et une base, pas de `remotecache.vdf`.
#[test]
fn only_the_accounts_that_own_the_game_and_a_game_with_saves_and_base_decide() {
    let tmp = tempfile::tempdir().unwrap();
    let (win, dirs) = geo_windows(tmp.path());
    write_appinfo(&win, &appinfo(MAGIC_V29, &[(GEO, Some(geoplanetical_real()))]));
    win.login_user(777, "Léo", false);
    win.cloud_switches(777, true, &[]);
    let opts = || options(&win, Host::Windows(dirs.clone()), None);
    assert!(
        !scan(&opts()).game(&geo_key()).unwrap().steam_cloud,
        "aucun compte n'a le jeu : seul le compte actif compte, et il l'a coupé"
    );

    std::fs::create_dir_all(win.root.join("userdata/777/940230")).unwrap();
    let game = scan(&opts()).game(&geo_key()).cloned().unwrap();
    assert!(game.steam_cloud, "Léo a le jeu et Steam Cloud actif");
    for reason in [
        "comptes : 777 ;",
        "remotecache.vdf : non",
        "réglage Steam Cloud : actif",
        "saves ici : oui",
    ] {
        assert!(game.cloud.reasons.contains(reason), "{}", game.cloud.reasons);
    }

    let mut based = opts();
    based.based = [geo_key()].into();
    let game = scan(&based).game(&geo_key()).cloned().unwrap();
    assert!(
        !game.steam_cloud,
        "saves et base sans remotecache.vdf : jamais Steam Cloud"
    );
    assert!(game.cloud.reasons.contains("base : oui"), "{}", game.cloud.reasons);
}

#[test]
fn an_unreadable_shared_config_keeps_the_previous_classification() {
    let tmp = tempfile::tempdir().unwrap();
    let state = crate::state::LocalState::open(&tmp.path().join("donnees")).unwrap();
    let (win, dirs) = geo_windows(&tmp.path().join("pc"));
    write_appinfo(&win, &appinfo(MAGIC_V29, &[(GEO, Some(geoplanetical_real()))]));
    std::fs::create_dir_all(win.root.join("userdata/12345/940230")).unwrap();
    let scan_now = || {
        super::super::scan_remembering(options(&win, Host::Windows(dirs.clone()), None), &state)
            .game(&geo_key())
            .cloned()
            .unwrap()
    };
    assert!(!scan_now().steam_cloud, "coupé pour ce jeu");

    let config = "userdata/12345/7/remote/sharedconfig.vdf";
    write_files(&win.root, &[(config, b"\"UserRoamingConfigStore\" {")]);
    let game = scan_now();
    assert!(!game.steam_cloud, "tronqué pendant que Steam l'écrit : rien ne bascule");
    assert!(
        game.cloud.reasons.contains("classement précédent gardé"),
        "{}",
        game.cloud.reasons
    );

    win.cloud_switches(12_345, true, &[]);
    assert!(scan_now().steam_cloud, "rallumé");
    write_files(&win.root, &[(config, b"\"UserRoamingConfigStore\" {")]);
    assert!(scan_now().steam_cloud);
}

#[test]
fn two_lists_of_games_in_a_row_read_the_file_once_each_time_it_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("appinfo.vdf");
    std::fs::write(&path, appinfo(MAGIC_V29, &[(10, None), (20, None)])).unwrap();
    let mut files = HashMap::new();
    let lists = [BTreeSet::from([10]), BTreeSet::from([20])];
    for list in &lists {
        cached(&mut files, &path, list, &mut false).unwrap();
    }
    assert_eq!(files[&path].wanted, BTreeSet::from([10, 20]));
    assert!(lists.iter().all(|list| files[&path].wanted.is_superset(list)));
}
