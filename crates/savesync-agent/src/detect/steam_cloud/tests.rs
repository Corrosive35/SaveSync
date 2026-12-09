use savesync_core::GameKey;

use super::*;
use crate::detect::fixtures::{SteamTree, write_files};
use crate::detect::host::real_path;
use crate::detect::manifest::tests::mini;
use crate::detect::paths::PROTON_USER_DIR;
use crate::detect::vdf;
use crate::detect::{EnvKind, Host, Manifest, ScanOptions, ScanReport, scan};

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
    let cloud = CloudRules::load(&installs[0], [1_000], &mut errors);
    let paths: Vec<(String, String)> = cloud.0[&1_000]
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
    let cloud = CloudRules::load(&installs[0], [appid], &mut errors);
    let game = cloud.0.get(&appid)?;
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
    assert_eq!(read_ufs(&path, &wanted).unwrap().keys().collect::<Vec<_>>(), [&GEO]);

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
    assert!(read_ufs(&path, &wanted).unwrap().is_empty());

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
