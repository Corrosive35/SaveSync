use std::fmt::Write as _;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use savesync_core::Sha256;
use savesync_core::registry::{
    REG_BINARY, REG_DWORD, REG_SZ, RegKey, RegValue, RegistryExport, RegistryKeyPath, is_valid_key_name,
    is_valid_value_name, same_name, utf16_units,
};

use super::build_export;

pub(crate) const USER_REG: &str = "user.reg";
pub(crate) const MAGIC: &str = "WINE REGISTRY Version 2";
/// Verrou de Proton pendant la préparation du prefix, avant chaque lancement.
pub(crate) const LOCK_FILE: &str = "pfx.lock";

const ESCAPES: &[u8; 32] = b".......abtnvfr.............e....";
const FILETIME_1970: u64 = 116_444_736_000_000_000;

pub(crate) fn user_reg(compat: &Path) -> PathBuf {
    wine_dir(compat).join(USER_REG)
}

/// Proton range le prefix dans `pfx/` ; Heroic et Lutris en Wine utilisent directement leur dossier.
pub(crate) fn wine_dir(compat: &Path) -> PathBuf {
    if proton_layout(compat) {
        compat.join("pfx")
    } else {
        compat.to_path_buf()
    }
}

fn proton_layout(compat: &Path) -> bool {
    fs::symlink_metadata(compat.join("pfx")).is_ok_and(|m| m.is_dir())
}

/// Les blocs des autres clés sont gardés octet pour octet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Document {
    header: Vec<u8>,
    blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Block {
    raw: Vec<u8>,
    path: Option<Vec<String>>,
}

impl Document {
    /// `None` si ce n'est pas un registre que Wine relirait.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if !bytes.starts_with(MAGIC.as_bytes()) {
            return None;
        }
        let mut header = Vec::new();
        let mut blocks: Vec<Block> = Vec::new();
        for line in bytes.split_inclusive(|b| *b == b'\n') {
            if line.first() == Some(&b'[') {
                blocks.push(Block {
                    raw: line.to_vec(),
                    path: key_path(line),
                });
            } else if let Some(block) = blocks.last_mut() {
                block.raw.extend_from_slice(line);
            } else {
                header.extend_from_slice(line);
            }
        }
        Some(Self { header, blocks })
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = self.header.clone();
        for block in &self.blocks {
            out.extend_from_slice(&block.raw);
        }
        out
    }

    /// Clés brutes (chemins relatifs à `key`) ; Wine n'écrit pas les clés intermédiaires sans valeur.
    pub fn export(&self, key: &RegistryKeyPath) -> Option<Vec<RegKey>> {
        let depth = key.components().len();
        let keys: Vec<RegKey> = self
            .blocks
            .iter()
            .filter_map(|block| {
                let path = block.path.as_ref().filter(|p| key.contains(p))?;
                Some(RegKey {
                    path: path[depth..].to_vec(),
                    values: parse_values(&block.raw),
                })
            })
            .collect();
        (!keys.is_empty()).then_some(keys)
    }

    pub fn export_hash(&self, key: &RegistryKeyPath) -> Option<Sha256> {
        self.export(key).map(|raw| build_export(key, raw).export.sha256())
    }

    /// Ce que l'export ne sait pas représenter (nom de clé ou de valeur) est gardé tel quel : il n'a pas de copie.
    pub fn replace(&mut self, key: &RegistryKeyPath, export: Option<&RegistryExport>, now: SystemTime) {
        let ours = |block: &Block| {
            block
                .path
                .as_ref()
                .is_some_and(|p| key.contains(p) && p.iter().all(|c| is_valid_key_name(c)))
        };
        let first = self.blocks.iter().position(ours);
        let mut kept: Vec<(Vec<String>, Vec<RegValue>)> = Vec::new();
        for block in self.blocks.iter().filter(|b| ours(b)) {
            let odd: Vec<RegValue> = parse_values(&block.raw)
                .into_iter()
                .filter(|v| !is_valid_value_name(&v.name))
                .collect();
            if let (Some(path), false) = (&block.path, odd.is_empty()) {
                kept.push((path.clone(), odd));
            }
        }
        self.blocks.retain(|block| !ours(block));
        let empty = [];
        let wanted = export.map_or(&empty[..], RegistryExport::keys);
        if wanted.is_empty() && kept.is_empty() {
            return;
        }
        let at = first.unwrap_or(self.blocks.len());
        let previous = match at.checked_sub(1) {
            Some(index) => &mut self.blocks[index].raw,
            None => &mut self.header,
        };
        if !previous.is_empty() && !previous.ends_with(b"\n") {
            previous.push(b'\n');
        }
        let mut rendered: Vec<Block> = Vec::new();
        for entry in wanted {
            let mut path = key.components().to_vec();
            path.extend(entry.path.iter().cloned());
            let mut values = entry.values.clone();
            if let Some(index) = kept.iter().position(|(p, _)| same_path(p, &path)) {
                values.extend(kept.remove(index).1);
            }
            rendered.push(Block {
                raw: render_block(&path, &values, now).into_bytes(),
                path: Some(path),
            });
        }
        for (path, values) in kept {
            rendered.push(Block {
                raw: render_block(&path, &values, now).into_bytes(),
                path: Some(path),
            });
        }
        self.blocks.splice(at..at, rendered);
    }
}

