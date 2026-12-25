use std::path::Path;
use std::sync::Arc;

use reqwest::header::{CONTENT_LENGTH, CONTENT_TYPE, ETAG, IF_NONE_MATCH};
use reqwest::{Method, RequestBuilder, Response, StatusCode};
use savesync_core::api::{
    API_VERSION, ConflictBody, CreateSnapshotRequest, CreateSnapshotResponse, ErrorBody, ErrorCode, GameList,
    GameSummary, ListSnapshotsQuery, MAX_MISSING_QUERY, MissingBlobsRequest, MissingBlobsResponse, ServerInfo,
    SnapshotDetail, SnapshotList, SnapshotSummary, UpdateGameRequest, UpdateSnapshotRequest, routes,
};
use savesync_core::pairing::{CertFingerprint, DeviceToken};
use savesync_core::{GameKey, Sha256, Sha256Hasher, SnapshotId};
use serde::de::DeserializeOwned;
use tokio::io::AsyncWriteExt;

mod address;
mod discover;
mod error;
mod events;
mod invite;
pub mod manifest;
mod pairing;
mod tls;
mod uploads;

pub use address::{AddressError, AddressHost, ServerAddress};
pub use discover::{DISCOVERY_TIMEOUT, DiscoveredServer, DiscoveryError, discover};
pub use error::ClientError;
pub use events::EventStream;
pub use invite::InviteError;
pub use pairing::{DeviceIdentity, PairingOutcome, PendingPairing, clean_display_name};
pub use tls::{CONNECT_TIMEOUT, READ_TIMEOUT};

use tls::{Observed, SharedObserved};

/// L'empreinte retenue est celle vue pendant la poignée de main TLS, pas celle annoncée par le serveur.
#[derive(Debug, Clone)]
pub struct Probe {
    pub base_url: String,
    pub info: ServerInfo,
    pub fingerprint: CertFingerprint,
}

pub async fn probe(address: &ServerAddress) -> Result<Probe, ClientError> {
    let observed = SharedObserved::default();
    let http = tls::pinned_http_client(None, Arc::clone(&observed))?;
    let base_url = address.base_url();
    let response = http
        .get(format!("{base_url}{}", routes::INFO))
        .send()
        .await
        .map_err(transport_error)?;
    let response = check(response).await?;
    let info: ServerInfo = read_json(response).await?;
    let fingerprint = tls::lock(&observed)
        .seen
        .ok_or_else(|| ClientError::Protocol("aucun certificat reçu".into()))?;
    if info.api_version != API_VERSION {
        return Err(ClientError::IncompatibleApi(info.api_version));
    }
    Ok(Probe {
        base_url,
        info,
        fingerprint,
    })
}

#[derive(Clone)]
pub struct ServerClient {
    http: reqwest::Client,
    base_url: String,
    fingerprint: CertFingerprint,
    token: Option<DeviceToken>,
    observed: SharedObserved,
    received: Arc<std::sync::atomic::AtomicU64>,
}

