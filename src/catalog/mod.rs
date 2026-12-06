//! Catalog stores Item locators, Segment timestamps, and Interpretations in SQLite + FTS5 + sqlite-vec.

mod schema;

use crate::connector::{
    ApplePhotosConnector, Connector, ConnectorError, IcloudDriveConnector, ItemMediaKind,
    ItemStatus, LocalFolderConnector, RcloneConnector, ScannedItem, Source, SourceKind,
};
use crate::interpreter::{
    AlignedSegmentTranscript, DEFAULT_DECISION_IMAGE_MAX_DIM, DEFAULT_KEYFRAME_MAX_DIM,
    DecisionImage, DecisionInput, DecisionInterpreter, DecisionQuestion, DecisionResult,
    Interpretation, InterpretationKind, InterpreterError, InterpreterSuite, MAX_KEYFRAME_MAX_DIM,
    MAX_SEGMENT_SAMPLE_FRAMES, OcrInterpreter, SpeechInterpreter, VideoSegmentSpec,
    VisualEmbeddingInterpreter, align_transcript_to_segments, embedding_to_le_bytes, encode_base64,
    extract_audio_wav, extract_keyframe_jpeg, l2_normalize_embedding, probe_has_audio_stream,
    probe_has_video_stream, render_bounded_image_jpeg, sample_segment_frames,
    validate_decision_results,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Once;
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;

pub const DEFAULT_SEARCH_LIMIT: usize = 10;
pub const DEFAULT_MAX_SNIPPET_CHARS: usize = 180;
pub const DEFAULT_PEEK_MAX_CHARS: usize = 1000;
pub const DEFAULT_PEEK_KEYFRAME_MAX_DIM: u32 = DEFAULT_KEYFRAME_MAX_DIM;
/// Default minimum text-to-image cosine similarity for hybrid visual retrieval.
/// Calibrated for Clipstral embeddings so unrelated filler stays below the floor
/// while semantic visual matches remain cleanly above it.
pub const DEFAULT_TEXT_MIN_VISUAL_SIMILARITY: f32 = 0.18;

static REGISTER_SQLITE_VEC: Once = Once::new();

fn ensure_sqlite_vec_registered() {
    REGISTER_SQLITE_VEC.call_once(|| unsafe {
        type AutoExtFn = unsafe extern "C" fn(
            *mut rusqlite::ffi::sqlite3,
            *mut *mut std::ffi::c_char,
            *const rusqlite::ffi::sqlite3_api_routines,
        ) -> std::ffi::c_int;

        let init_fn: AutoExtFn = std::mem::transmute::<*const (), AutoExtFn>(
            sqlite_vec::sqlite3_vec_init as *const (),
        );
        rusqlite::ffi::sqlite3_auto_extension(Some(init_fn));
    });
}

#[derive(Debug, Error)]
pub enum CatalogError {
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
    #[error("item not found for locator: {0}")]
    ItemNotFound(String),
    #[error("segment not found: {0}")]
    SegmentNotFound(String),
    #[error("visual embedding interpreter is required for image similarity search")]
    VisualInterpreterRequired,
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
pub struct SyncReport {
    pub source_name: String,
    pub indexed: usize,
    pub updated: usize,
    pub skipped: usize,
    pub marked_stale: usize,
    pub errors: Vec<SyncItemError>,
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
    pub text: Option<String>,
    pub image_path: Option<PathBuf>,
    pub source: Option<String>,
    pub decision_filters: Vec<DecisionFilter>,
    pub limit: usize,
    pub max_snippet_chars: usize,
    pub min_visual_similarity: f32,
    pub exclude_self: bool,
}

impl SearchQuery {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: Some(text.into()),
            image_path: None,
            source: None,
            decision_filters: Vec::new(),
            limit: DEFAULT_SEARCH_LIMIT,
            max_snippet_chars: DEFAULT_MAX_SNIPPET_CHARS,
            min_visual_similarity: DEFAULT_TEXT_MIN_VISUAL_SIMILARITY,
            exclude_self: false,
        }
    }

    pub fn from_image(path: impl Into<PathBuf>) -> Self {
        Self {
            text: None,
            image_path: Some(path.into()),
            source: None,
            decision_filters: Vec::new(),
            limit: DEFAULT_SEARCH_LIMIT,
            max_snippet_chars: DEFAULT_MAX_SNIPPET_CHARS,
            min_visual_similarity: 0.0,
            exclude_self: true,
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
            decision_filters,
            limit: DEFAULT_SEARCH_LIMIT,
            max_snippet_chars: DEFAULT_MAX_SNIPPET_CHARS,
            min_visual_similarity: 0.0,
            exclude_self: false,
        }
    }

    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = Some(source.into());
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
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Match {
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

pub fn triage_texts(
    messages: &[TriageTextInput],
    questions: &[DecisionQuestion],
    interpreter: &dyn DecisionInterpreter,
    options: &TriageOptions,
) -> Result<TriageTextsReport> {
    if questions.is_empty() {
        return Err(CatalogError::Interpreter(
            InterpreterError::DecisionValidation {
                question_key: String::new(),
                message: "at least one DecisionQuestion is required for triage".to_string(),
            },
        ));
    }

    let mut ranked: Vec<(usize, TriageTextItem)> = Vec::new();
    for (idx, msg) in messages.iter().enumerate() {
        let input = DecisionInput::from_text(&msg.text);
        let results = interpreter.evaluate(&input, questions)?;
        validate_decision_results(questions, &results)?;

        let primary = select_primary_decision(&results, options.primary_question_key.as_deref())
            .ok_or_else(|| {
                CatalogError::Interpreter(InterpreterError::DecisionValidation {
                    question_key: options
                        .primary_question_key
                        .clone()
                        .unwrap_or_default(),
                    message: "primary question key not found in decision results".to_string(),
                })
            })?;

        if !triage_options_accept(primary, options) {
            continue;
        }
        let priority_score = compute_priority_score(primary, options.expected_outcome.as_deref());
        ranked.push((
            idx,
            TriageTextItem {
                id: msg.id.clone(),
                text: msg.text.clone(),
                decisions: results,
                priority_score,
            },
        ));
    }

    ranked.sort_by(|(idx_a, a), (idx_b, b)| {
        b.priority_score
            .total_cmp(&a.priority_score)
            .then_with(|| idx_a.cmp(idx_b))
    });
    if let Some(top_k) = options.top_k {
        ranked.truncate(top_k);
    }

    Ok(TriageTextsReport {
        evaluated: messages.len(),
        selected: ranked.into_iter().map(|(_, item)| item).collect(),
    })
}

fn select_primary_decision<'a>(
    results: &'a [DecisionResult],
    primary_key: Option<&str>,
) -> Option<&'a DecisionResult> {
    match primary_key {
        Some(key) => results.iter().find(|r| r.question_key == key),
        None => results.first(),
    }
}

fn triage_options_accept(primary: &DecisionResult, options: &TriageOptions) -> bool {
    if let Some(ref expected) = options.expected_outcome
        && &primary.outcome != expected
    {
        return false;
    }
    if let Some(min_conf) = options.min_confidence
        && primary.confidence < min_conf
    {
        return false;
    }
    if let Some(min_score) = options.min_score {
        match primary.score {
            Some(val) if val >= min_score => {}
            _ => return false,
        }
    }
    true
}

fn compute_priority_score(primary: &DecisionResult, expected_outcome: Option<&str>) -> f64 {
    if let Some(score) = primary.score {
        return score;
    }
    if primary.decision_type == "noul" {
        if expected_outcome == Some("no") {
            return primary
                .probabilities
                .get("no")
                .copied()
                .unwrap_or(primary.confidence);
        }
        return primary
            .probabilities
            .get("yes")
            .copied()
            .unwrap_or(primary.confidence);
    }
    if let Some(exp) = expected_outcome
        && let Some(p) = primary.probabilities.get(exp)
    {
        return *p;
    }
    primary.confidence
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub segment: Option<PeekSegment>,
    pub excerpts: Vec<PeekExcerpt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keyframe: Option<PeekKeyframe>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcript: Option<PeekTranscript>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub decisions: Vec<StoredDecision>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
}

struct DecisionCandidateRow {
    item_id: i64,
    segment_id: Option<i64>,
    segment_index: Option<usize>,
    start_ms: Option<i64>,
    end_ms: Option<i64>,
    item_locator: String,
    relative_path: String,
    source_name: String,
    media_kind: ItemMediaKind,
}

struct ExistingItem {
    id: i64,
    size_bytes: u64,
    modified_ns: i64,
    content_hash: String,
    status: ItemStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CatalogItemRecord {
    pub id: i64,
    pub source_id: i64,
    pub source_name: String,
    pub source_kind: SourceKind,
    pub source_root: String,
    pub locator: String,
    pub relative_path: String,
    pub size_bytes: u64,
    pub modified_ns: i64,
    pub content_hash: String,
    pub status: ItemStatus,
}

pub(crate) struct ItemLocatorUpdate<'a> {
    pub item_id: i64,
    pub source_id: i64,
    pub new_locator: &'a str,
    pub new_relative_path: &'a str,
    pub size_bytes: u64,
    pub modified_ns: i64,
    pub content_hash: &'a str,
    pub now_ms: i64,
}

pub(crate) struct CatalogMutationGuard {
    _file: Option<std::fs::File>,
}

fn mutation_lock_path_for(catalog_path: &Path) -> Option<PathBuf> {
    if catalog_path == Path::new(":memory:") {
        return None;
    }
    let resolved = std::fs::canonicalize(catalog_path).unwrap_or_else(|_| catalog_path.to_path_buf());
    let mut os = resolved.into_os_string();
    os.push(".mutation.lock");
    Some(PathBuf::from(os))
}

pub struct Catalog {
    conn: Connection,
    lock_path: Option<PathBuf>,
    visual_interpreter: Option<Box<dyn VisualEmbeddingInterpreter>>,
    rclone_bin: Option<PathBuf>,
}