fn same_path(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| same_name(x, y))
}

fn key_path(line: &[u8]) -> Option<Vec<String>> {
    let text = std::str::from_utf8(line).ok()?;
    let (units, _) = unescape_until(&text[1..], ']')?;
    let name = String::from_utf16(&units).ok()?;
    Some(name.split('\\').map(str::to_owned).collect())
}

/// Comme `parse_strW` de Wine : `\x` (4 chiffres au plus), octal, échappements C, sinon le caractère lui-même.
fn unescape_until(text: &str, end: char) -> Option<(Vec<u16>, &str)> {
    let mut units = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((index, c)) = chars.next() {
        if c == end {
            return Some((units, &text[index + c.len_utf8()..]));
        }
        if c != '\\' {
            let mut buffer = [0u16; 2];
            units.extend_from_slice(c.encode_utf16(&mut buffer));
            continue;
        }
        let (_, escaped) = chars.next()?;
        let unit = match escaped {
            'a' => 7,
            'b' => 8,
            'e' => 27,
            'f' => 12,
            'n' => 10,
            'r' => 13,
            't' => 9,
            'v' => 11,
            'x' => {
                let mut value: u32 = 0;
                let mut digits = 0;
                while digits < 4
                    && let Some(&(_, d)) = chars.peek()
                    && let Some(n) = d.to_digit(16)
                {
                    value = value * 16 + n;
                    digits += 1;
                    chars.next();
                }
                if digits == 0 { u32::from('x') } else { value }
            }
            '0'..='7' => {
                let mut value = escaped.to_digit(8)?;
                let mut digits = 1;
                while digits < 3
                    && let Some(&(_, d)) = chars.peek()
                    && let Some(n) = d.to_digit(8)
                {
                    value = value * 8 + n;
                    digits += 1;
                    chars.next();
                }
                value
            }
            other => {
                let mut buffer = [0u16; 2];
                units.extend_from_slice(other.encode_utf16(&mut buffer));
                continue;
            }
        };
        units.push(u16::try_from(unit).ok()?);
    }
    None
}

/// Comme `dump_strW` de Wine : tout reste en ASCII.
fn escape(out: &mut String, units: &[u16], specials: [char; 2]) {
    for (index, &unit) in units.iter().enumerate() {
        let next = units.get(index + 1).copied();
        if unit > 127 {
            if next.is_some_and(|n| n < 128 && (n as u8).is_ascii_hexdigit()) {
                let _ = write!(out, "\\x{unit:04x}");
            } else {
                let _ = write!(out, "\\x{unit:x}");
            }
            continue;
        }
        if unit < 32 {
            let escape = ESCAPES[unit as usize];
            if escape != b'.' {
                out.push('\\');
                out.push(char::from(escape));
            } else if next.is_some_and(|n| (u16::from(b'0')..=u16::from(b'7')).contains(&n)) {
                let _ = write!(out, "\\{unit:03o}");
            } else {
                let _ = write!(out, "\\{unit:o}");
            }
            continue;
        }
        let c = char::from(unit as u8);
        if c == '\\' || specials.contains(&c) {
            out.push('\\');
        }
        out.push(c);
    }
}

