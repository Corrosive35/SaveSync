use std::fs;
use std::path::PathBuf;

use super::*;
use crate::detect::fixtures::write_files;
use crate::detect::{Confidence, GameSource, LinuxDirs, ScanOptions, WindowsDirs, scan};

struct Device {
    _tmp: tempfile::TempDir,
    state: LocalState,
    host: Host,
    games: PathBuf,
}

fn device() -> Device {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home/ana");
    fs::create_dir_all(&home).unwrap();
    let games = tmp.path().join("jeux");
    fs::create_dir_all(&games).unwrap();
    let state = LocalState::open(&home.join(".local/share/savesync")).unwrap();
    Device {
        host: Host::Linux(LinuxDirs::under_home(&home, "ana")),
        state,
        games,
        _tmp: tmp,
    }
}

#[test]
fn folders_are_checked_before_anything_is_kept() {
    let d = device();
    let home = d.host.home().to_path_buf();
    let add = |name: &str, folder: &Path| add(&d.state, &d.host, name, folder, &[], &[]);
    assert!(matches!(
        add("Jeu", &d.games.join("absent")),
        Err(CustomError::NotAFolder)
    ));
    assert!(matches!(add("Jeu", Path::new("jeux")), Err(CustomError::NotAFolder)));
    let root = home.ancestors().last().unwrap().to_path_buf();
    for broad in [home.clone(), home.parent().unwrap().to_path_buf(), root] {
        assert!(matches!(add("Jeu", &broad), Err(CustomError::TooBroad)), "{broad:?}");
    }
    assert!(matches!(add("Jeu", d.state.dir()), Err(CustomError::TooBroad)));
    let config = home.join(".config");
    for dangerous in [
        config.clone(),
        home.join(".local/share"),
        home.join(".local"),
        d.host.cache_dir(),
        d.host.cache_dir().join("registry"),
        config.join("autostart"),
        config.join("systemd/user"),
        PathBuf::from("/usr/share/games"),
        PathBuf::from("/etc"),
    ] {
        if dangerous.starts_with(&home) {
            fs::create_dir_all(&dangerous).unwrap();
        }
        if dangerous.is_dir() {
            assert!(
                matches!(add("Jeu", &dangerous), Err(CustomError::TooBroad)),
                "{dangerous:?}"
            );
        }
    }
    let game_config = config.join("Petit Studio/Jeu");
    fs::create_dir_all(&game_config).unwrap();
    assert!(
        add("Jeu", &game_config).is_ok(),
        "un dossier de jeu dans ~/.config reste possible"
    );
    remove(&d.state, &list(&d.state).unwrap()[0].key).unwrap();
    assert!(matches!(add("   ", &d.games), Err(CustomError::NoName)));
    assert!(matches!(
        add(&"x".repeat(MAX_NAME_CHARS + 1), &d.games),
        Err(CustomError::NameTooLong)
    ));
    assert!(list(&d.state).unwrap().is_empty());

    let saves = d.games.join("Mon Jeu/Saves");
    fs::create_dir_all(&saves).unwrap();
    let added = add("  Mon   Jeu ", &saves).unwrap();
    assert!(!added.associated);
    assert_eq!(added.game.name, "Mon Jeu");
    assert_eq!(added.game.key.kind(), GameKeyKind::Custom);
    assert_eq!(added.game.folder, real_path(&saves).unwrap());
    for folder in [saves.clone(), saves.join("..").join("Saves"), d.games.join("Mon Jeu")] {
        assert!(
            matches!(add("Autre", &folder), Err(CustomError::AlreadyUsed(name)) if name == "Mon Jeu"),
            "{folder:?}"
        );
    }
    assert_eq!(list(&d.state).unwrap(), std::slice::from_ref(&added.game));

    let other = d.games.join("Ailleurs");
    fs::create_dir_all(&other).unwrap();
    let moved = associate(&d.state, &d.host, &added.game.key, "Mon Jeu", &other, &[]).unwrap();
    assert_eq!(list(&d.state).unwrap(), std::slice::from_ref(&moved));
    assert!(matches!(
        associate(&d.state, &d.host, &"nonsteam:x".parse().unwrap(), "X", &other, &[]),
        Err(CustomError::NotCustom)
    ));
    assert_eq!(remove(&d.state, &moved.key).unwrap(), moved);
    assert!(list(&d.state).unwrap().is_empty());
    assert!(matches!(remove(&d.state, &moved.key), Err(CustomError::NotCustom)));
}

