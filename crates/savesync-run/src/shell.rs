//! `CreateProcess` refuse un programme qui demande les droits d'administrateur et ne sait pas ouvrir une adresse
//! (`link2ea://…`). `ShellExecuteEx` sait faire les deux, comme Steam.

use std::ffi::OsStr;
#[cfg(windows)]
use std::io;
#[cfg(windows)]
use std::process::Command;

/// `ERROR_ELEVATION_REQUIRED`, et `ERROR_BAD_EXE_FORMAT` pour un document à ouvrir.
#[cfg(windows)]
const NEEDS_SHELL: [i32; 2] = [740, 193];

#[cfg(windows)]
pub fn needed(error: &io::Error) -> bool {
    error.raw_os_error().is_some_and(|code| NEEDS_SHELL.contains(&code))
}

pub fn is_address(program: &OsStr) -> bool {
    program
        .to_str()
        .and_then(|text| text.split_once("://"))
        .is_some_and(|(scheme, _)| {
            scheme.len() > 1
                && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
                && scheme
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        })
}

/// Lance `command` et attend sa fin. Les variables d'environnement sont posées sur ce processus : le shell n'en reçoit
/// pas d'autres. `quiet` : Windows n'affiche rien en cas d'échec.
#[cfg(windows)]
#[expect(
    unsafe_code,
    reason = "aucune bibliothèque sûre n'attend un programme lancé par le shell"
)]
pub fn start(command: &Command, quiet: bool) -> io::Result<i32> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;
    use std::ptr;

    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::Com::{
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize,
    };
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject};
    use windows_sys::Win32::UI::Shell::{
        SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let program = Path::new(command.get_program());
    let file = if program.is_absolute() {
        terminated(wide(std::path::absolute(program)?.as_os_str())?)
    } else {
        terminated(wide(command.get_program())?)
    };
    let args = command.get_args().map(wide).collect::<io::Result<Vec<_>>>()?;
    let parameters = terminated(joined(&args));
    let dir = command
        .get_current_dir()
        .map(|dir| wide(dir.as_os_str()).map(terminated))
        .transpose()?;
    for (name, value) in command.get_envs() {
        // SAFETY : toujours permis sous Windows, même avec plusieurs fils d'exécution.
        unsafe {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
    }
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // NOASYNC : le lanceur peut se terminer juste après l'appel.
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | if quiet { SEE_MASK_FLAG_NO_UI } else { 0 },
        lpFile: file.as_ptr(),
        lpParameters: parameters.as_ptr(),
        lpDirectory: dir.as_ref().map_or(ptr::null(), |dir| dir.as_ptr()),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    // SAFETY : les chaînes finissent par un zéro et vivent jusqu'à la fin de l'appel ; la poignée rendue est à nous.
    let process = unsafe {
        let com = CoInitializeEx(ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
        let started = ShellExecuteExW(&mut info);
        let error = io::Error::last_os_error();
        if com >= 0 {
            CoUninitialize();
        }
        if started == 0 {
            return Err(error);
        }
        // Une adresse confiée à un programme déjà ouvert : il n'y a rien à attendre.
        if info.hProcess.is_null() {
            return Ok(0);
        }
        OwnedHandle::from_raw_handle(info.hProcess)
    };
    let mut code = 1;
    // SAFETY : `process` reste ouvert jusqu'à la fin de la fonction.
    let known = unsafe {
        WaitForSingleObject(process.as_raw_handle(), INFINITE) == WAIT_OBJECT_0
            && GetExitCodeProcess(process.as_raw_handle(), &mut code) != 0
    };
    // Le jeu a démarré : une attente en échec ne doit pas le faire relancer.
    Ok(if known { code as i32 } else { 1 })
}

#[cfg(windows)]
fn wide(text: &OsStr) -> io::Result<Vec<u16>> {
    use std::os::windows::ffi::OsStrExt;
    let text: Vec<u16> = text.encode_wide().collect();
    if text.contains(&0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "caractère nul dans la commande",
        ));
    }
    Ok(text)
}

#[cfg(windows)]
fn terminated(mut text: Vec<u16>) -> Vec<u16> {
    text.push(0);
    text
}

fn joined(args: &[Vec<u16>]) -> Vec<u16> {
    let quoted: Vec<Vec<u16>> = args.iter().map(|arg| quoted(arg)).collect();
    quoted.join(&u16::from(b' '))
}

