//! `CreateProcess` refuse un programme qui demande les droits d'administrateur et ne sait pas ouvrir une adresse
//! (`link2ea://…`). `start` passe alors par `ShellExecuteEx`, comme Steam, et attend la fin du jeu.

use std::ffi::OsStr;

/// `ERROR_ELEVATION_REQUIRED`, et `ERROR_BAD_EXE_FORMAT` pour un document à ouvrir.
#[cfg(windows)]
const NEEDS_SHELL: [i32; 2] = [740, 193];

#[cfg(windows)]
pub fn needed(error: &std::io::Error) -> bool {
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

#[cfg(windows)]
pub fn start(command: &std::process::Command) -> std::io::Result<i32> {
    use std::os::windows::process::CommandExt;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let windows = std::env::var_os("SystemRoot")
        .map_or_else(|| std::path::PathBuf::from(r"C:\Windows"), std::path::PathBuf::from);
    let mut shell = std::process::Command::new(windows.join("System32").join("cmd.exe"));
    shell.raw_arg(start_line(command.get_program(), command.get_args()));
    if let Some(dir) = command.get_current_dir() {
        shell.current_dir(dir);
    }
    for (name, value) in command.get_envs() {
        match value {
            Some(value) => shell.env(name, value),
            None => shell.env_remove(name),
        };
    }
    shell.creation_flags(CREATE_NO_WINDOW);
    Ok(shell.spawn()?.wait().map_or(1, crate::exit_code))
}

fn start_line<'a>(program: &OsStr, args: impl Iterator<Item = &'a OsStr>) -> String {
    let mut line = String::from("/e:on /d /v:off /s /c \"start \"\" /wait ");
    line.push_str(&escaped(&quoted(&program.to_string_lossy(), true)));
    for arg in args {
        line.push(' ');
        line.push_str(&escaped(&quoted(&arg.to_string_lossy(), false)));
    }
    line.push('"');
    line
}

/// Règles de découpage de la ligne de commande par le programme lancé.
fn quoted(arg: &str, always: bool) -> String {
    if !always && !arg.is_empty() && !arg.contains([' ', '\t', '\n', '\u{b}', '"']) {
        return arg.to_owned();
    }
    let mut out = String::from("\"");
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                out.extend(std::iter::repeat_n('\\', backslashes + 1));
                backslashes = 0;
            }
            _ => backslashes = 0,
        }
        out.push(c);
    }
    out.extend(std::iter::repeat_n('\\', backslashes));
    out.push('"');
    out
}

