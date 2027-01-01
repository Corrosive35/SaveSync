use std::fs;
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use savesync_agent::client::{ServerAddress, ServerClient, probe};
use savesync_agent::covers::CoverFetcher;
use savesync_agent::detect::{Fetched, Host, LinuxDirs, MANIFEST_URL, ManifestCache, ManifestFetcher};
use savesync_agent::engine::watch::{GameProbe, NoProbe, WatchConfig};
use savesync_agent::state::TokenStore;
use savesync_core::api::PairingRequestList;
use savesync_server::{Config, RunningServer};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::runtime::Handle;

use super::*;
use crate::agent::{AgentConfig, Events};
use crate::text;
use crate::view::{PairingResult, ProgressView};

const ADMIN_KEY: &str = "test-admin-key-0123456789";
const STEAM_ID64_BASE: u64 = 76_561_197_960_265_728;
const CELESTE: &str = "steam:504230";

#[derive(Default)]
struct Recorder {
    pairings: Mutex<Vec<PairingResult>>,
}

impl Events for Recorder {
    fn status(&self, _status: &StatusView) {}

    fn games_changed(&self) {}

    fn progress(&self, _progress: &ProgressView) {}

    fn pairing(&self, result: &PairingResult) {
        self.pairings.lock().unwrap().push(result.clone());
    }

    fn notify(&self, _body: &str) {}
}

struct MiniManifest;

impl ManifestFetcher for MiniManifest {
    fn fetch(&self, _url: &str, _etag: Option<&str>) -> Result<Fetched, String> {
        Ok(Fetched::Modified {
            body: include_bytes!("../../../savesync-agent/testdata/ludusavi-mini.yaml").to_vec(),
            etag: None,
        })
    }
}

fn idle() -> Box<dyn GameProbe> {
    Box::new(NoProbe)
}

fn write_old(path: &Path, content: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
    let file = fs::File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(3600))
        .unwrap();
}

struct Deck {
    root: TempDir,
    home: PathBuf,
}

impl Deck {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        let steam = home.join(".local/share/Steam");
        let users = format!(
            "\"users\"\n{{\n\t\"{}\"\n\t{{\n\t\t\"AccountName\"\t\t\"ana\"\n\t\t\"MostRecent\"\t\t\"1\"\n\t}}\n}}\n",
            STEAM_ID64_BASE + 12_345
        );
        write_old(&steam.join("config/loginusers.vdf"), users.as_bytes());
        fs::create_dir_all(steam.join("userdata/12345")).unwrap();
        write_old(
            &steam.join("appcache/appinfo.vdf"),
            &[
                0x29, 0x44, 0x56, 0x07, 1, 0, 0, 0, 20, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
            ],
        );
        let acf = "\"AppState\"\n{\n\t\"appid\"\t\t\"504230\"\n\t\"name\"\t\t\"Celeste\"\n\t\"installdir\"\t\t\
                   \"Celeste\"\n\t\"StateFlags\"\t\t\"4\"\n}\n";
        write_old(&steam.join("steamapps/appmanifest_504230.acf"), acf.as_bytes());
        fs::create_dir_all(steam.join("steamapps/common/Celeste")).unwrap();
        let deck = Self { root, home };
        write_old(&deck.save(), b"chapitre 1");
        ManifestCache::new(deck.host().cache_dir())
            .update(&MiniManifest, MANIFEST_URL)
            .unwrap();
        deck
    }

    fn save(&self) -> PathBuf {
        self.home.join(".local/share/Celeste/Saves/0.celeste")
    }

    fn host(&self) -> Host {
        Host::Linux(LinuxDirs::under_home(&self.home, "deck"))
    }

    /// `store` : adresse qui remplace le magasin Steam ; aucun test ne sort de la machine.
    fn covers(&self, store: Option<&str>) -> Arc<Covers> {
        let fetcher = store.map(|url| CoverFetcher::new(None).unwrap().with_endpoints(url, None));
        Arc::new(Covers::with_fetcher(self.host(), fetcher))
    }

    fn grid(&self) -> PathBuf {
        self.home
            .join(".local/share/Steam/userdata/12345/config/grid/504230p.png")
    }

    fn agent(&self) -> (Arc<Agent>, Arc<Recorder>) {
        let data_dir = self.root.path().join("state");
        let config = AgentConfig {
            host: self.host(),
            tokens: TokenStore::file_only(&data_dir),
            data_dir,
            steam_dir: Some(self.home.join(".local/share/Steam")),
            download_manifest: false,
            probe: idle,
            watch: WatchConfig::default(),
        };
        let events = Arc::new(Recorder::default());
        let agent = Agent::new(config, Arc::clone(&events) as Arc<dyn Events>, Handle::current()).unwrap();
        (agent, events)
    }
}

