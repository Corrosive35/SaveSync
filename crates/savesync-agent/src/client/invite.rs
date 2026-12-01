use reqwest::Method;
use savesync_core::api::{ErrorCode, InviteRequest, InviteResponse, routes};
use savesync_core::ids::{DeviceId, ServerId};
use savesync_core::invite::{InviteCode, InviteKey, proofs_match};
use savesync_core::pairing::{CertFingerprint, DeviceToken, PairingNonce};
use thiserror::Error;

use super::{ClientError, DeviceIdentity, ServerClient};

#[derive(Debug, Error)]
pub enum InviteError {
    #[error("le serveur ne connaît aucune invitation en cours avec ce code")]
    Refused,
    /// Jeton reçu mais preuve fausse : ce n'est pas le serveur qui a créé l'invitation, le jeton est oublié.
    #[error("ce serveur ne connaît pas cette invitation : ce n'est peut-être pas le vôtre")]
    NotProven,
    #[error("ce serveur ne connaît pas encore les invitations")]
    Unsupported,
    #[error(transparent)]
    Client(#[from] ClientError),
}

impl ServerClient {
    /// L'empreinte épinglée par ce client est celle que la preuve engage.
    pub async fn accept_invitation(
        &self,
        identity: &DeviceIdentity,
        code: &InviteCode,
        server: ServerId,
    ) -> Result<(DeviceId, DeviceToken), InviteError> {
        let derive = code.clone();
        let key = tokio::task::spawn_blocking(move || derive.derive_key(&server))
            .await
            .map_err(|e| ClientError::Protocol(e.to_string()))?;
        let nonce = PairingNonce::generate().map_err(|e| ClientError::Protocol(format!("aléa du système : {e}")))?;
        let request = InviteRequest {
            device_name: identity.name.clone(),
            platform: identity.platform,
            app_version: identity.app_version.clone(),
            client_nonce: nonce,
            proof: key.client_proof(&self.fingerprint, &nonce),
        };
        let response: InviteResponse = match self
            .send_json(self.request(Method::POST, routes::INVITE).json(&request))
            .await
        {
            Ok(response) => response,
            Err(error) => {
                return Err(match error.code() {
                    Some(ErrorCode::PairingRejected) => InviteError::Refused,
                    Some(ErrorCode::NotFound) => InviteError::Unsupported,
                    _ => InviteError::Client(error),
                });
            }
        };
        proven(&key, &self.fingerprint, &nonce, response)
    }
}

fn proven(
    key: &InviteKey,
    fingerprint: &CertFingerprint,
    nonce: &PairingNonce,
    response: InviteResponse,
) -> Result<(DeviceId, DeviceToken), InviteError> {
    let expected = key.server_proof(fingerprint, nonce, &response.device_id);
    if !proofs_match(&expected, &response.server_proof) {
        return Err(InviteError::NotProven);
    }
    Ok((response.device_id, response.token))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_that_does_not_know_the_code_is_not_trusted() {
        let key = "7K3QD-M9XAB"
            .parse::<InviteCode>()
            .unwrap()
            .derive_key(&ServerId::generate());
        let fingerprint = CertFingerprint::from_der(b"serveur vu");
        let nonce = PairingNonce::from_bytes([5; 32]);
        let device = DeviceId::generate();
        let answer = |server_proof| InviteResponse {
            device_id: device,
            token: DeviceToken::from_bytes([9; 32]),
            server_proof,
        };
        let genuine = key.server_proof(&fingerprint, &nonce, &device);
        assert_eq!(proven(&key, &fingerprint, &nonce, answer(genuine)).unwrap().0, device);

        let other_key = "7K3QD-M9XAC"
            .parse::<InviteCode>()
            .unwrap()
            .derive_key(&ServerId::generate());
        let guesses = [
            savesync_core::Sha256::digest(b"au hasard"),
            other_key.server_proof(&fingerprint, &nonce, &device),
            key.server_proof(&CertFingerprint::from_der(b"autre"), &nonce, &device),
            key.server_proof(&fingerprint, &PairingNonce::from_bytes([6; 32]), &device),
            key.server_proof(&fingerprint, &nonce, &DeviceId::generate()),
            key.client_proof(&fingerprint, &nonce),
        ];
        for guess in guesses {
            assert!(matches!(
                proven(&key, &fingerprint, &nonce, answer(guess)),
                Err(InviteError::NotProven)
            ));
        }
    }
}
