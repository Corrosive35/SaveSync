use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::*;
use crate::detect::fixtures::{SteamTree, write_files};
use crate::detect::{LauncherRoots, Manifest, ScanOptions, scan_remembering};

const GAME: &str = "steam:700100";
const OTHER_GAME: &str = "steam:700200";
const MANIFEST: &str = "Rival:\n  files:\n    \"<winLocalAppDataLow>/Editeur/Rival\":\n      tags:\n        - save\n  steam:\n    id: 700300\n";

struct Device {
    _tmp: tempfile::TempDir,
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
        tree.game(700_100, "Hollow Dream", None);
        tree.game(700_200, "Second Jeu", None);
        Self {
            _tmp: tmp,
            tree,
            host,
            state,
            manifest: Manifest::from_yaml(MANIFEST.as_bytes()).unwrap().manifest,
        }
    }

    fn scan(&self) -> Vec<DetectedGame> {
        let mut options = ScanOptions::new(self.host.clone());
        options.steam_roots = Some(vec![self.tree.root.clone()]);
        options.launchers = Some(LauncherRoots::default());
        options.manifest = Some(&self.manifest);
        scan_remembering(options, &self.state).games
    }

    fn game(&self, key: &str) -> DetectedGame {
        self.scan().into_iter().find(|g| g.key.to_string() == key).unwrap()
    }

    /// Le parcours suit la fin de partie de dix secondes.
    fn play(&self, key: &str, part: &Part) -> Walked {
        let game = self.game(key);
        let walked = walk(
            &self.state,
            &self.host,
            &game,
            part.start,
            part.end,
            part.after(10),
            WalkLimits::default(),
        );
        record_part(&self.state, &game.key, walked.clone(), part.end).unwrap();
        walked
    }

    fn look(&self, part: &Part) -> Vec<(GameKey, String)> {
        let games = self.scan();
        let at = part.end + SECOND_LOOK + Duration::from_secs(5);
        second_look(&self.state, &self.host, &games, &|_| false, at).unwrap()
    }

    fn suggested(&self, key: &str) -> Vec<Suggestion> {
        let games = self.scan();
        let game = games.iter().find(|g| g.key.to_string() == key).unwrap();
        suggestions(&self.state, &self.host, &games, game).unwrap()
    }
}

struct Part {
    start: SystemTime,
    end: SystemTime,
}

impl Part {
    /// Partie d'une demi-heure, finie il y a une demi-heure.
    fn hour_ago() -> Self {
        let start = SystemTime::now() - Duration::from_secs(3600);
        Self {
            start,
            end: start + Duration::from_secs(1800),
        }
    }

    fn during(&self) -> SystemTime {
        self.start + Duration::from_secs(600)
    }

    fn after(&self, seconds: u64) -> SystemTime {
        self.end + Duration::from_secs(seconds)
    }
}

fn touch(path: &Path, at: SystemTime) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, b"partie").unwrap();
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(at)
        .unwrap();
}

fn real(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap()
}

fn folders(found: &[Suggestion]) -> Vec<PathBuf> {
    found.iter().map(|s| real(&s.folder)).collect()
}

#[test]
fn a_folder_written_during_a_part_is_proposed_on_windows() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let roaming = d.tree.windows_dirs().roaming_app_data;
    touch(&roaming.join("StudioNeuf/Profils/data.sav"), part.during());
    touch(&roaming.join("Discord/Local Storage/log.ldb"), part.during());
    touch(
        &roaming.join("Ailleurs/vieux.sav"),
        part.start - Duration::from_secs(60),
    );
    assert!(watched(&d.host, &d.game(GAME)));

    d.play(GAME, &part);
    assert!(d.suggested(GAME).is_empty(), "rien avant le second regard");
    assert_eq!(d.look(&part), [(GAME.parse().unwrap(), "Hollow Dream".to_owned())]);
    let found = d.suggested(GAME);
    assert_eq!(folders(&found), [real(&roaming.join("StudioNeuf/Profils"))]);
    assert_eq!(found[0].pattern, "<winAppData>/StudioNeuf/Profils");
    assert_eq!(found[0].files, 1);
    assert!(d.look(&part).is_empty(), "annoncé une seule fois");
    assert!(d.game(GAME).files.is_empty(), "seulement proposé");
}

