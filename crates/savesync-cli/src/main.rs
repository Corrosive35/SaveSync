#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::Write;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use savesync_agent::client::manifest::HttpManifestFetcher;
use savesync_agent::client::{
    ClientError, DISCOVERY_TIMEOUT, DeviceIdentity, PairingOutcome, Probe, ServerAddress, ServerClient, discover, probe,
};
use savesync_agent::custom;
use savesync_agent::detect::chosen;
use savesync_agent::detect::install_fingerprint;
use savesync_agent::detect::observed;
use savesync_agent::detect::shared::shown;
use savesync_agent::detect::{
    DetectedGame, GameSource, Host, MANIFEST_ATTRIBUTION, MANIFEST_URL, Manifest, ManifestCache, ScanOptions,
    scan_remembering,
};
use savesync_agent::diagnose;
use savesync_agent::engine::watch::{self, SyncSetup, Watch, WatchConfig, WatchEvent};
use savesync_agent::engine::{BackupOutcome, Engine, SkipReason};
use savesync_agent::launch::{self, LaunchRequest, Launcher};
use savesync_agent::launch_options::{self, Removal, RemoveError};
use savesync_agent::registry::{self, RegistryAccess};
use savesync_agent::restore::{
    self, Blocker, FileAction, LocalSaves, NewDeviceOverview, OverviewStatus, RestoreError, RestoreOptions,
    RestorePlan, Restorer, SafetyCause, VersionChoice,
};
use savesync_agent::state::{FirstLinkChoice, LocalState, ServerLink, TokenLocation, TokenStore, default_data_dir};
use savesync_agent::sync::live::LiveConfig;
use savesync_agent::sync::{SyncMode, SyncOutcome, Syncer};
use savesync_core::api::{ErrorCode, ListSnapshotsQuery};
use savesync_core::{GameKey, SnapshotReason, UnixMillis};

mod text;

const USAGE: &str = "SaveSync : sauvegarde des jeux vers votre serveur

