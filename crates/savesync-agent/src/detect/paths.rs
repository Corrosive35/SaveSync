use std::path::{Component, Path, PathBuf};

use savesync_core::{LogicalPath, PathError, RootToken};
use thiserror::Error;

use super::glob::is_real_dir;
use super::host::{LinuxDirs, WindowsDirs, real_path};

pub const PROTON_USER_DIR: &str = "pfx/drive_c/users/steamuser";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvKind {
    WindowsNative,
    Proton,
    LinuxNative,
}

impl EnvKind {
    pub fn manifest_os(self) -> &'static str {
        match self {
            Self::WindowsNative | Self::Proton => "windows",
            Self::LinuxNative => "linux",
        }
    }

    pub fn case_insensitive(self) -> bool {
        matches!(self, Self::WindowsNative | Self::Proton)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Environment {
    kind: EnvKind,
    roots: Vec<(RootToken, Vec<PathBuf>)>,
    jail: Option<PathBuf>,
    os_user_name: String,
}

impl Environment {
    pub fn windows_native(dirs: &WindowsDirs) -> Self {
        let roots = vec![
            (RootToken::Home, vec![dirs.profile.clone()]),
            (RootToken::WinAppData, vec![dirs.roaming_app_data.clone()]),
            (RootToken::WinLocalAppData, vec![dirs.local_app_data.clone()]),
            (RootToken::WinLocalAppDataLow, vec![dirs.local_app_data_low.clone()]),
            (RootToken::WinDocuments, vec![dirs.documents.clone()]),
            (RootToken::WinPublic, vec![dirs.public.clone()]),
            (RootToken::WinProgramData, vec![dirs.program_data.clone()]),
            (RootToken::WinDir, vec![dirs.windows.clone()]),
        ];
        Self {
            kind: EnvKind::WindowsNative,
            roots,
            jail: None,
            os_user_name: dirs.user_name.clone(),
        }
    }

    /// Nom récent en tête (sert à l'écriture), puis anciens noms Wine (`Application Data`, `My Documents`).
    pub fn proton(compat_dir: &Path) -> Self {
        let drive_c = compat_dir.join("pfx").join("drive_c");
        let home = compat_dir.join(PROTON_USER_DIR);
        let roots = vec![
            (RootToken::Home, vec![home.clone()]),
            (
                RootToken::WinAppData,
                vec![home.join("AppData").join("Roaming"), home.join("Application Data")],
            ),
            (
                RootToken::WinLocalAppData,
                vec![
                    home.join("AppData").join("Local"),
                    home.join("Local Settings").join("Application Data"),
                ],
            ),
            (
                RootToken::WinLocalAppDataLow,
                vec![home.join("AppData").join("LocalLow")],
            ),
            (
                RootToken::WinDocuments,
                vec![home.join("Documents"), home.join("My Documents")],
            ),
            (RootToken::WinPublic, vec![drive_c.join("users").join("Public")]),
            (RootToken::WinProgramData, vec![drive_c.join("ProgramData")]),
            (RootToken::WinDir, vec![drive_c.join("windows")]),
        ];
        Self {
            kind: EnvKind::Proton,
            roots,
            jail: Some(compat_dir.to_path_buf()),
            os_user_name: "steamuser".into(),
        }
    }

    pub fn linux_native(dirs: &LinuxDirs) -> Self {
        let roots = vec![
            (RootToken::Home, vec![dirs.home.clone()]),
            (RootToken::XdgData, vec![dirs.xdg_data.clone()]),
            (RootToken::XdgConfig, vec![dirs.xdg_config.clone()]),
        ];
        Self {
            kind: EnvKind::LinuxNative,
            roots,
            jail: None,
            os_user_name: dirs.user_name.clone(),
        }
    }

    /// Proton si `pfx/` est un vrai dossier, sinon Wine (`steamuser` quand Proton l'a créé hors de Steam).
    pub fn wine_prefix(prefix: &Path, linux_user: &str) -> Self {
        let drive_c = prefix.join("drive_c");
        if is_real_dir(&prefix.join("pfx")) || !is_real_dir(&drive_c) {
            return Self::proton(prefix);
        }
        let users = drive_c.join("users");
        let others = || {
            let mut found: Vec<String> = std::fs::read_dir(&users)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .filter_map(|e| e.file_name().to_str().map(str::to_owned))
                .filter(|name| !name.eq_ignore_ascii_case("public"))
                .collect();
            (found.len() == 1).then(|| found.remove(0))
        };
        let user = ["steamuser", linux_user]
            .into_iter()
            .find(|name| !name.is_empty() && is_real_dir(&users.join(name)))
            .map(str::to_owned)
            .or_else(others)
            .unwrap_or_else(|| linux_user.to_owned());
        Self {
            kind: EnvKind::Proton,
            roots: prefix_roots(&drive_c, &user),
            jail: Some(prefix.to_path_buf()),
            os_user_name: user,
        }
    }

    /// Dossier choisi à la main : tout y est rangé sous `<base>`, même s'il contient un dossier connu.
    pub fn only_base(kind: EnvKind, dir: &Path) -> Self {
        Self {
            kind,
            roots: vec![(RootToken::Base, vec![dir.to_path_buf()])],
            jail: None,
            os_user_name: String::new(),
        }
    }

    pub fn with_root(mut self, token: RootToken, dir: PathBuf) -> Self {
        self.roots.retain(|(t, _)| *t != token);
        self.roots.push((token, vec![dir]));
        self
    }

    pub fn kind(&self) -> EnvKind {
        self.kind
    }

    pub fn os_user_name(&self) -> &str {
        &self.os_user_name
    }

    pub fn jail(&self) -> Option<&Path> {
        self.jail.as_deref()
    }

    pub fn root_dir(&self, token: &RootToken) -> Option<&Path> {
        let candidates = self.candidates(token)?;
        candidates
            .iter()
            .find(|dir| self.is_safe_dir(dir))
            .or_else(|| candidates.first())
            .map(PathBuf::as_path)
    }

    /// Dossiers où de nombreux programmes rangent leurs données : jamais à eux seuls celui des saves d'un jeu.
    pub(crate) fn is_shared_root(&self, dir: &Path) -> bool {
        let case_insensitive = self.kind.case_insensitive();
        self.roots
            .iter()
            .filter(|(token, _)| {
                matches!(
                    token,
                    RootToken::Home
                        | RootToken::WinAppData
                        | RootToken::WinLocalAppData
                        | RootToken::WinLocalAppDataLow
                        | RootToken::WinDocuments
                        | RootToken::XdgData
                        | RootToken::XdgConfig
                )
            })
            .flat_map(|(_, dirs)| dirs)
            .any(|root| {
                root.components().count() == dir.components().count()
                    && root
                        .components()
                        .zip(dir.components())
                        .all(|(a, b)| same_component(a, b, case_insensitive))
            })
    }

    pub(crate) fn existing_root_dir(&self, token: &RootToken) -> Option<&Path> {
        self.candidates(token)?
            .iter()
            .find(|dir| self.is_safe_dir(dir))
            .map(PathBuf::as_path)
    }

    /// Seulement les racines présentes, liens suivis : un dossier choisi à la main arrive sous son vrai chemin.
    pub(crate) fn canonical(&self) -> Self {
        let roots = self
            .roots
            .iter()
            .map(|(token, dirs)| {
                let dirs = dirs.iter().filter(|dir| self.is_safe_dir(dir));
                (token.clone(), dirs.filter_map(|dir| real_path(dir).ok()).collect())
            })
            .collect();
        Self { roots, ..self.clone() }
    }

    pub(crate) fn root_dirs(&self) -> impl Iterator<Item = &Path> {
        self.roots.iter().flat_map(|(_, dirs)| dirs).map(PathBuf::as_path)
    }

    fn candidates(&self, token: &RootToken) -> Option<&Vec<PathBuf>> {
        self.roots.iter().find(|(t, _)| t == token).map(|(_, dirs)| dirs)
    }

    /// Hors prefix, la racine peut être un lien (Documents déplacé, bibliothèque sur un autre disque).
    fn is_safe_dir(&self, dir: &Path) -> bool {
        let inside_jail = self
            .jail
            .as_ref()
            .and_then(|jail| Some((jail, dir.strip_prefix(jail).ok()?)));
        let Some((jail, rel)) = inside_jail else {
            return dir.is_dir();
        };
        if !is_real_dir(dir) {
            return false;
        }
        let mut current = jail.clone();
        rel.components().all(|component| {
            current.push(component);
            is_real_dir(&current)
        })
    }

    pub fn resolve(&self, path: &LogicalPath) -> Option<PathBuf> {
        if let Some(jail) = self.jail.as_deref().filter(|_| self.kind.case_insensitive()) {
            return Some(super::case::resolve_in(
                jail,
                self.root_dir(path.root())?,
                path.components(),
            ));
        }
        let mut out = self.root_dir(path.root())?.to_path_buf();
        for component in path.components() {
            out.push(component);
        }
        Some(out)
    }

    pub fn to_logical(&self, file: &Path) -> Result<LogicalPath, MappingError> {
        let case_insensitive = self.kind.case_insensitive();
        let mut best: Option<(&RootToken, Vec<String>, usize)> = None;
        for (token, dirs) in &self.roots {
            for dir in dirs {
                let Some(rel) = strip_prefix(file, dir, case_insensitive) else {
                    continue;
                };
                let depth = dir.components().count();
                if best.as_ref().is_none_or(|(_, _, d)| depth > *d) {
                    let rel = rel
                        .iter()
                        .map(|c| {
                            c.to_str()
                                .map(str::to_owned)
                                .ok_or(MappingError::NotUtf8(file.to_path_buf()))
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    best = Some((token, rel, depth));
                }
            }
        }
        let (token, rel, _) = best.ok_or_else(|| MappingError::Outside(file.to_path_buf()))?;
        LogicalPath::from_components(token.clone(), rel).map_err(MappingError::Path)
    }
}

fn prefix_roots(drive_c: &Path, user: &str) -> Vec<(RootToken, Vec<PathBuf>)> {
    let home = drive_c.join("users").join(user);
    vec![
        (RootToken::Home, vec![home.clone()]),
        (
            RootToken::WinAppData,
            vec![home.join("AppData").join("Roaming"), home.join("Application Data")],
        ),
        (
            RootToken::WinLocalAppData,
            vec![
                home.join("AppData").join("Local"),
                home.join("Local Settings").join("Application Data"),
            ],
        ),
        (
            RootToken::WinLocalAppDataLow,
            vec![home.join("AppData").join("LocalLow")],
        ),
        (
            RootToken::WinDocuments,
            vec![home.join("Documents"), home.join("My Documents")],
        ),
        (RootToken::WinPublic, vec![drive_c.join("users").join("Public")]),
        (RootToken::WinProgramData, vec![drive_c.join("ProgramData")]),
        (RootToken::WinDir, vec![drive_c.join("windows")]),
    ]
}

fn strip_prefix<'a>(file: &'a Path, dir: &Path, case_insensitive: bool) -> Option<Vec<&'a std::ffi::OsStr>> {
    let mut file_components = file.components();
    for dir_component in dir.components() {
        let file_component = file_components.next()?;
        if !same_component(dir_component, file_component, case_insensitive) {
            return None;
        }
    }
    let rest: Vec<&std::ffi::OsStr> = file_components
        .map(|c| match c {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect::<Option<_>>()?;
    if rest.is_empty() { None } else { Some(rest) }
}

fn same_component(a: Component<'_>, b: Component<'_>, case_insensitive: bool) -> bool {
    if a == b {
        return true;
    }
    if !case_insensitive {
        return false;
    }
    let (a, b) = (a.as_os_str().to_string_lossy(), b.as_os_str().to_string_lossy());
    a.to_lowercase() == b.to_lowercase()
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MappingError {
    #[error("{0} : hors des dossiers connus")]
    Outside(PathBuf),
    #[error("{0} : nom illisible (pas de l'UTF-8)")]
    NotUtf8(PathBuf),
    #[error("chemin logique invalide : {0}")]
    Path(PathError),
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn logical(text: &str) -> LogicalPath {
        LogicalPath::parse(text).unwrap()
    }

    fn windows_dirs(base: &Path) -> WindowsDirs {
        WindowsDirs::under_profile(&base.join("Users/Ana"), base, "Ana")
    }

    #[test]
    fn same_logical_path_on_windows_and_in_a_proton_prefix() {
        let tmp = tempfile::tempdir().unwrap();
        let win = Environment::windows_native(&windows_dirs(&tmp.path().join("c")));
        let compat = tmp.path().join("steamapps/compatdata/504230");
        let proton = Environment::proton(&compat);
        let path = logical("<winLocalAppData>/Celeste/Saves/0.celeste");

        let on_windows = win.resolve(&path).unwrap();
        assert_eq!(
            on_windows,
            tmp.path().join("c/Users/Ana/AppData/Local/Celeste/Saves/0.celeste")
        );
        let in_prefix = proton.resolve(&path).unwrap();
        assert_eq!(
            in_prefix,
            compat.join("pfx/drive_c/users/steamuser/AppData/Local/Celeste/Saves/0.celeste")
        );
        assert_eq!(win.to_logical(&on_windows).unwrap(), path);
        assert_eq!(proton.to_logical(&in_prefix).unwrap(), path);
        assert!(proton.resolve(&logical("<xdgData>/x")).is_none());
        assert!(win.resolve(&logical("<base>/x")).is_none());
    }

    #[test]
    fn deepest_root_wins() {
        let tmp = tempfile::tempdir().unwrap();
        let mut dirs = windows_dirs(tmp.path());
        dirs.documents = dirs.profile.join("OneDrive/Documents");
        let env = Environment::windows_native(&dirs)
            .with_root(RootToken::Root, tmp.path().join("Steam"))
            .with_root(RootToken::Base, tmp.path().join("Steam/steamapps/common/Hades"));
        let to = |rel: &str| env.to_logical(&tmp.path().join(rel)).unwrap().to_string();
        assert_eq!(
            to("Users/Ana/OneDrive/Documents/Saved Games/Hades/p.sav"),
            "<winDocuments>/Saved Games/Hades/p.sav"
        );
        assert_eq!(to("Users/Ana/AppData/Roaming/X/a"), "<winAppData>/X/a");
        assert_eq!(to("Users/Ana/Saved Games/X/a"), "<home>/Saved Games/X/a");
        assert_eq!(to("Steam/steamapps/common/Hades/save.dat"), "<base>/save.dat");
        assert_eq!(
            to("Steam/userdata/42/1145360/remote/a"),
            "<root>/userdata/42/1145360/remote/a"
        );
        assert!(matches!(
            env.to_logical(&tmp.path().join("elsewhere/x")),
            Err(MappingError::Outside(_))
        ));
        assert!(env.to_logical(&tmp.path().join("Users/Ana")).is_err());
    }

    #[test]
    fn windows_comparison_ignores_case() {
        let tmp = tempfile::tempdir().unwrap();
        let env = Environment::windows_native(&windows_dirs(tmp.path()));
        let file = tmp.path().join("USERS/ana/appdata/roaming/X/a.sav");
        assert_eq!(env.to_logical(&file).unwrap().to_string(), "<winAppData>/X/a.sav");
        let linux = Environment::linux_native(&LinuxDirs::under_home(&tmp.path().join("home"), "ana"));
        assert!(linux.to_logical(&tmp.path().join("HOME/x")).is_err());
        assert_eq!(
            linux
                .to_logical(&tmp.path().join("home/.local/share/x/y"))
                .unwrap()
                .to_string(),
            "<xdgData>/x/y"
        );
    }

    #[test]
    fn old_wine_prefix_names_are_recognised() {
        let tmp = tempfile::tempdir().unwrap();
        let compat = tmp.path().join("compatdata/10");
        let old = compat.join(PROTON_USER_DIR).join("Application Data");
        fs::create_dir_all(&old).unwrap();
        fs::create_dir_all(compat.join(PROTON_USER_DIR).join("My Documents")).unwrap();
        let env = Environment::proton(&compat);
        assert_eq!(env.root_dir(&RootToken::WinAppData).unwrap(), old);
        assert_eq!(
            env.to_logical(&old.join("Game/s.sav")).unwrap().to_string(),
            "<winAppData>/Game/s.sav"
        );
        assert_eq!(
            env.resolve(&logical("<winDocuments>/a")).unwrap(),
            compat.join(PROTON_USER_DIR).join("My Documents/a")
        );
        fs::create_dir_all(compat.join(PROTON_USER_DIR).join("AppData/Roaming")).unwrap();
        assert_eq!(
            env.root_dir(&RootToken::WinAppData).unwrap(),
            compat.join(PROTON_USER_DIR).join("AppData/Roaming")
        );
        assert_eq!(
            env.root_dir(&RootToken::WinLocalAppDataLow).unwrap(),
            compat.join(PROTON_USER_DIR).join("AppData/LocalLow")
        );
        assert!(env.existing_root_dir(&RootToken::WinLocalAppDataLow).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_symlinked_root_inside_a_prefix_is_not_trusted() {
        let tmp = tempfile::tempdir().unwrap();
        let compat = tmp.path().join("compatdata/10");
        let user = compat.join(PROTON_USER_DIR);
        fs::create_dir_all(&user).unwrap();
        let outside = tmp.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, user.join("Documents")).unwrap();
        let env = Environment::proton(&compat);
        assert!(env.existing_root_dir(&RootToken::WinDocuments).is_none());
        assert!(env.existing_root_dir(&RootToken::Home).is_some());
    }

    #[test]
    fn invalid_names_are_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let env = Environment::linux_native(&LinuxDirs::under_home(tmp.path(), "ana"));
        assert!(matches!(
            env.to_logical(&tmp.path().join("..")),
            Err(MappingError::Outside(_))
        ));
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            let bad = tmp.path().join(std::ffi::OsStr::from_bytes(b"a\xffb"));
            assert!(matches!(env.to_logical(&bad), Err(MappingError::NotUtf8(_))));
            let backslash = tmp.path().join("a\\b");
            assert!(matches!(env.to_logical(&backslash), Err(MappingError::Path(_))));
        }
        assert_eq!(env.os_user_name(), "ana");
        assert_eq!(Environment::proton(tmp.path()).os_user_name(), "steamuser");
    }
}
