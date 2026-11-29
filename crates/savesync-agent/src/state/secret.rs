use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use keyring_core::{CredentialStore, Entry};
use savesync_core::ids::DeviceId;
use savesync_core::pairing::DeviceToken;

use super::StateError;

pub const KEYRING_SERVICE: &str = "SaveSync";
const TOKEN_FILE: &str = "device-token";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenLocation {
    Keyring,
    File,
}

#[derive(Debug, Clone)]
pub struct TokenStore {
    fallback: PathBuf,
    use_keyring: bool,
}

impl TokenStore {
    pub fn system(data_dir: &Path) -> Self {
        Self {
            fallback: data_dir.join(TOKEN_FILE),
            use_keyring: true,
        }
    }

    pub fn file_only(data_dir: &Path) -> Self {
        Self {
            fallback: data_dir.join(TOKEN_FILE),
            use_keyring: false,
        }
    }

    fn entry(&self, device: &DeviceId) -> Option<Entry> {
        if !self.use_keyring {
            return None;
        }
        let store = system_keyring()?;
        Entry::new_in_store(store, KEYRING_SERVICE, &device.to_string()).ok()
    }

    pub fn save(&self, device: &DeviceId, token: &DeviceToken) -> Result<TokenLocation, StateError> {
        if let Some(entry) = self.entry(device)
            && entry.set_password(token.expose_secret()).is_ok()
            && entry.get_password().ok().as_deref() == Some(token.expose_secret())
        {
            let _ = fs::remove_file(&self.fallback);
            return Ok(TokenLocation::Keyring);
        }
        write_private(&self.fallback, token.expose_secret().as_bytes())
            .map_err(StateError::io(format!("écriture de {}", self.fallback.display())))?;
        Ok(TokenLocation::File)
    }

    pub fn load(&self, device: &DeviceId) -> Result<Option<DeviceToken>, StateError> {
        if let Some(entry) = self.entry(device)
            && let Ok(text) = entry.get_password()
        {
            return text
                .parse()
                .map(Some)
                .map_err(|_| StateError::Corrupt("jeton d'appareil du trousseau illisible".into()));
        }
        match fs::read_to_string(&self.fallback) {
            Ok(text) => text
                .trim()
                .parse()
                .map(Some)
                .map_err(|_| StateError::Corrupt(format!("{} illisible", self.fallback.display()))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(StateError::io(format!("lecture de {}", self.fallback.display()))(error)),
        }
    }

    pub fn delete(&self, device: &DeviceId) -> Result<(), StateError> {
        if let Some(entry) = self.entry(device) {
            let _ = entry.delete_credential();
        }
        match fs::remove_file(&self.fallback) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(StateError::io(format!(
                "suppression de {}",
                self.fallback.display()
            ))(error)),
            _ => Ok(()),
        }
    }
}

fn system_keyring() -> Option<&'static Arc<CredentialStore>> {
    static STORE: OnceLock<Option<Arc<CredentialStore>>> = OnceLock::new();
    STORE.get_or_init(open_system_keyring).as_ref()
}

#[cfg(windows)]
fn open_system_keyring() -> Option<Arc<CredentialStore>> {
    let store: Arc<CredentialStore> = windows_native_keyring_store::Store::new().ok()?;
    Some(store)
}

#[cfg(target_os = "linux")]
fn open_system_keyring() -> Option<Arc<CredentialStore>> {
    let store: Arc<CredentialStore> = zbus_secret_service_keyring_store::Store::new().ok()?;
    Some(store)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn open_system_keyring() -> Option<Arc<CredentialStore>> {
    None
}

/// Le fichier naît en 0600 : jamais lisible par d'autres, même un instant.
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let partial = path.with_extension("part");
    let _ = fs::remove_file(&partial);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&partial)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&partial, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_fallback_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let store = TokenStore::file_only(dir.path());
        let device = DeviceId::generate();
        assert_eq!(store.load(&device).unwrap(), None);
        let token = DeviceToken::from_bytes([7; 32]);
        assert_eq!(store.save(&device, &token).unwrap(), TokenLocation::File);
        assert_eq!(store.load(&device).unwrap(), Some(token.clone()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(dir.path().join(TOKEN_FILE)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let other = DeviceToken::from_bytes([8; 32]);
        store.save(&device, &other).unwrap();
        assert_eq!(store.load(&device).unwrap(), Some(other));
        store.delete(&device).unwrap();
        assert_eq!(store.load(&device).unwrap(), None);
        store.delete(&device).unwrap();
    }
}
