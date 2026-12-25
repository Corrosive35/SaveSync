use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};

use super::option::{fits, refreshed};
use super::write::{BACKUP_SUFFIX, TEMP_SUFFIX, sibling};
use super::*;
use crate::detect::LinuxDirs;
use crate::detect::vdf::{Table, Value, write_binary};

const ACCOUNT: u32 = 5;
const OTHER: u32 = 6;
const LAUNCHER: &str = "/home/deck/.local/share/savesync/bin/savesync-run";

fn localconfig(apps: &[(u32, Option<&str>)]) -> String {
    let mut out = String::from(
        "\"UserLocalConfigStore\"\n{\n\t\"Software\"\n\t{\n\t\t\"Valve\"\n\t\t{\n\t\t\t\"Steam\"\n\t\t\t{\n\t\t\t\t\"apps\"\n\t\t\t\t{\n",
    );
    for (appid, options) in apps {
        out.push_str(&format!(
            "\t\t\t\t\t\"{appid}\"\n\t\t\t\t\t{{\n\t\t\t\t\t\t\"LastPlayed\"\t\t\"1\"\n"
        ));
        if let Some(options) = options {
            out.push_str(&format!(
                "\t\t\t\t\t\t\"LaunchOptions\"\t\t\"{}\"\n",
                options.replace('"', "\\\"")
            ));
        }
        out.push_str("\t\t\t\t\t}\n");
    }
    out.push_str("\t\t\t\t}\n\t\t\t}\n\t\t}\n\t}\n\t\"friends\"\n\t{\n\t}\n}\n");
    out
}

fn login(root: &Path, other_stamp: u64) {
    let users = [(ACCOUNT, "1", 1), (OTHER, "0", other_stamp)]
        .iter()
        .map(|(account, recent, stamp)| {
            format!(
                "\t\"{}\"\n\t{{\n\t\t\"MostRecent\"\t\t\"{recent}\"\n\t\t\"Timestamp\"\t\t\"{stamp}\"\n\t}}\n",
                STEAM_ID64_BASE + u64::from(*account)
            )
        })
        .collect::<String>();
    fs::write(
        root.join("config/loginusers.vdf"),
        format!("\"users\"\n{{\n{users}}}\n"),
    )
    .unwrap();
}

struct Tree {
    _dir: tempfile::TempDir,
    root: PathBuf,
    home: PathBuf,
    state: LocalState,
    log: Log,
}

impl Tree {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let root = home.join(".local/share/Steam");
        fs::create_dir_all(root.join("config")).unwrap();
        fs::create_dir_all(root.join("steamapps")).unwrap();
        login(&root, 4_000_000_000);
        for account in [ACCOUNT, OTHER] {
            fs::create_dir_all(config_dir(&root, account)).unwrap();
        }
        let state = LocalState::open(&dir.path().join("state")).unwrap();
        state.set_auto_options(true).unwrap();
        let log = Log::named(dir.path(), "launch.log");
        Self {
            root,
            home,
            state,
            log,
            _dir: dir,
        }
    }

    fn write_config(&self, account: u32, apps: &[(u32, Option<&str>)]) {
        fs::write(file_of(&self.root, account, Kind::Steam), localconfig(apps)).unwrap();
    }

    fn config(&self, account: u32) -> String {
        fs::read_to_string(file_of(&self.root, account, Kind::Steam)).unwrap()
    }

    fn options(&self, account: u32, appid: u32) -> String {
        let known = text::read(&self.config(account)).unwrap();
        known
            .into_iter()
            .find(|(id, _)| *id == appid)
            .map(|(_, v)| v)
            .unwrap_or_default()
    }

    fn host(&self) -> Host {
        Host::Linux(LinuxDirs::under_home(&self.home, "deck"))
    }

    fn with<T>(&self, open: bool, run: impl FnOnce(&Context<'_>) -> T) -> T {
        let steam_open = move || open;
        run(&Context {
            state: &self.state,
            home: &self.home,
            launcher: PathBuf::from(LAUNCHER),
            steam_open: &steam_open,
            log: &self.log,
        })
    }

    fn uninstall(&self, open: bool) -> Result<usize, RemoveError> {
        let roots = [self.root.clone()];
        self.with(open, |c| remove_everywhere(c, &self.host(), &roots, Removal::Uninstall))
            .unwrap()
    }

    /// Date du fichier, en secondes par rapport à maintenant.
    fn age(&self, seconds: i64) {
        let file = fs::File::options()
            .write(true)
            .open(file_of(&self.root, ACCOUNT, Kind::Steam))
            .unwrap();
        let now = std::time::SystemTime::now();
        let shift = std::time::Duration::from_secs(seconds.unsigned_abs());
        file.set_modified(if seconds < 0 { now - shift } else { now + shift })
            .unwrap();
    }

    fn steam(&self, appid: u32) -> Candidate {
        Candidate {
            root: self.root.clone(),
            appid,
            kind: Kind::Steam,
        }
    }

    fn apply(&self, candidates: &[Candidate], open: bool) -> Applied {
        self.with(open, |c| apply(c, candidates)).unwrap()
    }

    fn remove_all(&self, open: bool) -> Result<usize, RemoveError> {
        self.with(open, |c| remove_all(c, std::slice::from_ref(&self.root)))
            .unwrap()
    }
}

fn ours(original: &str) -> String {
    compose(original, Path::new(LAUNCHER))
}

