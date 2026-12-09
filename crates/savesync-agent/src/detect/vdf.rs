use thiserror::Error;

pub const MAX_DEPTH: usize = 64;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Str(String),
    Int(i32),
    Float(f32),
    UInt64(u64),
    Table(Table),
}

impl Value {
    pub fn as_table(&self) -> Option<&Table> {
        match self {
            Self::Table(table) => Some(table),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::Str(text) => Some(text),
            _ => None,
        }
    }

    /// Steam range l'appid des raccourcis en i32 signé : relu en non signé (`-1294967295` → `3000000001`).
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Str(text) => text.trim().parse().ok(),
            Self::Int(value) => Some(u64::from(*value as u32)),
            Self::UInt64(value) => Some(*value),
            Self::Float(_) | Self::Table(_) => None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Table(pub Vec<(String, Value)>);

impl Table {
    /// Les clés de Steam changent de casse selon les versions (`AppName` / `appname`).
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v)
    }

    pub fn table(&self, key: &str) -> Option<&Table> {
        self.get(key).and_then(Value::as_table)
    }

    pub fn str(&self, key: &str) -> Option<&str> {
        self.get(key).and_then(Value::as_str)
    }

    pub fn path(&self, keys: &[&str]) -> Option<&Value> {
        let (last, parents) = keys.split_last()?;
        let mut table = self;
        for key in parents {
            table = table.table(key)?;
        }
        table.get(last)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum VdfError {
    #[error("VDF : plus de {MAX_DEPTH} niveaux d'imbrication")]
    TooDeep,
    #[error("VDF : fin de fichier inattendue (octet {0})")]
    UnexpectedEnd(usize),
    #[error("VDF binaire : type {kind:#04x} inconnu à l'octet {offset}")]
    UnknownType { kind: u8, offset: usize },
    #[error("VDF texte : structure invalide à l'octet {0}")]
    Syntax(usize),
}

pub fn parse_text(text: &str) -> Result<Table, VdfError> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lexer = Lexer {
        bytes: text.as_bytes(),
        text,
        pos: 0,
    };
    let mut stack: Vec<(String, Table)> = vec![(String::new(), Table::default())];
    let mut pending_key: Option<String> = None;
    while let Some(token) = lexer.next_token() {
        match token {
            Token::Open => {
                if stack.len() > MAX_DEPTH {
                    return Err(VdfError::TooDeep);
                }
                let key = pending_key.take().unwrap_or_default();
                stack.push((key, Table::default()));
            }
            Token::Close => {
                pending_key = None;
                if stack.len() > 1 {
                    let (key, table) = stack.pop().unwrap_or_default();
                    if let Some((_, parent)) = stack.last_mut() {
                        parent.0.push((key, Value::Table(table)));
                    }
                }
            }
            Token::Word(word) => match pending_key.take() {
                None => pending_key = Some(word),
                Some(key) => {
                    if let Some((_, table)) = stack.last_mut() {
                        table.0.push((key, Value::Str(word)));
                    }
                }
            },
        }
    }
    while stack.len() > 1 {
        let (key, table) = stack.pop().unwrap_or_default();
        if let Some((_, parent)) = stack.last_mut() {
            parent.0.push((key, Value::Table(table)));
        }
    }
    Ok(stack.pop().map(|(_, table)| table).unwrap_or_default())
}

enum Token {
    Open,
    Close,
    Word(String),
}

struct Lexer<'a> {
    bytes: &'a [u8],
    text: &'a str,
    pos: usize,
}

