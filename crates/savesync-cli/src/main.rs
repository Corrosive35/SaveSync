#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use savesync_agent::client::manifest::HttpManifestFetcher;
use savesync_agent::client::{
    ClientError, DISCOVERY_TIMEOUT, DeviceIdentity, PairingOutcome, Probe, ServerAddress, ServerClient, discover, probe,
};
use savesync_agent::detect::{
    DetectedGame, Host, MANIFEST_ATTRIBUTION, MANIFEST_URL, Manifest, ManifestCache, ScanOptions, scan,
};
use savesync_agent::engine::watch::{self, WatchConfig, WatchEvent};
use savesync_agent::engine::{BackupOutcome, Engine, SkipReason};
use savesync_agent::state::{LocalState, ServerLink, TokenLocation, TokenStore, default_data_dir};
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
  savesync watch                       Sauvegarde chaque jeu à sa fermeture (Ctrl+C pour arrêter)

Options :
  --steam <dossier>                    Dossier de Steam, s'il n'est pas trouvé tout seul

L'adresse peut être un nom (tower, tower.local), une adresse IP (192.168.1.20, 192.168.1.20:7420) ou une URL.";

const MANIFEST_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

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
}

struct Args {
    command: Command,
    steam: Vec<PathBuf>,
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<Args, String> {
    let mut steam = Vec::new();
    let mut positional = Vec::new();
    let mut name = None;
    let mut all = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--steam" => steam.push(PathBuf::from(args.next().ok_or("--steam : dossier attendu")?)),
            "--name" => name = Some(args.next().ok_or("--name : nom attendu")?),
            "--all" => all = true,
            "-h" | "--help" | "help" => return Err(String::new()),
            other if other.starts_with("--") => return Err(format!("option inconnue : {other}")),
            _ => positional.push(arg),
        }
    }
    let mut positional = positional.into_iter();
    let verb = positional.next().ok_or_else(String::new)?;
    let rest: Vec<String> = positional.collect();
    let one = |rest: &[String], what: &str| -> Result<String, String> {
        match rest {
            [single] => Ok(single.clone()),
            [] => Err(format!("{verb} : {what} attendu")),
            _ => Err(format!(
                "{verb} : un seul {what} (entre guillemets s'il contient des espaces)"
            )),
        }
    };
    let command = match verb.as_str() {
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
        "find" | "link" | "status" | "backup" | "watch" => return Err(format!("{verb} : arguments en trop")),
        other => return Err(format!("commande inconnue : {other}")),
    };
    Ok(Args { command, steam })
}

#[tokio::main]
async fn main() -> ExitCode {
    let args = match parse_args(std::env::args().skip(1)) {
        Ok(args) => args,
        Err(error) => {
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
    let result = match App::open(args.steam) {
        Ok(app) => match args.command {
            Command::Find => app.find().await,
            Command::Link { address, name } => app.link(address, name).await,
            Command::Status => app.status().await,
            Command::Backup { game } => app.backup(game).await,
            Command::Versions { game } => app.versions(&game).await,
            Command::Watch => app.watch().await,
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
        let (games, manifest_used) = self.scan().await?;
        let with_saves = games.iter().filter(|g| !g.files.is_empty()).count();
        println!();
        println!(
            "{}, dont {with_saves} avec des sauvegardes :",
            text::agreed(games.len(), "jeu", "jeux", "détecté")
        );
        for game in &games {
            let mut notes = Vec::new();
            let on_server = server_games.iter().find(|g| g.key == game.key);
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
            if game.needs_confirmation() && !game.key_collision {
                notes.push("emplacement à confirmer".into());
            }
            println!("  {:<36} {}", game.name, notes.join(" · "));
        }
        if manifest_used {
            println!();
            println!("{MANIFEST_ATTRIBUTION}");
        }
        Ok(ExitCode::SUCCESS)
    }

    async fn backup(&self, query: Option<String>) -> CliResult {
        let (_, client) = self.linked()?;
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
        if waiting == 0 {
            let report = engine.flush_queue().await?;
            for (_, name, sent) in &report.sent {
                println!("{}", text::sent(name, sent));
            }
            waiting = report.remaining;
        }
        println!();
        if waiting > 0 {
            println!(
                "Serveur injoignable : {} dès son retour.",
                text::plural(waiting, "sauvegarde partira", "sauvegardes partiront")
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
        let (link, client) = self.linked()?;
        let engine = Engine::new(Arc::clone(&self.state), client);
        let manifest = Arc::new(self.manifest().await);
        let names: Arc<Mutex<HashMap<u32, String>>> = Arc::default();
        let scan_names = Arc::clone(&names);
        let (host, steam) = (self.host.clone(), self.steam.clone());
        let scan: watch::Scan = Arc::new(move || {
            let games = scan_with(&host, &steam, manifest.as_ref().as_ref());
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
             et tous les jeux sont vérifiés toutes les 30 min. Ctrl+C pour arrêter.",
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
                if report.remaining != last_waiting && report.remaining > 0 {
                    println!(
                        "Serveur injoignable : {} en attente.",
                        text::plural(report.remaining, "sauvegarde", "sauvegardes")
                    );
                }
                last_waiting = report.remaining;
            }
            WatchEvent::ProbeFailed(error) => println!("Surveillance des parties impossible : {error}"),
            WatchEvent::ScanFailed(error) => println!("Recherche des jeux impossible : {error}"),
        };
        let stop = async {
            let _ = tokio::signal::ctrl_c().await;
        };
        watch::run(
            &engine,
            watch::system_probe(),
            scan,
            WatchConfig::default(),
            on_event,
            stop,
        )
        .await;
        println!("Arrêt de la surveillance.");
        Ok(ExitCode::SUCCESS)
    }

    async fn manifest(&self) -> Option<Manifest> {
        let cache = ManifestCache::new(self.host.cache_dir());
        let fresh = std::fs::metadata(cache.path())
            .and_then(|m| m.modified())
            .ok()
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|age| age < MANIFEST_MAX_AGE);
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

    async fn scan(&self) -> Result<(Vec<DetectedGame>, bool), Fail> {
        let manifest = self.manifest().await;
        let used = manifest.is_some();
        let (host, steam) = (self.host.clone(), self.steam.clone());
        let games = tokio::task::spawn_blocking(move || scan_with(&host, &steam, manifest.as_ref())).await?;
        Ok((games, used))
    }
}

fn scan_with(host: &Host, steam: &[PathBuf], manifest: Option<&Manifest>) -> Vec<DetectedGame> {
    let mut options = ScanOptions::new(host.clone());
    options.manifest = manifest;
    if !steam.is_empty() {
        options.steam_roots = Some(steam.to_vec());
    }
    scan(&options).games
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
    use super::*;

    fn parse(line: &str) -> Result<Args, String> {
        parse_args(line.split_whitespace().map(str::to_owned))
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
        assert_eq!(parse("--help").err(), Some(String::new()));
        assert_eq!(parse("").err(), Some(String::new()));
    }
}
