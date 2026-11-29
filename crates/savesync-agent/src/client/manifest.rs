use std::time::Duration;

use reqwest::StatusCode;
use reqwest::header::{ETAG, IF_NONE_MATCH};
use tokio::runtime::Handle;

use crate::detect::{Fetched, ManifestFetcher};

/// Téléchargement public : autorités du système, pas d'épinglage.
#[derive(Debug, Clone)]
pub struct HttpManifestFetcher {
    http: reqwest::Client,
    handle: Handle,
}

impl HttpManifestFetcher {
    /// `fetch` bloque sur ce runtime : à appeler depuis `spawn_blocking`, jamais depuis une tâche asynchrone.
    pub fn new(handle: Handle) -> Result<Self, String> {
        let _ = rustls::crypto::ring::default_provider().install_default();
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(300))
            .user_agent(concat!("SaveSync/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self { http, handle })
    }
}

impl ManifestFetcher for HttpManifestFetcher {
    fn fetch(&self, url: &str, etag: Option<&str>) -> Result<Fetched, String> {
        self.handle.block_on(async {
            let mut request = self.http.get(url);
            if let Some(etag) = etag {
                request = request.header(IF_NONE_MATCH, etag);
            }
            let response = request.send().await.map_err(|e| e.to_string())?;
            if response.status() == StatusCode::NOT_MODIFIED {
                return Ok(Fetched::NotModified);
            }
            if !response.status().is_success() {
                return Err(format!("HTTP {}", response.status()));
            }
            let etag = response
                .headers()
                .get(ETAG)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned);
            let body = response.bytes().await.map_err(|e| e.to_string())?.to_vec();
            Ok(Fetched::Modified { body, etag })
        })
    }
}
