//! Écriture chirurgicale de `localconfig.vdf` : seuls les octets de la valeur changent.

use std::collections::BTreeMap;

const PATH: [&str; 5] = ["userlocalconfigstore", "software", "valve", "steam", "apps"];
const KEY: &str = "launchoptions";

enum Token {
    Open,
    Close(usize),
    Word {
        start: usize,
        end: usize,
        raw: (usize, usize),
    },
}

fn tokens(text: &str) -> Vec<Token> {
    let bytes = text.as_bytes();
    let mut pos = 0;
    let mut out = Vec::new();
    while let Some(&byte) = bytes.get(pos) {
        match byte {
            b' ' | b'\t' | b'\r' | b'\n' => pos += 1,
            b'/' if bytes.get(pos + 1) == Some(&b'/') => {
                pos = bytes[pos..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .map_or(bytes.len(), |e| pos + e + 1);
            }
            b'[' => {
                pos = bytes[pos..]
                    .iter()
                    .position(|&b| b == b']')
                    .map_or(bytes.len(), |e| pos + e + 1)
            }
            b'{' => {
                out.push(Token::Open);
                pos += 1;
            }
            b'}' => {
                out.push(Token::Close(pos));
                pos += 1;
            }
            b'"' => {
                let start = pos + 1;
                let mut end = start;
                while let Some(&b) = bytes.get(end) {
                    match b {
                        b'"' => break,
                        b'\\' => end += 2,
                        _ => end += 1,
                    }
                }
                let end = end.min(bytes.len());
                out.push(Token::Word {
                    start,
                    end,
                    raw: (pos, (end + 1).min(bytes.len())),
                });
                pos = end + 1;
            }
            _ => {
                let start = pos;
                while let Some(&b) = bytes.get(pos) {
                    if matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'{' | b'}') {
                        break;
                    }
                    pos += 1;
                }
                out.push(Token::Word {
                    start,
                    end: pos,
                    raw: (start, pos),
                });
            }
        }
    }
    out
}

struct App {
    appid: u32,
    value: Option<(String, (usize, usize))>,
    close: usize,
}

struct Layout {
    apps: Vec<App>,
    close: usize,
}

/// `None` : la structure attendue est absente.
fn layout(text: &str) -> Option<Layout> {
    let mut stack: Vec<String> = Vec::new();
    let mut pending: Option<String> = None;
    let mut apps = Vec::new();
    let mut value = None;
    let in_apps = |stack: &[String]| stack.len() == PATH.len() && stack.iter().zip(PATH).all(|(k, p)| k == p);
    for token in tokens(text) {
        let in_app = stack.len() == PATH.len() + 1 && in_apps(&stack[..PATH.len()]);
        match token {
            Token::Open => stack.push(pending.take().unwrap_or_default().to_lowercase()),
            Token::Close(close) => {
                pending = None;
                if in_app {
                    let value = value.take();
                    if let Ok(appid) = stack[PATH.len()].parse() {
                        apps.push(App { appid, value, close });
                    }
                } else if in_apps(&stack) {
                    return Some(Layout { apps, close });
                }
                stack.pop();
            }
            Token::Word { start, end, raw } => match pending.take() {
                None => pending = Some(text[start..end].to_owned()),
                Some(key) if in_app && value.is_none() && key.eq_ignore_ascii_case(KEY) => {
                    value = Some((unescape(&text[start..end]), raw));
                }
                Some(_) => {}
            },
        }
    }
    None
}

fn unescape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(at) = rest.find('\\') {
        out.push_str(&rest[..at]);
        let (c, skip) = match rest.as_bytes().get(at + 1) {
            Some(b'\\') => ('\\', 2),
            Some(b'"') => ('"', 2),
            Some(b'n') => ('\n', 2),
            Some(b't') => ('\t', 2),
            _ => ('\\', 1),
        };
        out.push(c);
        rest = &rest[at + skip..];
    }
    out.push_str(rest);
    out
}

fn escape(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}

fn indent_before(text: &str, at: usize) -> Option<&str> {
    let line_start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let indent = &text[line_start..at];
    indent.chars().all(|c| c == '\t' || c == ' ').then_some(indent)
}