/// Règles de `cmd` : guillemets compris, plus rien n'est interprété (`&`, `|`, `%NOM%`…). `^` ne protège pas `%`, dont
/// les variables sont remplacées avant : `%cd:~,%`, toujours vide, empêche ce qui suit un `%` de former un nom.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 2);
    for c in text.chars() {
        match c {
            '%' => out.push_str("%%cd:~,"),
            '(' | ')' | '!' | '^' | '"' | '<' | '>' | '&' | '|' => out.push('^'),
            _ => {}
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(program: &str, args: &[&str]) -> String {
        start_line(OsStr::new(program), args.iter().map(OsStr::new))
    }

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
    fn nothing_is_left_for_cmd_to_interpret() {
        assert_eq!(
            line(r"C:\Jeux\A & B\jeu.exe", &["-a", "deux mots", "%PATH%", "x&calc", ""]),
            "/e:on /d /v:off /s /c \"start \"\" /wait ^\"C:\\Jeux\\A ^& B\\jeu.exe^\" -a ^\"deux mots^\" \
             %%cd:~,%PATH%%cd:~,% x^&calc ^\"^\"\""
        );
        assert_eq!(quoted(r"C:\mes jeux\", false), r#""C:\mes jeux\\""#);
        assert_eq!(quoted(r#"a "b\" c"#, false), r#""a \"b\\\" c""#);
    }

    fn variable(name: &str) -> Option<&'static str> {
        match name.to_ascii_uppercase().as_str() {
            "OS" => Some("Windows_NT"),
            "PATH" => Some(r"C:\Windows;C:\Program Files (x86)\R&D"),
            "CD" => Some(r"C:\Jeux"),
            _ => None,
        }
    }

    /// Première passe de `cmd` : `%NOM%`, `%NOM:~début,longueur%` et `%NOM:cherche=remplace%`.
    fn expanded(line: &str) -> String {
        let mut out = String::new();
        let mut rest = line;
        while let Some(at) = rest.find('%') {
            out.push_str(&rest[..at]);
            rest = &rest[at + 1..];
            let found = rest.find('%').and_then(|end| {
                let (name, change) = rest[..end].split_once(':').unwrap_or((&rest[..end], ""));
                let value = variable(name)?.to_owned();
                let value = if let Some(range) = change.strip_prefix('~') {
                    let (from, count) = range.split_once(',').unwrap_or((range, "99"));
                    let from = from.parse().unwrap_or(0);
                    value.chars().skip(from).take(count.parse().unwrap_or(0)).collect()
                } else if let Some((search, replace)) = change.split_once('=') {
                    value.replace(search, replace)
                } else {
                    value
                };
                Some((value, end))
            });
            match found {
                Some((value, end)) => {
                    out.push_str(&value);
                    rest = &rest[end + 1..];
                }
                None => out.push('%'),
            }
        }
        out + rest
    }

    /// Deuxième passe : les commandes que `cmd` lancerait.
    fn commands(line: &str) -> Vec<String> {
        let mut found = vec![String::new()];
        let mut quotes = false;
        let mut chars = line.chars();
        while let Some(c) = chars.next() {
            let last = found.last_mut().unwrap();
            match c {
                '^' if !quotes => last.extend(chars.next()),
                '&' | '|' | '<' | '>' if !quotes => found.push(String::new()),
                _ => {
                    quotes ^= c == '"';
                    last.push(c);
                }
            }
        }
        found
    }

    const HOSTILE: [&[&str]; 9] = [
        &["%PATH%", "x&calc", "a|b"],
        &["a \"b\" c", "", "fin\\"],
        &["%PATH:~0,3%"],
        &["%PATH:x=y%"],
        &["%OS:T=T%&calc.exe"],
        &["%OS:T=T% & calc.exe"],
        &["%cd%", "%%", "%", "100%%cd:~,%"],
        &["(a)^!b!<c>d", "\"&calc&\""],
        &["%OS:T=\"%&calc.exe&\""],
    ];

    #[test]
    fn cmd_gives_every_argument_back_and_starts_nothing_else() {
        let program = r"C:\Jeux\jeu 100%.exe";
        for args in HOSTILE {
            let line = line(program, args);
            let line = line
                .strip_prefix("/e:on /d /v:off /s /c \"")
                .unwrap()
                .strip_suffix('"')
                .unwrap();
            let wanted: Vec<String> = args.iter().map(|arg| format!(" {}", quoted(arg, false))).collect();
            let wanted = format!("start \"\" /wait {}{}", quoted(program, true), wanted.concat());
            assert_eq!(commands(&expanded(line)), [wanted]);
        }
    }

    /// Les runners et les postes de dev n'affichent pas la demande d'autorisation : seul le chemin est vérifié ici.
    #[cfg(windows)]
    #[test]
    fn a_program_started_by_the_shell_gets_its_arguments_and_is_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("A & B");
        std::fs::create_dir(&home).unwrap();
        let exe = std::env::current_exe().unwrap();
        let mut folders = exe.ancestors().map(|dir| dir.join("examples").join("fake.exe"));
        let example = folders.find(|path| path.is_file()).unwrap();
        let game = home.join("jeu 100%.exe");
        std::fs::copy(example, &game).unwrap();
        let log = dir.path().join("vu");
        let args = [
            "-a",
            "deux mots",
            "a=b;c,d",
            "%PATH%",
            "%PATH:x=y%",
            "%OS:T=T%&echo",
            "x&y|z",
            "a \"b\" c",
            "",
            "fin\\",
        ];
        let mut command = std::process::Command::new(&game);
        command
            .args(args)
            .current_dir(&home)
            .env("FAKE_LOG", &log)
            .env("FAKE_GAME", "42");
        assert_eq!(start(&command).unwrap(), 42);
        let seen = std::fs::read_to_string(&log).unwrap();
        assert!(seen.starts_with(&format!("{args:?} | ")), "{seen}");
        assert!(seen.contains("A & B"), "{seen}");
    }
}
