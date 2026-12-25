use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::time::Duration;

#[cfg(any(windows, test))]
mod shell;

/// Chemin du témoin que SaveSync crée juste avant le jeu. Seule sa présence prouve au lanceur que le jeu a démarré, ou
/// que l'utilisateur l'a refusé : un code de sortie peut venir du jeu comme d'un SaveSync en panne.
pub const STARTED_VAR: &str = "SAVESYNC_GAME_STARTED";

/// Lance le jeu et attend sa fin. `Err` : il n'a pas démarré. Le témoin est alors absent, et le lanceur essaiera à son
/// tour, sauf si l'utilisateur a refusé l'autorisation : elle n'est pas redemandée.
pub fn play(mut command: Command) -> io::Result<i32> {
    let witness = std::env::var_os(STARTED_VAR)
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    command.env_remove(STARTED_VAR);
    if let Some(witness) = &witness {
        fs::File::create(witness)?;
    }
    // Avec un témoin, le lanceur essaiera à son tour : lui seul laisse Windows afficher une erreur.
    let code = start(command, witness.is_some());
    if let (Err(error), Some(witness)) = (&code, &witness)
        && !refused(error)
    {
        withdraw(witness);
    }
    code
}

fn refused(error: &io::Error) -> bool {
    const ERROR_CANCELLED: i32 = 1223;
    cfg!(windows) && error.raw_os_error() == Some(ERROR_CANCELLED)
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

fn start(mut command: Command, quiet: bool) -> io::Result<i32> {
    #[cfg(not(windows))]
    let _ = quiet;
    #[cfg(windows)]
    if shell::is_address(command.get_program()) {
        return shell::start(&command, quiet);
    }
    match command.spawn() {
        // Le jeu a démarré : une attente en échec ne doit pas le faire relancer.
        Ok(mut game) => Ok(game.wait().map_or(1, exit_code)),
        #[cfg(windows)]
        Err(error) if shell::needed(&error) => shell::start(&command, quiet),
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

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn only_a_refused_authorisation_is_not_asked_again() {
        assert!(refused(&io::Error::from_raw_os_error(1223)));
        for other in [2, 5, 193, 740, 1155] {
            assert!(!refused(&io::Error::from_raw_os_error(other)), "{other}");
        }
    }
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
