use std::time::Duration;

use reqwest::Method;
use savesync_core::api::{
    MAX_DISPLAY_NAME_LEN, PAIRING_POLL_INTERVAL_MS, PairConfirmRequest, PairRequest, PairResponse, PairStatus,
    Platform, routes,
};
use savesync_core::ids::{DeviceId, PairingRequestId};
use savesync_core::pairing::{DeviceToken, PairingNonce, VerificationCode};
use savesync_core::time::UnixMillis;

use super::{ClientError, ServerClient};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceIdentity {
    pub name: String,
    pub platform: Platform,
    pub app_version: String,
}

impl DeviceIdentity {
    pub fn current() -> Self {
        Self {
            name: clean_display_name(&host_name()).unwrap_or_else(|| "Appareil SaveSync".into()),
            platform: current_platform(),
            app_version: env!("CARGO_PKG_VERSION").into(),
        }
    }

    pub fn with_name(mut self, name: &str) -> Self {
        if let Some(name) = clean_display_name(name) {
            self.name = name;
        }
        self
    }
}

pub fn clean_display_name(name: &str) -> Option<String> {
    let cleaned: String = name
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_DISPLAY_NAME_LEN)
        .collect();
    let cleaned = cleaned.trim().to_owned();
    (!cleaned.is_empty()).then_some(cleaned)
}

fn host_name() -> String {
    #[cfg(windows)]
    {
        std::env::var("COMPUTERNAME").unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        std::fs::read_to_string("/proc/sys/kernel/hostname")
            .or_else(|_| std::fs::read_to_string("/etc/hostname"))
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_default()
    }
}

fn current_platform() -> Platform {
    if cfg!(windows) {
        Platform::Windows
    } else if cfg!(target_os = "linux") {
        let os_release = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
        if os_release.lines().any(|line| line.trim() == "ID=steamos") {
            Platform::SteamOs
        } else {
            Platform::Linux
        }
    } else if cfg!(target_os = "macos") {
        Platform::MacOs
    } else {
        Platform::Unknown
    }
}

/// Le code est calculé avec l'empreinte épinglée par ce client : un intermédiaire donnerait un autre code.
#[derive(Debug, Clone)]
pub struct PendingPairing {
    pub request_id: PairingRequestId,
    pub code: VerificationCode,
    pub expires_at_ms: UnixMillis,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingOutcome {
    Approved { device_id: DeviceId, token: DeviceToken },
    Rejected,
    Expired,
}

impl ServerClient {
    pub async fn start_pairing(&self, identity: &DeviceIdentity) -> Result<PendingPairing, ClientError> {
        let nonce = PairingNonce::generate().map_err(|e| ClientError::Protocol(format!("aléa du système : {e}")))?;
        let request = PairRequest {
            device_name: identity.name.clone(),
            platform: identity.platform,
            app_version: identity.app_version.clone(),
            nonce_commitment: nonce.commitment(),
        };
        let response: PairResponse = self
            .send_json(self.request(Method::POST, routes::PAIR).json(&request))
            .await?;
        let path = routes::PAIR_CONFIRM.replace("{request_id}", &response.request_id.to_string());
        let status: PairStatus = self
            .send_json(
                self.request(Method::POST, &path)
                    .json(&PairConfirmRequest { client_nonce: nonce }),
            )
            .await?;
        let expires_at_ms = match status {
            PairStatus::Pending { expires_at_ms } => expires_at_ms,
            other => return Err(ClientError::Protocol(format!("appairage : état {other:?}"))),
        };
        Ok(PendingPairing {
            request_id: response.request_id,
            code: VerificationCode::derive(&self.fingerprint, &nonce, &response.server_nonce),
            expires_at_ms,
        })
    }

    pub async fn pairing_status(&self, request_id: &PairingRequestId) -> Result<PairStatus, ClientError> {
        let path = routes::PAIR_STATUS.replace("{request_id}", &request_id.to_string());
        self.send_json(self.request(Method::GET, &path)).await
    }

    pub async fn wait_for_approval(&self, pending: &PendingPairing) -> Result<PairingOutcome, ClientError> {
        self.wait_for_approval_every(pending, Duration::from_millis(PAIRING_POLL_INTERVAL_MS as u64))
            .await
    }

    pub async fn wait_for_approval_every(
        &self,
        pending: &PendingPairing,
        interval: Duration,
    ) -> Result<PairingOutcome, ClientError> {
        loop {
            match self.pairing_status(&pending.request_id).await {
                Ok(PairStatus::Approved { device_id, token }) => {
                    return Ok(PairingOutcome::Approved { device_id, token });
                }
                Ok(PairStatus::Rejected) => return Ok(PairingOutcome::Rejected),
                Ok(PairStatus::Expired) => return Ok(PairingOutcome::Expired),
                Ok(PairStatus::Pending { .. } | PairStatus::AwaitingConfirmation { .. }) => {}
                Ok(PairStatus::Unknown) => return Err(ClientError::Protocol("état d'appairage inconnu".into())),
                Err(error) if error.is_unreachable() => {}
                Err(error) => return Err(error),
            }
            if UnixMillis::now() > pending.expires_at_ms {
                return Ok(PairingOutcome::Expired);
            }
            tokio::time::sleep(interval).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_cleaned() {
        assert_eq!(clean_display_name("  PC Salon\n"), Some("PC Salon".into()));
        assert_eq!(clean_display_name("\t\n"), None);
        assert_eq!(
            clean_display_name(&"x".repeat(300)).unwrap().chars().count(),
            MAX_DISPLAY_NAME_LEN
        );
        let identity = DeviceIdentity::current();
        assert!(!identity.name.is_empty());
        assert_eq!(identity.with_name("Deck").name, "Deck");
    }
}