/// Règles de découpage de la ligne de commande par le programme lancé.
fn quoted(arg: &[u16]) -> Vec<u16> {
    const QUOTE: u16 = b'"' as u16;
    const BACKSLASH: u16 = b'\\' as u16;
    if !arg.is_empty()
        && !arg
            .iter()
            .any(|c| [b' ', b'\t', b'\n', 0x0b, b'"'].map(u16::from).contains(c))
    {
        return arg.to_vec();
    }
    let mut out = vec![QUOTE];
    let mut backslashes = 0;
    for &c in arg {
        match c {
            BACKSLASH => backslashes += 1,
            QUOTE => {
                out.extend(std::iter::repeat_n(BACKSLASH, backslashes + 1));
                backslashes = 0;
            }
            _ => backslashes = 0,
        }
        out.push(c);
    }
    out.extend(std::iter::repeat_n(BACKSLASH, backslashes));
    out.push(QUOTE);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_told_from_programs() {
        for address in [
            "link2ea://launchgame/1?platform=steam",
            "com.epicgames.launcher://apps/x",
        ] {
            assert!(is_address(OsStr::new(address)), "{address}");
        }
        for program in [r"C:\Jeux\jeu.exe", "C://Jeux/jeu.exe", "/usr/bin/jeu", "jeu.exe"] {
            assert!(!is_address(OsStr::new(program)), "{program}");
        }
    }

    #[test]
    fn arguments_are_quoted_only_when_needed() {
        let line = |args: &[&str]| {
            let args: Vec<Vec<u16>> = args.iter().map(|arg| arg.encode_utf16().collect()).collect();
            String::from_utf16(&joined(&args)).unwrap()
        };
        assert_eq!(
            line(&["-a", "deux mots", "%PATH%", "x&calc", "", "é☃"]),
            r#"-a "deux mots" %PATH% x&calc "" é☃"#
        );
        assert_eq!(line(&[r"C:\mes jeux\"]), r#""C:\mes jeux\\""#);
        assert_eq!(line(&[r#"a "b\" c"#]), r#""a \"b\\\" c""#);
        assert_eq!(line(&[r"fin\"]), r"fin\");
        assert_eq!(line(&[]), "");
    }

    #[cfg(windows)]
    #[test]
    fn a_program_started_by_the_shell_gets_its_arguments_and_is_waited_for() {
        const NAME: &str = "shell::tests::a_program_started_by_the_shell_gets_its_arguments_and_is_waited_for";
        const GAME: &str = "SHELL_TEST_GAME";
        const LOG: &str = "FAKE_LOG";
        const ARGS: [&str; 11] = [
            "-a",
            "deux mots",
            "a=b;c,d",
            "%PATH%",
            "%PATH:x=y%",
            "%OS:T=T%&echo",
            "x&y|z",
            "a \"b\" c",
            "",
            "é☃",
            "fin\\",
        ];
        const END: &str = "\nfin\n";
        let read = |path: &OsStr| std::fs::read_to_string(path).unwrap_or_default();

        // Rejoué dans un processus à part : `start` pose les variables sur le sien.
        if let Some(game) = std::env::var_os(GAME) {
            let mut command = Command::new(&game);
            command
                .args(ARGS)
                .current_dir(std::path::Path::new(&game).parent().unwrap())
                .env("FAKE_GAME", "42")
                .env_remove(crate::STARTED_VAR);
            let result = start(&command, true);
            let ended = read(&std::env::var_os(LOG).unwrap()).ends_with(END);
            println!("rendu : {result:?} ; jeu fini à ce moment : {ended}");
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("A & B");
        std::fs::create_dir(&home).unwrap();
        let exe = std::env::current_exe().unwrap();
        let mut folders = exe.ancestors().map(|dir| dir.join("examples").join("fake.exe"));
        let example = folders.find(|path| path.is_file()).unwrap();
        let game = home.join("jeu 100%.exe");
        std::fs::copy(example, &game).unwrap();
        let log = dir.path().join("vu");
        let child = Command::new(exe)
            .args(["--exact", NAME, "--nocapture", "--test-threads", "1"])
            .env(GAME, &game)
            .env(LOG, &log)
            .env("FAKE_LASTS", "1500")
            .env(crate::STARTED_VAR, "temoin")
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&child.stdout).into_owned();
        // S'il n'a pas été attendu, le jeu peut encore être en train de finir.
        for _ in 0..100 {
            if read(log.as_os_str()).ends_with(END) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        let seen = read(log.as_os_str());
        let answer = said
            .lines()
            .find(|line| line.contains("rendu : "))
            .unwrap_or("rien rendu");
        let facts = format!(
            "{answer}\njournal du jeu : {seen:?}\nprocessus d'essai : {} {said:?} {:?}",
            child.status,
            String::from_utf8_lossy(&child.stderr)
        );
        assert!(!seen.is_empty(), "le jeu n'a pas démarré\n{facts}");
        assert!(
            seen.starts_with(&format!("{ARGS:?} | ")),
            "le jeu a démarré avec d'autres arguments que {ARGS:?}\n{facts}"
        );
        assert!(seen.contains("A & B | "), "mauvais dossier de travail\n{facts}");
        assert!(seen.contains("| false\n"), "variable retirée encore présente\n{facts}");
        assert_eq!(seen.lines().count(), 2, "un seul lancement, jusqu'au bout\n{facts}");
        assert!(
            answer.contains("à ce moment : true"),
            "le jeu n'a pas été attendu\n{facts}"
        );
        assert!(answer.contains("rendu : Ok(42)"), "code de sortie perdu\n{facts}");
    }

    #[cfg(windows)]
    #[test]
    fn a_program_the_shell_cannot_start_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let result = start(&Command::new(dir.path().join("absent.exe")), true);
        let error = result.expect_err("un programme absent a démarré");
        assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error:?}");
    }
}
