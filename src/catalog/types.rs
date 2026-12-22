//! Public data types, error definitions, and query/request builders for [`crate::catalog::Catalog`].

use crate::connector::{ConnectorError, ItemMediaKind, ItemStatus, SourceKind};
use crate::interpreter::{DEFAULT_KEYFRAME_MAX_DIM, DecisionResult, InterpreterError};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use thiserror::Error;

pub const DEFAULT_SEARCH_LIMIT: usize = 10;
pub const DEFAULT_MAX_SNIPPET_CHARS: usize = 180;
pub const DEFAULT_PEEK_MAX_CHARS: usize = 1000;
pub const DEFAULT_PEEK_KEYFRAME_MAX_DIM: u32 = DEFAULT_KEYFRAME_MAX_DIM;
/// Default minimum text-to-image cosine similarity for hybrid visual retrieval.
/// Calibrated for Clipstral embeddings so unrelated filler stays below the floor
/// while semantic visual matches remain cleanly above it.
pub const DEFAULT_TEXT_MIN_VISUAL_SIMILARITY: f32 = 0.18;
/// Default minimum cosine similarity for reference-image similarity search, filtering out
/// float32 orthogonal noise (`~3e-8`) while honoring explicit caller thresholds inclusively.
pub const DEFAULT_IMAGE_MIN_VISUAL_SIMILARITY: f32 = 1e-4;

#[derive(Debug, Error)]
pub enum CatalogError {
    #[error(
        "people search requires a v6 Catalog and participant metadata. Run `eidx sync` for Mail and Messages on this machine"
    )]
    PeopleSyncRequired,
    #[error("people filters require a non-empty name or handle")]
    EmptyPerson,
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("connector error: {0}")]
    Connector(#[from] ConnectorError),
    #[error("invalid source path '{path}': {reason}")]
    InvalidSourcePath { path: String, reason: String },
    #[error("unknown source kind in catalog: {0}")]
    UnknownSourceKind(String),
    #[error("unknown media kind in catalog: {0}")]
    UnknownMediaKind(String),
    #[error("unknown item status in catalog: {0}")]
    UnknownItemStatus(String),
    #[error("source not found: {0}")]
    SourceNotFound(String),
    #[error("invalid exclude pattern: {0}")]
    InvalidExcludePattern(String),
    #[error(
        "exclude patterns are only supported for local, icloud-drive, and rclone Sources (got {0})"
    )]
    ExcludesUnsupported(SourceKind),
    #[error(
        "source name '{name}' is already registered for '{existing_root}'; choose a different --name or remove it first with `eidx source remove {name}`"
    )]
    DuplicateSourceName { name: String, existing_root: String },
    #[error("item not found for locator: {0}")]
    ItemNotFound(String),
    #[error("segment not found: {0}")]
    SegmentNotFound(String),
    #[error(
        "visual embedding interpreter is required for image similarity search (pass --visual or configure --clipstral-cmd)"
    )]
    VisualInterpreterRequired,
    #[error(
        "image_path '{0}' is outside registered Sources; pass an indexed locator, image_item_id, or a path inside a registered Source"
    )]
    UnauthorizedReferenceImage(String),
    #[error("interpreter error: {0}")]
    Interpreter(#[from] InterpreterError),
}

pub type Result<T> = std::result::Result<T, CatalogError>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncItemError {
    pub locator: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncWarning {
    pub retained_items: usize,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    pub source_name: String,
    pub indexed: usize,
    pub updated: usize,
    pub skipped: usize,
    pub marked_stale: usize,
    /// Previously active Items kept searchable because the listing cannot prove removal.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<SyncWarning>,
    pub errors: Vec<SyncItemError>,
}

/// Outcome of the opt-in `text_embedding` stage for one Source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextEmbeddingReport {
    pub source_name: String,
    /// Items that gained text chunks in this run.
    pub embedded_items: usize,
    /// Chunk vectors written (Item head entries included).
    pub chunks: usize,
    pub errors: Vec<SyncItemError>,
}

