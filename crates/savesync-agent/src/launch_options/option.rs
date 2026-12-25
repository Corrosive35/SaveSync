//! Notre part dans une option de lancement : `"<lanceur>"`, posé juste avant `%command%`.

use std::path::Path;

use super::launcher::LAUNCHER_NAME;
use crate::state::LaunchOptionRow;

const COMMAND: &str = "%command%";

struct Token {
    start: usize,
    end: usize,
    path: (usize, usize),
}

fn is_absolute(path: &str) -> bool {
    let bytes = path.as_bytes();
    path.starts_with('/')
        || path.starts_with(r"\\")
        || (bytes.len() > 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && matches!(bytes[2], b'/' | b'\\'))
}

/// Cherché par son seul nom : autour, les guillemets de l'utilisateur peuvent se croiser avec les nôtres.
fn launcher_token(value: &str) -> Option<Token> {
    let lower = value.to_ascii_lowercase();
    lower.match_indices(LAUNCHER_NAME).find_map(|(at, name)| {
        if !value[..at].ends_with(['/', '\\']) {
            return None;
        }
        let mut end = at + name.len();
        if lower[end..].starts_with(".exe") {
            end += 4;
        }
        let next = value[end..].chars().next();
        if let Some(quote @ ('"' | '\'')) = next
            && let Some(open) = value[..at].rfind(quote)
            && is_absolute(&value[open + 1..end])
        {
            return Some(Token {
                start: open,
                end: end + 1,
                path: (open + 1, end),
            });
        }
        if !next.is_none_or(|c| c.is_whitespace() || matches!(c, '"' | '\'')) {
            return None;
        }
        let start = value[..at]
            .rfind(|c: char| c.is_whitespace() || matches!(c, '"' | '\''))
            .map_or(0, |i| i + 1);
        is_absolute(&value[start..end]).then_some(Token {
            start,
            end,
            path: (start, end),
        })
    })
}

/// Option collée à la main avec une version précédente : `"…/SaveSync.AppImage" run -- %command%`, ou
/// `savesync run [jeu] -- %command%`.
fn legacy_token(value: &str) -> Option<Token> {
    let command = value.find(COMMAND)?;
    value[..command].match_indices("run").find_map(|(at, name)| {
        let head = value[..at].trim_end();
        let (start, path) = match head.strip_suffix('"') {
            Some(inside) => {
                let open = inside.rfind('"')?;
                (open, (open + 1, inside.len()))
            }
            None => {
                let start = head.rfind(|c: char| c.is_whitespace() || c == '"').map_or(0, |i| i + 1);
                (start, (start, head.len()))
            }
        };
        let program = value[path.0..path.1].rsplit(['/', '\\']).next()?.to_lowercase();
        if head.len() == at || !(program.starts_with("savesync") || program.starts_with("save sync")) {
            return None;
        }
        let args = &value[at + name.len()..command];
        let split = args.starts_with(' ').then(|| args.find(" -- "))?? + " --".len();
        Some(Token {
            start,
            end: at + name.len() + split,
            path,
        })
    })
}

fn cut(value: &mut String, token: &Token) {
    let blanks = value[token.end..].len() - value[token.end..].trim_start().len();
    value.replace_range(token.start..token.end + blanks, "");
    if token.start == value.len() {
        value.truncate(value.trim_end().len());
    }
}

pub fn is_ours(value: &str) -> bool {
    launcher_token(value).is_some()
}

pub fn is_legacy(value: &str) -> bool {
    legacy_token(value).is_some()
}

/// `%command%` entre guillemets ferme ceux du lanceur : son chemin n'y tient que sans espace ni caractère spécial.
pub fn fits(original: &str, launcher: &Path) -> bool {
    let Some(at) = original.find(COMMAND) else {
        return true;
    };
    let inside = |quote: char| original[..at].matches(quote).count() % 2 == 1;
    !(inside('"') || inside('\''))
        || launcher
            .to_string_lossy()
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '/' | '\\' | ':' | '.' | '_' | '-'))
}

pub fn compose(original: &str, launcher: &Path) -> String {
    let ours = format!("\"{}\" {COMMAND}", launcher.display());
    if original.contains(COMMAND) {
        original.replacen(COMMAND, &ours, 1)
    } else if original.trim().is_empty() {
        ours
    } else {
        format!("{ours} {original}")
    }
}

/// La même option avec le lanceur actuel, une seule fois. Ce que l'utilisateur a ajouté autour reste à sa place.
pub fn refreshed(value: &str, launcher: &Path) -> String {
    let Some(first) = launcher_token(value) else {
        return compose(value, launcher);
    };
    let mut tail = value[first.path.1..].to_owned();
    while let Some(again) = launcher_token(&tail) {
        cut(&mut tail, &again);
    }
    if !tail.contains(COMMAND) {
        return compose(&strip(value), launcher);
    }
    format!("{}{}{tail}", &value[..first.path.0], launcher.display())
}

/// Retire notre part (ou l'ancienne option manuelle) ; `%command%` seul redevient une option vide.
pub fn strip(value: &str) -> String {
    let mut out = value.to_owned();
    for find in [legacy_token, launcher_token] {
        while let Some(token) = find(&out) {
            cut(&mut out, &token);
        }
    }
    // `%command% -x` et `-x` lancent la même chose.
    match out.strip_prefix(COMMAND) {
        Some(rest) if !rest.contains(COMMAND) => rest.trim_start().to_owned(),
        _ => out,
    }
}

/// Une option collée à la main appelle SaveSync sans lanceur : si le programme visé a disparu, la rendre empêcherait le
/// jeu de démarrer.
fn still_starts(original: &str) -> bool {
    legacy_token(original).is_none_or(|token| {
        let program = &original[token.path.0..token.path.1];
        !is_absolute(program) || Path::new(program).is_file()
    })
}

/// Ce que l'on remet au retrait : l'option d'origine telle quelle si rien d'autre n'a changé, sinon la valeur
/// actuelle sans notre part, pour garder ce que l'utilisateur y a ajouté depuis.
pub fn restored(row: Option<&LaunchOptionRow>, current: &str) -> String {
    match row {
        Some(row) if current == row.ours || strip(current) == strip(&row.ours) => {
            if still_starts(&row.original) {
                row.original.clone()
            } else {
                strip(&row.original)
            }
        }
        _ => strip(current),
    }
}
