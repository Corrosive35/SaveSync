use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

use super::glob::escape;
use super::manifest::{Constraint, FileRule, ManifestGame};
use super::steam::{STEAM_ID64_BASE, SteamFileError, SteamInstall};
use super::vdf::{MAX_DEPTH, Table, Value};
use super::{Confidence, DetectedGame, GameContext, ScanOptions, ScanWarning, build_game};

const MAGIC_V27: u32 = 0x0756_4427;
const MAGIC_V28: u32 = 0x0756_4428;
const MAGIC_V29: u32 = 0x0756_4429;
const MAX_ENTRY: u32 = 16 << 20;
const MAX_STRING_TABLE: u64 = 64 << 20;
/// Chaque chaîne coûte au moins 24 octets en mémoire : un nombre annoncé énorme ne doit rien allouer.
const MAX_STRINGS: u32 = 4 << 20;
const MAX_CACHED_FILES: usize = 8;

#[derive(Debug, Clone, Default)]
pub(crate) struct CloudRules(BTreeMap<u32, CloudGame>);

#[derive(Debug, Clone)]
struct CloudGame {
    rules: ManifestGame,
    /// Tout le dossier du jeu : rien n'y distingue les saves des fichiers du jeu.
    to_confirm: bool,
}

type Parsed = BTreeMap<u32, Table>;

struct Cached {
    stamp: (u64, Option<SystemTime>),
    wanted: BTreeSet<u32>,
    found: Parsed,
}

/// Le fichier pèse souvent des dizaines de Mo : relu seulement quand Steam l'a changé.
static CACHE: Mutex<Option<HashMap<PathBuf, Cached>>> = Mutex::new(None);

impl CloudRules {
    pub(crate) fn load(
        install: &SteamInstall,
        appids: impl IntoIterator<Item = u32>,
        errors: &mut Vec<SteamFileError>,
    ) -> Self {
        let path = install.root.join("appcache").join("appinfo.vdf");
        let wanted: BTreeSet<u32> = appids.into_iter().collect();
        let Ok(metadata) = std::fs::metadata(&path) else {
            return Self::default();
        };
        if wanted.is_empty() {
            return Self::default();
        }
        let stamp = (metadata.len(), metadata.modified().ok());
        let mut cache = CACHE.lock().unwrap_or_else(PoisonError::into_inner);
        let files = cache.get_or_insert_with(HashMap::new);
        let fresh = files
            .get(&path)
            .is_some_and(|c| c.stamp == stamp && c.wanted.is_superset(&wanted));
        if !fresh {
            match read_ufs(&path, &wanted) {
                Ok(found) => {
                    if files.len() >= MAX_CACHED_FILES {
                        files.clear();
                    }
                    files.insert(path.clone(), Cached { stamp, wanted, found });
                }
                Err(error) => {
                    errors.push(SteamFileError { path, error });
                    return Self::default();
                }
            }
        }
        let Some(cached) = files.get(&path) else {
            return Self::default();
        };
        let accounts: Vec<u32> = install.users.iter().map(|u| u.account_id).collect();
        Self(
            cached
                .found
                .iter()
                .filter_map(|(&appid, ufs)| Some((appid, rules_game(appid, ufs, &accounts)?)))
                .collect(),
        )
    }
}

/// Le manifeste Ludusavi d'abord ; sinon, les emplacements Steam Cloud s'ils donnent quelque chose ici.
pub(super) fn build<'a>(
    ctx: GameContext<'a>,
    cloud: &'a CloudRules,
    options: &ScanOptions<'_>,
    warnings: &mut Vec<ScanWarning>,
) -> DetectedGame {
    let Some(cloud_game) = ctx.steam_appid.and_then(|appid| cloud.0.get(&appid)) else {
        return build_game(ctx, options, warnings);
    };
    let mut fallback = ctx.clone();
    let mut first = Vec::new();
    let game = build_game(ctx, options, &mut first);
    if game.confidence == Confidence::Manifest && !(game.files.is_empty() && game.save_locations.is_empty()) {
        warnings.extend(first);
        return game;
    }
    fallback.candidates = vec![&cloud_game.rules];
    let mut second = Vec::new();
    let mut found = build_game(fallback, options, &mut second);
    let cloud_files = found.files.iter().any(|f| f.origin == Confidence::Manifest);
    // Une déduction qui a trouvé des fichiers reste préférable à des dossiers Steam Cloud encore vides.
    if found.confidence != Confidence::Manifest
        || found.save_locations.is_empty()
        || !cloud_files && game.confidence == Confidence::Heuristic
    {
        warnings.extend(first);
        return game;
    }
    warnings.extend(second);
    // À confirmer comme un jeu trouvé par déduction : sans dossier connu, rien n'est écrit d'office.
    found.confidence = if cloud_game.to_confirm {
        found.save_locations.clear();
        Confidence::Heuristic
    } else {
        Confidence::SteamCloud
    };
    found.manifest_titles = game.manifest_titles;
    found.registry_ignored = game.registry_ignored;
    for file in &mut found.files {
        if file.origin == Confidence::Manifest {
            file.origin = found.confidence;
        }
    }
    found
}