impl Catalog {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        ensure_sqlite_vec_registered();
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(15))?;
        conn.execute_batch(schema::SCHEMA_SQL)?;
        ensure_schema_migrations(&conn)?;
        let lock_path = mutation_lock_path_for(path);
        Ok(Self {
            conn,
            lock_path,
            visual_interpreter: None,
            rclone_bin: None,
        })
    }

    /// Acquires a cross-process advisory exclusive lock coordinating filesystem + Catalog
    /// mutations (`sync`, `execute_plan`, `undo`) while leaving read queries concurrent.
    pub(crate) fn acquire_mutation_lock(&self) -> Result<CatalogMutationGuard> {
        let Some(ref lock_path) = self.lock_path else {
            return Ok(CatalogMutationGuard { _file: None });
        };
        if let Some(parent) = lock_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        file.lock()?;
        Ok(CatalogMutationGuard { _file: Some(file) })
    }

    pub fn with_rclone_bin(mut self, bin: impl Into<PathBuf>) -> Self {
        self.rclone_bin = Some(bin.into());
        self
    }

    pub fn set_rclone_bin(&mut self, bin: Option<PathBuf>) {
        self.rclone_bin = bin;
    }

    pub fn rclone_bin(&self) -> PathBuf {
        if let Some(ref bin) = self.rclone_bin {
            return bin.clone();
        }
        std::env::var_os("OE_RCLONE_BIN")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("rclone"))
    }

    pub fn with_visual_interpreter(
        mut self,
        visual: Box<dyn VisualEmbeddingInterpreter>,
    ) -> Self {
        self.visual_interpreter = Some(visual);
        self
    }

    pub fn set_visual_interpreter(&mut self, visual: Option<Box<dyn VisualEmbeddingInterpreter>>) {
        self.visual_interpreter = visual;
    }

    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    pub(crate) fn conn_mut(&mut self) -> &mut Connection {
        &mut self.conn
    }

    pub(crate) fn lookup_item_for_action(&self, locator: &str) -> Result<Option<CatalogItemRecord>> {
        let query = "SELECT
                items.id,
                items.source_id,
                sources.name,
                sources.kind,
                sources.root_locator,
                items.locator,
                items.relative_path,
                items.size_bytes,
                items.modified_ns,
                items.content_hash,
                items.status
             FROM items
             JOIN sources ON sources.id = items.source_id
             WHERE items.locator = ?1";

        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<CatalogItemRecord> {
            let kind_str: String = row.get(3)?;
            let source_kind = SourceKind::parse(&kind_str).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    3,
                    rusqlite::types::Type::Text,
                    Box::new(CatalogError::UnknownSourceKind(kind_str)),
                )
            })?;
            let status_str: String = row.get(10)?;
            let status = ItemStatus::parse(&status_str).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    10,
                    rusqlite::types::Type::Text,
                    Box::new(CatalogError::UnknownItemStatus(status_str)),
                )
            })?;
            Ok(CatalogItemRecord {
                id: row.get(0)?,
                source_id: row.get(1)?,
                source_name: row.get(2)?,
                source_kind,
                source_root: row.get(4)?,
                locator: row.get(5)?,
                relative_path: row.get(6)?,
                size_bytes: row.get::<_, i64>(7)? as u64,
                modified_ns: row.get(8)?,
                content_hash: row.get(9)?,
                status,
            })
        };

        if let Some(parsed_id) = parse_item_id_locator(locator) {
            return self.lookup_item_by_id(parsed_id);
        }

        if let Some(found) = self
            .conn
            .query_row(query, params![locator], map_row)
            .optional()?
        {
            return Ok(Some(found));
        }

        if let Ok(canonical) = std::fs::canonicalize(locator) {
            let canonical_str = canonical.to_string_lossy().into_owned();
            if canonical_str != locator
                && let Some(found) = self
                    .conn
                    .query_row(query, params![canonical_str], map_row)
                    .optional()?
            {
                return Ok(Some(found));
            }
        }

        if let Some(matched_id) = self.find_unique_item_id_by_normalized_whitespace(locator)? {
            return self.lookup_item_by_id(matched_id);
        }

        Ok(None)
    }

    pub(crate) fn lookup_item_by_id(&self, item_id: i64) -> Result<Option<CatalogItemRecord>> {
        self.conn
            .query_row(
                "SELECT
                    items.id,
                    items.source_id,
                    sources.name,
                    sources.kind,
                    sources.root_locator,
                    items.locator,
                    items.relative_path,
                    items.size_bytes,
                    items.modified_ns,
                    items.content_hash,
                    items.status
                 FROM items
                 JOIN sources ON sources.id = items.source_id
                 WHERE items.id = ?1",
                params![item_id],
                |row| {
                    let kind_str: String = row.get(3)?;
                    let source_kind = SourceKind::parse(&kind_str).ok_or_else(|| {
                        rusqlite::Error::FromSqlConversionFailure(
                            3,
                            rusqlite::types::Type::Text,
                            Box::new(CatalogError::UnknownSourceKind(kind_str)),
                        )
                    })?;
                    let status_str: String = row.get(10)?;
                    let status = ItemStatus::parse(&status_str).ok_or_else(|| {
                        rusqlite::Error::FromSqlConversionFailure(
                            10,
                            rusqlite::types::Type::Text,
                            Box::new(CatalogError::UnknownItemStatus(status_str)),
                        )
                    })?;
                    Ok(CatalogItemRecord {
                        id: row.get(0)?,
                        source_id: row.get(1)?,
                        source_name: row.get(2)?,
                        source_kind,
                        source_root: row.get(4)?,
                        locator: row.get(5)?,
                        relative_path: row.get(6)?,
                        size_bytes: row.get::<_, i64>(7)? as u64,
                        modified_ns: row.get(8)?,
                        content_hash: row.get(9)?,
                        status,
                    })
                },
            )
            .optional()
            .map_err(CatalogError::from)
    }

    pub(crate) fn load_source_for_item(&self, item_id: i64) -> Result<Option<Source>> {
        self.conn
            .query_row(
                "SELECT sources.id, sources.name, sources.kind, sources.root_locator,
                        sources.created_at_ms, sources.last_synced_at_ms
                 FROM items
                 JOIN sources ON sources.id = items.source_id
                 WHERE items.id = ?1",
                params![item_id],
                row_to_source,
            )
            .optional()
            .map_err(CatalogError::from)
    }

    pub(crate) fn connector_for_source(&self, source: &Source) -> Result<Box<dyn Connector>> {
        match source.kind {
            SourceKind::LocalFolder => Ok(Box::new(LocalFolderConnector::new(&source.root_locator))),
            SourceKind::IcloudDrive => Ok(Box::new(IcloudDriveConnector::new(&source.root_locator))),
            SourceKind::ApplePhotos => Ok(Box::new(ApplePhotosConnector::new(&source.root_locator))),
            SourceKind::Rclone => Ok(Box::new(
                RcloneConnector::new(&source.root_locator).with_binary(self.rclone_bin()),
            )),
        }
    }

    pub(crate) fn load_item_decisions(&self, item_id: i64) -> Result<Vec<StoredDecision>> {
        self.load_stored_decisions(item_id, None)
    }

    pub(crate) fn item_has_tag(&self, item_id: i64, tag: &str) -> Result<bool> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM item_tags WHERE item_id = ?1 AND tag = ?2",
            params![item_id, tag],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    pub(crate) fn add_item_tag_in_tx(
        tx: &rusqlite::Transaction<'_>,
        item_id: i64,
        tag: &str,
        now_ms: i64,
    ) -> rusqlite::Result<()> {
        tx.execute(
            "INSERT OR IGNORE INTO item_tags (item_id, tag, created_at_ms)
             VALUES (?1, ?2, ?3)",
            params![item_id, tag, now_ms],
        )?;
        Ok(())
    }

    pub(crate) fn remove_item_tag_in_tx(
        tx: &rusqlite::Transaction<'_>,
        item_id: i64,
        tag: &str,
    ) -> rusqlite::Result<usize> {
        tx.execute(
            "DELETE FROM item_tags WHERE item_id = ?1 AND tag = ?2",
            params![item_id, tag],
        )
    }

    fn load_item_tags(&self, item_id: i64) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(
            "SELECT tag FROM item_tags WHERE item_id = ?1 ORDER BY tag ASC",
        )?;
        let rows = stmt.query_map(params![item_id], |row| row.get::<_, String>(0))?;
        let mut tags = Vec::new();
        for row in rows {
            tags.push(row?);
        }
        Ok(tags)
    }

    pub fn list_item_tags(&self, locator: &str) -> Result<Vec<String>> {
        let (base_locator, _) = parse_segment_locator(locator);
        let item_id = self
            .resolve_item_id(base_locator)?
            .ok_or_else(|| CatalogError::ItemNotFound(locator.to_string()))?;
        self.load_item_tags(item_id)
    }

    pub(crate) fn find_matching_source_for_locator(&self, locator: &str) -> Result<Option<Source>> {
        let sources = self.list_sources()?;

        if let Some((lib_name, _uuid)) = ApplePhotosConnector::parse_locator(locator) {
            for src in sources {
                if src.kind == SourceKind::ApplePhotos
                    && ApplePhotosConnector::library_name_for_root(Path::new(&src.root_locator))
                        == lib_name
                {
                    return Ok(Some(src));
                }
            }
            return Ok(None);
        }

        if let Some((remote, rel_path)) = RcloneConnector::parse_locator(locator) {
            let mut best: Option<(usize, Source)> = None;
            for src in sources {
                if src.kind != SourceKind::Rclone {
                    continue;
                }
                let Some((src_remote, src_sub)) =
                    RcloneConnector::split_remote_root(&src.root_locator)
                else {
                    continue;
                };
                if src_remote != remote {
                    continue;
                }
                let matches_prefix = src_sub.is_empty()
                    || rel_path == src_sub
                    || rel_path.starts_with(&format!("{src_sub}/"));
                if matches_prefix {
                    let score = src_sub.len();
                    if best.as_ref().is_none_or(|(best_len, _)| score >= *best_len) {
                        best = Some((score, src));
                    }
                }
            }
            return Ok(best.map(|(_, src)| src));
        }

        let target = Path::new(locator);
        let mut best: Option<(usize, Source)> = None;
        for src in sources {
            if !matches!(
                src.kind,
                SourceKind::LocalFolder | SourceKind::IcloudDrive | SourceKind::ApplePhotos
            ) {
                continue;
            }
            let root = Path::new(&src.root_locator);
            if target.starts_with(root) {
                let len = src.root_locator.len();
                if best.as_ref().is_none_or(|(best_len, _)| len > *best_len) {
                    best = Some((len, src));
                }
            }
        }
        Ok(best.map(|(_, src)| src))
    }

    pub(crate) fn update_item_locator_in_tx(
        tx: &rusqlite::Transaction<'_>,
        update: &ItemLocatorUpdate<'_>,
    ) -> rusqlite::Result<()> {
        tx.execute(
            "UPDATE items
             SET source_id = ?1,
                 locator = ?2,
                 relative_path = ?3,
                 size_bytes = ?4,
                 modified_ns = ?5,
                 content_hash = ?6,
                 status = 'active',
                 last_seen_at_ms = ?7
             WHERE id = ?8",
            params![
                update.source_id,
                update.new_locator,
                update.new_relative_path,
                update.size_bytes as i64,
                update.modified_ns,
                update.content_hash,
                update.now_ms,
                update.item_id
            ],
        )?;

        // Refresh relative_path in FTS5 index so filename & lexical search reflect the move/rename immediately.
        let mut stmt = tx.prepare("SELECT id, content FROM interpretations WHERE item_id = ?1")?;
        let interps: Vec<(i64, String)> = stmt
            .query_map(params![update.item_id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);

        tx.execute(
            "DELETE FROM interpretations_fts
             WHERE rowid IN (SELECT id FROM interpretations WHERE item_id = ?1)",
            params![update.item_id],
        )?;
        for (interp_id, content) in interps {
            tx.execute(
                "INSERT INTO interpretations_fts (rowid, content, relative_path)
                 VALUES (?1, ?2, ?3)",
                params![interp_id, content, update.new_relative_path],
            )?;
        }

        Ok(())
    }

    pub fn sqlite_vec_version(&self) -> Result<String> {
        let version: String = self
            .conn
            .query_row("SELECT vec_version()", [], |row| row.get(0))?;
        Ok(version)
    }

    pub fn register_local_source(
        &self,
        folder_path: impl AsRef<Path>,
        name: Option<&str>,
    ) -> Result<Source> {
        self.register_directory_source(SourceKind::LocalFolder, folder_path.as_ref(), name, "local")
    }

    pub fn register_icloud_source(
        &self,
        folder_path: impl AsRef<Path>,
        name: Option<&str>,
    ) -> Result<Source> {
        self.register_directory_source(
            SourceKind::IcloudDrive,
            folder_path.as_ref(),
            name,
            "icloud-drive",
        )
    }

    pub fn register_apple_photos_source(
        &self,
        library_path: impl AsRef<Path>,
        name: Option<&str>,
    ) -> Result<Source> {
        let raw_path = library_path.as_ref();
        if !raw_path.exists() {
            return Err(CatalogError::InvalidSourcePath {
                path: raw_path.display().to_string(),
                reason: "Photos library path does not exist".to_string(),
            });
        }
        let canonical = std::fs::canonicalize(raw_path)?;
        if !canonical.is_dir() {
            return Err(CatalogError::InvalidSourcePath {
                path: canonical.display().to_string(),
                reason: "Photos library path is not a directory bundle".to_string(),
            });
        }
        let db_path = canonical.join("database").join("Photos.sqlite");
        if !db_path.is_file() {
            return Err(CatalogError::InvalidSourcePath {
                path: canonical.display().to_string(),
                reason: format!(
                    "expected Apple Photos database at '{}'",
                    db_path.display()
                ),
            });
        }

        let root_locator = canonical.to_string_lossy().into_owned();
        if let Some(existing) = self.find_source_by_root(&root_locator)? {
            return Ok(existing);
        }

        let derived_name = match name {
            Some(explicit) if !explicit.trim().is_empty() => explicit.trim().to_string(),
            _ => ApplePhotosConnector::library_name_for_root(&canonical),
        };

        let now = now_epoch_ms();
        self.conn.execute(
            "INSERT INTO sources (name, kind, root_locator, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![
                derived_name,
                SourceKind::ApplePhotos.as_str(),
                root_locator,
                now
            ],
        )?;

        let id = self.conn.last_insert_rowid();
        Ok(Source {
            id,
            name: derived_name,
            kind: SourceKind::ApplePhotos,
            root_locator,
            created_at_ms: now,
            last_synced_at_ms: None,
        })
    }

    pub fn register_rclone_source(
        &self,
        remote_root: &str,
        name: Option<&str>,
    ) -> Result<Source> {
        let normalized = RcloneConnector::normalize_root(remote_root)?;
        if let Some(existing) = self.find_source_by_root(&normalized)? {
            return Ok(existing);
        }

        let derived_name = match name {
            Some(explicit) if !explicit.trim().is_empty() => explicit.trim().to_string(),
            _ => RcloneConnector::default_source_name(&normalized),
        };

        let now = now_epoch_ms();
        self.conn.execute(
            "INSERT INTO sources (name, kind, root_locator, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![derived_name, SourceKind::Rclone.as_str(), normalized, now],
        )?;

        let id = self.conn.last_insert_rowid();
        Ok(Source {
            id,
            name: derived_name,
            kind: SourceKind::Rclone,
            root_locator: normalized,
            created_at_ms: now,
            last_synced_at_ms: None,
        })
    }

    pub fn register_source(
        &self,
        kind: SourceKind,
        root: &str,
        name: Option<&str>,
    ) -> Result<Source> {
        match kind {
            SourceKind::LocalFolder => self.register_local_source(Path::new(root), name),
            SourceKind::IcloudDrive => self.register_icloud_source(Path::new(root), name),
            SourceKind::ApplePhotos => self.register_apple_photos_source(Path::new(root), name),
            SourceKind::Rclone => self.register_rclone_source(root, name),
        }
    }

    fn register_directory_source(
        &self,
        kind: SourceKind,
        raw_path: &Path,
        name: Option<&str>,
        fallback_name: &str,
    ) -> Result<Source> {
        if !raw_path.exists() {
            return Err(CatalogError::InvalidSourcePath {
                path: raw_path.display().to_string(),
                reason: "path does not exist".to_string(),
            });
        }
        let canonical = std::fs::canonicalize(raw_path)?;
        if !canonical.is_dir() {
            return Err(CatalogError::InvalidSourcePath {
                path: canonical.display().to_string(),
                reason: "path is not a directory".to_string(),
            });
        }
        let root_locator = canonical.to_string_lossy().into_owned();

        if let Some(existing) = self.find_source_by_root(&root_locator)? {
            return Ok(existing);
        }

        let derived_name = match name {
            Some(explicit) if !explicit.trim().is_empty() => explicit.trim().to_string(),
            _ => canonical
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.is_empty() && n != "com~apple~CloudDocs")
                .unwrap_or_else(|| fallback_name.to_string()),
        };

        let now = now_epoch_ms();
        self.conn.execute(
            "INSERT INTO sources (name, kind, root_locator, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![derived_name, kind.as_str(), root_locator, now],
        )?;

        let id = self.conn.last_insert_rowid();
        Ok(Source {
            id,
            name: derived_name,
            kind,
            root_locator,
            created_at_ms: now,
            last_synced_at_ms: None,
        })
    }

    pub fn list_sources(&self) -> Result<Vec<Source>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, kind, root_locator, created_at_ms, last_synced_at_ms
             FROM sources
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], row_to_source)?;
        let mut sources = Vec::new();
        for row in rows {
            sources.push(row?);
        }
        Ok(sources)
    }

    pub fn sync_all_sources(&mut self, interpreters: &InterpreterSuite) -> Result<Vec<SyncReport>> {
        let sources = self.list_sources()?;
        let mut reports = Vec::with_capacity(sources.len());
        for source in sources {
            reports.push(self.sync_source_record(&source, interpreters)?);
        }
        Ok(reports)
    }

    pub fn sync_source(
        &mut self,
        source_name: &str,
        interpreters: &InterpreterSuite,
    ) -> Result<SyncReport> {
        let source = self
            .find_source_by_name(source_name)?
            .ok_or_else(|| CatalogError::SourceNotFound(source_name.to_string()))?;
        self.sync_source_record(&source, interpreters)
    }

    fn sync_source_record(
        &mut self,
        source: &Source,
        interpreters: &InterpreterSuite,
    ) -> Result<SyncReport> {
        let _mutation_guard = self.acquire_mutation_lock()?;
        let connector = self.connector_for_source(source)?;
        let scanned_items = connector.scan()?;
        let existing_items = self.load_existing_items(source.id)?;

        let mut report = SyncReport {
            source_name: source.name.clone(),
            indexed: 0,
            updated: 0,
            skipped: 0,
            marked_stale: 0,
            errors: Vec::new(),
        };

        let now = now_epoch_ms();
        let mut seen_locators = HashSet::with_capacity(scanned_items.len());

        for scanned in scanned_items {
            seen_locators.insert(scanned.locator.clone());

            // Evicted / cloud-only items are cataloged by metadata only — NEVER materialized or downloaded.
            if scanned.cloud_only {
                let content_hash = scanned.content_hash_hint.clone().unwrap_or_else(|| {
                    LocalFolderConnector::hash_str(&format!(
                        "cloud-only:{}:{}:{}",
                        scanned.locator, scanned.size_bytes, scanned.modified_ns
                    ))
                });
                let summary_interp = Interpretation {
                    interpreter_name: "connector_locator_summary".to_string(),
                    interpreter_version: "1".to_string(),
                    kind: InterpretationKind::LocatorSummary,
                    content: scanned.metadata_note.clone().unwrap_or_else(|| {
                        format!(
                            "cloud_only placeholder (not downloaded locally): {}",
                            scanned.relative_path
                        )
                    }),
                };

                if let Some(existing) = existing_items.get(&scanned.locator) {
                    if existing.status == ItemStatus::Active
                        && existing.size_bytes == scanned.size_bytes
                        && existing.modified_ns == scanned.modified_ns
                        && existing.content_hash == content_hash
                    {
                        self.conn.execute(
                            "UPDATE items SET last_seen_at_ms = ?1 WHERE id = ?2",
                            params![now, existing.id],
                        )?;
                        report.skipped += 1;
                        continue;
                    }

                    let tx = self.conn.transaction()?;
                    tx.execute(
                        "UPDATE items
                         SET relative_path = ?1,
                             media_kind = ?2,
                             size_bytes = ?3,
                             modified_ns = ?4,
                             content_hash = ?5,
                             status = 'active',
                             last_seen_at_ms = ?6,
                             indexed_at_ms = ?6
                         WHERE id = ?7",
                        params![
                            scanned.relative_path,
                            scanned.media_kind.as_str(),
                            scanned.size_bytes as i64,
                            scanned.modified_ns,
                            content_hash,
                            now,
                            existing.id
                        ],
                    )?;
                    clear_item_level_interpretations(&tx, existing.id)?;
                    replace_item_interpretation(
                        &tx,
                        existing.id,
                        &scanned.relative_path,
                        Some(&summary_interp),
                        now,
                    )?;
                    clear_item_embeddings(&tx, existing.id)?;
                    clear_item_interpreter_runs(&tx, existing.id)?;
                    tx.commit()?;
                    report.updated += 1;
                } else {
                    let tx = self.conn.transaction()?;
                    tx.execute(
                        "INSERT INTO items (
                             source_id, locator, relative_path, media_kind,
                             size_bytes, modified_ns, content_hash, status,
                             first_seen_at_ms, last_seen_at_ms, indexed_at_ms
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'active', ?8, ?8, ?8)",
                        params![
                            source.id,
                            scanned.locator,
                            scanned.relative_path,
                            scanned.media_kind.as_str(),
                            scanned.size_bytes as i64,
                            scanned.modified_ns,
                            content_hash,
                            now
                        ],
                    )?;
                    let item_id = tx.last_insert_rowid();
                    replace_item_interpretation(
                        &tx,
                        item_id,
                        &scanned.relative_path,
                        Some(&summary_interp),
                        now,
                    )?;
                    tx.commit()?;
                    report.indexed += 1;
                }
                continue;
            }

            if let Some(existing) = existing_items.get(&scanned.locator) {
                if existing.status == ItemStatus::Active
                    && existing.size_bytes == scanned.size_bytes
                    && existing.modified_ns == scanned.modified_ns
                {
                    if let Some(updated) = self.backfill_unchanged_active_item(
                        existing.id,
                        &scanned,
                        connector.as_ref(),
                        interpreters,
                        now,
                        &mut report.errors,
                    )? {
                        if updated {
                            report.updated += 1;
                        } else {
                            self.conn.execute(
                                "UPDATE items SET last_seen_at_ms = ?1 WHERE id = ?2",
                                params![now, existing.id],
                            )?;
                            report.skipped += 1;
                        }
                    }
                    continue;
                }

                let materialized = match connector.materialize(&scanned.locator) {
                    Ok(m) => m,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };
                let local_path = materialized.path();

                let content_hash = match LocalFolderConnector::hash_file(local_path) {
                    Ok(h) => h,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };

                if existing.status == ItemStatus::Active && existing.content_hash == content_hash {
                    drop(materialized);
                    self.conn.execute(
                        "UPDATE items
                         SET size_bytes = ?1, modified_ns = ?2, last_seen_at_ms = ?3
                         WHERE id = ?4",
                        params![scanned.size_bytes as i64, scanned.modified_ns, now, existing.id],
                    )?;
                    if let Some(updated) = self.backfill_unchanged_active_item(
                        existing.id,
                        &scanned,
                        connector.as_ref(),
                        interpreters,
                        now,
                        &mut report.errors,
                    )? {
                        if updated {
                            report.updated += 1;
                        } else {
                            report.skipped += 1;
                        }
                    }
                    continue;
                }

                let mut interpretation = match interpreters.interpret(local_path, scanned.media_kind) {
                    Ok(interp) => interp,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };
                if interpretation
                    .as_ref()
                    .is_none_or(|i| i.content.trim().is_empty())
                    && let Some(ref note) = scanned.metadata_note
                {
                    interpretation = Some(Interpretation {
                        interpreter_name: "connector_locator_summary".to_string(),
                        interpreter_version: "1".to_string(),
                        kind: InterpretationKind::LocatorSummary,
                        content: note.clone(),
                    });
                }

                let media_segments = if matches!(
                    scanned.media_kind,
                    ItemMediaKind::Video | ItemMediaKind::Audio
                ) {
                    match interpreters.slice_video(local_path) {
                        Ok(segs) => segs,
                        Err(err) => {
                            report.errors.push(SyncItemError {
                                locator: scanned.locator,
                                message: err.to_string(),
                            });
                            continue;
                        }
                    }
                } else {
                    Vec::new()
                };

                let computed_embeddings = match compute_visual_embeddings_for_item(
                    local_path,
                    scanned.media_kind,
                    &media_segments,
                    interpreters.visual(),
                ) {
                    Ok(embs) => embs,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };

                let computed_transcripts = match compute_transcripts_for_item(
                    local_path,
                    scanned.media_kind,
                    &media_segments,
                    interpreters.speech(),
                ) {
                    Ok(transcripts) => transcripts,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };

                let computed_video_ocr = match compute_video_segment_ocr(
                    local_path,
                    scanned.media_kind,
                    &media_segments,
                    interpreters.ocr(),
                ) {
                    Ok(ocr_entries) => ocr_entries,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };

                // Release any temporary cloud copy immediately after Interpreters finish (ADR 0002).
                drop(materialized);

                let tx = self.conn.transaction()?;
                tx.execute(
                    "UPDATE items
                     SET relative_path = ?1,
                         media_kind = ?2,
                         size_bytes = ?3,
                         modified_ns = ?4,
                         content_hash = ?5,
                         status = 'active',
                         last_seen_at_ms = ?6,
                         indexed_at_ms = ?6
                     WHERE id = ?7",
                    params![
                        scanned.relative_path,
                        scanned.media_kind.as_str(),
                        scanned.size_bytes as i64,
                        scanned.modified_ns,
                        content_hash,
                        now,
                        existing.id
                    ],
                )?;
                clear_item_level_interpretations(&tx, existing.id)?;
                replace_item_interpretation(
                    &tx,
                    existing.id,
                    &scanned.relative_path,
                    interpretation.as_ref(),
                    now,
                )?;
                let inserted_segments = if matches!(
                    scanned.media_kind,
                    ItemMediaKind::Video | ItemMediaKind::Audio
                ) {
                    replace_item_segments(&tx, existing.id, &media_segments)?
                } else {
                    Vec::new()
                };
                if scanned.media_kind == ItemMediaKind::Video {
                    replace_item_segment_ocr(
                        &tx,
                        existing.id,
                        &scanned.relative_path,
                        interpreters.ocr().name(),
                        interpreters.ocr().version(),
                        &inserted_segments,
                        &computed_video_ocr,
                        now,
                    )?;
                }
                if let Some(speech) = interpreters.speech() {
                    replace_item_transcripts(
                        &tx,
                        existing.id,
                        &scanned.relative_path,
                        speech.name(),
                        speech.version(),
                        &inserted_segments,
                        &computed_transcripts,
                        now,
                    )?;
                }
                if let Some(visual) = interpreters.visual() {
                    replace_item_embeddings(
                        &tx,
                        existing.id,
                        visual.name(),
                        visual.version(),
                        &inserted_segments,
                        &computed_embeddings,
                        now,
                    )?;
                } else {
                    clear_item_embeddings(&tx, existing.id)?;
                }
                clear_item_interpreter_runs(&tx, existing.id)?;
                record_completed_interpreter_runs(
                    &tx,
                    existing.id,
                    scanned.media_kind,
                    interpreters,
                    now,
                )?;
                tx.commit()?;
                report.updated += 1;
            } else {
                let materialized = match connector.materialize(&scanned.locator) {
                    Ok(m) => m,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };
                let local_path = materialized.path();

                let content_hash = match LocalFolderConnector::hash_file(local_path) {
                    Ok(h) => h,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };

                let mut interpretation = match interpreters.interpret(local_path, scanned.media_kind) {
                    Ok(interp) => interp,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };
                if interpretation
                    .as_ref()
                    .is_none_or(|i| i.content.trim().is_empty())
                    && let Some(ref note) = scanned.metadata_note
                {
                    interpretation = Some(Interpretation {
                        interpreter_name: "connector_locator_summary".to_string(),
                        interpreter_version: "1".to_string(),
                        kind: InterpretationKind::LocatorSummary,
                        content: note.clone(),
                    });
                }

                let media_segments = if matches!(
                    scanned.media_kind,
                    ItemMediaKind::Video | ItemMediaKind::Audio
                ) {
                    match interpreters.slice_video(local_path) {
                        Ok(segs) => segs,
                        Err(err) => {
                            report.errors.push(SyncItemError {
                                locator: scanned.locator,
                                message: err.to_string(),
                            });
                            continue;
                        }
                    }
                } else {
                    Vec::new()
                };

                let computed_embeddings = match compute_visual_embeddings_for_item(
                    local_path,
                    scanned.media_kind,
                    &media_segments,
                    interpreters.visual(),
                ) {
                    Ok(embs) => embs,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };

                let computed_transcripts = match compute_transcripts_for_item(
                    local_path,
                    scanned.media_kind,
                    &media_segments,
                    interpreters.speech(),
                ) {
                    Ok(transcripts) => transcripts,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };

                let computed_video_ocr = match compute_video_segment_ocr(
                    local_path,
                    scanned.media_kind,
                    &media_segments,
                    interpreters.ocr(),
                ) {
                    Ok(ocr_entries) => ocr_entries,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };

                // Release any temporary cloud copy immediately after Interpreters finish (ADR 0002).
                drop(materialized);

                let tx = self.conn.transaction()?;
                tx.execute(
                    "INSERT INTO items (
                         source_id, locator, relative_path, media_kind,
                         size_bytes, modified_ns, content_hash, status,
                         first_seen_at_ms, last_seen_at_ms, indexed_at_ms
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'active', ?8, ?8, ?8)",
                    params![
                        source.id,
                        scanned.locator,
                        scanned.relative_path,
                        scanned.media_kind.as_str(),
                        scanned.size_bytes as i64,
                        scanned.modified_ns,
                        content_hash,
                        now
                    ],
                )?;
                let item_id = tx.last_insert_rowid();
                replace_item_interpretation(
                    &tx,
                    item_id,
                    &scanned.relative_path,
                    interpretation.as_ref(),
                    now,
                )?;
                let inserted_segments = if matches!(
                    scanned.media_kind,
                    ItemMediaKind::Video | ItemMediaKind::Audio
                ) {
                    replace_item_segments(&tx, item_id, &media_segments)?
                } else {
                    Vec::new()
                };
                if scanned.media_kind == ItemMediaKind::Video {
                    replace_item_segment_ocr(
                        &tx,
                        item_id,
                        &scanned.relative_path,
                        interpreters.ocr().name(),
                        interpreters.ocr().version(),
                        &inserted_segments,
                        &computed_video_ocr,
                        now,
                    )?;
                }
                if let Some(speech) = interpreters.speech() {
                    replace_item_transcripts(
                        &tx,
                        item_id,
                        &scanned.relative_path,
                        speech.name(),
                        speech.version(),
                        &inserted_segments,
                        &computed_transcripts,
                        now,
                    )?;
                }
                if let Some(visual) = interpreters.visual() {
                    replace_item_embeddings(
                        &tx,
                        item_id,
                        visual.name(),
                        visual.version(),
                        &inserted_segments,
                        &computed_embeddings,
                        now,
                    )?;
                }
                record_completed_interpreter_runs(
                    &tx,
                    item_id,
                    scanned.media_kind,
                    interpreters,
                    now,
                )?;
                tx.commit()?;
                report.indexed += 1;
            }
        }

        for (locator, existing) in &existing_items {
            if existing.status == ItemStatus::Active && !seen_locators.contains(locator) {
                self.conn.execute(
                    "UPDATE items SET status = 'stale' WHERE id = ?1",
                    params![existing.id],
                )?;
                report.marked_stale += 1;
            }
        }

        self.conn.execute(
            "UPDATE sources SET last_synced_at_ms = ?1 WHERE id = ?2",
            params![now, source.id],
        )?;

        Ok(report)
    }

    /// Runs selective interpreter backfills (PDF, OCR, visual embeddings, and speech transcripts)
    /// for an already-indexed, unchanged active Item without re-running unrelated Interpreters.
    fn backfill_unchanged_active_item(
        &mut self,
        item_id: i64,
        scanned: &ScannedItem,
        connector: &dyn Connector,
        interpreters: &InterpreterSuite,
        now_ms: i64,
        errors: &mut Vec<SyncItemError>,
    ) -> Result<Option<bool>> {
        if scanned.cloud_only {
            return Ok(Some(false));
        }
        let pdf_res = self.backfill_upgraded_pdf_interpretation(
            item_id,
            scanned,
            connector,
            interpreters,
            now_ms,
            errors,
        )?;
        let ocr_res = self.backfill_upgraded_ocr_interpretation(
            item_id,
            scanned,
            connector,
            interpreters,
            now_ms,
            errors,
        )?;
        let visual_res = self.backfill_missing_visual_embeddings(
            item_id,
            scanned,
            connector,
            interpreters,
            now_ms,
            errors,
        )?;
        let speech_res = self.backfill_missing_transcripts(
            item_id,
            scanned,
            connector,
            interpreters,
            now_ms,
            errors,
        )?;
        match (pdf_res, ocr_res, visual_res, speech_res) {
            (None, _, _, _) | (_, None, _, _) | (_, _, None, _) | (_, _, _, None) => Ok(None),
            (Some(p), Some(o), Some(v), Some(s)) => Ok(Some(p || o || v || s)),
        }
    }

    /// Selectively re-runs only the PDF Interpreter when its `(name, version)` differs from what's stored.
    fn backfill_upgraded_pdf_interpretation(
        &mut self,
        item_id: i64,
        scanned: &ScannedItem,
        connector: &dyn Connector,
        interpreters: &InterpreterSuite,
        now_ms: i64,
        errors: &mut Vec<SyncItemError>,
    ) -> Result<Option<bool>> {
        if scanned.media_kind != ItemMediaKind::Pdf {
            return Ok(Some(false));
        }
        let pdf = interpreters.pdf();
        if has_current_interpreter_run(
            &self.conn,
            item_id,
            InterpreterStage::Pdf,
            pdf.name(),
            pdf.version(),
        )? {
            return Ok(Some(false));
        }
        let existing_match: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM interpretations
             WHERE item_id = ?1
               AND segment_id IS NULL
               AND kind = 'pdf_text'
               AND interpreter_name = ?2
               AND interpreter_version = ?3",
            params![item_id, pdf.name(), pdf.version()],
            |row| row.get(0),
        )?;
        if existing_match > 0 {
            return Ok(Some(false));
        }

        let existing_any_pdf: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM interpretations
             WHERE item_id = ?1 AND segment_id IS NULL AND kind = 'pdf_text'",
            params![item_id],
            |row| row.get(0),
        )?;

        let materialized = match connector.materialize(&scanned.locator) {
            Ok(m) => m,
            Err(err) => {
                errors.push(SyncItemError {
                    locator: scanned.locator.clone(),
                    message: err.to_string(),
                });
                return Ok(None);
            }
        };
        let content = match pdf.extract_text(materialized.path()) {
            Ok(text) => text,
            Err(err) => {
                errors.push(SyncItemError {
                    locator: scanned.locator.clone(),
                    message: err.to_string(),
                });
                return Ok(None);
            }
        };
        drop(materialized);

        let is_empty = content.trim().is_empty();
        let interp = Interpretation {
            interpreter_name: pdf.name().to_string(),
            interpreter_version: pdf.version().to_string(),
            kind: InterpretationKind::PdfText,
            content,
        };
        let tx = self.conn.transaction()?;
        record_interpreter_run(
            &tx,
            item_id,
            InterpreterStage::Pdf,
            pdf.name(),
            pdf.version(),
            now_ms,
        )?;
        if is_empty && existing_any_pdf == 0 {
            tx.commit()?;
            return Ok(Some(false));
        }
        replace_item_interpretation(&tx, item_id, &scanned.relative_path, Some(&interp), now_ms)?;
        tx.execute(
            "UPDATE items SET last_seen_at_ms = ?1, indexed_at_ms = ?1 WHERE id = ?2",
            params![now_ms, item_id],
        )?;
        tx.commit()?;
        Ok(Some(true))
    }

    /// Selectively re-runs only the OCR Interpreter (on Images and Video Segment keyframes)
    /// when its `(name, version)` differs from what's stored.
    fn backfill_upgraded_ocr_interpretation(
        &mut self,
        item_id: i64,
        scanned: &ScannedItem,
        connector: &dyn Connector,
        interpreters: &InterpreterSuite,
        now_ms: i64,
        errors: &mut Vec<SyncItemError>,
    ) -> Result<Option<bool>> {
        let ocr = interpreters.ocr();
        match scanned.media_kind {
            ItemMediaKind::Image => {
                if has_current_interpreter_run(
                    &self.conn,
                    item_id,
                    InterpreterStage::Ocr,
                    ocr.name(),
                    ocr.version(),
                )? {
                    return Ok(Some(false));
                }
                let existing_match: i64 = self.conn.query_row(
                    "SELECT COUNT(*) FROM interpretations
                     WHERE item_id = ?1
                       AND segment_id IS NULL
                       AND kind = 'ocr'
                       AND interpreter_name = ?2
                       AND interpreter_version = ?3",
                    params![item_id, ocr.name(), ocr.version()],
                    |row| row.get(0),
                )?;
                if existing_match > 0 {
                    return Ok(Some(false));
                }

                let any_ocr: i64 = self.conn.query_row(
                    "SELECT COUNT(*) FROM interpretations
                     WHERE item_id = ?1 AND segment_id IS NULL AND kind = 'ocr'",
                    params![item_id],
                    |row| row.get(0),
                )?;
                let has_any_ocr_run =
                    has_any_interpreter_run(&self.conn, item_id, InterpreterStage::Ocr)?;
                // For legacy Catalogs (no `interpreter_runs` marker yet), if an Apple Photos image
                // had empty OCR and fell back to a connector summary, avoid re-running OCR unless
                // an older OCR interpretation existed. When an older `interpreter_runs` marker
                // exists, always re-run the upgraded OCR interpreter.
                if scanned.metadata_note.is_some() && any_ocr == 0 && !has_any_ocr_run {
                    return Ok(Some(false));
                }

                let materialized = match connector.materialize(&scanned.locator) {
                    Ok(m) => m,
                    Err(err) => {
                        errors.push(SyncItemError {
                            locator: scanned.locator.clone(),
                            message: err.to_string(),
                        });
                        return Ok(None);
                    }
                };
                let content = match ocr.extract_text(materialized.path()) {
                    Ok(text) => text,
                    Err(err) => {
                        errors.push(SyncItemError {
                            locator: scanned.locator.clone(),
                            message: err.to_string(),
                        });
                        return Ok(None);
                    }
                };
                drop(materialized);

                let is_empty = content.trim().is_empty();
                let interp = Interpretation {
                    interpreter_name: ocr.name().to_string(),
                    interpreter_version: ocr.version().to_string(),
                    kind: InterpretationKind::Ocr,
                    content,
                };
                let tx = self.conn.transaction()?;
                record_interpreter_run(
                    &tx,
                    item_id,
                    InterpreterStage::Ocr,
                    ocr.name(),
                    ocr.version(),
                    now_ms,
                )?;
                if is_empty && any_ocr == 0 {
                    tx.commit()?;
                    return Ok(Some(false));
                }
                replace_item_interpretation(
                    &tx,
                    item_id,
                    &scanned.relative_path,
                    Some(&interp),
                    now_ms,
                )?;
                tx.execute(
                    "UPDATE items SET last_seen_at_ms = ?1, indexed_at_ms = ?1 WHERE id = ?2",
                    params![now_ms, item_id],
                )?;
                tx.commit()?;
                Ok(Some(true))
            }
            ItemMediaKind::Video => {
                if has_current_interpreter_run(
                    &self.conn,
                    item_id,
                    InterpreterStage::Ocr,
                    ocr.name(),
                    ocr.version(),
                )? {
                    return Ok(Some(false));
                }
                let existing_match: i64 = self.conn.query_row(
                    "SELECT COUNT(*) FROM interpretations
                     WHERE item_id = ?1
                       AND segment_id IS NOT NULL
                       AND kind = 'ocr'
                       AND interpreter_name = ?2
                       AND interpreter_version = ?3",
                    params![item_id, ocr.name(), ocr.version()],
                    |row| row.get(0),
                )?;
                if existing_match > 0 {
                    return Ok(Some(false));
                }

                let existing_any_ocr: i64 = self.conn.query_row(
                    "SELECT COUNT(*) FROM interpretations
                     WHERE item_id = ?1
                       AND segment_id IS NOT NULL
                       AND kind = 'ocr'",
                    params![item_id],
                    |row| row.get(0),
                )?;

                let materialized = match connector.materialize(&scanned.locator) {
                    Ok(m) => m,
                    Err(err) => {
                        errors.push(SyncItemError {
                            locator: scanned.locator.clone(),
                            message: err.to_string(),
                        });
                        return Ok(None);
                    }
                };
                let local_path = materialized.path();

                let (inserted_segments, segment_specs) = {
                    let mut stmt = self.conn.prepare(
                        "SELECT id, segment_index, start_ms, end_ms
                         FROM segments
                         WHERE item_id = ?1
                         ORDER BY segment_index ASC, start_ms ASC",
                    )?;
                    let rows: Vec<(i64, VideoSegmentSpec)> = stmt
                        .query_map(params![item_id], |row| {
                            Ok((
                                row.get::<_, i64>(0)?,
                                VideoSegmentSpec {
                                    segment_index: row.get::<_, i64>(1)? as usize,
                                    start_ms: row.get(2)?,
                                    end_ms: row.get(3)?,
                                },
                            ))
                        })?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    drop(stmt);

                    if rows.is_empty() {
                        let specs = match interpreters.slice_video(local_path) {
                            Ok(s) => s,
                            Err(err) => {
                                errors.push(SyncItemError {
                                    locator: scanned.locator.clone(),
                                    message: err.to_string(),
                                });
                                return Ok(None);
                            }
                        };
                        let tx = self.conn.transaction()?;
                        let inserted = replace_item_segments(&tx, item_id, &specs)?;
                        tx.commit()?;
                        (inserted, specs)
                    } else {
                        let specs = rows.iter().map(|(_, spec)| *spec).collect();
                        (rows, specs)
                    }
                };

                let computed_ocr = match compute_video_segment_ocr(
                    local_path,
                    scanned.media_kind,
                    &segment_specs,
                    ocr,
                ) {
                    Ok(entries) => entries,
                    Err(err) => {
                        errors.push(SyncItemError {
                            locator: scanned.locator.clone(),
                            message: err.to_string(),
                        });
                        return Ok(None);
                    }
                };
                drop(materialized);

                if computed_ocr.is_empty() && existing_any_ocr == 0 {
                    let tx = self.conn.transaction()?;
                    record_interpreter_run(
                        &tx,
                        item_id,
                        InterpreterStage::Ocr,
                        ocr.name(),
                        ocr.version(),
                        now_ms,
                    )?;
                    tx.commit()?;
                    return Ok(Some(false));
                }

                let tx = self.conn.transaction()?;
                replace_item_segment_ocr(
                    &tx,
                    item_id,
                    &scanned.relative_path,
                    ocr.name(),
                    ocr.version(),
                    &inserted_segments,
                    &computed_ocr,
                    now_ms,
                )?;
                record_interpreter_run(
                    &tx,
                    item_id,
                    InterpreterStage::Ocr,
                    ocr.name(),
                    ocr.version(),
                    now_ms,
                )?;
                tx.execute(
                    "UPDATE items SET last_seen_at_ms = ?1, indexed_at_ms = ?1 WHERE id = ?2",
                    params![now_ms, item_id],
                )?;
                tx.commit()?;
                Ok(Some(true))
            }
            ItemMediaKind::Text | ItemMediaKind::Pdf | ItemMediaKind::Audio => Ok(Some(false)),
        }
    }

    /// Backfills speech transcripts for an already-indexed active Audio or Video item
    /// if a SpeechInterpreter is active and transcripts for its `(name, version)` are absent.
    /// Returns `Ok(None)` if an error occurred and was recorded in `errors`.
    fn backfill_missing_transcripts(
        &mut self,
        item_id: i64,
        scanned: &ScannedItem,
        connector: &dyn Connector,
        interpreters: &InterpreterSuite,
        now_ms: i64,
        errors: &mut Vec<SyncItemError>,
    ) -> Result<Option<bool>> {
        let Some(speech) = interpreters.speech() else {
            return Ok(Some(false));
        };
        if !matches!(
            scanned.media_kind,
            ItemMediaKind::Video | ItemMediaKind::Audio
        ) {
            return Ok(Some(false));
        }

        if has_current_interpreter_run(
            &self.conn,
            item_id,
            InterpreterStage::Speech,
            speech.name(),
            speech.version(),
        )? {
            return Ok(Some(false));
        }
        let existing_count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM interpretations
             WHERE item_id = ?1
               AND kind = 'transcript'
               AND interpreter_name = ?2
               AND interpreter_version = ?3",
            params![item_id, speech.name(), speech.version()],
            |row| row.get(0),
        )?;
        if existing_count > 0 {
            return Ok(Some(false));
        }

        let existing_any_transcripts: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM interpretations
             WHERE item_id = ?1 AND kind = 'transcript'",
            params![item_id],
            |row| row.get(0),
        )?;

        let materialized = match connector.materialize(&scanned.locator) {
            Ok(m) => m,
            Err(err) => {
                errors.push(SyncItemError {
                    locator: scanned.locator.clone(),
                    message: err.to_string(),
                });
                return Ok(None);
            }
        };
        let local_path = materialized.path();

        let has_audio = match probe_has_audio_stream(local_path) {
            Ok(flag) => flag,
            Err(err) => {
                errors.push(SyncItemError {
                    locator: scanned.locator.clone(),
                    message: err.to_string(),
                });
                return Ok(None);
            }
        };
        if !has_audio {
            drop(materialized);
            let tx = self.conn.transaction()?;
            record_interpreter_run(
                &tx,
                item_id,
                InterpreterStage::Speech,
                speech.name(),
                speech.version(),
                now_ms,
            )?;
            if existing_any_transcripts == 0 {
                tx.commit()?;
                return Ok(Some(false));
            }
            replace_item_transcripts(
                &tx,
                item_id,
                &scanned.relative_path,
                speech.name(),
                speech.version(),
                &[],
                &[],
                now_ms,
            )?;
            tx.execute(
                "UPDATE items SET last_seen_at_ms = ?1, indexed_at_ms = ?1 WHERE id = ?2",
                params![now_ms, item_id],
            )?;
            tx.commit()?;
            return Ok(Some(true));
        }

        let (inserted_segments, segment_specs) = {
            let mut stmt = self.conn.prepare(
                "SELECT id, segment_index, start_ms, end_ms
                 FROM segments
                 WHERE item_id = ?1
                 ORDER BY segment_index ASC, start_ms ASC",
            )?;
            let rows: Vec<(i64, VideoSegmentSpec)> = stmt
                .query_map(params![item_id], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        VideoSegmentSpec {
                            segment_index: row.get::<_, i64>(1)? as usize,
                            start_ms: row.get(2)?,
                            end_ms: row.get(3)?,
                        },
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            drop(stmt);

            if rows.is_empty() {
                let specs = match interpreters.slice_video(local_path) {
                    Ok(s) => s,
                    Err(err) => {
                        errors.push(SyncItemError {
                            locator: scanned.locator.clone(),
                            message: err.to_string(),
                        });
                        return Ok(None);
                    }
                };
                let tx = self.conn.transaction()?;
                let inserted = replace_item_segments(&tx, item_id, &specs)?;
                tx.commit()?;
                (inserted, specs)
            } else {
                let specs = rows.iter().map(|(_, spec)| *spec).collect();
                (rows, specs)
            }
        };

        let computed_transcripts = match compute_transcripts_for_item(
            local_path,
            scanned.media_kind,
            &segment_specs,
            Some(speech),
        ) {
            Ok(transcripts) => transcripts,
            Err(err) => {
                errors.push(SyncItemError {
                    locator: scanned.locator.clone(),
                    message: err.to_string(),
                });
                return Ok(None);
            }
        };
        drop(materialized);

        if computed_transcripts.is_empty() && existing_any_transcripts == 0 {
            let tx = self.conn.transaction()?;
            record_interpreter_run(
                &tx,
                item_id,
                InterpreterStage::Speech,
                speech.name(),
                speech.version(),
                now_ms,
            )?;
            tx.commit()?;
            return Ok(Some(false));
        }

        let tx = self.conn.transaction()?;
        replace_item_transcripts(
            &tx,
            item_id,
            &scanned.relative_path,
            speech.name(),
            speech.version(),
            &inserted_segments,
            &computed_transcripts,
            now_ms,
        )?;
        record_interpreter_run(
            &tx,
            item_id,
            InterpreterStage::Speech,
            speech.name(),
            speech.version(),
            now_ms,
        )?;
        tx.execute(
            "UPDATE items SET last_seen_at_ms = ?1, indexed_at_ms = ?1 WHERE id = ?2",
            params![now_ms, item_id],
        )?;
        tx.commit()?;
        Ok(Some(true))
    }

    /// Backfills visual embeddings for an already-indexed active Image or Video item
    /// if a VisualEmbeddingInterpreter is active and embeddings for its `(name, version)` are absent.
    /// Returns `Ok(None)` if an error occurred and was recorded in `errors`.
    fn backfill_missing_visual_embeddings(
        &mut self,
        item_id: i64,
        scanned: &ScannedItem,
        connector: &dyn Connector,
        interpreters: &InterpreterSuite,
        now_ms: i64,
        errors: &mut Vec<SyncItemError>,
    ) -> Result<Option<bool>> {
        let Some(visual) = interpreters.visual() else {
            return Ok(Some(false));
        };
        if !matches!(scanned.media_kind, ItemMediaKind::Image | ItemMediaKind::Video) {
            return Ok(Some(false));
        }

        if has_current_interpreter_run(
            &self.conn,
            item_id,
            InterpreterStage::Visual,
            visual.name(),
            visual.version(),
        )? {
            return Ok(Some(false));
        }
        let existing_count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM embeddings
             WHERE item_id = ?1 AND interpreter_name = ?2 AND interpreter_version = ?3",
            params![item_id, visual.name(), visual.version()],
            |row| row.get(0),
        )?;
        if existing_count > 0 {
            return Ok(Some(false));
        }

        let existing_any_embeddings: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM embeddings WHERE item_id = ?1",
            params![item_id],
            |row| row.get(0),
        )?;

        let materialized = match connector.materialize(&scanned.locator) {
            Ok(m) => m,
            Err(err) => {
                errors.push(SyncItemError {
                    locator: scanned.locator.clone(),
                    message: err.to_string(),
                });
                return Ok(None);
            }
        };
        let local_path = materialized.path();

        let (inserted_segments, video_specs) = if scanned.media_kind == ItemMediaKind::Video {
            let mut stmt = self.conn.prepare(
                "SELECT id, segment_index, start_ms, end_ms
                 FROM segments
                 WHERE item_id = ?1
                 ORDER BY segment_index ASC, start_ms ASC",
            )?;
            let rows: Vec<(i64, VideoSegmentSpec)> = stmt
                .query_map(params![item_id], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        VideoSegmentSpec {
                            segment_index: row.get::<_, i64>(1)? as usize,
                            start_ms: row.get(2)?,
                            end_ms: row.get(3)?,
                        },
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            drop(stmt);

            if rows.is_empty() {
                let specs = match interpreters.slice_video(local_path) {
                    Ok(s) => s,
                    Err(err) => {
                        errors.push(SyncItemError {
                            locator: scanned.locator.clone(),
                            message: err.to_string(),
                        });
                        return Ok(None);
                    }
                };
                let tx = self.conn.transaction()?;
                let inserted = replace_item_segments(&tx, item_id, &specs)?;
                tx.commit()?;
                (inserted, specs)
            } else {
                let specs = rows.iter().map(|(_, spec)| *spec).collect();
                (rows, specs)
            }
        } else {
            (Vec::new(), Vec::new())
        };

        let computed = match compute_visual_embeddings_for_item(
            local_path,
            scanned.media_kind,
            &video_specs,
            Some(visual),
        ) {
            Ok(embs) => embs,
            Err(err) => {
                errors.push(SyncItemError {
                    locator: scanned.locator.clone(),
                    message: err.to_string(),
                });
                return Ok(None);
            }
        };
        drop(materialized);

        if computed.is_empty() && existing_any_embeddings == 0 {
            let tx = self.conn.transaction()?;
            record_interpreter_run(
                &tx,
                item_id,
                InterpreterStage::Visual,
                visual.name(),
                visual.version(),
                now_ms,
            )?;
            tx.commit()?;
            return Ok(Some(false));
        }

        let tx = self.conn.transaction()?;
        replace_item_embeddings(
            &tx,
            item_id,
            visual.name(),
            visual.version(),
            &inserted_segments,
            &computed,
            now_ms,
        )?;
        record_interpreter_run(
            &tx,
            item_id,
            InterpreterStage::Visual,
            visual.name(),
            visual.version(),
            now_ms,
        )?;
        tx.execute(
            "UPDATE items SET last_seen_at_ms = ?1, indexed_at_ms = ?1 WHERE id = ?2",
            params![now_ms, item_id],
        )?;
        tx.commit()?;
        Ok(Some(true))
    }

    pub fn search(&self, query: &SearchQuery) -> Result<Vec<Match>> {
        self.search_inner(query, self.visual_interpreter.as_deref())
    }

    pub fn search_with_visual(
        &self,
        query: &SearchQuery,
        visual: &dyn VisualEmbeddingInterpreter,
    ) -> Result<Vec<Match>> {
        self.search_inner(query, Some(visual))
    }

    fn search_inner(
        &self,
        query: &SearchQuery,
        visual: Option<&dyn VisualEmbeddingInterpreter>,
    ) -> Result<Vec<Match>> {
        let limit = query.limit.max(1);
        let max_snippet_chars = query.max_snippet_chars.max(16);
        let has_decision_filters = !query.decision_filters.is_empty();
        let fetch_limit = if has_decision_filters {
            (limit * 8).max(64)
        } else {
            limit
        };

        // 1. Reference-image pure visual similarity search.
        if let Some(ref image_path) = query.image_path {
            let visual = visual.ok_or(CatalogError::VisualInterpreterRequired)?;
            let resolved_path = self.resolve_reference_image_path(image_path)?;
            let self_item_id = if query.exclude_self {
                self.resolve_item_id(&resolved_path.to_string_lossy())?
            } else {
                None
            };
            let raw_embedding = visual.embed_image(&resolved_path)?;
            let normalized = l2_normalize_embedding(raw_embedding, visual.dimension())?;
            let knn_limit = fetch_limit.saturating_add(usize::from(self_item_id.is_some()));
            let mut hits = self.search_visual_knn(
                &normalized,
                query.source.as_deref(),
                knn_limit,
                max_snippet_chars,
                query.min_visual_similarity,
            )?;
            if let Some(excluded_id) = self_item_id {
                hits.retain(|m| m.item_id != excluded_id);
            }
            hits.truncate(fetch_limit);
            return self.apply_decision_filters_to_matches(hits, &query.decision_filters, limit);
        }

        let trimmed_text = query
            .text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        // 2. Decision-only search without a text or image query.
        let Some(raw_text) = trimmed_text else {
            if has_decision_filters {
                return self.search_by_decisions(
                    &query.decision_filters,
                    query.source.as_deref(),
                    limit,
                    max_snippet_chars,
                );
            }
            return Ok(Vec::new());
        };

        // 3. Check whether we can run hybrid lexical + visual RRF search.
        let has_embeddings = visual.is_some() && self.embedding_count()? > 0;
        if !has_embeddings {
            let hits = self.search_lexical_fts(
                raw_text,
                query.source.as_deref(),
                fetch_limit,
                max_snippet_chars,
                false,
            )?;
            return self.apply_decision_filters_to_matches(hits, &query.decision_filters, limit);
        }

        let visual = visual.expect("checked is_some above");
        let candidate_limit = (fetch_limit * 4).max(64);

        let (exact_lexical_hits, or_fallback_hits) = self.search_lexical_fts_tiered(
            raw_text,
            query.source.as_deref(),
            candidate_limit,
            max_snippet_chars,
        )?;

        let raw_text_emb = visual.embed_text(raw_text)?;
        let normalized_text_emb = l2_normalize_embedding(raw_text_emb, visual.dimension())?;
        let visual_hits = self.search_visual_knn(
            &normalized_text_emb,
            query.source.as_deref(),
            candidate_limit,
            max_snippet_chars,
            query.min_visual_similarity,
        )?;

        let fused = fuse_rrf(exact_lexical_hits, or_fallback_hits, visual_hits, fetch_limit);
        self.apply_decision_filters_to_matches(fused, &query.decision_filters, limit)
    }

    fn apply_decision_filters_to_matches(
        &self,
        matches: Vec<Match>,
        filters: &[DecisionFilter],
        limit: usize,
    ) -> Result<Vec<Match>> {
        if filters.is_empty() {
            return Ok(matches.into_iter().take(limit).collect());
        }
        let mut filtered = Vec::new();
        for m in matches {
            if self
                .match_satisfies_decision_filters(m.item_id, m.segment_id, filters)?
                .is_some()
            {
                filtered.push(m);
                if filtered.len() >= limit {
                    break;
                }
            }
        }
        Ok(filtered)
    }

    fn match_satisfies_decision_filters(
        &self,
        item_id: i64,
        segment_id: Option<i64>,
        filters: &[DecisionFilter],
    ) -> Result<Option<Vec<StoredDecision>>> {
        let mut matched = Vec::with_capacity(filters.len());
        for filter in filters {
            let Some(decision) = self.latest_decision_for_filter(item_id, segment_id, filter)?
            else {
                return Ok(None);
            };
            if !filter.matches(&decision) {
                return Ok(None);
            }
            matched.push(decision);
        }
        Ok(Some(matched))
    }

    fn latest_decision_for_filter(
        &self,
        item_id: i64,
        segment_id: Option<i64>,
        filter: &DecisionFilter,
    ) -> Result<Option<StoredDecision>> {
        // Prefer segment-specific decision when segment_id is Some, falling back to item-level.
        self.conn
            .query_row(
                "SELECT
                     id, item_id, segment_id, model_name, question_key, schema_version,
                     decision_type, answer, score, confidence, probabilities_json, created_at_ms
                 FROM decisions
                 WHERE item_id = ?1
                   AND question_key = ?2
                   AND (?3 IS NULL OR segment_id = ?3 OR segment_id IS NULL)
                   AND (?3 IS NOT NULL OR segment_id IS NULL)
                   AND (?4 IS NULL OR schema_version = ?4)
                   AND (?5 IS NULL OR model_name = ?5)
                 ORDER BY
                   CASE WHEN segment_id IS NOT NULL THEN 0 ELSE 1 END ASC,
                   created_at_ms DESC,
                   id DESC
                 LIMIT 1",
                params![
                    item_id,
                    filter.question_key,
                    segment_id,
                    filter.schema_version,
                    filter.model_id
                ],
                row_to_stored_decision,
            )
            .optional()
            .map_err(CatalogError::from)
    }

    fn search_by_decisions(
        &self,
        filters: &[DecisionFilter],
        source: Option<&str>,
        limit: usize,
        max_snippet_chars: usize,
    ) -> Result<Vec<Match>> {
        if filters.is_empty() {
            return Ok(Vec::new());
        }
        let anchor_key = &filters[0].question_key;
        let sql = r#"
            SELECT DISTINCT
                decisions.item_id,
                decisions.segment_id,
                segments.segment_index,
                segments.start_ms,
                segments.end_ms,
                items.locator,
                items.relative_path,
                sources.name,
                items.media_kind
            FROM decisions
            JOIN items ON items.id = decisions.item_id
            JOIN sources ON sources.id = items.source_id
            LEFT JOIN segments ON segments.id = decisions.segment_id
            WHERE decisions.question_key = ?1
              AND items.status = 'active'
              AND (?2 IS NULL OR sources.name = ?2)
            ORDER BY decisions.item_id ASC, COALESCE(decisions.segment_id, -1) ASC
        "#;

        let mut stmt = self.conn.prepare(sql)?;
        let candidate_rows: Vec<DecisionCandidateRow> = stmt
            .query_map(params![anchor_key, source], |row| {
                let media_str: String = row.get(8)?;
                let media_kind = ItemMediaKind::parse(&media_str).ok_or_else(|| {
                    rusqlite::Error::FromSqlConversionFailure(
                        8,
                        rusqlite::types::Type::Text,
                        Box::new(CatalogError::UnknownMediaKind(media_str)),
                    )
                })?;
                Ok(DecisionCandidateRow {
                    item_id: row.get(0)?,
                    segment_id: row.get(1)?,
                    segment_index: row.get::<_, Option<i64>>(2)?.map(|v| v as usize),
                    start_ms: row.get(3)?,
                    end_ms: row.get(4)?,
                    item_locator: row.get(5)?,
                    relative_path: row.get(6)?,
                    source_name: row.get(7)?,
                    media_kind,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);

        let mut matches = Vec::new();
        for row in candidate_rows {
            let DecisionCandidateRow {
                item_id,
                segment_id,
                segment_index,
                start_ms,
                end_ms,
                item_locator,
                relative_path,
                source_name,
                media_kind,
            } = row;
            let Some(matched_decisions) =
                self.match_satisfies_decision_filters(item_id, segment_id, filters)?
            else {
                continue;
            };

            let avg_conf = matched_decisions
                .iter()
                .map(|d| d.confidence)
                .sum::<f64>()
                / (matched_decisions.len() as f64);

            let summary = matched_decisions
                .iter()
                .map(|d| format!("{}={} ({:.2})", d.question_key, d.outcome, d.confidence))
                .collect::<Vec<_>>()
                .join(", ");
            let raw_snippet = format!("{summary} — {relative_path}");
            let snippet = truncate_chars(&raw_snippet, max_snippet_chars);

            let locator = match (start_ms, end_ms) {
                (Some(s), Some(e)) => format_segment_locator(&item_locator, s, e),
                _ => item_locator,
            };

            matches.push(Match {
                item_id,
                segment_id,
                segment_index,
                start_ms,
                end_ms,
                locator,
                relative_path,
                source_name,
                media_kind,
                interpretation_kind: "decision".to_string(),
                score: avg_conf,
                snippet,
            });
        }

        matches.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.item_id.cmp(&b.item_id))
                .then_with(|| a.segment_id.cmp(&b.segment_id))
        });
        matches.truncate(limit);
        Ok(matches)
    }

    fn embedding_count(&self) -> Result<usize> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM embeddings", [], |row| row.get(0))?;
        Ok(count.max(0) as usize)
    }

    fn search_lexical_fts_tiered(
        &self,
        raw_text: &str,
        source: Option<&str>,
        limit: usize,
        max_snippet_chars: usize,
    ) -> Result<(Vec<Match>, Vec<Match>)> {
        let Some(and_expr) = build_fts_query(raw_text, false) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let exact_matches = self.run_fts_query(&and_expr, source, limit, max_snippet_chars)?;
        let mut or_only = Vec::new();

        if exact_matches.len() < limit
            && let Some(or_expr) = build_fts_query(raw_text, true)
            && or_expr != and_expr
        {
            let mut seen: HashSet<(i64, Option<i64>)> = exact_matches
                .iter()
                .map(|m| (m.item_id, m.segment_id))
                .collect();
            let or_matches = self.run_fts_query(&or_expr, source, limit, max_snippet_chars)?;
            for m in or_matches {
                if seen.insert((m.item_id, m.segment_id)) {
                    or_only.push(m);
                    if exact_matches.len() + or_only.len() >= limit {
                        break;
                    }
                }
            }
        }

        Ok((exact_matches, or_only))
    }

    fn search_lexical_fts(
        &self,
        raw_text: &str,
        source: Option<&str>,
        limit: usize,
        max_snippet_chars: usize,
        allow_or_fallback: bool,
    ) -> Result<Vec<Match>> {
        if allow_or_fallback {
            let (mut exact, or_only) =
                self.search_lexical_fts_tiered(raw_text, source, limit, max_snippet_chars)?;
            exact.extend(or_only);
            return Ok(exact);
        }
        let Some(and_expr) = build_fts_query(raw_text, false) else {
            return Ok(Vec::new());
        };
        self.run_fts_query(&and_expr, source, limit, max_snippet_chars)
    }

    fn run_fts_query(
        &self,
        fts_expr: &str,
        source: Option<&str>,
        limit: usize,
        max_snippet_chars: usize,
    ) -> Result<Vec<Match>> {
        let sql = r#"
            SELECT
                items.id,
                interpretations.segment_id,
                segments.segment_index,
                segments.start_ms,
                segments.end_ms,
                items.locator,
                items.relative_path,
                sources.name,
                items.media_kind,
                interpretations.kind,
                bm25(interpretations_fts) AS rank,
                snippet(interpretations_fts, 0, '', '', '...', 24) AS raw_snippet
            FROM interpretations_fts
            JOIN interpretations ON interpretations.id = interpretations_fts.rowid
            JOIN items ON items.id = interpretations.item_id
            JOIN sources ON sources.id = items.source_id
            LEFT JOIN segments ON segments.id = interpretations.segment_id
            WHERE interpretations_fts MATCH ?1
              AND items.status = 'active'
              AND (?2 IS NULL OR sources.name = ?2)
            ORDER BY rank ASC, items.id ASC, COALESCE(interpretations.segment_id, -1) ASC
            LIMIT ?3
        "#;

        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params![fts_expr, source, limit as i64], |row| {
            let media_str: String = row.get(8)?;
            let media_kind = ItemMediaKind::parse(&media_str).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    8,
                    rusqlite::types::Type::Text,
                    Box::new(CatalogError::UnknownMediaKind(media_str)),
                )
            })?;
            let segment_id: Option<i64> = row.get(1)?;
            let segment_index = row.get::<_, Option<i64>>(2)?.map(|v| v as usize);
            let start_ms: Option<i64> = row.get(3)?;
            let end_ms: Option<i64> = row.get(4)?;
            let item_locator: String = row.get(5)?;
            let locator = match (start_ms, end_ms) {
                (Some(s), Some(e)) => format_segment_locator(&item_locator, s, e),
                _ => item_locator,
            };
            let raw_rank: f64 = row.get(10)?;
            let raw_snippet: String = row.get(11)?;
            let relative_path: String = row.get(6)?;
            let snippet = format_compact_snippet(&raw_snippet, &relative_path, max_snippet_chars);

            Ok(Match {
                item_id: row.get(0)?,
                segment_id,
                segment_index,
                start_ms,
                end_ms,
                locator,
                relative_path,
                source_name: row.get(7)?,
                media_kind,
                interpretation_kind: row.get(9)?,
                score: (-raw_rank).max(1e-6),
                snippet,
            })
        })?;

        let mut matches = Vec::new();
        for row in rows {
            matches.push(row?);
        }
        Ok(matches)
    }

    fn search_visual_knn(
        &self,
        normalized_query: &[f32],
        source: Option<&str>,
        limit: usize,
        max_snippet_chars: usize,
        min_visual_similarity: f32,
    ) -> Result<Vec<Match>> {
        let total = self.embedding_count()?;
        if total == 0 {
            return Ok(Vec::new());
        }
        let k = (limit * 10).max(64).min(total) as i64;
        let query_blob = embedding_to_le_bytes(normalized_query);

        let sql = r#"
            WITH knn AS (
                SELECT rowid, distance
                FROM vec_embeddings
                WHERE embedding MATCH ?1
                  AND k = ?2
            )
            SELECT
                knn.distance,
                embeddings.item_id,
                embeddings.segment_id,
                segments.segment_index,
                segments.start_ms,
                segments.end_ms,
                items.locator,
                items.relative_path,
                sources.name,
                items.media_kind,
                (
                    SELECT content FROM interpretations
                    WHERE item_id = items.id
                    ORDER BY id ASC
                    LIMIT 1
                ) AS first_interp
            FROM knn
            JOIN embeddings ON embeddings.id = knn.rowid
            JOIN items ON items.id = embeddings.item_id
            JOIN sources ON sources.id = items.source_id
            LEFT JOIN segments ON segments.id = embeddings.segment_id
            WHERE items.status = 'active'
              AND (?3 IS NULL OR sources.name = ?3)
            ORDER BY knn.distance ASC, embeddings.item_id ASC, COALESCE(embeddings.segment_id, -1) ASC
        "#;

        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params![query_blob, k, source], |row| {
            let l2_dist: f64 = row.get(0)?;
            let cosine_sim = (1.0 - (l2_dist * l2_dist) / 2.0).clamp(-1.0, 1.0);
            let item_id: i64 = row.get(1)?;
            let segment_id: Option<i64> = row.get(2)?;
            let segment_index = row.get::<_, Option<i64>>(3)?.map(|v| v as usize);
            let start_ms: Option<i64> = row.get(4)?;
            let end_ms: Option<i64> = row.get(5)?;
            let item_locator: String = row.get(6)?;
            let relative_path: String = row.get(7)?;
            let source_name: String = row.get(8)?;
            let media_str: String = row.get(9)?;
            let media_kind = ItemMediaKind::parse(&media_str).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    9,
                    rusqlite::types::Type::Text,
                    Box::new(CatalogError::UnknownMediaKind(media_str)),
                )
            })?;
            let first_interp: Option<String> = row.get(10)?;

            let (locator, fallback_snippet) = match (segment_index, start_ms, end_ms) {
                (Some(idx), Some(s), Some(e)) => (
                    format_segment_locator(&item_locator, s, e),
                    format!(
                        "segment {} ({}-{}) in {}",
                        idx,
                        format_timestamp_ms(s),
                        format_timestamp_ms(e),
                        relative_path
                    ),
                ),
                _ => (item_locator, format!("[visual] {relative_path}")),
            };

            let snippet = match first_interp.as_deref() {
                Some(text) if !text.trim().is_empty() && segment_id.is_none() => {
                    format_compact_snippet(text, &fallback_snippet, max_snippet_chars)
                }
                _ => truncate_chars(&fallback_snippet, max_snippet_chars),
            };

            Ok((
                cosine_sim,
                Match {
                    item_id,
                    segment_id,
                    segment_index,
                    start_ms,
                    end_ms,
                    locator,
                    relative_path,
                    source_name,
                    media_kind,
                    interpretation_kind: "visual".to_string(),
                    score: cosine_sim,
                    snippet,
                },
            ))
        })?;

        let mut matches = Vec::new();
        let mut seen = HashSet::new();
        let similarity_floor = f64::from(min_visual_similarity) + 1e-4;
        for row in rows {
            let (cosine_sim, m) = row?;
            if cosine_sim <= similarity_floor {
                continue;
            }
            if seen.insert((m.item_id, m.segment_id)) {
                matches.push(m);
                if matches.len() >= limit {
                    break;
                }
            }
        }
        Ok(matches)
    }

    pub fn list_segments(&self, locator: &str) -> Result<Vec<Segment>> {
        let item_id = self
            .resolve_item_id(locator)?
            .ok_or_else(|| CatalogError::ItemNotFound(locator.to_string()))?;

        let mut stmt = self.conn.prepare(
            "SELECT id, item_id, segment_index, start_ms, end_ms
             FROM segments
             WHERE item_id = ?1
             ORDER BY segment_index ASC, start_ms ASC",
        )?;
        let rows = stmt.query_map(params![item_id], |row| {
            Ok(Segment {
                id: row.get(0)?,
                item_id: row.get(1)?,
                segment_index: row.get::<_, i64>(2)? as usize,
                start_ms: row.get(3)?,
                end_ms: row.get(4)?,
            })
        })?;
        let mut segments = Vec::new();
        for row in rows {
            segments.push(row?);
        }
        Ok(segments)
    }

    fn resolve_item_id(&self, locator: &str) -> Result<Option<i64>> {
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM items WHERE locator = ?1",
                params![locator],
                |row| row.get(0),
            )
            .optional()?;
        if found.is_some() {
            return Ok(found);
        }
        if let Ok(canonical) = std::fs::canonicalize(locator) {
            let canonical_str = canonical.to_string_lossy().into_owned();
            if canonical_str != locator {
                return self
                    .conn
                    .query_row(
                        "SELECT id FROM items WHERE locator = ?1",
                        params![canonical_str],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(CatalogError::from);
            }
        }
        Ok(None)
    }

    pub fn peek(&self, request: &PeekRequest) -> Result<PeekResult> {
        let (base_locator, parsed_range) = parse_segment_locator(&request.locator);
        let effective_item_id = request
            .item_id
            .or_else(|| parse_item_id_locator(base_locator));

        let mut item_row = if let Some(item_id) = effective_item_id {
            self.load_item_for_peek_by_id(item_id)?
        } else {
            self.load_item_for_peek(base_locator)?
        };

        if item_row.is_none()
            && effective_item_id.is_none()
            && let Ok(canonical) = std::fs::canonicalize(base_locator)
        {
            let canonical_str = canonical.to_string_lossy().into_owned();
            if canonical_str != base_locator {
                item_row = self.load_item_for_peek(&canonical_str)?;
            }
        }

        if item_row.is_none()
            && effective_item_id.is_none()
            && let Some(matched_id) =
                self.find_unique_item_id_by_normalized_whitespace(base_locator)?
        {
            item_row = self.load_item_for_peek_by_id(matched_id)?;
        }

        let mut result = item_row.ok_or_else(|| {
            let label = if let Some(id) = request.item_id {
                format!("item:{id}")
            } else {
                request.locator.clone()
            };
            CatalogError::ItemNotFound(label)
        })?;

        let wants_excerpts = request.views.contains(&PeekView::Excerpts);
        let wants_ocr = request.views.contains(&PeekView::Ocr);
        let wants_keyframe = request.views.contains(&PeekView::Keyframe);
        let wants_transcript = request.views.contains(&PeekView::Transcript);
        let wants_decisions = request.views.contains(&PeekView::Decisions);

        // Resolve Segment if segment_id, locator#start_ms-end_ms, or keyframe on video was requested.
        let resolved_segment = if let Some(seg_id) = request.segment_id {
            let seg = self
                .load_segment_by_id(result.item_id, seg_id)?
                .ok_or_else(|| {
                    CatalogError::SegmentNotFound(format!(
                        "segment_id={seg_id} for item '{}'",
                        result.locator
                    ))
                })?;
            Some(seg)
        } else if let Some((start_ms, end_ms)) = parsed_range {
            let seg = self
                .load_segment_by_range(result.item_id, start_ms, end_ms)?
                .ok_or_else(|| {
                    CatalogError::SegmentNotFound(format!(
                        "{start_ms}-{end_ms} for item '{}'",
                        result.locator
                    ))
                })?;
            Some(seg)
        } else if wants_keyframe && result.media_kind == ItemMediaKind::Video {
            self.load_first_segment(result.item_id)?
        } else {
            None
        };

        if let Some(ref seg) = resolved_segment {
            result.segment = Some(PeekSegment {
                id: seg.id,
                segment_index: seg.segment_index,
                start_ms: seg.start_ms,
                end_ms: seg.end_ms,
                timestamp_locator: format_segment_locator(&result.locator, seg.start_ms, seg.end_ms),
            });
        }

        if wants_excerpts || wants_ocr {
            let max_chars = request.max_chars.max(1);
            let seg_filter = resolved_segment.as_ref().map(|s| s.id);
            let skip_unfiltered_segment_transcripts = seg_filter.is_none() && wants_transcript;
            let ocr_only = wants_ocr && !wants_excerpts;
            let mut stmt = self.conn.prepare(
                "SELECT interpreter_name, interpreter_version, kind, content, segment_id
                 FROM interpretations
                 WHERE item_id = ?1
                   AND (?2 IS NULL OR segment_id IS NULL OR segment_id = ?2)
                 ORDER BY id ASC",
            )?;
            let rows = stmt.query_map(params![result.item_id, seg_filter], |row| {
                let interpreter_name: String = row.get(0)?;
                let interpreter_version: String = row.get(1)?;
                let kind: String = row.get(2)?;
                let content: String = row.get(3)?;
                let segment_id: Option<i64> = row.get(4)?;
                Ok((interpreter_name, interpreter_version, kind, content, segment_id))
            })?;

            for row in rows {
                let (interpreter_name, interpreter_version, kind, content, segment_id) = row?;
                if ocr_only && kind != InterpretationKind::Ocr.as_str() {
                    continue;
                }
                if skip_unfiltered_segment_transcripts
                    && segment_id.is_some()
                    && kind == InterpretationKind::Transcript.as_str()
                {
                    continue;
                }
                let total_chars = content.chars().count();
                let text: String = content
                    .chars()
                    .skip(request.offset)
                    .take(max_chars)
                    .collect();
                let shown_chars = text.chars().count();
                let truncated = request.offset.saturating_add(shown_chars) < total_chars;

                result.excerpts.push(PeekExcerpt {
                    interpreter_name,
                    interpreter_version,
                    kind,
                    text,
                    offset: request.offset,
                    total_chars,
                    truncated,
                });
            }
        }

        if wants_transcript {
            struct TranscriptRow {
                interpreter_name: String,
                interpreter_version: String,
                content: String,
                start_ms: Option<i64>,
                end_ms: Option<i64>,
            }

            let max_chars = request.max_chars.max(1);
            let seg_filter = resolved_segment.as_ref().map(|s| s.id);
            let mut stmt = self.conn.prepare(
                "SELECT
                     interpretations.interpreter_name,
                     interpretations.interpreter_version,
                     interpretations.content,
                     segments.start_ms,
                     segments.end_ms
                 FROM interpretations
                 LEFT JOIN segments ON segments.id = interpretations.segment_id
                 WHERE interpretations.item_id = ?1
                   AND interpretations.kind = 'transcript'
                   AND (?2 IS NULL OR interpretations.segment_id = ?2)
                 ORDER BY COALESCE(segments.segment_index, 0) ASC, interpretations.id ASC",
            )?;
            let rows: Vec<TranscriptRow> = stmt
                .query_map(params![result.item_id, seg_filter], |row| {
                    Ok(TranscriptRow {
                        interpreter_name: row.get(0)?,
                        interpreter_version: row.get(1)?,
                        content: row.get(2)?,
                        start_ms: row.get(3)?,
                        end_ms: row.get(4)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            if !rows.is_empty() {
                let interpreter_name = rows[0].interpreter_name.clone();
                let interpreter_version = rows[0].interpreter_version.clone();
                let start_ms = resolved_segment
                    .as_ref()
                    .map(|s| s.start_ms)
                    .or_else(|| rows.iter().filter_map(|r| r.start_ms).min());
                let end_ms = resolved_segment
                    .as_ref()
                    .map(|s| s.end_ms)
                    .or_else(|| rows.iter().filter_map(|r| r.end_ms).max());
                let full_text = rows
                    .into_iter()
                    .map(|r| r.content)
                    .collect::<Vec<_>>()
                    .join("\n");
                let total_chars = full_text.chars().count();
                let text: String = full_text
                    .chars()
                    .skip(request.offset)
                    .take(max_chars)
                    .collect();
                let shown_chars = text.chars().count();
                let truncated = request.offset.saturating_add(shown_chars) < total_chars;

                result.transcript = Some(PeekTranscript {
                    interpreter_name,
                    interpreter_version,
                    start_ms,
                    end_ms,
                    text,
                    offset: request.offset,
                    total_chars,
                    truncated,
                });
            }
        }

        if wants_keyframe && matches!(result.media_kind, ItemMediaKind::Video | ItemMediaKind::Image)
        {
            let timestamp_ms = match (&result.media_kind, &resolved_segment) {
                (ItemMediaKind::Video, Some(seg)) => seg.start_ms + (seg.end_ms - seg.start_ms) / 2,
                _ => 0,
            };
            let source = self
                .load_source_for_item(result.item_id)?
                .ok_or_else(|| CatalogError::SourceNotFound(result.source_name.clone()))?;
            let connector = self.connector_for_source(&source)?;
            let materialized = connector.materialize(&result.locator)?;
            let extracted = extract_keyframe_jpeg(
                materialized.path(),
                timestamp_ms,
                request.keyframe_max_dim,
            )?;
            drop(materialized);
            let byte_len = extracted.bytes.len();
            result.keyframe = Some(PeekKeyframe {
                timestamp_ms: extracted.timestamp_ms,
                mime_type: extracted.mime_type,
                width: extracted.width,
                height: extracted.height,
                byte_len,
                data_base64: encode_base64(&extracted.bytes),
            });
        }

        if wants_decisions {
            let seg_filter = resolved_segment.as_ref().map(|s| s.id);
            result.decisions = self.load_stored_decisions(result.item_id, seg_filter)?;
        }

        result.tags = self.load_item_tags(result.item_id)?;

        Ok(result)
    }

    pub fn store_decision(
        &self,
        item_id: i64,
        segment_id: Option<i64>,
        result: &DecisionResult,
    ) -> Result<StoredDecision> {
        let now = now_epoch_ms();
        let probabilities_json = serde_json::to_string(&result.probabilities)
            .unwrap_or_else(|_| "{}".to_string());

        let existing_id: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM decisions
                 WHERE item_id = ?1
                   AND segment_id IS ?2
                   AND question_key = ?3
                   AND schema_version = ?4
                   AND model_name = ?5",
                params![
                    item_id,
                    segment_id,
                    result.question_key,
                    result.schema_version,
                    result.model_id
                ],
                |row| row.get(0),
            )
            .optional()?;

        let id = if let Some(existing_id) = existing_id {
            self.conn.execute(
                "UPDATE decisions
                 SET decision_type = ?1,
                     answer = ?2,
                     score = ?3,
                     confidence = ?4,
                     probabilities_json = ?5,
                     created_at_ms = ?6
                 WHERE id = ?7",
                params![
                    result.decision_type,
                    result.outcome,
                    result.score,
                    result.confidence,
                    probabilities_json,
                    now,
                    existing_id
                ],
            )?;
            existing_id
        } else {
            self.conn.execute(
                "INSERT INTO decisions (
                     item_id, segment_id, model_name, question_key, schema_version,
                     decision_type, answer, score, confidence, probabilities_json, created_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    item_id,
                    segment_id,
                    result.model_id,
                    result.question_key,
                    result.schema_version,
                    result.decision_type,
                    result.outcome,
                    result.score,
                    result.confidence,
                    probabilities_json,
                    now
                ],
            )?;
            self.conn.last_insert_rowid()
        };

        Ok(StoredDecision {
            id,
            item_id,
            segment_id,
            model_id: result.model_id.clone(),
            question_key: result.question_key.clone(),
            schema_version: result.schema_version.clone(),
            decision_type: result.decision_type.clone(),
            outcome: result.outcome.clone(),
            score: result.score,
            confidence: result.confidence,
            probabilities: result.probabilities.clone(),
            created_at_ms: now,
        })
    }

    pub fn evaluate_item_decisions(
        &self,
        locator: &str,
        segment_id: Option<i64>,
        questions: &[DecisionQuestion],
        interpreter: &dyn DecisionInterpreter,
    ) -> Result<Vec<StoredDecision>> {
        let (item_id, resolved_segment, input) =
            self.build_decision_input_for_locator(locator, segment_id)?;
        let raw_results = interpreter.evaluate(&input, questions)?;
        validate_decision_results(questions, &raw_results)?;

        let seg_id = resolved_segment.map(|s| s.id);
        let mut stored = Vec::with_capacity(raw_results.len());
        for res in &raw_results {
            stored.push(self.store_decision(item_id, seg_id, res)?);
        }
        Ok(stored)
    }

    pub fn list_decisions(
        &self,
        locator: &str,
        segment_id: Option<i64>,
    ) -> Result<Vec<StoredDecision>> {
        let (base_locator, parsed_range) = parse_segment_locator(locator);
        let item_id = self
            .resolve_item_id(base_locator)?
            .ok_or_else(|| CatalogError::ItemNotFound(locator.to_string()))?;

        let resolved_seg_id = if let Some(seg_id) = segment_id {
            Some(
                self.load_segment_by_id(item_id, seg_id)?
                    .ok_or_else(|| {
                        CatalogError::SegmentNotFound(format!("segment_id={seg_id}"))
                    })?
                    .id,
            )
        } else if let Some((start_ms, end_ms)) = parsed_range {
            Some(
                self.load_segment_by_range(item_id, start_ms, end_ms)?
                    .ok_or_else(|| {
                        CatalogError::SegmentNotFound(format!("{start_ms}-{end_ms}"))
                    })?
                    .id,
            )
        } else {
            None
        };

        self.load_stored_decisions(item_id, resolved_seg_id)
    }

    pub fn triage_texts(
        messages: &[TriageTextInput],
        questions: &[DecisionQuestion],
        interpreter: &dyn DecisionInterpreter,
        options: &TriageOptions,
    ) -> Result<TriageTextsReport> {
        triage_texts(messages, questions, interpreter, options)
    }

    pub fn triage_matches(
        &self,
        matches: &[Match],
        questions: &[DecisionQuestion],
        interpreter: &dyn DecisionInterpreter,
        options: &TriageOptions,
    ) -> Result<TriageMatchesReport> {
        if questions.is_empty() {
            return Err(CatalogError::Interpreter(
                InterpreterError::DecisionValidation {
                    question_key: String::new(),
                    message: "at least one DecisionQuestion is required for triage".to_string(),
                },
            ));
        }

        let mut ranked: Vec<(usize, TriageMatchItem)> = Vec::new();
        for (idx, m) in matches.iter().enumerate() {
            let (item_id, resolved_seg, input) =
                self.build_decision_input_for_locator(&m.locator, m.segment_id)?;
            let results = interpreter.evaluate(&input, questions)?;
            validate_decision_results(questions, &results)?;

            let seg_id = resolved_seg.map(|s| s.id).or(m.segment_id);
            if options.persist {
                for res in &results {
                    self.store_decision(item_id, seg_id, res)?;
                }
            }

            let primary =
                select_primary_decision(&results, options.primary_question_key.as_deref())
                    .ok_or_else(|| {
                        CatalogError::Interpreter(InterpreterError::DecisionValidation {
                            question_key: options
                                .primary_question_key
                                .clone()
                                .unwrap_or_default(),
                            message: "primary question key not found in decision results"
                                .to_string(),
                        })
                    })?;

            if !triage_options_accept(primary, options) {
                continue;
            }
            let priority_score =
                compute_priority_score(primary, options.expected_outcome.as_deref());
            ranked.push((
                idx,
                TriageMatchItem {
                    matched: m.clone(),
                    decisions: results,
                    priority_score,
                },
            ));
        }

        ranked.sort_by(|(idx_a, a), (idx_b, b)| {
            b.priority_score
                .total_cmp(&a.priority_score)
                .then_with(|| idx_a.cmp(idx_b))
        });
        if let Some(top_k) = options.top_k {
            ranked.truncate(top_k);
        }

        Ok(TriageMatchesReport {
            evaluated: matches.len(),
            selected: ranked.into_iter().map(|(_, item)| item).collect(),
        })
    }

    pub fn list_active_matches(
        &self,
        source: Option<&str>,
        limit: usize,
        max_snippet_chars: usize,
    ) -> Result<Vec<Match>> {
        let limit = limit.max(1);
        let max_snippet_chars = max_snippet_chars.max(16);
        let mut stmt = self.conn.prepare(
            "SELECT
                 items.id,
                 items.locator,
                 items.relative_path,
                 sources.name,
                 items.media_kind,
                 (
                     SELECT kind FROM interpretations
                     WHERE item_id = items.id
                     ORDER BY id ASC
                     LIMIT 1
                 ) AS first_kind,
                 (
                     SELECT content FROM interpretations
                     WHERE item_id = items.id
                     ORDER BY id ASC
                     LIMIT 1
                 ) AS first_content
             FROM items
             JOIN sources ON sources.id = items.source_id
             WHERE items.status = 'active'
               AND (?1 IS NULL OR sources.name = ?1)
             ORDER BY items.id ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![source, limit as i64], |row| {
            let media_str: String = row.get(4)?;
            let media_kind = ItemMediaKind::parse(&media_str).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    4,
                    rusqlite::types::Type::Text,
                    Box::new(CatalogError::UnknownMediaKind(media_str)),
                )
            })?;
            let relative_path: String = row.get(2)?;
            let first_kind: Option<String> = row.get(5)?;
            let first_content: Option<String> = row.get(6)?;
            let snippet = match first_content.as_deref() {
                Some(text) if !text.trim().is_empty() => {
                    format_compact_snippet(text, &relative_path, max_snippet_chars)
                }
                _ => truncate_chars(&relative_path, max_snippet_chars),
            };
            Ok(Match {
                item_id: row.get(0)?,
                segment_id: None,
                segment_index: None,
                start_ms: None,
                end_ms: None,
                locator: row.get(1)?,
                relative_path,
                source_name: row.get(3)?,
                media_kind,
                interpretation_kind: first_kind.unwrap_or_else(|| "item".to_string()),
                score: 1.0,
                snippet,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn match_for_locator(&self, locator: &str, max_snippet_chars: usize) -> Result<Match> {
        let peeked = self.peek(&PeekRequest::new(locator).with_max_chars(max_snippet_chars))?;
        let snippet = peeked
            .excerpts
            .first()
            .map(|e| format_compact_snippet(&e.text, &peeked.relative_path, max_snippet_chars))
            .unwrap_or_else(|| truncate_chars(&peeked.relative_path, max_snippet_chars));
        let (segment_id, segment_index, start_ms, end_ms, resolved_locator) =
            match &peeked.segment {
                Some(seg) => (
                    Some(seg.id),
                    Some(seg.segment_index),
                    Some(seg.start_ms),
                    Some(seg.end_ms),
                    seg.timestamp_locator.clone(),
                ),
                None => (None, None, None, None, peeked.locator.clone()),
            };
        Ok(Match {
            item_id: peeked.item_id,
            segment_id,
            segment_index,
            start_ms,
            end_ms,
            locator: resolved_locator,
            relative_path: peeked.relative_path,
            source_name: peeked.source_name,
            media_kind: peeked.media_kind,
            interpretation_kind: peeked
                .excerpts
                .first()
                .map(|e| e.kind.clone())
                .unwrap_or_else(|| "item".to_string()),
            score: 1.0,
            snippet,
        })
    }

    fn build_decision_input_for_locator(
        &self,
        locator: &str,
        segment_id: Option<i64>,
    ) -> Result<(i64, Option<Segment>, DecisionInput)> {
        let (base_locator, parsed_range) = parse_segment_locator(locator);
        let mut item_row = self.load_item_for_peek(base_locator)?;
        if item_row.is_none()
            && let Ok(canonical) = std::fs::canonicalize(base_locator)
        {
            let canonical_str = canonical.to_string_lossy().into_owned();
            if canonical_str != base_locator {
                item_row = self.load_item_for_peek(&canonical_str)?;
            }
        }
        let item = item_row.ok_or_else(|| CatalogError::ItemNotFound(locator.to_string()))?;

        let resolved_segment = if let Some(seg_id) = segment_id {
            Some(
                self.load_segment_by_id(item.item_id, seg_id)?
                    .ok_or_else(|| {
                        CatalogError::SegmentNotFound(format!(
                            "segment_id={seg_id} for item '{}'",
                            item.locator
                        ))
                    })?,
            )
        } else if let Some((start_ms, end_ms)) = parsed_range {
            Some(
                self.load_segment_by_range(item.item_id, start_ms, end_ms)?
                    .ok_or_else(|| {
                        CatalogError::SegmentNotFound(format!(
                            "{start_ms}-{end_ms} for item '{}'",
                            item.locator
                        ))
                    })?,
            )
        } else {
            None
        };

        let seg_filter = resolved_segment.as_ref().map(|s| s.id);
        let mut stmt = self.conn.prepare(
            "SELECT content
             FROM interpretations
             WHERE item_id = ?1
               AND (?2 IS NULL OR segment_id IS NULL OR segment_id = ?2)
             ORDER BY id ASC",
        )?;
        let texts: Vec<String> = stmt
            .query_map(params![item.item_id, seg_filter], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);

        let mut input = DecisionInput::default();
        let header = format!("File: {} ({})", item.relative_path, item.media_kind);
        let joined_text = texts
            .into_iter()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");

        if joined_text.is_empty() {
            input = input.with_text(header);
        } else {
            input = input.with_text(format!("{header}\n\n{joined_text}"));
        }

        match item.media_kind {
            ItemMediaKind::Image => {
                if let Some(source) = self.load_source_for_item(item.item_id)?
                    && let Ok(connector) = self.connector_for_source(&source)
                    && let Ok(materialized) = connector.materialize(&item.locator)
                {
                    if let Ok(bounded) = render_bounded_image_jpeg(
                        materialized.path(),
                        DEFAULT_DECISION_IMAGE_MAX_DIM,
                    ) {
                        drop(materialized);
                        input = input
                            .with_image(DecisionImage::from_bytes(bounded.bytes, bounded.mime_type));
                    } else {
                        let mime = infer_image_mime_type(materialized.path());
                        if matches!(
                            mime,
                            "image/png" | "image/jpeg" | "image/webp" | "image/gif"
                        ) && let Ok(bytes) = std::fs::read(materialized.path())
                        {
                            drop(materialized);
                            input = input.with_image(DecisionImage::from_bytes(bytes, mime));
                        }
                    }
                }
            }
            ItemMediaKind::Video => {
                if let Some(source) = self.load_source_for_item(item.item_id)?
                    && let Ok(connector) = self.connector_for_source(&source)
                    && let Ok(materialized) = connector.materialize(&item.locator)
                {
                    let timestamp_ms = resolved_segment
                        .as_ref()
                        .map(|seg| seg.start_ms + (seg.end_ms - seg.start_ms) / 2)
                        .unwrap_or(0);
                    if let Ok(kf) = extract_keyframe_jpeg(
                        materialized.path(),
                        timestamp_ms,
                        DEFAULT_PEEK_KEYFRAME_MAX_DIM,
                    ) {
                        input = input.with_image(DecisionImage::from_bytes(kf.bytes, kf.mime_type));
                    }
                    drop(materialized);
                }
            }
            ItemMediaKind::Text | ItemMediaKind::Pdf | ItemMediaKind::Audio => {}
        }

        if input.is_empty() {
            input = input.with_text(format!("{} ({})", item.relative_path, item.media_kind));
        }

        Ok((item.item_id, resolved_segment, input))
    }

    fn load_stored_decisions(
        &self,
        item_id: i64,
        segment_id: Option<i64>,
    ) -> Result<Vec<StoredDecision>> {
        let mut stmt = self.conn.prepare(
            "SELECT
                 id, item_id, segment_id, model_name, question_key, schema_version,
                 decision_type, answer, score, confidence, probabilities_json, created_at_ms
             FROM decisions
             WHERE item_id = ?1
               AND (?2 IS NULL OR segment_id IS NULL OR segment_id = ?2)
             ORDER BY question_key ASC, created_at_ms DESC, id DESC",
        )?;
        let rows = stmt.query_map(params![item_id, segment_id], row_to_stored_decision)?;
        let mut decisions = Vec::new();
        for row in rows {
            decisions.push(row?);
        }
        Ok(decisions)
    }

    fn load_segment_by_id(&self, item_id: i64, segment_id: i64) -> Result<Option<Segment>> {
        self.conn
            .query_row(
                "SELECT id, item_id, segment_index, start_ms, end_ms
                 FROM segments
                 WHERE item_id = ?1 AND id = ?2",
                params![item_id, segment_id],
                |row| {
                    Ok(Segment {
                        id: row.get(0)?,
                        item_id: row.get(1)?,
                        segment_index: row.get::<_, i64>(2)? as usize,
                        start_ms: row.get(3)?,
                        end_ms: row.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(CatalogError::from)
    }

    fn load_segment_by_range(
        &self,
        item_id: i64,
        start_ms: i64,
        end_ms: i64,
    ) -> Result<Option<Segment>> {
        self.conn
            .query_row(
                "SELECT id, item_id, segment_index, start_ms, end_ms
                 FROM segments
                 WHERE item_id = ?1 AND start_ms = ?2 AND end_ms = ?3",
                params![item_id, start_ms, end_ms],
                |row| {
                    Ok(Segment {
                        id: row.get(0)?,
                        item_id: row.get(1)?,
                        segment_index: row.get::<_, i64>(2)? as usize,
                        start_ms: row.get(3)?,
                        end_ms: row.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(CatalogError::from)
    }

    fn load_first_segment(&self, item_id: i64) -> Result<Option<Segment>> {
        self.conn
            .query_row(
                "SELECT id, item_id, segment_index, start_ms, end_ms
                 FROM segments
                 WHERE item_id = ?1
                 ORDER BY segment_index ASC, start_ms ASC
                 LIMIT 1",
                params![item_id],
                |row| {
                    Ok(Segment {
                        id: row.get(0)?,
                        item_id: row.get(1)?,
                        segment_index: row.get::<_, i64>(2)? as usize,
                        start_ms: row.get(3)?,
                        end_ms: row.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(CatalogError::from)
    }

    fn load_item_for_peek_by_id(&self, item_id: i64) -> Result<Option<PeekResult>> {
        self.conn
            .query_row(
                "SELECT
                     items.id,
                     items.locator,
                     items.relative_path,
                     sources.name,
                     items.media_kind,
                     items.status,
                     items.size_bytes,
                     items.modified_ns
                 FROM items
                 JOIN sources ON sources.id = items.source_id
                 WHERE items.id = ?1",
                params![item_id],
                |row| {
                    let media_str: String = row.get(4)?;
                    let media_kind = ItemMediaKind::parse(&media_str).ok_or_else(|| {
                        rusqlite::Error::FromSqlConversionFailure(
                            4,
                            rusqlite::types::Type::Text,
                            Box::new(CatalogError::UnknownMediaKind(media_str)),
                        )
                    })?;
                    let status_str: String = row.get(5)?;
                    let status = ItemStatus::parse(&status_str).ok_or_else(|| {
                        rusqlite::Error::FromSqlConversionFailure(
                            5,
                            rusqlite::types::Type::Text,
                            Box::new(CatalogError::UnknownItemStatus(status_str)),
                        )
                    })?;
                    let modified_ns: i64 = row.get(7)?;
                    Ok(PeekResult {
                        item_id: row.get(0)?,
                        locator: row.get(1)?,
                        relative_path: row.get(2)?,
                        source_name: row.get(3)?,
                        media_kind,
                        status,
                        size_bytes: row.get::<_, i64>(6)? as u64,
                        modified_ms: modified_ns / 1_000_000,
                        segment: None,
                        excerpts: Vec::new(),
                        keyframe: None,
                        transcript: None,
                        decisions: Vec::new(),
                        tags: Vec::new(),
                    })
                },
            )
            .optional()
            .map_err(CatalogError::from)
    }

    fn find_unique_item_id_by_normalized_whitespace(&self, locator: &str) -> Result<Option<i64>> {
        let needle = normalize_unicode_spaces(locator);
        if needle.is_empty() {
            return Ok(None);
        }
        let mut stmt = self
            .conn
            .prepare("SELECT id, locator FROM items WHERE status = 'active'")?;
        let mut matched: Option<i64> = None;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (id, stored) = row?;
            if normalize_unicode_spaces(&stored) == needle {
                if matched.is_some() {
                    return Ok(None);
                }
                matched = Some(id);
            }
        }
        Ok(matched)
    }

    fn resolve_reference_image_path(&self, raw_path: &Path) -> Result<PathBuf> {
        let raw_str = raw_path.to_string_lossy();
        if let Some(item_id) = parse_item_id_locator(&raw_str) {
            if let Some(rec) = self.lookup_item_by_id(item_id)? {
                return Ok(PathBuf::from(rec.locator));
            }
            return Err(CatalogError::ItemNotFound(format!("item:{item_id}")));
        }

        if raw_path.is_file() {
            return Ok(raw_path.to_path_buf());
        }

        if let Some(item_id) = self.find_unique_item_id_by_normalized_whitespace(&raw_str)?
            && let Some(rec) = self.lookup_item_by_id(item_id)?
        {
            let candidate = PathBuf::from(&rec.locator);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }

        if let (Some(parent), Some(file_name)) = (raw_path.parent(), raw_path.file_name())
            && parent.is_dir()
        {
            let target_norm = normalize_unicode_spaces(&file_name.to_string_lossy());
            let mut match_path: Option<PathBuf> = None;
            if let Ok(entries) = std::fs::read_dir(parent) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if normalize_unicode_spaces(&name) == target_norm {
                        if match_path.is_some() {
                            match_path = None;
                            break;
                        }
                        match_path = Some(entry.path());
                    }
                }
            }
            if let Some(found) = match_path {
                return Ok(found);
            }
        }

        Ok(raw_path.to_path_buf())
    }

    fn load_item_for_peek(&self, locator: &str) -> Result<Option<PeekResult>> {
        self.conn
            .query_row(
                "SELECT
                     items.id,
                     items.locator,
                     items.relative_path,
                     sources.name,
                     items.media_kind,
                     items.status,
                     items.size_bytes,
                     items.modified_ns
                 FROM items
                 JOIN sources ON sources.id = items.source_id
                 WHERE items.locator = ?1",
                params![locator],
                |row| {
                    let media_str: String = row.get(4)?;
                    let media_kind = ItemMediaKind::parse(&media_str).ok_or_else(|| {
                        rusqlite::Error::FromSqlConversionFailure(
                            4,
                            rusqlite::types::Type::Text,
                            Box::new(CatalogError::UnknownMediaKind(media_str)),
                        )
                    })?;
                    let status_str: String = row.get(5)?;
                    let status = ItemStatus::parse(&status_str).ok_or_else(|| {
                        rusqlite::Error::FromSqlConversionFailure(
                            5,
                            rusqlite::types::Type::Text,
                            Box::new(CatalogError::UnknownItemStatus(status_str)),
                        )
                    })?;
                    let modified_ns: i64 = row.get(7)?;
                    Ok(PeekResult {
                        item_id: row.get(0)?,
                        locator: row.get(1)?,
                        relative_path: row.get(2)?,
                        source_name: row.get(3)?,
                        media_kind,
                        status,
                        size_bytes: row.get::<_, i64>(6)? as u64,
                        modified_ms: modified_ns / 1_000_000,
                        segment: None,
                        excerpts: Vec::new(),
                        keyframe: None,
                        transcript: None,
                        decisions: Vec::new(),
                        tags: Vec::new(),
                    })
                },
            )
            .optional()
            .map_err(CatalogError::from)
    }

    fn load_existing_items(&self, source_id: i64) -> Result<HashMap<String, ExistingItem>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, locator, size_bytes, modified_ns, content_hash, status
             FROM items
             WHERE source_id = ?1",
        )?;
        let rows = stmt.query_map(params![source_id], |row| {
            let status_str: String = row.get(5)?;
            let status = ItemStatus::parse(&status_str).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    5,
                    rusqlite::types::Type::Text,
                    Box::new(CatalogError::UnknownItemStatus(status_str)),
                )
            })?;
            Ok((
                row.get::<_, String>(1)?,
                ExistingItem {
                    id: row.get(0)?,
                    size_bytes: row.get::<_, i64>(2)? as u64,
                    modified_ns: row.get(3)?,
                    content_hash: row.get(4)?,
                    status,
                },
            ))
        })?;

        let mut map = HashMap::new();
        for row in rows {
            let (locator, item) = row?;
            map.insert(locator, item);
        }
        Ok(map)
    }

    fn find_source_by_root(&self, root_locator: &str) -> Result<Option<Source>> {
        self.conn
            .query_row(
                "SELECT id, name, kind, root_locator, created_at_ms, last_synced_at_ms
                 FROM sources
                 WHERE root_locator = ?1",
                params![root_locator],
                row_to_source,
            )
            .optional()
            .map_err(CatalogError::from)
    }

    fn find_source_by_name(&self, name: &str) -> Result<Option<Source>> {
        self.conn
            .query_row(
                "SELECT id, name, kind, root_locator, created_at_ms, last_synced_at_ms
                 FROM sources
                 WHERE name = ?1",
                params![name],
                row_to_source,
            )
            .optional()
            .map_err(CatalogError::from)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InterpreterStage {
    Pdf,
    Ocr,
    Visual,
    Speech,
}

impl InterpreterStage {
    fn as_str(self) -> &'static str {
        match self {
            InterpreterStage::Pdf => "pdf",
            InterpreterStage::Ocr => "ocr",
            InterpreterStage::Visual => "visual",
            InterpreterStage::Speech => "speech",
        }
    }
}

fn has_current_interpreter_run(
    conn: &Connection,
    item_id: i64,
    stage: InterpreterStage,
    interpreter_name: &str,
    interpreter_version: &str,
) -> rusqlite::Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM interpreter_runs
         WHERE item_id = ?1
           AND stage = ?2
           AND interpreter_name = ?3
           AND interpreter_version = ?4",
        params![item_id, stage.as_str(), interpreter_name, interpreter_version],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

fn has_any_interpreter_run(
    conn: &Connection,
    item_id: i64,
    stage: InterpreterStage,
) -> rusqlite::Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM interpreter_runs
         WHERE item_id = ?1 AND stage = ?2",
        params![item_id, stage.as_str()],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

fn record_interpreter_run(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
    stage: InterpreterStage,
    interpreter_name: &str,
    interpreter_version: &str,
    now_ms: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO interpreter_runs (
             item_id, stage, interpreter_name, interpreter_version, updated_at_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            item_id,
            stage.as_str(),
            interpreter_name,
            interpreter_version,
            now_ms
        ],
    )?;
    Ok(())
}

fn clear_item_interpreter_runs(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM interpreter_runs WHERE item_id = ?1",
        params![item_id],
    )?;
    Ok(())
}

fn record_completed_interpreter_runs(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
    media_kind: ItemMediaKind,
    interpreters: &InterpreterSuite,
    now_ms: i64,
) -> rusqlite::Result<()> {
    match media_kind {
        ItemMediaKind::Pdf => {
            let pdf = interpreters.pdf();
            record_interpreter_run(
                tx,
                item_id,
                InterpreterStage::Pdf,
                pdf.name(),
                pdf.version(),
                now_ms,
            )?;
        }
        ItemMediaKind::Image | ItemMediaKind::Video => {
            let ocr = interpreters.ocr();
            record_interpreter_run(
                tx,
                item_id,
                InterpreterStage::Ocr,
                ocr.name(),
                ocr.version(),
                now_ms,
            )?;
        }
        ItemMediaKind::Text | ItemMediaKind::Audio => {}
    }
    if matches!(media_kind, ItemMediaKind::Image | ItemMediaKind::Video)
        && let Some(visual) = interpreters.visual()
    {
        record_interpreter_run(
            tx,
            item_id,
            InterpreterStage::Visual,
            visual.name(),
            visual.version(),
            now_ms,
        )?;
    }
    if matches!(media_kind, ItemMediaKind::Video | ItemMediaKind::Audio)
        && let Some(speech) = interpreters.speech()
    {
        record_interpreter_run(
            tx,
            item_id,
            InterpreterStage::Speech,
            speech.name(),
            speech.version(),
            now_ms,
        )?;
    }
    Ok(())
}

fn ensure_schema_migrations(conn: &Connection) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(segments)")?;
    let seg_columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    if !seg_columns.iter().any(|c| c == "segment_index") {
        conn.execute(
            "ALTER TABLE segments ADD COLUMN segment_index INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }

    let mut dec_stmt = conn.prepare("PRAGMA table_info(decisions)")?;
    let dec_columns: Vec<String> = dec_stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(dec_stmt);
    if !dec_columns.iter().any(|c| c == "schema_version") {
        conn.execute(
            "ALTER TABLE decisions ADD COLUMN schema_version TEXT NOT NULL DEFAULT '1'",
            [],
        )?;
    }
    if !dec_columns.iter().any(|c| c == "score") {
        conn.execute("ALTER TABLE decisions ADD COLUMN score REAL", [])?;
    }
    if !dec_columns.iter().any(|c| c == "probabilities_json") {
        conn.execute(
            "ALTER TABLE decisions ADD COLUMN probabilities_json TEXT NOT NULL DEFAULT '{}'",
            [],
        )?;
    }

    let mut plan_stmt = conn.prepare("PRAGMA table_info(action_plans)")?;
    let plan_columns: Vec<String> = plan_stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(plan_stmt);
    if !plan_columns.iter().any(|c| c == "note") {
        conn.execute("ALTER TABLE action_plans ADD COLUMN note TEXT", [])?;
    }
    if !plan_columns.iter().any(|c| c == "policy_json") {
        conn.execute("ALTER TABLE action_plans ADD COLUMN policy_json TEXT", [])?;
    }
    if !plan_columns.iter().any(|c| c == "all_auto_approved") {
        conn.execute(
            "ALTER TABLE action_plans ADD COLUMN all_auto_approved INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    if !plan_columns.iter().any(|c| c == "approved_by_owner") {
        conn.execute(
            "ALTER TABLE action_plans ADD COLUMN approved_by_owner INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }

    let mut journal_stmt = conn.prepare("PRAGMA table_info(action_journal)")?;
    let journal_columns: Vec<String> = journal_stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(journal_stmt);
    if !journal_columns.iter().any(|c| c == "item_id") {
        conn.execute(
            "ALTER TABLE action_journal ADD COLUMN item_id INTEGER REFERENCES items(id)",
            [],
        )?;
    }
    if !journal_columns.iter().any(|c| c == "size_bytes") {
        conn.execute("ALTER TABLE action_journal ADD COLUMN size_bytes INTEGER", [])?;
    }
    if !journal_columns.iter().any(|c| c == "content_hash") {
        conn.execute("ALTER TABLE action_journal ADD COLUMN content_hash TEXT", [])?;
    }
    if !journal_columns.iter().any(|c| c == "reversed") {
        conn.execute(
            "ALTER TABLE action_journal ADD COLUMN reversed INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    if !journal_columns.iter().any(|c| c == "reverses_journal_id") {
        conn.execute(
            "ALTER TABLE action_journal ADD COLUMN reverses_journal_id INTEGER REFERENCES action_journal(id)",
            [],
        )?;
    }

    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS item_tags (
             item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
             tag TEXT NOT NULL,
             created_at_ms INTEGER NOT NULL,
             PRIMARY KEY (item_id, tag)
         );
         CREATE INDEX IF NOT EXISTS idx_item_tags_tag
             ON item_tags(tag);
         CREATE INDEX IF NOT EXISTS idx_segments_item
             ON segments(item_id, segment_index);
         CREATE UNIQUE INDEX IF NOT EXISTS idx_decisions_unique
             ON decisions(item_id, COALESCE(segment_id, -1), question_key, schema_version, model_name);
         CREATE INDEX IF NOT EXISTS idx_decisions_filter
             ON decisions(question_key, answer, confidence);
         CREATE INDEX IF NOT EXISTS idx_action_journal_plan
             ON action_journal(plan_id, id);
         CREATE INDEX IF NOT EXISTS idx_action_journal_reverses
             ON action_journal(reverses_journal_id);",
    )?;
    Ok(())
}

fn row_to_stored_decision(row: &rusqlite::Row<'_>) -> rusqlite::Result<StoredDecision> {
    let probs_json: String = row.get(10)?;
    let probabilities: BTreeMap<String, f64> =
        serde_json::from_str(&probs_json).unwrap_or_default();
    Ok(StoredDecision {
        id: row.get(0)?,
        item_id: row.get(1)?,
        segment_id: row.get(2)?,
        model_id: row.get(3)?,
        question_key: row.get(4)?,
        schema_version: row.get(5)?,
        decision_type: row.get(6)?,
        outcome: row.get(7)?,
        score: row.get(8)?,
        confidence: row.get(9)?,
        probabilities,
        created_at_ms: row.get(11)?,
    })
}

fn replace_item_segments(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
    segments: &[VideoSegmentSpec],
) -> rusqlite::Result<Vec<(i64, VideoSegmentSpec)>> {
    tx.execute(
        "DELETE FROM interpretations_fts
         WHERE rowid IN (SELECT id FROM interpretations WHERE item_id = ?1 AND segment_id IS NOT NULL)",
        params![item_id],
    )?;
    tx.execute(
        "DELETE FROM interpretations WHERE item_id = ?1 AND segment_id IS NOT NULL",
        params![item_id],
    )?;
    tx.execute(
        "DELETE FROM vec_embeddings
         WHERE rowid IN (SELECT id FROM embeddings WHERE item_id = ?1 AND segment_id IS NOT NULL)",
        params![item_id],
    )?;
    tx.execute(
        "DELETE FROM embeddings WHERE item_id = ?1 AND segment_id IS NOT NULL",
        params![item_id],
    )?;
    tx.execute("DELETE FROM segments WHERE item_id = ?1", params![item_id])?;

    let mut inserted = Vec::with_capacity(segments.len());
    for seg in segments {
        tx.execute(
            "INSERT INTO segments (item_id, segment_index, start_ms, end_ms)
             VALUES (?1, ?2, ?3, ?4)",
            params![item_id, seg.segment_index as i64, seg.start_ms, seg.end_ms],
        )?;
        inserted.push((tx.last_insert_rowid(), *seg));
    }
    Ok(inserted)
}

fn clear_item_level_interpretations(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM interpretations_fts
         WHERE rowid IN (
             SELECT id FROM interpretations
             WHERE item_id = ?1 AND segment_id IS NULL
         )",
        params![item_id],
    )?;
    tx.execute(
        "DELETE FROM interpretations
         WHERE item_id = ?1 AND segment_id IS NULL",
        params![item_id],
    )?;
    Ok(())
}

fn replace_item_interpretation(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
    relative_path: &str,
    interpretation: Option<&Interpretation>,
    now_ms: i64,
) -> rusqlite::Result<()> {
    let Some(interp) = interpretation else {
        return Ok(());
    };
    let kind_str = interp.kind.as_str();
    tx.execute(
        "DELETE FROM interpretations_fts
         WHERE rowid IN (
             SELECT id FROM interpretations
             WHERE item_id = ?1 AND kind = ?2 AND segment_id IS NULL
         )",
        params![item_id, kind_str],
    )?;
    tx.execute(
        "DELETE FROM interpretations
         WHERE item_id = ?1 AND kind = ?2 AND segment_id IS NULL",
        params![item_id, kind_str],
    )?;

    tx.execute(
        "INSERT INTO interpretations (
             item_id, segment_id, interpreter_name, interpreter_version,
             kind, content, created_at_ms
         ) VALUES (?1, NULL, ?2, ?3, ?4, ?5, ?6)",
        params![
            item_id,
            interp.interpreter_name,
            interp.interpreter_version,
            kind_str,
            interp.content,
            now_ms
        ],
    )?;
    let interpretation_id = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO interpretations_fts (rowid, content, relative_path)
         VALUES (?1, ?2, ?3)",
        params![interpretation_id, interp.content, relative_path],
    )?;

    Ok(())
}

struct SegmentOcrText {
    segment_index: usize,
    text: String,
}

fn compute_video_segment_ocr(
    path: &Path,
    media_kind: ItemMediaKind,
    segments: &[VideoSegmentSpec],
    ocr: &dyn OcrInterpreter,
) -> std::result::Result<Vec<SegmentOcrText>, InterpreterError> {
    if media_kind != ItemMediaKind::Video || segments.is_empty() {
        return Ok(Vec::new());
    }
    if !probe_has_video_stream(path)? {
        return Ok(Vec::new());
    }
    let temp_dir = tempfile::Builder::new()
        .prefix("oe-video-ocr-")
        .tempdir()?;
    let mut results = Vec::new();
    for seg in segments {
        let mid_ms = seg.start_ms + (seg.end_ms - seg.start_ms) / 2;
        let extracted = extract_keyframe_jpeg(path, mid_ms, MAX_KEYFRAME_MAX_DIM)?;
        let frame_path = temp_dir
            .path()
            .join(format!("segment_{}.jpg", seg.segment_index));
        std::fs::write(&frame_path, &extracted.bytes)?;
        let raw_text = ocr.extract_text(&frame_path)?;
        let _ = std::fs::remove_file(&frame_path);
        let trimmed = raw_text.trim();
        if !trimmed.is_empty() {
            results.push(SegmentOcrText {
                segment_index: seg.segment_index,
                text: trimmed.to_string(),
            });
        }
    }
    drop(temp_dir);
    Ok(results)
}

#[allow(clippy::too_many_arguments)]
fn replace_item_segment_ocr(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
    relative_path: &str,
    interpreter_name: &str,
    interpreter_version: &str,
    inserted_segments: &[(i64, VideoSegmentSpec)],
    computed_ocr: &[SegmentOcrText],
    now_ms: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM interpretations_fts
         WHERE rowid IN (
             SELECT id FROM interpretations
             WHERE item_id = ?1 AND kind = 'ocr' AND segment_id IS NOT NULL
         )",
        params![item_id],
    )?;
    tx.execute(
        "DELETE FROM interpretations
         WHERE item_id = ?1 AND kind = 'ocr' AND segment_id IS NOT NULL",
        params![item_id],
    )?;

    let segment_id_by_index: HashMap<usize, i64> = inserted_segments
        .iter()
        .map(|(seg_id, spec)| (spec.segment_index, *seg_id))
        .collect();

    for entry in computed_ocr {
        let Some(&segment_id) = segment_id_by_index.get(&entry.segment_index) else {
            continue;
        };
        if entry.text.trim().is_empty() {
            continue;
        }
        tx.execute(
            "INSERT INTO interpretations (
                 item_id, segment_id, interpreter_name, interpreter_version,
                 kind, content, created_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                item_id,
                segment_id,
                interpreter_name,
                interpreter_version,
                InterpretationKind::Ocr.as_str(),
                entry.text,
                now_ms
            ],
        )?;
        let interpretation_id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO interpretations_fts (rowid, content, relative_path)
             VALUES (?1, ?2, ?3)",
            params![interpretation_id, entry.text, relative_path],
        )?;
    }

    Ok(())
}

struct ComputedEmbedding {
    segment_index: Option<usize>,
    embedding: Vec<f32>,
}

struct FusedCandidate {
    score: f64,
    has_lexical: bool,
    has_visual: bool,
    item: Match,
}

fn compute_transcripts_for_item(
    path: &Path,
    media_kind: ItemMediaKind,
    segments: &[VideoSegmentSpec],
    speech: Option<&dyn SpeechInterpreter>,
) -> std::result::Result<Vec<AlignedSegmentTranscript>, InterpreterError> {
    let Some(speech) = speech else {
        return Ok(Vec::new());
    };
    if !matches!(media_kind, ItemMediaKind::Video | ItemMediaKind::Audio) || segments.is_empty() {
        return Ok(Vec::new());
    }
    if !probe_has_audio_stream(path)? {
        return Ok(Vec::new());
    }

    let extracted = extract_audio_wav(path)?;
    let spans = speech.transcribe_audio(&extracted.wav_path)?;
    drop(extracted);
    Ok(align_transcript_to_segments(&spans, segments))
}

#[allow(clippy::too_many_arguments)]
fn replace_item_transcripts(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
    relative_path: &str,
    interpreter_name: &str,
    interpreter_version: &str,
    inserted_segments: &[(i64, VideoSegmentSpec)],
    computed_transcripts: &[AlignedSegmentTranscript],
    now_ms: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM interpretations_fts
         WHERE rowid IN (
             SELECT id FROM interpretations WHERE item_id = ?1 AND kind = 'transcript'
         )",
        params![item_id],
    )?;
    tx.execute(
        "DELETE FROM interpretations WHERE item_id = ?1 AND kind = 'transcript'",
        params![item_id],
    )?;

    let segment_id_by_index: HashMap<usize, i64> = inserted_segments
        .iter()
        .map(|(seg_id, spec)| (spec.segment_index, *seg_id))
        .collect();

    for transcript in computed_transcripts {
        let Some(&segment_id) = segment_id_by_index.get(&transcript.segment_index) else {
            continue;
        };
        if transcript.text.trim().is_empty() {
            continue;
        }
        tx.execute(
            "INSERT INTO interpretations (
                 item_id, segment_id, interpreter_name, interpreter_version,
                 kind, content, created_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                item_id,
                segment_id,
                interpreter_name,
                interpreter_version,
                InterpretationKind::Transcript.as_str(),
                transcript.text,
                now_ms
            ],
        )?;
        let interpretation_id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO interpretations_fts (rowid, content, relative_path)
             VALUES (?1, ?2, ?3)",
            params![interpretation_id, transcript.text, relative_path],
        )?;
    }

    Ok(())
}

fn compute_visual_embeddings_for_item(
    path: &Path,
    media_kind: ItemMediaKind,
    video_segments: &[VideoSegmentSpec],
    visual: Option<&dyn VisualEmbeddingInterpreter>,
) -> std::result::Result<Vec<ComputedEmbedding>, InterpreterError> {
    let Some(visual) = visual else {
        return Ok(Vec::new());
    };

    match media_kind {
        ItemMediaKind::Image => {
            let raw = visual.embed_image(path)?;
            let normalized = l2_normalize_embedding(raw, visual.dimension())?;
            Ok(vec![ComputedEmbedding {
                segment_index: None,
                embedding: normalized,
            }])
        }
        ItemMediaKind::Video => {
            if !probe_has_video_stream(path)? {
                return Ok(Vec::new());
            }
            let mut results = Vec::with_capacity(video_segments.len());
            for seg in video_segments {
                let sampled = sample_segment_frames(
                    path,
                    seg.start_ms,
                    seg.end_ms,
                    MAX_SEGMENT_SAMPLE_FRAMES,
                )?;
                let raw = visual.embed_video_frames(&sampled.frame_paths)?;
                drop(sampled);
                let normalized = l2_normalize_embedding(raw, visual.dimension())?;
                results.push(ComputedEmbedding {
                    segment_index: Some(seg.segment_index),
                    embedding: normalized,
                });
            }
            Ok(results)
        }
        ItemMediaKind::Text | ItemMediaKind::Pdf | ItemMediaKind::Audio => Ok(Vec::new()),
    }
}

fn clear_item_embeddings(tx: &rusqlite::Transaction<'_>, item_id: i64) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM vec_embeddings
         WHERE rowid IN (SELECT id FROM embeddings WHERE item_id = ?1)",
        params![item_id],
    )?;
    tx.execute("DELETE FROM embeddings WHERE item_id = ?1", params![item_id])?;
    Ok(())
}

