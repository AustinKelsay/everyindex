//! Only values that can cross the wire. No image path, executable, or forwarding options.
use crate::catalog::{
    DecisionFilter, MediaFilter, PeekRequest, PeekView, SearchQuery, parse_date_bound,
};
use crate::mcp::{
    MAX_MCP_KEYFRAME_DIM, MAX_MCP_PEEK_CHARS, MAX_MCP_SEARCH_LIMIT, MAX_MCP_SNIPPET_CHARS,
    MIN_MCP_KEYFRAME_DIM, MIN_MCP_SNIPPET_CHARS,
};
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Serialize, Deserialize)]
pub struct Health {
    pub ok: bool,
    pub version: String,
    pub node_name: String,
    pub read_only: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Status {
    pub sources: usize,
    pub active_items: usize,
    pub stale_items: usize,
    pub segments: usize,
    pub interpretations: usize,
    pub embeddings: usize,
    pub decisions: usize,
}

#[derive(Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Search {
    pub query: Option<String>,
    pub limit: Option<usize>,
    pub source: Option<String>,
    pub media_filter: MediaFilter,
    pub after: Option<String>,
    pub before: Option<String>,
    pub place: Option<String>,
    pub decision_filters: Vec<DecisionFilter>,
    pub max_snippet_chars: Option<usize>,
}

impl Search {
    pub fn into_query(self) -> Option<SearchQuery> {
        let mut filter = self.media_filter;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs() as i64;
        if let Some(date) = self.after {
            filter.created_after_ns = Some(parse_date_bound(&date, now)?);
        }
        if let Some(date) = self.before {
            filter.created_before_ns = Some(parse_date_bound(&date, now)?);
        }
        if self.place.is_some() {
            filter.place = self.place;
        }
        let mut q = match self.query.filter(|s| !s.trim().is_empty()) {
            Some(text) => SearchQuery::new(text),
            None if !filter.is_empty() || !self.decision_filters.is_empty() => {
                SearchQuery::from_decisions(Vec::new())
            }
            None => return None,
        };
        q.media_filter = filter;
        q.source = self.source;
        q.decision_filters = self.decision_filters;
        q.limit = self.limit.unwrap_or(q.limit).clamp(1, MAX_MCP_SEARCH_LIMIT);
        q.max_snippet_chars = self
            .max_snippet_chars
            .unwrap_or(q.max_snippet_chars)
            .clamp(MIN_MCP_SNIPPET_CHARS, MAX_MCP_SNIPPET_CHARS);
        Some(q)
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Peek {
    pub locator: String,
    pub max_chars: Option<usize>,
    #[serde(default)]
    pub offset: usize,
    #[serde(default)]
    pub keyframe: bool,
    #[serde(default)]
    pub transcript: bool,
    #[serde(alias = "keyframe_max_dim")]
    pub max_keyframe_dim: Option<u32>,
    pub segment_id: Option<i64>,
    pub views: Option<Vec<PeekView>>,
}

impl Peek {
    pub fn into_request(self) -> Option<PeekRequest> {
        if self.locator.is_empty() || self.locator.starts_with("peer://") {
            return None;
        }
        let mut p = PeekRequest::new(self.locator).with_offset(self.offset);
        p.segment_id = self.segment_id;
        p.max_chars = self
            .max_chars
            .unwrap_or(p.max_chars)
            .clamp(1, MAX_MCP_PEEK_CHARS);
        p.keyframe_max_dim = self
            .max_keyframe_dim
            .unwrap_or(p.keyframe_max_dim)
            .clamp(MIN_MCP_KEYFRAME_DIM, MAX_MCP_KEYFRAME_DIM);
        if let Some(views) = self.views {
            p.views = views;
        }
        if self.keyframe {
            p = p.with_keyframe();
        }
        if self.transcript {
            p = p.with_transcript();
        }
        Some(p)
    }
}