#[test]
fn the_option_wraps_the_existing_one() {
    let launcher = Path::new("/a b/savesync-run");
    assert_eq!(compose("", launcher), "\"/a b/savesync-run\" %command%");
    assert_eq!(compose("-novid", launcher), "\"/a b/savesync-run\" %command% -novid");
    assert_eq!(
        compose("gamemoderun %command% -x", launcher),
        "gamemoderun \"/a b/savesync-run\" %command% -x"
    );
    for original in [
        "",
        "-novid",
        "gamemoderun %command% -x",
        "WINEDLLOVERRIDES=\"a=n\" %command%",
    ] {
        let value = compose(original, launcher);
        assert!(is_ours(&value), "{value}");
        assert_eq!(strip(&value), original);
    }
    assert!(!is_ours("-novid"));
    assert!(is_ours(
        "\"C:\\Users\\x\\AppData\\Local\\SaveSync\\savesync-run.exe\" %command%"
    ));
}

#[test]
fn the_old_manual_option_is_recognized() {
    let old = "\"/home/deck/Applications/SaveSync.AppImage\" run -- %command% -novid";
    assert!(is_legacy(old));
    assert!(!is_ours(old));
    assert_eq!(strip(old), "-novid");
    assert_eq!(strip("\"/opt/savesync/savesync\" run -- %command%"), "");
    for (old, stripped) in [
        ("savesync run -- %command%", ""),
        ("savesync run Celeste -- %command% -x", "-x"),
        ("A=1 /opt/SaveSync-0.2.AppImage run -- %command%", "A=1 %command%"),
        (
            r#""C:\Users\Jean Dupont\AppData\Local\SaveSync\SaveSync.exe" run -- %command%"#,
            "",
        ),
    ] {
        assert!(is_legacy(old) && !is_ours(old), "{old}");
        assert_eq!(strip(old), stripped);
    }
    for other in [
        "\"/usr/bin/gamemoderun\" run -- %command%",
        "flatpak run savesync -- %command%",
        "savesync run -- /jeu",
        "/opt/savesync/outil run -- %command%",
    ] {
        assert!(!is_legacy(other), "{other}");
    }
}

/// L'option du README 0.2, que l'utilisateur a pu coller lui-même.
#[test]
fn the_old_manual_option_survives_the_setting() {
    let tree = Tree::new();
    let app = tree.home.join("SaveSync.AppImage");
    fs::write(&app, "").unwrap();
    let manual = format!("\"{}\" run -- %command% -novid", app.display());
    tree.write_config(
        ACCOUNT,
        &[(10, Some(&manual)), (20, Some("savesync run -- %command%")), (30, None)],
    );
    let before = tree.config(ACCOUNT);
    let roots = [tree.root.clone()];
    let switch_off = || tree.with(false, |c| remove_ours(c, &roots)).unwrap();
    let games = [tree.steam(10), tree.steam(20), tree.steam(30)];

    tree.state.set_auto_options(false).unwrap();
    assert!(!in_place(&tree.state, &roots).unwrap());
    assert_eq!(tree.apply(&games, false), Applied::default());
    assert_eq!(switch_off(), Ok(0));
    assert_eq!(tree.config(ACCOUNT), before, "réglage coupé, rien ne bouge");

    // Une option posée par SaveSync part, celles de l'utilisateur restent.
    tree.write_config(
        ACCOUNT,
        &[
            (10, Some(&manual)),
            (20, Some("savesync run -- %command%")),
            (30, Some(&ours(""))),
        ],
    );
    assert_eq!(switch_off(), Ok(1));
    assert_eq!(tree.options(ACCOUNT, 10), manual);
    assert_eq!(tree.options(ACCOUNT, 20), "savesync run -- %command%");
    assert_eq!(tree.options(ACCOUNT, 30), "");

    tree.state.set_auto_options(true).unwrap();
    assert_eq!(tree.apply(&games, false).written, 3);
    assert_eq!(tree.options(ACCOUNT, 10), ours("-novid"), "un seul appel à SaveSync");
    assert_eq!(tree.options(ACCOUNT, 20), ours(""));
    assert_eq!(switch_off(), Ok(3));
    assert_eq!(tree.options(ACCOUNT, 10), manual, "rendue telle quelle");
    assert_eq!(tree.options(ACCOUNT, 20), "savesync run -- %command%");

    tree.apply(&games, false);
    fs::remove_file(&app).unwrap();
    switch_off().unwrap();
    assert_eq!(tree.options(ACCOUNT, 10), "-novid", "elle ne lancerait plus le jeu");

    assert_eq!(tree.remove_all(false), Ok(1), "tout retirer, à la demande");
    assert_eq!(tree.options(ACCOUNT, 20), "");
}

/// SaveSync désinstallé, une option collée à la main empêcherait le jeu de démarrer.
#[test]
fn uninstalling_also_takes_the_old_manual_option() {
    let tree = Tree::new();
    tree.write_config(ACCOUNT, &[(10, Some("savesync run -- %command% -x")), (20, Some("-y"))]);
    tree.apply(&[tree.steam(10)], false);
    assert_eq!(tree.uninstall(false), Ok(1));
    assert_eq!(tree.options(ACCOUNT, 10), "-x");
    assert_eq!(tree.options(ACCOUNT, 20), "-y");
}

#[test]
fn the_setting_only_rules_what_goes_through_the_launcher() {
    let tree = Tree::new();
    for (choice, through_launcher) in [("", false), ("false", false), ("true", true)] {
        tree.state.set_setting("launch.auto_options", choice).unwrap();
        assert!(retrieves(&tree.state, false), "option collée à la main");
        assert_eq!(retrieves(&tree.state, true), through_launcher);
    }
}

