use std::io::{self, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Path as Segment, Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use hyper::server::conn::http1;
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq;
use tokio::net::TcpListener;

use crate::agent::Agent;
use crate::agent::launch_options::{CurrentOption, DeckPlan, LaunchOptionsView, PlannedOption};
use crate::covers::Covers;
use crate::status::StatusView;
use crate::view::{
    ActionDone, AsideView, BatchSummary, GameRow, LastRestoreView, PlaceView, PreviewView, RetrievedView, ReviewView,
    RowState, VersionView,
};
use savesync_agent::launch::{self, LaunchProgress};
use savesync_agent::launch_options::LaunchState;

pub const ACCESS_FILE: &str = "local-api.json";
pub const RECENT_VERSIONS: usize = 5;
const ACCESS_VERSION: u32 = 1;
const MAX_BODY: usize = 256 * 1024;
const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
const REFUSED: &str = "Accès refusé.";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Access {
    pub version: u32,
    pub port: u16,
    pub token: String,
    pub executable: Option<String>,
    pub pid: u32,
}

struct Guard {
    token: String,
    hosts: [String; 2],
}

struct Refusal(StatusCode, String);

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        (self.0, Json(serde_json::json!({ "error": self.1 }))).into_response()
    }
}

type Reply<T> = Result<Json<T>, Refusal>;

