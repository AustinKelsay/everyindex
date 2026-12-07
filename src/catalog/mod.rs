//! The local **Catalog**: Item locators, Segment timestamps, Interpretations, and
//! Decisions in SQLite + FTS5 + sqlite-vec (ADRs 0002, 0008).
//!
//! [`Catalog`] is the single deep Interface over the index. Callers open one with
//! [`Catalog::open`], register **Sources**, sync them through their **Connectors**
//! and **Interpreters**, then search for compact **Matches**, **Peek** at one, and
//! evaluate or filter by **Decisions**. The Catalog never copies source Items; it
//! stores locators and Interpretations only.
//!
//! This file holds the public types, `Catalog::open`, configuration, and Source
//! registration. Each responsibility behind the Interface lives in a private
//! submodule that adds methods to `Catalog`:
//!
//! | Module | Responsibility |
//! | --- | --- |
//! | `schema` | SQLite/FTS5/sqlite-vec DDL and additive migrations |
//! | `items` | Item/locator resolution and Source/Connector lookup |
//! | `sync` | Source sync, change detection, `interpreter_runs` ledger |
//! | `backfill` | Interpretation upgrades for unchanged Items |
//! | `interpretations` | Computing and persisting Segments, text, OCR, transcripts, embeddings |
//! | `search` | FTS5 lexical + sqlite-vec visual retrieval, RRF fusion, Decision filters |
//! | `peek` | Bounded Peek views of one Match |
//! | `triage` | Decision model evaluation, Decision persistence, triage ranking |
//! | `snippet` | Bounded text shaping for snippets and excerpts |

mod backfill;
mod interpretations;
mod items;
mod peek;
mod schema;
mod search;
mod snippet;
mod sync;
mod triage;

pub use triage::triage_texts;

use schema::ensure_schema_migrations;

