//! Local Tailscale inventory with separate, opt-in online health checks.
use super::{PeerInfo, Registry, is_tailnet_or_loopback, safe_ip, service};
use crate::subprocess::SubprocessError;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    time::Duration,
};
use url::{Host, Url};

#[derive(Deserialize)]
struct Status {
    #[serde(rename = "BackendState")]
    state: String,
    #[serde(rename = "CurrentTailnet")]
    tailnet: Option<Tailnet>,
    #[serde(rename = "Self")]
    local: Option<Node>,
    #[serde(rename = "Peer")]
    peers: Option<BTreeMap<String, Node>>,
}

#[derive(Deserialize)]
struct Tailnet {
    #[serde(rename = "MagicDNSEnabled")]
    magic_dns: Option<bool>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Node {
    #[serde(rename = "ID")]
    id: String,
    public_key: String,
    host_name: String,
    #[serde(rename = "DNSName")]
    dns_name: String,
    #[serde(rename = "TailscaleIPs")]
    ips: Option<Vec<String>>,
    #[serde(rename = "OS")]
    os: String,
    online: bool,
}

impl Node {
    fn addresses(&self) -> impl Iterator<Item = IpAddr> + '_ {
        self.ips
            .iter()
            .flatten()
            .filter_map(|s| s.parse().ok())
            .filter(|ip: &IpAddr| safe_ip(*ip) && (!ip.is_loopback() || allow_loopback()))
    }

    fn dns(&self) -> Option<&str> {
        let name = self.dns_name.trim_end_matches('.');
        (name.contains('.') && name.parse::<IpAddr>().is_err() && is_tailnet_or_loopback(name))
            .then_some(name)
    }

    fn is_local(&self, key: &str, local: &Node) -> bool {
        (!local.id.is_empty() && self.id == local.id)
            || (!local.public_key.is_empty()
                && (local.public_key == key || local.public_key == self.public_key))
            || local
                .dns()
                .zip(self.dns())
                .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
            || self
                .addresses()
                .any(|ip| local.addresses().any(|own| ip == own))
    }
}

#[derive(Serialize)]
pub struct Candidate {
    pub host_name: String,
    pub dns_name: Option<String>,
    pub ipv4: Option<Ipv4Addr>,
    pub ipv6: Option<Ipv6Addr>,
    pub os: String,
    pub online: bool,
    pub url: String,
    pub suggested_name: String,
    pub registered_as: Option<String>,
    pub enabled: Option<bool>,
    #[serde(flatten)]
    pub check: Option<HealthCheck>,
}

impl Candidate {
    pub(super) fn matches_url(&self, url: &str) -> bool {
        let Ok(url) = Url::parse(url) else {
            return false;
        };
        match url.host() {
            Some(Host::Domain(host)) => self
                .dns_name
                .as_ref()
                .is_some_and(|dns| dns.eq_ignore_ascii_case(host)),
            Some(Host::Ipv4(ip)) => self.ipv4 == Some(ip),
            Some(Host::Ipv6(ip)) => self.ipv6 == Some(ip),
            None => false,
        }
    }
}

/// Keep names derived from remote machines out of unrelated credential namespaces.
pub fn token_variable(name: &str) -> String {
    let key = name.replace('-', "_").to_ascii_uppercase();
    format!("EIDX_PEER_{key}_TOKEN")
}

fn suggest(host: &str, taken: &mut HashSet<String>) -> String {
    let mut base = host
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    base.truncate(63);
    if base.is_empty() || base == "local" {
        base = "peer".into();
    }
    let mut name = base.clone();
    for n in 2.. {
        if taken.insert(name.clone()) {
            break;
        }
        let suffix = format!("-{n}");
        base.truncate(63 - suffix.len());
        name = format!("{base}{suffix}");
    }
    name
}

/// Read only the local daemon's status and match machine identities across DNS and IP aliases.
pub fn discover(registered: &[PeerInfo], port: u16) -> io::Result<Vec<Candidate>> {
    let output =
        service::tailscale(&["status", "--json"], Duration::from_secs(3)).map_err(|error| {
            io::Error::other(match error {
                SubprocessError::TimedOut(_) => {
                    "Tailscale timed out. Check the local daemon with tailscale status."
                }
                SubprocessError::Io(_) => {
                    "Cannot run Tailscale. Install the CLI or set EIDX_TAILSCALE_BIN."
                }
            })
        })?;
    let status: Status = serde_json::from_slice(&output.stdout).map_err(|_| {
        io::Error::other(if output.status.success() {
            "Invalid Tailscale JSON. Check tailscale status --json."
        } else {
            "Cannot read Tailscale status. Start Tailscale and check tailscale status."
        })
    })?;
    match status.state.as_str() {
        "Running" if output.status.success() => (),
        "NeedsLogin" => {
            return Err(io::Error::other(
                "Tailscale needs login. Sign in with tailscale up.",
            ));
        }
        "Stopped" => {
            return Err(io::Error::other(
                "Tailscale is stopped. Connect with tailscale up.",
            ));
        }
        _ => {
            return Err(io::Error::other(
                "Tailscale is unavailable. Check tailscale status.",
            ));
        }
    }
    Ok(candidates(status, registered, port))
}