#[test]
fn steam_closed_the_option_is_set_and_existing_options_are_kept() {
    let tree = Tree::new();
    tree.write_config(
        ACCOUNT,
        &[(10, None), (20, Some("-novid")), (30, Some("PROTON_LOG=1 %command%"))],
    );
    let before = tree.config(ACCOUNT);
    let applied = tree.apply(&[tree.steam(10), tree.steam(20), tree.steam(30)], false);
    assert_eq!(applied.written, 3);
    assert_eq!(tree.options(ACCOUNT, 10), ours(""));
    assert_eq!(tree.options(ACCOUNT, 20), ours("-novid"));
    assert_eq!(tree.options(ACCOUNT, 30), ours("PROTON_LOG=1 %command%"));
    let backup = sibling(&file_of(&tree.root, ACCOUNT, Kind::Steam), BACKUP_SUFFIX);
    assert_eq!(fs::read_to_string(backup).unwrap(), before);
    assert_eq!(
        tree.state.launch_option(ACCOUNT, 20).unwrap().unwrap().original,
        "-novid"
    );

    let again = tree.apply(&[tree.steam(10), tree.steam(20), tree.steam(30)], false);
    assert_eq!(again, Applied::default(), "rien à refaire");
}

#[test]
fn steam_open_nothing_is_written() {
    let tree = Tree::new();
    tree.write_config(ACCOUNT, &[(10, Some("-x"))]);
    let before = tree.config(ACCOUNT);
    let applied = tree.apply(&[tree.steam(10)], true);
    assert_eq!(applied.waiting, 1);
    assert_eq!(tree.config(ACCOUNT), before);
    assert!(tree.state.launch_options().unwrap().is_empty());
}

#[test]
fn steam_opening_during_the_write_aborts_it() {
    let tree = Tree::new();
    tree.write_config(ACCOUNT, &[(10, Some("-x"))]);
    let before = tree.config(ACCOUNT);
    let calls = Cell::new(0);
    let steam_open = || {
        calls.set(calls.get() + 1);
        calls.get() > 1
    };
    let applied = apply(
        &Context {
            state: &tree.state,
            home: &tree.home,
            launcher: PathBuf::from(LAUNCHER),
            steam_open: &steam_open,
            log: &tree.log,
        },
        &[tree.steam(10)],
    )
    .unwrap();
    assert_eq!(applied.waiting, 1);
    assert_eq!(tree.config(ACCOUNT), before);
    let left = fs::read_dir(config_dir(&tree.root, ACCOUNT))
        .unwrap()
        .filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().ends_with(TEMP_SUFFIX));
    assert_eq!(left.count(), 0);
}

#[test]
fn an_option_removed_by_hand_is_never_set_again_until_reinstated() {
    let tree = Tree::new();
    tree.write_config(ACCOUNT, &[(10, None), (20, None)]);
    tree.apply(&[tree.steam(10), tree.steam(20)], false);
    tree.write_config(ACCOUNT, &[(10, Some("-novid")), (20, Some(&ours("")))]);
    let applied = tree.apply(&[tree.steam(10), tree.steam(20)], false);
    assert_eq!(applied.refused, 1);
    assert_eq!(tree.options(ACCOUNT, 10), "-novid");
    assert_eq!(
        tree.state.launch_option(ACCOUNT, 10).unwrap().unwrap().state,
        OptionState::Refused
    );
    assert_eq!(tree.apply(&[tree.steam(10), tree.steam(20)], false).written, 0);

    reinstate(&tree.state, 10).unwrap();
    tree.apply(&[tree.steam(10), tree.steam(20)], false);
    assert_eq!(tree.options(ACCOUNT, 10), ours("-novid"));
}

#[test]
fn options_lost_on_every_game_are_set_again() {
    let tree = Tree::new();
    tree.write_config(ACCOUNT, &[(10, None), (20, Some("-x"))]);
    tree.apply(&[tree.steam(10), tree.steam(20)], false);
    tree.write_config(ACCOUNT, &[(10, None), (20, Some("-x"))]);
    let applied = tree.apply(&[tree.steam(10), tree.steam(20)], false);
    assert_eq!((applied.written, applied.refused), (2, 0));
    assert_eq!(tree.options(ACCOUNT, 20), ours("-x"));
}

#[test]
fn the_old_manual_option_is_converted() {
    let tree = Tree::new();
    tree.write_config(
        ACCOUNT,
        &[(10, Some("\"/opt/SaveSync.AppImage\" run -- %command% -novid"))],
    );
    tree.apply(&[tree.steam(10)], false);
    assert_eq!(tree.options(ACCOUNT, 10), ours("-novid"));
}

#[test]
fn removing_everything_restores_the_original_options_exactly() {
    let tree = Tree::new();
    tree.write_config(
        ACCOUNT,
        &[(10, None), (20, Some("-novid")), (30, Some("PROTON_LOG=1 %command%"))],
    );
    tree.write_config(OTHER, &[(10, Some("-y"))]);
    let all = [tree.steam(10), tree.steam(20), tree.steam(30)];
    tree.apply(&all, false);
    assert!(
        is_ours(&tree.options(OTHER, 10)),
        "compte connecté depuis l'installation"
    );

    assert_eq!(tree.remove_all(true), Err(RemoveError::SteamOpen));
    assert_eq!(tree.remove_all(false), Ok(6));
    assert_eq!(tree.options(ACCOUNT, 10), "");
    assert_eq!(tree.options(ACCOUNT, 20), "-novid");
    assert_eq!(tree.options(ACCOUNT, 30), "PROTON_LOG=1 %command%");
    assert_eq!(tree.options(OTHER, 10), "-y");
    assert_eq!(tree.options(OTHER, 20), "");
    assert!(tree.state.launch_options().unwrap().is_empty());
}

#[test]
fn an_old_account_is_left_alone() {
    let tree = Tree::new();
    login(&tree.root, 1);
    tree.write_config(ACCOUNT, &[(10, None)]);
    tree.write_config(OTHER, &[(10, None)]);
    let other_before = tree.config(OTHER);
    tree.apply(&[tree.steam(10)], false);
    assert_eq!(
        tree.config(OTHER),
        other_before,
        "connecté avant SaveSync, jamais le plus récent"
    );
    assert!(is_ours(&tree.options(ACCOUNT, 10)));
}