/// Summary returned by [`crate::catalog::Catalog::remove_source`].
///
/// Removing a **Source** deletes only its entries from the local **Catalog**;
/// files in the underlying Source are never touched (ADR 0011).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveSourceReport {
    pub source_name: String,
    pub root_locator: String,
    pub removed_items: usize,
    pub removed_segments: usize,
    pub removed_interpretations: usize,
    pub removed_embeddings: usize,
    pub removed_decisions: usize,
}

/// Read-only summary of local **Catalog** health and row counts for `eidx doctor`
/// and `eidx status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CatalogStats {
    pub schema_version: i64,
    pub db_bytes: u64,
    pub sources: usize,
    pub active_items: usize,
    pub stale_items: usize,
    pub segments: usize,
    pub interpretations: usize,
    pub embeddings: usize,
    pub decisions: usize,
    /// Per-**Source** breakdown in registration order.
    #[serde(default)]
    pub per_source: Vec<super::SourceStats>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionFilter {
    pub question_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_confidence: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_score: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
}

impl DecisionFilter {
    pub fn new(question_key: impl Into<String>) -> Self {
        Self {
            question_key: question_key.into(),
            expected_outcome: None,
            min_confidence: None,
            min_score: None,
            schema_version: None,
            model_id: None,
        }
    }

    /// Parses shorthand `"key"` or `"key=outcome"` syntax shared by the CLI and MCP server.
    pub fn parse_shorthand(raw: &str) -> std::result::Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("decision filter string must not be empty".to_string());
        }
        if let Some((key, outcome)) = trimmed.split_once('=') {
            let key = key.trim();
            let outcome = outcome.trim();
            if key.is_empty() || outcome.is_empty() {
                return Err(format!(
                    "invalid decision filter '{raw}'; expected 'key' or 'key=outcome'"
                ));
            }
            Ok(Self::new(key).with_outcome(outcome))
        } else {
            Ok(Self::new(trimmed))
        }
    }

    pub fn with_outcome(mut self, outcome: impl Into<String>) -> Self {
        self.expected_outcome = Some(outcome.into());
        self
    }

    pub fn with_expected_outcome(self, outcome: impl Into<String>) -> Self {
        self.with_outcome(outcome)
    }

    pub fn with_min_confidence(mut self, min_confidence: f64) -> Self {
        self.min_confidence = Some(min_confidence);
        self
    }

    pub fn with_min_score(mut self, min_score: f64) -> Self {
        self.min_score = Some(min_score);
        self
    }

    pub fn with_schema_version(mut self, schema_version: impl Into<String>) -> Self {
        self.schema_version = Some(schema_version.into());
        self
    }

    pub fn with_model_id(mut self, model_id: impl Into<String>) -> Self {
        self.model_id = Some(model_id.into());
        self
    }

    pub fn matches(&self, decision: &StoredDecision) -> bool {
        if decision.question_key != self.question_key {
            return false;
        }
        if let Some(ref expected) = self.expected_outcome
            && &decision.outcome != expected
        {
            return false;
        }
        if let Some(min_conf) = self.min_confidence
            && decision.confidence < min_conf
        {
            return false;
        }
        if let Some(min_score) = self.min_score {
            match decision.score {
                Some(val) if val >= min_score => {}
                _ => return false,
            }
        }
        if let Some(ref sv) = self.schema_version
            && &decision.schema_version != sv
        {
            return false;
        }
        if let Some(ref mid) = self.model_id
            && &decision.model_id != mid
        {
            return false;
        }
        true
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SearchQuery {
    /// Overrides the Catalog default for conservative local reranking.
    pub rerank: Option<bool>,
    pub text: Option<String>,
    pub image_path: Option<PathBuf>,
    pub source: Option<String>,
    /// Match any of these Source kinds, intersected with the optional Source name.
    pub source_kinds: Vec<SourceKind>,
    /// Actual author of a message on the chat day, or of this email or attachment.
    pub from: Option<String>,
    /// Author, addressee or chat member, including silent members.
    pub with: Option<String>,
    pub decision_filters: Vec<DecisionFilter>,
    pub limit: usize,
    pub max_snippet_chars: usize,
    pub min_visual_similarity: f32,
    pub exclude_self: bool,
    pub restrict_reference_image_to_sources: bool,
    /// Keeps only Items whose stored media facts satisfy every set field.
    pub media_filter: MediaFilter,
}

/// Narrows a search to Items by kind and stored media facts (see `media_facts`). Every set
/// field must hold. An unknown fact never matches: a video whose sound could not be checked
/// is neither `has_audio = true` nor `has_audio = false`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MediaFilter {
    /// Item media kinds to keep (any of them).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<ItemMediaKind>,
    /// Whether the file has an audio stream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub has_audio: Option<bool>,
    /// File formats to keep (any of them), as normalized lowercase extensions such as
    /// `jpeg`, `png`, `heic`, `mov`, `pdf` (see [`normalize_media_format`]).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub formats: Vec<String>,
    /// Minimum pixel width.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_width: Option<u32>,
    /// Minimum pixel height.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_height: Option<u32>,
    /// Keep only Items captured (or modified when capture date is unknown) at or after this
    /// Unix epoch nanosecond timestamp (inclusive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_after_ns: Option<i64>,
    /// Keep only Items captured (or modified when capture date is unknown) before this
    /// Unix epoch nanosecond timestamp (exclusive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_before_ns: Option<i64>,
    /// Keep only Items whose offline-resolved `place_name` contains this substring
    /// (case-insensitive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
}

