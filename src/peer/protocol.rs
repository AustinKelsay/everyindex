//! Only values that can cross the wire. No image path, executable, or forwarding options.
use crate::catalog::search::{QueryVectors, TimedMatch};
use crate::catalog::{
    DecisionFilter, MediaFilter, PeekRequest, PeekView, SearchQuery, parse_date_bound,
};
use crate::connector::SourceKind;
use crate::interpreter::l2_normalize_embedding;
use crate::mcp::{
    MAX_MCP_KEYFRAME_DIM, MAX_MCP_PEEK_CHARS, MAX_MCP_SEARCH_LIMIT, MAX_MCP_SNIPPET_CHARS,
    MIN_MCP_KEYFRAME_DIM, MIN_MCP_SNIPPET_CHARS,
};
use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) const MAX_RESPONSE: usize = 10 * 1024 * 1024;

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
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub source_kinds: Vec<SourceKind>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub with: Option<String>,
    pub media_filter: MediaFilter,
    pub after: Option<String>,
    pub before: Option<String>,
    pub place: Option<String>,
    pub decision_filters: Vec<DecisionFilter>,
    pub max_snippet_chars: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub semantic_embedding: Option<Vec<f32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub semantic_model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visual_embedding: Option<Vec<f32>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_visual_similarity: Option<f64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub visual_only: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub include_rerank_context: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub chronological: bool,
}

/// Every Match must have a sort key when the caller requests chronological
/// order. A legacy response with any missing keys fails as a whole.
#[derive(Deserialize, Serialize)]
pub(super) struct Listing {
    pub matches: Vec<TimedMatch>,
    pub confident: bool,
}

impl Search {
    pub fn new(q: &SearchQuery, vectors: &QueryVectors, context: bool) -> Self {
        Self {
            query: q.text.clone(),
            limit: Some(q.limit),
            source: q.source.clone(),
            source_kinds: q.source_kinds.clone(),
            from: q.from.clone(),
            with: q.with.clone(),
            media_filter: q.media_filter.clone(),
            decision_filters: q.decision_filters.clone(),
            max_snippet_chars: Some(q.max_snippet_chars),
            semantic_embedding: vectors.semantic_embedding.clone(),
            semantic_model: vectors.semantic_model.clone(),
            visual_embedding: vectors.visual_embedding.clone(),
            min_visual_similarity: vectors
                .visual_embedding
                .as_ref()
                .map(|_| f64::from(q.min_visual_similarity)),
            visual_only: vectors.visual_only,
            include_rerank_context: context,
            ..Default::default()
        }
    }

    pub fn into_query(self) -> Option<(SearchQuery, QueryVectors)> {
        fn validate(vector: Option<Vec<f32>>) -> Option<Option<Vec<f32>>> {
            let Some(v) = vector else {
                return Some(None);
            };
            let n = v.len();
            if n > 4096 {
                return None;
            }
            Some(Some(l2_normalize_embedding(v, n).ok()?))
        }
        let vectors = QueryVectors {
            visual_embedding: validate(self.visual_embedding)?,
            visual_model: None,
            semantic_embedding: validate(self.semantic_embedding)?,
            semantic_model: self.semantic_model,
            visual_only: self.visual_only,
            exclude: None,
        };
        if self.visual_only
            && (vectors.visual_embedding.is_none()
                || self.query.is_some()
                || vectors.semantic_embedding.is_some())
        {
            return None;
        }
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
            None if self.visual_only
                || (self.chronological && self.source.is_some())
                || self.from.is_some()
                || self.with.is_some()
                || !self.source_kinds.is_empty()
                || !filter.is_empty()
                || !self.decision_filters.is_empty() =>
            {
                SearchQuery::from_decisions(Vec::new())
            }
            None => return None,
        };
        q = q.with_source_kinds(self.source_kinds);
        q.media_filter = filter;
        q.source = self.source;
        q.from = self.from;
        q.with = self.with;
        q.decision_filters = self.decision_filters;
        q.limit = self.limit.unwrap_or(q.limit).clamp(1, MAX_MCP_SEARCH_LIMIT);
        q.max_snippet_chars = self
            .max_snippet_chars
            .unwrap_or(q.max_snippet_chars)
            .clamp(MIN_MCP_SNIPPET_CHARS, MAX_MCP_SNIPPET_CHARS);
        if self.visual_only {
            q.min_visual_similarity = crate::catalog::DEFAULT_IMAGE_MIN_VISUAL_SIMILARITY;
        }
        if let Some(floor) = self.min_visual_similarity {
            if !(-1.0..=1.0).contains(&floor) {
                return None;
            }
            q.min_visual_similarity = floor as f32;
        }
        Some((q, vectors))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Peek {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub rerank_preview: bool,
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
