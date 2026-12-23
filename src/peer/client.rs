use super::{
    Registry, check_token, format_peer_locator, parse_peer_locator,
    protocol::{Health, Listing, Peek, Search, Status},
    registry::Peer,
    safe_ip,
};
use crate::catalog::search::{Embeddings, Pool, QueryVectors};
use crate::catalog::{
    Catalog, Match, PeekRequest, PeekResult, PeekView, SearchOutcome, SearchQuery,
};
use base64::{Engine, engine::general_purpose::STANDARD};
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
struct TailnetResolver {
    allow_loopback: bool,
}

impl Resolver for TailnetResolver {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let addrs = DefaultResolver::default().resolve(uri, config, timeout)?;
        if addrs
            .iter()
            .all(|a| safe_ip(a.ip()) && (self.allow_loopback || !a.ip().is_loopback()))
        {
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

enum Reply {
    Ranked(Pool),
    Chronological(Listing),
}

const INVALID_RESPONSE: &str = "invalid or incomplete peer response";
const PEOPLE_REJECTED: &str =
    "peer rejected people filters (from/with) (400). Upgrade the peer and run `eidx sync` there.";
const BAD_REQUEST: &str = "peer rejected request (400)";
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
    fn token(&self) -> Remote<Option<String>> {
        Ok(match (&self.token_env, &self.token) {
            (Some(key), _) => Some(env::var(key).map_err(|_| "token variable unavailable")?),
            (_, Some(token)) => Some(token.clone()),
            _ => env::var("EIDX_PEER_TOKEN").ok(),
        })
    }

    fn request<T: DeserializeOwned>(&self, path: &str, body: Option<Vec<u8>>) -> Remote<T> {
        send(
            &self.url,
            path,
            body,
            self.token()?,
            timeout(),
            (!self.allow_non_tailnet).then_some(TailnetResolver {
                allow_loopback: true,
            }),
        )
    }
}

pub(super) fn discovery_health(url: &str, registered: &[Peer]) -> Remote<Health> {
    // Never give a discovered origin the ambient bearer token or credentials for an alias.
    // Registry origins omit the default HTTP port.
    let origin = url.strip_suffix(":80").unwrap_or(url);
    let token = registered
        .iter()
        .find(|p| p.enabled && p.url == origin && (p.token_env.is_some() || p.token.is_some()))
        .map(Peer::token)
        .transpose()?
        .flatten();
    send(
        url,
        "/v1/health",
        None,
        token,
        Duration::from_millis(1500),
        Some(TailnetResolver {
            allow_loopback: super::discover::allow_loopback(),
        }),
    )
}

fn send<T: DeserializeOwned>(
    url: &str,
    path: &str,
    body: Option<Vec<u8>>,
    token: Option<String>,
    timeout: Duration,
    resolver: Option<TailnetResolver>,
) -> Remote<T> {
    // Never give a process-wide proxy or a redirect the Owner's token or query.
    let config = Agent::config_builder()
        .proxy(None)
        .max_redirects(0)
        .timeout_global(Some(timeout))
        .build();
    let agent = match resolver {
        Some(resolver) => Agent::with_parts(config, DefaultConnector::default(), resolver),
        None => Agent::new_with_config(config),
    };
    let mut req = Request::builder().uri(format!("{url}{path}"));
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
        ureq::Error::StatusCode(400) => BAD_REQUEST,
        ureq::Error::StatusCode(_) => "peer rejected request",
        ureq::Error::Timeout(_) => "timed out",
        _ => "unreachable",
    })?;
    if !response.status().is_success() {
        return Err("unexpected HTTP status");
    }
    response
        .body_mut()
        .with_config()
        .limit(super::protocol::MAX_RESPONSE as u64)
        .read_json()
        .map_err(|_| INVALID_RESPONSE)
}

impl Peer {
    fn send_search<T: DeserializeOwned>(&self, request: &Search) -> Remote<T> {
        self.request(
            "/v1/search",
            Some(serde_json::to_vec(request).map_err(|_| "invalid query")?),
        )
    }

