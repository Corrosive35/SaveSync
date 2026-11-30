use std::io;

use savesync_core::Sha256;
use savesync_core::api::{ErrorBody, ErrorCode, SnapshotSummary};
use savesync_core::pairing::CertFingerprint;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("serveur injoignable ({0})")]
    Unreachable(String),
    #[error(
        "le certificat du serveur a changé : ce n'est peut-être plus votre serveur. Si vous l'avez réinstallé, \
         reliez à nouveau cet appareil (empreinte attendue {expected}, reçue {seen})"
    )]
    FingerprintMismatch {
        expected: CertFingerprint,
        seen: CertFingerprint,
    },
    #[error("ce serveur utilise une version de SaveSync incompatible (API {0})")]
    IncompatibleApi(u32),
    #[error("le serveur a refusé la requête (HTTP {status}, {code:?}) : {message}", code = .body.code, message = .body.message)]
    Api { status: u16, body: ErrorBody },
    #[error("la version actuelle du jeu a changé sur le serveur (n° {})", .0.seq)]
    HeadMoved(Box<SnapshotSummary>),
    #[error("réponse inattendue du serveur : {0}")]
    Protocol(String),
    #[error("fichier reçu abîmé : empreinte {actual} au lieu de {expected}")]
    HashMismatch { expected: Sha256, actual: Sha256 },
    #[error("{context} : {source}")]
    Io {
        context: String,
        #[source]
        source: io::Error,
    },
    #[error("cet appareil n'est relié à aucun serveur")]
    NotLinked,
}

impl ClientError {
    pub fn io(context: impl Into<String>) -> impl FnOnce(io::Error) -> Self {
        let context = context.into();
        move |source| Self::Io { context, source }
    }

    pub fn code(&self) -> Option<ErrorCode> {
        match self {
            Self::Api { body, .. } => Some(body.code),
            Self::HeadMoved(_) => Some(ErrorCode::HeadMoved),
            _ => None,
        }
    }

    pub fn is_unreachable(&self) -> bool {
        matches!(self, Self::Unreachable(_))
    }

    pub fn is_temporary(&self) -> bool {
        match self {
            Self::Unreachable(_) => true,
            Self::Api { status, body } => {
                *status >= 500
                    || matches!(
                        body.code,
                        ErrorCode::RateLimited | ErrorCode::InsufficientStorage | ErrorCode::Internal
                    )
            }
            _ => false,
        }
    }

    /// Un refus de droits (403) ne demande jamais de relier l'appareil.
    pub fn needs_user(&self) -> bool {
        matches!(
            self,
            Self::FingerprintMismatch { .. } | Self::IncompatibleApi(_) | Self::NotLinked
        ) || self.code() == Some(ErrorCode::Unauthorized)
    }

    pub fn is_forbidden(&self) -> bool {
        self.code() == Some(ErrorCode::Forbidden)
    }
}
