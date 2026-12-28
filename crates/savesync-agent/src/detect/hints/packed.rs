//! Lecture bornée des paquets Godot et GameMaker : seulement le nom du projet.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::Path;

/// « GDPC »
const GODOT_PACK: u32 = 0x4350_4447;
const DIR_ENCRYPTED: u32 = 1;
const RELATIVE_OFFSETS: u32 = 1 << 1;
const FILE_ENCRYPTED: u32 = 1;
const MAX_PACKED_FILES: u32 = 500_000;
const MAX_SETTINGS: u32 = 20_000;
const MAX_NAME: u32 = 4096;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(super) struct GodotProject {
    pub name: String,
    pub custom_dir: Option<String>,
}

fn u32_from(reader: &mut impl Read) -> Option<u32> {
    let mut bytes = [0; 4];
    reader.read_exact(&mut bytes).ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn u64_from(reader: &mut impl Read) -> Option<u64> {
    let mut bytes = [0; 8];
    reader.read_exact(&mut bytes).ok()?;
    Some(u64::from_le_bytes(bytes))
}

fn bytes_from(reader: &mut impl Read, len: u32) -> Option<Vec<u8>> {
    if len > MAX_NAME {
        return None;
    }
    let mut bytes = vec![0; len as usize];
    reader.read_exact(&mut bytes).ok()?;
    Some(bytes)
}

fn seek(file: &mut BufReader<File>, at: u64) -> Option<()> {
    file.seek(SeekFrom::Start(at)).ok().map(|_| ())
}

fn skip(file: &mut BufReader<File>, count: u32) -> Option<()> {
    file.seek_relative(i64::from(count)).ok()
}

/// Un `.pck`, ou un exécutable qui porte son paquet à la fin. `None` : pas un paquet Godot.
pub(super) fn godot(path: &Path) -> Option<Result<GodotProject, &'static str>> {
    let mut file = BufReader::new(File::open(path).ok()?);
    let start = if u32_from(&mut file)? == GODOT_PACK {
        0
    } else {
        let trailer = file.seek(SeekFrom::End(0)).ok()?.checked_sub(12)?;
        seek(&mut file, trailer)?;
        let size = u64_from(&mut file)?;
        if u32_from(&mut file)? != GODOT_PACK {
            return None;
        }
        let start = trailer.checked_sub(size)?;
        seek(&mut file, start)?;
        if u32_from(&mut file)? != GODOT_PACK {
            return None;
        }
        start
    };
    Some(godot_project(&mut file, start).ok_or("paquet Godot chiffré ou illisible"))
}

fn godot_project(file: &mut BufReader<File>, start: u64) -> Option<GodotProject> {
    let version = u32_from(file)?;
    skip(file, 12)?;
    let mut base = 0;
    match version {
        1 => skip(file, 64)?,
        2..=4 => {
            let flags = u32_from(file)?;
            if flags & DIR_ENCRYPTED != 0 {
                return None;
            }
            base = u64_from(file)?;
            if version > 2 || flags & RELATIVE_OFFSETS != 0 {
                base = base.checked_add(start)?;
            }
            if version > 2 {
                let directory = u64_from(file)?.checked_add(start)?;
                seek(file, directory)?;
            } else {
                skip(file, 64)?;
            }
        }
        _ => return None,
    }
    let count = u32_from(file)?;
    if count > MAX_PACKED_FILES {
        return None;
    }
    for _ in 0..count {
        let len = u32_from(file)?;
        let path = bytes_from(file, len)?;
        let at = u64_from(file)?;
        skip(file, 24)?;
        let flags = if version > 1 { u32_from(file)? } else { 0 };
        let path = String::from_utf8_lossy(&path);
        let path = path.trim_end_matches('\0');
        if path.strip_prefix("res://").unwrap_or(path) != "project.binary" {
            continue;
        }
        if flags & FILE_ENCRYPTED != 0 {
            return None;
        }
        seek(file, base.checked_add(at)?)?;
        return godot_settings(file);
    }
    None
}

fn godot_settings(file: &mut BufReader<File>) -> Option<GodotProject> {
    let mut magic = [0; 4];
    file.read_exact(&mut magic).ok()?;
    let count = u32_from(file)?;
    if &magic != b"ECFG" || count > MAX_SETTINGS {
        return None;
    }
    let (mut name, mut custom, mut custom_name) = (None, false, None);
    for _ in 0..count {
        let len = u32_from(file)?;
        let key = bytes_from(file, len)?;
        let len = u32_from(file)?;
        match key.as_slice() {
            b"application/config/name" => name = godot_text(&bytes_from(file, len)?),
            b"application/config/custom_user_dir_name" => custom_name = godot_text(&bytes_from(file, len)?),
            b"application/config/use_custom_user_dir" => {
                custom = matches!(bytes_from(file, len)?.as_slice(), [1, _, _, _, 1, ..]);
            }
            _ => skip(file, len)?,
        }
    }
    let name = name?;
    let custom_dir = custom.then(|| custom_name.filter(|c| !c.is_empty()).unwrap_or_else(|| name.clone()));
    Some(GodotProject { name, custom_dir })
}

fn godot_text(value: &[u8]) -> Option<String> {
    const STRING: u32 = 4;
    let mut value = value;
    if u32_from(&mut value)? & 0xff != STRING {
        return None;
    }
    let len = u32_from(&mut value)? as usize;
    String::from_utf8(value.get(..len)?.to_vec()).ok()
}

/// Les noms du fichier de données et du projet. `None` : pas un fichier GameMaker.
pub(super) fn game_maker(path: &Path) -> Option<Vec<String>> {
    let mut file = BufReader::new(File::open(path).ok()?);
    let mut header = [0; 60];
    file.read_exact(&mut header).ok()?;
    if &header[..4] != b"FORM" || &header[8..12] != b"GEN8" {
        return None;
    }
    let mut names = Vec::new();
    for field in [20, 56] {
        let at = u32::from_le_bytes(header[field..field + 4].try_into().ok()?);
        let name = at
            .checked_sub(4)
            .and_then(|at| seek(&mut file, u64::from(at)))
            .and_then(|()| u32_from(&mut file))
            .and_then(|len| bytes_from(&mut file, len))
            .and_then(|name| String::from_utf8(name).ok());
        if let Some(name) = name
            && !names.contains(&name)
        {
            names.push(name);
        }
    }
    Some(names)
}