fn replace_item_embeddings(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
    interpreter_name: &str,
    interpreter_version: &str,
    inserted_segments: &[(i64, VideoSegmentSpec)],
    computed_embeddings: &[ComputedEmbedding],
    now_ms: i64,
) -> rusqlite::Result<()> {
    clear_item_embeddings(tx, item_id)?;

    let segment_id_by_index: HashMap<usize, i64> = inserted_segments
        .iter()
        .map(|(seg_id, spec)| (spec.segment_index, *seg_id))
        .collect();

    for computed in computed_embeddings {
        let segment_id = computed
            .segment_index
            .and_then(|idx| segment_id_by_index.get(&idx).copied());
        tx.execute(
            "INSERT INTO embeddings (
                 item_id, segment_id, interpreter_name, interpreter_version, created_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![item_id, segment_id, interpreter_name, interpreter_version, now_ms],
        )?;
        let embedding_id = tx.last_insert_rowid();
        let blob = embedding_to_le_bytes(&computed.embedding);
        tx.execute(
            "INSERT INTO vec_embeddings (rowid, embedding) VALUES (?1, ?2)",
            params![embedding_id, blob],
        )?;
    }

    Ok(())
}

fn fuse_rrf(
    exact_lexical_hits: Vec<Match>,
    or_fallback_hits: Vec<Match>,
    visual_hits: Vec<Match>,
    limit: usize,
) -> Vec<Match> {
    const RRF_K: f64 = 60.0;
    // Exact all-term lexical hits outrank partial OR-only + visual combinations so text-only
    // documents (PDFs, Markdown, notes) are not displaced by images matching one stray word.
    const EXACT_LEXICAL_WEIGHT: f64 = 2.0;
    const VISUAL_WEIGHT: f64 = 1.0;
    const OR_FALLBACK_WEIGHT: f64 = 0.5;

    let mut fused: HashMap<(i64, Option<i64>), FusedCandidate> = HashMap::new();

    for (rank_zero, m) in exact_lexical_hits.into_iter().enumerate() {
        let contribution = EXACT_LEXICAL_WEIGHT / (RRF_K + (rank_zero as f64) + 1.0);
        let key = (m.item_id, m.segment_id);
        fused
            .entry(key)
            .and_modify(|cand| {
                cand.score += contribution;
                cand.has_lexical = true;
                if cand.item.snippet.starts_with("[visual]") {
                    cand.item.snippet = m.snippet.clone();
                }
            })
            .or_insert(FusedCandidate {
                score: contribution,
                has_lexical: true,
                has_visual: false,
                item: m,
            });
    }

    for (rank_zero, m) in or_fallback_hits.into_iter().enumerate() {
        let contribution = OR_FALLBACK_WEIGHT / (RRF_K + (rank_zero as f64) + 1.0);
        let key = (m.item_id, m.segment_id);
        fused
            .entry(key)
            .and_modify(|cand| {
                cand.score += contribution;
                cand.has_lexical = true;
                if cand.item.snippet.starts_with("[visual]") {
                    cand.item.snippet = m.snippet.clone();
                }
            })
            .or_insert(FusedCandidate {
                score: contribution,
                has_lexical: true,
                has_visual: false,
                item: m,
            });
    }

    for (rank_zero, m) in visual_hits.into_iter().enumerate() {
        let contribution = VISUAL_WEIGHT / (RRF_K + (rank_zero as f64) + 1.0);
        let key = (m.item_id, m.segment_id);
        fused
            .entry(key)
            .and_modify(|cand| {
                cand.score += contribution;
                cand.has_visual = true;
            })
            .or_insert(FusedCandidate {
                score: contribution,
                has_lexical: false,
                has_visual: true,
                item: m,
            });
    }

    let mut ranked: Vec<Match> = fused
        .into_values()
        .map(|mut cand| {
            cand.item.score = cand.score;
            if cand.has_lexical && cand.has_visual {
                cand.item.interpretation_kind = "hybrid".to_string();
            }
            cand.item
        })
        .collect();

    ranked.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.item_id.cmp(&b.item_id))
            .then_with(|| a.segment_id.cmp(&b.segment_id))
    });
    ranked.truncate(limit);
    ranked
}

