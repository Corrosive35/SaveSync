use std::fmt;
use std::net::{IpAddr, Ipv6Addr};

use savesync_core::api::DEFAULT_PORT;
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum AddressHost {
    Ip(IpAddr),
    Name(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ServerAddress {
    pub host: AddressHost,
    pub port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AddressError {
    #[error("indiquez l'adresse du serveur (par exemple tower ou 192.168.1.20)")]
    Empty,
    #[error("« {0} » n'est pas une adresse de serveur SaveSync (https:// attendu)")]
    Scheme(String),
    #[error("« {0} » n'est pas un nom ni une adresse IP valide")]
    Host(String),
    #[error("« {0} » n'est pas un numéro de port valide (1 à 65535)")]
    Port(String),
}

const MAX_HOST_LEN: usize = 253;
const MAX_LABEL_LEN: usize = 63;

impl ServerAddress {
    pub fn new(host: AddressHost, port: u16) -> Self {
        Self { host, port }
    }

    pub fn from_ip(ip: IpAddr, port: u16) -> Self {
        Self::new(AddressHost::Ip(ip), port)
    }

    pub fn parse(text: &str) -> Result<Self, AddressError> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(AddressError::Empty);
        }
        let mut rest = trimmed;
        if let Some(index) = rest.find("://") {
            let scheme = &rest[..index];
            // Le serveur ne parle que HTTPS : « http:// » saisi par habitude est corrigé.
            if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
                return Err(AddressError::Scheme(trimmed.to_owned()));
            }
            rest = &rest[index + 3..];
        }
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..end];
        if authority.is_empty() {
            return Err(AddressError::Empty);
        }

        let (host, port) = if let Some(inner) = authority.strip_prefix('[') {
            let (host, after) = inner
                .split_once(']')
                .ok_or_else(|| AddressError::Host(authority.to_owned()))?;
            let port = match after {
                "" => None,
                _ => Some(
                    after
                        .strip_prefix(':')
                        .ok_or_else(|| AddressError::Host(authority.to_owned()))?,
                ),
            };
            let ip: Ipv6Addr = host.parse().map_err(|_| AddressError::Host(host.to_owned()))?;
            (AddressHost::Ip(IpAddr::V6(ip)), port)
        } else if authority.matches(':').count() > 1 {
            let ip: Ipv6Addr = authority
                .parse()
                .map_err(|_| AddressError::Host(authority.to_owned()))?;
            (AddressHost::Ip(IpAddr::V6(ip)), None)
        } else {
            let (host, port) = match authority.split_once(':') {
                Some((host, port)) => (host, Some(port)),
                None => (authority, None),
            };
            (parse_host(host)?, port)
        };
        let port = match port {
            None => DEFAULT_PORT,
            Some(text) => match text.parse::<u16>() {
                Ok(port) if port != 0 => port,
                _ => return Err(AddressError::Port(text.to_owned())),
            },
        };
        Ok(Self { host, port })
    }

    pub fn base_url(&self) -> String {
        format!("https://{self}")
    }

    /// Tous les réseaux n'ont pas de DNS local : `tower` est aussi essayé en `tower.local`.
    pub fn candidates(&self) -> Vec<ServerAddress> {
        let mut all = vec![self.clone()];
        if let AddressHost::Name(name) = &self.host
            && !name.contains('.')
            && name != "localhost"
        {
            all.push(Self::new(AddressHost::Name(format!("{name}.local")), self.port));
        }
        all
    }
}

impl fmt::Display for ServerAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.host {
            AddressHost::Ip(IpAddr::V6(ip)) => write!(f, "[{ip}]:{}", self.port),
            AddressHost::Ip(ip) => write!(f, "{ip}:{}", self.port),
            AddressHost::Name(name) => write!(f, "{name}:{}", self.port),
        }
    }
}