#[test]
fn a_folder_written_in_the_install_folder_under_proton_is_proposed() {
    let d = Device::linux();
    d.tree.prefix(700_100, &[]);
    let part = Part::hour_ago();
    let base = d.tree.root.join("steamapps/common/Hollow Dream");
    touch(&base.join("Saves/slot2/partie.sav"), part.during());
    touch(
        &d.tree.home.join(".local/share/autre-programme/journal.db"),
        part.during(),
    );
    let game = d.game(GAME);
    assert!(game.proton_prefix.is_some());
    assert!(eligible(&game), "le profil du prefix est vide");

    d.play(GAME, &part);
    d.look(&part);
    let found = d.suggested(GAME);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].pattern, "<base>/Saves");
}

#[test]
fn a_folder_still_written_after_the_game_closed_is_noise() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let local = d.tree.windows_dirs().local_app_data;
    let noise = local.join("Lecteur/etat.sav");
    touch(&noise, part.during());
    touch(&local.join("JeuStudio/sauvegarde.sav"), part.during());
    d.play(GAME, &part);
    touch(&noise, part.after(60));
    d.look(&part);
    assert_eq!(folders(&d.suggested(GAME)), [real(&local.join("JeuStudio"))]);
    let line = describe(&d.state, &d.game(GAME)).unwrap();
    assert!(line.contains("encore modifié après la fermeture du jeu"), "{line}");
}

#[test]
fn a_folder_written_during_two_different_games_is_noise_for_both() {
    let d = Device::windows();
    let shared = d.tree.windows_dirs().local_app_data.join("Commun/etat.sav");
    let first = Part::hour_ago();
    touch(&shared, first.during());
    d.play(GAME, &first);
    let second = Part {
        start: first.after(60),
        end: first.after(600),
    };
    touch(&shared, second.start + Duration::from_secs(30));
    d.play(OTHER_GAME, &second);
    d.look(&second);
    assert!(d.suggested(GAME).is_empty());
    assert!(d.suggested(OTHER_GAME).is_empty());
}

#[test]
fn a_slot_folder_gives_the_folder_that_holds_all_slots() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let docs = d.tree.windows_dirs().documents;
    touch(&docs.join("My Games/Studio Sept/Saves/slot1/profil.sav"), part.during());
    fs::create_dir_all(docs.join("My Games/Studio Sept/Saves/slot2")).unwrap();
    d.play(GAME, &part);
    d.look(&part);
    assert_eq!(
        folders(&d.suggested(GAME)),
        [real(&docs.join("My Games/Studio Sept/Saves"))]
    );
}

#[test]
fn a_publisher_folder_with_other_games_is_never_proposed() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let low = d.tree.windows_dirs().local_app_data_low;
    d.tree.game(700_300, "Rival", None);
    write_files(&low.join("Editeur/Rival"), &[("rival.sav", b"autre jeu")]);
    touch(&low.join("Editeur/Nouveau/partie.sav"), part.during());
    touch(&low.join("Editeur/reglages-editeur.sav"), part.during());
    d.play(GAME, &part);
    d.look(&part);
    assert_eq!(folders(&d.suggested(GAME)), [real(&low.join("Editeur/Nouveau"))]);
}

#[test]
fn a_withdrawn_folder_is_never_proposed_again() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let roaming = d.tree.windows_dirs().roaming_app_data;
    touch(&roaming.join("Retire/partie.sav"), part.during());
    let key: GameKey = GAME.parse().unwrap();
    d.state
        .update_shared(&key, |shared| {
            shared.withdrawn.insert("<winAppData>/Retire".into());
        })
        .unwrap();
    d.play(GAME, &part);
    assert!(d.look(&part).is_empty());
    assert!(d.suggested(GAME).is_empty());
}

#[test]
fn a_folder_named_after_the_game_is_only_proposed_first() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let docs = d.tree.windows_dirs().documents;
    touch(&docs.join("Jeux Team/HollowDream/save1.dat"), part.during());
    touch(&docs.join("Autre Studio/partie.sav"), part.during());
    d.play(GAME, &part);
    d.look(&part);
    let game = d.game(GAME);
    assert!(game.files.is_empty(), "rien n'est suivi sans votre choix");
    assert!(game.shared.to_confirm.is_empty());
    let found = d.suggested(GAME);
    assert_eq!(found[0].pattern, "<winDocuments>/Jeux Team/HollowDream", "{found:?}");
    assert_eq!(found.len(), 2);
}

