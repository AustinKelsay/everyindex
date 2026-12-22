//! Shared transport for on-host model requests. Never echo a URL, input, or response body.
use serde::de::DeserializeOwned;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use url::{Host, Url};

pub(crate) const PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Parse once and send only the canonical serialization, avoiding differences between URL parsers.
pub fn local_model_url(raw: &str) -> Result<Url, &'static str> {
    const INVALID: &str = "expected an HTTP(S) loopback URL (127.0.0.1, [::1] or localhost) without credentials or a fragment";
    if raw.chars().any(|c| c.is_control() || c.is_whitespace())
        || raw
            .split_once("://")
            .and_then(|(_, rest)| rest.split(['/', '?', '#']).next())
            .is_some_and(|authority| authority.contains('@'))
    {
        return Err(INVALID);
    }
    let url = Url::parse(raw).map_err(|_| INVALID)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
        || url.port() == Some(0)
        || !matches!(
            url.host(),
            Some(
                Host::Domain("localhost")
                    | Host::Ipv4(Ipv4Addr::LOCALHOST)
                    | Host::Ipv6(Ipv6Addr::LOCALHOST)
            )
        )
    {
        return Err(INVALID);
    }
    Ok(url)
}

// Preserve the HTTP Host header and TLS server name without trusting DNS or /etc/hosts.
#[derive(Debug)]
struct Loopback;

fn resolve_loopback_addrs(uri: &ureq::http::Uri) -> Result<Vec<SocketAddr>, ureq::Error> {
    let port = uri
        .port_u16()
        .unwrap_or(if uri.scheme_str() == Some("https") {
            443
        } else {
            80
        });
    match uri.host() {
        Some("127.0.0.1") => Ok(vec![SocketAddr::from((Ipv4Addr::LOCALHOST, port))]),
        Some("[::1]") => Ok(vec![SocketAddr::from((Ipv6Addr::LOCALHOST, port))]),
        Some("localhost") => Ok(vec![
            SocketAddr::from((Ipv4Addr::LOCALHOST, port)),
            SocketAddr::from((Ipv6Addr::LOCALHOST, port)),
        ]),
        _ => Err(ureq::Error::HostNotFound),
    }
}

impl Resolver for Loopback {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        _: &ureq::config::Config,
        _: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let mut addresses = self.empty();
        for addr in resolve_loopback_addrs(uri)? {
            addresses.push(addr);
        }
        Ok(addresses)
    }
}

pub(crate) fn agent(timeout: Duration) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .timeout_global(Some(timeout))
        .build();
    ureq::Agent::with_parts(config, DefaultConnector::default(), Loopback)
}

pub(crate) struct Endpoint {
    pub url: Url,
    agent: ureq::Agent,
    omlx_auth: bool,
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum RequestError {
    #[error("local model server unavailable or timed out")]
    Unavailable,
    #[error("local model server returned HTTP {0}")]
    Status(u16),
    #[error("check local oMLX settings, API key and loopback port")]
    OmlxSettings,
    #[error("invalid or oversized local model response")]
    Invalid,
}

/// Read at request time so long-running MCP servers pick up key rotation.
/// Never store the secret in a URL, a diagnostic, or the Catalog.
fn omlx_authorization(url: &Url) -> Option<ureq::http::HeaderValue> {
    let home = std::env::home_dir()?;
    let bytes = std::fs::read(home.join(".omlx/settings.json")).ok()?;
    let settings: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let server = &settings["server"];
    if server["host"].as_str()? != "127.0.0.1"
        || server["port"].as_u64()? != u64::from(url.port_or_known_default()?)
    {
        return None;
    }
    let key = settings["auth"]["api_key"].as_str()?;
    if key.trim().is_empty() {
        return None;
    }
    let mut value = ureq::http::HeaderValue::from_str(&format!("Bearer {key}")).ok()?;
    value.set_sensitive(true);
    Some(value)
}

impl Endpoint {
    pub fn new(raw: &str, default_path: &str) -> Result<Self, &'static str> {
        let mut url = local_model_url(raw)?;
        if url.path() == "/" {
            url.set_path(default_path);
        }
        let omlx_auth = url.query() == Some("auth=omlx");
        if omlx_auth {
            if url.scheme() != "http"
                || url.host_str() != Some("127.0.0.1")
                || url.path() != default_path
                || !matches!(default_path, "/v1/embeddings" | "/v1/chat/completions")
            {
                return Err(
                    "oMLX authentication requires the standard IPv4 loopback embedding or chat route",
                );
            }
            url.set_query(None);
        }
        Ok(Self {
            omlx_auth,
            url,
            agent: agent(PROBE_TIMEOUT),
        })
    }

    pub fn post<T: DeserializeOwned>(
        &self,
        body: serde_json::Value,
        limit: u64,
        timeout: Duration,
    ) -> Result<T, RequestError> {
        let mut request = self.agent.post(self.url.as_str());
        if self.omlx_auth {
            let auth = omlx_authorization(&self.url).ok_or(RequestError::OmlxSettings)?;
            request = request.header("Authorization", auth);
        }
        let mut response = request
            .config()
            .timeout_global(Some(timeout))
            .build()
            .send_json(body)
            .map_err(|err| match err {
                ureq::Error::StatusCode(code) => RequestError::Status(code),
                _ => RequestError::Unavailable,
            })?;
        if !response.status().is_success() {
            return Err(RequestError::Status(response.status().as_u16()));
        }
        let bytes = response
            .body_mut()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(|err| match err {
                ureq::Error::Timeout(_) | ureq::Error::Io(_) => RequestError::Unavailable,
                _ => RequestError::Invalid,
            })?;
        serde_json::from_slice(&bytes).map_err(|_| RequestError::Invalid)
    }

