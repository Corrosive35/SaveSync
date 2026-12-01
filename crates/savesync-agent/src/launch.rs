use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::Arc;
use std::time::Duration;

use savesync_core::{GameKey, UnixMillis};

use crate::client::ServerClient;
use crate::detect::{DetectedGame, Host};
use crate::engine::watch::{NoProbe, appid_from_environ};
use crate::engine::{BackupOutcome, Engine, SkipReason};
use crate::restore::safety;
use crate::state::LocalState;
use crate::sync::{Decision, Hold, Step, SyncMode, SyncOutcome, Syncer, note_installed};

/// Tout ce qui passe par le réseau avant le jeu tient dans ce délai, sinon le jeu démarre sans rien écrire.
pub const DECISION_LIMIT: Duration = Duration::from_secs(15);
pub const LOG_FILE: &str = "launch.log";
const LOG_LIMIT: u64 = 256 * 1024;

pub type Connect = Box<dyn FnOnce() -> Result<ServerClient, String> + Send>;
pub type Scan = Arc<dyn Fn() -> Vec<DetectedGame> + Send + Sync>;

pub struct Launcher {
    pub host: Host,
    pub state: Arc<LocalState>,
    /// Lu dans le temps imparti : le trousseau du système peut attendre un déverrouillage.
    pub connect: Connect,
    pub scan: Scan,
    pub budget: Duration,
}

#[derive(Debug, Clone, Default)]
pub struct LaunchRequest {
    pub game: Option<String>,
    pub command: Vec<OsString>,
}

pub struct Log {
    path: PathBuf,
}

impl Log {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join(LOG_FILE),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn write(&self, message: &str) {
        let _ = writeln!(std::io::stderr(), "SaveSync : {message}");
        if fs::metadata(&self.path).is_ok_and(|m| m.len() > LOG_LIMIT) {
            let _ = fs::rename(&self.path, self.path.with_extension("log.1"));
        }
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&self.path) {
            let _ = writeln!(file, "{} UTC {message}", safety::stamp(UnixMillis::now()));
        }
    }
}

/// Ne bloque jamais le jeu : toute erreur est notée et le jeu démarre quand même.
pub async fn run(launcher: Launcher, request: LaunchRequest) -> i32 {
    let log = Log::new(launcher.state.dir());
    let Some((program, args)) = request.command.split_first() else {
        log.write("aucune commande à lancer");
        return 2;
    };
    let Launcher {
        host,
        state,
        connect,
        scan,
        budget,
    } = launcher;
    let deadline = tokio::time::Instant::now() + budget;

    let prepared = tokio::time::timeout_at(deadline, async {
        let client = tokio::task::spawn_blocking(connect)
            .await
            .map_err(|e| e.to_string())??;
        let scan = Arc::clone(&scan);
        let games = tokio::task::spawn_blocking(move || scan())
            .await
            .map_err(|e| e.to_string())?;
        Ok::<_, String>((client, games))
    })
    .await;
    let mut reinstalled = false;
    let (engine, game) = match prepared {
        Ok(Ok((client, games))) => {
            let game = identify(&games, request.game.as_deref());
            if game.is_none() {
                log.write("jeu non reconnu : lancement sans récupération");
            }
            let appeared = note_installed(&state, &games).unwrap_or_default();
            reinstalled = game.as_ref().is_some_and(|g| appeared.contains(&g.key));
            (Some(Engine::new(Arc::clone(&state), client)), game)
        }
        Ok(Err(message)) => {
            log.write(&format!("{message} : lancement sans récupération"));
            (None, None)
        }
        Err(_) => {
            log.write("SaveSync n'a pas pu se préparer à temps : lancement sans récupération");
            (None, None)
        }
    };
    let engine = engine.map(Arc::new);
    if let (Some(engine), Some(game)) = (&engine, &game) {
        let (engine, game, dir) = (Arc::clone(engine), game.clone(), state.dir().to_path_buf());
        // Isolée dans sa tâche : même une erreur imprévue (panique) laisse le jeu démarrer.
        let task = tokio::spawn(async move {
            before(&engine, &host, &game, reinstalled, deadline, &Log::new(&dir)).await;
        });
        if task.await.is_err() {
            log.write("récupération interrompue : lancement quand même");
        }
    }

    log.write(&format!("lancement de {}", program.to_string_lossy()));
    let mut command = game_command(program, args);
    let status = tokio::task::spawn_blocking(move || command.status()).await;
    let code = match status {
        Ok(Ok(status)) => exit_code(status),
        Ok(Err(error)) => {
            log.write(&format!("impossible de lancer {} : {error}", program.to_string_lossy()));
            return 127;
        }
        Err(error) => {
            log.write(&format!("lancement interrompu : {error}"));
            return 127;
        }
    };
    log.write(&format!("partie terminée (code de sortie {code})"));

    if let (Some(engine), Some(game)) = (engine, game) {
        let dir = state.dir().to_path_buf();
        let task = tokio::spawn(async move { after(&engine, &scan, &game.key, &Log::new(&dir)).await });
        if task.await.is_err() {
            log.write("sauvegarde après la partie interrompue");
        }
    }
    code
}

