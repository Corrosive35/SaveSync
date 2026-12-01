use std::borrow::Cow;
use std::io;

use savesync_core::registry::{
    RegKey, RegValue, RegistryExport, RegistryKeyPath, is_valid_key_name, is_valid_value_name,
};
use winreg::enums::{HKEY_CURRENT_USER, KEY_ALL_ACCESS, KEY_READ, RegType};

use super::WindowsRegistry;

pub(crate) struct SystemRegistry;

impl WindowsRegistry for SystemRegistry {
    fn read(&self, key: &RegistryKeyPath) -> io::Result<Option<Vec<RegKey>>> {
        let root = match winreg::RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(key.subkey(), KEY_READ) {
            Ok(root) => root,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let mut keys = Vec::new();
        walk(&root, Vec::new(), &mut keys)?;
        Ok(Some(keys))
    }

    fn write(&self, key: &RegistryKeyPath, export: Option<&RegistryExport>) -> io::Result<()> {
        let hkcu = winreg::RegKey::predef(HKEY_CURRENT_USER);
        let Some(export) = export else {
            let root = match hkcu.open_subkey_with_flags(key.subkey(), KEY_ALL_ACCESS) {
                Ok(root) => root,
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error),
            };
            sync(&root, &RegistryExport::empty(key.clone()), &[])?;
            let emptied = root.enum_values().next().is_none() && root.enum_keys().next().is_none();
            drop(root);
            return if emptied {
                hkcu.delete_subkey(key.subkey())
            } else {
                Ok(())
            };
        };
        let (root, _) = hkcu.create_subkey(key.subkey())?;
        sync(&root, export, &[])
    }
}

/// Une valeur d'un type que `winreg` ne connaît pas est sautée : elle n'est ni lue ni retirée.
fn walk(key: &winreg::RegKey, path: Vec<String>, out: &mut Vec<RegKey>) -> io::Result<()> {
    let values = key
        .enum_values()
        .filter_map(Result::ok)
        .map(|(name, value)| RegValue {
            name,
            kind: value.vtype as u32,
            data: value.bytes.into_owned(),
        })
        .collect();
    out.push(RegKey {
        path: path.clone(),
        values,
    });
    for name in key.enum_keys().filter_map(Result::ok) {
        let child = key.open_subkey_with_flags(&name, KEY_READ)?;
        let mut child_path = path.clone();
        child_path.push(name);
        walk(&child, child_path, out)?;
    }
    Ok(())
}

fn reg_type(kind: u32) -> io::Result<RegType> {
    use RegType::*;
    Ok(match kind {
        0 => REG_NONE,
        1 => REG_SZ,
        2 => REG_EXPAND_SZ,
        3 => REG_BINARY,
        4 => REG_DWORD,
        5 => REG_DWORD_BIG_ENDIAN,
        6 => REG_LINK,
        7 => REG_MULTI_SZ,
        8 => REG_RESOURCE_LIST,
        9 => REG_FULL_RESOURCE_DESCRIPTOR,
        10 => REG_RESOURCE_REQUIREMENTS_LIST,
        11 => REG_QWORD,
        other => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("type de valeur {other} non pris en charge"),
            ));
        }
    })
}

/// Un nom qui ne diffère que par la casse est retiré puis recréé : la clé garde l'orthographe de la version.
/// Un nom que l'export ne sait pas représenter n'est jamais retiré : il n'est pas dans la copie de sécurité.
fn sync(key: &winreg::RegKey, export: &RegistryExport, path: &[String]) -> io::Result<()> {
    let wanted = export
        .keys()
        .iter()
        .find(|k| k.path == path)
        .map(|k| k.values.as_slice())
        .unwrap_or_default();
    let existing: Vec<String> = key.enum_values().filter_map(Result::ok).map(|(name, _)| name).collect();
    for name in existing
        .iter()
        .filter(|name| is_valid_value_name(name) && !wanted.iter().any(|v| &v.name == *name))
    {
        key.delete_value(name)?;
    }
    for value in wanted {
        let raw = winreg::RegValue {
            bytes: Cow::Borrowed(&value.data),
            vtype: reg_type(value.kind)?,
        };
        key.set_raw_value(&value.name, &raw)?;
    }
    let children: Vec<&String> = export
        .keys()
        .iter()
        .filter(|k| k.path.len() == path.len() + 1 && k.path.starts_with(path))
        .map(|k| &k.path[path.len()])
        .collect();
    let existing: Vec<String> = key.enum_keys().filter_map(Result::ok).collect();
    for name in existing
        .iter()
        .filter(|name| is_valid_key_name(name) && !children.contains(name))
    {
        key.delete_subkey_all(name)?;
    }
    for name in children {
        let (child, _) = key.create_subkey(name)?;
        let mut child_path = path.to_vec();
        child_path.push(name.clone());
        sync(&child, export, &child_path)?;
    }
    Ok(())
}