fn candidates(status: Status, registered: &[PeerInfo], port: u16) -> Vec<Candidate> {
    let use_dns = status.tailnet.and_then(|t| t.magic_dns).unwrap_or(true);
    let mut rows = vec![];
    for (key, node) in status.peers.unwrap_or_default() {
        if status
            .local
            .as_ref()
            .is_some_and(|local| node.is_local(&key, local))
        {
            continue;
        }
        let mut ipv4 = None;
        let mut ipv6 = None;
        for ip in node.addresses() {
            match ip {
                IpAddr::V4(ip) => {
                    ipv4.get_or_insert(ip);
                }
                IpAddr::V6(ip) => {
                    ipv6.get_or_insert(ip);
                }
            }
        }
        let dns_name = node.dns().map(str::to_ascii_lowercase);
        let host = match (&dns_name, ipv4, ipv6) {
            (_, None, None) => continue,
            (Some(dns), _, _) if use_dns => dns.clone(),
            (_, Some(ip), _) => ip.to_string(),
            (_, _, Some(ip)) => format!("[{ip}]"),
        };
        let mut row = Candidate {
            host_name: node.host_name,
            dns_name,
            ipv4,
            ipv6,
            os: node.os,
            online: node.online,
            url: format!("http://{host}:{port}"),
            suggested_name: String::new(),
            registered_as: None,
            enabled: None,
            check: None,
        };
        if let Some(peer) = registered.iter().find(|p| row.matches_url(&p.url)) {
            row.registered_as = Some(peer.name.clone());
            row.enabled = Some(peer.enabled);
        }
        rows.push(row);
    }
    rows.sort_by_cached_key(|p| {
        (
            !p.online,
            p.registered_as.is_some(),
            p.host_name.to_ascii_lowercase(),
            p.url.clone(),
        )
    });
    let mut taken = registered.iter().map(|p| p.name.clone()).collect();
    for row in &mut rows {
        let host = if row.host_name.is_empty() {
            row.dns_name
                .as_deref()
                .unwrap_or_default()
                .split('.')
                .next()
                .unwrap_or_default()
        } else {
            &row.host_name
        };
        row.suggested_name = row
            .registered_as
            .clone()
            .unwrap_or_else(|| suggest(host, &mut taken));
    }
    rows
}

// Synthetic CLI fixtures can run a real PeerServer without a Tailnet interface.
// Release builds always exclude loopback, even when overriding the binary.
pub(super) fn allow_loopback() -> bool {
    cfg!(debug_assertions)
        && std::env::var_os("EIDX_TAILSCALE_BIN").is_some()
        && std::env::var("EIDX_ALLOW_LOOPBACK_PEERS").as_deref() == Ok("1")
}

#[derive(Serialize)]
pub struct HealthCheck {
    pub everyindex_ready: bool,
    pub version: Option<String>,
    pub read_only: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<&'static str>,
}

impl Registry {
    /// Read one registry snapshot. Only an explicit check probes online machines.
    pub fn discover(&self, port: u16, check: bool) -> io::Result<Vec<Candidate>> {
        let peers = self.load()?;
        let registered: Vec<_> = peers.iter().map(super::registry::Peer::info).collect();
        let mut rows = discover(&registered, port)?;
        if !check {
            return Ok(rows);
        }
        let workers = std::thread::available_parallelism().map_or(2, |n| n.get().max(2));
        let mut online: Vec<_> = rows.iter_mut().filter(|p| p.online).collect();
        let size = online.len().div_ceil(workers).max(1);
        std::thread::scope(|scope| {
            for chunk in online.chunks_mut(size) {
                let peers = &peers;
                scope.spawn(move || {
                    for row in chunk {
                        let result = super::client::discovery_health(&row.url, peers);
                        row.check = Some(match result {
                            Ok(health) => HealthCheck {
                                everyindex_ready: health.ok && health.read_only,
                                version: Some(health.version),
                                read_only: Some(health.read_only),
                                error: None,
                            },
                            Err(error) => HealthCheck {
                                everyindex_ready: false,
                                version: None,
                                read_only: None,
                                error: Some(error),
                            },
                        });
                    }
                });
            }
        });
        Ok(rows)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn disabled_magic_dns_prefers_ip_and_preserves_dns_registration_and_name_uniqueness() {
        let status = serde_json::from_value(json!({
            "BackendState":"Running",
            "CurrentTailnet":{"MagicDNSEnabled":false},
            "Self":{"PublicKey":"self"},
            "Peer":{
                "self":{"TailscaleIPs":["100.64.0.7"]},
                "a":{"HostName":"Work Mac","DNSName":"one.demo.ts.net.","TailscaleIPs":["100.64.0.1"],"Online":true},
                "b":{"HostName":"work-mac","TailscaleIPs":["100.64.0.2"],"Online":true},
                "c":{"HostName":"123","DNSName":"saved.demo.ts.net.","TailscaleIPs":["100.64.0.3"],"Online":true}
            }
        })).unwrap();
        let registered = PeerInfo {
            name: "work-mac".into(),
            url: "https://saved.demo.ts.net:8443".into(),
            enabled: true,
            token_env: None,
            token_stored: false,
        };
        let peers = candidates(status, &[registered], 8000);
        assert_eq!(peers.len(), 3);
        assert_eq!(peers[0].url, "http://100.64.0.1:8000");
        assert_eq!(peers[0].suggested_name, "work-mac-2");
        assert_eq!(peers[1].suggested_name, "work-mac-3");
        assert_eq!(peers[2].registered_as.as_deref(), Some("work-mac"));
        assert_eq!(peers[2].enabled, Some(true));
        assert_eq!(token_variable("123"), "EIDX_PEER_123_TOKEN");
        assert_eq!(token_variable("github"), "EIDX_PEER_GITHUB_TOKEN");
    }
}
