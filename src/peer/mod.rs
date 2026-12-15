//! One-hop, read-only search and Peek across Owner-configured machines (ADR 0016).

mod client;
pub mod discover;
mod protocol;
mod registry;
mod server;
pub mod service;

pub(crate) use client::enabled;
pub use client::{FederatedSearch, PeerStatus, PeerWarning, peek, search};
pub use protocol::{Health, Status};
pub use registry::{PeerInfo, RegistrationPlan, Registry};
pub use server::PeerServer;

use std::net::IpAddr;

fn safe_ip(ip: IpAddr) -> bool {
    ip.is_loopback()
        || match ip {
            IpAddr::V4(v4) => matches!(v4.octets(), [100, 64..=127, _, _]),
            IpAddr::V6(v6) => v6.segments()[..3] == [0xfd7a, 0x115c, 0xa1e0],
        }
}

/// Check an unbracketed IP or DNS name. Connections also check the resolved addresses.
pub fn is_tailnet_or_loopback(host: &str) -> bool {
    if let Ok(ip) = host.parse() {
        return safe_ip(ip);
    }
    host.eq_ignore_ascii_case("localhost")
        || (host.len() <= 253
            && host.to_ascii_lowercase().ends_with(".ts.net")
            && host.split('.').all(|label| {
                (1..=63).contains(&label.len())
                    && !label.starts_with('-')
                    && !label.ends_with('-')
                    && label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            }))
}

fn valid_name(name: &str) -> bool {
    name != "local"
        && (1..=63).contains(&name.len())
        && name.bytes().enumerate().all(|(i, b)| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || (i > 0 && matches!(b, b'_' | b'-'))
        })
}

/// The suffix is opaque. In particular the second slash of an absolute path is significant.
pub fn format_peer_locator(peer: &str, locator: &str) -> String {
    format!("peer://{peer}/{locator}")
}

pub fn parse_peer_locator(locator: &str) -> Option<(&str, &str)> {
    let (name, remote) = locator.strip_prefix("peer://")?.split_once('/')?;
    (valid_name(name) && !remote.is_empty() && !remote.starts_with("peer://"))
        .then_some((name, remote))
}

fn check_token(token: &str) -> Result<(), &'static str> {
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err("expected a non-empty bearer token without whitespace");
    }
    Ok(())
}