impl Lexer<'_> {
    fn next_token(&mut self) -> Option<Token> {
        loop {
            let byte = *self.bytes.get(self.pos)?;
            match byte {
                b' ' | b'\t' | b'\r' | b'\n' => self.pos += 1,
                b'/' if self.bytes.get(self.pos + 1) == Some(&b'/') => self.skip_line(),
                // Condition de plateforme (`"clé" "valeur" [$WIN32]`) : ignorée.
                b'[' => match self.bytes[self.pos..].iter().position(|&b| b == b']') {
                    Some(end) => self.pos += end + 1,
                    None => self.pos = self.bytes.len(),
                },
                b'{' => {
                    self.pos += 1;
                    return Some(Token::Open);
                }
                b'}' => {
                    self.pos += 1;
                    return Some(Token::Close);
                }
                b'"' => return Some(Token::Word(self.quoted())),
                _ => return Some(Token::Word(self.bare())),
            }
        }
    }

    fn skip_line(&mut self) {
        match self.bytes[self.pos..].iter().position(|&b| b == b'\n') {
            Some(end) => self.pos += end + 1,
            None => self.pos = self.bytes.len(),
        }
    }

    fn quoted(&mut self) -> String {
        self.pos += 1;
        let mut out = String::new();
        let mut start = self.pos;
        while let Some(&byte) = self.bytes.get(self.pos) {
            match byte {
                b'"' => {
                    out.push_str(&self.text[start..self.pos]);
                    self.pos += 1;
                    return out;
                }
                b'\\' => {
                    out.push_str(&self.text[start..self.pos]);
                    let replacement = match self.bytes.get(self.pos + 1) {
                        Some(b'\\') => Some('\\'),
                        Some(b'"') => Some('"'),
                        Some(b'n') => Some('\n'),
                        Some(b't') => Some('\t'),
                        _ => None,
                    };
                    match replacement {
                        Some(ch) => {
                            out.push(ch);
                            self.pos += 2;
                        }
                        None => {
                            out.push('\\');
                            self.pos += 1;
                        }
                    }
                    start = self.pos;
                }
                _ => self.pos += 1,
            }
        }
        out.push_str(&self.text[start..]);
        out
    }

    fn bare(&mut self) -> String {
        let start = self.pos;
        while let Some(&byte) = self.bytes.get(self.pos) {
            if matches!(byte, b' ' | b'\t' | b'\r' | b'\n' | b'"' | b'{' | b'}') {
                break;
            }
            self.pos += 1;
        }
        self.text[start..self.pos].to_owned()
    }
}

const BIN_TABLE: u8 = 0x00;
const BIN_STRING: u8 = 0x01;
const BIN_INT32: u8 = 0x02;
const BIN_FLOAT32: u8 = 0x03;
const BIN_UINT64: u8 = 0x07;
const BIN_END: u8 = 0x08;
const BIN_END_ALT: u8 = 0x0B;

pub fn parse_binary(data: &[u8]) -> Result<Table, VdfError> {
    let mut reader = BinReader { data, pos: 0 };
    reader.table(0)
}

struct BinReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl BinReader<'_> {
    fn table(&mut self, depth: usize) -> Result<Table, VdfError> {
        if depth > MAX_DEPTH {
            return Err(VdfError::TooDeep);
        }
        let mut table = Table::default();
        // Le fichier de premier niveau peut s'arrêter sans `0x08` final : on l'accepte.
        while let Some(&kind) = self.data.get(self.pos) {
            let offset = self.pos;
            self.pos += 1;
            if kind == BIN_END || kind == BIN_END_ALT {
                return Ok(table);
            }
            let key = self.cstring()?;
            let value = match kind {
                BIN_TABLE => Value::Table(self.table(depth + 1)?),
                BIN_STRING => Value::Str(self.cstring()?),
                BIN_INT32 => Value::Int(i32::from_le_bytes(self.array()?)),
                BIN_FLOAT32 => Value::Float(f32::from_le_bytes(self.array()?)),
                BIN_UINT64 => Value::UInt64(u64::from_le_bytes(self.array()?)),
                _ => return Err(VdfError::UnknownType { kind, offset }),
            };
            table.0.push((key, value));
        }
        if depth == 0 {
            Ok(table)
        } else {
            Err(VdfError::UnexpectedEnd(self.pos))
        }
    }

    fn cstring(&mut self) -> Result<String, VdfError> {
        let rest = &self.data[self.pos..];
        let end = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or(VdfError::UnexpectedEnd(self.data.len()))?;
        let text = String::from_utf8_lossy(&rest[..end]).into_owned();
        self.pos += end + 1;
        Ok(text)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], VdfError> {
        let bytes = self
            .data
            .get(self.pos..self.pos + N)
            .ok_or(VdfError::UnexpectedEnd(self.data.len()))?;
        self.pos += N;
        let mut out = [0; N];
        out.copy_from_slice(bytes);
        Ok(out)
    }
}