fn parse_host(text: &str) -> Result<AddressHost, AddressError> {
    if let Ok(ip) = text.parse::<IpAddr>() {
        return Ok(AddressHost::Ip(ip));
    }
    let name = text.strip_suffix('.').unwrap_or(text).to_ascii_lowercase();
    let label_ok = |label: &str| {
        !label.is_empty()
            && label.len() <= MAX_LABEL_LEN
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    let all_digits = name.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    if name.is_empty() || name.len() > MAX_HOST_LEN || all_digits || !name.split('.').all(label_ok) {
        return Err(AddressError::Host(text.to_owned()));
    }
    Ok(AddressHost::Name(name))
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    fn name(host: &str, port: u16) -> ServerAddress {
        ServerAddress::new(AddressHost::Name(host.into()), port)
    }

    fn ip(text: &str, port: u16) -> ServerAddress {
        ServerAddress::from_ip(text.parse().unwrap(), port)
    }

    #[test]
    fn tolerant_forms() {
        let cases = [
            ("tower", name("tower", 7420)),
            ("  Tower.local  ", name("tower.local", 7420)),
            ("tower.local.", name("tower.local", 7420)),
            ("192.168.1.20", ip("192.168.1.20", 7420)),
            ("192.168.1.20:7420", ip("192.168.1.20", 7420)),
            ("192.168.1.20:8443", ip("192.168.1.20", 8443)),
            ("https://192.168.1.20:7420/", ip("192.168.1.20", 7420)),
            ("HTTPS://tower:9000/admin?x=1", name("tower", 9000)),
            ("http://tower", name("tower", 7420)),
            ("https://tower#web", name("tower", 7420)),
            ("[fe80::1]", ip("fe80::1", 7420)),
            ("[fe80::1]:7421", ip("fe80::1", 7421)),
            ("https://[::1]:7420/", ip("::1", 7420)),
            ("fd00::20", ip("fd00::20", 7420)),
            ("mon_nas", name("mon_nas", 7420)),
            ("localhost", name("localhost", 7420)),
        ];
        for (text, expected) in cases {
            assert_eq!(ServerAddress::parse(text), Ok(expected), "{text}");
        }
    }

    #[test]
    fn rejects_garbage() {
        assert_eq!(ServerAddress::parse("   "), Err(AddressError::Empty));
        assert_eq!(ServerAddress::parse("https://"), Err(AddressError::Empty));
        assert!(matches!(
            ServerAddress::parse("ftp://tower"),
            Err(AddressError::Scheme(_))
        ));
        assert!(matches!(ServerAddress::parse("tower:0"), Err(AddressError::Port(_))));
        assert!(matches!(
            ServerAddress::parse("tower:70000"),
            Err(AddressError::Port(_))
        ));
        assert!(matches!(ServerAddress::parse("tower:abc"), Err(AddressError::Port(_))));
        assert!(matches!(ServerAddress::parse("tow er"), Err(AddressError::Host(_))));
        assert!(matches!(ServerAddress::parse("-tower"), Err(AddressError::Host(_))));
        assert!(matches!(ServerAddress::parse("192.168.1"), Err(AddressError::Host(_))));
        assert!(matches!(
            ServerAddress::parse("192.168.1.300"),
            Err(AddressError::Host(_))
        ));
        assert!(matches!(ServerAddress::parse("[fe80::1"), Err(AddressError::Host(_))));
        assert!(matches!(ServerAddress::parse("[tower]"), Err(AddressError::Host(_))));
        assert!(matches!(ServerAddress::parse("a..b"), Err(AddressError::Host(_))));
    }

    #[test]
    fn urls_and_candidates() {
        assert_eq!(ip("192.168.1.20", 7420).base_url(), "https://192.168.1.20:7420");
        assert_eq!(ip("fe80::1", 7420).base_url(), "https://[fe80::1]:7420");
        assert_eq!(
            ServerAddress::from_ip(IpAddr::V4(Ipv4Addr::LOCALHOST), 1).to_string(),
            "127.0.0.1:1"
        );
        assert_eq!(
            name("tower", 7420).candidates(),
            vec![name("tower", 7420), name("tower.local", 7420)]
        );
        assert_eq!(name("tower.local", 7420).candidates().len(), 1);
        assert_eq!(name("localhost", 7420).candidates().len(), 1);
        assert_eq!(ip("10.0.0.2", 7420).candidates().len(), 1);
    }
}