#[test]
fn the_walk_is_bounded_in_entries_and_depth() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let local = d.tree.windows_dirs().local_app_data;
    let deep = (0..12).fold(local.join("Profond"), |dir, i| dir.join(format!("n{i}")));
    touch(&deep.join("partie.sav"), part.during());
    let game = d.game(GAME);
    let limits = WalkLimits::default();
    let walked = walk(&d.state, &d.host, &game, part.start, part.end, part.after(10), limits);
    assert!(walked.folders().is_empty(), "{:?}", walked.folders());
    assert!(!walked.stats.cut);

    for i in 0..400 {
        write_files(&local.join(format!("Gros/{i}")), &[("a.txt", b"1")]);
    }
    let limits = WalkLimits {
        entries: 100,
        ..WalkLimits::default()
    };
    let walked = walk(&d.state, &d.host, &game, part.start, part.end, part.after(10), limits);
    assert!(walked.stats.cut);
    let roots = roots(&d.host, &game).0.len();
    assert!(walked.stats.entries <= roots * 101, "{:?}", walked.stats);
    let limits = WalkLimits {
        time: Duration::ZERO,
        ..WalkLimits::default()
    };
    let walked = walk(&d.state, &d.host, &game, part.start, part.end, part.after(10), limits);
    assert!(walked.stats.cut, "borné aussi en temps");
    assert_eq!(walked.stats.entries, 0);
}

#[test]
fn a_game_started_again_before_the_second_look_postpones_it() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let roaming = d.tree.windows_dirs().roaming_app_data;
    let save = roaming.join("Relance/partie.sav");
    touch(&save, part.during());
    d.play(GAME, &part);
    let key: GameKey = GAME.parse().unwrap();
    started(&d.state, &key).unwrap();
    touch(&save, part.after(60));
    assert!(d.look(&part).is_empty(), "second regard annulé par la nouvelle partie");

    let again = Part {
        start: part.after(30),
        end: part.after(300),
    };
    d.play(GAME, &again);
    let games = d.scan();
    let running = |g: &DetectedGame| g.key == key;
    let at = again.end + SECOND_LOOK + Duration::from_secs(5);
    assert!(
        second_look(&d.state, &d.host, &games, &running, at).unwrap().is_empty(),
        "jeu ouvert : pas de second regard"
    );
    assert_eq!(d.look(&again).len(), 1);
    assert_eq!(folders(&d.suggested(GAME)), [real(&roaming.join("Relance"))]);
}

#[test]
fn a_date_in_the_future_proves_nothing() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let roaming = d.tree.windows_dirs().roaming_app_data;
    touch(
        &roaming.join("Futur/partie.sav"),
        SystemTime::now() + Duration::from_secs(86_400),
    );
    touch(&roaming.join("Avance/partie.sav"), part.after(3));
    let game = d.game(GAME);
    let skewed = walk(
        &d.state,
        &d.host,
        &game,
        part.start,
        part.end,
        part.end,
        WalkLimits::default(),
    );
    assert!(skewed.folders().is_empty(), "{:?}", skewed.folders());
}

#[test]
fn a_game_launched_outside_steam_is_followed_by_its_processes() {
    let d = Device::windows();
    let mut game = d.game(GAME);
    game.steam_appid = None;
    game.source = GameSource::HeroicGog;
    let games = vec![game.clone()];
    let mut outside = OutsideSteam::default();
    let start = SystemTime::now() - Duration::from_secs(600);
    let open = |hints: &[ProcessHints]| Some(hints.iter().map(|h| !h.dirs.is_empty()).collect());
    let (opened, ended) = outside.poll(&d.host, &games, &mut |h| open(h), start);
    assert_eq!(opened, [game.key.clone()]);
    assert!(ended.is_empty() && outside.is_open(&game.key));
    let (_, ended) = outside.poll(&d.host, &games, &mut |_| None, start);
    assert!(ended.is_empty(), "sonde en échec : rien de conclu");
    let (_, ended) = outside.poll(&d.host, &games, &mut |h| Some(vec![false; h.len()]), SystemTime::now());
    assert_eq!(ended, [(game.key.clone(), start)]);
    assert_eq!(watched(&d.host, &game), SEES_PROCESSES);

    let mut followed = game.clone();
    followed.shared.chosen = vec!["<winAppData>/Choisi".into()];
    let (opened, _) = outside.poll(
        &d.host,
        &[followed],
        &mut |h| Some(vec![true; h.len()]),
        SystemTime::now(),
    );
    assert!(opened.is_empty(), "un jeu déjà suivi ne coûte rien");
}

