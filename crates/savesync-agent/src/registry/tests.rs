use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use savesync_core::registry::{
    REG_EXPAND_SZ, REG_MULTI_SZ, REG_QWORD, RegKey, RegValue, RegistryExport, RegistryKeyPath,
};

use super::wine::{self, Document, Edit, MergeError};
use super::*;
use crate::detect::manifest::{Constraint, FileRule};

/// Extrait réaliste : Wine écrit tout en ASCII (`\x…`), coupe les longues valeurs binaires et horodate chaque clé.
const USER_REG: &str = r#"WINE REGISTRY Version 2
;; All keys relative to \\User\\S-1-5-21-0-0-0-1000

#arch=win64

[Control Panel\\Desktop] 1764460000
#time=1dc612c46b3b9a0
"FontSmoothing"="2"

[Software\\Studio\\Unity Prefs] 1764460000
#time=1dc612c46b3b9a0
@="d\x00e9faut"
"Chemin"=str(2):"%APPDATA%\\Jeu"
"Donnees"=hex:00,01,02,03,04,05,06,07,08,09,0a,0b,0c,0d,0e,0f,10,11,12,13,14,15,\
  16,17,18,19,1a,1b,1c,1d,1e,1f
"Grand"=hex(b):07,00,00,00,00,00,00,00
"Joueur_h1234"=hex:41,6e,61,00
"Liste"=str(7):"a\0b\0"
"Pr\xe9nom"="Ana \"la\" C:\\Jeux \x00e9t\xe9 \x6771\x4eac"
"Score"=dword:0000002a

[Software\\Studio\\Unity Prefs\\Slots\\Slot 1] 1764460000
#time=1dc612c46b3b9a0
"Niveau"=dword:00000003

[Software\\Studio\\Unity Prefs 2] 1764460000
"Autre"="x"

[Software\\Wine\\DllOverrides] 1764460000
#time=1dc612c46b3b9a0
"d3d11"="native"
"#;

fn key(text: &str) -> RegistryKeyPath {
    RegistryKeyPath::parse(text).unwrap()
}

fn prefs() -> RegistryKeyPath {
    key("HKEY_CURRENT_USER/Software/Studio/Unity Prefs")
}

fn expected_prefs() -> RegistryExport {
    RegistryExport::new(
        prefs(),
        vec![
            RegKey {
                path: Vec::new(),
                values: vec![
                    RegValue::string("", "défaut"),
                    RegValue::text("Chemin", REG_EXPAND_SZ, "%APPDATA%\\Jeu"),
                    RegValue::binary("Donnees", &(0u8..32).collect::<Vec<_>>()),
                    RegValue {
                        name: "Grand".into(),
                        kind: REG_QWORD,
                        data: 7u64.to_le_bytes().to_vec(),
                    },
                    RegValue::binary("Joueur_h1234", b"Ana\0"),
                    RegValue::text("Liste", REG_MULTI_SZ, "a\0b\0"),
                    RegValue::string("Prénom", "Ana \"la\" C:\\Jeux été 東京"),
                    RegValue::dword("Score", 42),
                ],
            },
            RegKey {
                path: vec!["Slots".into(), "Slot 1".into()],
                values: vec![RegValue::dword("Niveau", 3)],
            },
        ],
    )
    .unwrap()
}

fn export_of(document: &Document, key: &RegistryKeyPath) -> Option<RegistryExport> {
    document.export(key).map(|raw| build_export(key, raw).export)
}

fn prefix(root: &Path, content: &str) -> PathBuf {
    let compat = root.join("compatdata/6");
    fs::create_dir_all(compat.join("pfx")).unwrap();
    fs::write(wine::user_reg(&compat), content).unwrap();
    compat
}

#[test]
fn reads_a_realistic_user_reg() {
    let document = Document::parse(USER_REG.as_bytes()).unwrap();
    assert_eq!(
        document.to_bytes(),
        USER_REG.as_bytes(),
        "relu puis réécrit à l'identique"
    );
    let export = export_of(&document, &prefs()).unwrap();
    assert_eq!(export, expected_prefs());
    let names: Vec<String> = export.keys().iter().map(|k| k.path.join("\\")).collect();
    assert_eq!(names, ["", "Slots", "Slots\\Slot 1"], "clé intermédiaire ajoutée");
    assert!(export_of(&document, &key("HKEY_CURRENT_USER/Software/Absent/Jeu")).is_none());
    let other = export_of(&document, &key("HKEY_CURRENT_USER/Software/Studio/Unity Prefs 2")).unwrap();
    assert_eq!(other.value_count(), 1);
    let case = export_of(&document, &key("HKEY_CURRENT_USER/software/STUDIO/unity prefs")).unwrap();
    assert_eq!(case.keys().len(), 3, "le registre ignore la casse");

    assert!(Document::parse(b"usr").is_none(), "pas un registre de Wine");
    assert!(Document::parse(b"").is_none());
}