#[test]
fn shared_and_startup_folders_are_refused_on_windows() {
    let tmp = tempfile::tempdir().unwrap();
    let drive = tmp.path().join("C");
    let dirs = WindowsDirs::under_profile(&drive.join("Users/Ana"), &drive, "Ana");
    let host = Host::Windows(dirs.clone());
    let state = LocalState::open(&dirs.roaming_app_data.join("SaveSync")).unwrap();
    let startup = dirs
        .roaming_app_data
        .join("Microsoft/Windows/Start Menu/Programs/Startup");
    for refused in [
        dirs.roaming_app_data.clone(),
        dirs.local_app_data.clone(),
        dirs.local_app_data_low.clone(),
        dirs.documents.clone(),
        dirs.program_data.clone(),
        dirs.public.clone(),
        startup,
        dirs.windows.join("Temp"),
        host.cache_dir(),
        drive.join("Users"),
    ] {
        fs::create_dir_all(&refused).unwrap();
        assert!(
            matches!(check_folder(&host, &state, &refused), Err(CustomError::TooBroad)),
            "{refused:?}"
        );
    }
    for allowed in [
        dirs.roaming_app_data.join("Petit Studio/Jeu"),
        dirs.documents.join("My Games/Jeu"),
        dirs.program_data.join("Jeu/Saves"),
        drive.join("Jeux/Sauvegardes"),
    ] {
        fs::create_dir_all(&allowed).unwrap();
        assert!(check_folder(&host, &state, &allowed).is_ok(), "{allowed:?}");
    }
}

#[test]
fn an_unreadable_entry_does_not_hide_the_others() {
    let d = device();
    let good = CustomGame {
        key: GameKey::new_custom(),
        name: "Bon".into(),
        folder: d.games.clone(),
    };
    let text = format!(
        "[{{\"key\":\"pas-une-clé\",\"name\":\"x\",\"folder\":\"/x\"}},{}]",
        serde_json::to_string(&good).unwrap()
    );
    d.state.set_setting(SETTING, &text).unwrap();
    assert_eq!(list(&d.state).unwrap(), [good]);
}

#[test]
fn everything_in_the_chosen_folder_is_kept_under_base() {
    let tmp = tempfile::tempdir().unwrap();
    let drive = tmp.path().join("C");
    let dirs = WindowsDirs::under_profile(&drive.join("Users/Ana"), &drive, "Ana");
    let folder = dirs.documents.clone();
    write_files(
        &folder,
        &[
            ("slot1.sav", b"1"),
            ("Profils/Ана/réglages.ini", b"r"),
            ("logs/save.dat", b"l"),
            ("run.log", b"j"),
        ],
    );
    let custom = CustomGame {
        key: GameKey::new_custom(),
        name: "Jeu sans lanceur".into(),
        folder: folder.clone(),
    };
    let mut options = ScanOptions::new(Host::Windows(dirs));
    options.steam_roots = Some(Vec::new());
    options.launchers = Some(Default::default());
    options.custom_games = vec![custom.clone()];
    let report = scan(&options);
    let game = report.game(&custom.key).unwrap();
    let logical: Vec<String> = game.files.iter().map(|f| f.logical.to_string()).collect();
    assert_eq!(
        logical,
        [
            "<base>/Profils/Ана/réglages.ini",
            "<base>/logs/save.dat",
            "<base>/run.log",
            "<base>/slot1.sav"
        ]
    );
    assert_eq!(game.source, GameSource::Manual);
    assert_eq!(game.confidence, Confidence::Manual);
    assert!(!game.needs_confirmation());
    assert!(
        game.save_locations
            .iter()
            .any(|l| l.contains(&folder.join("nouveau.sav")))
    );
    assert!(game.installed);

    fs::remove_dir_all(&folder).unwrap();
    let report = scan(&options);
    let game = report.game(&custom.key).unwrap();
    assert!(!game.installed && game.files.is_empty());
}

#[test]
fn a_generic_save_folder_is_named_after_its_game() {
    assert_eq!(
        suggested_name(Path::new("/home/deck/Games/Petit Jeu/Saves")),
        "Petit Jeu"
    );
    assert_eq!(
        suggested_name(Path::new("/jeux/Ведьмак/saved games/profiles")),
        "Ведьмак"
    );
    assert_eq!(suggested_name(Path::new("/jeux/Celeste")), "Celeste");
    assert_eq!(suggested_name(Path::new("/jeux/Mon jeu/Sauvegardes")), "Mon jeu");
    assert_eq!(suggested_name(Path::new("/Saves")), "Saves");
    assert_eq!(suggested_name(Path::new("/")), "");
}
