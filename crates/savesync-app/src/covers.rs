use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use savesync_agent::covers::{self, Cover, CoverCache, CoverFetcher, Fetched, LauncherArt};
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

impl Covers {
    pub fn new(host: Host, agent: &Agent) -> Self {
        let key: Option<String> = settings::get(agent.state(), STEAMGRIDDB_KEY);
        Self {
            cache: CoverCache::new(host.cache_dir().join("covers")),
            host,
            art: Mutex::new(None),
            fetcher: Mutex::new(CoverFetcher::new(key).ok()),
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
    let covers = Arc::clone(&covers);
    let lookup = Arc::clone(&covers);
    let found = tokio::task::spawn_blocking(move || {
        let fetcher = lookup.fetcher();
        match covers::resolve(&target, &lookup.art(), &lookup.cache, fetcher.as_ref()) {
            Cover::File(path) => Ok(covers::read_image(&path)),
            other => Err((other, target)),
        }
    })
    .await;
    match found {
        Ok(Ok(Some((bytes, mime)))) => Response::builder()
            .header(header::CONTENT_TYPE, mime)
            .header(header::CACHE_CONTROL, "no-cache")
            .body(bytes)
            .unwrap_or_else(|_| empty(StatusCode::INTERNAL_SERVER_ERROR)),
        Ok(Err((Cover::Download, target))) => {
            download(app.clone(), covers, target);
            empty(StatusCode::NOT_FOUND)
        }
        _ => empty(StatusCode::NOT_FOUND),
    }
}

fn download<R: Runtime>(app: AppHandle<R>, covers: Arc<Covers>, target: covers::CoverTarget) {
    if !covers
        .pending
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(target.key.clone())
    {
        return;
    }
    tauri::async_runtime::spawn(async move {
        let fetched = match (covers.downloads.acquire().await, covers.fetcher()) {
            (Ok(_permit), Some(fetcher)) => fetcher.fetch(&target, &covers.cache).await,
            _ => Ok(Fetched::Missing),
        };
        covers
            .pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&target.key);
        match fetched {
            Ok(Fetched::Stored) => {
                let _ = app.emit(
                    "cover-ready",
                    CoverReady {
                        key: target.key.to_string(),
                    },
                );
            }
            Ok(Fetched::Missing) => {}
            Err(error) => eprintln!("Jaquette de « {} » non téléchargée : {error}", target.name),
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
