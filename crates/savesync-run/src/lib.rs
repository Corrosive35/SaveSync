use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::Duration;

#[cfg(any(windows, test))]
mod shell;

/// Chemin du témoin que SaveSync crée juste avant le jeu. Seule sa présence prouve au lanceur que le jeu a démarré :
/// un code de sortie peut venir du jeu comme d'un SaveSync en panne.
pub const STARTED_VAR: &str = "SAVESYNC_GAME_STARTED";

/// Lance le jeu et attend sa fin. `Err` : il n'a pas démarré, et le témoin est absent.
pub fn play(mut command: Command) -> io::Result<i32> {
    let witness = std::env::var_os(STARTED_VAR)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    command.env_remove(STARTED_VAR);
    if let Some(witness) = &witness {
        fs::File::create(witness)?;
    }
    let code = start(command);
    if let (Err(_), Some(witness)) = (&code, &witness) {
        withdraw(witness);
    }
    code
}

/// Un antivirus peut tenir un instant le fichier tout juste créé ; resté là, le jeu ne démarrerait pas.
fn withdraw(witness: &Path) {
    for _ in 0..20 {
        match fs::remove_file(witness) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => std::thread::sleep(Duration::from_millis(50)),
            _ => return,
        }
    }
}

fn start(mut command: Command) -> io::Result<i32> {
    #[cfg(windows)]
    if shell::is_address(command.get_program()) {
        return shell::start(&command);
    }
    match command.spawn() {
        // Le jeu a démarré : une attente en échec ne doit pas le faire relancer.
        Ok(mut game) => Ok(game.wait().map_or(1, exit_code)),
        #[cfg(windows)]
        Err(error) if shell::needed(&error) => shell::start(&command),
        Err(error) => Err(error),
    }
}

pub fn exit_code(status: ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    1
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn exit_codes_are_relayed() {
        let run = |script: &str| {
            let mut command = Command::new("sh");
            command.args(["-c", script]);
            play(command).unwrap()
        };
        assert_eq!(run("exit 3"), 3);
        assert_eq!(run("kill -9 $$"), 137);
        assert!(play(Command::new("/nulle/part/jeu")).is_err());
    }
}
