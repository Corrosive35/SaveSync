//! Écriture chirurgicale de `shortcuts.vdf` (binaire) : seuls les octets de la valeur changent.

use crate::detect::steam::legacy_shortcut_appid;

const TABLE: u8 = 0x00;
const STRING: u8 = 0x01;
const INT32: u8 = 0x02;
const FLOAT32: u8 = 0x03;
const UINT64: u8 = 0x07;
const END: u8 = 0x08;
const END_ALT: u8 = 0x0B;

#[derive(Debug, Default)]
struct Entry {
    appid: Option<u32>,
    name: String,
    exe: String,
    value: Option<(usize, usize)>,
    end: usize,
}

impl Entry {
    fn appid(&self) -> u32 {
        self.appid
            .unwrap_or_else(|| legacy_shortcut_appid(&self.exe, &self.name))
    }

    fn option<'a>(&self, data: &'a [u8]) -> Option<&'a str> {
        self.value
            .map_or(Some(""), |(start, end)| std::str::from_utf8(&data[start..end]).ok())
    }
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl Reader<'_> {
    fn cstring(&mut self) -> Option<(usize, usize)> {
        let start = self.pos;
        let end = start + self.data.get(start..)?.iter().position(|&b| b == 0)?;
        self.pos = end + 1;
        Some((start, end))
    }

    fn text(&self, span: (usize, usize)) -> String {
        String::from_utf8_lossy(&self.data[span.0..span.1]).into_owned()
    }

    fn skip(&mut self, n: usize) -> Option<()> {
        (self.pos + n <= self.data.len()).then(|| self.pos += n)
    }

    fn skip_table(&mut self, depth: usize) -> Option<()> {
        if depth > 16 {
            return None;
        }
        loop {
            let kind = *self.data.get(self.pos)?;
            self.pos += 1;
            if kind == END || kind == END_ALT {
                return Some(());
            }
            self.cstring()?;
            match kind {
                TABLE => self.skip_table(depth + 1)?,
                STRING => {
                    self.cstring()?;
                }
                INT32 | FLOAT32 => self.skip(4)?,
                UINT64 => self.skip(8)?,
                _ => return None,
            }
        }
    }

    /// Lit une table et rend la position de son octet de fin.
    fn table(
        &mut self,
        depth: usize,
        mut visit: impl FnMut(&mut Self, u8, String, usize) -> Option<bool>,
    ) -> Option<usize> {
        if depth > 16 {
            return None;
        }
        loop {
            let kind = *self.data.get(self.pos)?;
            if kind == END || kind == END_ALT {
                let at = self.pos;
                self.pos += 1;
                return Some(at);
            }
            self.pos += 1;
            let key = self.cstring()?;
            let key = self.text(key);
            if visit(self, kind, key, depth)? {
                continue;
            }
            match kind {
                TABLE => self.skip_table(depth + 1)?,
                STRING => {
                    self.cstring()?;
                }
                INT32 | FLOAT32 => self.skip(4)?,
                UINT64 => self.skip(8)?,
                _ => return None,
            }
        }
    }
}

fn entries(data: &[u8]) -> Option<Vec<Entry>> {
    let mut reader = Reader { data, pos: 0 };
    let mut found = Vec::new();
    let mut seen_root = false;
    reader.table(0, |reader, kind, key, _| {
        if kind != TABLE || !key.eq_ignore_ascii_case("shortcuts") || seen_root {
            return Some(false);
        }
        seen_root = true;
        reader.table(1, |reader, kind, _, _| {
            if kind != TABLE {
                return Some(false);
            }
            let mut entry = Entry::default();
            let end = reader.table(2, |reader, kind, key, _| match kind {
                STRING => {
                    let span = reader.cstring()?;
                    if key.eq_ignore_ascii_case("LaunchOptions") {
                        entry.value.get_or_insert(span);
                    } else if key.eq_ignore_ascii_case("AppName") {
                        entry.name = reader.text(span);
                    } else if key.eq_ignore_ascii_case("Exe") {
                        entry.exe = reader.text(span);
                    }
                    Some(true)
                }
                INT32 if key.eq_ignore_ascii_case("appid") => {
                    let bytes: [u8; 4] = reader.data.get(reader.pos..reader.pos + 4)?.try_into().ok()?;
                    reader.pos += 4;
                    entry.appid = Some(u32::from_le_bytes(bytes));
                    Some(true)
                }
                _ => Some(false),
            })?;
            entry.end = end;
            found.push(entry);
            Some(true)
        })?;
        Some(true)
    })?;
    seen_root.then_some(found)
}

/// L'option de chaque raccourci. Une option qui n'est pas de l'UTF-8 n'est pas rendue : la réécrire l'abîmerait.
pub fn read(data: &[u8]) -> Option<Vec<(u32, String)>> {
    let entries = entries(data)?;
    Some(
        entries
            .iter()
            .filter_map(|entry| Some((entry.appid(), entry.option(data)?.to_owned())))
            .collect(),
    )
}

/// Pour chercher seulement : ne sert jamais à réécrire.
pub fn read_lossy(data: &[u8]) -> Option<Vec<String>> {
    let value = |entry: &Entry| entry.value.map_or(&b""[..], |(start, end)| &data[start..end]);
    let entries = entries(data)?;
    Some(
        entries
            .iter()
            .map(|entry| String::from_utf8_lossy(value(entry)).into_owned())
            .collect(),
    )
}

