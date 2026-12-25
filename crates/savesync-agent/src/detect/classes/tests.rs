use super::*;
use crate::detect::manifest::Constraint;

fn rule(path: &str, tags: &[&str]) -> FileRule {
    FileRule {
        path: path.into(),
        tags: tags.iter().map(|t| (*t).to_owned()).collect(),
        when: Vec::new(),
    }
}

fn windows_only(path: &str) -> FileRule {
    FileRule {
        when: vec![Constraint {
            os: Some("windows".into()),
            store: None,
        }],
        ..rule(path, &["save"])
    }
}

fn classes(rules: &[FileRule]) -> FileClasses {
    FileClasses::from_rules(rules, Some("Jeu"), None)
}

fn path(text: &str) -> LogicalPath {
    LogicalPath::parse(text).unwrap()
}

fn check(classes: &FileClasses, cases: &[(&str, FileClass)]) {
    for (text, expected) in cases {
        assert_eq!(classes.class(&path(text)), *expected, "{text}");
    }
}

#[test]
fn unreal_folder_rule() {
    let unreal = classes(&[rule("<winLocalAppData>/Jeu/Saved", &[])]);
    check(
        &unreal,
        &[
            ("<winLocalAppData>/Jeu/Saved/Logs/Jeu.log", FileClass::Junk),
            (
                "<winLocalAppData>/Jeu/Saved/Logs/Jeu-backup-2026.12.20.txt",
                FileClass::Junk,
            ),
            (
                "<winLocalAppData>/Jeu/Saved/Crashes/UECC-Windows-1/CrashContext.runtime-xml",
                FileClass::Junk,
            ),
            (
                "<winLocalAppData>/Jeu/Saved/Config/Windows/GameUserSettings.ini",
                FileClass::DeviceLocal,
            ),
            (
                "<winLocalAppData>/Jeu/Saved/Config/Windows/Engine.ini",
                FileClass::DeviceLocal,
            ),
            (
                "<winLocalAppData>/Jeu/Saved/Config/Windows/Scalability.ini",
                FileClass::DeviceLocal,
            ),
            ("<winLocalAppData>/Jeu/Saved/Config/Windows/Input.ini", FileClass::Save),
            ("<winLocalAppData>/Jeu/Saved/SaveGames/0.sav", FileClass::Save),
            ("<winLocalAppData>/Jeu/Saved/webcache_4430/Cookies", FileClass::Junk),
            (
                "<winLocalAppData>/Jeu/Saved/ShaderCache/D3D12.ushaderprecache",
                FileClass::Junk,
            ),
        ],
    );
}

#[test]
fn unity_under_a_recursive_steam_cloud_rule() {
    let unity = classes(&[rule("<winLocalAppDataLow>/Studio/Jeu/**/*", &["save"])]);
    check(
        &unity,
        &[
            ("<winLocalAppDataLow>/Studio/Jeu/Player.log", FileClass::Junk),
            ("<winLocalAppDataLow>/Studio/Jeu/Player-prev.log", FileClass::Junk),
            ("<winLocalAppDataLow>/Studio/Jeu/output_log.txt", FileClass::Junk),
            (
                "<winLocalAppDataLow>/Studio/Jeu/Unity/0c6f9a3e-2b1d-4c1e-9f0a-3d4e5f6a7b8c/Analytics/values",
                FileClass::Junk,
            ),
            ("<winLocalAppDataLow>/Studio/Jeu/save0.dat", FileClass::Save),
            ("<winLocalAppDataLow>/Studio/Jeu/Unity/save1.dat", FileClass::Save),
        ],
    );
}

#[test]
fn a_rule_naming_the_file_protects_it() {
    let protected = classes(&[
        rule("<base>/settings.ini", &["save"]),
        rule("<base>/logs/*.log", &[]),
        rule("<winAppData>/Geoplanetical/saves/*.gsav", &["save"]),
        rule("<home>/.config/Jeu/Engine.ini", &["save"]),
    ]);
    check(
        &protected,
        &[
            ("<base>/settings.ini", FileClass::Save),
            ("<base>/logs/journal_de_bord.log", FileClass::Save),
            ("<base>/logs/notes.txt", FileClass::Save),
            ("<base>/logs/old/notes.txt", FileClass::Save),
            ("<base>/logs/crashes/notes.txt", FileClass::Junk),
            ("<winAppData>/Geoplanetical/saves/monde.gsav", FileClass::Save),
            ("<home>/.config/Jeu/Engine.ini", FileClass::Save),
        ],
    );
    let config_only = classes(&[rule("<base>/settings.ini", &["config"])]);
    assert_eq!(config_only.class(&path("<base>/output_log.txt")), FileClass::Junk);
}

