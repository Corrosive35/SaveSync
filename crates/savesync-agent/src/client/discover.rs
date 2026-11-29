use std::collections::BTreeMap;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent};
use savesync_core::api::MDNS_SERVICE_TYPE;
use savesync_core::api::mdns::TxtRecord;
use thiserror::Error;

use super::ServerAddress;

pub const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);
const SETTLE: Duration = Duration::from_millis(1200);

/// Annonce non authentifiée : jamais une preuve d'identité, seul l'appairage l'est.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredServer {
    pub name: String,
    pub host_name: String,
    pub addresses: Vec<IpAddr>,
    pub port: u16,
    pub txt: Option<TxtRecord>,
}

impl DiscoveredServer {
    pub fn address(&self) -> Option<ServerAddress> {
        self.addresses.first().map(|ip| ServerAddress::from_ip(*ip, self.port))
    }

    pub fn all_addresses(&self) -> Vec<ServerAddress> {
        self.addresses
            .iter()
            .map(|ip| ServerAddress::from_ip(*ip, self.port))
            .collect()
    }
}

#[derive(Debug, Error)]
pub enum DiscoveryError {
    #[error("recherche sur le réseau local impossible : {0}")]
    Daemon(String),
}

pub async fn discover(timeout: Duration) -> Result<Vec<DiscoveredServer>, DiscoveryError> {
    tokio::task::spawn_blocking(move || browse(timeout))
        .await
        .map_err(|e| DiscoveryError::Daemon(e.to_string()))?
}

fn browse(timeout: Duration) -> Result<Vec<DiscoveredServer>, DiscoveryError> {
    let daemon = ServiceDaemon::new().map_err(|e| DiscoveryError::Daemon(e.to_string()))?;
    let receiver = daemon
        .browse(MDNS_SERVICE_TYPE)
        .map_err(|e| DiscoveryError::Daemon(e.to_string()))?;
    let started = Instant::now();
    let mut deadline = started + timeout;
    let mut found: BTreeMap<String, DiscoveredServer> = BTreeMap::new();
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        match receiver.recv_timeout(deadline - now) {
            Ok(ServiceEvent::ServiceResolved(service)) => {
                let addresses = order_addresses(service.get_addresses().iter().map(|ip| ip.to_ip_addr()));
                if addresses.is_empty() {
                    continue;
                }
                let txt = TxtRecord::from_properties(
                    service
                        .get_properties()
                        .iter()
                        .map(|property| (property.key(), property.val_str())),
                )
                .ok();
                let fullname = service.get_fullname().to_owned();
                let name = mdns_sd::instance_name_unescaped(&fullname);
                let server = DiscoveredServer {
                    name,
                    host_name: service.get_hostname().trim_end_matches('.').to_owned(),
                    addresses,
                    port: service.get_port(),
                    txt,
                };
                let key = server.txt.as_ref().map_or(fullname, |txt| txt.server_id.to_string());
                found.insert(key, server);
                deadline = deadline.min(Instant::now() + SETTLE);
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = daemon.stop_browse(MDNS_SERVICE_TYPE);
    if let Ok(status) = daemon.shutdown() {
        let _ = status.recv_timeout(Duration::from_millis(500));
    }
    let mut servers: Vec<DiscoveredServer> = found.into_values().collect();
    servers.sort_by_key(|server| server.name.to_lowercase());
    Ok(servers)
}

/// Une adresse IPv6 de lien local demande un identifiant d'interface, inutilisable dans une URL.
fn order_addresses(addresses: impl IntoIterator<Item = IpAddr>) -> Vec<IpAddr> {
    let mut usable: Vec<IpAddr> = addresses
        .into_iter()
        .filter(|ip| match ip {
            IpAddr::V4(v4) => !v4.is_unspecified() && !v4.is_link_local(),
            IpAddr::V6(v6) => !v6.is_unspecified() && !v6.is_unicast_link_local(),
        })
        .collect();
    usable.sort_by_key(|ip| (ip.is_ipv6(), ip.is_loopback(), *ip));
    usable.dedup();
    usable
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_prefer_ipv4() {
        let ips: Vec<IpAddr> = [
            "fe80::1",
            "fd00::5",
            "192.168.1.20",
            "169.254.3.4",
            "127.0.0.1",
            "10.0.0.2",
        ]
        .iter()
        .map(|t| t.parse().unwrap())
        .collect();
        let ordered = order_addresses(ips);
        let text: Vec<String> = ordered.iter().map(ToString::to_string).collect();
        assert_eq!(text, ["10.0.0.2", "192.168.1.20", "127.0.0.1", "fd00::5"]);
    }

    #[test]
    fn first_address_is_used() {
        let server = DiscoveredServer {
            name: "Tower".into(),
            host_name: "tower.local".into(),
            addresses: vec!["192.168.1.20".parse().unwrap()],
            port: 7420,
            txt: None,
        };
        assert_eq!(server.address().unwrap().base_url(), "https://192.168.1.20:7420");
    }
}