#[test]
fn shortcuts_get_the_option_too() {
    let tree = Tree::new();
    let entry = Table(vec![
        ("appid".into(), Value::Int(-5)),
        ("AppName".into(), Value::Str("Jeu".into())),
        ("Exe".into(), Value::Str("/jeu".into())),
    ]);
    let path = file_of(&tree.root, ACCOUNT, Kind::Shortcut);
    fs::write(
        &path,
        write_binary(&Table(vec![(
            "shortcuts".into(),
            Value::Table(Table(vec![("0".into(), Value::Table(entry))])),
        )])),
    )
    .unwrap();
    let appid = (-5_i32).cast_unsigned();
    tree.apply(
        &[Candidate {
            root: tree.root.clone(),
            appid,
            kind: Kind::Shortcut,
        }],
        false,
    );
    assert_eq!(binary::read(&fs::read(&path).unwrap()).unwrap(), [(appid, ours(""))]);
}

#[test]
fn a_sandboxed_steam_gets_nothing() {
    let tree = Tree::new();
    let root = tree.home.join(".var/app/com.valvesoftware.Steam/data/Steam");
    fs::create_dir_all(config_dir(&root, ACCOUNT)).unwrap();
    fs::write(file_of(&root, ACCOUNT, Kind::Steam), localconfig(&[(10, None)])).unwrap();
    let before = fs::read_to_string(file_of(&root, ACCOUNT, Kind::Steam)).unwrap();
    tree.apply(
        &[Candidate {
            root: root.clone(),
            appid: 10,
            kind: Kind::Steam,
        }],
        false,
    );
    assert_eq!(
        fs::read_to_string(file_of(&root, ACCOUNT, Kind::Steam)).unwrap(),
        before
    );
}

#[test]
fn nothing_is_written_until_the_user_asks_for_it() {
    let tree = Tree::new();
    let fresh = LocalState::open(&tree.home.join("neuf")).unwrap();
    assert!(!fresh.auto_options().unwrap(), "coupé par défaut");
    assert_eq!(fresh.auto_options_choice().unwrap(), None);
    tree.write_config(ACCOUNT, &[(10, None)]);
    let before = tree.config(ACCOUNT);
    for set in [
        |s: &LocalState| s.set_auto_options(false),
        |s: &LocalState| s.set_setting("launch.auto_options", ""),
    ] {
        set(&tree.state).unwrap();
        assert_eq!(tree.apply(&[tree.steam(10)], false), Applied::default());
        assert_eq!(tree.config(ACCOUNT), before);
    }
}

/// Option très répandue pour changer le programme lancé.
const EVAL: &str = r#"eval $(echo "%command%" | sed "s/Launcher.exe/Game.exe/")"#;

#[test]
fn our_part_is_recognized_wherever_it_is() {
    let launcher = Path::new(LAUNCHER);
    let value = compose(EVAL, launcher);
    assert!(is_ours(&value), "{value}");
    assert_eq!(strip(&value), EVAL);
    for (value, stripped) in [
        (format!("\"{LAUNCHER}\" mangohud %command%"), "mangohud %command%"),
        (
            format!("A=\"b c\" \"{LAUNCHER}\" %command% -x"),
            "A=\"b c\" %command% -x",
        ),
        (format!("{LAUNCHER} %command%"), ""),
        (format!("bash -c '{LAUNCHER} %command%'"), "bash -c '%command%'"),
        (format!("%command% \"{LAUNCHER}\""), ""),
        (format!("\"{LAUNCHER}\" \"{LAUNCHER}\" %command% -x"), "-x"),
        (
            r#""C:\Users\Jean Dupont\AppData\Local\SaveSyncLauncher\savesync-run.exe" %command%"#.to_owned(),
            "",
        ),
    ] {
        assert!(is_ours(&value), "{value}");
        assert_eq!(strip(&value), stripped);
    }
    for other in [
        "savesync-run %command%",
        "\"/opt/savesync-run.sh\" %command%",
        "\"/opt/savesync-runner\" %command%",
        "echo savesync-run",
    ] {
        assert!(!is_ours(other), "{other}");
    }
}

#[test]
fn a_moved_launcher_is_replaced_in_place_and_never_stacked() {
    let launcher = Path::new(LAUNCHER);
    let old = "/ancien/savesync-run";
    for (value, wanted) in [
        (
            format!("A=1 \"{old}\" mangohud %command% -x"),
            format!("A=1 \"{LAUNCHER}\" mangohud %command% -x"),
        ),
        (format!("\"{old}\" \"{LAUNCHER}\" %command%"), ours("")),
        (
            compose(&compose(EVAL, launcher), Path::new(old)),
            compose(EVAL, launcher),
        ),
        (format!("\"{old}\" -novid"), ours("-novid")),
        (compose(EVAL, launcher), compose(EVAL, launcher)),
    ] {
        assert_eq!(refreshed(&value, launcher), wanted);
    }
}

#[test]
fn a_path_that_quotes_would_cut_is_left_alone() {
    let spaced = Path::new("/home/jean dupont/bin/savesync-run");
    assert!(!fits(EVAL, spaced));
    assert!(fits(EVAL, Path::new(LAUNCHER)));
    assert!(fits("A=\"b\" %command%", spaced));
    assert!(fits("-novid", spaced));
    let decided = decide(&BTreeMap::new(), &[(10, EVAL.to_owned())], spaced);
    assert_eq!(decided, [(10, Decision::Nothing)]);
}