#[cfg(test)]
pub(crate) fn write_binary(table: &Table) -> Vec<u8> {
    fn write(table: &Table, out: &mut Vec<u8>) {
        for (key, value) in &table.0 {
            let kind = match value {
                Value::Table(_) => BIN_TABLE,
                Value::Str(_) => BIN_STRING,
                Value::Int(_) => BIN_INT32,
                Value::Float(_) => BIN_FLOAT32,
                Value::UInt64(_) => BIN_UINT64,
            };
            out.push(kind);
            out.extend_from_slice(key.as_bytes());
            out.push(0);
            match value {
                Value::Table(child) => write(child, out),
                Value::Str(text) => {
                    out.extend_from_slice(text.as_bytes());
                    out.push(0);
                }
                Value::Int(v) => out.extend_from_slice(&v.to_le_bytes()),
                Value::Float(v) => out.extend_from_slice(&v.to_le_bytes()),
                Value::UInt64(v) => out.extend_from_slice(&v.to_le_bytes()),
            }
        }
        out.push(BIN_END);
    }
    let mut out = Vec::new();
    write(table, &mut out);
    out
}

#[cfg(test)]
pub(crate) fn write_text(table: &Table) -> String {
    fn quote(text: &str) -> String {
        let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    }
    fn write(table: &Table, indent: usize, out: &mut String) {
        let pad = "\t".repeat(indent);
        for (key, value) in &table.0 {
            match value {
                Value::Table(child) => {
                    out.push_str(&format!("{pad}{}\n{pad}{{\n", quote(key)));
                    write(child, indent + 1, out);
                    out.push_str(&format!("{pad}}}\n"));
                }
                Value::Str(text) => out.push_str(&format!("{pad}{}\t\t{}\n", quote(key), quote(text))),
                Value::Int(v) => out.push_str(&format!("{pad}{}\t\t\"{v}\"\n", quote(key))),
                Value::Float(v) => out.push_str(&format!("{pad}{}\t\t\"{v}\"\n", quote(key))),
                Value::UInt64(v) => out.push_str(&format!("{pad}{}\t\t\"{v}\"\n", quote(key))),
            }
        }
    }
    let mut out = String::new();
    write(table, 0, &mut out);
    out
}

