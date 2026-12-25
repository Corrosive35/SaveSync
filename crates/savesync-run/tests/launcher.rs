use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

struct Setup {
    dir: tempfile::TempDir,
    launcher: PathBuf,
    fake: PathBuf,
}

impl Setup {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("dossier d'essai");
        fs::create_dir(&home).unwrap();
        let built = Path::new(env!("CARGO_BIN_EXE_savesync-run"));
        let example = built
            .with_file_name("examples")
            .join(format!("fake{}", std::env::consts::EXE_SUFFIX));
        let place = |from: &Path, name: &str| {
            let to = home.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
            fs::copy(from, &to).unwrap();
            to
        };
        let launcher = place(built, "savesync-run");
        let fake = place(&example, "fake");
        fs::write(home.join("target"), fake.to_str().unwrap()).unwrap();
        Self { dir, launcher, fake }
    }

    fn home(&self) -> &Path {
        self.launcher.parent().unwrap()
    }

    fn launch(&self, args: &[&str], env: &[(&str, &str)]) -> Option<i32> {
        let _ = fs::remove_file(self.log());
        Command::new(&self.launcher)
            .arg(&self.fake)
            .args(args)
            .current_dir(self.home())
            .env("FAKE_LOG", self.log())
            .envs(env.iter().copied())
            .status()
            .unwrap()
            .code()
    }

    fn log(&self) -> PathBuf {
        self.dir.path().join("vu")
    }

    fn seen(&self) -> Vec<String> {
        fs::read_to_string(self.log())
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    fn witnesses(&self) -> usize {
        fs::read_dir(self.home())
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with("started-")
            })
            .count()
    }
}

const ARGS: [&str; 6] = ["-novid", "deux mots", "a=b;c,d", "%PATH%", "x&y|z", "fin\\"];

#[test]
fn the_game_goes_through_the_app_once_and_keeps_its_code() {
    let setup = Setup::new();
    for code in [0, 7, 125] {
        let got = setup.launch(&ARGS, &[("FAKE_GAME", &code.to_string())]);
        assert_eq!(got, Some(code));
        let seen = setup.seen();
        assert_eq!(seen.len(), 1, "un seul lancement : {seen:?}");
        assert!(seen[0].starts_with(&format!("{ARGS:?} | ")), "{seen:?}");
        assert!(
            seen[0].ends_with("| false"),
            "la variable reste entre SaveSync et le lanceur"
        );
        assert_eq!(setup.witnesses(), 0);
    }
}

#[test]
fn an_app_that_stops_before_the_game_does_not_prevent_it() {
    let setup = Setup::new();
    for code in ["0", "1", "101", "125", "126", "127", "134", "139"] {
        let got = setup.launch(&ARGS, &[("FAKE_APP_FAILS", code), ("FAKE_GAME", "3")]);
        assert_eq!(got, Some(3), "SaveSync sort en {code}");
        assert_eq!(setup.seen().len(), 1);
    }
}

#[test]
fn a_witness_that_cannot_be_created_does_not_prevent_the_game() {
    let setup = Setup::new();
    let witness = setup.home().join("absent").join("temoin");
    let folder = setup.home().to_str().unwrap().to_owned();
    for witness in [witness.to_str().unwrap(), &folder] {
        let got = setup.launch(&ARGS, &[("FAKE_WITNESS", witness), ("FAKE_GAME", "3")]);
        assert_eq!(got, Some(3));
        let seen = setup.seen();
        assert_eq!(seen.len(), 1, "un seul lancement : {seen:?}");
        assert!(seen[0].ends_with("| false"), "{seen:?}");
        assert_eq!(setup.witnesses(), 0);
    }
}

#[test]
fn without_a_usable_app_the_game_starts_alone() {
    let setup = Setup::new();
    let target = setup.home().join("target");
    let broken = setup.home().join(format!("casse{}", std::env::consts::EXE_SUFFIX));
    fs::write(&broken, b"tronque").unwrap();
    for app in [Some("/nulle/part/SaveSync"), Some(""), broken.to_str(), None] {
        match app {
            Some(app) => fs::write(&target, app).unwrap(),
            None => fs::remove_file(&target).unwrap(),
        }
        assert_eq!(setup.launch(&[], &[("FAKE_GAME", "4")]), Some(4), "{app:?}");
        assert_eq!(setup.seen().len(), 1);
    }
}

#[test]
fn a_game_that_does_not_exist_is_an_error() {
    let setup = Setup::new();
    let status = Command::new(&setup.launcher)
        .arg(setup.home().join("absent.exe"))
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(1));
    assert_eq!(setup.witnesses(), 0);
}