use crate::connector::{
    ApplePhotosConnector, ConnectorError, ItemMediaKind, ItemStatus, RcloneConnector, Source,
    SourceKind,
};
use crate::interpreter::{
    DEFAULT_KEYFRAME_MAX_DIM, DecisionResult, InterpreterError, VisualEmbeddingInterpreter,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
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
/// Default minimum cosine similarity for reference-image similarity search, filtering out
/// float32 orthogonal noise (`~3e-8`) while honoring explicit caller thresholds inclusively.
pub const DEFAULT_IMAGE_MIN_VISUAL_SIMILARITY: f32 = 1e-4;

static REGISTER_SQLITE_VEC: Once = Once::new();

fn ensure_sqlite_vec_registered() {
    REGISTER_SQLITE_VEC.call_once(|| unsafe {
        type AutoExtFn = unsafe extern "C" fn(
            *mut rusqlite::ffi::sqlite3,
            *mut *mut std::ffi::c_char,
            *const rusqlite::ffi::sqlite3_api_routines,
        ) -> std::ffi::c_int;

        let init_fn: AutoExtFn =
            std::mem::transmute::<*const (), AutoExtFn>(sqlite_vec::sqlite3_vec_init as *const ());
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
    pub restrict_reference_image_to_sources: bool,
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
            restrict_reference_image_to_sources: false,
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
            min_visual_similarity: DEFAULT_IMAGE_MIN_VISUAL_SIMILARITY,
            exclude_self: true,
            restrict_reference_image_to_sources: false,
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
            restrict_reference_image_to_sources: false,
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

    pub fn with_restrict_reference_image_to_sources(mut self, restrict: bool) -> Self {
        self.restrict_reference_image_to_sources = restrict;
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

pub(crate) struct CatalogMutationGuard {
    _file: Option<std::fs::File>,
}

fn mutation_lock_path_for(catalog_path: &Path) -> Option<PathBuf> {
    if catalog_path == Path::new(":memory:") {
        return None;
    }
    let resolved =
        std::fs::canonicalize(catalog_path).unwrap_or_else(|_| catalog_path.to_path_buf());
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

    /// Acquires a cross-process advisory exclusive lock serializing Catalog `sync`
    /// writes across processes while leaving read queries concurrent.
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
        std::env::var_os("EIDX_RCLONE_BIN")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("rclone"))
    }

    pub fn with_visual_interpreter(mut self, visual: Box<dyn VisualEmbeddingInterpreter>) -> Self {
        self.visual_interpreter = Some(visual);
        self
    }

    pub fn set_visual_interpreter(&mut self, visual: Option<Box<dyn VisualEmbeddingInterpreter>>) {
        self.visual_interpreter = visual;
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
                reason: format!("expected Apple Photos database at '{}'", db_path.display()),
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

    pub fn register_rclone_source(&self, remote_root: &str, name: Option<&str>) -> Result<Source> {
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
            .conn
            .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
            .unwrap();
        assert_eq!(timeout_ms, 15_000);
    }

    fn table_names(conn: &Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .unwrap();
        stmt.query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    }

    #[test]
    fn fresh_catalog_has_no_action_plan_tag_or_journal_tables() {
        let tmp = TempDir::new().unwrap();
        let catalog = Catalog::open(tmp.path().join("catalog.sqlite")).unwrap();
        let tables = table_names(&catalog.conn);
        for legacy in [
            "action_plans",
            "action_plan_items",
            "action_journal",
            "item_tags",
        ] {
            assert!(
                !tables.iter().any(|t| t == legacy),
                "read-only Catalog must not create legacy table '{legacy}': {tables:?}"
            );
        }
        assert!(tables.iter().any(|t| t == "items"));
        assert!(tables.iter().any(|t| t == "decisions"));
    }

    #[test]
    fn legacy_catalog_with_action_tables_still_opens_and_syncs_cleanly() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("legacy.sqlite");
        let source_dir = tmp.path().join("Docs");
        std::fs::create_dir_all(&source_dir).unwrap();
        let note_path = source_dir.join("note.txt");
        std::fs::write(&note_path, "legacy catalog upgrade note").unwrap();

        // Simulate a Catalog created by an older build carrying all four historical Action/tag
        // tables with populated item-linked and source-linked rows.
        let canonical_note = std::fs::canonicalize(&note_path)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        {
            let mut catalog = Catalog::open(&path).unwrap();
            let source = catalog
                .register_local_source(&source_dir, Some("docs"))
                .unwrap();
            let init = catalog
                .sync_all_sources(&crate::interpreter::InterpreterSuite::native())
                .unwrap();
            assert_eq!(init[0].indexed, 1);
            let item_id: i64 = catalog
                .conn
                .query_row(
                    "SELECT id FROM items WHERE locator = ?1",
                    params![canonical_note],
                    |row| row.get(0),
                )
                .unwrap();

            catalog
                .conn
                .execute_batch(
                    "CREATE TABLE item_tags (
                         item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
                         tag TEXT NOT NULL,
                         created_at_ms INTEGER NOT NULL,
                         PRIMARY KEY (item_id, tag)
                     );
                     CREATE INDEX idx_item_tags_tag ON item_tags(tag);
                     CREATE TABLE action_plans (
                         id TEXT PRIMARY KEY,
                         status TEXT NOT NULL,
                         created_at_ms INTEGER NOT NULL,
                         executed_at_ms INTEGER,
                         note TEXT,
                         policy_json TEXT,
                         all_auto_approved INTEGER NOT NULL DEFAULT 0,
                         approved_by_owner INTEGER NOT NULL DEFAULT 0
                     );
                     CREATE TABLE action_plan_items (
                         id INTEGER PRIMARY KEY AUTOINCREMENT,
                         plan_id TEXT NOT NULL REFERENCES action_plans(id) ON DELETE CASCADE,
                         action_index INTEGER NOT NULL,
                         action_kind TEXT NOT NULL,
                         item_id INTEGER REFERENCES items(id),
                         source_id INTEGER REFERENCES sources(id),
                         source_name TEXT NOT NULL,
                         before_locator TEXT NOT NULL,
                         after_locator TEXT NOT NULL,
                         expected_size_bytes INTEGER NOT NULL,
                         expected_modified_ns INTEGER NOT NULL,
                         expected_content_hash TEXT NOT NULL,
                         approval_status TEXT NOT NULL,
                         matched_rule TEXT,
                         reason TEXT,
                         UNIQUE(plan_id, action_index)
                     );
                     CREATE TABLE action_journal (
                         id INTEGER PRIMARY KEY AUTOINCREMENT,
                         plan_id TEXT REFERENCES action_plans(id),
                         action_kind TEXT NOT NULL,
                         item_id INTEGER REFERENCES items(id),
                         source_id INTEGER REFERENCES sources(id),
                         before_locator TEXT NOT NULL,
                         after_locator TEXT NOT NULL,
                         size_bytes INTEGER,
                         content_hash TEXT,
                         status TEXT NOT NULL,
                         reversed INTEGER NOT NULL DEFAULT 0,
                         reverses_journal_id INTEGER REFERENCES action_journal(id),
                         executed_at_ms INTEGER NOT NULL,
                         undone_at_ms INTEGER
                     );
                     CREATE INDEX idx_action_journal_plan ON action_journal(plan_id, id);",
                )
                .unwrap();
            catalog
                .conn
                .execute(
                    "INSERT INTO item_tags (item_id, tag, created_at_ms) VALUES (?1, 'legacy-tag', 1)",
                    params![item_id],
                )
                .unwrap();
            catalog
                .conn
                .execute(
                    "INSERT INTO action_plans (id, status, created_at_ms, executed_at_ms, note)
                     VALUES ('p1', 'executed', 1, 2, 'historical plan')",
                    [],
                )
                .unwrap();
            catalog
                .conn
                .execute(
                    "INSERT INTO action_plan_items (
                         plan_id, action_index, action_kind, item_id, source_id, source_name,
                         before_locator, after_locator, expected_size_bytes, expected_modified_ns,
                         expected_content_hash, approval_status
                     ) VALUES ('p1', 0, 'archive', ?1, ?2, 'docs', ?3, '/archive/note.txt', 27, 1, 'h1', 'auto_approved')",
                    params![item_id, source.id, canonical_note],
                )
                .unwrap();
            catalog
                .conn
                .execute(
                    "INSERT INTO action_journal (
                         plan_id, action_kind, item_id, source_id, before_locator, after_locator,
                         size_bytes, content_hash, status, executed_at_ms
                     ) VALUES ('p1', 'archive', ?1, ?2, ?3, '/archive/note.txt', 27, 'h1', 'executed', 2)",
                    params![item_id, source.id, canonical_note],
                )
                .unwrap();
        }

        let mut reopened = Catalog::open(&path).unwrap();
        let suite = crate::interpreter::InterpreterSuite::native();

        // 1. Idle sync succeeds cleanly with updated=0, skipped=1.
        let idle = reopened.sync_all_sources(&suite).unwrap();
        assert!(idle[0].errors.is_empty(), "{:?}", idle[0].errors);
        assert_eq!(idle[0].indexed, 0);
        assert_eq!(idle[0].updated, 0);
        assert_eq!(idle[0].skipped, 1);

        // 2. Search and Peek both succeed on the reopened legacy Catalog.
        let hits = reopened
            .search(&SearchQuery::new("legacy catalog"))
            .unwrap();
        assert_eq!(hits.len(), 1);
        let peeked = reopened.peek(&PeekRequest::new(&canonical_note)).unwrap();
        assert!(
            peeked
                .excerpts
                .iter()
                .any(|e| e.text.contains("legacy catalog upgrade note"))
        );

        // 3. Content-changed sync updates the item cleanly despite item-linked legacy rows.
        std::fs::write(&note_path, "updated content after everyindex migration").unwrap();
        let changed = reopened.sync_all_sources(&suite).unwrap();
        assert!(changed[0].errors.is_empty(), "{:?}", changed[0].errors);
        assert_eq!(changed[0].updated, 1);
        let updated_hits = reopened
            .search(&SearchQuery::new("everyindex migration"))
            .unwrap();
        assert_eq!(updated_hits.len(), 1);

        // Legacy rows are left untouched (never read, never dropped).
        let journal_rows: i64 = reopened
            .conn
            .query_row("SELECT COUNT(*) FROM action_journal", [], |row| row.get(0))
            .unwrap();
        let plan_item_rows: i64 = reopened
            .conn
            .query_row("SELECT COUNT(*) FROM action_plan_items", [], |row| {
                row.get(0)
            })
            .unwrap();
        let tag_rows: i64 = reopened
            .conn
            .query_row("SELECT COUNT(*) FROM item_tags", [], |row| row.get(0))
            .unwrap();
        assert_eq!(journal_rows, 1);
        assert_eq!(plan_item_rows, 1);
        assert_eq!(tag_rows, 1);
    }
}
