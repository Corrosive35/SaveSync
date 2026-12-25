//! Pour les tests du lanceur : appelé avec `run --`, joue le rôle de SaveSync ; sinon, celui du jeu.

use std::ffi::OsString;
use std::io::Write;
use std::process::{Command, exit};

fn code(name: &str) -> Option<i32> {
    std::env::var(name).ok()?.parse().ok()
}

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    if args.first().is_some_and(|a| a == "run") {
        if let Some(code) = code("FAKE_APP_FAILS") {
            exit(code);
        }
        // Relancé avec un autre chemin de témoin : une variable ne se change pas dans son propre processus.
        if let Some(witness) = std::env::var_os("FAKE_WITNESS") {
            let mut app = Command::new(std::env::current_exe().unwrap());
            app.args(&args).env(savesync_run::STARTED_VAR, witness);
            exit(app.env_remove("FAKE_WITNESS").status().unwrap().code().unwrap());
        }
        let mut game = Command::new(&args[2]);
        game.args(&args[3..]);
        exit(savesync_run::play(game).unwrap_or(125));
    }
    let seen = format!(
        "{:?} | {} | {}\n",
        args,
        std::env::current_dir().unwrap().display(),
        std::env::var_os(savesync_run::STARTED_VAR).is_some()
    );
    let log = std::env::var_os("FAKE_LOG").unwrap();
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(log).unwrap();
    file.write_all(seen.as_bytes()).unwrap();
    if let Some(lasts) = code("FAKE_LASTS") {
        std::thread::sleep(std::time::Duration::from_millis(lasts.unsigned_abs().into()));
        file.write_all(b"fin\n").unwrap();
    }
    exit(code("FAKE_GAME").unwrap_or(0));
}