#[test]
fn one_probe_call_per_pass_for_all_games() {
    let d = Device::linux();
    let mut games = Vec::new();
    for i in 0..60u32 {
        let mut game = d.game(GAME);
        game.steam_appid = None;
        game.source = GameSource::HeroicGog;
        game.key = format!("gog:{}", 1000 + i).parse().unwrap();
        games.push(game);
    }
    let mut outside = OutsideSteam::default();
    let mut calls = 0;
    outside.poll(
        &d.host,
        &games,
        &mut |h| {
            calls += 1;
            Some(vec![false; h.len()])
        },
        SystemTime::now(),
    );
    assert_eq!(calls, 1);
}

#[test]
fn a_state_written_by_an_older_or_newer_version_reads_without_error() {
    let d = Device::windows();
    let key: GameKey = GAME.parse().unwrap();
    d.state
        .set_setting(
            &format!("observed.{key}"),
            r#"{"parts":2,"candidates":[{"folder":"/nulle/part","status":"futur","plus":1}],"inconnu":true}"#,
        )
        .unwrap();
    d.state.set_setting("observed.pas-une-cle", "{").unwrap();
    assert!(d.suggested(GAME).is_empty());
    let line = describe(&d.state, &d.game(GAME)).unwrap();
    assert!(line.contains("2 partie(s)"), "{line}");
    assert!(d.look(&Part::hour_ago()).is_empty());
}

#[test]
fn saved_games_is_read_at_full_depth_without_widening_the_profile() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let home = d.tree.home.clone();
    touch(&home.join("Saved Games/Studio/Jeu/Profil/a.sav"), part.during());
    touch(&home.join("Autre/a/b/c/x.sav"), part.during());
    let game = d.game(GAME);
    let walked = walk(
        &d.state,
        &d.host,
        &game,
        part.start,
        part.end,
        part.after(10),
        WalkLimits::default(),
    );
    let seen: Vec<PathBuf> = walked.folders().iter().map(|f| real(f)).collect();
    assert!(!seen.contains(&real(&home.join("Autre/a/b/c"))), "{seen:?}");
    d.play(GAME, &part);
    d.look(&part);
    assert_eq!(
        folders(&d.suggested(GAME)),
        [real(&home.join("Saved Games/Studio/Jeu/Profil"))]
    );
    assert_eq!(d.suggested(GAME)[0].pattern, "<home>/Saved Games/Studio/Jeu/Profil");
}

#[test]
fn saved_games_of_a_proton_prefix_is_a_root_of_its_own() {
    let d = Device::linux();
    let prefix = d.tree.prefix(700_100, &[]);
    let saved = prefix.join("pfx/drive_c/users/steamuser/Saved Games");
    fs::create_dir_all(&saved).unwrap();
    let (roots, _) = roots(&d.host, &d.game(GAME));
    let found: Vec<(&Path, usize)> = roots.iter().map(|r| (r.dir.as_path(), r.depth)).collect();
    assert!(
        roots
            .iter()
            .any(|r| real(&r.dir) == real(&saved) && r.depth == usize::MAX),
        "{} introuvable parmi {found:?}",
        saved.display()
    );
}

#[test]
fn a_program_name_only_counts_where_programs_put_their_folder() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let dirs = d.tree.windows_dirs();
    let deep = dirs.local_app_data_low.join("Studio/Jeu/Steam/76561198000000000/save");
    touch(&deep.join("a.sav"), part.during());
    touch(&dirs.roaming_app_data.join("Zoom/data.sav"), part.during());
    d.play(GAME, &part);
    d.look(&part);
    let found = folders(&d.suggested(GAME));
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with(real(&dirs.local_app_data_low.join("Studio/Jeu"))),
        "{found:?}"
    );
}

#[test]
fn settings_and_saves_of_one_game_give_a_single_proposal() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let roaming = d.tree.windows_dirs().roaming_app_data;
    touch(&roaming.join("Atelier/options.sav"), part.during());
    touch(&roaming.join("Atelier/Saves/a.sav"), part.during());
    d.play(GAME, &part);
    d.look(&part);
    assert_eq!(folders(&d.suggested(GAME)), [real(&roaming.join("Atelier"))]);
}

#[test]
fn an_unreal_layout_named_after_the_game_gives_one_proposal() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let local = d.tree.windows_dirs().local_app_data;
    touch(&local.join("HollowDream/Saved/SaveGames/a.sav"), part.during());
    touch(
        &local.join("HollowDream/Saved/Config/Windows/GameUserSettings.ini"),
        part.during(),
    );
    d.play(GAME, &part);
    d.look(&part);
    let found = d.suggested(GAME);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].pattern, "<winLocalAppData>/HollowDream");
    assert!(d.game(GAME).files.is_empty());
}