fn utf16(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn terminated_units(data: &[u8]) -> Option<Vec<u16>> {
    utf16_units(data).filter(|units| units.last() == Some(&0))
}

fn render_block(path: &[String], values: &[RegValue], now: SystemTime) -> String {
    let mut out = String::from("[");
    for (index, component) in path.iter().enumerate() {
        if index > 0 {
            out.push_str("\\\\");
        }
        escape(&mut out, &utf16(component), ['[', ']']);
    }
    let since = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let filetime = FILETIME_1970 + u64::try_from(since.as_nanos() / 100).unwrap_or(0);
    let _ = write!(out, "] {}\n#time={filetime:x}\n", since.as_secs());
    for value in values {
        render_value(&mut out, value);
    }
    out.push('\n');
    out
}

fn render_value(out: &mut String, value: &RegValue) {
    let start = out.len();
    if value.name.is_empty() {
        out.push_str("@=");
    } else {
        out.push('"');
        escape(out, &utf16(&value.name), ['"', '"']);
        out.push_str("\"=");
    }
    match value.kind {
        REG_SZ | 2 | 7 => {
            if let Some(units) = terminated_units(&value.data) {
                if value.kind != REG_SZ {
                    let _ = write!(out, "str({:x}):", value.kind);
                }
                out.push('"');
                escape(out, &units[..units.len() - 1], ['"', '"']);
                out.push_str("\"\n");
                return;
            }
        }
        REG_DWORD if value.data.len() == 4 => {
            let number = u32::from_le_bytes([value.data[0], value.data[1], value.data[2], value.data[3]]);
            let _ = writeln!(out, "dword:{number:08x}");
            return;
        }
        _ => {}
    }
    if value.kind == REG_BINARY {
        out.push_str("hex:");
    } else {
        let _ = write!(out, "hex({:x}):", value.kind);
    }
    let mut count = out.len() - start;
    for (index, byte) in value.data.iter().enumerate() {
        let _ = write!(out, "{byte:02x}");
        count += 2;
        if index + 1 < value.data.len() {
            out.push(',');
            count += 1;
            if count > 76 {
                out.push_str("\\\n  ");
                count = 2;
            }
        }
    }
    out.push('\n');
}

/// Une valeur au format inconnu est laissée de côté : jamais de valeur inventée.
fn parse_values(raw: &[u8]) -> Vec<RegValue> {
    let Ok(text) = std::str::from_utf8(raw) else {
        return raw
            .split_inclusive(|b| *b == b'\n')
            .skip(1)
            .filter_map(|line| parse_value_line(std::str::from_utf8(line).ok()?.trim_end_matches(['\r', '\n'])))
            .collect();
    };
    let lines: Vec<&str> = text.lines().skip(1).map(|l| l.trim_end_matches('\r')).collect();
    let mut values = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let mut line = lines[index].to_owned();
        index += 1;
        if !(line.starts_with('"') || line.starts_with('@')) {
            continue;
        }
        while line.ends_with('\\') && index < lines.len() && is_hex_value(&line) {
            line.pop();
            line.push_str(lines[index].trim_start());
            index += 1;
        }
        values.extend(parse_value_line(&line));
    }
    values
}

fn is_hex_value(line: &str) -> bool {
    value_data(line).is_some_and(|(_, data)| data.starts_with("hex"))
}

fn value_data(line: &str) -> Option<(String, &str)> {
    if let Some(rest) = line.strip_prefix("@=") {
        return Some((String::new(), rest));
    }
    let (units, rest) = unescape_until(line.strip_prefix('"')?, '"')?;
    Some((String::from_utf16(&units).ok()?, rest.strip_prefix('=')?))
}