#[cfg(test)]
pub(crate) fn table<K: Into<String>>(pairs: impl IntoIterator<Item = (K, Value)>) -> Table {
    Table(pairs.into_iter().map(|(k, v)| (k.into(), v)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(text: &str) -> Value {
        Value::Str(text.into())
    }

    #[test]
    fn text_format_with_escapes_like_the_prototype() {
        let text = "\"AppState\"\n{\n\t\"name\"\t\t\"Hollow \\\"Knight\\\"\"\n\t\"UserConfig\"\n\t{\n\t}\n}\n";
        let root = parse_text(text).unwrap();
        let state = root.table("AppState").unwrap();
        assert_eq!(state.str("name"), Some("Hollow \"Knight\""));
        assert_eq!(state.table("UserConfig"), Some(&Table::default()));
        assert_eq!(
            parse_text(&format!("\u{feff}{text}")).unwrap(),
            root,
            "marque d'ordre des octets"
        );
    }

    #[test]
    fn windows_paths_comments_conditions_and_bare_tokens() {
        let text = r#"
// commentaire
"libraryfolders"
{
	"0"
	{
		"path"		"C:\\Program Files (x86)\\Steam"   // fin de ligne
		"label"		""
	}
	"1" { path D:\Jeux "flag" "1" [$WIN32] }
}
"#;
        let root = parse_text(text).unwrap();
        let folders = root.table("LibraryFolders").unwrap();
        assert_eq!(
            folders.path(&["0", "path"]).and_then(Value::as_str),
            Some(r"C:\Program Files (x86)\Steam")
        );
        assert_eq!(folders.path(&["0", "label"]).and_then(Value::as_str), Some(""));
        assert_eq!(folders.path(&["1", "path"]).and_then(Value::as_str), Some(r"D:\Jeux"));
        assert_eq!(folders.path(&["1", "flag"]).and_then(Value::as_str), Some("1"));
    }

    #[test]
    fn text_format_is_tolerant_with_truncated_files() {
        let root = parse_text("\"a\" { \"b\" { \"c\" \"d\"").unwrap();
        assert_eq!(root.path(&["a", "b", "c"]).and_then(Value::as_str), Some("d"));
        let root = parse_text("\"a\" \"b\" } } \"c\" \"unterminated").unwrap();
        assert_eq!(root.str("a"), Some("b"));
        assert_eq!(root.str("c"), Some("unterminated"));
        assert!(parse_text("").unwrap().is_empty());
        assert!(matches!(
            parse_text(&"\"k\" {".repeat(MAX_DEPTH + 2)),
            Err(VdfError::TooDeep)
        ));
    }

    #[test]
    fn non_ascii_text_survives() {
        let root = parse_text("\"name\" \"Ведьмак 3 — Pokémon 東方\"").unwrap();
        assert_eq!(root.str("name"), Some("Ведьмак 3 — Pokémon 東方"));
    }

    #[test]
    fn binary_format_round_trip_like_the_prototype() {
        let shortcuts = table([(
            "shortcuts",
            Value::Table(table([(
                "0",
                Value::Table(table([
                    ("appid", Value::Int(-1_294_967_295)),
                    ("AppName", s("Céleste")),
                    ("tags", Value::Table(Table::default())),
                    ("LastPlayTime", Value::UInt64(7)),
                    ("Ratio", Value::Float(1.5)),
                ])),
            )])),
        )]);
        let parsed = parse_binary(&write_binary(&shortcuts)).unwrap();
        assert_eq!(parsed, shortcuts);
        let entry = parsed.path(&["shortcuts", "0"]).and_then(Value::as_table).unwrap();
        assert_eq!(entry.get("appid").and_then(Value::as_u64), Some(3_000_000_001));
        assert_eq!(entry.str("appname"), Some("Céleste"));
    }

    #[test]
    fn binary_format_rejects_garbage() {
        assert!(matches!(
            parse_binary(b"\x05key\0"),
            Err(VdfError::UnknownType { kind: 5, offset: 0 })
        ));
        assert!(matches!(
            parse_binary(b"\x00shortcuts\0\x01name\0Cel"),
            Err(VdfError::UnexpectedEnd(_))
        ));
        assert!(matches!(
            parse_binary(b"\x00a\0\x02n\0\x01"),
            Err(VdfError::UnexpectedEnd(_))
        ));
        let mut deep = Vec::new();
        for _ in 0..MAX_DEPTH + 2 {
            deep.extend_from_slice(b"\x00k\0");
        }
        assert!(matches!(parse_binary(&deep), Err(VdfError::TooDeep)));
        assert!(parse_binary(b"").unwrap().is_empty());
        assert_eq!(parse_binary(b"\x01k\0v\0").unwrap().str("k"), Some("v"));
    }

    #[test]
    fn invalid_utf8_is_replaced_not_fatal() {
        let parsed = parse_binary(b"\x01AppName\0Jeu \xff\0\x08").unwrap();
        assert_eq!(parsed.str("AppName"), Some("Jeu \u{fffd}"));
    }

    #[test]
    fn text_writer_round_trip() {
        let original = table([(
            "root",
            Value::Table(table([("path", s(r#"C:\Steam "x""#)), ("n", s("1"))])),
        )]);
        assert_eq!(parse_text(&write_text(&original)).unwrap(), original);
    }
}