/// Steam remplace `%command%` puis confie la ligne au shell.
#[cfg(unix)]
#[test]
fn the_composed_option_starts_the_game_in_a_shell() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::Linux(LinuxDirs::under_home(dir.path(), "deck"));
    let launcher = install_launcher(&host, Path::new("/nulle/part"), None).unwrap();
    let game = dir.path().join("Game.exe");
    script(&game, "echo \"$@\"; exit 5");
    let command = format!("'{}' -a 'deux mots'", dir.path().join("Launcher.exe").display());
    for option in [EVAL, "A=1 %command% -b", "bash -c \"%command%\""] {
        let line = compose(option, &launcher).replace("Launcher.exe", "Game.exe");
        let line = line.replace("%command%", &command.replace("Launcher.exe", "Game.exe"));
        let output = std::process::Command::new("bash").args(["-c", &line]).output().unwrap();
        assert_eq!(output.status.code(), Some(5), "{line}");
        assert!(output.stdout.starts_with(b"-a deux mots"), "{line}");
    }
}

#[test]
fn an_option_with_the_command_between_quotes_is_given_back() {
    let tree = Tree::new();
    tree.write_config(ACCOUNT, &[(10, Some(EVAL)), (20, None)]);
    let before = tree.config(ACCOUNT);
    let games = [tree.steam(10), tree.steam(20)];
    assert_eq!(tree.apply(&games, false).written, 2);
    assert_eq!(tree.apply(&games, false), Applied::default(), "reconnue");
    reinstate(&tree.state, 10).unwrap();
    tree.apply(&games, false);
    assert_eq!(
        tree.config(ACCOUNT).matches("savesync-run").count(),
        2,
        "un lanceur par jeu"
    );
    assert_eq!(tree.remove_all(false), Ok(2));
    assert_eq!(tree.options(ACCOUNT, 10), EVAL);
    assert_eq!(
        tree.config(ACCOUNT)
            .replace("\t\t\t\t\t\t\"LaunchOptions\"\t\t\"\"\n", ""),
        before
    );
}

#[test]
fn removing_also_takes_what_is_not_in_the_database() {
    let tree = Tree::new();
    tree.write_config(
        ACCOUNT,
        &[
            (10, Some(&format!("\"{LAUNCHER}\" mangohud %command%"))),
            (20, Some(&ours("-novid"))),
            (30, Some("\"/opt/SaveSync.AppImage\" run -- %command% -x")),
            (40, Some("-w")),
        ],
    );
    tree.write_config(OTHER, &[(50, Some(&ours("")))]);
    assert!(in_place(&tree.state, std::slice::from_ref(&tree.root)).unwrap());
    assert_eq!(tree.remove_all(false), Ok(4));
    assert_eq!(tree.options(ACCOUNT, 10), "mangohud %command%");
    assert_eq!(tree.options(ACCOUNT, 20), "-novid");
    assert_eq!(tree.options(ACCOUNT, 30), "-x");
    assert_eq!(tree.options(ACCOUNT, 40), "-w");
    assert_eq!(tree.options(OTHER, 50), "");
    assert!(!in_place(&tree.state, std::slice::from_ref(&tree.root)).unwrap());
}

/// Mode Jeu : le plugin vient de poser l'option du jeu 20, Steam ne l'a pas encore écrite sur le disque.
#[test]
fn an_option_not_yet_written_by_steam_is_not_a_refusal() {
    let tree = Tree::new();
    tree.write_config(ACCOUNT, &[(10, None), (20, None)]);
    let games = [tree.steam(10), tree.steam(20)];
    tree.apply(&games[..1], false);
    tree.age(-60);
    let posed = Decision::Write {
        original: String::new(),
        value: ours(""),
    };
    record(&tree.state, ACCOUNT, 20, &posed).unwrap();
    let state = || tree.state.launch_option(ACCOUNT, 20).unwrap().unwrap().state;
    tree.apply(&games, true);
    assert_eq!(state(), OptionState::Set, "Steam ouvert");

    assert_eq!(tree.apply(&games, false).written, 1, "Steam arrêté avant de l'écrire");
    assert_eq!(state(), OptionState::Set);

    tree.write_config(ACCOUNT, &[(10, Some(&ours(""))), (20, None)]);
    tree.age(60);
    tree.apply(&games, true);
    assert_eq!(state(), OptionState::Set, "attend que Steam soit fermé");
    tree.apply(&games, false);
    assert_eq!(state(), OptionState::Refused);
}

#[test]
fn an_unchanged_file_is_not_read_again() {
    let tree = Tree::new();
    let cache = Cache::default();
    let games = [tree.steam(10)];
    let pass = |open| tree.with(open, |c| apply_cached(c, &games, &cache)).unwrap();
    tree.write_config(ACCOUNT, &[(10, None)]);
    assert_eq!(pass(true).waiting, 1);
    assert_eq!(pass(true).waiting, 1, "toujours en attente");
    assert_eq!(pass(false).written, 1);
    assert_eq!(pass(false), Applied::default());

    let path = file_of(&tree.root, ACCOUNT, Kind::Steam);
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    let config = tree.config(ACCOUNT);
    fs::write(&path, config.replace("savesync-run", "savesync-xyz")).unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    let probed = Cell::new(false);
    let steam_open = || {
        probed.set(true);
        false
    };
    let context = Context {
        state: &tree.state,
        home: &tree.home,
        launcher: PathBuf::from(LAUNCHER),
        steam_open: &steam_open,
        log: &tree.log,
    };
    assert_eq!(apply_cached(&context, &games, &cache).unwrap(), Applied::default());
    assert!(!probed.get(), "la liste des processus n'est pas lue pour rien");
    // Sur un disque lent, l'option est notée bien après la date du fichier : seule une date nettement plus récente
    // est un refus.
    tree.age(60);
    assert_eq!(apply(&context, &games).unwrap().refused, 1, "relu sans mémoire");
}

#[test]
fn another_writer_is_never_joined() {
    let tree = Tree::new();
    tree.write_config(ACCOUNT, &[(10, None)]);
    let held = write::lock(&tree.state).unwrap().unwrap();
    assert_eq!(tree.apply(&[tree.steam(10)], false), Applied::default());
    assert_eq!(tree.remove_all(false), Err(RemoveError::Busy));
    drop(held);
    assert_eq!(tree.apply(&[tree.steam(10)], false).written, 1);
}