/// L'option de chaque jeu connu du fichier, vide s'il n'en a pas.
pub fn read(text: &str) -> Option<Vec<(u32, String)>> {
    let apps = layout(text)?.apps.into_iter();
    Some(
        apps.map(|app| (app.appid, app.value.map(|(v, _)| v).unwrap_or_default()))
            .collect(),
    )
}

/// `pick` rend la nouvelle option d'un jeu, ou `None` pour ne pas y toucher ; `missing` : jeux absents du fichier.
/// `None` : le résultat ne se relit pas comme prévu, rien n'est à écrire.
pub fn edit(
    text: &str,
    pick: &mut dyn FnMut(u32, &str) -> Option<String>,
    missing: &[(u32, String)],
) -> Option<String> {
    let layout = layout(text)?;
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut wanted = BTreeMap::new();
    let mut out = String::with_capacity(text.len() + 1024);
    let mut done = 0;
    for app in &layout.apps {
        let current = app.value.as_ref().map_or("", |(value, _)| value);
        let Some(value) = pick(app.appid, current) else {
            wanted.entry(app.appid).or_insert_with(|| current.to_owned());
            continue;
        };
        let quoted = format!("\"{}\"", escape(&value));
        let (from, to, new) = match (&app.value, indent_before(text, app.close)) {
            (Some((_, (start, end))), _) => (*start, *end, quoted),
            (None, Some(tab)) => {
                let line = app.close - tab.len();
                (line, line, format!("{tab}\t\"LaunchOptions\"\t\t{quoted}{eol}"))
            }
            (None, None) => (app.close, app.close, format!("\"LaunchOptions\" {quoted} ")),
        };
        out.push_str(&text[done..from]);
        out.push_str(&new);
        done = to;
        wanted.entry(app.appid).or_insert(value);
    }
    if !missing.is_empty() {
        let indent = indent_before(text, layout.close);
        let line = layout.close - indent.map_or(0, str::len);
        out.push_str(&text[done..line]);
        done = line;
        for (appid, value) in missing {
            let quoted = format!("\"{}\"", escape(value));
            out.push_str(&match indent {
                Some(tab) => format!(
                    "{tab}\t\"{appid}\"{eol}{tab}\t{{{eol}{tab}\t\t\"LaunchOptions\"\t\t{quoted}{eol}{tab}\t}}{eol}"
                ),
                None => format!("\"{appid}\" {{ \"LaunchOptions\" {quoted} }} "),
            });
            wanted.entry(*appid).or_insert_with(|| value.clone());
        }
    }
    out.push_str(&text[done..]);
    (parsed(&out)? == wanted).then_some(out)
}