#[test]
fn bare_wildcards_never_protect() {
    let wide = classes(&[rule("<base>/Saves/*", &["save"]), rule("<base>/Other/**", &["save"])]);
    check(
        &wide,
        &[
            ("<base>/Saves/Player.log", FileClass::Junk),
            ("<base>/Other/a/crash.dmp", FileClass::Junk),
        ],
    );
}

#[test]
fn a_rule_whose_own_folder_is_named_like_junk_keeps_its_files() {
    let cache = classes(&[rule("<winAppData>/Jeu/Cache", &[])]);
    check(
        &cache,
        &[
            ("<winAppData>/Jeu/Cache/profile.dat", FileClass::Save),
            ("<winAppData>/Jeu/Cache/logs/x.txt", FileClass::Junk),
        ],
    );
    let temp = classes(&[rule("<home>/.local/share/Jeu/tmp/*.sav", &[])]);
    assert_eq!(temp.class(&path("<home>/.local/share/Jeu/tmp/1.sav")), FileClass::Save);
}

#[test]
fn every_junk_and_device_local_entry_on_a_real_path() {
    let none = FileClasses::default();
    check(
        &none,
        &[
            (
                "<winDocuments>/Paradox Interactive/Stellaris/logs/error.txt",
                FileClass::Junk,
            ),
            ("<winAppData>/Jeu/log/2026-12-20.txt", FileClass::Junk),
            (
                "<winDocuments>/Paradox Interactive/Stellaris/crashes/stellaris_1/meta.yml",
                FileClass::Junk,
            ),
            ("<winLocalAppData>/Jeu/CrashDumps/Jeu.exe.1234.dmp", FileClass::Junk),
            ("<winLocalAppData>/Jeu/CrashReports/report.txt", FileClass::Junk),
            ("<winAppData>/Jeu/Crash Reports/pending/a.json", FileClass::Junk),
            ("<winLocalAppData>/Jeu/Crashpad/settings.dat", FileClass::Junk),
            ("<winLocalAppData>/Jeu/minidumps/a.mdmp", FileClass::Junk),
            ("<winLocalAppData>/Jeu/dumps/a.bin", FileClass::Junk),
            ("<winLocalAppData>/Jeu/Temp/upload.bin", FileClass::Junk),
            ("<home>/.local/share/Jeu/tmp/a.bin", FileClass::Junk),
            ("<winAppData>/Jeu/cache/assets.bin", FileClass::Junk),
            ("<winLocalAppData>/Jeu/webcache/Cookies", FileClass::Junk),
            ("<winLocalAppData>/Jeu/ShaderCache/a.bin", FileClass::Junk),
            ("<winLocalAppData>/Jeu/DXCache/a.bin", FileClass::Junk),
            ("<winLocalAppData>/Jeu/GLCache/a.bin", FileClass::Junk),
            ("<winLocalAppData>/Jeu/PipelineCache_vk/a.bin", FileClass::Junk),
            ("<winAppData>/Jeu/game.log.1", FileClass::Junk),
            ("<winAppData>/Jeu/output_log_2026.txt", FileClass::Junk),
            ("<winAppData>/Jeu/crash.dmp", FileClass::Junk),
            ("<winAppData>/Jeu/crash.mdmp", FileClass::Junk),
            ("<winAppData>/Jeu/save.tmp", FileClass::Junk),
            ("<winAppData>/Jeu/trace.etl", FileClass::Junk),
            ("<winAppData>/Jeu/patch.crdownload", FileClass::Junk),
            ("<winDocuments>/My Games/Jeu/desktop.ini", FileClass::Junk),
            ("<winDocuments>/My Games/Jeu/Thumbs.db", FileClass::Junk),
            ("<home>/Library/Jeu/.DS_Store", FileClass::Junk),
            ("<base>/steam_autocloud.vdf", FileClass::Junk),
            ("<base>/remotecache.vdf", FileClass::Junk),
            (
                "<winDocuments>/My Games/Jeu/GraphicsSettings.ini",
                FileClass::DeviceLocal,
            ),
            ("<winAppData>/Jeu/graphics_options.cfg", FileClass::DeviceLocal),
            ("<winAppData>/Jeu/graphics.json", FileClass::DeviceLocal),
            ("<winDocuments>/My Games/Jeu/Display.ini", FileClass::DeviceLocal),
            ("<winDocuments>/My Games/Jeu/video.ini", FileClass::DeviceLocal),
            ("<winAppData>/Jeu/settings_graphics.xml", FileClass::DeviceLocal),
            ("<winAppData>/Jeu/gpu_info.json", FileClass::DeviceLocal),
            ("<winAppData>/Jeu/last_gpu.txt", FileClass::DeviceLocal),
            ("<winAppData>/Jeu/HardwareInfo.xml", FileClass::DeviceLocal),
            ("<winAppData>/Jeu/SystemInfo.txt", FileClass::DeviceLocal),
            ("<winAppData>/Jeu/SaveCache/slot1.sav", FileClass::Save),
            ("<winAppData>/Jeu/screenshots/slot1.png", FileClass::Save),
            ("<winRegistry>/HKEY_CURRENT_USER/Software/Jeu/logs", FileClass::Save),
        ],
    );
}