    fn search(
        &self,
        q: &SearchQuery,
        vectors: &QueryVectors,
        context: bool,
        chronological: bool,
    ) -> Remote<Reply> {
        let mut request = Search::new(q, vectors, context);
        let limit = if context {
            crate::mcp::MAX_MCP_SEARCH_LIMIT
        } else {
            q.limit.clamp(1, crate::mcp::MAX_MCP_SEARCH_LIMIT)
        };
        request.limit = Some(limit);
        let max_chars = q.max_snippet_chars.clamp(
            crate::mcp::MIN_MCP_SNIPPET_CHARS,
            crate::mcp::MAX_MCP_SNIPPET_CHARS,
        );
        let prepare = |m: &mut Match| {
            if let Some((end, _)) = m.snippet.char_indices().nth(max_chars) {
                m.snippet.truncate(end);
            }
            if m.locator.is_empty() || m.locator.starts_with("peer://") {
                return Err("invalid remote locator");
            }
            m.peer = Some(self.name.clone());
            m.locator = format_peer_locator(&self.name, &m.locator);
            Ok(())
        };
        if chronological {
            // Never downgrade a listing to an unordered score merge.
            request.chronological = true;
            let mut listing: Listing = self.send_search(&request).map_err(|message| match message {
                BAD_REQUEST if q.has_people() => PEOPLE_REJECTED,
                BAD_REQUEST if !q.source_kinds.is_empty() =>
                    "peer rejected chronological search with source_kinds (400). Upgrade the peer.",
                BAD_REQUEST => "peer rejected chronological search (400). Upgrade the peer.",
                INVALID_RESPONSE => "invalid chronological response or missing sort timestamps. Upgrade the peer.",
                other => other,
            })?;
            listing.matches.truncate(limit);
            for row in &mut listing.matches {
                prepare(&mut row.hit)?;
            }
            return Ok(Reply::Chronological(listing));
        }

        let mut legacy = false;
        let mut remote: Pool = match self.send_search(&request) {
            Err(BAD_REQUEST) if q.has_people() => Err(PEOPLE_REJECTED),
            Err(BAD_REQUEST)
                if !vectors.visual_only
                    && (context
                        || vectors.visual_embedding.is_some()
                        || vectors.semantic_embedding.is_some()) =>
            {
                legacy = true;
                // Only the optional ranking extensions can be removed. Older
                // peers reject unknown filters and must never answer a broader query.
                let mut fallback = Search::new(q, &QueryVectors::default(), false);
                fallback.limit = Some(limit);
                self.send_search(&fallback)
            }
            result => result,
        }.map_err(|message| {
            if message == BAD_REQUEST && !q.source_kinds.is_empty() {
                "peer rejected search with source_kinds (400). Upgrade the peer to search by Source kind."
            } else {
                message
            }
        })?;
        remote.candidates.truncate(limit);
        remote.bound_context(legacy);
        for candidate in &mut remote.candidates {
            prepare(&mut candidate.hit)?;
        }
        Ok(Reply::Ranked(remote))
    }

