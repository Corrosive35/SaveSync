use std::sync::Arc;

use savesync_agent::client::{
    self, ClientError, DISCOVERY_TIMEOUT, DeviceIdentity, InviteError, Probe, ServerAddress, ServerClient,
};
use savesync_core::api::{ErrorCode, ServerFeature};
use savesync_core::invite::{InviteCode, InviteLink, LINK_PREFIX};
use savesync_core::pairing::CertFingerprint;
use serde::Serialize;

use super::Agent;

pub const UNREADABLE: &str = "Ce n'est ni un lien ni un code d'invitation SaveSync. Le code compte 10 lettres et \
     chiffres, par exemple 7K3QD-M9XAB.";
pub const NO_SERVER: &str = "Aucun serveur SaveSync trouvé sur le réseau. Vérifiez que cet appareil est sur le même \
     réseau que le serveur, ou collez le lien complet de l'invitation.";
pub const LINK_UNREACHABLE: &str = "Le serveur de cette invitation ne répond pas. Vérifiez que cet appareil est sur le \
     même réseau que lui, puis réessayez.";
pub const REFUSED: &str = "Cette invitation n'est plus valable : elle a expiré, déjà servi ou été révoquée. Créez-en \
     une nouvelle dans l'interface web du serveur.";
pub const NOT_PROVEN: &str = "Le serveur trouvé ne connaît pas cette invitation : ce n'est peut-être pas le vôtre. \
     Cet appareil n'y a pas été relié.";
pub const WRONG_SERVER: &str = "Le serveur trouvé à l'adresse de l'invitation n'est pas celui qui l'a créée : cet \
     appareil n'y a pas été relié.";
pub const UNSUPPORTED: &str = "Ce serveur ne connaît pas encore les invitations : mettez-le à jour, ou reliez cet \
     appareil avec le code de vérification.";
pub const RATE_LIMITED: &str = "Trop d'essais : réessayez dans quelques minutes.";
pub const REPLACE_UNCONFIRMED: &str = "Cet appareil est déjà relié à un serveur : confirmez d'abord le changement de \
     serveur.";
/// Un lien peut venir d'une page web : rien de démesuré n'est gardé ni analysé.
pub const MAX_TEXT_LEN: usize = 2048;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InviteDone {
    pub server_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InvitePreview {
    pub is_link: bool,
    pub server: Option<String>,
}

enum Invitation {
    Link(InviteLink),
    Code(InviteCode),
}

fn parse(text: &str) -> Result<Invitation, &'static str> {
    if text.len() > MAX_TEXT_LEN {
        return Err(UNREADABLE);
    }
    let text = text.trim();
    let looks_like_link = text
        .get(..LINK_PREFIX.len())
        .is_some_and(|p| p.eq_ignore_ascii_case(LINK_PREFIX))
        || text.contains("://");
    if looks_like_link {
        return text.parse().map(Invitation::Link).map_err(|_| UNREADABLE);
    }
    text.parse().map(Invitation::Code).map_err(|_| UNREADABLE)
}

/// Rien n'est contacté : seulement de quoi montrer à l'utilisateur ce qu'il s'apprête à faire.
pub fn preview(text: &str) -> Result<InvitePreview, String> {
    Ok(match parse(text)? {
        Invitation::Link(link) => InvitePreview {
            is_link: true,
            server: link.server,
        },
        Invitation::Code(_) => InvitePreview {
            is_link: false,
            server: None,
        },
    })
}

/// Du plus parlant au moins parlant : c'est le message gardé quand aucun serveur n'a accepté.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Miss {
    Unreachable,
    Other,
    Unsupported,
    WrongServer,
    RateLimited,
    NotProven,
    Refused,
}