fn parse_value_line(line: &str) -> Option<RegValue> {
    let (name, data) = value_data(line)?;
    let string = |kind: u32, text: &str| -> Option<RegValue> {
        let (mut units, rest) = unescape_until(text.strip_prefix('"')?, '"')?;
        if !rest.trim().is_empty() {
            return None;
        }
        units.push(0);
        Some(RegValue {
            name: name.clone(),
            kind,
            data: units.iter().flat_map(|u| u.to_le_bytes()).collect(),
        })
    };
    if data.starts_with('"') {
        return string(REG_SZ, data);
    }
    if let Some(rest) = data.strip_prefix("str:") {
        return string(REG_SZ, rest);
    }
    if let Some(rest) = data.strip_prefix("str(") {
        let (kind, rest) = rest.split_once("):")?;
        return string(u32::from_str_radix(kind, 16).ok()?, rest);
    }
    if let Some(hex) = data.strip_prefix("dword:") {
        let number = u32::from_str_radix(hex.trim(), 16).ok()?;
        return Some(RegValue::dword(&name, number));
    }
    let (kind, bytes) = if let Some(bytes) = data.strip_prefix("hex:") {
        (REG_BINARY, bytes)
    } else {
        let (kind, bytes) = data.strip_prefix("hex(")?.split_once("):")?;
        (u32::from_str_radix(kind, 16).ok()?, bytes)
    };
    let data = bytes
        .split(',')
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .map(|b| u8::from_str_radix(b, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    Some(RegValue { name, kind, data })
}

/// Tenu pendant l'écriture : Proton attend avant de préparer le prefix, donc avant de lancer Wine.
#[derive(Debug)]
pub(crate) struct PrefixGuard {
    _file: Option<File>,
}

/// `None` : Proton prépare le prefix, ou un processus Wine l'utilise encore.
pub(crate) fn lock_prefix(compat: &Path) -> io::Result<Option<PrefixGuard>> {
    let mut file = None;
    if proton_layout(compat) {
        let lock = File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(compat.join(LOCK_FILE))?;
        match lock.try_lock() {
            Ok(()) => file = Some(lock),
            Err(fs::TryLockError::WouldBlock) => return Ok(None),
            Err(fs::TryLockError::Error(error)) => return Err(error),
        }
    }
    if wine_running(compat) {
        return Ok(None);
    }
    Ok(Some(PrefixGuard { _file: file }))
}

/// Pour l'aperçu : rien n'est créé.
pub(crate) fn prefix_busy(compat: &Path) -> bool {
    if let Ok(file) = File::options().read(true).write(true).open(compat.join(LOCK_FILE))
        && matches!(file.try_lock(), Err(fs::TryLockError::WouldBlock))
    {
        return true;
    }
    wine_running(compat)
}

/// `WINEPREFIX` plutôt que `STEAM_COMPAT_DATA_PATH` : `savesync run`, lancé par Steam, porte déjà ce dernier.
#[cfg(target_os = "linux")]
pub(crate) fn wine_running(compat: &Path) -> bool {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let prefix = wine_dir(compat);
    let real = fs::canonicalize(&prefix).unwrap_or_else(|_| prefix.clone());
    let me = std::process::id().to_string();
    let Ok(entries) = fs::read_dir("/proc") else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name == me.as_str() || !name.as_bytes().iter().all(u8::is_ascii_digit) {
            continue;
        }
        let Ok(environ) = fs::read(entry.path().join("environ")) else {
            continue;
        };
        for var in environ.split(|b| *b == 0) {
            let Some(value) = var.strip_prefix(b"WINEPREFIX=") else {
                continue;
            };
            let value = Path::new(OsStr::from_bytes(value));
            let trimmed = Path::new(value.as_os_str()).components().collect::<PathBuf>();
            if trimmed == prefix || fs::canonicalize(&trimmed).is_ok_and(|p| p == real) {
                return true;
            }
        }
    }
    false
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn wine_running(_: &Path) -> bool {
    false
}

#[derive(Debug)]
pub(crate) struct Edit<'a> {
    pub key: &'a RegistryKeyPath,
    pub expected: Option<Sha256>,
    pub export: Option<&'a RegistryExport>,
}

#[derive(Debug)]
pub(crate) enum MergeError {
    InUse,
    Unreadable,
    Changed(String),
    Integrity,
    Io(io::Error),
}

impl From<io::Error> for MergeError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// Tout ou rien : un seul renommage remplace `user.reg`, après vérification de l'état attendu.
pub(crate) fn merge(compat: &Path, edits: &[Edit<'_>], safety_copy: Option<&Path>) -> Result<(), MergeError> {
    let _guard = lock_prefix(compat)?.ok_or(MergeError::InUse)?;
    let path = user_reg(compat);
    let original = fs::read(&path)?;
    let document = Document::parse(&original).ok_or(MergeError::Unreadable)?;
    for edit in edits {
        if document.export_hash(edit.key) != edit.expected {
            return Err(MergeError::Changed(edit.key.to_string()));
        }
    }
    let mut updated = document;
    let now = SystemTime::now();
    for edit in edits {
        updated.replace(edit.key, edit.export, now);
    }
    if let Some(copy) = safety_copy {
        write_synced(copy, &original)?;
    }
    replace_file(&path, &updated.to_bytes(), &original)?;
    let check = fs::read(&path)
        .ok()
        .and_then(|bytes| Document::parse(&bytes))
        .is_some_and(|written| {
            edits
                .iter()
                .all(|edit| written.export_hash(edit.key) == edit.export.map(RegistryExport::sha256))
        });
    if !check {
        let _ = replace_file(&path, &original, &fs::read(&path).unwrap_or_default());
        return Err(MergeError::Integrity);
    }
    Ok(())
}

fn write_synced(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = File::create(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn replace_file(path: &Path, bytes: &[u8], expected: &[u8]) -> Result<(), MergeError> {
    let dir = path.parent().ok_or_else(|| io::Error::other("fichier sans dossier"))?;
    let temp = dir.join(format!(".savesync-{}.tmp", uuid::Uuid::new_v4().simple()));
    let result = (|| {
        write_synced(&temp, bytes)?;
        if let Ok(metadata) = fs::metadata(path) {
            fs::set_permissions(&temp, metadata.permissions())?;
        }
        if fs::read(path)? != expected {
            return Err(MergeError::Changed(path.display().to_string()));
        }
        fs::rename(&temp, path)?;
        #[cfg(unix)]
        if let Ok(dir) = File::open(dir) {
            let _ = dir.sync_all();
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}
