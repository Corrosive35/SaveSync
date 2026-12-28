use std::fs;

use super::*;
use crate::detect::fixtures::{SteamTree, write_files};
use crate::detect::{Confidence, LauncherRoots, Manifest, ScanOptions, scan_remembering};

const GAME: &str = "nonsteam:petit-jeu";
const OTHER: &str =
    "Autre:\n  files:\n    \"<winAppData>/Studio/Autre\":\n      tags:\n        - save\n  steam:\n    id: 700002\n";

struct Device {
    tmp: tempfile::TempDir,
    tree: SteamTree,
    host: Host,
    state: LocalState,
    manifest: Manifest,
}

impl Device {
    fn windows() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let tree = SteamTree::windows(tmp.path());
        let host = Host::Windows(tree.windows_dirs());
        let state = LocalState::open(&tree.windows_dirs().roaming_app_data.join("SaveSync")).unwrap();
        Self::with(tmp, tree, host, state)
    }

    fn linux() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let tree = SteamTree::linux(tmp.path());
        let host = Host::Linux(tree.linux_dirs());
        let state = LocalState::open(&tree.home.join(".local/share/savesync")).unwrap();
        Self::with(tmp, tree, host, state)
    }

    fn with(tmp: tempfile::TempDir, tree: SteamTree, host: Host, state: LocalState) -> Self {
        tree.login_user(12_345, "Ana", true);
        let dir = tmp.path().join("jeux/Petit Jeu");
        write_files(&dir, &[("jeu.exe", b"MZ")]);
        tree.shortcut(
            12_345,
            3_000_000_001,
            "Petit Jeu",
            &dir.join("jeu.exe").display().to_string(),
        );
        Self {
            tmp,
            tree,
            host,
            state,
            manifest: Manifest::from_yaml(OTHER.as_bytes()).unwrap().manifest,
        }
    }

    fn scan(&self) -> Vec<DetectedGame> {
        let mut options = ScanOptions::new(self.host.clone());
        options.steam_roots = Some(vec![self.tree.root.clone()]);
        options.launchers = Some(LauncherRoots::default());
        options.manifest = Some(&self.manifest);
        options.custom_games = custom::list(&self.state).unwrap();
        scan_remembering(options, &self.state).games
    }

    fn game(&self) -> DetectedGame {
        self.scan().into_iter().find(|g| g.key.to_string() == GAME).unwrap()
    }

    fn check(&self, folder: &Path) -> Result<ChosenFolder, ChosenError> {
        check(&self.state, &self.host, &self.scan(), &self.game(), folder)
    }

    fn choose(&self, folder: &Path) -> Result<ChosenFolder, ChosenError> {
        choose(&self.state, &self.host, &self.scan(), &self.game(), folder)
    }
}

fn broad(result: Result<ChosenFolder, ChosenError>) -> bool {
    matches!(result, Err(ChosenError::Folder(CustomError::TooBroad)))
}

#[test]
fn a_folder_chosen_on_windows_belongs_to_the_detected_game() {
    let d = Device::windows();
    let dirs = d.tree.windows_dirs();
    let saves = dirs.local_app_data.join("Studio/Petit Jeu");
    write_files(
        &saves,
        &[
            ("slot1.sav", b"12345"),
            ("profils/ana.dat", b"abc"),
            ("outil.exe", b"MZ"),
        ],
    );
    assert_eq!(d.game().confidence, Confidence::Unknown);

    let preview = d.check(&saves).unwrap();
    assert_eq!(preview.pattern, "<winLocalAppData>/Studio/Petit Jeu");
    assert_eq!((preview.files, preview.size), (2, 8), "un programme n'est jamais pris");
    let mut names = preview.names;
    names.sort();
    assert_eq!(names, ["profils/ana.dat", "slot1.sav"]);
    assert!(d.game().files.is_empty(), "rien n'est suivi avant la confirmation");

    d.choose(&saves).unwrap();
    let game = d.game();
    assert_eq!(game.source, GameSource::NonSteam);
    assert_eq!(game.steam_appid, Some(3_000_000_001));
    assert_eq!(game.confidence, Confidence::Confirmed);
    assert_eq!(game.files.len(), 2);
    assert!(!game.save_locations.is_empty(), "la récupération sait où écrire");
    assert_eq!(game.shared.chosen, ["<winLocalAppData>/Studio/Petit Jeu"]);
    assert!(matches!(d.check(&saves), Err(ChosenError::AlreadyFollowed)));
    assert!(matches!(
        d.check(&saves.join("profils")),
        Err(ChosenError::AlreadyFollowed)
    ));

    let in_game = d.tmp.path().join("jeux/Petit Jeu/Saves");
    write_files(&in_game, &[("a.sav", b"1")]);
    assert_eq!(d.choose(&in_game).unwrap().pattern, "<base>/Saves");
    assert_eq!(d.game().files.len(), 3);

    assert!(!withdraw(&d.state, &GAME.parse().unwrap(), "<base>/Autre").unwrap());
    assert!(withdraw(&d.state, &GAME.parse().unwrap(), "<base>/Saves").unwrap());
    let game = d.game();
    assert_eq!(game.files.len(), 2);
    assert_eq!(game.shared.chosen, ["<winLocalAppData>/Studio/Petit Jeu"]);
    assert!(in_game.join("a.sav").exists());
    d.choose(&in_game).unwrap();
    assert_eq!(d.game().files.len(), 3, "un dossier retiré peut être choisi à nouveau");
}