#[test]
fn device_settings_alone_are_never_proposed() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let dirs = d.tree.windows_dirs();
    touch(
        &dirs.roaming_app_data.join("Reglages/GameUserSettings.ini"),
        part.during(),
    );
    d.play(GAME, &part);
    assert!(d.look(&part).is_empty(), "rien à annoncer");
    assert!(d.suggested(GAME).is_empty());
    assert!(found_nothing(&d.state, &d.game(GAME)));

    let again = Part {
        start: part.after(600),
        end: part.after(1200),
    };
    touch(
        &dirs.roaming_app_data.join("Reglages/GameUserSettings.ini"),
        again.start + Duration::from_secs(60),
    );
    touch(
        &dirs.documents.join("Studio/HollowDream/partie.sav"),
        again.start + Duration::from_secs(60),
    );
    d.play(GAME, &again);
    d.look(&again);
    let found = d.suggested(GAME);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].pattern, "<winDocuments>/Studio/HollowDream");
}

#[test]
fn a_generic_install_folder_name_says_nothing_of_the_game() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let bin = d.tree.root.parent().unwrap().join("Petit Jeu/bin");
    write_files(&bin, &[("jeu.exe", b"MZ")]);
    d.tree.shortcut(
        12_345,
        3_000_000_001,
        "Petit Jeu",
        &bin.join("jeu.exe").display().to_string(),
    );
    let shortcut = "nonsteam:petit-jeu";
    let game = d.game(shortcut);
    assert_eq!(
        game.install_dir.as_deref().and_then(Path::file_name),
        Some("bin".as_ref())
    );
    let roaming = d.tree.windows_dirs().roaming_app_data;
    touch(&roaming.join("Outil/bin/data.sav"), part.during());
    d.play(shortcut, &part);
    d.look(&part);
    let record = load(&d.state, &game.key).unwrap();
    assert!(record.candidates.iter().all(|c| c.name == 0), "{record:?}");
}

#[test]
fn a_log_written_after_the_close_does_not_condemn_the_folder() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let local = d.tree.windows_dirs().local_app_data;
    touch(&local.join("JeuStudio/sauvegarde.sav"), part.during());
    d.play(GAME, &part);
    touch(&local.join("JeuStudio/debug.log"), part.after(60));
    d.look(&part);
    assert_eq!(folders(&d.suggested(GAME)), [real(&local.join("JeuStudio"))]);
}

#[test]
fn a_refusal_of_the_check_is_not_final() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let low = d.tree.windows_dirs().local_app_data_low;
    d.tree.game(700_300, "Rival", None);
    write_files(&low.join("Editeur/Rival"), &[("rival.sav", b"autre jeu")]);
    touch(&low.join("Editeur/commun.sav"), part.during());
    d.play(GAME, &part);
    d.look(&part);
    assert!(d.suggested(GAME).is_empty(), "le dossier d'un autre jeu");
    fs::remove_file(d.tree.root.join("steamapps/appmanifest_700300.acf")).unwrap();
    fs::remove_dir_all(low.join("Editeur/Rival")).unwrap();
    assert_eq!(folders(&d.suggested(GAME)), [real(&low.join("Editeur"))]);
}

#[test]
fn a_parent_folder_written_by_another_game_does_not_condemn_this_one() {
    let d = Device::windows();
    let docs = d.tree.windows_dirs().documents;
    let first = Part::hour_ago();
    touch(&docs.join("My Games/JeuA/partie.sav"), first.during());
    d.play(GAME, &first);
    let second = Part {
        start: first.after(60),
        end: first.after(600),
    };
    touch(
        &docs.join("My Games/journal.sav"),
        second.start + Duration::from_secs(30),
    );
    d.play(OTHER_GAME, &second);
    d.look(&second);
    assert_eq!(folders(&d.suggested(GAME)), [real(&docs.join("My Games/JeuA"))]);
}

const NAMED_ID: u32 = 700_401;
const NAMED: &str = "steam:700401";

/// Une partie pendant laquelle `files` sont écrits, puis le second regard et un scan : rend les fichiers suivis.
fn part_of(d: &Device, key: &str, files: &[PathBuf]) -> Vec<String> {
    let part = Part::hour_ago();
    for file in files {
        touch(file, part.during());
    }
    d.play(key, &part);
    d.look(&part);
    let game = d.game(key);
    assert!(game.shared.to_confirm.is_empty() && !game.needs_confirmation(), "{key}");
    game.files.iter().map(|f| f.logical.to_string()).collect()
}