impl MediaFilter {
    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
            && self.has_audio.is_none()
            && self.formats.is_empty()
            && self.min_width.is_none()
            && self.min_height.is_none()
            && self.created_after_ns.is_none()
            && self.created_before_ns.is_none()
            && self.place.as_deref().is_none_or(|p| p.trim().is_empty())
    }
}

/// Normalizes a file extension or format name to the form stored in `media_facts.format`:
/// lowercase, without a leading dot, with common aliases folded (`jpg` → `jpeg`,
/// `tif` → `tiff`, `heif` → `heic`, `htm` → `html`, `mht` → `mhtml`, `keynote` → `key`).
pub fn normalize_media_format(raw: &str) -> String {
    let lower = raw.trim().trim_start_matches('.').to_ascii_lowercase();
    match lower.as_str() {
        "jpg" | "jpe" | "jfif" => "jpeg".to_string(),
        "tif" => "tiff".to_string(),
        "heif" => "heic".to_string(),
        "htm" => "html".to_string(),
        "mht" => "mhtml".to_string(),
        "keynote" => "key".to_string(),
        _ => lower,
    }
}

/// Stored per-Item media facts (`media_facts`). `None` means unknown.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MediaFacts {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub has_audio: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub captured_at_ns: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latitude: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub longitude: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place_name: Option<String>,
}

impl MediaFacts {
    /// A compact line such as `1920×1080 · 12.5 s · sound · mov · 2025-03-14 · Austin, Texas`;
    /// empty when nothing is known.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        if let (Some(w), Some(h)) = (self.width, self.height) {
            parts.push(format!("{w}×{h}"));
        }
        if let Some(ms) = self.duration_ms {
            parts.push(format!("{:.1} s", ms as f64 / 1000.0));
        }
        match self.has_audio {
            Some(true) => parts.push("sound".to_string()),
            Some(false) => parts.push("no sound".to_string()),
            None => {}
        }
        parts.extend(self.format.clone());
        if let Some(ns) = self.captured_at_ns
            && let Some(date) = format_unix_ns_date(ns)
        {
            parts.push(date);
        }
        if let Some(ref place) = self.place_name
            && !place.trim().is_empty()
        {
            parts.push(place.trim().to_string());
        }
        parts.join(" · ")
    }
}

pub(crate) fn format_unix_ns_date(ns: i64) -> Option<String> {
    if ns <= 0 {
        return None;
    }
    let days = (ns / 1_000_000_000).div_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    Some(format!("{y:04}-{m:02}-{d:02}"))
}

/// Converts days since Unix epoch (1970-01-01) to UTC `(year, month 1..=12, day 1..=31)`
/// using Howard Hinnant's algorithm.
pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    (year, m as u32, d as u32)
}