struct Reply {
    status: u16,
    body: Value,
    head: String,
    raw: Vec<u8>,
}

async fn call(port: u16, request: &str, token: Option<&str>, headers: &[(&str, &str)], body: Option<Value>) -> Reply {
    let (method, path) = request.split_once(' ').unwrap();
    let mut stream = tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    let mut head = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
    if !headers.iter().any(|(name, _)| name.eq_ignore_ascii_case("host")) {
        head += &format!("Host: 127.0.0.1:{port}\r\n");
    }
    if let Some(token) = token {
        head += &format!("Authorization: Bearer {token}\r\n");
    }
    for (name, value) in headers {
        head += &format!("{name}: {value}\r\n");
    }
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    head += &format!(
        "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    stream.write_all(body.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).await.unwrap();
    let end = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let body = raw.split_off(end + 4);
    let head = String::from_utf8(raw).unwrap();
    Reply {
        status: head[9..12].parse().unwrap(),
        body: serde_json::from_slice(&body).unwrap_or(Value::Null),
        head,
        raw: body,
    }
}

fn access(agent: &Agent) -> Access {
    serde_json::from_slice(&fs::read(agent.data_dir().join(ACCESS_FILE)).unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn only_the_holder_of_the_private_file_gets_in() {
    let deck = Deck::new();
    let (agent, _) = deck.agent();
    let addr = start(
        Arc::clone(&agent),
        deck.covers(None),
        Some(PathBuf::from("/opt/SaveSync.AppImage")),
    )
    .await
    .unwrap();
    assert_eq!(
        addr.ip(),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        "jamais joignable depuis le réseau"
    );
    let file = access(&agent);
    assert_eq!(file.port, addr.port());
    assert_eq!(file.token.len(), 64);
    assert_eq!(file.executable.as_deref(), Some("/opt/SaveSync.AppImage"));
    assert_eq!(file.pid, std::process::id());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(agent.data_dir().join(ACCESS_FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let port = file.port;
    let token = file.token.as_str();

    let ok = call(port, "GET /v1/status", Some(token), &[], None).await;
    assert_eq!(ok.status, 200);
    assert_eq!(ok.body["health"], "unlinked");
    assert_eq!(ok.body["appVersion"], env!("CARGO_PKG_VERSION"));

    let missing = call(port, "GET /v1/status", None, &[], None).await;
    assert_eq!((missing.status, missing.body["error"].as_str()), (401, Some(REFUSED)));
    let wrong = "0".repeat(64);
    assert_eq!(call(port, "GET /v1/status", Some(&wrong), &[], None).await.status, 401);
    let longer = format!("{token}0");
    assert_eq!(call(port, "GET /v1/status", Some(&longer), &[], None).await.status, 401);
    let basic = [("Authorization", "Basic Zm9vOmJhcg==")];
    assert_eq!(call(port, "GET /v1/status", None, &basic, None).await.status, 401);
    assert_eq!(call(port, "POST /v1/backup", None, &[], None).await.status, 401);

    let page = [("Origin", "https://exemple.invalid")];
    assert_eq!(
        call(port, "GET /v1/status", Some(token), &page, None).await.status,
        403,
        "une page web ne passe pas, même avec le jeton"
    );
    let rebound = format!("exemple.invalid:{port}");
    let rebinding = [("Host", rebound.as_str())];
    assert_eq!(
        call(port, "GET /v1/status", Some(token), &rebinding, None).await.status,
        403
    );
    let named = format!("localhost:{port}");
    assert_eq!(
        call(port, "GET /v1/status", Some(token), &[("Host", named.as_str())], None)
            .await
            .status,
        200
    );

    let huge = json!({ "version": "x".repeat(MAX_BODY) });
    let refused = call(port, "POST /v1/games/steam:1/plan", Some(token), &[], Some(huge)).await;
    assert_eq!(refused.status, 413);

    let before = file.token.clone();
    let again = start(Arc::clone(&agent), deck.covers(None), None).await.unwrap();
    let renewed = access(&agent);
    assert_ne!(renewed.token, before, "nouveau jeton à chaque démarrage");
    assert_eq!(renewed.port, again.port());
    assert_eq!(
        call(again.port(), "GET /v1/status", Some(&before), &[], None)
            .await
            .status,
        401
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_connection_that_never_sends_its_headers_is_closed() {
    let deck = Deck::new();
    let (agent, _) = deck.agent();
    let addr = start_with(Arc::clone(&agent), deck.covers(None), None, Duration::from_millis(300))
        .await
        .unwrap();
    let mut silent = tokio::net::TcpStream::connect(addr).await.unwrap();
    silent
        .write_all(format!("GET /v1/status HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n", addr.port()).as_bytes())
        .await
        .unwrap();
    let mut rest = Vec::new();
    tokio::time::timeout(Duration::from_secs(5), silent.read_to_end(&mut rest))
        .await
        .expect("connexion fermée par l'app")
        .ok();
    let token = access(&agent).token;
    let ok = call(addr.port(), "GET /v1/status", Some(&token), &[], None).await;
    assert_eq!(ok.status, 200, "les autres connexions sont servies");
}

async fn start_server(data: &Path) -> RunningServer {
    for _ in 0..40 {
        match savesync_server::start(Config::for_tests(data)).await {
            Ok(server) => return server,
            Err(_) => tokio::time::sleep(Duration::from_millis(250)).await,
        }
    }
    panic!("le serveur de test ne démarre pas");
}

async fn approve(server: &RunningServer, code: &str) {
    let address = ServerAddress::from_ip(IpAddr::V4(Ipv4Addr::LOCALHOST), server.local_addr.port());
    let found = probe(&address).await.unwrap();
    let client = ServerClient::from_probe(&found).unwrap();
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
    let request = list
        .requests
        .iter()
        .find(|r| r.verification_code.grouped() == code)
        .unwrap();
    let response = client
        .http()
        .post(format!(
            "{}/api/v1/pairing-requests/{}/approve",
            found.base_url, request.id
        ))
        .bearer_auth(ADMIN_KEY)
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
}

#[tokio::test(flavor = "multi_thread")]
async fn drives_the_same_agent_as_the_window() {
    let deck = Deck::new();
    let server = start_server(&deck.root.path().join("server")).await;
    let (agent, events) = deck.agent();
    agent.start();
    agent
        .check_address(&format!("https://127.0.0.1:{}/", server.local_addr.port()))
        .await
        .unwrap();
    let pairing = agent.start_pairing(Some("Steam Deck".into())).await.unwrap();
    approve(&server, &pairing.code).await;
    for _ in 0..200 {
        if !events.pairings.lock().unwrap().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(matches!(
        events.pairings.lock().unwrap().last(),
        Some(PairingResult::Approved { .. })
    ));

    let addr = start(Arc::clone(&agent), deck.covers(None), None).await.unwrap();
    let token = access(&agent).token;
    let port = addr.port();
    let api = async |request: &str, body: Option<Value>| call(port, request, Some(&token), &[], body).await;

    let status = api("GET /v1/status", None).await;
    assert_eq!(
        (status.body["serverName"].as_str(), status.body["deviceName"].as_str()),
        (Some("Test"), Some("Steam Deck"))
    );

    let all = api("POST /v1/backup", None).await;
    assert_eq!((all.status, all.body["done"].as_u64()), (200, Some(1)));

    let games = api("GET /v1/games", None).await;
    let celeste = &games.body["games"][0];
    assert_eq!(celeste["key"], CELESTE);
    assert_eq!(celeste["name"], "Celeste");
    assert_eq!(celeste["state"], "ok");
    assert_eq!(celeste["steamAppId"], 504_230);
    assert_eq!(celeste["waiting"], false);
    assert!(celeste["lastBackupMs"].as_i64().is_some());

    for chapter in 2..=7 {
        write_old(&deck.save(), format!("chapitre {chapter}").as_bytes());
        let one = api("POST /v1/games/steam%3A504230/backup", None).await;
        assert_eq!(one.body["message"], "« Celeste » est sauvegardé.");
    }
    let game = api(&format!("GET /v1/games/{CELESTE}"), None).await;
    assert_eq!(game.status, 200);
    let versions = game.body["versions"].as_array().unwrap();
    assert_eq!(versions.len(), RECENT_VERSIONS);
    assert_eq!(game.body["moreVersions"], true);
    assert_eq!(
        (versions[0]["seq"].as_u64(), versions[0]["current"].as_bool()),
        (Some(7), Some(true))
    );

    let older = versions[2]["id"].as_str().unwrap();
    let preview = api(
        &format!("POST /v1/games/{CELESTE}/plan"),
        Some(json!({ "version": older })),
    )
    .await;
    assert_eq!((preview.status, preview.body["ready"].as_bool()), (200, Some(true)));
    assert_eq!(preview.body["replaced"], 1);
    assert_eq!(fs::read(deck.save()).unwrap(), b"chapitre 7", "l'aperçu n'écrit rien");
    let plan_id = preview.body["planId"].as_u64().unwrap();
    let applied = api(&format!("POST /v1/plans/{plan_id}/apply"), None).await;
    assert_eq!((applied.status, applied.body["undoKey"].as_str()), (200, Some(CELESTE)));
    assert_eq!(fs::read(deck.save()).unwrap(), b"chapitre 5");
    let twice = api(&format!("POST /v1/plans/{plan_id}/apply"), None).await;
    assert_eq!(
        (twice.status, twice.body["error"].as_str()),
        (422, Some(text::PLAN_EXPIRED))
    );

    let undone = api(&format!("POST /v1/games/{CELESTE}/undo"), None).await;
    assert_eq!(undone.status, 200);
    assert_eq!(fs::read(deck.save()).unwrap(), b"chapitre 7");

    let review = api(&format!("GET /v1/games/{CELESTE}/review"), None).await;
    assert_eq!(
        (review.status, review.body["needsReview"].as_bool()),
        (200, Some(false))
    );

    let unknown = api("POST /v1/games/steam:1/backup", None).await;
    assert_eq!(
        (unknown.status, unknown.body["error"].as_str()),
        (422, Some(text::UNKNOWN_GAME))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_game_mode_sees_the_card_and_its_actions() {
    let fx = crate::agent::tests::deck_with_leftovers().await;
    let agent = Arc::clone(&fx.deck);
    let port = start(Arc::clone(&agent), Deck::new().covers(None), None)
        .await
        .unwrap()
        .port();
    let token = access(&agent).token;
    let api = |request: String| {
        let token = token.clone();
        async move { call(port, &request, Some(&token), &[], None).await }
    };
    let game = api(format!("GET /v1/games/{CELESTE}")).await;
    assert_eq!(game.status, 200, "{:?}", game.body);
    assert_eq!(game.body["retrieved"]["deviceName"], "PC Salon");
    let card = &game.body["aside"];
    assert_eq!(card["fromDevice"], "PC Salon");
    assert_eq!(game.body["choice"], false);
    assert_eq!(card["copyPresent"], true);
    assert_eq!(card["versionPresent"], true);
    assert_eq!(card["gameRunning"], false);
    assert!(card["untilMs"].as_i64().is_some() && card["versionId"].is_string());
    let games = api("GET /v1/games".into()).await;
    let row = games.body["games"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["key"] == CELESTE)
        .unwrap();
    assert_eq!(row["retrieved"]["deviceName"], "PC Salon");

    let forgotten = api(format!("POST /v1/games/{CELESTE}/aside/forget")).await;
    assert_eq!(forgotten.status, 200, "{:?}", forgotten.body);
    assert!(forgotten.body["message"].as_str().unwrap().starts_with("Copie effacée"));
    let game = api(format!("GET /v1/games/{CELESTE}")).await;
    assert!(game.body["aside"].is_null());
    let again = api(format!("POST /v1/games/{CELESTE}/aside/take")).await;
    assert_eq!(again.status, 422);
    assert_eq!(again.body["error"], crate::text::ASIDE_NONE);
}

const COVER: &str = "GET /v1/games/steam%3A504230/cover";
const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimage d'essai";
const JPEG: &[u8] = b"\xff\xd8\xff\xe0image d'essai";

/// Un faux magasin Steam : ses réponses et les adresses demandées.
async fn store(image: Option<&'static [u8]>) -> (String, Arc<Mutex<Vec<String>>>) {
    let asked = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&asked);
    let app = Router::new().fallback(move |request: Request| {
        seen.lock().unwrap().push(request.uri().path().to_owned());
        async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            image.map_or_else(|| StatusCode::NOT_FOUND.into_response(), IntoResponse::into_response)
        }
    });
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (url, asked)
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cover_of_a_known_game_is_an_image_of_bounded_size() {
    let deck = Deck::new();
    let (agent, _) = deck.agent();
    let (url, asked) = store(None).await;
    let port = start(Arc::clone(&agent), deck.covers(Some(&url)), None)
        .await
        .unwrap()
        .port();
    let token = access(&agent).token;
    let token = Some(token.as_str());

    assert_eq!(call(port, COVER, None, &[], None).await.status, 401);
    let page = [("Origin", "https://exemple.invalid")];
    assert_eq!(call(port, COVER, token, &page, None).await.status, 403);
    for key in ["steam%3A620", "..%2F..%2Fetc%2Fpasswd", "%2Fetc%2Fpasswd"] {
        let refused = call(port, &format!("GET /v1/games/{key}/cover"), token, &[], None).await;
        assert_eq!(
            (refused.status, refused.body["error"].as_str()),
            (422, Some(text::UNKNOWN_GAME))
        );
    }
    assert!(
        asked.lock().unwrap().is_empty(),
        "rien n'est demandé pour un jeu inconnu"
    );

    let none = call(port, COVER, token, &[], None).await;
    assert_eq!((none.status, none.raw.len()), (404, 0));
    let count = asked.lock().unwrap().len();
    write_old(&deck.grid(), b"[secret]\nmot de passe");
    assert_eq!(call(port, COVER, token, &[], None).await.status, 404);
    let mut huge = PNG.to_vec();
    huge.resize(crate::covers::MAX_SENT + 1, 0);
    write_old(&deck.grid(), &huge);
    assert_eq!(call(port, COVER, token, &[], None).await.status, 404);
    assert_eq!(
        asked.lock().unwrap().len(),
        count,
        "une image absente n'est pas redemandée"
    );

    write_old(&deck.grid(), PNG);
    let found = call(port, COVER, token, &[], None).await;
    assert_eq!((found.status, found.raw.as_slice()), (200, PNG));
    assert!(found.head.contains("content-type: image/png"), "{}", found.head);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cover_is_downloaded_once_and_the_game_mode_waits_for_it() {
    let deck = Deck::new();
    let (agent, _) = deck.agent();
    let (url, asked) = store(Some(JPEG)).await;
    let port = start(Arc::clone(&agent), deck.covers(Some(&url)), None)
        .await
        .unwrap()
        .port();
    let token = access(&agent).token;
    let ask = || call(port, COVER, Some(&token), &[], None);
    let (first, second) = tokio::join!(ask(), ask());
    for reply in [first, second, ask().await] {
        assert_eq!((reply.status, reply.raw.as_slice()), (200, JPEG));
    }
    assert_eq!(*asked.lock().unwrap(), ["/504230/library_600x900.jpg"]);
}