#[test]
fn private_folders_named_like_the_game_are_never_followed() {
    let mut taken = Vec::new();
    for (title, rel) in [
        ("Exodus", "AppData/Roaming/Exodus/exodus.wallet/seed.seco"),
        ("Journal", "Documents/Journal/2026-12-29.docx"),
        ("Documents", "Documents/Scan/Documents/passeport.pdf"),
        ("Network", "AppData/Roaming/Messagerie/Network/Cookies"),
        ("足球经理 2024", "Documents/2024/impots.pdf"),
        ("2024", "Documents/日記2024/a.txt"),
    ] {
        let d = Device::windows();
        d.tree.game(NAMED_ID, title, None);
        let followed = part_of(&d, NAMED, &[d.tree.home.join(rel)]);
        if !followed.is_empty() {
            taken.push((title, followed));
        }
    }
    let w = Device::windows();
    let exe = w.tree.home.join("AppData/Local/Apps/Signal/Signal.exe");
    write_files(exe.parent().unwrap(), &[("Signal.exe", b"MZ")]);
    w.tree
        .shortcut(12_345, 3_000_000_011, "Signal", &exe.display().to_string());
    let roaming = w.tree.windows_dirs().roaming_app_data;
    let followed = part_of(
        &w,
        "nonsteam:signal",
        &[roaming.join("Signal/config.json"), roaming.join("Signal/sql/db.sqlite")],
    );
    if !followed.is_empty() {
        taken.push(("Signal", followed));
    }
    let l = Device::linux();
    let exe = l.tree.home.join("Applications/Telegram/Telegram");
    write_files(exe.parent().unwrap(), &[("Telegram", b"ELF")]);
    l.tree
        .shortcut(12_345, 3_000_000_012, "Telegram Desktop", &exe.display().to_string());
    let followed = part_of(
        &l,
        "nonsteam:telegram-desktop",
        &[l.tree.home.join(".local/share/TelegramDesktop/tdata/key_datas")],
    );
    if !followed.is_empty() {
        taken.push(("Telegram", followed));
    }
    assert!(taken.is_empty(), "suivi sans votre choix : {taken:?}");
}

#[test]
fn a_title_reduced_to_digits_names_nothing() {
    let d = Device::windows();
    d.tree.game(NAMED_ID, "2024", None);
    let docs = d.tree.windows_dirs().documents;
    part_of(&d, NAMED, &[docs.join("2024/impots.pdf")]);
    let record = load(&d.state, &NAMED.parse().unwrap()).unwrap();
    assert!(record.candidates.iter().all(|c| c.name == 0), "{record:?}");
}

#[test]
fn a_library_unplugged_then_back_keeps_the_proposals() {
    let d = Device::windows();
    let part = Part::hour_ago();
    touch(
        &d.tree.windows_dirs().documents.join("HollowDream/save1.dat"),
        part.during(),
    );
    d.play(GAME, &part);
    d.look(&part);
    assert_eq!(d.suggested(GAME).len(), 1);
    let acf = d.tree.root.join("steamapps/appmanifest_700100.acf");
    let text = fs::read(&acf).unwrap();
    fs::remove_file(&acf).unwrap();
    d.scan();
    fs::write(&acf, text).unwrap();
    assert!(
        d.game(GAME).files.is_empty(),
        "rien n'a jamais été suivi, rien ne peut manquer"
    );
    assert_eq!(d.suggested(GAME).len(), 1, "la mémoire survit à une absence courte");

    let key: GameKey = GAME.parse().unwrap();
    fs::remove_file(&acf).unwrap();
    let games = d.scan();
    forget_settled(
        &d.state,
        &games,
        SystemTime::now() + ABSENT_FOR + Duration::from_secs(1),
    )
    .unwrap();
    assert_eq!(
        d.state.setting(&format!("observed.{key}")).unwrap(),
        None,
        "oublié au bout d'un mois"
    );
}

#[test]
fn a_big_root_does_not_hide_the_others() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let dirs = d.tree.windows_dirs();
    for i in 0..300 {
        write_files(
            &dirs.roaming_app_data.join(format!("npm/node_modules/m{i}")),
            &[("a.txt", b"1"), ("b.txt", b"1")],
        );
    }
    touch(&dirs.local_app_data_low.join("Studio/Jeu/a.sav"), part.during());
    touch(&dirs.local_app_data.join("Autre/b.sav"), part.during());
    let game = d.game(GAME);
    let limits = WalkLimits {
        entries: 600,
        ..WalkLimits::default()
    };
    let walked = walk(&d.state, &d.host, &game, part.start, part.end, part.after(10), limits);
    assert!(walked.stats.cut);
    assert_eq!(walked.folders().len(), 2, "{:?}", walked.folders());
}

