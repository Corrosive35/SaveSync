use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use savesync_agent::covers::{self, Cover, CoverCache, CoverFetcher, CoverTarget, Fetched, LauncherArt};
use savesync_agent::detect::Host;
use savesync_core::GameKey;
use serde::Serialize;
use tauri::http::{Request, Response, StatusCode, header};
use tauri::{AppHandle, Emitter, Manager, Runtime, State, UriSchemeContext, UriSchemeResponder};
use tokio::sync::Semaphore;

use crate::agent::Agent;
use crate::settings;

pub const SCHEME: &str = "cover";
const STEAMGRIDDB_KEY: &str = "app.steamgriddb_key";
const ART_MAX_AGE: Duration = Duration::from_secs(300);
const MAX_KEY_LEN: usize = 128;
const MAX_NAME_CHARS: usize = 200;
/// Une jaquette fait quelques centaines de Ko ; au-delà, elle encombrerait le menu du mode Jeu pour une vignette.
pub const MAX_SENT: usize = 4 << 20;
const MAX_WAIT: Duration = Duration::from_secs(20);

pub struct Covers {
    host: Host,
    cache: CoverCache,
    art: Mutex<Option<(Instant, Arc<LauncherArt>)>>,
    fetcher: Mutex<Option<CoverFetcher>>,
    pending: Mutex<HashSet<GameKey>>,
    downloads: Semaphore,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CoverSettings {
    pub steamgriddb: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct CoverReady {
    key: String,
}

enum Lookup {
    Image(Vec<u8>, &'static str),
    Download,
    Nothing,
}

impl Covers {
    pub fn new(host: Host, agent: &Agent) -> Self {
        let key: Option<String> = settings::get(agent.state(), STEAMGRIDDB_KEY);
        Self::with_fetcher(host, CoverFetcher::new(key).ok())
    }

    pub fn with_fetcher(host: Host, fetcher: Option<CoverFetcher>) -> Self {
        Self {
            cache: CoverCache::new(host.cache_dir().join("covers")),
            host,
            art: Mutex::new(None),
            fetcher: Mutex::new(fetcher),
            pending: Mutex::new(HashSet::new()),
            downloads: Semaphore::new(3),
        }
    }

    fn art(&self) -> Arc<LauncherArt> {
        let mut art = self.art.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((at, loaded)) = art.as_ref()
            && at.elapsed() < ART_MAX_AGE
        {
            return Arc::clone(loaded);
        }
        let loaded = Arc::new(LauncherArt::load(&self.host));
        *art = Some((Instant::now(), Arc::clone(&loaded)));
        loaded
    }

    fn fetcher(&self) -> Option<CoverFetcher> {
        self.fetcher.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn pending(&self) -> MutexGuard<'_, HashSet<GameKey>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn lookup(self: &Arc<Self>, target: &CoverTarget) -> Lookup {
        let (this, target) = (Arc::clone(self), target.clone());
        let found = tokio::task::spawn_blocking(move || {
            match covers::resolve(&target, &this.art(), &this.cache, this.fetcher().as_ref()) {
                Cover::File(path) => {
                    covers::read_image(&path).map_or(Lookup::Nothing, |(bytes, mime)| Lookup::Image(bytes, mime))
                }
                Cover::Download => Lookup::Download,
                Cover::None => Lookup::Nothing,
            }
        });
        found.await.unwrap_or(Lookup::Nothing)
    }

    /// Vrai si l'image est arrivée. Un seul téléchargement à la fois par jeu : les autres demandes l'attendent.
    async fn fetch(&self, target: &CoverTarget) -> bool {
        if !self.pending().insert(target.key.clone()) {
            while self.pending().contains(&target.key) {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            return self.cache.get(&target.key).is_some();
        }
        let fetched = match (self.downloads.acquire().await, self.fetcher()) {
            (Ok(_permit), Some(fetcher)) => fetcher.fetch(target, &self.cache).await,
            _ => Ok(Fetched::Missing),
        };
        self.pending().remove(&target.key);
        match fetched {
            Ok(fetched) => fetched == Fetched::Stored,
            Err(error) => {
                eprintln!("Jaquette de « {} » non téléchargée : {error}", target.name);
                false
            }
        }
    }

    /// Le mode Jeu ne reçoit pas d'événement : sa demande attend le téléchargement, qui continue si elle abandonne.
    pub async fn image(self: &Arc<Self>, target: CoverTarget) -> Option<(Vec<u8>, &'static str)> {
        let mut found = self.lookup(&target).await;
        if matches!(found, Lookup::Download) {
            let (this, wanted) = (Arc::clone(self), target.clone());
            let fetching = tokio::spawn(async move { this.fetch(&wanted).await });
            if !matches!(tokio::time::timeout(MAX_WAIT, fetching).await, Ok(Ok(true))) {
                return None;
            }
            found = self.lookup(&target).await;
        }
        match found {
            Lookup::Image(bytes, mime) if bytes.len() <= MAX_SENT => Some((bytes, mime)),
            _ => None,
        }
    }
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            out.push(u8::from_str_radix(text.get(i + 1..i + 3)?, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn query_value(query: &str, name: &str) -> Option<String> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .find(|(n, _)| *n == name)
        .and_then(|(_, v)| percent_decode(&v.replace('+', " ")))
}

fn empty(status: StatusCode) -> Response<Vec<u8>> {
    let mut response = Response::new(Vec::new());
    *response.status_mut() = status;
    response
}

/// `cover://localhost/<clé>?name=<nom>` : l'image si elle est sur l'appareil, sinon 404 et téléchargement en fond.
pub fn protocol<R: Runtime>(ctx: UriSchemeContext<'_, R>, request: Request<Vec<u8>>, responder: UriSchemeResponder) {
    let app = ctx.app_handle().clone();
    let uri = request.uri().clone();
    tauri::async_runtime::spawn(async move {
        responder.respond(answer(&app, &uri).await);
    });
}

async fn answer<R: Runtime>(app: &AppHandle<R>, uri: &tauri::http::Uri) -> Response<Vec<u8>> {
    let (Some(agent), Some(covers)) = (app.try_state::<Arc<Agent>>(), app.try_state::<Arc<Covers>>()) else {
        return empty(StatusCode::SERVICE_UNAVAILABLE);
    };
    let key = percent_decode(uri.path().trim_start_matches('/')).and_then(|k| k.parse::<GameKey>().ok());
    let Some(key) = key else {
        return empty(StatusCode::BAD_REQUEST);
    };
    let name: String = uri
        .query()
        .and_then(|q| query_value(q, "name"))
        .unwrap_or_default()
        .chars()
        .take(MAX_NAME_CHARS)
        .collect();
    let target = agent.cover_target(&key, &name);
    match covers.lookup(&target).await {
        Lookup::Image(bytes, mime) => Response::builder()
            .header(header::CONTENT_TYPE, mime)
            .header(header::CACHE_CONTROL, "no-cache")
            .body(bytes)
            .unwrap_or_else(|_| empty(StatusCode::INTERNAL_SERVER_ERROR)),
        Lookup::Download => {
            download(app.clone(), Arc::clone(&covers), target);
            empty(StatusCode::NOT_FOUND)
        }
        Lookup::Nothing => empty(StatusCode::NOT_FOUND),
    }
}

fn download<R: Runtime>(app: AppHandle<R>, covers: Arc<Covers>, target: CoverTarget) {
    tauri::async_runtime::spawn(async move {
        if covers.fetch(&target).await {
            let _ = app.emit(
                "cover-ready",
                CoverReady {
                    key: target.key.to_string(),
                },
            );
        }
    });
}

#[tauri::command]
pub fn cover_settings(agent: State<'_, Arc<Agent>>) -> CoverSettings {
    let key: Option<String> = settings::get(agent.state(), STEAMGRIDDB_KEY);
    CoverSettings {
        steamgriddb: key.is_some_and(|k| !k.is_empty()),
    }
}

#[tauri::command]
pub fn set_steamgriddb_key(
    app: AppHandle,
    agent: State<'_, Arc<Agent>>,
    covers: State<'_, Arc<Covers>>,
    key: Option<String>,
) -> Result<(), String> {
    let key = key.map(|k| k.trim().to_owned()).filter(|k| !k.is_empty());
    if key
        .as_deref()
        .is_some_and(|k| k.len() > MAX_KEY_LEN || !k.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return Err("Cette clé n'a pas la forme d'une clé d'API SteamGridDB (lettres et chiffres).".into());
    }
    settings::set(agent.state(), STEAMGRIDDB_KEY, &key)?;
    *covers.fetcher.lock().unwrap_or_else(PoisonError::into_inner) = CoverFetcher::new(key).ok();
    covers.cache.forget_misses();
    let _ = app.emit("covers-changed", ());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_names_come_from_the_address() {
        assert_eq!(percent_decode("steam%3A504230").as_deref(), Some("steam:504230"));
        assert_eq!(percent_decode("%ZZ"), None);
        assert_eq!(query_value("v=2&name=Mon%20Jeu", "name").as_deref(), Some("Mon Jeu"));
        assert_eq!(query_value("name=A+B", "name").as_deref(), Some("A B"));
        assert_eq!(query_value("v=2", "name"), None);
    }
}
