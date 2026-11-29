use std::path::{Path, PathBuf};

use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Host {
    Windows(WindowsDirs),
    Linux(LinuxDirs),
}

impl Host {
    pub fn current() -> Result<Self, HostError> {
        #[cfg(windows)]
        {
            WindowsDirs::current().map(Self::Windows)
        }
        #[cfg(not(windows))]
        {
            LinuxDirs::from_env().map(Self::Linux)
        }
    }

    pub fn home(&self) -> &Path {
        match self {
            Self::Windows(dirs) => &dirs.profile,
            Self::Linux(dirs) => &dirs.home,
        }
    }

    pub fn cache_dir(&self) -> PathBuf {
        match self {
            Self::Windows(dirs) => dirs.local_app_data.join("SaveSync").join("cache"),
            Self::Linux(dirs) => dirs.xdg_cache.join("savesync"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowsDirs {
    pub profile: PathBuf,
    pub roaming_app_data: PathBuf,
    pub local_app_data: PathBuf,
    pub local_app_data_low: PathBuf,
    pub documents: PathBuf,
    pub public: PathBuf,
    pub program_data: PathBuf,
    pub windows: PathBuf,
    pub user_name: String,
}

impl WindowsDirs {
    pub fn under_profile(profile: &Path, system_root: &Path, user_name: &str) -> Self {
        let app_data = profile.join("AppData");
        Self {
            profile: profile.to_path_buf(),
            roaming_app_data: app_data.join("Roaming"),
            local_app_data: app_data.join("Local"),
            local_app_data_low: app_data.join("LocalLow"),
            documents: profile.join("Documents"),
            public: system_root.join("Users").join("Public"),
            program_data: system_root.join("ProgramData"),
            windows: system_root.join("Windows"),
            user_name: user_name.to_owned(),
        }
    }

    /// API Known Folders plutôt que `%USERPROFILE%` : Documents peut être redirigé (OneDrive…).
    #[cfg(windows)]
    pub fn current() -> Result<Self, HostError> {
        use known_folders::{KnownFolder, get_known_folder_path};

        let profile = get_known_folder_path(KnownFolder::Profile)
            .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
            .ok_or(HostError::NoHome)?;
        let system_root = std::env::var_os("SystemDrive")
            .map(|drive| PathBuf::from(format!("{}\\", drive.to_string_lossy())))
            .unwrap_or_else(|| PathBuf::from("C:\\"));
        let user_name = std::env::var("USERNAME").unwrap_or_else(|_| {
            profile
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        });
        let fallback = Self::under_profile(&profile, &system_root, &user_name);
        let known = |folder: KnownFolder, default: PathBuf| get_known_folder_path(folder).unwrap_or(default);
        Ok(Self {
            roaming_app_data: known(KnownFolder::RoamingAppData, fallback.roaming_app_data),
            local_app_data: known(KnownFolder::LocalAppData, fallback.local_app_data),
            local_app_data_low: known(KnownFolder::LocalAppDataLow, fallback.local_app_data_low),
            documents: known(KnownFolder::Documents, fallback.documents),
            public: known(KnownFolder::Public, fallback.public),
            program_data: known(KnownFolder::ProgramData, fallback.program_data),
            windows: known(KnownFolder::Windows, fallback.windows),
            profile,
            user_name,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinuxDirs {
    pub home: PathBuf,
    pub xdg_data: PathBuf,
    pub xdg_config: PathBuf,
    pub xdg_cache: PathBuf,
    pub user_name: String,
}

impl LinuxDirs {
    pub fn under_home(home: &Path, user_name: &str) -> Self {
        Self {
            home: home.to_path_buf(),
            xdg_data: home.join(".local").join("share"),
            xdg_config: home.join(".config"),
            xdg_cache: home.join(".cache"),
            user_name: user_name.to_owned(),
        }
    }

    /// Un `XDG_*_HOME` relatif est ignoré, comme l'exige la spécification XDG.
    pub fn from_env() -> Result<Self, HostError> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or(HostError::NoHome)?;
        let user_name = std::env::var("USER")
            .or_else(|_| std::env::var("LOGNAME"))
            .unwrap_or_else(|_| {
                home.file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default()
            });
        let mut dirs = Self::under_home(&home, &user_name);
        let xdg = |var: &str| std::env::var_os(var).map(PathBuf::from).filter(|p| p.is_absolute());
        if let Some(path) = xdg("XDG_DATA_HOME") {
            dirs.xdg_data = path;
        }
        if let Some(path) = xdg("XDG_CONFIG_HOME") {
            dirs.xdg_config = path;
        }
        if let Some(path) = xdg("XDG_CACHE_HOME") {
            dirs.xdg_cache = path;
        }
        Ok(dirs)
    }

    pub fn sandboxed(&self, sandbox_home: &Path) -> Self {
        let mut dirs = Self::under_home(sandbox_home, &self.user_name);
        dirs.xdg_cache = self.xdg_cache.clone();
        dirs
    }
}

/// Sous Windows, `\\?\C:\…` rendu par `canonicalize` redevient `C:\…`, comparable aux dossiers connus.
pub fn real_path(path: &Path) -> std::io::Result<PathBuf> {
    let real = std::fs::canonicalize(path)?;
    #[cfg(windows)]
    {
        if let Some(rest) = real.to_str().and_then(|text| text.strip_prefix(r"\\?\")) {
            let bytes = rest.as_bytes();
            if bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' && bytes[2] == b'\\' {
                return Ok(PathBuf::from(rest));
            }
        }
    }
    Ok(real)
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum HostError {
    #[error("dossier personnel introuvable")]
    NoHome,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_layouts() {
        let win = WindowsDirs::under_profile(Path::new("/c/Users/Ana"), Path::new("/c"), "Ana");
        assert_eq!(win.roaming_app_data, Path::new("/c/Users/Ana/AppData/Roaming"));
        assert_eq!(win.local_app_data_low, Path::new("/c/Users/Ana/AppData/LocalLow"));
        assert_eq!(win.public, Path::new("/c/Users/Public"));
        let host = Host::Windows(win);
        assert_eq!(host.cache_dir(), Path::new("/c/Users/Ana/AppData/Local/SaveSync/cache"));

        let linux = LinuxDirs::under_home(Path::new("/home/deck"), "deck");
        assert_eq!(linux.xdg_data, Path::new("/home/deck/.local/share"));
        let flatpak = linux.sandboxed(Path::new("/home/deck/.var/app/com.valvesoftware.Steam"));
        assert_eq!(
            flatpak.xdg_config,
            Path::new("/home/deck/.var/app/com.valvesoftware.Steam/.config")
        );
        assert_eq!(flatpak.xdg_cache, Path::new("/home/deck/.cache"));
        assert_eq!(Host::Linux(linux).cache_dir(), Path::new("/home/deck/.cache/savesync"));
    }

    #[test]
    fn current_host_is_described() {
        let host = Host::current().expect("machine courante");
        assert!(host.home().is_absolute());
    }
}
