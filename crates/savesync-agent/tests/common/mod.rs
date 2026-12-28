#![allow(dead_code)]

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use reqwest::StatusCode;
use savesync_agent::client::{DeviceIdentity, PairingOutcome, ServerAddress, ServerClient, probe};
use savesync_agent::detect::{
    Confidence, DetectedGame, EnvKind, GameSource, Host, LinuxDirs, Manifest, SaveFile, ScanOptions, scan,
};
use savesync_agent::engine::watch::GameProbe;
use savesync_agent::engine::{BackupOutcome, Engine, SentVersion};
use savesync_agent::state::{LocalState, ServerLink, TokenStore};
use savesync_core::api::{ListSnapshotsQuery, PairingRequestList, SnapshotSummary};
use savesync_core::{GameKey, LogicalPath, UnixMillis};
use savesync_server::{Config, RunningServer};
use tempfile::TempDir;

pub const ADMIN_KEY: &str = "test-admin-key-0123456789";

pub async fn start_server(data: &Path, bind: Option<SocketAddr>) -> RunningServer {
    let mut attempts = 0;
    loop {
        let mut config = Config::for_tests(data);
        if let Some(bind) = bind {
            config.bind = bind;
        }
        match savesync_server::start(config).await {
            Ok(server) => return server,
            Err(error) if attempts < 20 => {
                attempts += 1;
                eprintln!("redémarrage du serveur : {error}");
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            Err(error) => panic!("démarrage du serveur : {error}"),
        }
    }
}

pub fn address(server: &RunningServer) -> ServerAddress {
    ServerAddress::from_ip(IpAddr::V4(Ipv4Addr::LOCALHOST), server.local_addr.port())
}

pub struct Linked {
    pub dir: TempDir,
    pub state: Arc<LocalState>,
    pub engine: Engine,
}

/// Appareil relié depuis longtemps : la question de la première liaison a eu sa réponse par défaut.
pub async fn link(server: &RunningServer, name: &str) -> Linked {
    let linked = link_new(server, name).await;
    linked
        .state
        .set_first_link_choice(savesync_agent::state::FirstLinkChoice::Server)
        .unwrap();
    linked
}

pub async fn link_new(server: &RunningServer, name: &str) -> Linked {
    let found = probe(&address(server)).await.expect("prise de contact");
    assert_eq!(found.fingerprint, server.info.tls_fingerprint);
    assert_eq!(found.info.server_id, server.info.server_id);
    let client = ServerClient::from_probe(&found).unwrap();
    let pending = client
        .start_pairing(&DeviceIdentity::current().with_name(name))
        .await
        .expect("demande d'appairage");

    let list: PairingRequestList = client
        .http()
        .get(format!("{}/api/v1/pairing-requests", found.base_url))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let request = list.requests.iter().find(|r| r.id == pending.request_id).unwrap();
    assert_eq!(request.verification_code, pending.code, "même code des deux côtés");
    assert_eq!(request.device_name, name);
    let approved = client
        .http()
        .post(format!(
            "{}/api/v1/pairing-requests/{}/approve",
            found.base_url, pending.request_id
        ))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert_eq!(approved.status(), StatusCode::NO_CONTENT);

    let PairingOutcome::Approved { device_id, token } = client
        .wait_for_approval_every(&pending, Duration::from_millis(50))
        .await
        .unwrap()
    else {
        panic!("appairage non approuvé");
    };

    let dir = tempfile::tempdir().unwrap();
    let state = Arc::new(LocalState::open(&dir.path().join("state")).unwrap());
    state
        .set_server_link(&ServerLink {
            url: found.base_url.clone(),
            fingerprint: found.fingerprint,
            server_id: found.info.server_id,
            server_name: found.info.name.clone(),
            device_id,
            device_name: name.into(),
            linked_at_ms: UnixMillis::now(),
        })
        .unwrap();
    let tokens = TokenStore::file_only(state.dir());
    tokens.save(&device_id, &token).unwrap();

    let link = state.server_link().unwrap().unwrap();
    let token = tokens.load(&link.device_id).unwrap().unwrap();
    let client = ServerClient::new(link.url, link.fingerprint).unwrap().with_token(token);
    let engine = Engine::new(Arc::clone(&state), client);
    Linked { dir, state, engine }
}

pub fn sent(outcome: BackupOutcome) -> SentVersion {
    match outcome {
        BackupOutcome::Sent(sent) => *sent,
        other => panic!("version envoyée attendue : {other:?}"),
    }
}

pub const STEAM_ID64_BASE: u64 = 76_561_197_960_265_728;
pub const ACCOUNT: u32 = 12_345;

pub struct Probe(pub BTreeSet<u32>);

impl GameProbe for Probe {
    fn running(&mut self) -> io::Result<BTreeSet<u32>> {
        Ok(self.0.clone())
    }
}

pub fn idle() -> Box<dyn GameProbe> {
    Box::new(Probe(BTreeSet::new()))
}

pub fn manifest() -> Manifest {
    Manifest::from_yaml(include_bytes!("../../testdata/ludusavi-mini.yaml"))
        .unwrap()
        .manifest
}

/// Date ancienne : comme une vraie save, elle peut aller dans le cache des empreintes.
pub fn write_old(path: &Path, content: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
}

pub fn mtime(path: &Path) -> SystemTime {
    fs::metadata(path).unwrap().modified().unwrap()
}

pub fn hand_game(key: &str, name: &str, files: &[(&str, &Path)]) -> DetectedGame {
    let key: GameKey = key.parse().unwrap();
    let appid = key.to_string().strip_prefix("steam:").and_then(|id| id.parse().ok());
    DetectedGame {
        key,
        name: name.into(),
        source: GameSource::Steam,
        installed: true,
        steam_cloud: false,
        steam_appid: appid,
        steam_root: PathBuf::new(),
        install_dir: None,
        proton_prefix: None,
        manifest_titles: Vec::new(),
        registry_ignored: false,
        confidence: Confidence::Manifest,
        files: files
            .iter()
            .map(|(logical, path)| SaveFile {
                logical: LogicalPath::parse(logical).unwrap(),
                path: path.to_path_buf(),
                size: fs::metadata(path).map(|m| m.len()).unwrap_or_default(),
                modified: None,
                origin: Confidence::Manifest,
                env: EnvKind::LinuxNative,
            })
            .collect(),
        save_locations: Vec::new(),
        truncated: false,
        key_collision: false,
        suggested_key: None,
        classes: Default::default(),
        foreign_prefixes: Vec::new(),
        cloud: Default::default(),
        pending_prefix: None,
        shared: Default::default(),
        incomplete: false,
        aliases: Vec::new(),
    }
}

/// Steam en a toujours un : sans lui, les règles Steam Cloud sont inconnues et le scan incomplet.
pub const EMPTY_APPINFO: [u8; 24] = [
    0x29, 0x44, 0x56, 0x07, 1, 0, 0, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

pub struct SteamTree {
    pub home: PathBuf,
    pub root: PathBuf,
}

impl SteamTree {
    pub fn new(home: &Path) -> Self {
        Self::at(&home.join(".local/share/Steam"), home)
    }

    pub fn at(root: &Path, home: &Path) -> Self {
        fs::create_dir_all(root.join("steamapps")).unwrap();
        write_old(&root.join("appcache/appinfo.vdf"), &EMPTY_APPINFO);
        let users = format!(
            "\"users\"\n{{\n\t\"{}\"\n\t{{\n\t\t\"AccountName\"\t\t\"ana\"\n\t\t\"PersonaName\"\t\t\"Ana\"\n\t\t\
             \"MostRecent\"\t\t\"1\"\n\t}}\n}}\n",
            STEAM_ID64_BASE + u64::from(ACCOUNT)
        );
        write_old(&root.join("config/loginusers.vdf"), users.as_bytes());
        fs::create_dir_all(root.join(format!("userdata/{ACCOUNT}"))).unwrap();
        Self {
            home: home.to_path_buf(),
            root: root.to_path_buf(),
        }
    }

    pub fn game(&self, appid: u32, name: &str) {
        let acf = format!(
            "\"AppState\"\n{{\n\t\"appid\"\t\t\"{appid}\"\n\t\"name\"\t\t\"{name}\"\n\t\"installdir\"\t\t\"{name}\"\n\t\
             \"StateFlags\"\t\t\"4\"\n}}\n"
        );
        write_old(
            &self.root.join(format!("steamapps/appmanifest_{appid}.acf")),
            acf.as_bytes(),
        );
        fs::create_dir_all(self.root.join("steamapps/common").join(name)).unwrap();
    }

    pub fn prefix(&self, appid: u32) -> PathBuf {
        let compat = self.root.join(format!("steamapps/compatdata/{appid}"));
        write_old(&compat.join("pfx/system.reg"), b"sys");
        write_old(&compat.join("pfx/user.reg"), b"usr");
        fs::create_dir_all(compat.join("pfx/drive_c/users/steamuser")).unwrap();
        compat
    }

    pub fn cloud(&self, appid: u32) {
        let cache = format!(
            "\"{appid}\"\n{{\n\t\"ChangeNumber\"\t\t\"3\"\n\t\"save.dat\"\n\t{{\n\t\t\"root\"\t\t\"0\"\n\t}}\n}}\n"
        );
        write_old(
            &self.root.join(format!("userdata/{ACCOUNT}/{appid}/remotecache.vdf")),
            cache.as_bytes(),
        );
    }

    /// Steam Cloud coupé pour ce jeu dans ses propriétés Steam ; `remotecache.vdf` reste.
    pub fn cloud_off(&self, appid: u32) {
        let config = format!(
            "\"UserRoamingConfigStore\"\n{{\n\t\"Software\"\n\t{{\n\t\t\"Valve\"\n\t\t{{\n\t\t\t\"Steam\"\n\t\t\t{{\n\t\t\t\t\
             \"apps\"\n\t\t\t\t{{\n\t\t\t\t\t\"{appid}\"\n\t\t\t\t\t{{\n\t\t\t\t\t\t\"cloudenabled\"\t\t\"0\"\n\t\t\t\t\t}}\n\
             \t\t\t\t}}\n\t\t\t}}\n\t\t}}\n\t}}\n}}\n"
        );
        write_old(
            &self.root.join(format!("userdata/{ACCOUNT}/7/remote/sharedconfig.vdf")),
            config.as_bytes(),
        );
    }

    /// `config.vdf` : outil de compatibilité choisi par appid (`0` : Steam Play pour tous les jeux).
    pub fn compat_tools(&self, mapping: &[(u32, &str)]) {
        let entries: String = mapping
            .iter()
            .map(|(appid, tool)| {
                format!("\"{appid}\" {{ \"name\" \"{tool}\" \"config\" \"\" \"priority\" \"250\" }}\n")
            })
            .collect();
        let config = format!(
            "\"InstallConfigStore\"\n{{\n\"Software\"\n{{\n\"Valve\"\n{{\n\"Steam\"\n{{\n\"CompatToolMapping\"\n{{\n{entries}}}\n}}\n}}\n}}\n}}\n"
        );
        write_old(&self.root.join("config/config.vdf"), config.as_bytes());
    }

    /// `StateFlags` de l'appmanifest (4 : installé ; 1026 : téléchargement en cours).
    pub fn state_flags(&self, appid: u32, flags: u32) {
        let path = self.root.join(format!("steamapps/appmanifest_{appid}.acf"));
        let acf = fs::read_to_string(&path).unwrap();
        let start = acf.find("\"StateFlags\"").unwrap();
        let end = start + acf[start..].find('\n').unwrap();
        let acf = format!("{}\"StateFlags\"\t\t\"{flags}\"{}", &acf[..start], &acf[end..]);
        fs::write(path, acf).unwrap();
    }

    pub fn host(&self) -> Host {
        Host::Linux(LinuxDirs::under_home(&self.home, "deck"))
    }

    pub fn scan(&self, manifest: &Manifest) -> Vec<DetectedGame> {
        let mut options = ScanOptions::new(self.host());
        options.steam_roots = Some(vec![self.root.clone()]);
        options.manifest = Some(manifest);
        scan(&options).games
    }
}

/// `shortcuts.vdf` binaire, comme Steam l'écrit quand on ajoute un jeu non-Steam.
fn shortcuts_vdf(appid: u32, name: &str, exe: &Path, start_dir: &Path) -> Vec<u8> {
    let mut out = vec![0];
    out.extend_from_slice(b"shortcuts\0");
    out.push(0);
    out.extend_from_slice(b"0\0");
    out.push(2);
    out.extend_from_slice(b"appid\0");
    out.extend_from_slice(&appid.to_le_bytes());
    for (field, value) in [
        ("AppName", name.to_owned()),
        ("Exe", format!("\"{}\"", exe.display())),
        ("StartDir", format!("\"{}\"", start_dir.display())),
    ] {
        out.push(1);
        out.extend_from_slice(field.as_bytes());
        out.push(0);
        out.extend_from_slice(value.as_bytes());
        out.push(0);
    }
    out.extend_from_slice(&[8, 8, 8]);
    out
}

/// Écrit d'un coup : une empreinte prise à mi-écriture changerait encore une fois le fichier complet écrit.
pub fn add_shortcut(steam_root: &Path, appid: u32, name: &str, exe: &Path) {
    let path = steam_root.join(format!("userdata/{ACCOUNT}/config/shortcuts.vdf"));
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let partial = path.with_extension("vdf.part");
    fs::write(&partial, shortcuts_vdf(appid, name, exe, exe.parent().unwrap())).unwrap();
    fs::rename(partial, path).unwrap();
}

pub fn find<'g>(games: &'g [DetectedGame], key: &str) -> &'g DetectedGame {
    let key: GameKey = key.parse().unwrap();
    games
        .iter()
        .find(|g| g.key == key)
        .unwrap_or_else(|| panic!("{key} non détecté"))
}

pub async fn versions(linked: &Linked, key: &str) -> Vec<SnapshotSummary> {
    linked
        .engine
        .client()
        .snapshots(&key.parse().unwrap(), &ListSnapshotsQuery::default())
        .await
        .unwrap()
        .snapshots
}

pub async fn stop(server: RunningServer) {
    server.shutdown().await.unwrap();
}

/// Fichiers écrits par le test, pas par un jeu à l'instant : sinon la retenue « vient d'écrire » s'applique.
pub fn age_saves(game: &savesync_agent::detect::DetectedGame) {
    for file in &game.files {
        if let Ok(handle) = fs::File::options().write(true).open(&file.path) {
            let _ = handle.set_modified(SystemTime::now() - Duration::from_secs(3600));
        }
    }
}