impl SearchQuery {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: Some(text.into()),
            image_path: None,
            source: None,
            source_kinds: Vec::new(),
            from: None,
            with: None,
            decision_filters: Vec::new(),
            limit: DEFAULT_SEARCH_LIMIT,
            max_snippet_chars: DEFAULT_MAX_SNIPPET_CHARS,
            min_visual_similarity: DEFAULT_TEXT_MIN_VISUAL_SIMILARITY,
            exclude_self: false,
            restrict_reference_image_to_sources: false,
            media_filter: MediaFilter::default(),
            rerank: None,
        }
    }

    pub fn from_image(path: impl Into<PathBuf>) -> Self {
        Self {
            text: None,
            image_path: Some(path.into()),
            source: None,
            source_kinds: Vec::new(),
            from: None,
            with: None,
            decision_filters: Vec::new(),
            limit: DEFAULT_SEARCH_LIMIT,
            max_snippet_chars: DEFAULT_MAX_SNIPPET_CHARS,
            min_visual_similarity: DEFAULT_IMAGE_MIN_VISUAL_SIMILARITY,
            exclude_self: true,
            restrict_reference_image_to_sources: false,
            media_filter: MediaFilter::default(),
            rerank: None,
        }
    }

    pub fn by_decision(filter: DecisionFilter) -> Self {
        Self::from_decisions(vec![filter])
    }

    pub fn from_decisions(decision_filters: Vec<DecisionFilter>) -> Self {
        Self {
            text: None,
            image_path: None,
            source: None,
            source_kinds: Vec::new(),
            from: None,
            with: None,
            decision_filters,
            limit: DEFAULT_SEARCH_LIMIT,
            max_snippet_chars: DEFAULT_MAX_SNIPPET_CHARS,
            min_visual_similarity: 0.0,
            exclude_self: false,
            restrict_reference_image_to_sources: false,
            media_filter: MediaFilter::default(),
            rerank: None,
        }
    }

    /// List active Items from any of these Source kinds, newest first.
    pub fn from_source_kinds(kinds: impl IntoIterator<Item = SourceKind>) -> Self {
        Self::from_decisions(Vec::new()).with_source_kinds(kinds)
    }

    /// A listing of every Item that passes `filter`, without a text or image query.
    pub fn from_media_filter(filter: MediaFilter) -> Self {
        Self::from_decisions(Vec::new()).with_media_filter(filter)
    }

    pub fn with_rerank(mut self, enabled: bool) -> Self {
        self.rerank = Some(enabled);
        self
    }

    pub fn with_from(mut self, author: impl Into<String>) -> Self {
        self.from = Some(author.into());
        self
    }

    pub fn with_participant(mut self, participant: impl Into<String>) -> Self {
        self.with = Some(participant.into());
        self
    }

    pub(crate) fn has_people(&self) -> bool {
        self.from.is_some() || self.with.is_some()
    }

    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = Some(source.into());
        self
    }

    /// Restrict candidates to the given Source kinds. An empty set allows every kind.
    pub fn with_source_kinds(mut self, kinds: impl IntoIterator<Item = SourceKind>) -> Self {
        self.source_kinds.clear();
        for kind in kinds {
            if !self.source_kinds.contains(&kind) {
                self.source_kinds.push(kind);
            }
        }
        self
    }

    pub fn with_media_filter(mut self, filter: MediaFilter) -> Self {
        self.media_filter = filter;
        self
    }

    pub fn with_decision_filter(mut self, filter: DecisionFilter) -> Self {
        self.decision_filters.push(filter);
        self
    }

    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = limit;
        self
    }

    pub fn with_max_snippet_chars(mut self, max_snippet_chars: usize) -> Self {
        self.max_snippet_chars = max_snippet_chars;
        self
    }

    pub fn with_min_visual_similarity(mut self, min_visual_similarity: f32) -> Self {
        self.min_visual_similarity = min_visual_similarity;
        self
    }

    pub fn with_exclude_self(mut self, exclude_self: bool) -> Self {
        self.exclude_self = exclude_self;
        self
    }

    pub fn with_restrict_reference_image_to_sources(mut self, restrict: bool) -> Self {
        self.restrict_reference_image_to_sources = restrict;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Match {
    /// Only remote Matches have a peer. IDs are scoped to that peer's Catalog.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
    pub item_id: i64,
    pub segment_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub segment_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<i64>,
    pub locator: String,
    pub relative_path: String,
    pub source_name: String,
    pub media_kind: ItemMediaKind,
    pub interpretation_kind: String,
    pub score: f64,
    pub snippet: String,
}

/// [`Match`]es plus whether they are a confident answer (see [`crate::catalog::Catalog::search_closest`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchOutcome {
    pub matches: Vec<Match>,
    /// `false` when no signal cleared its floor (no exact lexical match, no confident dense
    /// match, no visual match at or above the no-match floor): `matches` are only the closest
    /// candidates, and a strict search returns nothing.
    pub confident: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeekView {
    Metadata,
    Excerpts,
    Ocr,
    Keyframe,
    Transcript,
    Decisions,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeekRequest {
    pub locator: String,
    pub item_id: Option<i64>,
    pub segment_id: Option<i64>,
    pub max_chars: usize,
    pub offset: usize,
    pub views: Vec<PeekView>,
    pub keyframe_max_dim: u32,
}

impl PeekRequest {
    pub fn new(locator: impl Into<String>) -> Self {
        Self {
            locator: locator.into(),
            item_id: None,
            segment_id: None,
            max_chars: DEFAULT_PEEK_MAX_CHARS,
            offset: 0,
            views: vec![PeekView::Excerpts],
            keyframe_max_dim: DEFAULT_PEEK_KEYFRAME_MAX_DIM,
        }
    }

    pub fn from_item_id(item_id: i64) -> Self {
        Self {
            locator: format!("item:{item_id}"),
            item_id: Some(item_id),
            segment_id: None,
            max_chars: DEFAULT_PEEK_MAX_CHARS,
            offset: 0,
            views: vec![PeekView::Excerpts],
            keyframe_max_dim: DEFAULT_PEEK_KEYFRAME_MAX_DIM,
        }
    }

    pub fn with_item_id(mut self, item_id: i64) -> Self {
        self.item_id = Some(item_id);
        self
    }

    pub fn with_segment_id(mut self, segment_id: i64) -> Self {
        self.segment_id = Some(segment_id);
        self
    }

    pub fn with_max_chars(mut self, max_chars: usize) -> Self {
        self.max_chars = max_chars;
        self
    }

    pub fn with_offset(mut self, offset: usize) -> Self {
        self.offset = offset;
        self
    }

    pub fn with_view(mut self, view: PeekView) -> Self {
        if !self.views.contains(&view) {
            self.views.push(view);
        }
        self
    }

    pub fn metadata_only(locator: impl Into<String>) -> Self {
        Self {
            locator: locator.into(),
            item_id: None,
            segment_id: None,
            max_chars: DEFAULT_PEEK_MAX_CHARS,
            offset: 0,
            views: vec![PeekView::Metadata],
            keyframe_max_dim: DEFAULT_PEEK_KEYFRAME_MAX_DIM,
        }
    }

    pub fn with_ocr(self) -> Self {
        self.with_view(PeekView::Ocr)
    }

    pub fn with_keyframe(self) -> Self {
        self.with_view(PeekView::Keyframe)
    }

    pub fn with_transcript(self) -> Self {
        self.with_view(PeekView::Transcript)
    }

    pub fn with_decisions(self) -> Self {
        self.with_view(PeekView::Decisions)
    }

    pub fn with_keyframe_max_dim(mut self, max_dim: u32) -> Self {
        self.keyframe_max_dim = max_dim;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Segment {
    pub id: i64,
    pub item_id: i64,
    pub segment_index: usize,
    pub start_ms: i64,
    pub end_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeekSegment {
    pub id: i64,
    pub segment_index: usize,
    pub start_ms: i64,
    pub end_ms: i64,
    pub timestamp_locator: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeekKeyframe {
    pub timestamp_ms: i64,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub byte_len: usize,
    pub data_base64: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeekExcerpt {
    pub interpreter_name: String,
    pub interpreter_version: String,
    pub kind: String,
    pub text: String,
    pub offset: usize,
    pub total_chars: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredDecision {
    pub id: i64,
    pub item_id: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub segment_id: Option<i64>,
    pub model_id: String,
    pub question_key: String,
    pub schema_version: String,
    pub decision_type: String,
    pub outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score: Option<f64>,
    pub confidence: f64,
    pub probabilities: BTreeMap<String, f64>,
    pub created_at_ms: i64,
}

/// Candidate selection source for [`crate::catalog::Catalog::triage`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TriageCandidates {
    /// Explicit Item or Segment locators.
    Locators(Vec<String>),
    /// Candidates returned by a Catalog search query (optionally scoped to a Source).
    Query {
        text: String,
        source: Option<String>,
        limit: usize,
    },
    /// Active Catalog Items (optionally scoped to a Source).
    Active {
        source: Option<String>,
        limit: usize,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TriageOptions {
    pub persist: bool,
    pub primary_question_key: Option<String>,
    pub expected_outcome: Option<String>,
    pub min_confidence: Option<f64>,
    pub min_score: Option<f64>,
    pub top_k: Option<usize>,
}

impl Default for TriageOptions {
    fn default() -> Self {
        Self {
            persist: true,
            primary_question_key: None,
            expected_outcome: None,
            min_confidence: None,
            min_score: None,
            top_k: None,
        }
    }
}

impl TriageOptions {
    pub fn with_persist(mut self, persist: bool) -> Self {
        self.persist = persist;
        self
    }

    pub fn with_primary_question(mut self, question_key: impl Into<String>) -> Self {
        self.primary_question_key = Some(question_key.into());
        self
    }

    pub fn with_expected_outcome(mut self, outcome: impl Into<String>) -> Self {
        self.expected_outcome = Some(outcome.into());
        self
    }

    pub fn with_min_confidence(mut self, min_confidence: f64) -> Self {
        self.min_confidence = Some(min_confidence);
        self
    }

    pub fn with_min_score(mut self, min_score: f64) -> Self {
        self.min_score = Some(min_score);
        self
    }

    pub fn with_top_k(mut self, top_k: usize) -> Self {
        self.top_k = Some(top_k);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeekTranscript {
    pub interpreter_name: String,
    pub interpreter_version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<i64>,
    pub text: String,
    pub offset: usize,
    pub total_chars: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriageTextInput {
    pub id: String,
    pub text: String,
}

impl TriageTextInput {
    pub fn new(id: impl Into<String>, text: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            text: text.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TriageTextItem {
    pub id: String,
    pub text: String,
    pub decisions: Vec<DecisionResult>,
    pub priority_score: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TriageTextsReport {
    pub evaluated: usize,
    pub selected: Vec<TriageTextItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TriageMatchItem {
    pub matched: Match,
    pub decisions: Vec<DecisionResult>,
    pub priority_score: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TriageMatchesReport {
    pub evaluated: usize,
    pub selected: Vec<TriageMatchItem>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PeekResult {
    pub item_id: i64,
    pub locator: String,
    pub relative_path: String,
    pub source_name: String,
    pub media_kind: ItemMediaKind,
    pub status: ItemStatus,
    pub size_bytes: u64,
    pub modified_ms: i64,
    /// Stored width, height, duration, sound and format, once the `media_facts` stage ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<MediaFacts>,
    /// Verified RFC 5322 `Message-ID` from the outer Mail header, when present on an active Mail message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    /// Executor app slug and raw external ID for an active Executor Item, so an Agent can act on it via Executor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor_ref: Option<crate::connector::ExecutorRef>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub segment: Option<PeekSegment>,
    pub excerpts: Vec<PeekExcerpt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keyframe: Option<PeekKeyframe>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript: Option<PeekTranscript>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<StoredDecision>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_formats_fold_common_aliases() {
        for (raw, want) in [
            ("JPG", "jpeg"),
            (".jpeg", "jpeg"),
            ("tif", "tiff"),
            ("HEIF", "heic"),
            ("mov", "mov"),
        ] {
            assert_eq!(normalize_media_format(raw), want, "{raw}");
        }
        let facts = MediaFacts {
            width: Some(1920),
            height: Some(1080),
            duration_ms: Some(12_500),
            has_audio: Some(false),
            format: Some("mov".into()),
            ..MediaFacts::default()
        };
        assert_eq!(facts.summary(), "1920×1080 · 12.5 s · no sound · mov");
        assert_eq!(MediaFacts::default().summary(), "");
        assert!(MediaFilter::default().is_empty());
    }
}