fn reply<T>(result: Result<T, String>) -> Reply<T> {
    result
        .map(Json)
        .map_err(|message| Refusal(StatusCode::UNPROCESSABLE_ENTITY, message))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusReply {
    #[serde(flatten)]
    status: StatusView,
    app_version: &'static str,
    launch_options: LaunchOptionsView,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DeckGame {
    #[serde(flatten)]
    row: GameRow,
    steam_app_id: Option<u32>,
    waiting: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct GamesReply {
    games: Vec<DeckGame>,
    scanned: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct GameReply {
    key: String,
    name: String,
    state: RowState,
    message: Option<String>,
    last_seen_ms: Option<i64>,
    last_backup_ms: Option<i64>,
    reachable: bool,
    steam_cloud: bool,
    versions: Vec<VersionView>,
    more_versions: bool,
    manual_waiting: Option<VersionView>,
    manual_unwatched: bool,
    last_restore: Option<LastRestoreView>,
    retrieved: Option<RetrievedView>,
    aside: Option<AsideView>,
    choice: bool,
    launch: LaunchState,
    pending_from: Option<String>,
    to_confirm: Vec<PlaceView>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VersionChoice {
    version: String,
    #[serde(default)]
    steam_cloud: bool,
}

/// Le port est choisi par le système : seul le fichier d'accès, privé, permet de le joindre.
pub async fn start(agent: Arc<Agent>, covers: Arc<Covers>, executable: Option<PathBuf>) -> io::Result<SocketAddr> {
    start_with(agent, covers, executable, HEADER_TIMEOUT).await
}

async fn start_with(
    agent: Arc<Agent>,
    covers: Arc<Covers>,
    executable: Option<PathBuf>,
    header_timeout: Duration,
) -> io::Result<SocketAddr> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let addr = listener.local_addr()?;
    let token = new_token()?;
    let access = Access {
        version: ACCESS_VERSION,
        port: addr.port(),
        token: token.clone(),
        executable: executable.map(|p| p.display().to_string()),
        pid: std::process::id(),
    };
    let bytes = serde_json::to_vec_pretty(&access).map_err(io::Error::other)?;
    write_private(&agent.data_dir().join(ACCESS_FILE), &bytes)?;
    let guard = Arc::new(Guard {
        token,
        hosts: [
            format!("127.0.0.1:{}", addr.port()),
            format!("localhost:{}", addr.port()),
        ],
    });
    tokio::spawn(serve(listener, router(agent, covers, guard), header_timeout));
    Ok(addr)
}

/// Une connexion qui n'envoie pas ses en-têtes est fermée : elle ne garde pas une tâche indéfiniment.
async fn serve(listener: TcpListener, app: Router, header_timeout: Duration) {
    loop {
        let stream = match listener.accept().await {
            Ok((stream, _)) => stream,
            Err(error) => {
                eprintln!("Accès pour le mode Jeu : connexion refusée ({error})");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let service = TowerToHyperService::new(app.clone());
        tokio::spawn(async move {
            let _ = http1::Builder::new()
                .timer(TokioTimer::new())
                .header_read_timeout(header_timeout)
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}

fn router(agent: Arc<Agent>, covers: Arc<Covers>, guard: Arc<Guard>) -> Router {
    Router::new()
        .route("/v1/status", get(status))
        .route("/v1/games", get(games))
        .route("/v1/backup", post(backup_all))
        .route("/v1/games/{key}", get(game))
        .route("/v1/games/{key}/cover", get(cover).layer(Extension(covers)))
        .route("/v1/games/{key}/backup", post(backup_game))
        .route("/v1/games/{key}/plan", post(plan))
        .route("/v1/games/{key}/undo", post(undo))
        .route("/v1/games/{key}/review", get(review))
        .route("/v1/games/{key}/keep", post(keep))
        .route("/v1/games/{key}/aside/take", post(take_aside))
        .route("/v1/games/{key}/aside/forget", post(forget_aside))
        .route("/v1/games/{key}/choice", post(choose_part))
        .route("/v1/games/{key}/missing/hide", post(hide_missing))
        .route("/v1/games/{key}/locations/confirm", post(confirm_place))
        .route("/v1/diagnostic", post(export_diagnostic))
        .route("/v1/games/{key}/diagnostic", post(export_game_diagnostic))
        .route("/v1/plans/{id}/apply", post(apply))
        .route("/v1/launch-options", get(launch_plan))
        .route("/v1/launch-options/decide", post(launch_decide))
        .route("/v1/launch-options/applied", post(launch_applied))
        .route("/v1/games/{key}/launch-option", post(reinstate))
        .route("/v1/launch/progress", get(launch_progress))
        .layer(DefaultBodyLimit::max(MAX_BODY))
        .layer(middleware::from_fn_with_state(guard, check))
        .with_state(agent)
}

/// `Host` contre le rebinding DNS, `Origin` absent : aucune page web ne peut s'en servir.
async fn check(State(guard): State<Arc<Guard>>, request: Request, next: Next) -> Response {
    let headers = request.headers();
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    if !host.is_some_and(|h| guard.hosts.iter().any(|known| known == h)) || headers.contains_key(header::ORIGIN) {
        return Refusal(StatusCode::FORBIDDEN, REFUSED.into()).into_response();
    }
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if !given.is_some_and(|given| same(given.as_bytes(), guard.token.as_bytes())) {
        return Refusal(StatusCode::UNAUTHORIZED, REFUSED.into()).into_response();
    }
    next.run(request).await
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.ct_eq(b).into()
}

fn new_token() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(io::Error::other)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Le fichier naît en 0600 : le jeton n'est jamais lisible par un autre compte, même un instant.
fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let partial = path.with_extension("part");
    let _ = std::fs::remove_file(&partial);
    let mut options = std::fs::OpenOptions::new();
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
    std::fs::rename(&partial, path)
}

async fn status(State(agent): State<Arc<Agent>>) -> Json<StatusReply> {
    Json(StatusReply {
        status: agent.status(),
        app_version: env!("CARGO_PKG_VERSION"),
        launch_options: agent.launch_options_view(),
    })
}

async fn launch_plan(State(agent): State<Arc<Agent>>) -> Json<DeckPlan> {
    Json(agent.deck_plan().await)
}

async fn launch_decide(
    State(agent): State<Arc<Agent>>,
    Json(current): Json<Vec<CurrentOption>>,
) -> Reply<Vec<PlannedOption>> {
    reply(agent.deck_decide(current).await)
}

async fn launch_applied(State(agent): State<Arc<Agent>>, Json(applied): Json<Vec<PlannedOption>>) -> Reply<()> {
    reply(agent.deck_applied(applied))
}

async fn reinstate(State(agent): State<Arc<Agent>>, Segment(key): Segment<String>) -> Reply<()> {
    let key = key
        .parse()
        .map_err(|_| Refusal(StatusCode::UNPROCESSABLE_ENTITY, crate::text::UNKNOWN_GAME.into()))?;
    reply(agent.reinstate_launch_option(&key).await)
}

async fn launch_progress(State(agent): State<Arc<Agent>>) -> Json<Option<LaunchProgress>> {
    Json(launch::read_progress(agent.data_dir()))
}

async fn games(State(agent): State<Arc<Agent>>) -> Json<GamesReply> {
    let dashboard = agent.dashboard().await;
    let detected = agent.games(false).await;
    let games = dashboard
        .games
        .into_iter()
        .map(|row| {
            let game = detected.iter().find(|g| g.key.to_string() == row.key);
            DeckGame {
                steam_app_id: game.and_then(|g| g.steam_appid),
                waiting: game.is_some_and(|g| agent.manual_waiting(&g.key).is_some()),
                row,
            }
        })
        .collect();
    Json(GamesReply {
        games,
        scanned: dashboard.scanned,
    })
}

async fn backup_all(State(agent): State<Arc<Agent>>) -> Reply<BatchSummary> {
    reply(agent.backup_all().await)
}

async fn game(State(agent): State<Arc<Agent>>, Segment(key): Segment<String>) -> Reply<GameReply> {
    reply(agent.game_detail(&key).await.map(|detail| GameReply {
        more_versions: detail.more_versions || detail.versions.len() > RECENT_VERSIONS,
        versions: detail.versions.into_iter().take(RECENT_VERSIONS).collect(),
        key: detail.key,
        name: detail.name,
        state: detail.state,
        message: detail.message,
        last_seen_ms: detail.last_seen_ms,
        last_backup_ms: detail.last_backup_ms,
        reachable: detail.reachable,
        steam_cloud: detail.steam_cloud,
        manual_waiting: detail.manual_waiting,
        manual_unwatched: detail.manual_unwatched,
        last_restore: detail.last_restore,
        retrieved: detail.retrieved,
        aside: detail.aside,
        choice: detail.choice,
        launch: detail.launch,
        pending_from: detail.pending_from,
        to_confirm: detail.to_confirm,
    }))
}

/// 404 sans image, comme une app plus ancienne qui n'a pas cette adresse : le plugin garde alors sa vignette.
async fn cover(
    State(agent): State<Arc<Agent>>,
    Extension(covers): Extension<Arc<Covers>>,
    Segment(key): Segment<String>,
) -> Response {
    let target = match key.parse() {
        Ok(key) => agent.known_cover_target(&key).await,
        Err(_) => None,
    };
    let Some(target) = target else {
        return Refusal(StatusCode::UNPROCESSABLE_ENTITY, crate::text::UNKNOWN_GAME.into()).into_response();
    };
    match covers.image(target).await {
        Some((bytes, mime)) => ([(header::CONTENT_TYPE, mime)], bytes).into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

async fn backup_game(State(agent): State<Arc<Agent>>, Segment(key): Segment<String>) -> Reply<ActionDone> {
    reply(agent.backup_game(&key).await)
}

async fn plan(
    State(agent): State<Arc<Agent>>,
    Segment(key): Segment<String>,
    Json(choice): Json<VersionChoice>,
) -> Reply<PreviewView> {
    reply(agent.plan_restore(&key, &choice.version, choice.steam_cloud).await)
}

async fn apply(State(agent): State<Arc<Agent>>, Segment(id): Segment<u64>) -> Reply<ActionDone> {
    reply(agent.apply_restore(id).await)
}

async fn undo(State(agent): State<Arc<Agent>>, Segment(key): Segment<String>) -> Reply<ActionDone> {
    reply(agent.undo_restore(&key).await)
}

async fn review(State(agent): State<Arc<Agent>>, Segment(key): Segment<String>) -> Reply<ReviewView> {
    reply(agent.review(&key).await)
}

async fn keep(
    State(agent): State<Arc<Agent>>,
    Segment(key): Segment<String>,
    Json(choice): Json<VersionChoice>,
) -> Reply<ActionDone> {
    reply(agent.keep_version(&key, &choice.version).await)
}

async fn take_aside(State(agent): State<Arc<Agent>>, Segment(key): Segment<String>) -> Reply<ActionDone> {
    reply(agent.take_aside(&key).await)
}

async fn forget_aside(State(agent): State<Arc<Agent>>, Segment(key): Segment<String>) -> Reply<ActionDone> {
    reply(agent.forget_aside(&key).await)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PartChoice {
    keep_here: bool,
}

async fn choose_part(
    State(agent): State<Arc<Agent>>,
    Segment(key): Segment<String>,
    Json(choice): Json<PartChoice>,
) -> Reply<ActionDone> {
    reply(agent.choose_part(&key, choice.keep_here).await)
}

async fn hide_missing(State(agent): State<Arc<Agent>>, Segment(key): Segment<String>) -> Reply<ActionDone> {
    reply(agent.hide_missing(&key).await)
}

#[derive(Debug, Deserialize)]
struct PlaceChoice {
    pattern: String,
}

async fn confirm_place(
    State(agent): State<Arc<Agent>>,
    Segment(key): Segment<String>,
    Json(choice): Json<PlaceChoice>,
) -> Reply<ActionDone> {
    reply(agent.confirm_place(&key, &choice.pattern).await)
}

#[derive(Debug, Serialize)]
struct DiagnosticReply {
    path: String,
}

async fn export_diagnostic(State(agent): State<Arc<Agent>>) -> Reply<DiagnosticReply> {
    let saved = agent.export_diagnostic(None).await;
    reply(saved.map(|path| DiagnosticReply {
        path: path.display().to_string(),
    }))
}

async fn export_game_diagnostic(
    State(agent): State<Arc<Agent>>,
    Segment(key): Segment<String>,
) -> Reply<DiagnosticReply> {
    let game = match crate::agent::games::parse_key(&key) {
        Ok(game) => game,
        Err(message) => return reply(Err(message)),
    };
    let saved = agent.export_diagnostic(Some(game)).await;
    reply(saved.map(|path| DiagnosticReply {
        path: path.display().to_string(),
    }))
}

#[cfg(test)]
mod tests;