/// `pick` rend la nouvelle option d'un raccourci, ou `None` pour ne pas y toucher.
/// `None` : fichier illisible, ou résultat qui ne se relit pas comme prévu ; rien n'est à écrire.
pub fn edit(data: &[u8], pick: &mut dyn FnMut(u32, &str) -> Option<String>) -> Option<Vec<u8>> {
    let mut wanted = Vec::new();
    let mut out = Vec::with_capacity(data.len() + 1024);
    let mut done = 0;
    for entry in entries(data)? {
        let Some(current) = entry.option(data) else {
            continue;
        };
        let Some(value) = pick(entry.appid(), current) else {
            wanted.push((entry.appid(), current.to_owned()));
            continue;
        };
        if value.contains('\0') {
            return None;
        }
        match entry.value {
            Some((start, end)) => {
                out.extend_from_slice(&data[done..start]);
                out.extend_from_slice(value.as_bytes());
                done = end;
            }
            None => {
                out.extend_from_slice(&data[done..entry.end]);
                out.push(STRING);
                out.extend_from_slice(b"LaunchOptions\0");
                out.extend_from_slice(value.as_bytes());
                out.push(0);
                done = entry.end;
            }
        }
        wanted.push((entry.appid(), value));
    }
    out.extend_from_slice(&data[done..]);
    (read(&out)? == wanted).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::detect::vdf::{Table, Value, write_binary};

    fn get(data: &[u8], appid: u32) -> Option<String> {
        read(data)?.into_iter().find(|(id, _)| *id == appid).map(|(_, v)| v)
    }

    fn set(data: &[u8], appid: u32, value: &str) -> Option<Vec<u8>> {
        edit(data, &mut |id, _| (id == appid).then(|| value.to_owned()))
    }

    fn file(with_options: bool) -> Vec<u8> {
        let mut first = vec![
            ("appid".to_owned(), Value::Int(-123_456)),
            ("AppName".to_owned(), Value::Str("Jeu".into())),
            ("Exe".to_owned(), Value::Str("\"/jeu/jeu\"".into())),
        ];
        if with_options {
            first.push(("LaunchOptions".to_owned(), Value::Str("-x".into())));
        }
        first.push((
            "tags".to_owned(),
            Value::Table(Table(vec![("0".into(), Value::Str("a".into()))])),
        ));
        let second = vec![
            ("AppName".to_owned(), Value::Str("Autre".into())),
            ("Exe".to_owned(), Value::Str("/autre".into())),
        ];
        write_binary(&Table(vec![(
            "shortcuts".into(),
            Value::Table(Table(vec![
                ("0".into(), Value::Table(Table(first))),
                ("1".into(), Value::Table(Table(second))),
            ])),
        )]))
    }

    #[test]
    fn only_the_value_changes() {
        let appid = (-123_456_i32).cast_unsigned();
        let data = file(true);
        assert_eq!(get(&data, appid).as_deref(), Some("-x"));
        let out = set(&data, appid, "\"/s\" %command% -x").unwrap();
        assert_eq!(get(&out, appid).as_deref(), Some("\"/s\" %command% -x"));
        let at = data.windows(3).position(|w| w == b"-x\0").unwrap();
        assert_eq!(&out[..at], &data[..at]);
        assert_eq!(&out[at + "\"/s\" %command% -x".len()..], &data[at + 2..]);
        assert_eq!(set(&out, appid, "-x").unwrap(), data);
    }

    #[test]
    fn a_missing_value_is_added_to_its_shortcut_only() {
        let appid = (-123_456_i32).cast_unsigned();
        let data = file(false);
        assert_eq!(get(&data, appid).as_deref(), Some(""));
        let out = set(&data, appid, "\"/s\" %command%").unwrap();
        assert_eq!(get(&out, appid).as_deref(), Some("\"/s\" %command%"));
        let other = legacy_shortcut_appid("/autre", "Autre");
        assert_eq!(get(&out, other).as_deref(), Some(""));
        let appids: Vec<u32> = read(&out).unwrap().iter().map(|(id, _)| *id).collect();
        assert_eq!(appids, [appid, other]);
        let table = crate::detect::vdf::parse_binary(&out).unwrap();
        assert!(table.path(&["shortcuts", "0", "tags", "0"]).is_some());
    }

    #[test]
    fn an_unreadable_file_is_left_alone() {
        assert_eq!(set(b"\x00shortcuts\0\x09bad", 1, "x"), None);
        assert_eq!(set(&file(true), 42, "x").unwrap(), file(true));
    }

    #[test]
    fn an_option_that_is_not_utf8_is_never_rewritten() {
        let mut data = file(true);
        let at = data.windows(3).position(|w| w == b"-x\0").unwrap();
        data[at + 1] = 0xE9;
        let appid = (-123_456_i32).cast_unsigned();
        assert_eq!(get(&data, appid), None);
        assert_eq!(set(&data, appid, "-y").unwrap(), data);
        let other = legacy_shortcut_appid("/autre", "Autre");
        let out = set(&data, other, "-y").unwrap();
        assert_eq!(get(&out, other).as_deref(), Some("-y"));
        assert!(out.windows(3).any(|w| w == [b'-', 0xE9, 0]));
    }
}