#[cfg(unix)]
#[test]
fn links_modes_and_leftovers_are_handled() {
    use std::os::unix::fs::PermissionsExt;
    let tree = Tree::new();
    tree.write_config(ACCOUNT, &[(10, None)]);
    let path = file_of(&tree.root, ACCOUNT, Kind::Steam);
    let real = tree.home.join("partage.vdf");
    fs::rename(&path, &real).unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
    std::os::unix::fs::symlink(&real, &path).unwrap();
    let left = sibling(&real, &format!(".1-0{TEMP_SUFFIX}"));
    fs::write(&left, "coupé").unwrap();
    assert_eq!(tree.apply(&[tree.steam(10)], false).written, 1);
    assert!(fs::symlink_metadata(&path).unwrap().is_symlink());
    assert_eq!(fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(!left.exists());
}

fn read_only(path: &Path, wanted: bool) {
    let mut permissions = fs::metadata(path).unwrap().permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(wanted);
    fs::set_permissions(path, permissions).unwrap();
}

#[test]
fn a_partial_removal_is_reported_and_the_launcher_stays() {
    let tree = Tree::new();
    tree.write_config(ACCOUNT, &[(10, None), (20, Some("-x"))]);
    tree.write_config(OTHER, &[(10, None)]);
    tree.apply(&[tree.steam(10), tree.steam(20)], false);
    let launcher = install_launcher(&tree.host(), Path::new("/opt/savesync"), None).unwrap();
    let locked = file_of(&tree.root, ACCOUNT, Kind::Steam);
    read_only(&locked, true);
    let partial = RemoveError::Partial { removed: 2, failed: 2 };
    assert_eq!(tree.uninstall(false), Err(partial));
    assert!(launcher.exists(), "des options le visent encore");
    assert_eq!(tree.options(OTHER, 10), "");
    assert_eq!(tree.state.launch_options().unwrap().len(), 2);

    read_only(&locked, false);
    assert_eq!(tree.uninstall(false), Ok(2));
    assert!(!launcher.exists());
    assert_eq!(tree.options(ACCOUNT, 20), "-x");
}

#[test]
fn uninstalling_never_changes_the_choices_of_the_user() {
    let tree = Tree::new();
    tree.write_config(ACCOUNT, &[(10, None), (20, None), (30, None)]);
    let games = [tree.steam(10), tree.steam(20), tree.steam(30)];
    tree.apply(&games, false);
    tree.write_config(ACCOUNT, &[(10, None), (20, Some(&ours(""))), (30, Some(&ours("")))]);
    tree.apply(&games, false);
    let launcher = install_launcher(&tree.host(), Path::new("/opt/savesync"), None).unwrap();

    assert_eq!(tree.uninstall(true), Err(RemoveError::SteamOpen));
    assert!(launcher.exists() && is_ours(&tree.options(ACCOUNT, 20)));

    assert_eq!(tree.uninstall(false), Ok(2));
    assert!(!launcher.exists() && !launcher.with_file_name(TARGET_FILE).exists());
    assert_eq!(tree.state.auto_options_choice().unwrap(), Some(true));
    assert_eq!(tree.apply(&games, false), Applied::default(), "app encore ouverte");

    tree.state.set_options_paused(false).unwrap();
    assert_eq!(tree.apply(&games, false).written, 2, "réinstallée");
    assert_eq!(tree.options(ACCOUNT, 10), "", "le refus est gardé");
}

#[test]
fn switching_off_changes_nothing_while_steam_is_open() {
    let tree = Tree::new();
    tree.write_config(ACCOUNT, &[(10, None)]);
    tree.apply(&[tree.steam(10)], false);
    let roots = [tree.root.clone()];
    let switch_off = |open| {
        tree.with(open, |c| {
            remove_everywhere(c, &tree.host(), &roots, Removal::SwitchedOff).unwrap()
        })
    };
    assert_eq!(switch_off(true), Err(RemoveError::SteamOpen));
    assert!(tree.state.auto_options().unwrap());
    assert_eq!(switch_off(false), Ok(1));
    assert_eq!(tree.state.auto_options_choice().unwrap(), Some(false));
    assert!(!tree.state.options_removal().unwrap());
}

#[cfg(unix)]
fn script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn the_launcher_trusts_the_witness_and_nothing_else() {
    use std::process::Command;
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("un dossier");
    let host = Host::Linux(LinuxDirs::under_home(&home, "deck"));
    let (app, seen, game) = (home.join("l'app"), dir.path().join("vu"), home.join("le jeu"));
    fs::create_dir(&home).unwrap();
    script(
        &game,
        &format!(
            "echo \"$# $2 [$SAVESYNC_GAME_STARTED]\" >> '{}'; exit $1",
            seen.display()
        ),
    );
    let launcher = install_launcher(&host, &app, None).unwrap();
    assert_eq!(launcher, home.join(".local/share/savesync/bin/savesync-run"));
    let play = |code: &str| {
        let _ = fs::remove_file(&seen);
        let status = Command::new(&launcher)
            .arg(&game)
            .args([code, "deux mots"])
            .status()
            .unwrap();
        let left = fs::read_dir(launcher.parent().unwrap()).unwrap().count();
        assert_eq!(left, 2, "témoin effacé");
        (status.code(), fs::read_to_string(&seen).unwrap_or_default())
    };
    let once = "2 deux mots []\n".to_owned();

    for code in ["0", "1", "101", "125", "126", "127", "134", "139"] {
        script(&app, &format!("exit {code}"));
        assert_eq!(play("7"), (Some(7), once.clone()), "SaveSync sort en {code}");
    }
    script(&app, "kill -9 $$");
    assert_eq!(play("7"), (Some(7), once.clone()));

    let relay = "w=$SAVESYNC_GAME_STARTED; unset SAVESYNC_GAME_STARTED; [ \"$1 $2\" = 'run --' ] || exit 1; shift 2; \
                 : > \"$w\"; exec \"$@\"";
    script(&app, relay);
    for code in [0, 1, 125, 126, 127] {
        assert_eq!(
            play(&code.to_string()),
            (Some(code), once.clone()),
            "jeu lancé deux fois"
        );
    }

    script(&app, &format!("ulimit -c 0; {relay}"));
    let binary = fs::read("/bin/sh").unwrap();
    fs::write(&app, &binary[..1000]).unwrap();
    assert_eq!(play("3"), (Some(3), once.clone()), "app tronquée");
    fs::remove_file(&app).unwrap();
    assert_eq!(play("4"), (Some(4), once.clone()), "app absente");
    fs::create_dir(&app).unwrap();
    assert_eq!(play("4"), (Some(4), once), "l'app est un dossier");
}

#[cfg(unix)]
#[test]
fn a_witness_left_by_another_process_is_not_believed() {
    let dir = tempfile::tempdir().unwrap();
    let host = Host::Linux(LinuxDirs::under_home(dir.path(), "deck"));
    let app = dir.path().join("app");
    script(&app, "exit 1");
    let launcher = install_launcher(&host, &app, None).unwrap();
    // `exec` garde le numéro du processus : c'est celui du lanceur.
    let line = format!(
        ": > '{}'/started-$$; exec '{}' sh -c 'exit 6'",
        launcher.parent().unwrap().display(),
        launcher.display()
    );
    let status = std::process::Command::new("sh").args(["-c", &line]).status().unwrap();
    assert_eq!(status.code(), Some(6));
}

#[cfg(unix)]
#[test]
fn a_launcher_left_without_its_execution_right_is_repaired() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let host = Host::Linux(LinuxDirs::under_home(dir.path(), "deck"));
    let install = || install_launcher(&host, Path::new("/opt/savesync"), None).unwrap();
    let path = install();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    install();
    assert_eq!(fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o755);
    fs::write(&path, "#!/bin/sh\n").unwrap();
    install();
    assert!(fs::read_to_string(&path).unwrap().contains("exec \"$@\""));
}

