#![cfg_attr(windows, windows_subsystem = "windows")]

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, exit};

use savesync_run::{STARTED_VAR, exit_code, play};

fn target(dir: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(dir.join("target")).ok()?;
    let path = PathBuf::from(text.trim());
    path.is_file().then_some(path)
}

/// `None` : SaveSync est absent, ou s'est arrêté sans avoir lancé le jeu.
fn through_app(launcher: &Path, args: &[OsString]) -> Option<i32> {
    let dir = launcher.parent()?;
    let target = target(dir)?;
    let witness = dir.join(format!("started-{}", std::process::id()));
    let present = || !matches!(witness.try_exists(), Ok(false));
    // Un témoin resté d'un ancien processus de même numéro ferait croire que le jeu tourne déjà.
    let _ = std::fs::remove_file(&witness);
    if present() {
        return None;
    }
    let status = Command::new(target)
        .arg("run")
        .arg("--")
        .args(args)
        .env(STARTED_VAR, &witness)
        .status();
    let started = present();
    let _ = std::fs::remove_file(&witness);
    started.then(|| status.map_or(1, exit_code))
}

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let Some((program, rest)) = args.split_first() else {
        exit(2);
    };
    if let Some(code) = std::env::current_exe()
        .ok()
        .and_then(|launcher| through_app(&launcher, &args))
    {
        exit(code);
    }
    let mut game = Command::new(program);
    game.args(rest);
    exit(play(game).unwrap_or(1));
}