#[test]
fn a_folder_chosen_under_proton_is_written_like_on_windows() {
    let d = Device::linux();
    let prefix = d.tree.prefix(
        3_000_000_001,
        &[(
            "pfx/drive_c/users/steamuser/AppData/Local/Studio/Petit Jeu/slot1.sav",
            b"1",
        )],
    );
    let user = prefix.join("pfx/drive_c/users/steamuser");
    let preview = d.choose(&user.join("AppData/Local/Studio/Petit Jeu")).unwrap();
    assert_eq!(preview.pattern, "<winLocalAppData>/Studio/Petit Jeu");
    assert_eq!(d.game().files[0].origin, Confidence::Confirmed);

    let native = d.tree.home.join(".config/unity3d/Studio/Petit Jeu");
    write_files(&native, &[("a.sav", b"1")]);
    assert_eq!(
        d.check(&native).unwrap().pattern,
        "<xdgConfig>/unity3d/Studio/Petit Jeu"
    );

    let other = d.tree.prefix(
        3_000_000_002,
        &[("pfx/drive_c/users/steamuser/AppData/Local/Autre/a.sav", b"1")],
    );
    let foreign = other.join("pfx/drive_c/users/steamuser/AppData/Local/Autre");
    assert!(matches!(d.check(&foreign), Err(ChosenError::Unshareable)));
    for wide in [
        prefix.clone(),
        prefix.join("pfx/drive_c"),
        user.clone(),
        user.join("AppData/Local"),
        user.join("Documents"),
    ] {
        fs::create_dir_all(&wide).unwrap();
        assert!(broad(d.check(&wide)), "{wide:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_folder_reached_through_a_link_keeps_its_logical_name() {
    let d = Device::linux();
    let real = d.tmp.path().join("var/home/deck");
    fs::create_dir_all(real.parent().unwrap()).unwrap();
    fs::rename(&d.tree.home, &real).unwrap();
    std::os::unix::fs::symlink(&real, &d.tree.home).unwrap();
    let saves = real.join(".local/share/Petit Jeu");
    write_files(&saves, &[("a.sav", b"1")]);
    assert_eq!(d.choose(&saves).unwrap().pattern, "<xdgData>/Petit Jeu");
    assert_eq!(d.game().files.len(), 1);
}

#[test]
fn dangerous_folders_are_refused() {
    let d = Device::windows();
    let dirs = d.tree.windows_dirs();
    let make = |path: PathBuf| {
        fs::create_dir_all(&path).unwrap();
        path
    };
    for wide in [
        make(dirs.local_app_data.clone()),
        make(dirs.documents.join("My Games")),
        make(dirs.profile.join("Saved Games")),
        make(dirs.windows.join("Temp")),
        d.tmp.path().join("jeux/Petit Jeu"),
        d.tmp.path().join("jeux"),
        d.state.dir().to_path_buf(),
    ] {
        assert!(broad(d.check(&wide)), "{wide:?}");
    }
    for sensitive in [
        dirs.profile.join(".ssh"),
        dirs.roaming_app_data.join("Mozilla/Firefox"),
        dirs.local_app_data.join("Google/Chrome/User Data"),
    ] {
        let sensitive = make(sensitive);
        assert!(
            matches!(d.check(&sensitive), Err(ChosenError::Sensitive)),
            "{sensitive:?}"
        );
    }
    let outside = make(d.tmp.path().join("D/Saves/Petit Jeu"));
    let refused = d.check(&outside).unwrap_err();
    assert!(matches!(refused, ChosenError::Unshareable));
    assert!(refused.to_string().contains("« Ajouter un jeu »"));
    let steam = make(d.tree.root.join("userdata/12345/760/remote"));
    assert!(matches!(d.check(&steam), Err(ChosenError::Unshareable)));
    assert!(matches!(
        d.check(&d.tmp.path().join("absent")),
        Err(ChosenError::Folder(CustomError::NotAFolder))
    ));
}

#[test]
fn a_folder_of_another_game_is_refused() {
    let d = Device::windows();
    let dirs = d.tree.windows_dirs();
    d.tree.game(700_002, "Autre", None);
    write_files(&dirs.roaming_app_data, &[("Studio/Autre/p/1.sav", b"1")]);
    let used = |folder: PathBuf| match d.check(&folder) {
        Err(ChosenError::Folder(CustomError::AlreadyUsed(name))) => name,
        other => panic!("{other:?}"),
    };
    assert_eq!(used(dirs.roaming_app_data.join("Studio/Autre")), "Autre");
    assert_eq!(used(dirs.roaming_app_data.join("Studio/Autre/p")), "Autre");
    assert_eq!(used(dirs.roaming_app_data.join("Studio")), "Autre");

    let by_hand = dirs.documents.join("Mon Jeu/Saves");
    write_files(&by_hand, &[("a.sav", b"1")]);
    custom::add(&d.state, &d.host, "Mon Jeu", &by_hand, &[], &[]).unwrap();
    assert_eq!(used(by_hand.clone()), "Mon Jeu");
    let games = d.scan();
    let manual = games.iter().find(|g| g.source == GameSource::Manual).unwrap();
    assert!(matches!(
        check(&d.state, &d.host, &games, manual, &by_hand),
        Err(ChosenError::AddedByHand)
    ));
}

#[test]
fn a_place_is_refused_only_where_it_meets_another_game() {
    use crate::detect::shared::{ToConfirm, confirm};
    const PLACE: &str = "<winLocalAppData>/Studio/*.sav";

    let d = Device::windows();
    let studio = d.tree.windows_dirs().local_app_data.join("Studio");
    write_files(&studio, &[("a.sav", b"1"), ("Autre/b.sav", b"2")]);
    let mut game = d.game();
    game.shared.to_confirm.push(ToConfirm {
        pattern: PLACE.into(),
        added_by: None,
        found_here: true,
    });
    let other = |folder: &Path, files: Vec<SaveFile>| {
        let mut other = d.game();
        other.key = "steam:700003".parse().unwrap();
        other.name = "Voisin".into();
        other.save_locations = vec![SaveLocation::dir(folder)];
        other.files = files;
        [other]
    };
    let answer = |games: &[DetectedGame]| confirm(&d.state, &d.host, games, &game, PLACE);
    let used = |result: Result<bool, ChosenError>| match result {
        Err(ChosenError::Folder(CustomError::AlreadyUsed(name))) => name,
        other => panic!("{other:?}"),
    };
    let same = SaveFile {
        logical: "<winLocalAppData>/Studio/a.sav".parse().unwrap(),
        path: studio.join("a.sav"),
        size: 1,
        modified: None,
        env: crate::detect::EnvKind::WindowsNative,
        origin: Confidence::Heuristic,
    };
    assert_eq!(used(answer(&other(&studio, Vec::new()))), "Voisin");
    assert_eq!(used(answer(&other(&studio.join("Autre"), vec![same]))), "Voisin");
    assert!(answer(&other(&studio.join("Autre"), Vec::new())).unwrap());

    custom::add(&d.state, &d.host, "À part", &studio.join("Autre"), &[], &[]).unwrap();
    assert!(answer(&[]).unwrap());
    custom::remove(&d.state, &custom::list(&d.state).unwrap()[0].key).unwrap();
    custom::add(&d.state, &d.host, "Tout", &studio, &[], &[]).unwrap();
    assert_eq!(used(answer(&[])), "Tout");
}