#[test]
fn the_windows_launcher_is_outside_the_app_folder() {
    let dir = tempfile::tempdir().unwrap();
    let dirs = crate::detect::WindowsDirs::under_profile(dir.path(), dir.path(), "ana");
    let host = Host::Windows(dirs);
    let source = dir.path().join("livre.exe");
    fs::write(&source, b"MZ").unwrap();
    let launcher = install_launcher(&host, Path::new(r"C:\SaveSync\SaveSync.exe"), Some(&source)).unwrap();
    assert!(!launcher.starts_with(crate::state::default_data_dir(&host)));
    assert_eq!(fs::read(&launcher).unwrap(), b"MZ");
    remove_launcher(&host).unwrap();
    assert!(!launcher.parent().unwrap().exists());
    remove_launcher(&host).unwrap();
}

/// `tasklist` ou disque lents : la ligne est notée plus d'une seconde après la date du fichier.
#[test]
fn a_slow_write_keeps_the_original() {
    let tree = Tree::new();
    let manual = "savesync run -- %command% -novid";
    tree.write_config(ACCOUNT, &[(10, Some(manual))]);
    let games = [tree.steam(10)];
    assert_eq!(tree.apply(&games, false).written, 1);
    tree.age(-5);
    let row = || tree.state.launch_option(ACCOUNT, 10).unwrap().unwrap();
    let noted = row();
    assert_eq!(noted.original, manual);
    tree.apply(&games, false);
    assert_eq!(row(), noted, "ligne gardée telle quelle");
    tree.with(false, |c| remove_ours(c, std::slice::from_ref(&tree.root)))
        .unwrap()
        .unwrap();
    assert_eq!(tree.options(ACCOUNT, 10), manual);
}

#[test]
fn a_foreign_mention_does_not_block_the_removal() {
    for foreign in [
        "\"/opt/savesync-run.sh\" %command%",
        "echo savesync-run; %command%",
        "X=/opt/savesync-runner %command%",
    ] {
        let tree = Tree::new();
        tree.write_config(ACCOUNT, &[(10, None), (20, Some(foreign))]);
        tree.apply(&[tree.steam(10)], false);
        let launcher = install_launcher(&tree.host(), Path::new("/opt/savesync"), None).unwrap();
        assert_eq!(tree.uninstall(false), Ok(1), "{foreign}");
        assert!(!launcher.exists());
        assert_eq!(tree.options(ACCOUNT, 20), foreign);
    }
}