fn windows_root(root: &str) -> Option<&'static str> {
    Some(match root.to_ascii_lowercase().as_str() {
        "gameinstall" => "<base>",
        "winmydocuments" => "<winDocuments>",
        "winappdatalocal" => "<winLocalAppData>",
        "winappdatalocallow" => "<winLocalAppDataLow>",
        "winappdataroaming" => "<winAppData>",
        "winsavedgames" => "<home>/Saved Games",
        _ => return None,
    })
}

fn linux_root(root: &str) -> Option<&'static str> {
    Some(match root.to_ascii_lowercase().as_str() {
        "gameinstall" => "<base>",
        "linuxhome" => "<home>",
        "linuxxdgdatahome" => "<xdgData>",
        "linuxxdgconfighome" => "<xdgConfig>",
        _ => return None,
    })
}

fn text(table: &Table, key: &str) -> Option<String> {
    match table.get(key)? {
        Value::Str(text) => Some(text.trim().to_owned()),
        Value::Int(value) => Some(value.to_string()),
        Value::UInt64(value) => Some(value.to_string()),
        _ => None,
    }
}

fn values(table: &Table, key: &str) -> Vec<String> {
    match table.get(key) {
        Some(Value::Table(list)) => list
            .iter()
            .filter_map(|(_, v)| v.as_str().map(|t| t.trim().to_ascii_lowercase()))
            .collect(),
        Some(Value::Str(text)) => vec![text.trim().to_ascii_lowercase()],
        _ => Vec::new(),
    }
}

fn entries(ufs: &Table, key: &str) -> Vec<Table> {
    ufs.table(key)
        .map(|list| list.iter().filter_map(|(_, v)| v.as_table().cloned()).collect())
        .unwrap_or_default()
}

/// `oscompare` vaut `=` par défaut ; `!=` vise tous les autres systèmes.
fn override_for<'o>(overrides: &'o [Table], root: &str, os: &str) -> Option<&'o Table> {
    overrides.iter().find(|o| {
        let same_root = text(o, "root").is_some_and(|r| r.eq_ignore_ascii_case(root));
        let target = text(o, "os").unwrap_or_default();
        let matches = target.eq_ignore_ascii_case(os);
        let differs = text(o, "oscompare").as_deref() == Some("!=");
        same_root && matches != differs
    })
}

fn clean_path(path: &str) -> Option<Vec<String>> {
    let mut parts = Vec::new();
    for part in path.replace('\\', "/").split('/') {
        let part = part.trim();
        if part.is_empty() {
            continue;
        }
        if part.trim_end_matches(['.', ' ']).is_empty() {
            return None;
        }
        parts.push(part.to_owned());
    }
    Some(parts)
}

fn expand_accounts(path: &str, accounts: &[u32]) -> Option<Vec<String>> {
    let uses_account = path.contains("{64BitSteamID}") || path.contains("{Steam3AccountID}");
    let expanded: Vec<String> = if !uses_account {
        vec![path.to_owned()]
    } else if accounts.is_empty() {
        return None;
    } else {
        accounts
            .iter()
            .map(|&id| {
                path.replace("{64BitSteamID}", &(STEAM_ID64_BASE + u64::from(id)).to_string())
                    .replace("{Steam3AccountID}", &id.to_string())
            })
            .collect()
    };
    // Variable inconnue : mieux vaut ne rien deviner.
    (!expanded.iter().any(|p| p.contains('{') && p.contains('}'))).then_some(expanded)
}

