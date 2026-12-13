use super::{
    Registry, check_token, format_peer_locator, parse_peer_locator,
    protocol::{Health, Peek, Search, Status},
    registry::Peer,
    safe_ip,
};
use crate::catalog::{Catalog, PeekRequest, PeekResult, PeekView, SearchOutcome, SearchQuery};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{env, io, path::Path, thread, time::Duration};
use ureq::{
    Agent,
    config::Config,
    http::{Request, Uri},
    unversioned::{
        resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver},
        transport::{DefaultConnector, NextTimeout},
    },
};

/// Check the addresses actually passed to the connector, without a second DNS lookup.
#[derive(Debug)]
struct TailnetResolver;

impl Resolver for TailnetResolver {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let addrs = DefaultResolver::default().resolve(uri, config, timeout)?;
        if addrs.iter().all(|a| safe_ip(a.ip())) {
            Ok(addrs)
        } else {
            Err(ureq::Error::HostNotFound)
        }
    }
}

#[derive(Serialize, Deserialize)]
pub struct PeerWarning {
    pub peer: String,
    pub message: String,
}

#[derive(Serialize)]
pub struct PeerStatus {
    pub name: String,
    pub health: Option<Health>,
    pub status: Option<Status>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<&'static str>,
}

#[derive(Serialize)]
pub struct FederatedSearch {
    #[serde(flatten)]
    pub outcome: SearchOutcome,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peer_warnings: Vec<PeerWarning>,
    #[serde(skip)]
    pub federated: bool,
}

type Remote<T> = Result<T, &'static str>;

fn timeout() -> Duration {
    Duration::from_millis(
        env::var("EIDX_PEER_TIMEOUT_MS")
            .ok()
            .and_then(|s| s.parse().ok())
            .filter(|ms| *ms > 0)
            .unwrap_or(2500),
    )
}

impl Peer {
    fn request<T: DeserializeOwned>(&self, path: &str, body: Option<Vec<u8>>) -> Remote<T> {
        // Never give a process-wide proxy or a redirect the Owner's token or query.
        let config = Agent::config_builder()
            .proxy(None)
            .max_redirects(0)
            .timeout_global(Some(timeout()))
            .build();
        let agent = if self.allow_non_tailnet {
            Agent::new_with_config(config)
        } else {
            Agent::with_parts(config, DefaultConnector::default(), TailnetResolver)
        };
        let token = match (&self.token_env, &self.token) {
            (Some(key), _) => Some(env::var(key).map_err(|_| "token variable unavailable")?),
            (_, Some(token)) => Some(token.clone()),
            _ => env::var("EIDX_PEER_TOKEN").ok(),
        };
        let mut req = Request::builder().uri(format!("{}{path}", self.url));
        if let Some(token) = token {
            check_token(&token)?;
            req = req.header("Authorization", format!("Bearer {token}"));
        }
        let invalid = "invalid peer request";
        let mut response = match body {
            Some(data) => agent.run(
                req.method("POST")
                    .header("Content-Type", "application/json")
                    .body(data)
                    .map_err(|_| invalid)?,
            ),
            None => agent.run(req.method("GET").body(()).map_err(|_| invalid)?),
        }
        .map_err(|e| match e {
            ureq::Error::StatusCode(401 | 403) => "unauthorized",
            ureq::Error::StatusCode(_) => "peer rejected request",
            ureq::Error::Timeout(_) => "timed out",
            _ => "unreachable",
        })?;
        if !response.status().is_success() {
            return Err("unexpected HTTP status");
        }
        response
            .body_mut()
            .read_json()
            .map_err(|_| "invalid or incomplete peer response")
    }

    fn search(&self, q: &SearchQuery) -> Remote<SearchOutcome> {
        let request = Search {
            query: q.text.clone(),
            limit: Some(q.limit),
            source: q.source.clone(),
            media_filter: q.media_filter.clone(),
            decision_filters: q.decision_filters.clone(),
            max_snippet_chars: Some(q.max_snippet_chars),
            ..Default::default()
        };
        let mut remote: SearchOutcome = self.request(
            "/v1/search",
            Some(serde_json::to_vec(&request).map_err(|_| "invalid query")?),
        )?;
        let max_chars = q.max_snippet_chars.clamp(
            crate::mcp::MIN_MCP_SNIPPET_CHARS,
            crate::mcp::MAX_MCP_SNIPPET_CHARS,
        );
        remote
            .matches
            .truncate(q.limit.clamp(1, crate::mcp::MAX_MCP_SEARCH_LIMIT));
        for m in &mut remote.matches {
            if let Some((end, _)) = m.snippet.char_indices().nth(max_chars) {
                m.snippet.truncate(end);
            }
            if m.locator.is_empty() || m.locator.starts_with("peer://") {
                return Err("invalid remote locator");
            }
            m.peer = Some(self.name.clone());
            m.locator = format_peer_locator(&self.name, &m.locator);
        }
        Ok(remote)
    }

    fn probe(&self) -> PeerStatus {
        let mut probe = PeerStatus {
            name: self.name.clone(),
            health: None,
            status: None,
            error: None,
        };
        let result = self
            .request::<Health>("/v1/health", None)
            .and_then(|health| {
                if !health.ok || !health.read_only {
                    return Err("invalid peer health");
                }
                probe.health = Some(health);
                self.request("/v1/status", None)
            });
        match result {
            Ok(s) => probe.status = Some(s),
            Err(e) => probe.error = Some(e),
        }
        probe
    }
}