pub(crate) fn format_segment_locator(item_locator: &str, start_ms: i64, end_ms: i64) -> String {
    format!("{item_locator}#{start_ms}-{end_ms}")
}

fn parse_segment_locator(locator: &str) -> (&str, Option<(i64, i64)>) {
    let Some((base, suffix)) = locator.rsplit_once('#') else {
        return (locator, None);
    };
    let Some((start_str, end_str)) = suffix.split_once('-') else {
        return (locator, None);
    };
    match (start_str.parse::<i64>(), end_str.parse::<i64>()) {
        (Ok(start), Ok(end)) if start >= 0 && end >= start => (base, Some((start, end))),
        _ => (locator, None),
    }
}

fn format_timestamp_ms(ms: i64) -> String {
    let total_secs = (ms.max(0) / 1000) as u64;
    let mins = total_secs / 60;
    let secs = total_secs % 60;
    format!("{mins:02}:{secs:02}")
}

fn build_fts_query(raw: &str, use_or: bool) -> Option<String> {
    let tokens: Vec<String> = raw
        .split_whitespace()
        .filter_map(|token| {
            let cleaned = token.replace('"', "");
            let trimmed = cleaned.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(format!("\"{trimmed}\""))
            }
        })
        .collect();
    if tokens.is_empty() {
        None
    } else if use_or && tokens.len() > 1 {
        Some(tokens.join(" OR "))
    } else {
        Some(tokens.join(" "))
    }
}

