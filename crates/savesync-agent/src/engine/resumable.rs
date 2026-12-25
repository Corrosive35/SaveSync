use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use savesync_core::Sha256;
use savesync_core::api::{ErrorCode, ServerFeature, UploadSession};

use super::Engine;
use crate::client::{BlobUpload, ClientError};
use crate::state::PendingUpload;

const MIB: u64 = 1024 * 1024;
/// Un serveur mis à jour pendant que l'app tourne est vu au plus tard après ce délai.
pub(super) const FEATURE_RECHECK: Duration = Duration::from_secs(3600);
/// Une session perdue (serveur redémarré) est recréée, mais pas indéfiniment.
const MAX_NEW_SESSIONS: u32 = 2;

#[derive(Debug, Clone)]
pub struct UploadTuning {
    pub threshold: u64,
    pub chunk: u64,
    /// Pauses avant chaque nouvel essai après une coupure ; ensuite, la version attend en file.
    pub retry_pauses: Vec<Duration>,
}

impl Default for UploadTuning {
    fn default() -> Self {
        Self {
            threshold: 32 * MIB,
            chunk: 8 * MIB,
            retry_pauses: vec![Duration::from_secs(2), Duration::from_secs(5)],
        }
    }
}

enum Attempt {
    Done(BlobUpload),
    SessionLost(ClientError),
}

impl Engine {
    pub(crate) async fn wants_resumable(&self, size: u64) -> bool {
        if size < self.tuning.threshold {
            return false;
        }
        if let Some((supported, at)) = *self.resumable()
            && at.elapsed() < FEATURE_RECHECK
        {
            return supported;
        }
        match self.client.info().await {
            Ok(info) => {
                let supported = info.supports(ServerFeature::ResumableUploads);
                *self.resumable() = Some((supported, Instant::now()));
                supported
            }
            Err(_) => false,
        }
    }

    fn forget_resumable(&self) {
        *self.resumable() = Some((false, Instant::now()));
    }

    /// Jamais de blob faux : seule compte la vérification de l'empreinte par le serveur, à la fin.
    pub(crate) async fn send_resumable(
        &self,
        hash: &Sha256,
        path: &Path,
        size: u64,
    ) -> Result<BlobUpload, ClientError> {
        let mut pauses = self.tuning.retry_pauses.iter();
        let mut new_sessions = 0;
        loop {
            match self.attempt(hash, path, size).await {
                Ok(Attempt::Done(done)) => {
                    let _ = self.state.forget_pending_upload(hash);
                    return Ok(done);
                }
                Ok(Attempt::SessionLost(error)) => {
                    let _ = self.state.forget_pending_upload(hash);
                    new_sessions += 1;
                    if new_sessions > MAX_NEW_SESSIONS {
                        return Err(error);
                    }
                }
                Err(error) if error.is_unreachable() => match pauses.next() {
                    Some(pause) => tokio::time::sleep(*pause).await,
                    None => return Err(error),
                },
                Err(error) => {
                    if error.code() == Some(ErrorCode::HashMismatch) {
                        let _ = self.state.forget_pending_upload(hash);
                    }
                    return Err(error);
                }
            }
        }
    }

    async fn attempt(&self, hash: &Sha256, path: &Path, size: u64) -> Result<Attempt, ClientError> {
        let known = match self.state.pending_upload(hash) {
            Ok(Some(pending)) if pending.size == size => self.client.upload_status(&pending.id).await?,
            _ => None,
        };
        let mut session = match known {
            Some(session) => session,
            None => match self.client.create_upload(hash, size).await? {
                Some(session) => session,
                None => return Ok(Attempt::Done(BlobUpload::AlreadyPresent)),
            },
        };
        loop {
            self.remember(hash, &session);
            while session.offset < size {
                let length = self.tuning.chunk.min(size - session.offset);
                let bytes = read_chunk(path.to_path_buf(), session.offset, length).await?;
                match self.client.upload_chunk(&session.id, session.offset, bytes).await {
                    Ok(next) if next.offset > session.offset && next.offset <= size => session = next,
                    Ok(next) => {
                        return Err(ClientError::Protocol(format!(
                            "position d'envoi incohérente ({} puis {})",
                            session.offset, next.offset
                        )));
                    }
                    Err(ClientError::Api { body, .. })
                        if body.code == ErrorCode::UploadOffsetMismatch && body.offset.is_some_and(|o| o <= size) =>
                    {
                        session.offset = body.offset.unwrap_or_default();
                    }
                    Err(error) if error.code() == Some(ErrorCode::NotFound) => {
                        return Ok(Attempt::SessionLost(error));
                    }
                    Err(error) => return Err(error),
                }
                self.remember(hash, &session);
            }
            match self.client.complete_upload(&session.id).await {
                Ok(done) => return Ok(Attempt::Done(done)),
                Err(ClientError::Api { body, .. })
                    if body.code == ErrorCode::UploadOffsetMismatch && body.offset.is_some_and(|o| o < size) =>
                {
                    session.offset = body.offset.unwrap_or_default();
                }
                // Réponse perdue après une fin réussie : la nouvelle session dira que le blob est déjà là.
                Err(error) if error.code() == Some(ErrorCode::NotFound) => return Ok(Attempt::SessionLost(error)),
                Err(error) => return Err(error),
            }
        }
    }

    fn remember(&self, hash: &Sha256, session: &UploadSession) {
        let _ = self.state.save_pending_upload(
            hash,
            &PendingUpload {
                id: session.id,
                size: session.size,
                position: session.offset,
            },
        );
    }

    /// Le serveur a annoncé l'envoi par morceaux puis ne le connaît plus (retour à une ancienne version).
    pub(crate) fn resumable_unavailable(&self, error: &ClientError) -> bool {
        let route_missing = matches!(error, ClientError::Api { status: 404 | 405, .. });
        if route_missing {
            self.forget_resumable();
        }
        route_missing
    }
}

async fn read_chunk(path: PathBuf, offset: u64, length: u64) -> Result<Vec<u8>, ClientError> {
    let context = format!("lecture de {}", path.display());
    tokio::task::spawn_blocking(move || -> std::io::Result<Vec<u8>> {
        let mut file = std::fs::File::open(&path)?;
        file.seek(SeekFrom::Start(offset))?;
        let mut bytes = Vec::with_capacity(usize::try_from(length).unwrap_or(0));
        file.take(length).read_to_end(&mut bytes)?;
        if (bytes.len() as u64) < length {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "fichier plus court que prévu",
            ));
        }
        Ok(bytes)
    })
    .await
    .map_err(|e| ClientError::Protocol(e.to_string()))?
    .map_err(ClientError::io(context))
}