#[test]
fn canonical_export_is_the_same_on_windows_and_in_wine() {
    let memory = MemoryRegistry::default();
    memory.set(
        "Software\\Studio\\Unity Prefs",
        expected_prefs().keys()[0].values.clone(),
    );
    memory.set(
        "Software\\Studio\\Unity Prefs\\Slots\\Slot 1",
        vec![RegValue::dword("Niveau", 3)],
    );
    let access = RegistryAccess::with_windows(Arc::new(memory));
    let windows = Source::Windows(access.windows()).export(&prefs()).unwrap().unwrap();
    let wine = export_of(&Document::parse(USER_REG.as_bytes()).unwrap(), &prefs()).unwrap();
    assert_eq!(windows.export.to_bytes(), wine.to_bytes());
    assert!(windows.skipped.is_empty());
}

#[test]
fn merge_replaces_only_the_key_and_keeps_a_copy() {
    let tmp = tempfile::tempdir().unwrap();
    let compat = prefix(tmp.path(), USER_REG);
    let before = export_of(&Document::parse(USER_REG.as_bytes()).unwrap(), &prefs()).unwrap();
    let wanted = RegistryExport::new(
        prefs(),
        vec![RegKey {
            path: vec!["Nouvelle".into()],
            values: vec![RegValue::string("Clé", "valeur [x] \\ \"y\"")],
        }],
    )
    .unwrap();
    let copy = tmp.path().join("copie-user.reg");
    wine::merge(
        &compat,
        &[Edit {
            key: &prefs(),
            expected: Some(before.sha256()),
            export: Some(&wanted),
        }],
        Some(&copy),
    )
    .unwrap();
    assert_eq!(fs::read(&copy).unwrap(), USER_REG.as_bytes());
    let written = fs::read_to_string(wine::user_reg(&compat)).unwrap();
    assert!(written.is_ascii(), "{written}");
    let document = Document::parse(written.as_bytes()).unwrap();
    assert_eq!(export_of(&document, &prefs()).unwrap(), wanted);
    for kept in [
        "[Control Panel\\\\Desktop] 1764460000\n#time=1dc612c46b3b9a0\n\"FontSmoothing\"=\"2\"\n\n",
        "[Software\\\\Studio\\\\Unity Prefs 2] 1764460000\n\"Autre\"=\"x\"\n\n",
        "[Software\\\\Wine\\\\DllOverrides] 1764460000\n#time=1dc612c46b3b9a0\n\"d3d11\"=\"native\"\n",
    ] {
        assert!(written.contains(kept), "bloc gardé tel quel : {kept}");
    }
    assert!(
        !written.contains("Slot 1"),
        "les sous-clés absentes de la version sont retirées"
    );
    assert!(written.starts_with("WINE REGISTRY Version 2\n"));

    let stale = wine::merge(
        &compat,
        &[Edit {
            key: &prefs(),
            expected: Some(before.sha256()),
            export: None,
        }],
        None,
    );
    assert!(
        matches!(stale, Err(MergeError::Changed(_))),
        "état différent de l'aperçu"
    );
    assert_eq!(fs::read_to_string(wine::user_reg(&compat)).unwrap(), written);

    wine::merge(
        &compat,
        &[Edit {
            key: &prefs(),
            expected: Some(wanted.sha256()),
            export: None,
        }],
        None,
    )
    .unwrap();
    let removed = Document::parse(&fs::read(wine::user_reg(&compat)).unwrap()).unwrap();
    assert!(export_of(&removed, &prefs()).is_none());
    assert!(export_of(&removed, &key("HKEY_CURRENT_USER/Software/Studio/Unity Prefs 2")).is_some());
}