Utilisation :
  savesync find                        Cherche les serveurs SaveSync du réseau local
  savesync link [adresse] [--name nom] Relie cet appareil à un serveur (trouvé seul si l'adresse est omise)
  savesync status                      État de l'appareil, du serveur et des jeux
  savesync backup --all | <jeu>        Sauvegarde maintenant tous les jeux, ou un seul (nom ou identifiant)
  savesync versions <jeu>              Versions d'un jeu gardées sur le serveur
  savesync watch                       Sauvegarde chaque jeu à sa fermeture et récupère les versions plus récentes
                                       de vos autres appareils (Ctrl+C pour arrêter)
  savesync sync --all | <jeu>          Récupère les versions plus récentes de vos autres appareils et envoie
                                       celles de cet appareil
  savesync run [jeu] -- <commande>     Récupère le jeu si besoin, le lance, puis le sauvegarde à sa fermeture
  savesync launch-options --remove-all Retire de tous les jeux Steam l'option de lancement posée par SaveSync
                                       (Steam doit être fermé)
  savesync restore <jeu> [--version n°] [--dry-run] [--yes]
                                       Restaure la dernière version d'un jeu, ou la version indiquée
  savesync restore --all [--dry-run] [--yes]
                                       Nouvel appareil : restaure tous les jeux installés ici
  savesync undo <jeu>                  Annule la dernière restauration d'un jeu
  savesync add <dossier> [--name nom]  Ajoute un jeu à la main : ses sauvegardes sont prises dans ce dossier.
                                       Même nom qu'un jeu ajouté sur un autre appareil : ce dossier lui est associé
  savesync folder <jeu> <dossier> [--yes]
                                       Choisit le dossier de sauvegarde d'un jeu trouvé par SaveSync
  savesync folder <jeu> [--remove <dossier>]
                                       Liste les dossiers choisis ainsi et ceux que SaveSync devine ou propose, ou
                                       retire un dossier choisi ou deviné (rien n'est supprimé)
  savesync remove <jeu>                Retire un jeu ajouté à la main (rien n'est supprimé, ni ici ni sur le serveur)
  savesync unlink                      Délie cet appareil du serveur (rien n'est supprimé sur le serveur)
  savesync diagnose [--game <jeu>]     Affiche un diagnostic à joindre à une demande d'aide : noms des jeux et de
                                       leurs dossiers, jamais vos fichiers ni l'accès au serveur

Options :
  --steam <dossier>                    Dossier de Steam, s'il n'est pas trouvé tout seul
  --dry-run                            Montre ce que la restauration ferait, sans rien écrire
  --yes                                Restaure sans demander de confirmation
  --steam-cloud                        Restaure aussi un jeu suivi par Steam Cloud

L'adresse peut être un nom (tower, tower.local), une adresse IP (192.168.1.20, 192.168.1.20:7420) ou une URL.";

const MANIFEST_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);
const SUPPORT_CHECK_LIMIT: Duration = Duration::from_secs(3);

struct Fail(String);

impl<E: std::fmt::Display> From<E> for Fail {
    fn from(error: E) -> Self {
        Self(error.to_string())
    }
}

type CliResult = Result<ExitCode, Fail>;

enum Command {
    Find,
    Link {
        address: Option<String>,
        name: Option<String>,
    },
    Status,
    Backup {
        game: Option<String>,
    },
    Versions {
        game: String,
    },
    Watch,
    Sync {
        game: Option<String>,
    },
    Run {
        game: Option<String>,
        command: Vec<OsString>,
    },
    Restore {
        game: Option<String>,
        version: Option<u64>,
        flags: RestoreFlags,
    },
    Undo {
        game: String,
    },
    Add {
        folder: PathBuf,
        name: Option<String>,
    },
    Remove {
        game: String,
    },
    Folder {
        game: String,
        folder: Option<PathBuf>,
        remove: Option<String>,
        yes: bool,
    },
    Unlink,
    RemoveLaunchOptions,
    Diagnose {
        game: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct RestoreFlags {
    dry_run: bool,
    yes: bool,
    steam_cloud: bool,
}

struct Args {
    command: Command,
    steam: Vec<PathBuf>,
}

fn parse_args(args: impl Iterator<Item = OsString>) -> Result<Args, String> {
    let mut args = args.peekable();
    let mut words = Vec::new();
    let mut launch = Vec::new();
    while let Some(arg) = args.next() {
        if arg == "--" {
            launch = args.collect();
            break;
        }
        words.push(
            arg.into_string()
                .map_err(|arg| format!("argument illisible : {}", arg.to_string_lossy()))?,
        );
    }
    let mut parsed = parse_words(words.into_iter())?;
    match &mut parsed.command {
        Command::Run { command, .. } => {
            if launch.is_empty() {
                return Err("run : commande du jeu attendue après --, par exemple : savesync run -- %command%".into());
            }
            *command = launch;
        }
        _ if !launch.is_empty() => return Err("-- ne sert qu'à run".into()),
        _ => {}
    }
    Ok(parsed)
}

fn parse_words(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut steam = Vec::new();
    let mut positional = Vec::new();
    let mut name = None;
    let mut game = None;
    let mut all = false;
    let mut version = None;
    let mut flags = RestoreFlags::default();
    let mut remove_all = false;
    let mut remove = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--steam" => steam.push(PathBuf::from(args.next().ok_or("--steam : dossier attendu")?)),
            "--name" => name = Some(args.next().ok_or("--name : nom attendu")?),
            "--game" => game = Some(args.next().ok_or("--game : jeu attendu")?),
            "--all" => all = true,
            "--version" => {
                let text = args.next().ok_or("--version : numéro de version attendu")?;
                let number = text.trim().trim_start_matches("n°").trim();
                version = Some(
                    number
                        .parse::<u64>()
                        .map_err(|_| format!("--version : « {text} » n'est pas un numéro de version"))?,
                );
            }
            "--dry-run" => flags.dry_run = true,
            "--yes" | "-y" => flags.yes = true,
            "--steam-cloud" => flags.steam_cloud = true,
            "--remove-all" => remove_all = true,
            "--remove" => remove = Some(args.next().ok_or("--remove : dossier attendu")?),
            "-h" | "--help" | "help" => return Err(String::new()),
            other if other.starts_with("--") => return Err(format!("option inconnue : {other}")),
            _ => positional.push(arg),
        }
    }
    let mut positional = positional.into_iter();
    let verb = positional.next().ok_or_else(String::new)?;
    let rest: Vec<String> = positional.collect();
    let only_yes = RestoreFlags {
        yes: flags.yes,
        ..RestoreFlags::default()
    };
    let expected = if verb == "folder" {
        only_yes
    } else {
        RestoreFlags::default()
    };
    if verb != "restore" && (version.is_some() || flags != expected) {
        return Err(format!(
            "{verb} : --version, --dry-run et --steam-cloud ne servent qu'à restore, --yes à restore et à folder"
        ));
    }
    let one = |rest: &[String], what: &str| -> Result<String, String> {
        match rest {
            [single] => Ok(single.clone()),
            [] => Err(format!("{verb} : {what} attendu")),
            _ => Err(format!(
                "{verb} : un seul {what} (entre guillemets s'il contient des espaces)"
            )),
        }
    };
    if verb != "folder" && remove.is_some() {
        return Err(format!("{verb} : --remove ne sert qu'à folder"));
    }
    if verb != "launch-options" && remove_all {
        return Err(format!("{verb} : --remove-all ne sert qu'à launch-options"));
    }
    if verb != "diagnose" && game.is_some() {
        return Err(format!("{verb} : --game ne sert qu'à diagnose"));
    }
    let command = match verb.as_str() {
        "diagnose" if rest.is_empty() => Command::Diagnose { game },
        "find" if rest.is_empty() => Command::Find,
        "link" if rest.len() <= 1 => Command::Link {
            address: rest.into_iter().next(),
            name,
        },
        "status" if rest.is_empty() => Command::Status,
        "backup" if all && rest.is_empty() => Command::Backup { game: None },
        "backup" if !all => Command::Backup {
            game: Some(one(&rest, "jeu")?),
        },
        "versions" => Command::Versions {
            game: one(&rest, "jeu")?,
        },
        "watch" if rest.is_empty() => Command::Watch,
        "sync" if all && rest.is_empty() => Command::Sync { game: None },
        "sync" if !all => Command::Sync {
            game: Some(one(&rest, "jeu")?),
        },
        "run" if !all && rest.len() <= 1 => Command::Run {
            game: rest.into_iter().next(),
            command: Vec::new(),
        },
        "restore" if all && rest.is_empty() && version.is_none() => Command::Restore {
            game: None,
            version: None,
            flags,
        },
        "restore" if all && rest.is_empty() => {
            return Err("restore : --version ne sert que pour un seul jeu".into());
        }
        "restore" if !all => Command::Restore {
            game: Some(one(&rest, "jeu")?),
            version,
            flags,
        },
        "undo" => Command::Undo {
            game: one(&rest, "jeu")?,
        },
        "add" => Command::Add {
            folder: PathBuf::from(one(&rest, "dossier")?),
            name,
        },
        "remove" => Command::Remove {
            game: one(&rest, "jeu")?,
        },
        "folder" => {
            let mut rest = rest.into_iter();
            let (game, folder) = (rest.next(), rest.next().map(PathBuf::from));
            if rest.next().is_some() || folder.is_some() && remove.is_some() {
                return Err("folder : arguments en trop (guillemets autour d'un nom qui contient des espaces)".into());
            }
            Command::Folder {
                game: game.ok_or("folder : jeu attendu")?,
                folder,
                remove,
                yes: flags.yes,
            }
        }
        "unlink" if rest.is_empty() => Command::Unlink,
        "launch-options" if remove_all && rest.is_empty() => Command::RemoveLaunchOptions,
        "launch-options" => return Err("launch-options : --remove-all attendu".into()),
        "find" | "link" | "status" | "backup" | "watch" | "sync" | "run" | "restore" | "unlink" | "diagnose" => {
            return Err(format!("{verb} : arguments en trop"));
        }
        other => return Err(format!("commande inconnue : {other}")),
    };
    Ok(Args { command, steam })
}

#[tokio::main]
async fn main() -> ExitCode {
    let raw: Vec<OsString> = std::env::args_os().skip(1).collect();
    let args = match parse_args(raw.iter().cloned()) {
        Ok(args) => args,
        Err(error) => {
            if let Some(command) = launch_anyway(&raw) {
                eprintln!("SaveSync : {error} : lancement sans récupération");
                std::process::exit(launch::launch_plain(&command));
            }
            if !error.is_empty() {
                eprintln!("{error}\n");
            }
            eprintln!("{USAGE}");
            return if error.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            };
        }
    };
    if let Command::Run { game, command } = args.command {
        let code = match App::open(args.steam) {
            Ok(app) => app.run_game(game, command).await,
            Err(Fail(message)) => {
                eprintln!("SaveSync : {message} : lancement sans récupération");
                launch::launch_plain(&command)
            }
        };
        // Une lecture du trousseau restée bloquée ne doit pas retenir la fin du jeu côté Steam.
        std::process::exit(code);
    }
    let result = match App::open(args.steam) {
        Ok(app) => match args.command {
            Command::Find => app.find().await,
            Command::Link { address, name } => app.link(address, name).await,
            Command::Status => app.status().await,
            Command::Backup { game } => app.backup(game).await,
            Command::Versions { game } => app.versions(&game).await,
            Command::Watch => app.watch().await,
            Command::Sync { game } => app.sync(game).await,
            Command::Run { .. } => Ok(ExitCode::FAILURE),
            Command::Restore { game, version, flags } => app.restore(game, version, flags).await,
            Command::Undo { game } => app.undo(&game).await,
            Command::Add { folder, name } => app.add(folder, name).await,
            Command::Remove { game } => app.remove(&game).await,
            Command::Folder {
                game,
                folder,
                remove,
                yes,
            } => app.folder(&game, folder, remove, yes).await,
            Command::Unlink => app.unlink().await,
            Command::RemoveLaunchOptions => app.remove_launch_options(),
            Command::Diagnose { game } => app.diagnose(game).await,
        },
        Err(error) => Err(error),
    };
    match result {
        Ok(code) => code,
        Err(Fail(message)) => {
            eprintln!("Erreur : {message}");
            ExitCode::FAILURE
        }
    }
}

struct App {
    host: Host,
    state: Arc<LocalState>,
    tokens: TokenStore,
    steam: Vec<PathBuf>,
}

impl App {
    fn open(steam: Vec<PathBuf>) -> Result<Self, Fail> {
        let host = Host::current()?;
        let dir = std::env::var_os("SAVESYNC_DATA_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| default_data_dir(&host));
        let state = Arc::new(LocalState::open(&dir)?);
        Ok(Self {
            tokens: TokenStore::system(&dir),
            host,
            state,
            steam,
        })
    }

    fn linked(&self) -> Result<(ServerLink, ServerClient), Fail> {
        let link = self.state.server_link()?.ok_or_else(|| {
            Fail("cet appareil n'est relié à aucun serveur. Lancez « savesync find » puis « savesync link ».".into())
        })?;
        let token = self.tokens.load(&link.device_id)?.ok_or_else(|| {
            Fail(
                "l'accès de cet appareil au serveur est introuvable. Reliez-le à nouveau avec « savesync link »."
                    .into(),
            )
        })?;
        let client = ServerClient::new(link.url.clone(), link.fingerprint)?.with_token(token);
        Ok((link, client))
    }

    /// Le serveur peut avoir été mis à jour : sa prise en charge du registre est relue, sans retarder un appareil hors ligne.
    async fn connected(&self) -> Result<(ServerLink, ServerClient), Fail> {
        let (link, client) = self.linked()?;
        let _ = tokio::time::timeout(
            SUPPORT_CHECK_LIMIT,
            registry::refresh_server_support(&client, &self.state),
        )
        .await;
        Ok((link, client))
    }

    async fn find(&self) -> CliResult {
        println!("Recherche de votre serveur… (5 s au plus)");
        let servers = discover(DISCOVERY_TIMEOUT).await?;
        if servers.is_empty() {
            println!("{}", text::NOT_FOUND_HELP);
            return Ok(ExitCode::FAILURE);
        }
        let linked = self.state.server_link()?.map(|l| l.server_id);
        for server in &servers {
            let address = server.address().map(|a| a.to_string()).unwrap_or_default();
            let mine = server.txt.as_ref().is_some_and(|txt| Some(txt.server_id) == linked);
            println!(
                "SaveSync sur « {} » ({address}){}",
                server.name,
                if mine { " : cet appareil y est relié" } else { "" }
            );
        }
        if linked.is_none()
            && let [single] = servers.as_slice()
            && let Some(address) = single.address()
        {
            println!("Pour relier cet appareil : savesync link {address}");
        }
        Ok(ExitCode::SUCCESS)
    }

    async fn link(&self, address: Option<String>, name: Option<String>) -> CliResult {
        let candidates = match &address {
            Some(text) => ServerAddress::parse(text)?.candidates(),
            None => {
                println!("Recherche de votre serveur… (5 s au plus)");
                let servers = discover(DISCOVERY_TIMEOUT).await?;
                match servers.as_slice() {
                    [] => {
                        println!("{}", text::NOT_FOUND_HELP);
                        return Ok(ExitCode::FAILURE);
                    }
                    [single] => single.all_addresses(),
                    several => {
                        println!("Plusieurs serveurs trouvés : indiquez celui à utiliser.");
                        for server in several {
                            if let Some(address) = server.address() {
                                println!("  savesync link {address}    (« {} »)", server.name);
                            }
                        }
                        return Ok(ExitCode::FAILURE);
                    }
                }
            }
        };
        let found = self.contact(&candidates).await?;
        println!("Serveur trouvé : « {} » ({})", found.info.name, found.base_url);
        let previous = self.state.server_link()?;
        if let Some(previous) = &previous {
            if previous.server_id == found.info.server_id {
                println!("Cet appareil y est déjà relié : il le sera à nouveau.");
            } else {
                println!(
                    "Cet appareil était relié à « {} » : il sera relié à « {} ».",
                    previous.server_name, found.info.name
                );
            }
        }
        let identity = match &name {
            Some(name) => DeviceIdentity::current().with_name(name),
            None => DeviceIdentity::current(),
        };
        let client = ServerClient::from_probe(&found)?;
        let pending = client.start_pairing(&identity).await?;
        println!();
        println!(
            "Code de vérification : {} — vérifiez qu'il est identique dans l'interface web du serveur, puis \
             autorisez l'appareil.",
            pending.code.grouped()
        );
        println!(
            "Cet appareil s'appelle « {} ». En attente de votre autorisation… (Ctrl+C pour annuler)",
            identity.name
        );
        let outcome = tokio::select! {
            outcome = client.wait_for_approval(&pending) => outcome?,
            _ = tokio::signal::ctrl_c() => {
                println!("Annulé : cet appareil n'est pas relié.");
                return Ok(ExitCode::FAILURE);
            }
        };
        let (device_id, token) = match outcome {
            PairingOutcome::Approved { device_id, token } => (device_id, token),
            PairingOutcome::Rejected => {
                println!("Le serveur a refusé cet appareil.");
                return Ok(ExitCode::FAILURE);
            }
            PairingOutcome::Expired => {
                println!("La demande a expiré. Relancez « savesync link » pour obtenir un nouveau code.");
                return Ok(ExitCode::FAILURE);
            }
        };
        if let Some(previous) = &previous {
            let _ = self.tokens.delete(&previous.device_id);
        }
        let location = self.tokens.save(&device_id, &token)?;
        self.state.set_server_link(&ServerLink {
            url: found.base_url.clone(),
            fingerprint: found.fingerprint,
            server_id: found.info.server_id,
            server_name: found.info.name.clone(),
            device_id,
            device_name: identity.name.clone(),
            linked_at_ms: UnixMillis::now(),
        })?;
        // Sans écran pour poser la question : la réponse par défaut.
        self.state.set_first_link_choice(FirstLinkChoice::Server)?;
        println!();
        println!("Cet appareil est relié à « {} ».", found.info.name);
        if location == TokenLocation::File {
            println!(
                "Le trousseau du système n'est pas disponible : l'accès au serveur est gardé dans un fichier réservé \
                 à votre compte."
            );
        }
        println!("Pour une première sauvegarde de tous vos jeux : savesync backup --all");
        Ok(ExitCode::SUCCESS)
    }

    async fn contact(&self, candidates: &[ServerAddress]) -> Result<Probe, Fail> {
        let mut last = None;
        for candidate in candidates {
            match probe(candidate).await {
                Ok(found) => return Ok(found),
                Err(error) => last = Some((candidate.clone(), error)),
            }
        }
        Err(match last {
            Some((address, ClientError::IncompatibleApi(version))) => Fail(format!(
                "le serveur {address} utilise une version de SaveSync incompatible (API {version}) : mettez à jour \
                 l'app ou le serveur."
            )),
            Some((address, error)) => Fail(format!(
                "impossible de joindre un serveur SaveSync à {address} ({error}).\n{}",
                text::NOT_FOUND_HELP
            )),
            None => Fail("aucune adresse à essayer".into()),
        })
    }

    async fn status(&self) -> CliResult {
        let Some(link) = self.state.server_link()? else {
            println!("Cet appareil n'est relié à aucun serveur. Lancez « savesync find » puis « savesync link ».");
            return Ok(ExitCode::FAILURE);
        };
        println!("Serveur : « {} » ({})", link.server_name, link.url);
        println!(
            "Appareil : « {} », relié {}",
            link.device_name,
            text::ago(link.linked_at_ms)
        );
        let (_, client) = self.linked()?;
        let server_games = match client.games().await {
            Ok(list) => {
                println!("Serveur joignable.");
                list.games
            }
            Err(error) if error.is_unreachable() => {
                println!("Serveur injoignable.");
                Vec::new()
            }
            Err(error) => {
                println!("Le serveur refuse cet appareil : {error}");
                Vec::new()
            }
        };
        let queued = self.state.queued()?;
        if !queued.is_empty() {
            println!(
                "{} en attente d'envoi.",
                text::plural(queued.len(), "sauvegarde", "sauvegardes")
            );
        }
        let mut latest: HashMap<GameKey, restore::SafetyCopy> = HashMap::new();
        for copy in restore::safety_copies(&self.state) {
            latest.insert(copy.game.clone(), copy);
        }
        for copy in latest.values().filter(|c| !c.finished) {
            println!(
                "⚠ « {} » : une restauration a été interrompue {}. « savesync undo {} » remet l'état d'avant.",
                copy.game_name,
                text::ago(copy.created_at_ms),
                copy.game
            );
        }
        let (games, manifest_used) = self.scan().await?;
        let with_saves = games.iter().filter(|g| !g.files.is_empty()).count();
        println!();
        println!(
            "{}, dont {with_saves} avec des sauvegardes :",
            text::agreed(games.len(), "jeu", "jeux", "détecté")
        );
        for game in &games {
            let mut notes = Vec::new();
            if !matches!(game.source, GameSource::Steam | GameSource::ProtonPrefix) {
                notes.push(game.source.label().to_owned());
            }
            let on_server = server_game(&server_games, game);
            if on_server.is_some_and(|g| g.needs_review) {
                notes.push("⚠ À vérifier".to_owned());
            }
            if game.key_collision {
                notes.push("deux jeux portent ce nom, à choisir avant de sauvegarder".into());
            } else if game.files.is_empty() {
                notes.push("aucune sauvegarde trouvée".into());
            } else if queued.iter().any(|q| q.version.game == game.key) {
                notes.push("en attente".into());
            } else if let Some(head) = self.state.head(&game.key)? {
                notes.push(format!(
                    "sauvegardé {} (version n° {})",
                    text::ago(head.updated_at_ms),
                    head.seq
                ));
            } else if let Some(head) = on_server.and_then(|g| g.head.as_ref()) {
                notes.push(format!("version n° {} sur le serveur", head.seq));
            } else {
                notes.push("pas encore sauvegardé".into());
            }
            if game.steam_cloud {
                notes.push("Steam Cloud : gardé en archive".into());
            }
            if (game.needs_confirmation() || !game.shared.to_confirm.is_empty()) && !game.key_collision {
                notes.push("emplacement à confirmer".into());
            }
            println!("  {:<36} {}", game.name, notes.join(" · "));
        }
        let waiting = custom::waiting(&server_games, &games);
        if !waiting.is_empty() {
            println!();
            println!("Ajoutés à la main sur un autre appareil, sans dossier choisi ici :");
            for game in waiting {
                println!("  {:<36} savesync add <dossier> --name \"{}\"", game.name, game.name);
            }
        }
        if manifest_used {
            println!();
            println!("{MANIFEST_ATTRIBUTION}");
        }
        Ok(ExitCode::SUCCESS)
    }

    async fn add(&self, folder: PathBuf, name: Option<String>) -> CliResult {
        let folder = if folder.is_absolute() {
            folder
        } else {
            std::env::current_dir()?.join(folder)
        };
        let name = name.unwrap_or_else(|| custom::suggested_name(&folder));
        let server = match self.linked() {
            Ok((_, client)) => client.games().await.map(|list| list.games).unwrap_or_default(),
            Err(_) => Vec::new(),
        };
        let (games, _) = self.scan().await?;
        let added = custom::add(&self.state, &self.host, &name, &folder, &server, &games)?;
        let game = &added.game;
        if added.associated {
            let from = server
                .iter()
                .find(|s| s.key == game.key)
                .and_then(|s| s.head.as_ref()?.device_name.clone());
            println!(
                "« {} » existait déjà sur le serveur{} : ce dossier lui est associé.",
                game.name,
                from.map(|device| format!(" (ajouté sur {device})")).unwrap_or_default()
            );
            return self.sync(Some(game.key.to_string())).await;
        }
        println!(
            "« {} » est ajouté : ses sauvegardes seront prises dans {}.",
            game.name,
            game.folder.display()
        );
        println!("Pour le sauvegarder maintenant : savesync backup \"{}\"", game.name);
        Ok(ExitCode::SUCCESS)
    }

    async fn remove(&self, query: &str) -> CliResult {
        let (games, _) = self.scan().await?;
        let game = pick_game(&games, query)?;
        if game.source != GameSource::Manual {
            return Err(Fail(format!(
                "« {} » est trouvé tout seul ({}) : seul un jeu ajouté à la main peut être retiré.",
                game.name,
                game.source.label()
            )));
        }
        custom::remove(&self.state, &game.key)?;
        println!(
            "« {} » est retiré de cet appareil. Ses fichiers et ses versions sur le serveur sont gardés.",
            game.name
        );
        Ok(ExitCode::SUCCESS)
    }

    async fn folder(&self, query: &str, folder: Option<PathBuf>, remove: Option<String>, yes: bool) -> CliResult {
        let (games, _) = self.scan().await?;
        let game = pick_game(&games, query)?;
        let places: Vec<(&String, String)> = game
            .shared
            .chosen
            .iter()
            .map(|pattern| (pattern, shown(pattern, game, &self.host)))
            .collect();
        let guesses: Vec<(&String, String)> = game
            .shared
            .to_confirm
            .iter()
            .filter(|place| place.found_here)
            .map(|place| (&place.pattern, place.shown(game, &self.host)))
            .collect();
        if let Some(wanted) = remove {
            let full = std::env::current_dir()?.join(&wanted).display().to_string();
            let asked = |pattern: &str, path: &str| {
                pattern == wanted || path.trim_end_matches(['/', '\\']) == full.trim_end_matches(['/', '\\'])
            };
            let Some((pattern, _)) = places.iter().find(|(pattern, path)| asked(pattern, path)) else {
                let guess = guesses.iter().find(|(pattern, path)| asked(pattern, path));
                if let Some((pattern, _)) = guess
                    && chosen::refuse(&self.state, game, pattern).await?
                {
                    println!(
                        "Emplacement refusé : il n'est plus sauvegardé depuis cet appareil. Rien n'a été supprimé : ses \
                         fichiers restent ici. S'ils ont déjà été envoyés, ou attendent de l'être, votre serveur les \
                         garde dans les versions existantes et les suivantes."
                    );
                    return Ok(ExitCode::SUCCESS);
                }
                return Err(Fail(format!(
                    "cet emplacement n'est ni choisi ni deviné pour « {} » : `savesync folder <jeu>` les liste.",
                    game.name
                )));
            };
            chosen::withdraw(&self.state, &game.key, pattern)?;
            if game.shared.kept.contains(*pattern) {
                println!(
                    "Votre ajout est retiré, mais SaveSync connaît déjà ce dossier pour ce jeu : il continue d'y \
                     sauvegarder les fichiers qu'il reconnaît. Rien n'a été supprimé."
                );
            } else {
                println!("Dossier retiré : il n'est plus sauvegardé depuis cet appareil. Rien n'a été supprimé.");
            }
            return Ok(ExitCode::SUCCESS);
        }
        let Some(folder) = folder else {
            if places.is_empty() {
                println!("Aucun dossier choisi pour « {} » sur cet appareil.", game.name);
            }
            for (_, path) in places {
                println!("  {path}");
            }
            for (_, path) in &guesses {
                println!("{}", text::guessed(&game.key, path));
            }
            let found = observed::suggestions(&self.state, &self.host, &games, game)?;
            if !found.is_empty() {
                println!("{}", text::suggestions(&game.key, &found));
            } else if game.files.is_empty() {
                let found_nothing = observed::found_nothing(&self.state, game);
                if found_nothing || self.state.server_link()?.is_some() && observed::watched(&self.host, game) {
                    let windows = cfg!(windows) || game.proton_prefix.is_some();
                    println!(
                        "{}",
                        text::no_folder(found_nothing, game.steam_appid.is_some(), windows)
                    );
                }
            }
            return Ok(ExitCode::SUCCESS);
        };
        let folder = std::env::current_dir()?.join(folder);
        let found = chosen::check(&self.state, &self.host, &games, game, &folder)?;
        if found.files == 0 {
            println!("{}", found.folder.display());
            println!("Aucune sauvegarde dans ce dossier pour l'instant.");
        } else {
            println!(
                "{} : {}, {}",
                found.folder.display(),
                text::plural(found.files, "fichier", "fichiers"),
                text::size(found.size)
            );
        }
        for name in &found.names {
            println!("  {name}");
        }
        if game.truncated {
            println!("Seul ce dossier sera sauvegardé pour ce jeu depuis cet appareil.");
        }
        if !yes && !confirm(&format!("Sauvegarder ce dossier avec « {} » ?", game.name)) {
            println!("Rien n'a été changé.");
            return Ok(ExitCode::FAILURE);
        }
        chosen::choose(&self.state, &self.host, &games, game, &folder, None)?;
        println!("Dossier choisi pour « {} ».", game.name);
        if self.state.server_link()?.is_none() {
            return Ok(ExitCode::SUCCESS);
        }
        self.sync(Some(game.key.to_string())).await
    }

    async fn backup(&self, query: Option<String>) -> CliResult {
        let (_, client) = self.connected().await?;
        let engine = Engine::new(Arc::clone(&self.state), client);
        let (games, _) = self.scan().await?;
        let selected: Vec<&DetectedGame> = match &query {
            None => {
                let with_saves: Vec<&DetectedGame> = games.iter().filter(|g| !g.files.is_empty()).collect();
                println!(
                    "{} avec des sauvegardes.",
                    text::agreed(with_saves.len(), "jeu", "jeux", "trouvé")
                );
                with_saves
            }
            Some(query) => vec![pick_game(&games, query)?],
        };
        let mut problems = 0;
        let mut waiting = 0;
        for game in selected {
            match engine.backup(game, SnapshotReason::Manual).await {
                Ok(outcome) => {
                    match &outcome {
                        BackupOutcome::Queued { .. } => waiting += 1,
                        BackupOutcome::Skipped(SkipReason::KeyCollision | SkipReason::TooManyFiles) => problems += 1,
                        _ => {}
                    }
                    println!("{}", text::outcome(&game.name, &outcome));
                }
                Err(error) => {
                    problems += 1;
                    println!("{} : échec, {error}", game.name);
                }
            }
        }
        let mut busy = 0;
        if waiting == 0 {
            let report = engine.flush_queue().await?;
            for (_, name, sent) in &report.sent {
                println!("{}", text::sent(name, sent));
            }
            for (_, name, error) in &report.refused {
                problems += 1;
                println!(
                    "{name} : refusée par le serveur ({error}). Elle reste en attente et sera proposée à nouveau."
                );
            }
            if report.waiting.is_some() {
                waiting = report.remaining;
            } else {
                busy = report.remaining.saturating_sub(report.refused.len());
            }
        }
        println!();
        if waiting > 0 {
            println!(
                "Serveur injoignable : {} dès son retour.",
                text::plural(waiting, "sauvegarde partira", "sauvegardes partiront")
            );
        } else if busy > 0 {
            println!(
                "{} après la restauration en cours.",
                text::plural(busy, "sauvegarde partira", "sauvegardes partiront")
            );
        } else if problems == 0 {
            println!("Tout est sauvegardé ✓");
        }
        Ok(if problems == 0 {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        })
    }

    async fn versions(&self, query: &str) -> CliResult {
        let (link, client) = self.linked()?;
        let (key, name) = match query.parse::<GameKey>() {
            Ok(key) => (key, query.to_owned()),
            Err(_) => {
                let (games, _) = self.scan().await?;
                match pick_game(&games, query) {
                    Ok(game) => (game.key.clone(), game.name.clone()),
                    Err(local) => {
                        let list = client.games().await?;
                        let wanted = query.to_lowercase();
                        let found = list.games.into_iter().find(|g| g.name.to_lowercase() == wanted);
                        let game = found.ok_or(local)?;
                        (game.key, game.name)
                    }
                }
            }
        };
        let list = match client.snapshots(&key, &ListSnapshotsQuery::default()).await {
            Ok(list) => list,
            Err(error) if error.code() == Some(ErrorCode::NotFound) => {
                println!("Le serveur n'a encore aucune version de « {name} ».");
                return Ok(ExitCode::SUCCESS);
            }
            Err(error) => return Err(error.into()),
        };
        println!("Versions de « {name} » sur « {} » :", link.server_name);
        for (index, snapshot) in list.snapshots.iter().enumerate() {
            let mut line = format!(
                "  n° {:<4} {:<16} {:<20} {}, {}  {}",
                snapshot.seq,
                text::ago(snapshot.created_at_ms),
                snapshot.device_name.as_deref().unwrap_or("appareil retiré"),
                text::plural(snapshot.file_count as usize, "fichier", "fichiers"),
                text::size(snapshot.total_size),
                text::reason(snapshot.reason),
            );
            if index == 0 {
                line.push_str(" · la plus récente");
            }
            if snapshot.pinned {
                line.push_str(" · épinglée");
            }
            if let Some(label) = &snapshot.label {
                line.push_str(&format!(" · « {label} »"));
            }
            println!("{line}");
        }
        Ok(ExitCode::SUCCESS)
    }

    async fn watch(&self) -> CliResult {
        let (link, client) = self.connected().await?;
        let engine = Engine::new(Arc::clone(&self.state), client);
        let manifest = Arc::new(self.manifest().await);
        let names: Arc<Mutex<HashMap<u32, String>>> = Arc::default();
        let scan_names = Arc::clone(&names);
        let (host, steam, state) = (self.host.clone(), self.steam.clone(), Arc::clone(&self.state));
        let access = registry::scan_access(&self.state);
        let scan: watch::Scan = Arc::new(move || {
            let games = scan_with(&host, &state, &steam, manifest.as_ref().as_ref(), access.clone());
            let mut names = scan_names.lock().unwrap_or_else(PoisonError::into_inner);
            for game in &games {
                if let Some(appid) = game.steam_appid {
                    names.insert(appid, game.name.clone());
                }
            }
            games
        });
        println!(
            "SaveSync veille sur vos parties (serveur « {} »). Chaque jeu est sauvegardé 10 s après sa fermeture, \
             tous les jeux sont vérifiés toutes les 30 min, et les versions plus récentes de vos autres appareils \
             sont récupérées quand le jeu est fermé. Ctrl+C pour arrêter.",
            link.server_name
        );
        let name_of = |appid: u32| {
            names
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(&appid)
                .cloned()
                .unwrap_or_else(|| format!("jeu {appid}"))
        };
        let mut last_waiting = 0;
        let on_event = |event: WatchEvent| match event {
            WatchEvent::GameStarted(appid) => println!("Partie en cours : {}.", name_of(appid)),
            WatchEvent::GameStopped(appid) => {
                println!("Partie terminée : {}. Sauvegarde dans 10 s.", name_of(appid))
            }
            WatchEvent::Backup { name, result, .. } => match result {
                Ok(BackupOutcome::UpToDate | BackupOutcome::Skipped(_)) => {}
                Ok(outcome) => println!("{}", text::outcome(&name, &outcome)),
                Err(error) => println!("{name} : échec, {error}"),
            },
            WatchEvent::Flushed(report) => {
                for (_, name, sent) in &report.sent {
                    println!("{}", text::sent(name, sent));
                }
                for (_, name, error) in &report.failed {
                    println!("{name} : échec, {error}");
                }
                for (_, name, error) in &report.refused {
                    println!("{name} : refusée par le serveur ({error}), nouvel essai plus tard.");
                }
                if report.remaining != last_waiting && report.remaining > 0 && report.waiting.is_some() {
                    println!(
                        "Serveur injoignable : {} en attente.",
                        text::plural(report.remaining, "sauvegarde", "sauvegardes")
                    );
                }
                last_waiting = report.remaining;
            }
            WatchEvent::Retrieving { name, .. } => println!("{name} : récupération de la version la plus récente…"),
            WatchEvent::Checked(report) => {
                for (_, name, result) in &report.outcomes {
                    match result {
                        Ok(outcome) => {
                            if let Some(line) = text::sync_outcome(name, outcome, false) {
                                println!("{line}");
                            }
                        }
                        Err(error) => println!("{name} : récupération impossible, {error}"),
                    }
                }
            }
            WatchEvent::Live(_) => {}
            WatchEvent::Suggested { game, name } => {
                println!("{name} : dossier possible trouvé. Pour le vérifier : savesync folder {game}")
            }
            WatchEvent::ProbeFailed(error) => println!("Surveillance des parties impossible : {error}"),
            WatchEvent::ScanFailed(error) => println!("Recherche des jeux impossible : {error}"),
        };
        let stop = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        let (host, steam) = (self.host.clone(), self.steam.clone());
        let fingerprint: watch::Fingerprint =
            Arc::new(move || install_fingerprint(&host, Some(&steam).filter(|s| !s.is_empty()).map(Vec::as_slice)));
        let setup = Watch {
            probe: watch::system_probe(),
            scan,
            config: WatchConfig::default(),
            sync: Some(SyncSetup {
                host: self.host.clone(),
                probe: watch::system_probe,
                fingerprint,
                live: Some(LiveConfig::default()),
            }),
        };
        watch::run(&engine, setup, on_event, stop).await;
        println!("Arrêt de la surveillance.");
        Ok(ExitCode::SUCCESS)
    }

    async fn sync(&self, query: Option<String>) -> CliResult {
        let (_, client) = self.connected().await?;
        let engine = Engine::new(Arc::clone(&self.state), client);
        let server = engine.client().games().await?.games;
        let syncer = Syncer::new(&engine, self.host.clone(), watch::system_probe());
        let (games, _) = self.scan().await?;
        let selected: Vec<&DetectedGame> = match &query {
            Some(query) => vec![pick_game(&games, query)?],
            None => games
                .iter()
                .filter(|g| g.installed && (!g.files.is_empty() || server_game(&server, g).is_some()))
                .collect(),
        };
        let mut problems = 0;
        let mut quiet = 0;
        for game in selected {
            match syncer
                .sync_game(game, server_game(&server, game), SyncMode::Manual)
                .await
            {
                Ok(outcome) => {
                    if matches!(outcome, SyncOutcome::Blocked(_)) {
                        problems += 1;
                    }
                    match text::sync_outcome(&game.name, &outcome, query.is_some()) {
                        Some(line) => println!("{line}"),
                        None => quiet += 1,
                    }
                }
                Err(error) => {
                    problems += 1;
                    println!("{} : échec, {error}", game.name);
                }
            }
        }
        if quiet > 0 && query.is_none() {
            println!("{} déjà à jour.", text::plural(quiet, "autre jeu", "autres jeux"));
        }
        Ok(if problems == 0 {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        })
    }

    async fn run_game(&self, game: Option<String>, command: Vec<OsString>) -> i32 {
        let link = self.state.server_link().ok().flatten();
        let tokens = self.tokens.clone();
        let connect: launch::Connect = Box::new(move || {
            let link = link.ok_or("cet appareil n'est relié à aucun serveur")?;
            let token = tokens
                .load(&link.device_id)
                .map_err(|e| e.to_string())?
                .ok_or("l'accès de cet appareil au serveur est introuvable")?;
            ServerClient::new(link.url, link.fingerprint)
                .map(|client| client.with_token(token))
                .map_err(|e| e.to_string())
        });
        let (host, steam, state) = (self.host.clone(), self.steam.clone(), Arc::clone(&self.state));
        let access = registry::scan_access(&self.state);
        let launcher = Launcher {
            host: self.host.clone(),
            state: Arc::clone(&self.state),
            connect,
            // Lu dans le temps imparti : un gros manifeste ne doit pas retarder le jeu au-delà.
            scan: Arc::new(move || {
                let manifest = ManifestCache::new(host.cache_dir()).load().ok().flatten();
                scan_with(&host, &state, &steam, manifest.as_ref(), access.clone())
            }),
            limits: launch::Limits::default(),
        };
        launch::run(launcher, LaunchRequest { game, command }).await
    }

    async fn restore(&self, query: Option<String>, version: Option<u64>, flags: RestoreFlags) -> CliResult {
        let (link, client) = self.connected().await?;
        let engine = Engine::new(Arc::clone(&self.state), client);
        let restorer = Restorer::new(&engine, self.host.clone(), watch::system_probe());
        let (games, _) = self.scan().await?;
        match query {
            Some(query) => self.restore_one(&restorer, &games, &query, version, flags).await,
            None => restore_everything(&restorer, &link, &games, flags).await,
        }
    }

    async fn restore_one(
        &self,
        restorer: &Restorer<'_>,
        games: &[DetectedGame],
        query: &str,
        version: Option<u64>,
        flags: RestoreFlags,
    ) -> CliResult {
        let game = match pick_game(games, query) {
            Ok(game) => game,
            Err(local) => {
                let list = restorer_client_games(restorer).await;
                let wanted = query.trim().to_lowercase();
                if let Some(server) = list.iter().find(|(key, name)| {
                    name.to_lowercase() == wanted || query.parse::<GameKey>().is_ok_and(|k| &k == key)
                }) {
                    println!(
                        "« {} » a des sauvegardes sur le serveur, mais ce jeu n'est pas installé sur cet appareil. \
                         Installez-le, lancez-le une fois, puis relancez la restauration.",
                        server.1
                    );
                    return Ok(ExitCode::FAILURE);
                }
                return Err(local);
            }
        };
        let choice = version.map_or(VersionChoice::Latest, VersionChoice::Seq);
        let options = RestoreOptions {
            steam_cloud: flags.steam_cloud,
            ..RestoreOptions::default()
        };
        let plan = match restorer.plan_restore(game, choice, options).await {
            Ok(plan) => plan,
            Err(RestoreError::NotOnServer) => {
                println!("Le serveur n'a encore aucune version de « {} ».", game.name);
                return Ok(ExitCode::FAILURE);
            }
            Err(error) => return Err(error.into()),
        };
        print_plan(&plan, flags.dry_run);
        if !plan.is_ready() {
            println!();
            println!("Restauration impossible pour l'instant :");
            for blocker in &plan.blockers {
                println!("  • {}", text::sentence(&blocker.to_string()));
            }
            if plan.blockers.contains(&Blocker::SteamCloud) {
                println!(
                    "Pour restaurer quand même : savesync restore {} --steam-cloud",
                    plan.game
                );
            }
            return Ok(ExitCode::FAILURE);
        }
        if !plan.has_changes() {
            println!("Les fichiers de cet appareil sont déjà ceux de cette version : rien à restaurer.");
            return Ok(ExitCode::SUCCESS);
        }
        if flags.dry_run {
            println!("Simulation : aucun fichier n'a été modifié.");
            return Ok(ExitCode::SUCCESS);
        }
        if !flags.yes && !confirm("Restaurer cette version ?") {
            println!("Restauration annulée : rien n'a changé.");
            return Ok(ExitCode::FAILURE);
        }
        let report = restorer.apply(&plan).await?;
        if let Some(saved) = &report.saved_first {
            println!(
                "Les fichiers d'avant sont gardés sur le serveur : version n° {} « avant restauration ».",
                saved.seq
            );
        }
        println!(
            "Restauré ✓ : « {} », version n° {} ({}).",
            report.game_name,
            report.version.seq,
            text::file_counts(report.added, report.replaced, 0)
        );
        println!("Pour annuler : savesync undo {}", report.game);
        Ok(ExitCode::SUCCESS)
    }

    async fn undo(&self, query: &str) -> CliResult {
        let copies = restore::safety_copies(&self.state);
        let wanted = query.trim().to_lowercase();
        let key = match query.parse::<GameKey>() {
            Ok(key) => key,
            Err(_) => {
                let mut keys: Vec<(GameKey, String)> = copies
                    .iter()
                    .filter(|c| c.game_name.to_lowercase() == wanted)
                    .map(|c| (c.game.clone(), c.game_name.clone()))
                    .collect();
                if keys.is_empty() {
                    keys = copies
                        .iter()
                        .filter(|c| c.game_name.to_lowercase().contains(&wanted))
                        .map(|c| (c.game.clone(), c.game_name.clone()))
                        .collect();
                }
                keys.sort();
                keys.dedup();
                match keys.as_slice() {
                    [(key, _)] => key.clone(),
                    [] => {
                        println!("Aucune restauration de « {query} » à annuler sur cet appareil.");
                        return Ok(ExitCode::FAILURE);
                    }
                    several => {
                        return Err(Fail(format!(
                            "plusieurs jeux correspondent à « {query} » : {}. Précisez le nom.",
                            several
                                .iter()
                                .map(|(key, name)| format!("{name} ({key})"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        )));
                    }
                }
            }
        };
        let mut probe = watch::system_probe();
        let report = match restore::undo_last_restore(&self.state, &key, probe.as_mut()).await {
            Ok(report) => report,
            Err(RestoreError::NothingToUndo) => {
                println!("Aucune restauration de « {query} » à annuler sur cet appareil.");
                return Ok(ExitCode::FAILURE);
            }
            Err(error) => return Err(error.into()),
        };
        let what = match report.from.cause {
            SafetyCause::Restore { version_seq, .. } => {
                format!("l'état d'avant la restauration de la version n° {version_seq}")
            }
            SafetyCause::SetAside { version_seq, .. } => {
                format!("les fichiers trouvés avant la mise en place de la version n° {version_seq}")
            }
            SafetyCause::Undo => "l'état d'avant la dernière annulation".to_owned(),
        };
        if report.restored_files == 0 && report.removed_files == 0 {
            println!("« {} » : {what} est déjà en place, rien à changer.", report.game_name);
            return Ok(ExitCode::SUCCESS);
        }
        let mut done = Vec::new();
        if report.restored_files > 0 {
            done.push(text::agreed(report.restored_files, "fichier", "fichiers", "remis"));
        }
        if report.removed_files > 0 {
            done.push(text::agreed(report.removed_files, "fichier", "fichiers", "retiré"));
        }
        println!(
            "Annulé ✓ : « {} » retrouve {what} ({}, copie de sécurité {}).",
            report.game_name,
            done.join(", "),
            text::ago(report.from.created_at_ms)
        );
        println!(
            "L'état d'avant cette annulation est gardé lui aussi : « savesync undo {} » l'annule à son tour.",
            report.game
        );
        Ok(ExitCode::SUCCESS)
    }

    fn remove_launch_options(&self) -> CliResult {
        let log = launch::Log::named(self.state.dir(), "launch-options.log");
        let roots = launch_options::steam_roots(&self.host, self.steam.first().cloned());
        let context = launch_options::Context {
            state: &self.state,
            home: self.host.home(),
            launcher: launch_options::launcher_path(&self.host),
            steam_open: &launch_options::steam_running,
            log: &log,
        };
        match launch_options::remove_everywhere(&context, &self.host, &roots, Removal::SwitchedOff)? {
            Ok(count) => {
                println!("Option de lancement retirée de {count} jeu(x). Vos options d'origine sont remises.");
                Ok(ExitCode::SUCCESS)
            }
            Err(RemoveError::SteamOpen) => Err(Fail(
                "Steam est ouvert : quittez-le, puis relancez la commande. Rien n'a été modifié.".into(),
            )),
            Err(RemoveError::Busy) => Err(Fail(
                "SaveSync modifie déjà vos options de lancement : réessayez dans un instant.".into(),
            )),
            Err(RemoveError::Partial { removed, failed }) => Err(Fail(format!(
                "Option de lancement retirée de {removed} jeu(x), mais encore présente ailleurs ({failed} échec(s)). \
                 Vos jeux démarrent normalement. Détail : {}",
                log.path().display()
            ))),
        }
    }

    async fn unlink(&self) -> CliResult {
        let Some(link) = self.state.server_link()? else {
            println!("Cet appareil n'est relié à aucun serveur.");
            return Ok(ExitCode::SUCCESS);
        };
        self.tokens.delete(&link.device_id)?;
        self.state.forget_server()?;
        println!("Cet appareil n'est plus relié à « {} ».", link.server_name);
        println!(
            "Rien n'a été supprimé sur le serveur : vos versions y restent. L'appareil reste affiché dans l'interface \
             web du serveur, où vous pouvez le retirer."
        );
        let queued = self.state.queue_len()?;
        if queued > 0 {
            println!(
                "{} sur cet appareil partira vers le prochain serveur relié.",
                text::plural(queued, "sauvegarde en attente", "sauvegardes en attente")
            );
        }
        println!("Pour relier un serveur : savesync link");
        Ok(ExitCode::SUCCESS)
    }

    async fn manifest(&self) -> Option<Manifest> {
        let cache = ManifestCache::new(self.host.cache_dir());
        let fresh = std::fs::metadata(cache.path())
            .and_then(|m| m.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age < MANIFEST_MAX_AGE)
            && cache.is_current();
        let handle = tokio::runtime::Handle::current();
        let loaded = tokio::task::spawn_blocking(move || {
            if !fresh {
                eprintln!("Mise à jour de la liste des emplacements de sauvegarde…");
                let updated = HttpManifestFetcher::new(handle)
                    .and_then(|fetcher| cache.update(&fetcher, MANIFEST_URL).map_err(|e| e.to_string()));
                if let Err(error) = updated {
                    eprintln!("Liste non mise à jour ({error}) : la version déjà gardée sur cet appareil sert.");
                }
            }
            cache.load()
        })
        .await;
        match loaded {
            Ok(Ok(manifest)) => manifest,
            Ok(Err(error)) => {
                eprintln!("Liste des emplacements de sauvegarde illisible : {error}");
                None
            }
            Err(_) => None,
        }
    }

    async fn diagnose(&self, game: Option<String>) -> CliResult {
        let (server_version, server_games) = match self.linked() {
            Ok((_, client)) => (
                client.info().await.ok().map(|info| info.server_version),
                client.games().await.map(|list| list.games).unwrap_or_default(),
            ),
            Err(_) => (None, Vec::new()),
        };
        let game = match game {
            Some(query) => {
                let (games, _) = self.scan().await?;
                Some(pick_game(&games, &query)?.key.clone())
            }
            None => None,
        };
        let context = diagnose::Context {
            app_version: env!("CARGO_PKG_VERSION").into(),
            server_version,
            server_games,
            game,
        };
        let manifest = self.manifest().await;
        let (host, steam, state) = (self.host.clone(), self.steam.clone(), Arc::clone(&self.state));
        let access = registry::scan_access(&self.state);
        let text = tokio::task::spawn_blocking(move || {
            let mut options = ScanOptions::new(host);
            options.manifest = manifest.as_ref();
            options.custom_games = custom::list(&state).unwrap_or_default();
            options.registry = access;
            if !steam.is_empty() {
                options.steam_roots = Some(steam);
            }
            diagnose::diagnose(options, &state, &context)
        })
        .await?;
        print!("{text}");
        Ok(ExitCode::SUCCESS)
    }

    async fn scan(&self) -> Result<(Vec<DetectedGame>, bool), Fail> {
        let manifest = self.manifest().await;
        let used = manifest.is_some();
        let (host, steam, state) = (self.host.clone(), self.steam.clone(), Arc::clone(&self.state));
        let access = registry::scan_access(&self.state);
        let games =
            tokio::task::spawn_blocking(move || scan_with(&host, &state, &steam, manifest.as_ref(), access)).await?;
        Ok((games, used))
    }
}

async fn restorer_client_games(restorer: &Restorer<'_>) -> Vec<(GameKey, String)> {
    match restorer.client().games().await {
        Ok(list) => list.games.into_iter().map(|g| (g.key, g.name)).collect(),
        Err(_) => Vec::new(),
    }
}

async fn restore_everything(
    restorer: &Restorer<'_>,
    link: &ServerLink,
    games: &[DetectedGame],
    flags: RestoreFlags,
) -> CliResult {
    let overview = restorer.new_device_overview(games).await?;
    if overview.games.is_empty() {
        println!("Le serveur « {} » n'a encore aucune sauvegarde.", link.server_name);
        return Ok(ExitCode::SUCCESS);
    }
    println!("{}", text::overview_headline(&link.server_name, &overview));
    print_overview(&overview);
    let count = overview.restorable();
    if count == 0 {
        println!();
        println!("Rien à restaurer maintenant.");
        return Ok(ExitCode::SUCCESS);
    }
    println!();
    if flags.dry_run {
        println!("Simulation : aucun fichier n'a été modifié.");
        return Ok(ExitCode::SUCCESS);
    }
    let question = format!("Tout restaurer ({}) ?", text::plural(count, "jeu", "jeux"));
    if !flags.yes && !confirm(&question) {
        println!("Restauration annulée : rien n'a changé.");
        return Ok(ExitCode::FAILURE);
    }
    let report = restorer
        .restore_all(&overview, |entry, result| match result {
            Ok(done) => println!(
                "{} : restauré ✓ (version n° {}, {}).",
                entry.name,
                done.version.seq,
                text::file_counts(done.added, done.replaced, 0)
            ),
            Err(error) => println!("{} : échec, {error}", entry.name),
        })
        .await;
    println!();
    println!("{}.", text::agreed(report.restored.len(), "jeu", "jeux", "restauré"));
    if !report.failed.is_empty() {
        println!(
            "{} : relancez « savesync restore --all » une fois le problème réglé.",
            text::plural(report.failed.len(), "échec", "échecs")
        );
        return Ok(ExitCode::FAILURE);
    }
    Ok(ExitCode::SUCCESS)
}

fn print_plan(plan: &RestorePlan, all_files: bool) {
    let version = &plan.version;
    let mut line = format!(
        "« {} » : version n° {}, {}",
        plan.game_name,
        version.seq,
        text::ago(version.created_at_ms)
    );
    if let Some(device) = &version.device_name {
        line.push_str(&format!(" ({device})"));
    }
    if plan.is_latest() {
        line.push_str(", la plus récente");
    } else if version.reason != savesync_core::SnapshotReason::Auto {
        line.push_str(&format!(", {}", text::reason(version.reason)));
    }
    println!("{line}");
    let (added, replaced, same) = (
        plan.count(FileAction::Add),
        plan.count(FileAction::Replace),
        plan.count(FileAction::Same),
    );
    println!("  {}.", text::file_counts(added, replaced, same));
    let changed: Vec<_> = plan
        .files
        .iter()
        .filter(|f| f.action != FileAction::Same)
        .filter_map(|f| {
            let shown = registry::describe(&f.entry.path).unwrap_or(f.target.as_ref()?.display().to_string());
            Some((f.action, shown))
        })
        .collect();
    let shown = if all_files { changed.len() } else { 10 };
    for (action, path) in changed.iter().take(shown) {
        let mark = if *action == FileAction::Add { "+" } else { "~" };
        println!("    {mark} {path}");
    }
    if changed.len() > shown {
        println!(
            "    … et {} (--dry-run les liste tous)",
            text::plural(changed.len() - shown, "autre", "autres")
        );
    }
    if !plan.ignored.is_empty() {
        println!(
            "  Non restauré sur cet appareil (hors des emplacements connus de ce jeu ici, ou format plus récent) :"
        );
        for path in &plan.ignored {
            println!("    - {}", registry::describe(path).unwrap_or_else(|| path.to_string()));
        }
    }
    if !plan.kept.is_empty() {
        println!(
            "  {} de cet appareil, absent{} de cette version, reste{} en place.",
            text::plural(plan.kept.len(), "fichier", "fichiers"),
            if plan.kept.len() > 1 { "s" } else { "" },
            if plan.kept.len() > 1 { "nt" } else { "" }
        );
    }
    if plan.saves_local_first() {
        println!(
            "  Les sauvegardes actuelles de cet appareil ne sont pas encore sur le serveur : elles y seront d'abord \
             envoyées, comme une version « avant restauration »."
        );
    } else if plan.local_saves == LocalSaves::OnServer && replaced > 0 {
        println!("  Les sauvegardes actuelles de cet appareil sont déjà sur le serveur.");
    }
    if !plan.is_latest()
        && let Some(head) = &plan.server_head
    {
        println!("  La version actuelle (n° {}) reste gardée sur le serveur.", head.seq);
    }
    if replaced > 0 {
        println!(
            "  Les fichiers remplacés sont aussi copiés sur cet appareil pendant 30 jours : « savesync undo {} » les \
             remet en place.",
            plan.game
        );
    }
}

fn print_overview(overview: &NewDeviceOverview) {
    let section = |title: &str, wanted: &dyn Fn(&OverviewStatus) -> bool| {
        let games: Vec<_> = overview.games.iter().filter(|g| wanted(&g.status)).collect();
        if games.is_empty() {
            return;
        }
        println!();
        println!("{title} :");
        for game in games {
            let mut notes = vec![format!(
                "version n° {}, {}",
                game.version.seq,
                text::ago(game.version.created_at_ms)
            )];
            match &game.status {
                OverviewStatus::LocalDiffers => {
                    notes.push("les sauvegardes actuelles de cet appareil seront d'abord envoyées au serveur".into())
                }
                OverviewStatus::Ready => {
                    if let Some(plan) = &game.plan {
                        notes.push(text::file_counts(
                            plan.count(FileAction::Add),
                            plan.count(FileAction::Replace),
                            0,
                        ));
                    }
                }
                OverviewStatus::Waiting(blocker @ Blocker::PrefixNeeded) => notes.push(blocker.to_string()),
                OverviewStatus::Blocked(blockers) => {
                    notes.extend(blockers.iter().map(Blocker::to_string));
                }
                OverviewStatus::Unavailable(error) => notes.push(error.clone()),
                _ => {}
            }
            println!("  {:<32} {}", game.name, notes.join(" · "));
        }
    };
    section("Restaurables maintenant", &OverviewStatus::is_restorable);
    section(
        "Pas encore installés ici (relancez « savesync restore --all » après leur installation)",
        &|s| matches!(s, OverviewStatus::Waiting(Blocker::NotInstalled)),
    );
    section(
        "Mis en place au premier lancement du jeu",
        &|s| matches!(s, OverviewStatus::Waiting(blocker) if *blocker != Blocker::NotInstalled),
    );
    section("Suivis par Steam Cloud (exclus)", &|s| {
        matches!(s, OverviewStatus::SteamCloud)
    });
    section("Déjà à jour", &|s| matches!(s, OverviewStatus::UpToDate));
    section("Impossible pour l'instant", &|s| {
        matches!(s, OverviewStatus::Blocked(_) | OverviewStatus::Unavailable(_))
    });
}

fn confirm(question: &str) -> bool {
    print!("{question} [o/N] ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    match std::io::stdin().read_line(&mut line) {
        Ok(0) | Err(_) => {
            println!();
            println!("Aucune réponse : ajoutez --yes pour confirmer sans question.");
            false
        }
        Ok(_) => matches!(line.trim().to_lowercase().as_str(), "o" | "oui" | "y" | "yes"),
    }
}

/// Une option de lancement mal recopiée ne doit pas empêcher le jeu de démarrer.
fn launch_anyway(raw: &[OsString]) -> Option<Vec<OsString>> {
    if raw.first()? != "run" {
        return None;
    }
    let split = raw.iter().position(|arg| arg == "--")?;
    let command = raw[split + 1..].to_vec();
    (!command.is_empty()).then_some(command)
}

fn server_game<'a>(
    server: &'a [savesync_core::api::GameSummary],
    game: &DetectedGame,
) -> Option<&'a savesync_core::api::GameSummary> {
    server
        .iter()
        .find(|s| s.key == game.key || s.aliases.contains(&game.key) || game.aliases.contains(&s.key))
}

fn scan_with(
    host: &Host,
    state: &LocalState,
    steam: &[PathBuf],
    manifest: Option<&Manifest>,
    registry: Option<RegistryAccess>,
) -> Vec<DetectedGame> {
    let mut options = ScanOptions::new(host.clone());
    options.manifest = manifest;
    options.custom_games = custom::list(state).unwrap_or_default();
    options.registry = registry;
    if !steam.is_empty() {
        options.steam_roots = Some(steam.to_vec());
    }
    scan_remembering(options, state).games
}

fn pick_game<'a>(games: &'a [DetectedGame], query: &str) -> Result<&'a DetectedGame, Fail> {
    if let Ok(key) = query.parse::<GameKey>()
        && let Some(game) = games.iter().find(|g| g.key == key)
    {
        return Ok(game);
    }
    let wanted = query.trim().to_lowercase();
    if let Some(game) = games.iter().find(|g| g.name.to_lowercase() == wanted) {
        return Ok(game);
    }
    let matching: Vec<&DetectedGame> = games
        .iter()
        .filter(|g| g.name.to_lowercase().contains(&wanted))
        .collect();
    match matching.as_slice() {
        [single] => Ok(single),
        [] => Err(Fail(format!(
            "aucun jeu détecté ne correspond à « {query} ». « savesync status » liste les jeux."
        ))),
        several => Err(Fail(format!(
            "plusieurs jeux correspondent à « {query} » : {}. Précisez le nom.",
            several
                .iter()
                .map(|g| format!("{} ({})", g.name, g.key))
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    fn parse(line: &str) -> Result<Args, String> {
        parse_args(line.split_whitespace().map(OsString::from))
    }

    #[test]
    fn commands() {
        assert!(matches!(parse("find").unwrap().command, Command::Find));
        assert!(matches!(
            parse("link 192.168.1.20 --name Deck").unwrap().command,
            Command::Link { address: Some(a), name: Some(n) } if a == "192.168.1.20" && n == "Deck"
        ));
        assert!(matches!(
            parse("link").unwrap().command,
            Command::Link { address: None, .. }
        ));
        assert!(matches!(
            parse("backup --all").unwrap().command,
            Command::Backup { game: None }
        ));
        assert!(matches!(
            parse("backup celeste").unwrap().command,
            Command::Backup { game: Some(g) } if g == "celeste"
        ));
        let args = parse("watch --steam /opt/steam").unwrap();
        assert!(matches!(args.command, Command::Watch));
        assert_eq!(args.steam, [PathBuf::from("/opt/steam")]);
        assert!(parse("backup").is_err());
        assert!(parse("backup --all celeste").is_err());
        assert!(parse("versions").is_err());
        assert!(parse("versions hades celeste").is_err());
        assert!(parse("push").is_err());
        assert!(parse("status --vite").is_err());
        assert!(matches!(
            parse("restore celeste --version 3 --dry-run").unwrap().command,
            Command::Restore { game: Some(g), version: Some(3), flags }
                if g == "celeste" && flags.dry_run && !flags.yes && !flags.steam_cloud
        ));
        assert!(matches!(
            parse("restore --all --yes").unwrap().command,
            Command::Restore { game: None, version: None, flags } if flags.yes
        ));
        assert!(matches!(
            parse("restore portal --steam-cloud -y").unwrap().command,
            Command::Restore { flags, .. } if flags.steam_cloud && flags.yes
        ));
        assert!(parse("restore").is_err());
        assert!(matches!(
            parse("folder hades /saves/hades --yes").unwrap().command,
            Command::Folder { game, folder: Some(f), remove: None, yes: true }
                if game == "hades" && f == Path::new("/saves/hades")
        ));
        assert!(matches!(
            parse("folder hades --remove /saves/hades").unwrap().command,
            Command::Folder {
                folder: None,
                remove: Some(_),
                yes: false,
                ..
            }
        ));
        assert!(parse("folder").is_err());
        assert!(parse("folder hades /a /b").is_err());
        assert!(parse("folder hades --dry-run").is_err());
        assert!(parse("backup hades --remove /a").is_err());
        assert!(parse("restore --all --version 2").is_err());
        assert!(parse("restore celeste --version deux").is_err());
        assert!(parse("restore --all celeste").is_err());
        assert!(matches!(
            parse("undo celeste").unwrap().command,
            Command::Undo { game } if game == "celeste"
        ));
        assert!(parse("undo").is_err());
        assert!(matches!(parse("unlink").unwrap().command, Command::Unlink));
        assert!(parse("unlink maintenant").is_err());
        assert!(matches!(
            parse("add /jeux/saves --name Indé").unwrap().command,
            Command::Add { folder, name: Some(n) } if folder == Path::new("/jeux/saves") && n == "Indé"
        ));
        assert!(matches!(
            parse("add saves").unwrap().command,
            Command::Add { name: None, .. }
        ));
        assert!(parse("add").is_err());
        assert!(parse("add a b").is_err());
        assert!(matches!(
            parse("remove indé").unwrap().command,
            Command::Remove { game } if game == "indé"
        ));
        assert!(parse("backup --all --yes").is_err(), "option réservée à restore");
        assert!(matches!(
            parse("sync --all").unwrap().command,
            Command::Sync { game: None }
        ));
        assert!(matches!(
            parse("sync hades").unwrap().command,
            Command::Sync { game: Some(g) } if g == "hades"
        ));
        assert!(parse("sync").is_err());
        let run = parse("run -- /jeux/hades --fenetre -- x").unwrap();
        assert!(matches!(
            run.command,
            Command::Run { game: None, command } if command == ["/jeux/hades", "--fenetre", "--", "x"]
        ));
        assert!(matches!(
            parse("run celeste -- celeste.sh").unwrap().command,
            Command::Run { game: Some(g), .. } if g == "celeste"
        ));
        assert!(parse("run").is_err(), "commande du jeu obligatoire");
        assert!(parse("run --").is_err());
        assert!(parse("backup --all -- x").is_err());
        let typed = |line: &str| line.split_whitespace().map(OsString::from).collect::<Vec<_>>();
        assert!(parse("run Hades II -- /jeux/hades --fenetre").is_err());
        assert_eq!(
            launch_anyway(&typed("run Hades II -- /jeux/hades --fenetre")),
            Some(typed("/jeux/hades --fenetre")),
            "le jeu démarre quand même"
        );
        assert_eq!(launch_anyway(&typed("run --")), None);
        assert_eq!(launch_anyway(&typed("backup -- x")), None);
        assert_eq!(parse("--help").err(), Some(String::new()));
        assert_eq!(parse("").err(), Some(String::new()));
    }
}
