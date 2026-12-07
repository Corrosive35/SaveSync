use reqwest::header::CONTENT_TYPE;
use reqwest::{Method, StatusCode};
use savesync_core::api::{CreateUploadRequest, ErrorCode, UPLOAD_OFFSET_HEADER, UploadSession, routes};
use savesync_core::{Sha256, UploadId};

use super::{BlobUpload, ClientError, ServerClient, read_json};

fn session_path(route: &str, id: &UploadId) -> String {
    route.replace("{upload_id}", &id.to_string())
}

impl ServerClient {
    /// `None` : le serveur a déjà ce contenu.
    pub async fn create_upload(&self, hash: &Sha256, size: u64) -> Result<Option<UploadSession>, ClientError> {
        let request = self
            .authed(Method::POST, routes::UPLOADS)?
            .json(&CreateUploadRequest { sha256: *hash, size });
        let response = self.send(request).await?;
        if response.status() == StatusCode::NO_CONTENT {
            return Ok(None);
        }
        read_json(response).await.map(Some)
    }

    /// `None` : session inconnue (expirée, ou perdue au redémarrage du serveur).
    pub async fn upload_status(&self, id: &UploadId) -> Result<Option<UploadSession>, ClientError> {
        let request = self.authed(Method::GET, &session_path(routes::UPLOAD, id))?;
        match self.send_json(request).await {
            Ok(session) => Ok(Some(session)),
            Err(error) if error.code() == Some(ErrorCode::NotFound) => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub async fn upload_chunk(&self, id: &UploadId, offset: u64, bytes: Vec<u8>) -> Result<UploadSession, ClientError> {
        let request = self
            .authed(Method::PATCH, &session_path(routes::UPLOAD, id))?
            .header(UPLOAD_OFFSET_HEADER, offset)
            .header(CONTENT_TYPE, "application/octet-stream")
            .body(bytes);
        self.send_json(request).await
    }

    pub async fn complete_upload(&self, id: &UploadId) -> Result<BlobUpload, ClientError> {
        let request = self.authed(Method::POST, &session_path(routes::UPLOAD_COMPLETE, id))?;
        let response = self.send(request).await?;
        Ok(match response.status() {
            StatusCode::CREATED => BlobUpload::Stored,
            _ => BlobUpload::AlreadyPresent,
        })
    }

    pub async fn abandon_upload(&self, id: &UploadId) -> Result<(), ClientError> {
        let request = self.authed(Method::DELETE, &session_path(routes::UPLOAD, id))?;
        match self.send(request).await {
            Ok(_) => Ok(()),
            Err(error) if error.code() == Some(ErrorCode::NotFound) => Ok(()),
            Err(error) => Err(error),
        }
    }
}