#[test]
fn a_plain_wine_prefix_keeps_user_reg_at_its_root() {
    let tmp = tempfile::tempdir().unwrap();
    let heroic = tmp.path().join("Prefixes/default/Jeu");
    fs::create_dir_all(heroic.join("drive_c")).unwrap();
    fs::write(heroic.join("user.reg"), USER_REG).unwrap();
    assert_eq!(wine::user_reg(&heroic), heroic.join("user.reg"));
    assert!(!wine::prefix_busy(&heroic));

    let before = export_of(&Document::parse(USER_REG.as_bytes()).unwrap(), &prefs()).unwrap();
    let removed = wine::merge(
        &heroic,
        &[Edit {
            key: &prefs(),
            expected: Some(before.sha256()),
            export: None,
        }],
        None,
    );
    assert!(removed.is_ok(), "{removed:?}");
    let written = Document::parse(&fs::read(heroic.join("user.reg")).unwrap()).unwrap();
    assert!(export_of(&written, &prefs()).is_none());
    assert!(
        !heroic.join(wine::LOCK_FILE).exists(),
        "rien n'est créé dans un prefix Wine"
    );
    assert!(!heroic.join("pfx").exists());
}

#[test]
fn merge_waits_while_proton_holds_the_prefix() {
    let tmp = tempfile::tempdir().unwrap();
    let compat = prefix(tmp.path(), USER_REG);
    let proton = fs::File::create(compat.join(wine::LOCK_FILE)).unwrap();
    proton.lock().unwrap();
    assert!(wine::prefix_busy(&compat));
    let busy = wine::merge(
        &compat,
        &[Edit {
            key: &prefs(),
            expected: None,
            export: None,
        }],
        None,
    );
    assert!(matches!(busy, Err(MergeError::InUse)));
    assert_eq!(fs::read_to_string(wine::user_reg(&compat)).unwrap(), USER_REG);
    drop(proton);
    // Un processus lancé en parallèle par un autre test garde le verrou jusqu'à son `exec`.
    let released = std::time::Instant::now();
    while wine::prefix_busy(&compat) && released.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!wine::prefix_busy(&compat));

    fs::write(wine::user_reg(&compat), "usr").unwrap();
    let unreadable = wine::merge(
        &compat,
        &[Edit {
            key: &prefs(),
            expected: None,
            export: None,
        }],
        None,
    );
    assert!(matches!(unreadable, Err(MergeError::Unreadable)));
}

#[cfg(target_os = "linux")]
#[test]
fn a_wine_process_on_the_prefix_is_seen() {
    let tmp = tempfile::tempdir().unwrap();
    let compat = prefix(tmp.path(), USER_REG);
    let other = prefix(&tmp.path().join("autre"), USER_REG);
    let mut child = std::process::Command::new("sleep")
        .arg("30")
        .env("WINEPREFIX", format!("{}/", compat.join("pfx").display()))
        .spawn()
        .unwrap();
    let started = std::time::Instant::now();
    while !wine::wine_running(&compat) && started.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let seen = wine::wine_running(&compat);
    let elsewhere = wine::wine_running(&other);
    child.kill().unwrap();
    child.wait().unwrap();
    assert!(seen, "processus Wine sur ce prefix");
    assert!(!elsewhere, "un autre prefix n'est pas concerné");
    assert!(!wine::wine_running(&compat));
}

#[test]
fn wine_escapes_round_trip() {
    let tricky = [
        "",
        "a\"b\\c",
        "é😀東京",
        "\u{1}\u{7}\u{1b}\n\t\r",
        "x\u{0}7 et \u{0}8",
        "\u{e9}ab \u{e9}g",
        "[crochets] et ]",
        "\u{7f}\u{80}\u{ffff}",
    ];
    for text in tricky {
        let export = RegistryExport::new(
            prefs(),
            vec![RegKey {
                path: vec![format!(
                    "Clé {}",
                    text.replace(
                        [
                            '\\', '\n', '\t', '\r', '\u{0}', '\u{1}', '\u{7}', '\u{1b}', '\u{7f}', '\u{80}'
                        ],
                        "_"
                    )
                )],
                values: vec![
                    RegValue::string(&text.replace(|c: char| c.is_control(), "_"), text),
                    RegValue::text("multi", REG_MULTI_SZ, &format!("{text}\0")),
                ],
            }],
        )
        .unwrap();
        let mut document = Document::parse(b"WINE REGISTRY Version 2\n").unwrap();
        document.replace(&prefs(), Some(&export), SystemTime::now());
        let bytes = document.to_bytes();
        assert!(bytes.is_ascii());
        let again = Document::parse(&bytes).unwrap();
        assert_eq!(export_of(&again, &prefs()).unwrap(), export, "{text:?}");
    }
}