/// Un nom d'ami coupé au milieu d'un caractère, par exemple.
#[test]
fn a_file_with_a_broken_character_is_reported_and_left_alone() {
    let tree = Tree::new();
    let path = file_of(&tree.root, ACCOUNT, Kind::Steam);
    let games = [tree.steam(10)];
    let spoil = || {
        let mut bytes = fs::read(&path).unwrap();
        bytes.extend_from_slice(b"// Jos\xc3\n");
        fs::write(&path, &bytes).unwrap();
        bytes
    };
    tree.write_config(ACCOUNT, &[(10, None)]);
    let before = spoil();
    let cache = Cache::default();
    for _ in 0..2 {
        let applied = tree.with(false, |c| apply_cached(c, &games, &cache)).unwrap();
        assert_eq!((applied.unreadable, applied.written), (1, 0));
    }
    let log = fs::read_to_string(tree.log.path()).unwrap();
    assert_eq!(log.matches("caractères invalides").count(), 1);
    assert_eq!(fs::read(&path).unwrap(), before);
    assert_eq!(tree.remove_all(false), Ok(0), "rien à nous dans ce fichier");

    tree.write_config(ACCOUNT, &[(10, None)]);
    let applied = tree.with(false, |c| apply_cached(c, &games, &cache)).unwrap();
    assert_eq!((applied.unreadable, applied.written), (0, 1));
    let before = spoil();
    assert_eq!(
        tree.remove_all(false),
        Err(RemoveError::Partial { removed: 0, failed: 1 })
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(in_place(&tree.state, std::slice::from_ref(&tree.root)).unwrap());
}

#[test]
fn a_manual_option_is_seen_while_steam_is_open() {
    let tree = Tree::new();
    let roots = [tree.root.clone()];
    tree.write_config(ACCOUNT, &[(10, Some(&ours("-x"))), (20, Some("mangohud %command%"))]);
    assert!(!manual_in_place(&roots));
    tree.write_config(
        OTHER,
        &[(30, Some("\"C:\\\\SaveSync\\\\SaveSync.exe\" run -- %command%"))],
    );
    assert!(manual_in_place(&roots));
    assert_eq!(tree.uninstall(true), Err(RemoveError::SteamOpen));
    assert!(!tree.state.options_paused().unwrap(), "rien n'a commencé");
}

#[test]
fn the_uninstaller_learns_which_games_would_no_longer_start() {
    let manual = "savesync run -- %command%";
    let code = |tree: &Tree, open: bool| {
        let roots = [tree.root.clone()];
        tree.with(open, |c| uninstall_code(c, &tree.host(), &roots))
    };
    let with = |option: &str| {
        let tree = Tree::new();
        tree.write_config(ACCOUNT, &[(10, Some(option))]);
        let path = file_of(&tree.root, ACCOUNT, Kind::Steam);
        (tree, path)
    };

    for (option, open, stuck) in [(manual, 3, 4), (ours("").as_str(), 2, 1)] {
        let (tree, path) = with(option);
        assert_eq!(code(&tree, true), open, "{option}");
        read_only(&path, true);
        assert_eq!(code(&tree, false), stuck, "lecture seule : {option}");
        assert_eq!(tree.options(ACCOUNT, 10), option);
        read_only(&path, false);
        assert_eq!(code(&tree, false), 0, "{option}");
        assert_eq!(tree.options(ACCOUNT, 10), "");
    }

    // Rien à retirer : Steam ouvert ou non, il n'y a rien à demander.
    for option in ["-novid", "\"/opt/savesync-run.sh\" %command%"] {
        let (tree, _) = with(option);
        assert_eq!((code(&tree, true), code(&tree, false)), (0, 0), "{option}");
        assert_eq!(tree.options(ACCOUNT, 10), option);
    }
    let tree = Tree::new();
    assert_eq!((code(&tree, true), code(&tree, false)), (0, 0), "Steam sans aucun jeu");
    let (tree, _) = with("-novid");
    tree.apply(&[tree.steam(10)], false);
    assert_eq!(code(&tree, true), 2);
    tree.write_config(ACCOUNT, &[(10, None)]);
    assert_eq!(code(&tree, true), 0, "option déjà enlevée par l'utilisateur");

    let (tree, path) = with(manual);
    let mut bytes = fs::read(&path).unwrap();
    bytes.extend_from_slice(b"// Jos\xc3\n");
    fs::write(&path, &bytes).unwrap();
    assert_eq!(code(&tree, false), 4, "octet invalide");
    assert_eq!(fs::read(&path).unwrap(), bytes);

    let (tree, path) = with(manual);
    fs::write(&path, format!("\"autre\" {{ \"LaunchOptions\" \"{manual}\" }}")).unwrap();
    assert_eq!(code(&tree, false), 4, "structure inconnue");
}

/// Options tirées au hasard, toujours les mêmes d'un essai à l'autre.
#[test]
fn every_original_comes_back_byte_for_byte() {
    let parts = [
        "%command%",
        "\"%command%\"",
        "'%command%'",
        " ",
        "  ",
        "-novid",
        "A=\"b c\"",
        "\"C:\\\\x y\\\\z.exe\"",
        "run",
        "--",
        "savesync run -- ",
        "é☃",
        "eval $(echo",
        ")",
        "\\",
        "\"",
        "'",
        "\t",
        "%",
        "&",
        "mangohud",
        "/opt/savesync/x",
        "%command%",
    ];
    let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    for round in 0..40 {
        let tree = Tree::new();
        let options: Vec<String> = (0..60)
            .map(|_| {
                (0..next(7))
                    .map(|_| parts[next(parts.len())])
                    .collect::<Vec<_>>()
                    .join(if next(3) == 0 { "" } else { " " })
            })
            .collect();
        let apps: Vec<(u32, Option<String>)> = options
            .iter()
            .enumerate()
            .map(|(i, o)| (i as u32 + 10, Some(o.replace('\\', "\\\\").replace('\t', "\\t"))))
            .collect();
        let apps: Vec<(u32, Option<&str>)> = apps.iter().map(|(i, o)| (*i, o.as_deref())).collect();
        tree.write_config(ACCOUNT, &apps);
        let before = tree.config(ACCOUNT);
        let games: Vec<_> = (0..60).map(|i| tree.steam(i + 10)).collect();
        let done = tree.apply(&games, false);
        assert_eq!(done.failed, 0, "{round}");
        assert!(done.written > 0);
        assert_eq!(tree.apply(&games, false).written, 0, "stable");
        let known = text::read(&tree.config(ACCOUNT)).unwrap();
        let twice = known
            .iter()
            .filter(|(_, v)| v.matches("savesync-run").count() > 1)
            .count();
        assert_eq!(twice, 0);
        tree.with(false, |c| remove_ours(c, std::slice::from_ref(&tree.root)))
            .unwrap()
            .unwrap();
        assert_eq!(tree.config(ACCOUNT), before);
    }
}