fn format_compact_snippet(raw_snippet: &str, fallback: &str, max_chars: usize) -> String {
    let collapsed = collapse_whitespace(raw_snippet);
    let source_text = if collapsed.is_empty() {
        fallback
    } else {
        collapsed.as_str()
    };
    truncate_chars(source_text, max_chars)
}

fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len().min(256));
    let mut prev_space = true;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    let count = input.chars().count();
    if count <= max_chars {
        return input.to_string();
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = input.chars().take(keep).collect();
    out.push_str("...");
    out
}

fn row_to_source(row: &rusqlite::Row<'_>) -> rusqlite::Result<Source> {
    let kind_str: String = row.get(2)?;
    let kind = SourceKind::parse(&kind_str).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            2,
            rusqlite::types::Type::Text,
            Box::new(CatalogError::UnknownSourceKind(kind_str)),
        )
    })?;
    Ok(Source {
        id: row.get(0)?,
        name: row.get(1)?,
        kind,
        root_locator: row.get(3)?,
        created_at_ms: row.get(4)?,
        last_synced_at_ms: row.get(5)?,
    })
}

fn infer_image_mime_type(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("heic") => "image/heic",
        Some("tiff" | "tif") => "image/tiff",
        Some("bmp") => "image/bmp",
        _ => "image/png",
    }
}

fn normalize_unicode_spaces(input: &str) -> String {
    input
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect()
}

fn parse_item_id_locator(input: &str) -> Option<i64> {
    let trimmed = input.trim();
    let rest = trimmed
        .strip_prefix("item:")
        .or_else(|| trimmed.strip_prefix("item#"))?;
    rest.trim().parse::<i64>().ok().filter(|id| *id > 0)
}

pub(crate) fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn catalog_open_sets_15s_sqlite_busy_timeout() {
        let tmp = TempDir::new().unwrap();
        let catalog = Catalog::open(tmp.path().join("catalog.sqlite")).unwrap();
        let timeout_ms: i64 = catalog
            .conn()
            .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
            .unwrap();
        assert_eq!(timeout_ms, 15_000);
    }
}
