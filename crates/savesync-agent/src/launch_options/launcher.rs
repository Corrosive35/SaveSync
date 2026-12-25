//! Le lanceur que visent les options de Steam. Il ne dépend de rien d'autre : sans SaveSync, il lance le jeu.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::write::write_atomic;
use crate::detect::Host;

pub const LAUNCHER_NAME: &str = "savesync-run";
pub const TARGET_FILE: &str = "target";
const WITNESS_PREFIX: &str = "started-";

/// Même règle que `savesync-run.exe` : le témoin, et lui seul, dit que SaveSync a lancé le jeu.
/// Sans commande externe : Steam modifie `LD_PRELOAD` et `LD_LIBRARY_PATH`.
const SCRIPT: &str = r#"#!/bin/sh
unset SAVESYNC_GAME_STARTED
dir=${0%/*}
target=
{ IFS= read -r target <"$dir/target"; } 2>/dev/null
if [ -f "$target" ] && [ -x "$target" ]; then
	started="$dir/started-$$"
	[ -e "$started" ] && rm -f "$started"
	if [ ! -e "$started" ]; then
		SAVESYNC_GAME_STARTED="$started" "$target" run -- "$@"
		code=$?
		if [ -e "$started" ]; then
			rm -f "$started"
			exit "$code"
		fi
	fi
fi
exec "$@"
"#;

pub fn launcher_path(host: &Host) -> PathBuf {
    match host {
        // Hors du dossier de l'app : la désinstallation l'efface alors que des options le visent encore.
        Host::Windows(dirs) => dirs
            .local_app_data
            .join("SaveSyncLauncher")
            .join(format!("{LAUNCHER_NAME}.exe")),
        Host::Linux(dirs) => dirs.xdg_data.join("savesync").join("bin").join(LAUNCHER_NAME),
    }
}

/// `source` : lanceur Windows livré à côté de l'app.
pub fn install_launcher(host: &Host, target: &Path, source: Option<&Path>) -> io::Result<PathBuf> {
    let path = launcher_path(host);
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("dossier du lanceur introuvable"))?;
    fs::create_dir_all(dir)?;
    let content = match host {
        Host::Linux(_) => SCRIPT.as_bytes().to_vec(),
        Host::Windows(_) => {
            let source = source.ok_or_else(|| io::Error::other("lanceur absent de l'installation"))?;
            fs::read(source)?
        }
    };
    let current = fs::read(&path).ok();
    if (current.as_deref() != Some(&content[..]) || !runnable(&path))
        && let Err(error) = write_atomic(&path, &content, Some(0o755))
    {
        // Windows ne remplace pas un programme en cours : l'ancien lanceur sert jusqu'à la fin du jeu.
        if !cfg!(windows) || current.is_none_or(|c| c.is_empty()) {
            return Err(error);
        }
    }
    let target = target.to_string_lossy();
    if fs::read_to_string(dir.join(TARGET_FILE)).ok().as_deref() != Some(&target) {
        write_atomic(&dir.join(TARGET_FILE), target.as_bytes(), None)?;
    }
    Ok(path)
}

fn runnable(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o555 == 0o555)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// À n'appeler que si plus aucune option de Steam ne le vise.
pub fn remove_launcher(host: &Host) -> io::Result<()> {
    let path = launcher_path(host);
    match fs::remove_file(&path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let Some(dir) = path.parent() else {
        return Ok(());
    };
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name == TARGET_FILE || name.starts_with(WITNESS_PREFIX) || name.ends_with(super::write::TEMP_SUFFIX) {
            let _ = fs::remove_file(entry.path());
        }
    }
    let _ = fs::remove_dir(dir);
    Ok(())
}