/// Relecture par l'analyseur commun, indépendant de celui qui a servi à écrire.
fn parsed(text: &str) -> Option<BTreeMap<u32, String>> {
    let table = crate::detect::vdf::parse_text(text).ok()?;
    let mut options = BTreeMap::new();
    for (key, app) in table.path(&PATH)?.as_table()?.iter() {
        if let (Ok(appid), Some(app)) = (key.parse(), app.as_table()) {
            options
                .entry(appid)
                .or_insert_with(|| app.str(KEY).unwrap_or_default().to_owned());
        }
    }
    Some(options)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = "\"UserLocalConfigStore\"\n{\n\t\"Software\"\n\t{\n\t\t\"Valve\"\n\t\t{\n\t\t\t\"Steam\"\n\t\t\t{\n\
\t\t\t\t\"apps\"\n\t\t\t\t{\n\t\t\t\t\t\"504230\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"LastPlayed\"\t\t\"1700000000\"\n\
\t\t\t\t\t\t\"LaunchOptions\"\t\t\"-novid \\\"x\\\"\"\n\t\t\t\t\t}\n\t\t\t\t\t\"620\"\n\t\t\t\t\t{\n\
\t\t\t\t\t\t\"LastPlayed\"\t\t\"1\"\n\t\t\t\t\t}\n\t\t\t\t}\n\t\t\t}\n\t\t}\n\t}\n}\n";

    fn get(text: &str, appid: u32) -> Option<String> {
        read(text)?.into_iter().find(|(id, _)| *id == appid).map(|(_, v)| v)
    }

    fn set(text: &str, appid: u32, value: &str) -> Option<String> {
        let known = get(text, appid).is_some();
        let missing = [(appid, value.to_owned())];
        edit(
            text,
            &mut |id, _| (id == appid).then(|| value.to_owned()),
            if known { &[] } else { &missing },
        )
    }

    fn diff(a: &str, b: &str) -> (usize, usize) {
        let prefix = a.bytes().zip(b.bytes()).take_while(|(x, y)| x == y).count();
        let suffix = a.bytes().rev().zip(b.bytes().rev()).take_while(|(x, y)| x == y).count();
        (prefix, suffix)
    }

    #[test]
    fn only_the_value_changes() {
        assert_eq!(get(SAMPLE, 504230).as_deref(), Some("-novid \"x\""));
        let out = set(SAMPLE, 504230, "\"/a b/savesync-run\" %command% -novid").unwrap();
        assert_eq!(
            get(&out, 504230).as_deref(),
            Some("\"/a b/savesync-run\" %command% -novid")
        );
        let (prefix, suffix) = diff(SAMPLE, &out);
        let start = SAMPLE.find("\"-novid").unwrap();
        assert!(prefix >= start && SAMPLE.len() - suffix <= start + "\"-novid \\\"x\\\"\"".len());
        assert_eq!(set(&out, 504230, "-novid \"x\"").unwrap(), SAMPLE);
    }

    #[test]
    fn a_missing_key_or_app_is_added_in_place() {
        let out = set(SAMPLE, 620, "\"/s\" %command%").unwrap();
        assert_eq!(get(&out, 620).as_deref(), Some("\"/s\" %command%"));
        assert!(out.contains("\t\t\t\t\t\t\"LaunchOptions\"\t\t\"\\\"/s\\\" %command%\"\n\t\t\t\t\t}"));
        let out = set(SAMPLE, 10, "\"/s\" %command%").unwrap();
        assert_eq!(get(&out, 10).as_deref(), Some("\"/s\" %command%"));
        assert_eq!(get(&out, 504230).as_deref(), Some("-novid \"x\""));
    }

    #[test]
    fn an_unknown_structure_is_left_alone() {
        assert_eq!(set("\"UserLocalConfigStore\"\n{\n}\n", 10, "x"), None);
    }

    #[test]
    fn several_games_change_in_one_pass() {
        let odd = r#"cmd "C:\a b" & x"#;
        let values = [(504230, odd.to_owned()), (620, "-y".to_owned())];
        for (text, eol) in [(SAMPLE.to_owned(), "\n"), (SAMPLE.replace('\n', "\r\n"), "\r\n")] {
            let mut pick = |id: u32, _: &str| values.iter().find(|(a, _)| *a == id).map(|(_, v)| v.clone());
            let out = edit(&text, &mut pick, &[(10, "-z".to_owned())]).unwrap();
            assert_eq!(out.matches('\n').count(), out.matches(eol).count());
            let read = read(&out).unwrap();
            assert_eq!(read[..2], values[..]);
            assert_eq!(read[2], (10, "-z".to_owned()));
        }
    }

    #[test]
    fn a_game_with_other_blocks_keeps_its_option() {
        let text = SAMPLE.replace(
            "\t\t\t\t\t}\n\t\t\t\t\t\"620\"",
            "\t\t\t\t\t\t\"cloud\"\n\t\t\t\t\t\t{\n\t\t\t\t\t\t\t\"LaunchOptions\"\t\t\"autre\"\n\t\t\t\t\t\t}\n\t\t\t\t\t}\n\t\t\t\t\t\"620\"",
        );
        assert_ne!(text, SAMPLE);
        assert_eq!(get(&text, 504230).as_deref(), Some("-novid \"x\""));
        let out = set(&text, 504230, "-y").unwrap();
        assert!(out.contains("\"autre\""));
        assert_eq!(get(&out, 504230).as_deref(), Some("-y"));
    }
}