/// Une version venue d'un appareil compromis : rien ne doit ouvrir un autre bloc de `user.reg`.
#[test]
fn hostile_names_and_data_stay_inside_the_key() {
    let run = "\n[Software\\Microsoft\\Windows\\CurrentVersion\\Run] 0\n\"x\"=\"calc.exe\"\n";
    for bad in ["a\n[b", "a\\b", "a\u{0}b", "..", " "] {
        let refused = RegistryExport::new(
            prefs(),
            vec![RegKey {
                path: vec![bad.into()],
                values: Vec::new(),
            }],
        );
        assert!(refused.is_err(), "{bad:?}");
    }
    let export = RegistryExport::new(
        prefs(),
        vec![RegKey {
            path: vec!["a] 0".into(), "[Software".into()],
            values: vec![
                RegValue::string("\"]=\"", run),
                RegValue::text("multi", REG_MULTI_SZ, run),
                RegValue::binary("bin", run.as_bytes()),
                RegValue {
                    name: "fin".into(),
                    kind: 1,
                    data: run.encode_utf16().flat_map(u16::to_le_bytes).collect(),
                },
            ],
        }],
    )
    .unwrap();
    let mut document = Document::parse(USER_REG.as_bytes()).unwrap();
    document.replace(&prefs(), Some(&export), SystemTime::now());
    let text = String::from_utf8(document.to_bytes()).unwrap();
    let keys: Vec<&str> = text
        .lines()
        .map(str::trim_start)
        .filter(|line| line.starts_with('['))
        .collect();
    assert_eq!(keys.len(), 6, "{text}");
    for line in &keys {
        assert!(
            ["[Control Panel", r"[Software\\Studio\\Unity Prefs", r"[Software\\Wine"]
                .iter()
                .any(|start| line.starts_with(start)),
            "{line}"
        );
    }
    let again = Document::parse(text.as_bytes()).unwrap();
    assert_eq!(export_of(&again, &prefs()).unwrap(), export);
    let run = key("HKEY_CURRENT_USER/Software/Studio/Unity Prefs/a] 0/[Software");
    assert!(export_of(&again, &run).is_some(), "le nom reste un seul composant");
}

/// `user.reg` abîmé ou écrit par autre chose que Wine : jamais de panique, à la lecture comme à la fusion.
#[test]
fn random_user_reg_never_panics() {
    let mut seed: u64 = 0x0bad_5eed_0000_0001;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let alphabet = b"[]\\\"=@#:,x0123456789abcdefhstrword() \n\r\t\xc3\xa9";
    let export = expected_prefs();
    for round in 0..400 {
        let mut bytes = b"WINE REGISTRY Version 2\n[Software\\\\Studio\\\\Unity Prefs] 1\n".to_vec();
        let len = (next() % 400) as usize;
        bytes.extend((0..len).map(|_| {
            let r = next();
            if round % 2 == 0 {
                alphabet[(r % alphabet.len() as u64) as usize]
            } else {
                r as u8
            }
        }));
        let Some(mut document) = Document::parse(&bytes) else {
            continue;
        };
        let _ = document.export(&prefs());
        let _ = document.export_hash(&prefs());
        document.replace(&prefs(), Some(&export), SystemTime::now());
        let merged = Document::parse(&document.to_bytes()).unwrap();
        assert_eq!(export_of(&merged, &prefs()).as_ref(), Some(&export), "{bytes:?}");
    }
}