fn rules_game(appid: u32, ufs: &Table, accounts: &[u32]) -> Option<CloudGame> {
    let overrides = entries(ufs, "rootoverrides");
    let mut files: Vec<FileRule> = Vec::new();
    let mut to_confirm = false;
    for save in entries(ufs, "savefiles") {
        let Some(root) = text(&save, "root").filter(|r| !r.is_empty()) else {
            continue;
        };
        let platforms = values(&save, "platforms");
        let pattern = text(&save, "pattern")
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| "*".into());
        if pattern.contains(['/', '\\']) || pattern.trim_end_matches(['.', ' ']).is_empty() {
            continue;
        }
        let recursive = text(&save, "recursive").is_some_and(|r| r == "1" || r.eq_ignore_ascii_case("true"));
        let path = text(&save, "path").unwrap_or_default();
        for (os, label, token_of) in [
            ("windows", "Windows", windows_root as fn(&str) -> Option<&'static str>),
            ("linux", "Linux", linux_root),
        ] {
            let everywhere = platforms.is_empty() || platforms.iter().any(|p| p == "all");
            if !everywhere && !platforms.iter().any(|p| p == os) {
                continue;
            }
            let (root, path) = match override_for(&overrides, &root, label) {
                Some(found) => {
                    let mut path = path.clone();
                    if let Some(Value::Table(transforms)) = found.get("pathtransforms") {
                        for (_, step) in transforms.iter() {
                            let Some(step) = step.as_table() else {
                                continue;
                            };
                            if let (Some(find), Some(replace)) = (text(step, "find"), text(step, "replace"))
                                && !find.is_empty()
                            {
                                path = path.replace(&find, &replace);
                            }
                        }
                    }
                    let add = text(found, "addpath").unwrap_or_default();
                    let root = text(found, "useinstead")
                        .filter(|r| !r.is_empty())
                        .unwrap_or_else(|| root.clone());
                    (root, format!("{add}/{path}"))
                }
                None => (root.clone(), path.clone()),
            };
            let Some(token) = token_of(&root) else {
                continue;
            };
            for path in expand_accounts(&path, accounts).unwrap_or_default() {
                let Some(parts) = clean_path(&path) else {
                    continue;
                };
                if parts.is_empty() {
                    // Sans chemin, la règle viserait tout le dossier personnel, tout `%LOCALAPPDATA%`…
                    if token != "<base>" {
                        continue;
                    }
                    to_confirm |= recursive || pattern.chars().all(|c| matches!(c, '*' | '?' | '.'));
                }
                let mut rule = token.to_owned();
                for part in &parts {
                    rule.push('/');
                    rule.push_str(&escape(part));
                }
                if recursive {
                    rule.push_str("/**");
                }
                rule.push('/');
                rule.push_str(&pattern);
                if !files
                    .iter()
                    .any(|f| f.path == rule && f.when[0].os.as_deref() == Some(os))
                {
                    files.push(FileRule {
                        path: rule,
                        tags: vec!["save".into()],
                        when: vec![Constraint {
                            os: Some(os.into()),
                            store: None,
                        }],
                    });
                }
            }
        }
    }
    (!files.is_empty()).then(|| CloudGame {
        rules: ManifestGame {
            title: format!("Steam Cloud {appid}"),
            files,
            install_dirs: Vec::new(),
            steam_ids: vec![appid],
            gog_ids: Vec::new(),
            lutris_id: None,
            aliases: Vec::new(),
            steam_cloud: true,
            has_registry: false,
            registry: Vec::new(),
        },
        to_confirm,
    })
}