impl std::fmt::Debug for ServerClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerClient")
            .field("base_url", &self.base_url)
            .field("fingerprint", &self.fingerprint)
            .field("linked", &self.token.is_some())
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GamesFetch {
    Unchanged,
    Changed { list: GameList, etag: Option<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlobUpload {
    Stored,
    AlreadyPresent,
}

impl ServerClient {
    pub fn new(base_url: impl Into<String>, fingerprint: CertFingerprint) -> Result<Self, ClientError> {
        let observed = Arc::new(std::sync::Mutex::new(Observed::default()));
        Ok(Self {
            http: tls::pinned_http_client(Some(fingerprint), Arc::clone(&observed))?,
            base_url: base_url.into().trim_end_matches('/').to_owned(),
            fingerprint,
            token: None,
            observed,
            received: Arc::default(),
        })
    }

    /// Octets reçus par ce client et ses copies : un transfert qui n'avance plus se voit sans attendre sa fin.
    pub fn received(&self) -> u64 {
        self.received.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn count(&self, bytes: usize) {
        self.received
            .fetch_add(bytes as u64, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn from_probe(probe: &Probe) -> Result<Self, ClientError> {
        Self::new(probe.base_url.clone(), probe.fingerprint)
    }

    pub fn with_token(mut self, token: DeviceToken) -> Self {
        self.token = Some(token);
        self
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    pub fn fingerprint(&self) -> CertFingerprint {
        self.fingerprint
    }

    pub fn http(&self) -> &reqwest::Client {
        &self.http
    }

    pub fn is_linked(&self) -> bool {
        self.token.is_some()
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    fn request(&self, method: Method, path: &str) -> RequestBuilder {
        self.http.request(method, self.url(path))
    }

    fn authed(&self, method: Method, path: &str) -> Result<RequestBuilder, ClientError> {
        let token = self.token.as_ref().ok_or(ClientError::NotLinked)?;
        Ok(self.request(method, path).bearer_auth(token.expose_secret()))
    }

    async fn send(&self, request: RequestBuilder) -> Result<Response, ClientError> {
        match request.send().await {
            Ok(response) => check(response).await,
            Err(error) => {
                if let Some(seen) = tls::lock(&self.observed).mismatch.take() {
                    return Err(ClientError::FingerprintMismatch {
                        expected: self.fingerprint,
                        seen,
                    });
                }
                Err(transport_error(error))
            }
        }
    }

    pub(crate) async fn send_json<T: DeserializeOwned>(&self, request: RequestBuilder) -> Result<T, ClientError> {
        read_json(self.send(request).await?).await
    }

    pub async fn info(&self) -> Result<ServerInfo, ClientError> {
        self.send_json(self.request(Method::GET, routes::INFO)).await
    }

    pub async fn games(&self) -> Result<GameList, ClientError> {
        self.send_json(self.authed(Method::GET, routes::GAMES)?).await
    }

    pub async fn games_if_changed(&self, etag: Option<&str>) -> Result<GamesFetch, ClientError> {
        let mut request = self.authed(Method::GET, routes::GAMES)?;
        if let Some(etag) = etag {
            request = request.header(IF_NONE_MATCH, etag);
        }
        let response = self.send(request).await?;
        if response.status() == StatusCode::NOT_MODIFIED {
            return Ok(GamesFetch::Unchanged);
        }
        let etag = response
            .headers()
            .get(ETAG)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let list = read_json(response).await?;
        Ok(GamesFetch::Changed { list, etag })
    }

    pub async fn update_game(&self, key: &GameKey, update: &UpdateGameRequest) -> Result<GameSummary, ClientError> {
        let path = routes::GAME.replace("{key}", &encode_segment(&key.to_string()));
        self.send_json(self.authed(Method::PATCH, &path)?.json(update)).await
    }

    pub async fn update_snapshot(
        &self,
        key: &GameKey,
        id: &SnapshotId,
        update: &UpdateSnapshotRequest,
    ) -> Result<SnapshotSummary, ClientError> {
        let path = routes::GAME_SNAPSHOT
            .replace("{key}", &encode_segment(&key.to_string()))
            .replace("{snapshot_id}", &id.to_string());
        self.send_json(self.authed(Method::PATCH, &path)?.json(update)).await
    }

    pub async fn game(&self, key: &GameKey) -> Result<Option<GameSummary>, ClientError> {
        let path = routes::GAME.replace("{key}", &encode_segment(&key.to_string()));
        match self.send_json(self.authed(Method::GET, &path)?).await {
            Ok(game) => Ok(Some(game)),
            Err(error) if error.code() == Some(ErrorCode::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub async fn missing_blobs(&self, hashes: &[Sha256]) -> Result<Vec<Sha256>, ClientError> {
        let mut missing = Vec::new();
        for chunk in hashes.chunks(MAX_MISSING_QUERY) {
            let request = self
                .authed(Method::POST, routes::BLOBS_MISSING)?
                .json(&MissingBlobsRequest { blobs: chunk.to_vec() });
            let response: MissingBlobsResponse = self.send_json(request).await?;
            missing.extend(response.missing);
        }
        Ok(missing)
    }

    pub async fn put_blob(&self, hash: &Sha256, path: &Path) -> Result<BlobUpload, ClientError> {
        let file = tokio::fs::File::open(path)
            .await
            .map_err(ClientError::io(format!("lecture de {}", path.display())))?;
        let size = file
            .metadata()
            .await
            .map_err(ClientError::io(format!("lecture de {}", path.display())))?
            .len();
        let request = self
            .authed(Method::PUT, &routes::BLOB.replace("{sha256}", &hash.to_hex()))?
            .header(CONTENT_TYPE, "application/octet-stream")
            .header(CONTENT_LENGTH, size)
            .body(reqwest::Body::from(file));
        let response = self.send(request).await?;
        Ok(match response.status() {
            StatusCode::CREATED => BlobUpload::Stored,
            _ => BlobUpload::AlreadyPresent,
        })
    }

    pub async fn put_blob_bytes(&self, hash: &Sha256, bytes: Vec<u8>) -> Result<BlobUpload, ClientError> {
        let request = self
            .authed(Method::PUT, &routes::BLOB.replace("{sha256}", &hash.to_hex()))?
            .header(CONTENT_TYPE, "application/octet-stream")
            .body(bytes);
        let response = self.send(request).await?;
        Ok(match response.status() {
            StatusCode::CREATED => BlobUpload::Stored,
            _ => BlobUpload::AlreadyPresent,
        })
    }

    pub async fn create_snapshot(
        &self,
        key: &GameKey,
        request: &CreateSnapshotRequest,
    ) -> Result<CreateSnapshotResponse, ClientError> {
        let path = routes::GAME_SNAPSHOTS.replace("{key}", &encode_segment(&key.to_string()));
        self.send_json(self.authed(Method::POST, &path)?.json(request)).await
    }

    pub async fn snapshots(&self, key: &GameKey, query: &ListSnapshotsQuery) -> Result<SnapshotList, ClientError> {
        let mut path = routes::GAME_SNAPSHOTS.replace("{key}", &encode_segment(&key.to_string()));
        let mut params = Vec::new();
        if let Some(limit) = query.limit {
            params.push(format!("limit={limit}"));
        }
        if let Some(before) = query.before_seq {
            params.push(format!("before_seq={before}"));
        }
        if !params.is_empty() {
            path = format!("{path}?{}", params.join("&"));
        }
        self.send_json(self.authed(Method::GET, &path)?).await
    }

    pub async fn snapshot(&self, key: &GameKey, id: &SnapshotId) -> Result<SnapshotDetail, ClientError> {
        let path = routes::GAME_SNAPSHOT
            .replace("{key}", &encode_segment(&key.to_string()))
            .replace("{snapshot_id}", &id.to_string());
        self.send_json(self.authed(Method::GET, &path)?).await
    }

    pub async fn fetch_blob(&self, hash: &Sha256) -> Result<Vec<u8>, ClientError> {
        let mut response = self
            .send(self.authed(Method::GET, &routes::BLOB.replace("{sha256}", &hash.to_hex()))?)
            .await?;
        let mut hasher = Sha256Hasher::new();
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(transport_error)? {
            self.count(chunk.len());
            hasher.update(&chunk);
            bytes.extend_from_slice(&chunk);
        }
        verify(hash, hasher.finalize())?;
        Ok(bytes)
    }

    pub async fn download_blob(&self, hash: &Sha256, dest: &Path) -> Result<u64, ClientError> {
        let mut response = self
            .send(self.authed(Method::GET, &routes::BLOB.replace("{sha256}", &hash.to_hex()))?)
            .await?;
        let context = format!("écriture de {}", dest.display());
        let mut file = tokio::fs::File::create(dest)
            .await
            .map_err(ClientError::io(context.clone()))?;
        let mut hasher = Sha256Hasher::new();
        let result = async {
            loop {
                match response.chunk().await {
                    Ok(Some(chunk)) => {
                        self.count(chunk.len());
                        hasher.update(&chunk);
                        file.write_all(&chunk).await.map_err(ClientError::io(context.clone()))?;
                    }
                    Ok(None) => break,
                    Err(error) => return Err(transport_error(error)),
                }
            }
            file.sync_all().await.map_err(ClientError::io(context.clone()))?;
            let size = hasher.bytes_hashed();
            verify(hash, hasher.finalize())?;
            Ok(size)
        }
        .await;
        if result.is_err() {
            drop(file);
            let _ = tokio::fs::remove_file(dest).await;
        }
        result
    }
}

fn verify(expected: &Sha256, actual: Sha256) -> Result<(), ClientError> {
    if actual == *expected {
        Ok(())
    } else {
        Err(ClientError::HashMismatch {
            expected: *expected,
            actual,
        })
    }
}

async fn check(response: Response) -> Result<Response, ClientError> {
    let status = response.status();
    if status.is_success() || status == StatusCode::NOT_MODIFIED {
        return Ok(response);
    }
    let bytes = response.bytes().await.unwrap_or_default();
    if status == StatusCode::CONFLICT
        && let Ok(conflict) = serde_json::from_slice::<ConflictBody>(&bytes)
        && conflict.code == ErrorCode::HeadMoved
    {
        return Err(ClientError::HeadMoved(Box::new(conflict.head)));
    }
    let body = serde_json::from_slice::<ErrorBody>(&bytes).unwrap_or_else(|_| {
        let text = String::from_utf8_lossy(&bytes);
        let code = match status.as_u16() {
            401 => ErrorCode::Unauthorized,
            403 => ErrorCode::Forbidden,
            404 => ErrorCode::NotFound,
            413 => ErrorCode::PayloadTooLarge,
            429 => ErrorCode::RateLimited,
            507 => ErrorCode::InsufficientStorage,
            500.. => ErrorCode::Internal,
            _ => ErrorCode::Unknown,
        };
        ErrorBody::new(code, text.chars().take(200).collect::<String>())
    });
    Err(ClientError::Api {
        status: status.as_u16(),
        body,
    })
}

async fn read_json<T: DeserializeOwned>(response: Response) -> Result<T, ClientError> {
    let bytes = response.bytes().await.map_err(transport_error)?;
    serde_json::from_slice(&bytes).map_err(|e| ClientError::Protocol(e.to_string()))
}

/// L'adresse du serveur n'a rien à faire dans les journaux ni dans un diagnostic qu'on envoie.
fn transport_error(error: reqwest::Error) -> ClientError {
    let error = error.without_url();
    let mut text = error.to_string();
    let mut source = std::error::Error::source(&error);
    while let Some(inner) = source {
        text.push_str(" : ");
        text.push_str(&inner.to_string());
        source = inner.source();
    }
    ClientError::Unreachable(text)
}

fn encode_segment(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b':') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_are_encoded() {
        assert_eq!(encode_segment("steam:504230"), "steam:504230");
        assert_eq!(encode_segment("epic:a b/c"), "epic:a%20b%2Fc");
        assert_eq!(encode_segment("é"), "%C3%A9");
    }
}