impl Registry {
    pub fn status(&self) -> io::Result<Vec<PeerStatus>> {
        let peers = self.load()?;
        Ok(thread::scope(|s| {
            let probes: Vec<_> = peers
                .iter()
                .filter(|p| p.enabled)
                .map(|p| s.spawn(move || p.probe()))
                .collect();
            probes
                .into_iter()
                .map(|h| h.join().expect("peer probe"))
                .collect()
        }))
    }
}

fn local_only() -> bool {
    env::var("EIDX_LOCAL_ONLY").is_ok_and(|s| s == "1" || s.eq_ignore_ascii_case("true"))
}

type ResultBox<T> = Result<T, Box<dyn std::error::Error>>;

/// Run local retrieval on the calling thread and merge enabled peers in registry order.
/// Reference-image retrieval stays local. A named peer never falls back to local results.
pub fn search(
    catalog: &Catalog,
    q: &SearchQuery,
    only_local: bool,
    target: Option<&str>,
) -> ResultBox<FederatedSearch> {
    let skip = only_local
        || local_only()
        || q.image_path.is_some()
        || catalog.path == Path::new(":memory:");
    let peers = if skip {
        Vec::new()
    } else {
        Registry::beside(&catalog.path)
            .load()?
            .into_iter()
            .filter(|p| p.enabled && target.is_none_or(|name| p.name == name))
            .collect::<Vec<_>>()
    };
    if peers.is_empty() {
        if target.is_some() {
            return Err(if skip {
                "peer targeting is incompatible with local-only or reference-image search"
            } else {
                "unknown or disabled peer"
            }
            .into());
        }
        return Ok(FederatedSearch {
            outcome: catalog.search_closest(q)?,
            peer_warnings: Vec::new(),
            federated: false,
        });
    }
    thread::scope(|s| {
        let handles: Vec<_> = peers
            .iter()
            .map(|p| (p, s.spawn(move || p.search(q))))
            .collect();
        let mut outcome = if target.is_some() {
            SearchOutcome {
                matches: vec![],
                confident: false,
            }
        } else {
            catalog.search_closest(q)?
        };
        let mut peer_warnings = Vec::new();
        for (peer, h) in handles {
            match h.join().unwrap_or(Err("peer request failed")) {
                Ok(remote) => {
                    outcome.confident |= remote.confident;
                    outcome.matches.extend(remote.matches);
                }
                Err(message) => peer_warnings.push(PeerWarning {
                    peer: peer.name.clone(),
                    message: message.into(),
                }),
            }
        }
        // Stable sorting retains each Catalog's own ordering among equal scores.
        outcome.matches.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.peer.cmp(&b.peer))
        });
        outcome.matches.truncate(q.limit.max(1));
        Ok(FederatedSearch {
            outcome,
            peer_warnings,
            federated: true,
        })
    })
}

/// Route only explicit peer locators. The suffix, including a Segment range, stays opaque.
pub fn peek(catalog: &Catalog, req: &PeekRequest) -> ResultBox<PeekResult> {
    if !req.locator.starts_with("peer://") {
        return Ok(catalog.peek(req)?);
    }
    if local_only() || catalog.path == Path::new(":memory:") {
        return Err("remote Peek disabled".into());
    }
    let (name, remote) = parse_peer_locator(&req.locator).ok_or("invalid peer locator")?;
    let peer = Registry::beside(&catalog.path)
        .load()?
        .into_iter()
        .find(|p| p.enabled && p.name == name)
        .ok_or("unknown or disabled peer")?;
    let p = Peek {
        locator: remote.into(),
        max_chars: Some(req.max_chars),
        offset: req.offset,
        keyframe: req.views.contains(&PeekView::Keyframe),
        transcript: req.views.contains(&PeekView::Transcript),
        max_keyframe_dim: Some(req.keyframe_max_dim),
        segment_id: req.segment_id,
        views: Some(req.views.clone()),
    };
    let mut result: PeekResult = peer.request("/v1/peek", Some(serde_json::to_vec(&p)?))?;
    // A misconfigured endpoint must not bypass the caller's MCP budgets.
    let max_chars = req.max_chars.clamp(1, crate::mcp::MAX_MCP_PEEK_CHARS);
    let dim = req.keyframe_max_dim.clamp(
        crate::mcp::MIN_MCP_KEYFRAME_DIM,
        crate::mcp::MAX_MCP_KEYFRAME_DIM,
    );
    if result.locator.is_empty()
        || result.locator.starts_with("peer://")
        || result
            .excerpts
            .iter()
            .any(|e| e.text.chars().count() > max_chars)
        || result
            .transcript
            .as_ref()
            .is_some_and(|t| !p.transcript || t.text.chars().count() > max_chars)
        || result
            .keyframe
            .as_ref()
            .is_some_and(|k| !p.keyframe || k.width.max(k.height) > dim)
    {
        return Err("invalid peer preview".into());
    }
    result.locator = format_peer_locator(name, &result.locator);
    if let Some(seg) = &mut result.segment {
        seg.timestamp_locator = format_peer_locator(name, &seg.timestamp_locator);
    }
    Ok(result)
}

pub(crate) fn enabled(catalog: &Catalog) -> bool {
    !local_only()
        && catalog.path != Path::new(":memory:")
        && Registry::beside(&catalog.path)
            .load()
            .is_ok_and(|peers| peers.iter().any(|p| p.enabled))
}