    /// Sends a bounded `multipart/form-data` payload over the same loopback-pinned, proxy-free,
    /// redirect-free transport and returns raw response bytes capped at `limit`.
    pub fn post_multipart_bytes(
        &self,
        boundary: &str,
        body: &[u8],
        limit: u64,
        timeout: Duration,
    ) -> Result<Vec<u8>, RequestError> {
        if boundary.is_empty()
            || boundary.len() > 70
            || !boundary
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        {
            return Err(RequestError::Invalid);
        }
        let content_type = format!("multipart/form-data; boundary={boundary}");
        let mut response = self
            .agent
            .post(self.url.as_str())
            .header("Content-Type", &content_type)
            .config()
            .timeout_global(Some(timeout))
            .build()
            .send(body)
            .map_err(|err| match err {
                ureq::Error::StatusCode(code) => RequestError::Status(code),
                _ => RequestError::Unavailable,
            })?;
        if !response.status().is_success() {
            return Err(RequestError::Status(response.status().as_u16()));
        }
        response
            .body_mut()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(|err| match err {
                ureq::Error::Timeout(_) | ureq::Error::Io(_) => RequestError::Unavailable,
                _ => RequestError::Invalid,
            })
    }
}

/// Require a permutation of 0..expected before handing a batch to the Catalog.
pub(crate) fn ordered<T>(
    mut rows: Vec<T>,
    expected: usize,
    index: impl Fn(&T) -> usize,
) -> Result<Vec<T>, RequestError> {
    if rows.len() != expected {
        return Err(RequestError::Invalid);
    }
    rows.sort_unstable_by_key(&index);
    if rows.iter().enumerate().any(|(i, row)| index(row) != i) {
        return Err(RequestError::Invalid);
    }
    Ok(rows)
}

/// Lists the model names a local Ollama serves, or `None` when it is not reachable.
pub fn probe_ollama_models(base: &str) -> Option<Vec<String>> {
    let mut url = local_model_url(base).ok()?;
    let trimmed = url.path().trim_end_matches('/').to_owned();
    url.set_path(&format!("{trimmed}/api/tags"));
    url.set_query(None);
    let mut resp = agent(PROBE_TIMEOUT).get(url.as_str()).call().ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body: serde_json::Value = resp
        .body_mut()
        .with_config()
        .limit(10 * 1024 * 1024)
        .read_json()
        .ok()?;
    Some(
        body.get("models")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|m| m.get("name").and_then(|n| n.as_str()))
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_urls_keep_explicit_routes_and_queries() {
        for base in ["http://127.0.0.1:8080", "https://[::1]", "http://localhost"] {
            let endpoint =
                Endpoint::new(&format!("{base}/?format=float"), "/v1/embeddings").unwrap();
            assert_eq!(
                endpoint.url.as_str(),
                format!("{base}/v1/embeddings?format=float")
            );
            let custom = format!("{base}/proxy/rank/");
            assert_eq!(
                Endpoint::new(&custom, "/v1/rerank").unwrap().url.as_str(),
                custom
            );
        }
    }

    #[test]
    fn only_http_on_loopback_can_receive_model_inputs() {
        for url in [
            "file:///tmp/model",
            "ftp://localhost",
            "http://localhost.invalid",
            "http://0.0.0.0",
            "http://[::]",
            "http://[::ffff:192.0.2.3]",
            "http://127.0.0.1@192.0.2.3",
            "http://@127.0.0.1:8080",
            "http://private:secret@localhost",
            "http://localhost/#fragment",
            "http://localhost:0",
            "http://127.0.0.1:8080\r\n",
            "\x00http://127.0.0.1:8080",
            "http://192.0.2.3",
        ] {
            assert!(local_model_url(url).is_err(), "{url:?}");
        }
    }

    #[test]
    fn loopback_resolver_pins_v4_v6_and_dual_stack_localhost_without_dns() {
        let resolve = |raw: &str| {
            let uri: ureq::http::Uri = raw.parse().unwrap();
            resolve_loopback_addrs(&uri)
        };
        assert_eq!(
            resolve("http://127.0.0.1:8080/v1/rerank").unwrap(),
            vec![SocketAddr::from((Ipv4Addr::LOCALHOST, 8080))]
        );
        assert_eq!(
            resolve("http://[::1]:8081/v1/embeddings").unwrap(),
            vec![SocketAddr::from((Ipv6Addr::LOCALHOST, 8081))]
        );
        assert_eq!(
            resolve("https://[::1]/v1/rerank").unwrap(),
            vec![SocketAddr::from((Ipv6Addr::LOCALHOST, 443))]
        );
        assert_eq!(
            resolve("http://localhost:9000/rerank").unwrap(),
            vec![
                SocketAddr::from((Ipv4Addr::LOCALHOST, 9000)),
                SocketAddr::from((Ipv6Addr::LOCALHOST, 9000)),
            ]
        );
        assert!(resolve("http://example.invalid:8080/v1/rerank").is_err());
    }
}