#[test]
fn profiles_inside_a_saves_folder_give_the_saves_folder() {
    let d = Device::linux();
    let part = Part::hour_ago();
    touch(
        &d.tree.home.join(".config/StardewLike/Saves/Ana_1/Ana_1"),
        part.during(),
    );
    d.play(GAME, &part);
    d.look(&part);
    let found = d.suggested(GAME);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].pattern, "<xdgConfig>/StardewLike/Saves");
}

#[test]
fn linux_documents_are_read_at_full_depth() {
    let d = Device::linux();
    let part = Part::hour_ago();
    touch(
        &d.tree.home.join("Documents/My Games/Jeu Neuf/profil/a.sav"),
        part.during(),
    );
    d.play(GAME, &part);
    d.look(&part);
    assert_eq!(d.suggested(GAME).len(), 1);
}

#[test]
fn saves_out_of_reach_are_told_as_found_nothing() {
    let d = Device::windows();
    let part = Part::hour_ago();
    touch(
        &d.tree.root.join("steamapps/common/Hollow Dream/save.dat"),
        part.during(),
    );
    let game = d.game(GAME);
    assert!(!found_nothing(&d.state, &game), "aucune partie observée");
    d.play(GAME, &part);
    assert!(!found_nothing(&d.state, &d.game(GAME)), "second regard pas encore fait");
    d.look(&part);
    assert!(d.suggested(GAME).is_empty());
    assert!(found_nothing(&d.state, &d.game(GAME)));
    assert!(!has_suggestions(&d.state, &d.game(GAME)));
}

#[test]
fn the_dashboard_reads_memory_and_learns_from_the_full_check() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let folder = d.tree.windows_dirs().roaming_app_data.join("Moteur");
    touch(&folder.join("a.sav"), part.during());
    d.play(GAME, &part);
    d.look(&part);
    assert!(has_suggestions(&d.state, &d.game(GAME)));
    fs::remove_dir_all(&folder).unwrap();
    assert!(has_suggestions(&d.state, &d.game(GAME)), "mémoire seule");
    assert!(d.suggested(GAME).is_empty());
    assert!(
        !has_suggestions(&d.state, &d.game(GAME)),
        "la vérification complète l'a noté"
    );
    touch(&folder.join("a.sav"), part.during());
    assert_eq!(d.suggested(GAME).len(), 1, "pas définitif");
    assert!(has_suggestions(&d.state, &d.game(GAME)));
}

#[cfg(unix)]
#[test]
fn a_folder_name_that_is_not_utf8_does_not_lose_the_part() {
    use std::os::unix::ffi::OsStrExt;
    let d = Device::linux();
    let part = Part::hour_ago();
    let share = d.tree.home.join(".local/share");
    touch(&share.join("Studio Neuf/partie.sav"), part.during());
    touch(
        &share.join(std::ffi::OsStr::from_bytes(b"r\xe9glages")).join("a.dat"),
        part.during(),
    );
    d.play(GAME, &part);
    d.look(&part);
    assert_eq!(d.suggested(GAME).len(), 1);
}

#[test]
fn a_part_noted_during_the_second_look_is_kept() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let roaming = d.tree.windows_dirs().roaming_app_data;
    touch(&roaming.join("Premier/a.sav"), part.during());
    d.play(GAME, &part);
    let again = Part {
        start: part.after(200),
        end: part.after(400),
    };
    touch(&roaming.join("Second/b.sav"), again.start + Duration::from_secs(20));
    let games = d.scan();
    let game = games.iter().find(|g| g.key.to_string() == GAME).unwrap().clone();
    let done = std::cell::Cell::new(false);
    let between = |_: &DetectedGame| {
        if !done.replace(true) {
            let walked = walk(
                &d.state,
                &d.host,
                &game,
                again.start,
                again.end,
                again.after(10),
                WalkLimits::default(),
            );
            record_part(&d.state, &game.key, walked, again.end).unwrap();
        }
        false
    };
    second_look(
        &d.state,
        &d.host,
        &games,
        &between,
        part.end + SECOND_LOOK + Duration::from_secs(5),
    )
    .unwrap();
    let line = describe(&d.state, &d.game(GAME)).unwrap();
    assert!(line.contains("Second") && line.contains("2 partie(s)"), "{line}");
}