#[test]
fn an_absolute_path_is_only_judged_by_its_name() {
    let none = FileClasses::default();
    check(
        &none,
        &[
            ("<root>/tmp/.tmpA1/Steam/userdata/1/2/remote/save.dat", FileClass::Save),
            (
                "<root>/tmp/.tmpA1/Steam/userdata/1/2/remote/steam_autocloud.vdf",
                FileClass::Junk,
            ),
        ],
    );
}

#[test]
fn windows_and_proton_class_the_same_way() {
    let rules = [
        windows_only("<winAppData>/Jeu/*.log"),
        rule("<winAppData>/Jeu", &["save"]),
    ];
    let windows = classes(&rules);
    let proton = classes(&rules[..]);
    let log = path("<winAppData>/Jeu/journal.log");
    assert_eq!(windows.class(&log), FileClass::Save);
    assert_eq!(proton.class(&log), windows.class(&log));
    assert!(
        !windows.removable(&log),
        "un journal n'est jamais retiré, même protégé ici"
    );
    assert!(windows.removable(&path("<winAppData>/Jeu/slot1.sav")));
    assert!(!windows.removable(&path("<winAppData>/Jeu/GameUserSettings.ini")));
}

#[test]
fn pruning_spares_what_a_rule_could_protect() {
    let rules = classes(&[rule("<base>/logs/*.log", &["save"]), rule("<winAppData>/Jeu", &[])]);
    assert!(!rules.prunable("logs", true));
    assert!(!rules.prunable("journal.log", false));
    assert!(rules.prunable("crashes", true));
    assert!(rules.prunable("crash.dmp", false));
    assert!(!rules.prunable("slot1.sav", false));
}

#[test]
fn comparisons_only_see_saves() {
    let unreal = classes(&[rule("<winLocalAppData>/Jeu/Saved", &[])]);
    let entry = |text: &str, content: &[u8]| Entry {
        path: path(text),
        sha256: Sha256::digest(content),
        size: content.len() as u64,
        mtime_ms: savesync_core::UnixMillis(1),
    };
    let save = entry("<winLocalAppData>/Jeu/Saved/SaveGames/0.sav", b"partie");
    let log = entry("<winLocalAppData>/Jeu/Saved/Logs/Jeu.log", b"journal");
    let settings = entry(
        "<winLocalAppData>/Jeu/Saved/Config/Windows/GameUserSettings.ini",
        b"1080p",
    );
    let other_settings = entry("<winLocalAppData>/Jeu/Saved/Config/Windows/GameUserSettings.ini", b"4k");
    let base = [save.clone(), log, settings.clone()];
    assert!(
        unreal.same_except_junk(&base, &[save.clone(), settings.clone()]),
        "version de beta.4 avec journal"
    );
    assert!(!unreal.same_except_junk(&base, &[save.clone(), other_settings.clone()]));
    assert!(unreal.same_saves(&base, std::slice::from_ref(&save)));
    assert!(unreal.same_saves(&base, &[save.clone(), other_settings.clone()]));
    assert!(unreal.device_local_news(&[save.clone(), other_settings], &base));
    assert!(
        !unreal.device_local_news(std::slice::from_ref(&save), &base),
        "un réglage retiré ne part pas"
    );
    assert!(!unreal.device_local_news(&[save, settings], &base));
}

#[test]
fn a_folder_chosen_by_hand_keeps_every_file() {
    let classes = FileClasses::everything();
    for text in [
        "<base>/cache/slot1.sav",
        "<base>/Temp/slot1.sav",
        "<base>/logs/save.dat",
        "<base>/run.log",
        "<base>/engine.ini",
    ] {
        assert_eq!(classes.class(&path(text)), FileClass::Save, "{text}");
        assert!(classes.removable(&path(text)), "{text}");
    }
    assert!(!classes.prunable("logs", true));
}