impl Miss {
    fn text(self, link: bool) -> &'static str {
        match self {
            Self::Unreachable | Self::Other if link => LINK_UNREACHABLE,
            Self::Unreachable | Self::Other => NO_SERVER,
            Self::Unsupported => UNSUPPORTED,
            Self::WrongServer => WRONG_SERVER,
            Self::RateLimited => RATE_LIMITED,
            Self::NotProven => NOT_PROVEN,
            Self::Refused => REFUSED,
        }
    }

    fn of(error: &InviteError) -> Self {
        match error {
            InviteError::Refused => Self::Refused,
            InviteError::NotProven => Self::NotProven,
            InviteError::Unsupported => Self::Unsupported,
            InviteError::Client(error) => Self::of_client(error),
        }
    }

    fn of_client(error: &ClientError) -> Self {
        match error {
            ClientError::Unreachable(_) => Self::Unreachable,
            ClientError::FingerprintMismatch { .. } => Self::WrongServer,
            other if other.code() == Some(ErrorCode::RateLimited) => Self::RateLimited,
            _ => Self::Other,
        }
    }
}

impl Agent {
    /// Sans approbation : la preuve du serveur (ou l'empreinte du lien) tient lieu de code de vérification.
    pub async fn accept_invitation(
        self: &Arc<Self>,
        text: &str,
        device_name: Option<String>,
        replace_server: bool,
    ) -> Result<InviteDone, String> {
        let invitation = parse(text)?;
        if self.is_linked() && !replace_server {
            return Err(REPLACE_UNCONFIRMED.into());
        }
        let identity = match device_name.as_deref() {
            Some(name) => DeviceIdentity::current().with_name(name),
            None => DeviceIdentity::current(),
        };
        let (code, expected, direct) = match &invitation {
            Invitation::Link(link) => {
                let direct = link
                    .server
                    .as_deref()
                    .and_then(|s| ServerAddress::parse(s).ok())
                    .map(|a| a.candidates())
                    .unwrap_or_default();
                (link.code.clone(), Some(link.fingerprint), direct)
            }
            Invitation::Code(code) => (code.clone(), None, Vec::new()),
        };
        let mut worst: Option<Miss> = None;
        for address in &direct {
            match self.try_invitation(address, &code, expected, &identity).await {
                Ok(result) => return result,
                Err(miss) => worst = worst.max(Some(miss)),
            }
        }
        if worst != Some(Miss::Refused) {
            let found = client::discover(DISCOVERY_TIMEOUT).await.unwrap_or_default();
            for server in found {
                let announced = server.txt.as_ref().map(|txt| txt.fingerprint);
                if expected.is_some() && announced.is_some() && announced != expected {
                    continue;
                }
                for address in server.all_addresses() {
                    match self.try_invitation(&address, &code, expected, &identity).await {
                        Ok(result) => return result,
                        Err(Miss::Unreachable) => continue,
                        Err(miss) => {
                            worst = worst.max(Some(miss));
                            break;
                        }
                    }
                }
            }
        }
        let link = matches!(invitation, Invitation::Link(_));
        Err(worst.unwrap_or(Miss::Unreachable).text(link).into())
    }

    /// `Err` : essayer un autre serveur ; `Ok(Err)` : relié côté serveur, mais impossible de le garder ici.
    async fn try_invitation(
        self: &Arc<Self>,
        address: &ServerAddress,
        code: &InviteCode,
        expected: Option<CertFingerprint>,
        identity: &DeviceIdentity,
    ) -> Result<Result<InviteDone, String>, Miss> {
        let found: Probe = client::probe(address).await.map_err(|e| Miss::of_client(&e))?;
        if expected.is_some_and(|fp| fp != found.fingerprint) {
            return Err(Miss::WrongServer);
        }
        if !found.info.supports(ServerFeature::Invitations) {
            return Err(Miss::Unsupported);
        }
        let client = ServerClient::from_probe(&found).map_err(|e| Miss::of_client(&e))?;
        let (device_id, token) = client
            .accept_invitation(identity, code, found.info.server_id)
            .await
            .map_err(|e| Miss::of(&e))?;
        self.stop_watch();
        self.cancel_pairing();
        Ok(self
            .finish_link(&found, identity, device_id, token)
            .await
            .map(|()| InviteDone {
                server_name: found.info.name.clone(),
            }))
    }
}

#[cfg(test)]
mod tests;