#[test]
fn what_the_export_cannot_hold_is_never_deleted() {
    let user_reg = format!(
        "{}\n[Software\\\\Studio\\\\Unity Prefs\\\\Bizarre\\001] 1764460000\n\"x\"=dword:00000001\n\n\
         [Software\\\\Studio\\\\Unity Prefs] 1764460000\n\"ligne\\nnouvelle\"=dword:00000002\n",
        "WINE REGISTRY Version 2"
    );
    let mut document = Document::parse(user_reg.as_bytes()).unwrap();
    let exported = build_export(&prefs(), document.export(&prefs()).unwrap());
    assert_eq!(exported.skipped.len(), 2, "{:?}", exported.skipped);
    let wanted = RegistryExport::new(
        prefs(),
        vec![RegKey {
            path: Vec::new(),
            values: vec![RegValue::dword("Score", 5)],
        }],
    )
    .unwrap();
    document.replace(&prefs(), Some(&wanted), SystemTime::now());
    let again = Document::parse(&document.to_bytes()).unwrap();
    assert_eq!(export_of(&again, &prefs()).unwrap(), wanted);
    let raw = again.export(&prefs()).unwrap();
    assert!(raw.iter().any(|k| k.values.iter().any(|v| v.name == "ligne\nnouvelle")));
    assert!(raw.iter().any(|k| k.path == ["Bizarre\u{1}"]), "{raw:?}");

    document.replace(&prefs(), None, SystemTime::now());
    let raw = Document::parse(&document.to_bytes()).unwrap().export(&prefs()).unwrap();
    assert_eq!(raw.len(), 2, "même une suppression les garde : {raw:?}");
    assert!(raw.iter().all(|k| k.values.len() == 1));
}

#[test]
fn long_binary_values_are_wrapped_like_wine() {
    let data: Vec<u8> = (0..=255).collect();
    let export = RegistryExport::new(
        prefs(),
        vec![RegKey {
            path: Vec::new(),
            values: vec![RegValue::binary("Gros", &data)],
        }],
    )
    .unwrap();
    let mut document = Document::parse(b"WINE REGISTRY Version 2\n").unwrap();
    document.replace(&prefs(), Some(&export), SystemTime::now());
    let text = String::from_utf8(document.to_bytes()).unwrap();
    assert!(text.lines().all(|line| line.len() <= 80), "{text}");
    assert!(text.contains(",\\\n  "));
    assert_eq!(
        export_of(&Document::parse(text.as_bytes()).unwrap(), &prefs()).unwrap(),
        export
    );
}

#[test]
fn unrepresentable_names_are_skipped_and_reported() {
    let raw = vec![
        RegKey {
            path: Vec::new(),
            values: vec![
                RegValue::dword("ok", 1),
                RegValue::dword("a\nb", 2),
                RegValue::dword("OK", 3),
            ],
        },
        RegKey {
            path: vec!["mauvais\u{1}nom".into(), "sous".into()],
            values: vec![RegValue::dword("x", 1)],
        },
    ];
    let exported = build_export(&prefs(), raw);
    assert_eq!(exported.export.value_count(), 1);
    assert_eq!(exported.export.keys().len(), 1);
    assert_eq!(exported.skipped.len(), 3, "{:?}", exported.skipped);
}

fn rule(path: &str, tags: &[&str], store: Option<&str>) -> FileRule {
    FileRule {
        path: path.into(),
        tags: tags.iter().map(|t| (*t).to_owned()).collect(),
        when: store
            .map(|store| {
                vec![Constraint {
                    os: None,
                    store: Some(store.into()),
                }]
            })
            .unwrap_or_default(),
    }
}

#[test]
fn manifest_keys_are_filtered_and_deduplicated() {
    let game = ManifestGame {
        title: "Jeu".into(),
        files: Vec::new(),
        install_dirs: Vec::new(),
        steam_ids: vec![6],
        gog_ids: Vec::new(),
        lutris_id: None,
        aliases: Vec::new(),
        steam_cloud: false,
        has_registry: true,
        launch_exes: Vec::new(),
        registry: vec![
            rule("HKEY_CURRENT_USER/Software/Studio/Jeu/Profils", &["save"], None),
            rule("HKEY_CURRENT_USER/Software/Studio/Jeu", &["save"], None),
            rule("HKEY_CURRENT_USER/Software/studio/jeu/Options", &["config"], None),
            rule("HKEY_CURRENT_USER/Software/Studio/Jeu GOG", &["save"], Some("gog")),
            rule("HKEY_CURRENT_USER/Software/Autre", &["save"], Some("steam")),
        ],
    };
    let found = manifest_keys(&[&game], Some("steam"), false);
    let names: Vec<String> = found.keys.iter().map(ToString::to_string).collect();
    assert_eq!(
        names,
        [
            "HKEY_CURRENT_USER\\Software\\Studio\\Jeu",
            "HKEY_CURRENT_USER\\Software\\Autre"
        ]
    );
    assert!(!found.refused);

    let mut risky = game.clone();
    risky.registry = vec![
        rule("HKEY_LOCAL_MACHINE/Software/Studio/Jeu", &["save"], None),
        rule(
            "HKEY_CURRENT_USER/Software/Microsoft/Windows/CurrentVersion/Run",
            &["save"],
            None,
        ),
        rule("HKEY_CURRENT_USER/Software/Studio/<storeUserId>", &["save"], None),
    ];
    let refused = manifest_keys(&[&risky], Some("steam"), false);
    assert!(refused.keys.is_empty());
    assert!(refused.refused);
}