pub fn launch_plain(command: &[OsString]) -> i32 {
    let Some((program, args)) = command.split_first() else {
        return 2;
    };
    match game_command(program, args).status() {
        Ok(status) => exit_code(status),
        Err(error) => {
            let _ = writeln!(
                std::io::stderr(),
                "SaveSync : impossible de lancer {} : {error}",
                program.to_string_lossy()
            );
            127
        }
    }
}

fn game_command(program: &OsStr, args: &[OsString]) -> Command {
    let mut command = Command::new(program);
    command.args(args);
    if let Some(appdir) = std::env::var_os("APPDIR").filter(|dir| !dir.is_empty()) {
        for (name, value) in appimage_cleanup(std::env::vars_os(), &appdir) {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
    }
    command
}

async fn before(
    engine: &Engine,
    host: &Host,
    game: &DetectedGame,
    reinstalled: bool,
    deadline: tokio::time::Instant,
    log: &Log,
) {
    // Le processus lancé par Steam porte déjà l'identifiant du jeu : la sonde le croirait ouvert.
    let wait = deadline.saturating_duration_since(tokio::time::Instant::now());
    let syncer = Syncer::new(engine, host.clone(), Box::new(NoProbe)).with_lock_wait(wait);
    let mode = SyncMode::BeforeLaunch { reinstalled };
    let prepared = tokio::time::timeout_at(deadline, async {
        let summary = engine.client().game(&game.key).await?;
        let evaluation = syncer.evaluate(game, summary.as_ref(), mode).await?;
        if evaluation.decision == Decision::Retrieve && evaluation.hold.is_none() {
            log.write(&format!(
                "« {} » : récupération de la version la plus récente…",
                game.name
            ));
        }
        syncer.prepare_act(game, summary.as_ref(), evaluation, mode).await
    })
    .await;
    let outcome = match prepared {
        Err(_) => {
            log.write(&format!(
                "« {} » : pas prêt à temps (serveur lent ou autre opération en cours), rien n'a été écrit : \
                 lancement quand même",
                game.name
            ));
            return;
        }
        Ok(Err(error)) => {
            log.write(&format!(
                "« {} » : vérification impossible ({error}), rien n'a été écrit : lancement quand même",
                game.name
            ));
            return;
        }
        Ok(Ok(Step::Done(outcome))) => Ok(outcome),
        Ok(Ok(Step::Ready(prepared))) => syncer.finish(game, *prepared).await,
    };
    match outcome {
        Ok(outcome) => log.write(&format!("« {} » : {}", game.name, describe(&outcome))),
        Err(error) => log.write(&format!("« {} » : récupération impossible ({error})", game.name)),
    }
}

async fn after(engine: &Engine, scan: &Scan, key: &GameKey, log: &Log) {
    let scan = Arc::clone(scan);
    let Ok(games) = tokio::task::spawn_blocking(move || scan()).await else {
        return;
    };
    let Some(game) = games.iter().find(|g| &g.key == key) else {
        return;
    };
    let outcome = engine.backup(game, savesync_core::SnapshotReason::Auto).await;
    let text = match outcome {
        Ok(BackupOutcome::Sent(sent)) if sent.needs_review => {
            "sauvegardé ; deux parties différentes sont gardées, à vérifier dans SaveSync".into()
        }
        Ok(BackupOutcome::Sent(_)) => "sauvegardé".into(),
        Ok(BackupOutcome::UpToDate) => "rien de nouveau à sauvegarder".into(),
        Ok(BackupOutcome::Queued { .. }) => "serveur injoignable : la sauvegarde partira plus tard".into(),
        Ok(BackupOutcome::Skipped(SkipReason::Busy)) => "sauvegarde déjà en cours".into(),
        Ok(BackupOutcome::Skipped(_)) => "rien à sauvegarder".into(),
        Err(error) => format!("sauvegarde impossible ({error})"),
    };
    log.write(&format!("« {} » : {text}", game.name));
}

pub fn describe(outcome: &SyncOutcome) -> String {
    match outcome {
        SyncOutcome::UpToDate | SyncOutcome::Adopted => "déjà à jour".into(),
        SyncOutcome::Retrieved(done) => match &done.from_device {
            Some(device) => format!("version de « {device} » récupérée"),
            None => "version la plus récente récupérée".into(),
        },
        SyncOutcome::Held(hold) => hold_text(*hold).into(),
        SyncOutcome::Blocked(blockers) => blockers.iter().map(ToString::to_string).collect::<Vec<_>>().join(" ; "),
        SyncOutcome::NeedsSend => "sauvegarde après la partie".into(),
        SyncOutcome::BothChanged => {
            "cet appareil et le serveur ont chacun une partie différente : les deux seront gardées".into()
        }
        SyncOutcome::Sent(_) => "sauvegardé".into(),
    }
}

pub fn hold_text(hold: Hold) -> &'static str {
    match hold {
        Hold::Disabled => "récupération automatique coupée dans les réglages",
        Hold::SteamCloud => "Steam Cloud remet lui-même les sauvegardes de ce jeu en place",
        Hold::Review => "deux parties différentes attendent votre choix",
        Hold::Running => "le jeu est ouvert",
        Hold::Queued => "une sauvegarde de cet appareil attend d'être envoyée",
        Hold::Busy => "une sauvegarde ou une restauration de ce jeu est en cours",
        Hold::TooManyFiles => "trop de fichiers",
        Hold::Unwatched => "SaveSync ne peut pas savoir si ce jeu est ouvert : restaurez cette version depuis sa fiche",
    }
}