fn u32_from(reader: &mut impl Read) -> io::Result<u32> {
    let mut bytes = [0; 4];
    reader.read_exact(&mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

/// Ne lit que les entrées demandées ; une entrée illisible est ignorée, une taille incohérente arrête la lecture.
pub(crate) fn read_ufs(path: &Path, wanted: &BTreeSet<u32>) -> Result<Parsed, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let len = file.metadata().map_err(|e| e.to_string())?.len();
    let mut reader = BufReader::new(file);
    let header = |e: io::Error| format!("en-tête illisible : {e}");
    let magic = u32_from(&mut reader).map_err(header)?;
    let _universe = u32_from(&mut reader).map_err(header)?;
    let (entry_header, strings, end) = match magic {
        MAGIC_V27 => (40, None, len),
        MAGIC_V28 => (60, None, len),
        MAGIC_V29 => {
            let mut bytes = [0; 8];
            reader.read_exact(&mut bytes).map_err(header)?;
            let offset = u64::from_le_bytes(bytes);
            if offset < 16 || offset > len || len - offset > MAX_STRING_TABLE {
                return Err("table des chaînes hors du fichier".into());
            }
            let strings = string_table(&mut reader, offset, len).map_err(|e| format!("table des chaînes : {e}"))?;
            reader.seek(SeekFrom::Start(16)).map_err(|e| e.to_string())?;
            (60, Some(strings), offset)
        }
        other => return Err(format!("format {other:#x} inconnu")),
    };
    let mut position = reader.stream_position().map_err(|e| e.to_string())?;
    let mut found = Parsed::new();
    while position + 8 <= end && found.len() < wanted.len() {
        let (Ok(appid), Ok(size)) = (u32_from(&mut reader), u32_from(&mut reader)) else {
            break;
        };
        position += 8;
        if appid == 0 || size < entry_header || position + u64::from(size) > end {
            break;
        }
        if wanted.contains(&appid) && size <= MAX_ENTRY {
            let mut entry = vec![0; size as usize];
            if reader.read_exact(&mut entry).is_err() {
                break;
            }
            let data = &entry[entry_header as usize..];
            let mut kv = KvReader {
                data,
                pos: 0,
                strings: strings.as_deref(),
            };
            if let Some(ufs) = kv
                .table(0)
                .and_then(|root| root.table("appinfo").and_then(|a| a.table("ufs")).cloned())
            {
                found.insert(appid, ufs);
            }
        } else if reader.seek_relative(i64::from(size)).is_err() {
            break;
        }
        position += u64::from(size);
    }
    Ok(found)
}

fn string_table(reader: &mut BufReader<File>, offset: u64, len: u64) -> io::Result<Vec<String>> {
    reader.seek(SeekFrom::Start(offset))?;
    let count = u32_from(reader)?;
    let mut rest = Vec::new();
    reader.take(len - offset).read_to_end(&mut rest)?;
    if count > MAX_STRINGS || u64::from(count) > rest.len() as u64 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "nombre de chaînes incohérent",
        ));
    }
    let mut strings = Vec::with_capacity(count as usize);
    let mut parts = rest.split(|&b| b == 0);
    for _ in 0..count {
        let part = parts
            .next()
            .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "table tronquée"))?;
        strings.push(String::from_utf8_lossy(part).into_owned());
    }
    Ok(strings)
}

/// KeyValues binaire : en v29, chaque clé est l'index d'une chaîne de la table de fin de fichier.
struct KvReader<'a> {
    data: &'a [u8],
    pos: usize,
    strings: Option<&'a [String]>,
}

impl KvReader<'_> {
    fn table(&mut self, depth: usize) -> Option<Table> {
        if depth > MAX_DEPTH {
            return None;
        }
        let mut table = Table::default();
        loop {
            let Some(kind) = self.bytes::<1>().map(|[b]| b) else {
                return (depth == 0).then_some(table);
            };
            if kind == 0x08 || kind == 0x0B {
                return Some(table);
            }
            let key = match self.strings {
                Some(strings) => strings.get(u32::from_le_bytes(self.bytes()?) as usize)?.clone(),
                None => self.cstring()?,
            };
            let value = match kind {
                0x00 => Value::Table(self.table(depth + 1)?),
                0x01 => Value::Str(self.cstring()?),
                0x02 | 0x04 | 0x06 => Value::Int(i32::from_le_bytes(self.bytes()?)),
                0x03 => Value::Float(f32::from_le_bytes(self.bytes()?)),
                0x05 => Value::Str(self.wide_string()?),
                0x07 => Value::UInt64(u64::from_le_bytes(self.bytes()?)),
                0x0A => Value::UInt64(i64::from_le_bytes(self.bytes()?) as u64),
                _ => return None,
            };
            table.0.push((key, value));
        }
    }

    fn bytes<const N: usize>(&mut self) -> Option<[u8; N]> {
        let bytes = self.data.get(self.pos..self.pos.checked_add(N)?)?;
        self.pos += N;
        bytes.try_into().ok()
    }

    fn cstring(&mut self) -> Option<String> {
        let rest = self.data.get(self.pos..)?;
        let end = rest.iter().position(|&b| b == 0)?;
        self.pos += end + 1;
        Some(String::from_utf8_lossy(&rest[..end]).into_owned())
    }

    fn wide_string(&mut self) -> Option<String> {
        let mut units = Vec::new();
        loop {
            let unit = u16::from_le_bytes(self.bytes()?);
            if unit == 0 {
                return Some(String::from_utf16_lossy(&units));
            }
            units.push(unit);
        }
    }
}

#[cfg(test)]
mod tests;