#[cfg(unix)]
#[test]
fn a_folder_or_a_parent_replaced_by_a_link_is_dropped() {
    for parent in [false, true] {
        let d = Device::windows();
        let part = Part::hour_ago();
        let dirs = d.tree.windows_dirs();
        let private = dirs.documents.join("Prive");
        let own = dirs.local_app_data.join("Studio/Hollow Dream");
        touch(&own.join("a.sav"), part.during());
        touch(
            &private.join("Hollow Dream/secret.txt"),
            part.start - Duration::from_secs(9_000),
        );
        d.play(GAME, &part);
        let (from, to) = if parent {
            (dirs.local_app_data.join("Studio"), private.clone())
        } else {
            (own.clone(), private.join("Hollow Dream"))
        };
        fs::rename(&from, dirs.local_app_data.join("Ancien")).unwrap();
        std::os::unix::fs::symlink(&to, &from).unwrap();
        d.look(&part);
        assert!(d.suggested(GAME).is_empty(), "parent : {parent}");
        assert!(d.game(GAME).files.is_empty());
    }
}

#[test]
fn a_publisher_named_like_the_game_is_not_taken_whole() {
    let d = Device::windows();
    let low = d.tree.windows_dirs().local_app_data_low;
    write_files(
        &low.join("Rusty Lake"),
        &[
            ("Rusty Lake Hotel/b.sav", b"autre jeu"),
            ("Rusty Lake Roots/c.sav", b"autre jeu"),
        ],
    );
    d.tree.game(NAMED_ID, "Rusty Lake", None);
    part_of(&d, NAMED, &[low.join("Rusty Lake/Rusty Lake/a.sav")]);
    let found = d.suggested(NAMED);
    assert_eq!(
        found[0].pattern, "<winLocalAppDataLow>/Rusty Lake/Rusty Lake",
        "{found:?}"
    );
}

#[test]
#[ignore = "mesure du coût sur un gros profil simulé"]
fn cost_on_a_large_profile() {
    let d = Device::windows();
    let part = Part::hour_ago();
    let dirs = d.tree.windows_dirs();
    for (root, count) in [
        (dirs.local_app_data.clone(), 400),
        (dirs.roaming_app_data.clone(), 300),
        (dirs.documents.clone(), 300),
    ] {
        for i in 0..count {
            let names: Vec<String> = (0..40).map(|f| format!("p{i}/sous/f{f}.dat")).collect();
            let files: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b"x"[..])).collect();
            write_files(&root.join("Programme"), &files);
        }
    }
    touch(&dirs.roaming_app_data.join("Cible/partie.sav"), part.during());
    let game = d.game(GAME);
    let walked = walk(
        &d.state,
        &d.host,
        &game,
        part.start,
        part.end,
        part.after(10),
        WalkLimits::default(),
    );
    eprintln!("COUT {:?} dossiers {:?}", walked.stats, walked.folders());
}

#[cfg(unix)]
#[test]
fn a_game_folder_reached_under_two_names_is_proposed_once() {
    let tmp = tempfile::tempdir().unwrap();
    let disk = tmp.path().join("disque");
    fs::create_dir_all(&disk).unwrap();
    let link = tmp.path().join("lien");
    std::os::unix::fs::symlink(&disk, &link).unwrap();
    let tree = SteamTree::windows(&link);
    let host = Host::Windows(tree.windows_dirs());
    let state = LocalState::open(&tree.windows_dirs().roaming_app_data.join("SaveSync")).unwrap();
    let d = Device::with(tmp, tree, host, state);
    let install = disk.join("C/Users/Ana/AppData/Local/Programs/Hollow");
    write_files(&install, &[("Hollow.exe", b"MZ")]);
    let exe = install.join("Hollow.exe");
    d.tree
        .shortcut(12_345, 3_000_000_021, "Hollow", &exe.display().to_string());
    let part = Part::hour_ago();
    touch(&install.join("Saves/a.sav"), part.during());
    d.play("nonsteam:hollow", &part);
    d.look(&part);
    let found = d.suggested("nonsteam:hollow");
    let shown: Vec<(&Path, &str)> = found.iter().map(|s| (s.folder.as_path(), s.pattern.as_str())).collect();
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(found[0].pattern, "<base>/Saves");
    assert!(has_suggestions(&d.state, &d.game("nonsteam:hollow")));
}