fn identify(games: &[DetectedGame], query: Option<&str>) -> Option<DetectedGame> {
    if let Some(query) = query {
        let wanted = query.trim().to_lowercase();
        return games
            .iter()
            .find(|g| g.key.to_string() == query.trim() || g.name.to_lowercase() == wanted)
            .cloned();
    }
    let mut environ = Vec::new();
    for (name, value) in std::env::vars_os() {
        environ.extend_from_slice(name.as_encoded_bytes());
        environ.push(b'=');
        environ.extend_from_slice(value.as_encoded_bytes());
        environ.push(0);
    }
    let appid = appid_from_environ(&environ)?;
    games
        .iter()
        .filter(|g| g.steam_appid == Some(appid))
        .max_by_key(|g| g.installed)
        .cloned()
}

/// L'AppImage ajoute ses propres bibliothèques et modules d'interface : le jeu doit retrouver l'environnement de Steam.
pub fn appimage_cleanup(
    vars: impl Iterator<Item = (OsString, OsString)>,
    appdir: &std::ffi::OsStr,
) -> Vec<(OsString, Option<OsString>)> {
    let appdir = appdir.to_string_lossy().trim_end_matches('/').to_owned();
    let inside = |part: &str| part == appdir || part.starts_with(&format!("{appdir}/"));
    let mut fixes = Vec::new();
    for (name, value) in vars {
        let text = value.to_string_lossy();
        if !text.contains(&appdir) {
            continue;
        }
        let parts: Vec<&str> = text.split(':').filter(|part| !part.is_empty()).collect();
        let kept: Vec<&str> = parts.iter().copied().filter(|part| !inside(part)).collect();
        if kept.len() == parts.len() {
            continue;
        }
        fixes.push((name, (!kept.is_empty()).then(|| OsString::from(kept.join(":")))));
    }
    fixes
}

fn exit_code(status: ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return 128 + signal;
        }
    }
    1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appimage_variables_do_not_reach_the_game() {
        let vars = [
            (
                "XDG_DATA_DIRS",
                "/tmp/.mount_SaveSy/usr/share:/usr/local/share:/usr/share",
            ),
            ("GTK_PATH", "/tmp/.mount_SaveSy/usr/lib/gtk-3.0"),
            ("APPDIR", "/tmp/.mount_SaveSy"),
            ("HOME", "/home/deck"),
            ("SteamAppId", "1145360"),
            ("NOTE", "/tmp/.mount_SaveSyX/autre"),
        ]
        .map(|(k, v)| (OsString::from(k), OsString::from(v)));
        let fixes = appimage_cleanup(vars.into_iter(), std::ffi::OsStr::new("/tmp/.mount_SaveSy/"));
        assert_eq!(
            fixes,
            [
                ("XDG_DATA_DIRS".into(), Some("/usr/local/share:/usr/share".into())),
                ("GTK_PATH".into(), None),
                ("APPDIR".into(), None),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn exit_codes_are_relayed() {
        let status = Command::new("sh").args(["-c", "exit 3"]).status().unwrap();
        assert_eq!(exit_code(status), 3);
        let killed = Command::new("sh").args(["-c", "kill -9 $$"]).status().unwrap();
        assert_eq!(exit_code(killed), 137);
        assert_eq!(launch_plain(&["sh".into(), "-c".into(), "exit 4".into()]), 4);
        assert_eq!(launch_plain(&["/nulle/part/jeu".into()]), 127);
        assert_eq!(launch_plain(&[]), 2);
    }
}