#[test]
fn preview_text_names_the_key() {
    let path = prefs().logical_path().clone();
    assert_eq!(
        describe(&path).unwrap(),
        "Registre Windows : HKEY_CURRENT_USER\\Software\\Studio\\Unity Prefs"
    );
    let denied =
        LogicalPath::parse("<winRegistry>/HKEY_CURRENT_USER/Software/Microsoft/Windows/CurrentVersion/Run.reg")
            .unwrap();
    assert_eq!(
        describe(&denied).unwrap(),
        "Registre Windows : HKEY_CURRENT_USER\\Software\\Microsoft\\Windows\\CurrentVersion\\Run"
    );
    assert!(describe(&LogicalPath::parse("<home>/x.reg").unwrap()).is_none());
}

#[test]
fn mirror_names_are_safe_and_stable() {
    let dir = Path::new("/cache");
    let odd = key("HKEY_CURRENT_USER/Software/Studio/Jeu: édition « spéciale » ?");
    let name = mirror_file(dir, &odd);
    let file = name.file_name().unwrap().to_str().unwrap();
    assert!(file.chars().all(|c| c.is_ascii_alphanumeric() || c == '.'), "{file}");
    assert_eq!(
        mirror_file(dir, &key("HKEY_CURRENT_USER/software/STUDIO/jeu")),
        mirror_file(dir, &key("HKEY_CURRENT_USER/Software/Studio/Jeu")),
        "même clé quelle que soit la casse"
    );
}

#[test]
fn memory_registry_behaves_like_a_key_tree() {
    let memory = MemoryRegistry::default();
    memory.set("Software\\Studio\\Jeu\\Sous", vec![RegValue::dword("a", 1)]);
    let read = memory
        .read(&key("HKEY_CURRENT_USER/Software/studio/jeu"))
        .unwrap()
        .unwrap();
    assert_eq!(read.len(), 2);
    memory
        .write(&key("HKEY_CURRENT_USER/Software/Studio/Jeu"), None)
        .unwrap();
    assert!(
        memory
            .read(&key("HKEY_CURRENT_USER/Software/Studio/Jeu"))
            .unwrap()
            .is_none()
    );
    assert!(memory.get("Software\\Studio").is_some(), "le parent reste");
}

#[cfg(windows)]
#[test]
fn the_windows_registry_round_trips() {
    let access = RegistryAccess::system();
    let registry = access.windows();
    let id = uuid::Uuid::new_v4().simple().to_string();
    let key = key(&format!("HKEY_CURRENT_USER/Software/SaveSync Tests/{id}"));
    assert!(registry.read(&key).unwrap().is_none());
    let read = |key: &RegistryKeyPath| registry.read(key).unwrap().map(|raw| build_export(key, raw).export);

    let first = RegistryExport::new(key.clone(), expected_prefs().keys().to_vec()).unwrap();
    registry.write(&key, Some(&first)).unwrap();
    assert_eq!(read(&key).unwrap().to_bytes(), first.to_bytes());

    let mut root = first.keys()[0].values.clone();
    root.retain(|v| v.name != "Grand");
    for value in &mut root {
        if value.name == "Score" {
            value.name = "SCORE".into();
        }
    }
    let second = RegistryExport::new(
        key.clone(),
        vec![
            RegKey {
                path: Vec::new(),
                values: root,
            },
            RegKey {
                path: vec!["SLOTS".into()],
                values: vec![RegValue::string("Nouveau", "oui")],
            },
        ],
    )
    .unwrap();
    registry.write(&key, Some(&second)).unwrap();
    assert_eq!(
        read(&key).unwrap().to_bytes(),
        second.to_bytes(),
        "valeurs et sous-clés en trop retirées, casse de la version reprise"
    );

    registry.write(&key, None).unwrap();
    assert!(read(&key).is_none());
    let parent = key.components()[..key.components().len() - 1].join("\\");
    let _ = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER).delete_subkey(parent);
}