    fn preview(&self, hit: &Match, locator: &str, dim: u32) -> Option<Vec<u8>> {
        let mut req = PeekRequest::new(locator);
        req.views = vec![PeekView::Keyframe];
        req.keyframe_max_dim = dim;
        req.segment_id = hit.segment_id;
        let result = self.peek(locator, &req, true).ok()?;
        if result.item_id != hit.item_id {
            return None;
        }
        let frame = result.keyframe?;
        // Bound allocation before decoding. Check the JPEG itself before handing
        // any peer-controlled bytes to the local model's image decoder.
        const MAX_JPEG: usize = 1024 * 1024;
        if frame.mime_type != "image/jpeg"
            || frame.width.min(frame.height) == 0
            || frame.byte_len > MAX_JPEG
            || frame.data_base64.len() > MAX_JPEG.div_ceil(3) * 4
        {
            return None;
        }
        let bytes = STANDARD.decode(frame.data_base64).ok()?;
        (bytes.len() == frame.byte_len
            && bytes.ends_with(&[0xff, 0xd9])
            && crate::interpreter::video::parse_jpeg_dimensions(&bytes)
                == Some((frame.width, frame.height)))
        .then_some(bytes)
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
/// A named peer never falls back to local results.
pub fn search(
    catalog: &Catalog,
    q: &SearchQuery,
    only_local: bool,
    target: Option<&str>,
) -> ResultBox<FederatedSearch> {
    let skip = only_local || local_only() || catalog.path == Path::new(":memory:");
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
                "peer targeting is incompatible with local-only search"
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
    let mut plan = catalog.plan_search(q);
    if target.is_none() {
        catalog.check_people_scope(&plan.query)?;
    }
    let chronological = plan.chronological();
    let peer_query = &plan.peer_query(q);
    let context = catalog.federated_rerank(&plan);
    plan.query.rerank = Some(context);
    let vectors = &catalog.federated_vectors(&plan)?;
    thread::scope(|s| {
        let handles: Vec<_> = peers
            .iter()
            .map(|p| {
                (
                    p,
                    s.spawn(move || p.search(peer_query, vectors, context, chronological)),
                )
            })
            .collect();
        let mut pools = Vec::new();
        let mut listing = Vec::new();
        let mut outcome = SearchOutcome {
            matches: vec![],
            confident: false,
        };
        if target.is_none() {
            if chronological {
                listing = catalog.search_by_media(&plan.query)?;
                outcome.confident = true;
            } else if context {
                pools.push(catalog.candidates(&plan, vectors)?);
            } else {
                outcome = catalog.search_plan(&plan, Embeddings::Provided(vectors))?;
            }
        }
        let mut peer_warnings = Vec::new();
        for (peer, h) in handles {
            match h.join().unwrap_or(Err("peer request failed")) {
                Ok(Reply::Chronological(remote)) => {
                    outcome.confident |= remote.confident;
                    listing.extend(remote.matches);
                }
                Ok(Reply::Ranked(remote)) if context => pools.push(remote),
                Ok(Reply::Ranked(remote)) => {
                    outcome.confident |= remote.confident;
                    outcome
                        .matches
                        .extend(remote.candidates.into_iter().map(|c| c.hit));
                }
                Err(message) => peer_warnings.push(PeerWarning {
                    peer: peer.name.clone(),
                    message: message.into(),
                }),
            }
        }
        if chronological {
            listing.sort_by(|a, b| {
                b.sort_timestamp_ns
                    .cmp(&a.sort_timestamp_ns)
                    .then_with(|| a.hit.peer.cmp(&b.hit.peer))
                    .then_with(|| a.hit.locator.cmp(&b.hit.locator))
                    .then_with(|| a.hit.item_id.cmp(&b.hit.item_id))
            });
            outcome.matches = listing
                .into_iter()
                .take(q.limit.max(1))
                .map(|row| row.hit)
                .collect();
        } else if context {
            outcome = catalog.rank(Pool::merge(pools), &plan, &|hit, dim| {
                let (name, locator) = parse_peer_locator(&hit.locator)?;
                peers
                    .iter()
                    .find(|p| p.name == name)?
                    .preview(hit, locator, dim)
            });
        } else {
            // Stable sorting retains each Catalog's own ordering among equal scores.
            outcome.matches.sort_by(|a, b| {
                b.score
                    .total_cmp(&a.score)
                    .then_with(|| a.peer.cmp(&b.peer))
            });
            outcome.matches.truncate(q.limit.max(1));
        }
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
    peer.peek(remote, req, false)
}

impl Peer {
    fn peek(&self, remote: &str, req: &PeekRequest, rerank_preview: bool) -> ResultBox<PeekResult> {
        let name = &self.name;
        let p = Peek {
            rerank_preview,
            locator: remote.into(),
            max_chars: Some(req.max_chars),
            offset: req.offset,
            keyframe: req.views.contains(&PeekView::Keyframe),
            transcript: req.views.contains(&PeekView::Transcript),
            max_keyframe_dim: Some(req.keyframe_max_dim),
            segment_id: req.segment_id,
            views: Some(req.views.clone()),
        };
        let wire: WirePeekResult = self.request("/v1/peek", Some(serde_json::to_vec(&p)?))?;
        let mut result = wire.into_peek_result()?;
        // A misconfigured endpoint must not bypass the caller's MCP budgets.
        let max_chars = req.max_chars.clamp(1, crate::mcp::MAX_MCP_PEEK_CHARS);
        let dim = req.keyframe_max_dim.clamp(
            crate::mcp::MIN_MCP_KEYFRAME_DIM,
            crate::mcp::MAX_MCP_KEYFRAME_DIM,
        );
        let (req_base, req_range) = crate::catalog::items::parse_segment_locator(remote);
        let req_item_id = req
            .item_id
            .or_else(|| crate::catalog::items::parse_item_id_locator(req_base));
        let exact_literal_match = req.item_id.is_none()
            && req.segment_id.is_none()
            && req_range.is_some()
            && result.segment.is_none()
            && result.locator == remote;
        let item_matches = exact_literal_match
            || match req_item_id {
                Some(id) => result.item_id == id,
                None if has_uri_scheme(req_base) => result.locator == req_base,
                // Filesystem paths on a peer can resolve through symlinks, repeated separators, or
                // normalized whitespace to another filesystem path, never to a connector URI scheme.
                None => !has_uri_scheme(&result.locator),
            };
        let segment_valid = exact_literal_match
            || match &result.segment {
                Some(seg) => {
                    seg.timestamp_locator
                        == crate::catalog::items::format_segment_locator(
                            &result.locator,
                            seg.start_ms,
                            seg.end_ms,
                        )
                        && match (req.segment_id, req_range) {
                            // Explicit `segment_id` takes precedence over `#start-end` on the server.
                            (Some(id), _) => seg.id == id,
                            (None, Some((s, e))) => seg.start_ms == s && seg.end_ms == e,
                            (None, None) => true,
                        }
                }
                None => req.segment_id.is_none() && req_range.is_none(),
            };
        if result.locator.is_empty()
            || result.locator.starts_with("peer://")
            || !item_matches
            || !segment_valid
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
            || result.message_id.as_deref().is_some_and(|id| {
                result.status != crate::connector::ItemStatus::Active
                    || !crate::connector::is_mail_message_locator(&result.locator)
                    || crate::connector::parse_rfc5322_message_id(id.as_bytes()).as_deref()
                        != Some(id)
            })
            || result.executor_ref.as_ref().is_some_and(|er| {
                result.status != crate::connector::ItemStatus::Active
                    || !result.locator.starts_with("executor://")
                    || er.app.trim().is_empty()
                    || er.id.trim().is_empty()
                    || !er
                        .app
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
            })
        {
            return Err("invalid peer preview".into());
        }
        result.locator = format_peer_locator(name, &result.locator);
        if let Some(seg) = &mut result.segment {
            seg.timestamp_locator = format_peer_locator(name, &seg.timestamp_locator);
        }
        Ok(result)
    }
}

/// True iff `locator` begins with an RFC 3986 URI scheme (`ALPHA *(ALPHA / DIGIT / "+" / "-" / ".") "://"`),
/// so an interior `://` inside an absolute filesystem path (such as `/tmp/Archive://item.txt`) is not
/// misclassified as an opaque connector scheme.
fn has_uri_scheme(locator: &str) -> bool {
    let Some((scheme, _)) = locator.split_once("://") else {
        return false;
    };
    let mut bytes = scheme.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

pub(crate) fn enabled(catalog: &Catalog) -> bool {
    !local_only()
        && catalog.path != Path::new(":memory:")
        && Registry::beside(&catalog.path)
            .load()
            .is_ok_and(|peers| peers.iter().any(|p| p.enabled))
}

/// Typed wire mirror of [`PeekResult`] that preserves serde's duplicate-field rejection
/// while allowing non-string `message_id` values to surface as `"invalid peer preview"`.
#[derive(serde::Deserialize)]
struct WirePeekResult {
    item_id: i64,
    locator: String,
    relative_path: String,
    source_name: String,
    media_kind: crate::connector::ItemMediaKind,
    status: crate::connector::ItemStatus,
    size_bytes: u64,
    modified_ms: i64,
    #[serde(default)]
    media: Option<crate::catalog::MediaFacts>,
    #[serde(default)]
    message_id: Option<WireMessageId>,
    #[serde(default)]
    executor_ref: Option<crate::connector::ExecutorRef>,
    #[serde(default)]
    segment: Option<crate::catalog::PeekSegment>,
    excerpts: Vec<crate::catalog::PeekExcerpt>,
    #[serde(default)]
    keyframe: Option<crate::catalog::PeekKeyframe>,
    #[serde(default)]
    transcript: Option<crate::catalog::PeekTranscript>,
    #[serde(default)]
    decisions: Vec<crate::catalog::StoredDecision>,
}

impl WirePeekResult {
    fn into_peek_result(self) -> ResultBox<PeekResult> {
        let message_id = match self.message_id {
            None => None,
            Some(WireMessageId::Valid(s)) => Some(s),
            Some(WireMessageId::InvalidType) => return Err("invalid peer preview".into()),
        };
        Ok(PeekResult {
            item_id: self.item_id,
            locator: self.locator,
            relative_path: self.relative_path,
            source_name: self.source_name,
            media_kind: self.media_kind,
            status: self.status,
            size_bytes: self.size_bytes,
            modified_ms: self.modified_ms,
            media: self.media,
            message_id,
            executor_ref: self.executor_ref,
            segment: self.segment,
            excerpts: self.excerpts,
            keyframe: self.keyframe,
            transcript: self.transcript,
            decisions: self.decisions,
        })
    }
}

enum WireMessageId {
    Valid(String),
    InvalidType,
}

impl<'de> serde::Deserialize<'de> for WireMessageId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = WireMessageId;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a string message_id")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<Self::Value, E> {
                Ok(WireMessageId::Valid(v.to_owned()))
            }
            fn visit_string<E: serde::de::Error>(self, v: String) -> Result<Self::Value, E> {
                Ok(WireMessageId::Valid(v))
            }
            fn visit_bool<E: serde::de::Error>(self, _: bool) -> Result<Self::Value, E> {
                Ok(WireMessageId::InvalidType)
            }
            fn visit_i64<E: serde::de::Error>(self, _: i64) -> Result<Self::Value, E> {
                Ok(WireMessageId::InvalidType)
            }
            fn visit_u64<E: serde::de::Error>(self, _: u64) -> Result<Self::Value, E> {
                Ok(WireMessageId::InvalidType)
            }
            fn visit_f64<E: serde::de::Error>(self, _: f64) -> Result<Self::Value, E> {
                Ok(WireMessageId::InvalidType)
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(WireMessageId::InvalidType)
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                while map
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(WireMessageId::InvalidType)
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}
