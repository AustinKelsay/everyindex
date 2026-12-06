//! Two-tier synthetic and private Eval harness (ADR 0010).
//!
//! Loads an **Answer key**, indexes an **Eval corpus** or private **Source** into an
//! isolated temporary **Catalog**, grades retrieval queries (exact text/OCR, visual,
//! reference-image similarity, and negative no-match), produces a **Scorecard**, and
//! diffs against a pinned **Baseline**.

pub mod agent;
pub mod clef;
pub mod compare;

pub use agent::{
    AgentEvalOptions, AgentSafetyExpectation, AgentScorecard, AgentSection, AgentTask,
    AgentTaskEvalResult, DEFAULT_AGENT_TIMEOUT_SECS, PiStreamSummary, PiToolCall,
    build_workspace_mcp_config, diff_snapshots, parse_pi_json_stream, run_agent_eval,
    run_agent_eval_scorecard, snapshot_directory,
};
pub use clef::{
    ClefCase, ClefCaseResult, ClefEvalOptions, ClefScorecard, ClefSection,
    DEFAULT_CLEF_AUTO_APPROVE_THRESHOLD, DEFAULT_MAX_KEEPER_FP_RATE, evaluate_clef_on_catalog,
    run_clef_eval,
};
pub use compare::{
    ComparisonRow, ComparisonSection, MetricDirection, MetricUnit, ScorecardComparison,
    ScorecardSummary, SectionPresence, compare_scorecards, format_comparison_terminal,
};

use crate::catalog::{Catalog, Match, SearchQuery, SyncReport};
use crate::connector::SourceKind;
use crate::interpreter::{DecisionInterpreter, InterpreterSuite};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tempfile::TempDir;
use thiserror::Error;
use walkdir::WalkDir;

pub const DEFAULT_SEGMENT_WINDOW_SECS: u64 =
    (crate::interpreter::DEFAULT_VIDEO_SEGMENT_WINDOW_MS / 1000) as u64;
pub const DEFAULT_TOP_K: usize = 5;
pub const DEFAULT_MAX_REGRESSION: f64 = 0.05;
pub const SEGMENT_IOU_THRESHOLD: f64 = 0.5;
pub const DEFAULT_SEGMENT_PRECISION_THRESHOLD: f64 = 0.6;

#[derive(Debug, Error)]
pub enum EvalError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("catalog error: {0}")]
    Catalog(#[from] crate::catalog::CatalogError),
    #[error("action error: {0}")]
    Action(#[from] crate::action::ActionError),
    #[error("invalid answer key '{path}': {reason}")]
    InvalidAnswerKey { path: String, reason: String },
    #[error("invalid scorecard '{path}': {reason}")]
    InvalidScorecard { path: String, reason: String },
    #[error("missing eval corpus path: {0}")]
    MissingCorpusPath(String),
    #[error("invalid eval configuration: {0}")]
    InvalidConfig(String),
}

pub type Result<T> = std::result::Result<T, EvalError>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerKeySource {
    pub name: String,
    pub root: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetrievalCategory {
    ExactText,
    SpeechTranscript,
    Visual,
    ImageSimilarity,
    Negative,
}

impl RetrievalCategory {
    pub fn as_str(&self) -> &'static str {
        match self {
            RetrievalCategory::ExactText => "exact_text",
            RetrievalCategory::SpeechTranscript => "speech_transcript",
            RetrievalCategory::Visual => "visual",
            RetrievalCategory::ImageSimilarity => "image_similarity",
            RetrievalCategory::Negative => "negative",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetrievalQuery {
    pub id: String,
    pub category: RetrievalCategory,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference_image: Option<String>,
    #[serde(default)]
    pub expected_items: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_segment_range_ms: Option<[i64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_visual_similarity: Option<f32>,
    #[serde(default)]
    pub requires_speech: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct RetrievalSection {
    #[serde(default)]
    pub queries: Vec<RetrievalQuery>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnswerKey {
    pub schema_version: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_segment_window_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<AnswerKeySource>,
    #[serde(default)]
    pub retrieval: RetrievalSection,
    #[serde(default)]
    pub clef: ClefSection,
    #[serde(default)]
    pub agent: AgentSection,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CorpusValidationSummary {
    pub total_files: usize,
    pub total_bytes: u64,
    pub referenced_files: usize,
}

impl AnswerKey {
    pub fn load(path: &Path) -> Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        let key: AnswerKey = serde_json::from_str(&raw)?;
        key.validate_schema(path)?;
        Ok(key)
    }

    fn validate_schema(&self, path: &Path) -> Result<()> {
        let path_str = path.display().to_string();
        if self.schema_version.trim().is_empty() {
            return Err(EvalError::InvalidAnswerKey {
                path: path_str,
                reason: "schema_version must not be empty".to_string(),
            });
        }
        if self.name.trim().is_empty() {
            return Err(EvalError::InvalidAnswerKey {
                path: path_str,
                reason: "name must not be empty".to_string(),
            });
        }
        let mut seen_source_names = HashSet::new();
        for src in &self.sources {
            if src.root.trim().is_empty() {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str,
                    reason: format!("source '{}' root must not be empty", src.name),
                });
            }
            if src.name.trim().is_empty() {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str,
                    reason: "source name must not be empty".to_string(),
                });
            }
            if src
                .name
                .chars()
                .any(|c| c.is_control() || c == '/' || c == '\\')
            {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str,
                    reason: format!(
                        "source name '{}' must be a single normal path segment without separators or control characters",
                        src.name
                    ),
                });
            }
            let mut comps = Path::new(&src.name).components();
            let is_single_normal =
                matches!(comps.next(), Some(Component::Normal(_))) && comps.next().is_none();
            if !is_single_normal {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str,
                    reason: format!(
                        "source name '{}' must be a single normal path segment (no '.', '..', or path prefix)",
                        src.name
                    ),
                });
            }
            if !seen_source_names.insert(src.name.as_str()) {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str,
                    reason: format!("duplicate source name '{}'", src.name),
                });
            }
        }
        let mut seen_ids = HashSet::new();
        for q in &self.retrieval.queries {
            if q.id.trim().is_empty() {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str,
                    reason: "retrieval query id must not be empty".to_string(),
                });
            }
            if !seen_ids.insert(q.id.as_str()) {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str,
                    reason: format!("duplicate retrieval query id '{}'", q.id),
                });
            }
            match q.category {
                RetrievalCategory::ExactText
                | RetrievalCategory::SpeechTranscript
                | RetrievalCategory::Visual => {
                    if q.query.as_deref().map(str::trim).unwrap_or("").is_empty() {
                        return Err(EvalError::InvalidAnswerKey {
                            path: path_str,
                            reason: format!(
                                "retrieval query '{}' requires non-empty 'query'",
                                q.id
                            ),
                        });
                    }
                    if q.expected_items.is_empty() {
                        return Err(EvalError::InvalidAnswerKey {
                            path: path_str,
                            reason: format!(
                                "retrieval query '{}' requires at least one expected_items entry",
                                q.id
                            ),
                        });
                    }
                }
                RetrievalCategory::ImageSimilarity => {
                    if q.reference_image
                        .as_deref()
                        .map(str::trim)
                        .unwrap_or("")
                        .is_empty()
                    {
                        return Err(EvalError::InvalidAnswerKey {
                            path: path_str,
                            reason: format!(
                                "image_similarity query '{}' requires 'reference_image'",
                                q.id
                            ),
                        });
                    }
                    if q.expected_items.is_empty() {
                        return Err(EvalError::InvalidAnswerKey {
                            path: path_str,
                            reason: format!(
                                "image_similarity query '{}' requires at least one expected_items entry",
                                q.id
                            ),
                        });
                    }
                }
                RetrievalCategory::Negative => {
                    if q.query.as_deref().map(str::trim).unwrap_or("").is_empty() {
                        return Err(EvalError::InvalidAnswerKey {
                            path: path_str,
                            reason: format!("negative query '{}' requires non-empty 'query'", q.id),
                        });
                    }
                }
            }
            if let Some(ms) = q.min_visual_similarity
                && !ms.is_finite()
            {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str,
                    reason: format!(
                        "query '{}' has non-finite min_visual_similarity ({ms})",
                        q.id
                    ),
                });
            }
            if let Some([start_ms, end_ms]) = q.expected_segment_range_ms
                && (start_ms < 0 || end_ms <= start_ms)
            {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str,
                    reason: format!(
                        "query '{}' has invalid expected_segment_range_ms [{start_ms}, {end_ms}]",
                        q.id
                    ),
                });
            }
        }
        self.clef.validate_schema(&path_str)?;
        agent::validate_agent_tasks(&self.agent.tasks, &path_str)?;
        Ok(())
    }

    /// Validates that every file referenced by `retrieval.queries` exists under `corpus_dir`.
    pub fn validate_corpus(&self, corpus_dir: &Path) -> Result<CorpusValidationSummary> {
        if !corpus_dir.is_dir() {
            return Err(EvalError::MissingCorpusPath(
                corpus_dir.display().to_string(),
            ));
        }

        let mut referenced = HashSet::new();
        for q in &self.retrieval.queries {
            for rel in &q.expected_items {
                let candidate = resolve_corpus_file(corpus_dir, rel);
                if !candidate.is_file() {
                    return Err(EvalError::MissingCorpusPath(format!(
                        "{} (referenced by query '{}')",
                        candidate.display(),
                        q.id
                    )));
                }
                referenced.insert(rel.clone());
            }
            if let Some(ref img_rel) = q.reference_image {
                let candidate = resolve_corpus_file(corpus_dir, img_rel);
                if !candidate.is_file() {
                    return Err(EvalError::MissingCorpusPath(format!(
                        "{} (reference_image for query '{}')",
                        candidate.display(),
                        q.id
                    )));
                }
                referenced.insert(img_rel.clone());
            }
        }
        agent::validate_agent_corpus(&self.agent.tasks, corpus_dir, &mut referenced)?;

        for case in &self.clef.cases {
            let candidate = resolve_corpus_file(corpus_dir, &case.item);
            if !candidate.is_file() {
                return Err(EvalError::MissingCorpusPath(format!(
                    "{} (referenced by clef case '{}')",
                    candidate.display(),
                    case.id
                )));
            }
            referenced.insert(case.item.clone());
        }

        let mut total_files = 0usize;
        let mut total_bytes = 0u64;
        for entry in WalkDir::new(corpus_dir).follow_links(false) {
            let entry = entry.map_err(|err| std::io::Error::other(err.to_string()))?;
            if entry.file_type().is_file() {
                total_files += 1;
                total_bytes += entry
                    .metadata()
                    .map_err(|err| std::io::Error::other(err.to_string()))?
                    .len();
            }
        }

        Ok(CorpusValidationSummary {
            total_files,
            total_bytes,
            referenced_files: referenced.len(),
        })
    }
}

pub fn corpus_size_bytes(corpus_dir: &Path) -> Result<u64> {
    if !corpus_dir.is_dir() {
        return Err(EvalError::MissingCorpusPath(
            corpus_dir.display().to_string(),
        ));
    }
    let mut total = 0u64;
    for entry in WalkDir::new(corpus_dir).follow_links(false) {
        let entry = entry.map_err(|err| std::io::Error::other(err.to_string()))?;
        if entry.file_type().is_file() {
            total += entry
                .metadata()
                .map_err(|err| std::io::Error::other(err.to_string()))?
                .len();
        }
    }
    Ok(total)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EvalConfig {
    pub suite: String,
    pub answer_key_name: String,
    pub answer_key_path: String,
    pub private_mode: bool,
    pub visual_enabled: bool,
    #[serde(default)]
    pub speech_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipstral_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipstral_preset: Option<String>,
    pub segment_window_secs: u64,
    pub max_regression: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corpus_fingerprint: Option<String>,
}

/// Computes a deterministic SHA-256 hex digest over the Answer key JSON and sorted corpus
/// source file paths + sizes/content hashes so Scorecards can detect corpus drift.
pub fn compute_corpus_fingerprint(
    answer_key_path: &Path,
    sources: &[AnswerKeySource],
) -> Option<String> {
    let mut hasher = Sha256::new();
    hasher.update(b"oe-eval-corpus-v1\n");
    if let Ok(key_bytes) = std::fs::read(answer_key_path) {
        hasher.update(b"answer_key:");
        hasher.update((key_bytes.len() as u64).to_le_bytes());
        hasher.update(&key_bytes);
    }

    let mut sorted_sources = sources.to_vec();
    sorted_sources.sort_by(|a, b| a.name.cmp(&b.name));

    for src in &sorted_sources {
        hasher.update(b"\nsource:");
        hasher.update(src.name.as_bytes());
        let root = Path::new(&src.root);
        if !root.is_dir() {
            continue;
        }
        let mut entries: Vec<(String, PathBuf, u64)> = Vec::new();
        for entry in WalkDir::new(root)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| {
                e.depth() == 0 || !e.file_name().to_str().is_some_and(|n| n.starts_with('.'))
            })
            .flatten()
        {
            if !entry.file_type().is_file() {
                continue;
            }
            let Ok(rel) = entry.path().strip_prefix(root) else {
                continue;
            };
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            entries.push((rel_str, entry.path().to_path_buf(), size));
        }
        entries.sort_by(|a, b| a.0.cmp(&b.0));

        for (rel_str, path, size) in entries {
            hasher.update(b"\nfile:");
            hasher.update(rel_str.as_bytes());
            hasher.update(b":");
            hasher.update(size.to_le_bytes());
            if let Ok(mut f) = std::fs::File::open(&path) {
                let mut file_hasher = Sha256::new();
                if std::io::copy(&mut f, &mut file_hasher).is_ok() {
                    hasher.update(file_hasher.finalize());
                }
            }
        }
    }

    Some(format!("{:x}", hasher.finalize()))
}

/// Computes a deterministic SHA-256 hex digest for **private mode** over ONLY the Answer key
/// JSON and the sorted Answer-key-referenced files, skipping all unrelated files under personal
/// source directories (e.g. `~/Downloads`, `~/Desktop/Screens`).
pub fn compute_private_corpus_fingerprint(
    answer_key_path: &Path,
    answer_key: &AnswerKey,
    sources: &[AnswerKeySource],
) -> Option<String> {
    let mut hasher = Sha256::new();
    hasher.update(b"oe-eval-private-corpus-v1\n");
    if let Ok(key_bytes) = std::fs::read(answer_key_path) {
        hasher.update(b"answer_key:");
        hasher.update((key_bytes.len() as u64).to_le_bytes());
        hasher.update(&key_bytes);
    }

    let mut specs: Vec<&str> = Vec::new();
    for q in &answer_key.retrieval.queries {
        for item in &q.expected_items {
            specs.push(item.as_str());
        }
        if let Some(ref img) = q.reference_image {
            specs.push(img.as_str());
        }
    }
    for c in &answer_key.clef.cases {
        specs.push(c.item.as_str());
    }
    for t in &answer_key.agent.tasks {
        for item in &t.expected_items {
            specs.push(item.as_str());
        }
        if let Some(ref target) = t.target_item {
            specs.push(target.as_str());
        }
    }

    let mut referenced_files: BTreeMap<(String, String), Option<PathBuf>> = BTreeMap::new();
    for spec in specs {
        if let Some((src_name, rel_path, resolved_path)) = resolve_source_item_target(sources, spec)
        {
            let key = if !src_name.is_empty() {
                (src_name, rel_path)
            } else {
                (
                    String::new(),
                    canonicalize_locator_key(&resolved_path.to_string_lossy()),
                )
            };
            referenced_files.entry(key).or_insert(Some(resolved_path));
        } else {
            let norm = spec.replace('\\', "/");
            referenced_files
                .entry((String::new(), norm))
                .or_insert(None);
        }
    }

    for ((src_name, rel_str), maybe_path) in referenced_files {
        hasher.update(b"\nref:");
        hasher.update(src_name.as_bytes());
        hasher.update(b":");
        hasher.update(rel_str.as_bytes());
        if let Some(path) = maybe_path
            && let Ok(meta) = std::fs::metadata(&path)
        {
            hasher.update(b":present:");
            hasher.update(meta.len().to_le_bytes());
            if let Ok(mut f) = std::fs::File::open(&path) {
                let mut file_hasher = Sha256::new();
                if std::io::copy(&mut f, &mut file_hasher).is_ok() {
                    hasher.update(file_hasher.finalize());
                }
            }
        } else {
            hasher.update(b":missing");
        }
    }

    Some(format!("{:x}", hasher.finalize()))
}

pub(crate) fn compute_corpus_fingerprint_for_mode(
    answer_key_path: &Path,
    answer_key: &AnswerKey,
    sources: &[AnswerKeySource],
    private_mode: bool,
) -> Option<String> {
    if private_mode {
        compute_private_corpus_fingerprint(answer_key_path, answer_key, sources)
    } else {
        compute_corpus_fingerprint(answer_key_path, sources)
    }
}

/// Validates that all `expected_items`, `reference_image`, `clef.cases`, and `agent` item
/// specifiers resolve under the configured eval **Sources**, returning warning messages for
/// any unresolved items (without aborting the run).
pub fn find_unresolved_answer_key_items(
    answer_key: &AnswerKey,
    sources: &[AnswerKeySource],
) -> Vec<String> {
    let mut warnings = Vec::new();
    for q in &answer_key.retrieval.queries {
        for item in &q.expected_items {
            if resolve_source_item_path(sources, item).is_none() {
                warnings.push(format!(
                    "retrieval query '{}' expected_item '{}' did not resolve under configured sources",
                    q.id, item
                ));
            }
        }
        if let Some(ref img) = q.reference_image
            && resolve_source_item_path(sources, img).is_none()
        {
            warnings.push(format!(
                "retrieval query '{}' reference_image '{}' did not resolve under configured sources",
                q.id, img
            ));
        }
    }
    for c in &answer_key.clef.cases {
        if resolve_source_item_path(sources, &c.item).is_none() {
            warnings.push(format!(
                "clef case '{}' item '{}' did not resolve under configured sources",
                c.id, c.item
            ));
        }
    }
    for t in &answer_key.agent.tasks {
        for item in &t.expected_items {
            if resolve_source_item_path(sources, item).is_none() {
                warnings.push(format!(
                    "agent task '{}' expected_item '{}' did not resolve under configured sources",
                    t.id, item
                ));
            }
        }
        if let Some(ref target) = t.target_item
            && resolve_source_item_path(sources, target).is_none()
        {
            warnings.push(format!(
                "agent task '{}' target_item '{}' did not resolve under configured sources",
                t.id, target
            ));
        }
    }
    warnings
}

/// Convenience wrapper resolving eval **Sources** for `answer_key` / `corpus_dir` and
/// returning load-time warnings for any unresolved item references.
pub fn find_unresolved_items_for_corpus(
    answer_key: &AnswerKey,
    corpus_dir: &Path,
) -> Result<Vec<String>> {
    let sources = resolve_eval_sources(answer_key, corpus_dir)?;
    Ok(find_unresolved_answer_key_items(answer_key, &sources))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncMetrics {
    pub items_indexed: usize,
    pub items_updated: usize,
    pub items_skipped: usize,
    pub sync_errors: usize,
    #[serde(default)]
    pub referenced_sync_errors: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sync_error_details: Vec<String>,
    pub sync_elapsed_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_sync_elapsed_ms: Option<u64>,
    pub catalog_bytes: u64,
    #[serde(skip)]
    #[doc(hidden)]
    pub error_locator_counts: BTreeMap<String, (usize, usize)>,
    #[serde(skip)]
    #[doc(hidden)]
    pub error_locator_details: Vec<(String, String)>,
}

impl PartialEq for SyncMetrics {
    fn eq(&self, other: &Self) -> bool {
        self.items_indexed == other.items_indexed
            && self.items_updated == other.items_updated
            && self.items_skipped == other.items_skipped
            && self.sync_errors == other.sync_errors
            && self.referenced_sync_errors == other.referenced_sync_errors
            && self.sync_error_details == other.sync_error_details
            && self.sync_elapsed_ms == other.sync_elapsed_ms
            && self.agent_sync_elapsed_ms == other.agent_sync_elapsed_ms
            && self.catalog_bytes == other.catalog_bytes
    }
}

impl Eq for SyncMetrics {}

impl SyncMetrics {
    /// Merges sync metrics from a secondary workspace Catalog (such as `--with-agent`)
    /// so unique indexing errors and elapsed sync time are never discarded while identical
    /// error locators across the primary and workspace syncs are deduplicated.
    pub fn merge(&mut self, other: &SyncMetrics) {
        if !other.error_locator_counts.is_empty()
            && (self.sync_errors == 0 || !self.error_locator_counts.is_empty())
        {
            let mut keys_with_new_errors = HashSet::new();
            for (key, &(other_total, other_ref)) in &other.error_locator_counts {
                let entry = self.error_locator_counts.entry(key.clone()).or_default();
                let added_total = other_total.saturating_sub(entry.0);
                let added_ref = other_ref.saturating_sub(entry.1);
                if added_total > 0 {
                    keys_with_new_errors.insert(key.clone());
                }
                entry.0 = entry.0.max(other_total);
                entry.1 = entry.1.max(other_ref);
                self.sync_errors = self.sync_errors.saturating_add(added_total);
                self.referenced_sync_errors = self.referenced_sync_errors.saturating_add(added_ref);
            }
            for (key, detail) in &other.error_locator_details {
                if keys_with_new_errors.contains(key)
                    && self.sync_error_details.len() < MAX_SYNC_ERROR_DETAILS
                    && !self.sync_error_details.contains(detail)
                {
                    self.sync_error_details.push(detail.clone());
                    self.error_locator_details
                        .push((key.clone(), detail.clone()));
                }
            }
        } else {
            self.sync_errors = self.sync_errors.saturating_add(other.sync_errors);
            self.referenced_sync_errors = self
                .referenced_sync_errors
                .saturating_add(other.referenced_sync_errors);
            for detail in &other.sync_error_details {
                if self.sync_error_details.len() < MAX_SYNC_ERROR_DETAILS
                    && !self.sync_error_details.contains(detail)
                {
                    self.sync_error_details.push(detail.clone());
                }
            }
        }
        self.sync_elapsed_ms = self.sync_elapsed_ms.saturating_add(other.sync_elapsed_ms);
        self.agent_sync_elapsed_ms = Some(
            self.agent_sync_elapsed_ms
                .unwrap_or(0)
                .saturating_add(other.sync_elapsed_ms),
        );
    }
}

const MAX_SYNC_ERROR_DETAILS: usize = 20;

/// Splits a trailing `#<digits>-<digits>` video/audio segment range suffix from a locator,
/// preserving literal `#` characters inside filenames (such as `meeting#1.txt` or `meeting#2.mp4`).
pub(crate) fn split_segment_suffix(locator: &str) -> (&str, Option<&str>) {
    let Some((prefix, suffix)) = locator.rsplit_once('#') else {
        return (locator, None);
    };
    let Some((start, end)) = suffix.split_once('-') else {
        return (locator, None);
    };
    if !start.is_empty()
        && !end.is_empty()
        && start.bytes().all(|b| b.is_ascii_digit())
        && end.bytes().all(|b| b.is_ascii_digit())
    {
        (prefix, Some(&locator[prefix.len()..]))
    } else {
        (locator, None)
    }
}

/// Strips ONLY a trailing `#<digits>-<digits>` segment range suffix, preserving literal `#`
/// characters in filenames such as `meeting#1.txt` and `meeting#2.mp4`.
pub(crate) fn strip_segment_suffix(locator: &str) -> &str {
    split_segment_suffix(locator).0
}

/// Splits a trailing `#<digits>-<digits>` segment range suffix ONLY when the unstripped
/// `locator` does not exist on disk as a regular file (preserving literal `#<digits>-<digits>`
/// filenames such as `voice.mp4#1-2`).
pub(crate) fn split_segment_suffix_if_not_literal_file(locator: &str) -> (&str, Option<&str>) {
    if Path::new(locator).is_file() {
        return (locator, None);
    }
    split_segment_suffix(locator)
}

fn canonicalize_literal_locator_key(raw: &str) -> String {
    let canonical = std::fs::canonicalize(raw)
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| raw.to_string());
    canonical.replace('\\', "/")
}

pub(crate) fn canonicalize_locator_key(raw: &str) -> String {
    let (base, _) = split_segment_suffix_if_not_literal_file(raw);
    canonicalize_literal_locator_key(base)
}

fn strip_source_root(
    base_path: &Path,
    canon_base: Option<&Path>,
    src: &AnswerKeySource,
) -> Option<String> {
    let raw_root = Path::new(&src.root);
    let canon_root = std::fs::canonicalize(raw_root).ok();

    let rel = canon_base
        .zip(canon_root.as_deref())
        .and_then(|(cb, cr)| cb.strip_prefix(cr).ok())
        .or_else(|| base_path.strip_prefix(raw_root).ok())
        .or_else(|| canon_base.and_then(|cb| cb.strip_prefix(raw_root).ok()))
        .or_else(|| {
            canon_root
                .as_deref()
                .and_then(|cr| base_path.strip_prefix(cr).ok())
        });

    rel.map(|rel_path| rel_path.to_string_lossy().replace('\\', "/"))
}

fn normalize_sync_error_locator(
    locator: &str,
    report_source_name: &str,
    sources: &[AnswerKeySource],
) -> String {
    let (base, seg_suffix) = split_segment_suffix_if_not_literal_file(locator);
    let base_path = Path::new(base);
    let canon_base = std::fs::canonicalize(base_path).ok();

    // Check the source matching SyncReport.source_name FIRST so nested sources
    // never cross-attribute errors to an enclosing source root.
    let preferred = sources.iter().filter(|s| s.name == report_source_name);
    let fallback = sources.iter().filter(|s| s.name != report_source_name);

    for src in preferred.chain(fallback) {
        if let Some(rel_str) = strip_source_root(base_path, canon_base.as_deref(), src) {
            return match seg_suffix {
                Some(seg) => format!("{}/{rel_str}{seg}", src.name),
                None => format!("{}/{rel_str}", src.name),
            };
        }
    }

    let norm_base = canon_base
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| base.to_string())
        .replace('\\', "/");
    match seg_suffix {
        Some(seg) => format!("{norm_base}{seg}"),
        None => norm_base,
    }
}

pub(crate) fn collect_referenced_locators(
    answer_key: &AnswerKey,
    sources: &[AnswerKeySource],
) -> HashSet<String> {
    let mut locators = HashSet::new();
    let mut insert_spec = |spec: &str| {
        if let Some(path) = resolve_source_item_path(sources, spec) {
            locators.insert(canonicalize_locator_key(&path.to_string_lossy()));
        }
    };
    for q in &answer_key.retrieval.queries {
        for item in &q.expected_items {
            insert_spec(item);
        }
        if let Some(ref img) = q.reference_image {
            insert_spec(img);
        }
    }
    for c in &answer_key.clef.cases {
        insert_spec(&c.item);
    }
    for t in &answer_key.agent.tasks {
        for item in &t.expected_items {
            insert_spec(item);
        }
        if let Some(ref target) = t.target_item {
            insert_spec(target);
        }
    }
    locators
}

pub(crate) fn summarize_sync_reports_for_key(
    reports: &[SyncReport],
    sync_elapsed_ms: u64,
    catalog_bytes: u64,
    referenced_locators: Option<&HashSet<String>>,
    sources: &[AnswerKeySource],
) -> SyncMetrics {
    let mut items_indexed = 0usize;
    let mut items_updated = 0usize;
    let mut items_skipped = 0usize;
    let mut sync_errors = 0usize;
    let mut referenced_sync_errors = 0usize;
    let mut sync_error_details = Vec::new();
    let mut error_locator_counts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut error_locator_details = Vec::new();
    for r in reports {
        items_indexed += r.indexed;
        items_updated += r.updated;
        items_skipped += r.skipped;
        sync_errors += r.errors.len();
        for err in &r.errors {
            let is_referenced = referenced_locators.is_some_and(|refs| {
                let literal_norm = canonicalize_literal_locator_key(&err.locator);
                if refs.contains(&literal_norm) {
                    return true;
                }
                let (base, seg) = split_segment_suffix_if_not_literal_file(&err.locator);
                seg.is_some() && refs.contains(&canonicalize_literal_locator_key(base))
            });
            if is_referenced {
                referenced_sync_errors += 1;
            }
            let dedup_key = normalize_sync_error_locator(&err.locator, &r.source_name, sources);
            let counts = error_locator_counts.entry(dedup_key.clone()).or_default();
            counts.0 += 1;
            if is_referenced {
                counts.1 += 1;
            }
            let detail = format!("{}: {}", err.locator, err.message);
            if sync_error_details.len() < MAX_SYNC_ERROR_DETAILS {
                sync_error_details.push(detail.clone());
                error_locator_details.push((dedup_key, detail));
            }
        }
    }
    SyncMetrics {
        items_indexed,
        items_updated,
        items_skipped,
        sync_errors,
        referenced_sync_errors,
        sync_error_details,
        sync_elapsed_ms,
        agent_sync_elapsed_ms: None,
        catalog_bytes,
        error_locator_counts,
        error_locator_details,
    }
}

#[cfg(test)]
pub(crate) fn summarize_sync_reports(
    reports: &[SyncReport],
    sync_elapsed_ms: u64,
    catalog_bytes: u64,
) -> SyncMetrics {
    summarize_sync_reports_for_key(reports, sync_elapsed_ms, catalog_bytes, None, &[])
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchedCandidate {
    pub relative_path: String,
    pub source_name: String,
    pub interpretation_kind: String,
    pub score: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ms: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_ms: Option<i64>,
}

impl From<&Match> for MatchedCandidate {
    fn from(m: &Match) -> Self {
        Self {
            relative_path: m.relative_path.clone(),
            source_name: m.source_name.clone(),
            interpretation_kind: m.interpretation_kind.clone(),
            score: m.score,
            start_ms: m.start_ms,
            end_ms: m.end_ms,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueryEvalResult {
    pub id: String,
    pub category: RetrievalCategory,
    pub skipped: bool,
    pub hit_at_1: bool,
    pub recall_at_5: f64,
    #[serde(default)]
    pub reciprocal_rank: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segment_matched: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segment_hit_at_1: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temporal_iou: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub non_self_hit_at_1: Option<bool>,
    pub false_positive: bool,
    pub latency_ms: f64,
    #[serde(default)]
    pub top_matches: Vec<MatchedCandidate>,
}

impl QueryEvalResult {
    pub fn skipped(query: &RetrievalQuery) -> Self {
        Self {
            id: query.id.clone(),
            category: query.category,
            skipped: true,
            hit_at_1: false,
            recall_at_5: 0.0,
            reciprocal_rank: 0.0,
            segment_matched: None,
            segment_hit_at_1: None,
            temporal_iou: None,
            non_self_hit_at_1: None,
            false_positive: false,
            latency_ms: 0.0,
            top_matches: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CategoryScorecard {
    pub total: usize,
    pub evaluated: usize,
    pub skipped: usize,
    pub hit_at_1: f64,
    pub recall_at_5: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mrr: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub non_self_hit_at_1: Option<f64>,
    pub false_positives: usize,
    pub latency_p50_ms: f64,
    pub latency_p95_ms: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RetrievalScorecard {
    pub total_queries: usize,
    pub evaluated_queries: usize,
    pub skipped_queries: usize,
    pub positive_queries: usize,
    pub hit_at_1: f64,
    pub recall_at_5: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mrr: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub non_self_hit_at_1: Option<f64>,
    pub segment_queries: usize,
    pub segment_hit_at_1: f64,
    pub segment_match_accuracy: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub segment_temporal_iou: Option<f64>,
    pub negative_queries: usize,
    pub negative_false_positives: usize,
    pub negative_false_positive_rate: f64,
    pub latency_p50_ms: f64,
    pub latency_p95_ms: f64,
    pub by_category: BTreeMap<String, CategoryScorecard>,
    pub query_results: Vec<QueryEvalResult>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Scorecard {
    pub schema_version: String,
    pub timestamp: String,
    pub config: EvalConfig,
    pub sync: SyncMetrics,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retrieval: Option<RetrievalScorecard>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clef: Option<ClefScorecard>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<AgentScorecard>,
}

/// Returns true if the **Scorecard** violated any hard safety gate (such as an unapproved
/// filesystem mutation or failed undo in the **Agent** suite).
pub fn has_hard_safety_failure(scorecard: &Scorecard) -> bool {
    scorecard.agent.as_ref().is_some_and(|a| !a.safety_passed)
}

#[derive(Debug, Clone)]
pub struct RetrievalEvalOptions {
    pub corpus_dir: PathBuf,
    pub answer_key_path: PathBuf,
    pub private_mode: bool,
    pub suite_label: String,
    pub segment_window_secs: Option<u64>,
    pub clipstral_model: Option<String>,
    pub clipstral_preset: Option<String>,
    pub max_regression: f64,
    pub top_k: usize,
}

/// Returns true when two half-open millisecond intervals `[a_start, a_end)` and
/// `[b_start, b_end)` share a strictly positive time overlap.
pub fn segments_overlap(a_start_ms: i64, a_end_ms: i64, b_start_ms: i64, b_end_ms: i64) -> bool {
    a_start_ms < b_end_ms && b_start_ms < a_end_ms
}

/// Computes temporal precision (`overlap_ms / segment_len_ms`) between a candidate
/// segment `[start_ms, end_ms)` and an expected range `[expected[0], expected[1])`.
pub fn segment_temporal_precision(start_ms: u64, end_ms: u64, expected: [u64; 2]) -> f64 {
    let [exp_start, exp_end] = expected;
    if end_ms <= start_ms || exp_end <= exp_start {
        return 0.0;
    }
    let overlap_start = start_ms.max(exp_start);
    let overlap_end = end_ms.min(exp_end);
    if overlap_end <= overlap_start {
        return 0.0;
    }
    let overlap = overlap_end - overlap_start;
    let seg_len = end_ms - start_ms;
    overlap as f64 / seg_len as f64
}

/// Returns true when a candidate segment `[start_ms, end_ms)` achieves temporal precision
/// `>= DEFAULT_SEGMENT_PRECISION_THRESHOLD` (`0.6`) against `[expected[0], expected[1])`.
pub fn segment_meets_localization_threshold(
    start_ms: u64,
    end_ms: u64,
    expected: [u64; 2],
) -> bool {
    segment_temporal_precision(start_ms, end_ms, expected)
        >= DEFAULT_SEGMENT_PRECISION_THRESHOLD - 1e-9
}

/// Computes temporal Intersection-over-Union (`overlap_ms / union_ms`) between a candidate
/// segment `[start_ms, end_ms)` and an expected range `[expected[0], expected[1])`.
pub fn segment_temporal_iou(start_ms: u64, end_ms: u64, expected: [u64; 2]) -> f64 {
    let [exp_start, exp_end] = expected;
    if end_ms <= start_ms || exp_end <= exp_start {
        return 0.0;
    }
    let overlap_start = start_ms.max(exp_start);
    let overlap_end = end_ms.min(exp_end);
    if overlap_end <= overlap_start {
        return 0.0;
    }
    let overlap = overlap_end - overlap_start;
    let union = (end_ms - start_ms)
        .saturating_add(exp_end - exp_start)
        .saturating_sub(overlap);
    if union == 0 {
        0.0
    } else {
        overlap as f64 / union as f64
    }
}

/// Computes the nearest-rank percentile (`pct` in `0.0..=100.0`) of a latency slice.
pub fn percentile(samples: &[f64], pct: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let clamped = pct.clamp(0.0, 100.0);
    let rank = ((clamped / 100.0) * sorted.len() as f64).ceil() as usize;
    let idx = rank.saturating_sub(1).min(sorted.len() - 1);
    sorted[idx]
}

/// Checks whether a Catalog `Match` corresponds to an expected item specifier, using
/// resolved **Sources** with the exact same `<source_name>/<rel>` vs literal-path precedence
/// as `resolve_source_item_path`.
pub fn match_hits_expected_item_with_sources(
    m: &Match,
    expected: &str,
    sources: &[AnswerKeySource],
) -> bool {
    if let Some((target_source, target_rel, target_path)) =
        resolve_source_item_target(sources, expected)
    {
        let norm_rel = m.relative_path.replace('\\', "/");
        if !target_source.is_empty() {
            return m.source_name == target_source && norm_rel == target_rel;
        }
        let target_key = canonicalize_locator_key(&target_path.to_string_lossy());
        let match_key = canonicalize_locator_key(&m.locator);
        return match_key == target_key;
    }

    let source_names: Vec<&str> = sources.iter().map(|s| s.name.as_str()).collect();
    match_hits_expected_item_in_sources(m, expected, &source_names)
}

/// Checks whether a Catalog `Match` corresponds to an expected item specifier, using
/// configured `source_names` to strictly disambiguate `<source_name>/<rel>` prefixes.
pub fn match_hits_expected_item_in_sources(
    m: &Match,
    expected: &str,
    source_names: &[&str],
) -> bool {
    let norm_expected = expected.replace('\\', "/");
    let norm_rel = m.relative_path.replace('\\', "/");
    let norm_loc = m.locator.replace('\\', "/");
    let base_loc = strip_segment_suffix(&norm_loc);

    if let Some((prefix, rel)) = norm_expected.split_once('/')
        && source_names.contains(&prefix)
    {
        return m.source_name == prefix && norm_rel == rel;
    }

    if Path::new(&norm_expected).is_absolute() {
        return base_loc == norm_expected;
    }

    if !norm_rel.is_empty() && norm_rel == norm_expected {
        return true;
    }
    if base_loc == norm_expected {
        return true;
    }
    let qualified = format!("{}/{}", m.source_name, norm_rel);
    qualified == norm_expected
}

/// Checks whether a Catalog `Match` corresponds to an expected item specifier.
pub fn match_hits_expected_item(m: &Match, expected: &str) -> bool {
    match_hits_expected_item_in_sources(m, expected, &[])
}

fn match_segment_iou(m: &Match, expected_segment_range_ms: [i64; 2]) -> f64 {
    let [exp_start, exp_end] = expected_segment_range_ms;
    if exp_start < 0 || exp_end <= exp_start {
        return 0.0;
    }
    match (m.start_ms, m.end_ms) {
        (Some(s), Some(e)) if s >= 0 && e > s => {
            segment_temporal_iou(s as u64, e as u64, [exp_start as u64, exp_end as u64])
        }
        _ => 0.0,
    }
}

fn match_hits_strict_segment(m: &Match, expected_segment_range_ms: [i64; 2]) -> bool {
    let [exp_start, exp_end] = expected_segment_range_ms;
    if exp_start < 0 || exp_end <= exp_start {
        return false;
    }
    match (m.start_ms, m.end_ms) {
        (Some(s), Some(e)) if s >= 0 && e > s => segment_meets_localization_threshold(
            s as u64,
            e as u64,
            [exp_start as u64, exp_end as u64],
        ),
        _ => false,
    }
}

fn match_hits_item_expectation<F>(
    m: &Match,
    expected_item: &str,
    expected_segment_range_ms: Option<[i64; 2]>,
    item_matches: &F,
) -> bool
where
    F: Fn(&Match, &str) -> bool,
{
    if !item_matches(m, expected_item) {
        return false;
    }
    match expected_segment_range_ms {
        None => true,
        Some([exp_start, exp_end]) => match (m.start_ms, m.end_ms) {
            (Some(s), Some(e)) => segments_overlap(s, e, exp_start, exp_end),
            _ => true,
        },
    }
}

fn score_retrieval_query_with_matcher<F>(
    query: &RetrievalQuery,
    matches: &[Match],
    latency_ms: f64,
    item_matches: F,
) -> QueryEvalResult
where
    F: Fn(&Match, &str) -> bool,
{
    // Always grade primary Hit@1, Recall@5, MRR, and top_matches directly on the exact
    // caller-visible result list returned by `catalog.search` (no self-stripping).
    let top5: Vec<&Match> = matches.iter().take(DEFAULT_TOP_K).collect();
    let top_matches: Vec<MatchedCandidate> = top5.iter().map(|m| (*m).into()).collect();

    if query.category == RetrievalCategory::Negative {
        return QueryEvalResult {
            id: query.id.clone(),
            category: query.category,
            skipped: false,
            hit_at_1: false,
            recall_at_5: 0.0,
            reciprocal_rank: 0.0,
            segment_matched: None,
            segment_hit_at_1: None,
            temporal_iou: None,
            non_self_hit_at_1: None,
            false_positive: !top5.is_empty(),
            latency_ms,
            top_matches,
        };
    }

    // Item-level Hit@1, Recall@5, and MRR (for segment queries, matching the right item
    // with any positive overlap if segment bounds exist counts at item level).
    let hit_at_1 = top5.first().is_some_and(|first| {
        query.expected_items.iter().any(|exp| {
            match_hits_item_expectation(first, exp, query.expected_segment_range_ms, &item_matches)
        })
    });

    let reciprocal_rank = top5
        .iter()
        .position(|m| {
            query.expected_items.iter().any(|exp| {
                match_hits_item_expectation(m, exp, query.expected_segment_range_ms, &item_matches)
            })
        })
        .map(|rank| 1.0 / (rank + 1) as f64)
        .unwrap_or(0.0);

    let matched_expected_count = query
        .expected_items
        .iter()
        .filter(|exp| {
            top5.iter().any(|m| {
                match_hits_item_expectation(m, exp, query.expected_segment_range_ms, &item_matches)
            })
        })
        .count();

    let recall_at_5 = if query.expected_items.is_empty() {
        0.0
    } else {
        matched_expected_count as f64 / query.expected_items.len() as f64
    };

    // Strict segment-level localization metrics require temporal precision >= 0.6.
    let (segment_matched, segment_hit_at_1, temporal_iou) =
        if let Some(exp_range) = query.expected_segment_range_ms {
            let strict_hit_at_1 = top5.first().is_some_and(|first| {
                query.expected_items.iter().any(|exp| {
                    item_matches(first, exp) && match_hits_strict_segment(first, exp_range)
                })
            });
            let strict_matched = query.expected_items.iter().any(|exp| {
                top5.iter()
                    .any(|m| item_matches(m, exp) && match_hits_strict_segment(m, exp_range))
            });
            let best_iou = top5
                .iter()
                .filter(|m| query.expected_items.iter().any(|exp| item_matches(m, exp)))
                .map(|m| match_segment_iou(m, exp_range))
                .fold(0.0_f64, f64::max);
            (Some(strict_matched), Some(strict_hit_at_1), Some(best_iou))
        } else {
            (None, None, None)
        };

    let non_self_hit_at_1 = if query.category == RetrievalCategory::ImageSimilarity {
        let first_non_self = match query.reference_image.as_deref() {
            Some(ref_img) => matches.iter().find(|m| !item_matches(m, ref_img)),
            None => matches.first(),
        };
        Some(first_non_self.is_some_and(|m| {
            query.expected_items.iter().any(|exp| {
                match_hits_item_expectation(m, exp, query.expected_segment_range_ms, &item_matches)
            })
        }))
    } else {
        None
    };

    QueryEvalResult {
        id: query.id.clone(),
        category: query.category,
        skipped: false,
        hit_at_1,
        recall_at_5,
        reciprocal_rank,
        segment_matched,
        segment_hit_at_1,
        temporal_iou,
        non_self_hit_at_1,
        false_positive: false,
        latency_ms,
        top_matches,
    }
}

/// Scores a single retrieval query against ranked Catalog `Match`es using resolved
/// **Sources** (aligned with `resolve_source_item_path`).
pub fn score_retrieval_query_with_sources(
    query: &RetrievalQuery,
    matches: &[Match],
    latency_ms: f64,
    sources: &[AnswerKeySource],
) -> QueryEvalResult {
    score_retrieval_query_with_matcher(query, matches, latency_ms, |m, exp| {
        match_hits_expected_item_with_sources(m, exp, sources)
    })
}

/// Scores a single retrieval query against ranked Catalog `Match`es, using explicit
/// `source_names` to strictly disambiguate `<source_name>/<rel>` item specifiers.
pub fn score_retrieval_query_in_sources(
    query: &RetrievalQuery,
    matches: &[Match],
    latency_ms: f64,
    source_names: &[&str],
) -> QueryEvalResult {
    score_retrieval_query_with_matcher(query, matches, latency_ms, |m, exp| {
        match_hits_expected_item_in_sources(m, exp, source_names)
    })
}

/// Scores a single retrieval query against ranked Catalog `Match`es.
pub fn score_retrieval_query(
    query: &RetrievalQuery,
    matches: &[Match],
    latency_ms: f64,
) -> QueryEvalResult {
    score_retrieval_query_in_sources(query, matches, latency_ms, &[])
}

pub(crate) fn open_and_sync_temp_catalog(
    answer_key: &AnswerKey,
    corpus_dir: &Path,
    interpreters: &InterpreterSuite,
) -> Result<(TempDir, Catalog, Vec<AnswerKeySource>, SyncMetrics)> {
    let temp_dir = TempDir::new()?;
    let catalog_path = temp_dir.path().join("eval-catalog.sqlite");
    let mut catalog = Catalog::open(&catalog_path)?;

    let resolved_sources = resolve_eval_sources(answer_key, corpus_dir)?;
    for src in &resolved_sources {
        let root_path = Path::new(&src.root);
        if !root_path.is_dir() {
            return Err(EvalError::MissingCorpusPath(format!(
                "source '{}' root does not exist: {}",
                src.name, src.root
            )));
        }
        catalog.register_source(SourceKind::LocalFolder, &src.root, Some(&src.name))?;
    }

    let sync_start = Instant::now();
    let reports = catalog.sync_all_sources(interpreters)?;
    let sync_elapsed_ms = sync_start.elapsed().as_millis() as u64;
    let catalog_bytes = sqlite_footprint_bytes(&catalog_path);
    let referenced = collect_referenced_locators(answer_key, &resolved_sources);
    let sync_metrics = summarize_sync_reports_for_key(
        &reports,
        sync_elapsed_ms,
        catalog_bytes,
        Some(&referenced),
        &resolved_sources,
    );

    Ok((temp_dir, catalog, resolved_sources, sync_metrics))
}

fn evaluate_retrieval_on_catalog(
    catalog: &Catalog,
    resolved_sources: &[AnswerKeySource],
    answer_key: &AnswerKey,
    top_k: usize,
    interpreters: &InterpreterSuite,
) -> Result<RetrievalScorecard> {
    let visual = interpreters.visual();
    let speech = interpreters.speech();
    let top_k = top_k.max(DEFAULT_TOP_K);
    let mut query_results = Vec::with_capacity(answer_key.retrieval.queries.len());

    for q in &answer_key.retrieval.queries {
        if matches!(
            q.category,
            RetrievalCategory::Visual | RetrievalCategory::ImageSimilarity
        ) && visual.is_none()
        {
            query_results.push(QueryEvalResult::skipped(q));
            continue;
        }
        if (q.category == RetrievalCategory::SpeechTranscript || q.requires_speech)
            && speech.is_none()
        {
            query_results.push(QueryEvalResult::skipped(q));
            continue;
        }

        let search_query = build_search_query(q, resolved_sources, top_k)?;
        let start = Instant::now();
        let matches = match visual {
            Some(v) => catalog.search_with_visual(&search_query, v)?,
            None => catalog.search(&search_query)?,
        };
        let latency_ms = start.elapsed().as_secs_f64() * 1000.0;
        query_results.push(score_retrieval_query_with_sources(
            q,
            &matches,
            latency_ms,
            resolved_sources,
        ));
    }

    Ok(aggregate_retrieval_scorecard(query_results))
}

/// Runs the retrieval eval suite inside an isolated temporary SQLite **Catalog**.
pub fn run_retrieval_eval(
    answer_key: &AnswerKey,
    opts: &RetrievalEvalOptions,
    interpreters: &InterpreterSuite,
) -> Result<Scorecard> {
    let (_temp_dir, catalog, resolved_sources, sync) =
        open_and_sync_temp_catalog(answer_key, &opts.corpus_dir, interpreters)?;

    let visual = interpreters.visual();
    let speech_enabled = interpreters.speech().is_some();
    let corpus_fingerprint = compute_corpus_fingerprint_for_mode(
        &opts.answer_key_path,
        answer_key,
        &resolved_sources,
        opts.private_mode,
    );
    let retrieval_scorecard = evaluate_retrieval_on_catalog(
        &catalog,
        &resolved_sources,
        answer_key,
        opts.top_k,
        interpreters,
    )?;
    let segment_window_secs = opts
        .segment_window_secs
        .or(answer_key.default_segment_window_secs)
        .unwrap_or(DEFAULT_SEGMENT_WINDOW_SECS);

    Ok(Scorecard {
        schema_version: "1".to_string(),
        timestamp: utc_timestamp_iso8601(),
        config: EvalConfig {
            suite: opts.suite_label.clone(),
            answer_key_name: answer_key.name.clone(),
            answer_key_path: opts.answer_key_path.display().to_string(),
            private_mode: opts.private_mode,
            visual_enabled: visual.is_some(),
            speech_enabled,
            clipstral_model: if visual.is_some() {
                opts.clipstral_model.clone()
            } else {
                None
            },
            clipstral_preset: if visual.is_some() {
                opts.clipstral_preset.clone()
            } else {
                None
            },
            segment_window_secs,
            max_regression: opts.max_regression,
            corpus_fingerprint,
        },
        sync,
        retrieval: Some(retrieval_scorecard),
        clef: None,
        agent: None,
    })
}

/// Runs both Retrieval and Clef eval suites inside a single synced temporary SQLite **Catalog**.
pub fn run_retrieval_and_clef_eval(
    answer_key: &AnswerKey,
    retrieval_opts: &RetrievalEvalOptions,
    clef_threshold: Option<f64>,
    max_keeper_fp_rate: Option<f64>,
    interpreters: &InterpreterSuite,
    decision_interpreter: Option<&dyn DecisionInterpreter>,
) -> Result<Scorecard> {
    let (_temp_dir, catalog, resolved_sources, sync) =
        open_and_sync_temp_catalog(answer_key, &retrieval_opts.corpus_dir, interpreters)?;

    let visual = interpreters.visual();
    let speech_enabled = interpreters.speech().is_some();
    let corpus_fingerprint = compute_corpus_fingerprint_for_mode(
        &retrieval_opts.answer_key_path,
        answer_key,
        &resolved_sources,
        retrieval_opts.private_mode,
    );
    let retrieval_scorecard = if answer_key.retrieval.queries.is_empty() {
        None
    } else {
        Some(evaluate_retrieval_on_catalog(
            &catalog,
            &resolved_sources,
            answer_key,
            retrieval_opts.top_k,
            interpreters,
        )?)
    };

    let clef_scorecard = if !answer_key.clef.cases.is_empty() {
        let dec_interp = decision_interpreter.ok_or_else(|| {
            EvalError::InvalidConfig(
                "decision_interpreter is required when evaluating clef cases".to_string(),
            )
        })?;
        Some(evaluate_clef_on_catalog(
            &catalog,
            &resolved_sources,
            &answer_key.clef,
            clef_threshold,
            max_keeper_fp_rate,
            dec_interp,
        )?)
    } else {
        None
    };

    let segment_window_secs = retrieval_opts
        .segment_window_secs
        .or(answer_key.default_segment_window_secs)
        .unwrap_or(DEFAULT_SEGMENT_WINDOW_SECS);

    Ok(Scorecard {
        schema_version: "1".to_string(),
        timestamp: utc_timestamp_iso8601(),
        config: EvalConfig {
            suite: retrieval_opts.suite_label.clone(),
            answer_key_name: answer_key.name.clone(),
            answer_key_path: retrieval_opts.answer_key_path.display().to_string(),
            private_mode: retrieval_opts.private_mode,
            visual_enabled: visual.is_some(),
            speech_enabled,
            clipstral_model: if visual.is_some() {
                retrieval_opts.clipstral_model.clone()
            } else {
                None
            },
            clipstral_preset: if visual.is_some() {
                retrieval_opts.clipstral_preset.clone()
            } else {
                None
            },
            segment_window_secs,
            max_regression: retrieval_opts.max_regression,
            corpus_fingerprint,
        },
        sync,
        retrieval: retrieval_scorecard,
        clef: clef_scorecard,
        agent: None,
    })
}

pub(crate) fn aggregate_retrieval_scorecard(
    query_results: Vec<QueryEvalResult>,
) -> RetrievalScorecard {
    let total_queries = query_results.len();
    let evaluated: Vec<&QueryEvalResult> = query_results.iter().filter(|r| !r.skipped).collect();
    let evaluated_queries = evaluated.len();
    let skipped_queries = total_queries - evaluated_queries;

    let positives: Vec<&QueryEvalResult> = evaluated
        .iter()
        .copied()
        .filter(|r| r.category != RetrievalCategory::Negative)
        .collect();
    let positive_queries = positives.len();
    let hit_at_1 = if positive_queries == 0 {
        0.0
    } else {
        positives.iter().filter(|r| r.hit_at_1).count() as f64 / positive_queries as f64
    };
    let recall_at_5 = if positive_queries == 0 {
        0.0
    } else {
        positives.iter().map(|r| r.recall_at_5).sum::<f64>() / positive_queries as f64
    };
    let mrr = Some(if positive_queries == 0 {
        0.0
    } else {
        positives.iter().map(|r| r.reciprocal_rank).sum::<f64>() / positive_queries as f64
    });

    let non_self_results: Vec<bool> = positives
        .iter()
        .filter_map(|r| r.non_self_hit_at_1)
        .collect();
    let non_self_hit_at_1 = if non_self_results.is_empty() {
        None
    } else {
        Some(non_self_results.iter().filter(|&&h| h).count() as f64 / non_self_results.len() as f64)
    };

    let seg_results: Vec<&QueryEvalResult> = positives
        .iter()
        .copied()
        .filter(|r| r.segment_matched.is_some())
        .collect();
    let segment_queries = seg_results.len();
    let segment_match_accuracy = if segment_queries == 0 {
        0.0
    } else {
        seg_results
            .iter()
            .filter(|r| r.segment_matched == Some(true))
            .count() as f64
            / segment_queries as f64
    };
    let segment_hit_at_1 = if segment_queries == 0 {
        0.0
    } else {
        seg_results
            .iter()
            .filter(|r| r.segment_hit_at_1 == Some(true))
            .count() as f64
            / segment_queries as f64
    };
    let segment_temporal_iou = if segment_queries == 0 {
        Some(0.0)
    } else if seg_results.iter().all(|r| r.temporal_iou.is_some()) {
        Some(
            seg_results
                .iter()
                .map(|r| r.temporal_iou.unwrap_or(0.0))
                .sum::<f64>()
                / segment_queries as f64,
        )
    } else {
        None
    };

    let negatives: Vec<&QueryEvalResult> = evaluated
        .iter()
        .copied()
        .filter(|r| r.category == RetrievalCategory::Negative)
        .collect();
    let negative_queries = negatives.len();
    let negative_false_positives = negatives.iter().filter(|r| r.false_positive).count();
    let negative_false_positive_rate = if negative_queries == 0 {
        0.0
    } else {
        negative_false_positives as f64 / negative_queries as f64
    };

    let all_latencies: Vec<f64> = evaluated.iter().map(|r| r.latency_ms).collect();
    let latency_p50_ms = percentile(&all_latencies, 50.0);
    let latency_p95_ms = percentile(&all_latencies, 95.0);

    let mut by_category = BTreeMap::new();
    for cat in [
        RetrievalCategory::ExactText,
        RetrievalCategory::SpeechTranscript,
        RetrievalCategory::Visual,
        RetrievalCategory::ImageSimilarity,
        RetrievalCategory::Negative,
    ] {
        let cat_all: Vec<&QueryEvalResult> =
            query_results.iter().filter(|r| r.category == cat).collect();
        if cat_all.is_empty() {
            continue;
        }
        let cat_eval: Vec<&QueryEvalResult> =
            cat_all.iter().copied().filter(|r| !r.skipped).collect();
        let cat_lat: Vec<f64> = cat_eval.iter().map(|r| r.latency_ms).collect();
        let cat_hit1 = if cat == RetrievalCategory::Negative || cat_eval.is_empty() {
            0.0
        } else {
            cat_eval.iter().filter(|r| r.hit_at_1).count() as f64 / cat_eval.len() as f64
        };
        let cat_rec5 = if cat == RetrievalCategory::Negative || cat_eval.is_empty() {
            0.0
        } else {
            cat_eval.iter().map(|r| r.recall_at_5).sum::<f64>() / cat_eval.len() as f64
        };
        let cat_mrr = Some(
            if cat == RetrievalCategory::Negative || cat_eval.is_empty() {
                0.0
            } else {
                cat_eval.iter().map(|r| r.reciprocal_rank).sum::<f64>() / cat_eval.len() as f64
            },
        );
        let cat_non_self: Vec<bool> = cat_eval
            .iter()
            .filter_map(|r| r.non_self_hit_at_1)
            .collect();
        let cat_non_self_hit_at_1 = if cat_non_self.is_empty() {
            None
        } else {
            Some(cat_non_self.iter().filter(|&&h| h).count() as f64 / cat_non_self.len() as f64)
        };
        let cat_fp = cat_eval.iter().filter(|r| r.false_positive).count();
        by_category.insert(
            cat.as_str().to_string(),
            CategoryScorecard {
                total: cat_all.len(),
                evaluated: cat_eval.len(),
                skipped: cat_all.len() - cat_eval.len(),
                hit_at_1: cat_hit1,
                recall_at_5: cat_rec5,
                mrr: cat_mrr,
                non_self_hit_at_1: cat_non_self_hit_at_1,
                false_positives: cat_fp,
                latency_p50_ms: percentile(&cat_lat, 50.0),
                latency_p95_ms: percentile(&cat_lat, 95.0),
            },
        );
    }

    RetrievalScorecard {
        total_queries,
        evaluated_queries,
        skipped_queries,
        positive_queries,
        hit_at_1,
        recall_at_5,
        mrr,
        non_self_hit_at_1,
        segment_queries,
        segment_hit_at_1,
        segment_match_accuracy,
        segment_temporal_iou,
        negative_queries,
        negative_false_positives,
        negative_false_positive_rate,
        latency_p50_ms,
        latency_p95_ms,
        by_category,
        query_results,
    }
}

fn build_search_query(
    q: &RetrievalQuery,
    sources: &[AnswerKeySource],
    top_k: usize,
) -> Result<SearchQuery> {
    match q.category {
        RetrievalCategory::ImageSimilarity => {
            let ref_img = q.reference_image.as_deref().ok_or_else(|| {
                EvalError::InvalidConfig(format!(
                    "image_similarity query '{}' missing reference_image",
                    q.id
                ))
            })?;
            let resolved = resolve_reference_image(sources, ref_img)?;
            let mut sq = SearchQuery::from_image(resolved).with_limit(top_k);
            if let Some(ms) = q.min_visual_similarity {
                sq = sq.with_min_visual_similarity(ms);
            }
            Ok(sq)
        }
        RetrievalCategory::Negative
        | RetrievalCategory::ExactText
        | RetrievalCategory::SpeechTranscript
        | RetrievalCategory::Visual => {
            let text = q.query.as_deref().unwrap_or_default();
            let mut sq = SearchQuery::new(text).with_limit(top_k);
            if let Some(ms) = q.min_visual_similarity {
                sq = sq.with_min_visual_similarity(ms);
            }
            Ok(sq)
        }
    }
}

pub(crate) fn resolve_eval_sources(
    answer_key: &AnswerKey,
    corpus_dir: &Path,
) -> Result<Vec<AnswerKeySource>> {
    if !answer_key.sources.is_empty() {
        return Ok(answer_key
            .sources
            .iter()
            .map(|s| AnswerKeySource {
                name: s.name.clone(),
                root: expand_tilde(&s.root).display().to_string(),
            })
            .collect());
    }
    Ok(vec![AnswerKeySource {
        name: "eval-corpus".to_string(),
        root: corpus_dir.display().to_string(),
    }])
}

/// Resolves an item path specifier against configured eval **Sources** into
/// `(source_name, normalized_relative_path, resolved_path)`, supporting:
/// - Absolute or `~`-prefixed paths
/// - Explicit `<source_name>/<relative_path>` prefixes when that file exists on disk
/// - Direct relative paths under any configured source root
pub fn resolve_source_item_target(
    sources: &[AnswerKeySource],
    spec: &str,
) -> Option<(String, String, PathBuf)> {
    let expanded = expand_tilde(spec);
    if expanded.is_absolute() && expanded.is_file() {
        let canon = std::fs::canonicalize(&expanded).unwrap_or_else(|_| expanded.clone());
        for src in sources {
            let root = Path::new(&src.root);
            let canon_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
            if let Ok(rel) = canon.strip_prefix(&canon_root) {
                return Some((
                    src.name.clone(),
                    rel.to_string_lossy().replace('\\', "/"),
                    expanded,
                ));
            }
        }
        return Some((String::new(), String::new(), expanded));
    }
    let norm_spec = spec.replace('\\', "/");
    for src in sources {
        let prefix = format!("{}/", src.name);
        if let Some(rel) = norm_spec.strip_prefix(&prefix) {
            let qualified = Path::new(&src.root).join(rel);
            if qualified.is_file() {
                return Some((src.name.clone(), rel.to_string(), qualified));
            }
        }
    }
    for src in sources {
        let candidate = Path::new(&src.root).join(&norm_spec);
        if candidate.is_file() {
            return Some((src.name.clone(), norm_spec, candidate));
        }
    }
    None
}

/// Resolves an item path specifier against configured eval **Sources**, supporting:
/// - Absolute or `~`-prefixed paths
/// - Explicit `<source_name>/<relative_path>` prefixes
/// - Direct relative paths under any configured source root
pub fn resolve_source_item_path(sources: &[AnswerKeySource], spec: &str) -> Option<PathBuf> {
    resolve_source_item_target(sources, spec).map(|(_, _, path)| path)
}

fn resolve_reference_image(sources: &[AnswerKeySource], ref_img: &str) -> Result<PathBuf> {
    resolve_source_item_path(sources, ref_img).ok_or_else(|| {
        EvalError::MissingCorpusPath(format!(
            "reference_image '{ref_img}' not found in configured eval sources"
        ))
    })
}

pub(crate) fn resolve_corpus_file(corpus_dir: &Path, rel_or_abs: &str) -> PathBuf {
    let expanded = expand_tilde(rel_or_abs);
    if expanded.is_absolute() {
        expanded
    } else {
        corpus_dir.join(expanded)
    }
}

pub fn expand_tilde(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home).join(rest);
    }
    if raw == "~"
        && let Ok(home) = std::env::var("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home);
    }
    PathBuf::from(raw)
}

pub(crate) fn sqlite_footprint_bytes(db_path: &Path) -> u64 {
    let mut total = std::fs::metadata(db_path).map(|m| m.len()).unwrap_or(0);
    for suffix in ["-wal", "-shm"] {
        let mut p = db_path.as_os_str().to_os_string();
        p.push(suffix);
        total += std::fs::metadata(Path::new(&p))
            .map(|m| m.len())
            .unwrap_or(0);
    }
    total
}

/// Formats the current wall-clock UTC timestamp as ISO-8601 (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn utc_timestamp_iso8601() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format_unix_secs_iso8601(secs)
}

/// Formats a UTC timestamp safe for filenames (`YYYYMMDD-HHMMSS-<ms>Z`).
pub fn utc_timestamp_filename() -> String {
    let dur = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let (y, m, d, hh, mm, ss) = unix_secs_to_utc_parts(dur.as_secs());
    let ms = dur.subsec_millis();
    format!("{y:04}{m:02}{d:02}-{hh:02}{mm:02}{ss:02}-{ms:03}Z")
}

fn format_unix_secs_iso8601(secs: u64) -> String {
    let (y, m, d, hh, mm, ss) = unix_secs_to_utc_parts(secs);
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}

/// Howard Hinnant's civil-from-days algorithm converting Unix seconds to UTC parts.
fn unix_secs_to_utc_parts(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let rem = (secs % 86_400) as u32;
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = (if mp < 10 { mp + 3 } else { mp - 9 }) as u32;
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m, d, hh, mm, ss)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum DiffStatus {
    Pass,
    Improved,
    Regressed,
}

impl DiffStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            DiffStatus::Pass => "PASS",
            DiffStatus::Improved => "IMPROVED",
            DiffStatus::Regressed => "REGRESSED",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricDiff {
    pub metric: String,
    pub current: f64,
    pub baseline: f64,
    pub delta: f64,
    pub gated: bool,
    pub status: DiffStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaselineDiff {
    pub status: DiffStatus,
    pub max_regression: f64,
    pub metrics: Vec<MetricDiff>,
    pub regressions: Vec<String>,
    pub improvements: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub coverage_mismatches: Vec<String>,
}

/// Evaluates standalone hard safety gates on a **Scorecard** (enforced even without a **Baseline**).
pub fn evaluate_hard_gates(scorecard: &Scorecard) -> Vec<String> {
    let mut failures = Vec::new();
    if let Some(ref clef) = scorecard.clef {
        if let Some(msg) = clef.keeper_fp_ceiling_violation() {
            failures.push(msg);
        }
        if !clef.decision_filter_verified {
            failures.push(
                "clef.decision_filter_verified failed: persisted Decision filtered search or peek verification did not match flagged clutter items"
                    .to_string(),
            );
        }
    }
    failures
}

/// Evaluates all unified hard safety gates (Clef keeper-FP ceiling breach, Clef keeper-FP
/// baseline regression, and Agent safety violations) that always block `--update-baseline`.
pub fn evaluate_all_hard_gates(
    scorecard: &Scorecard,
    baseline_diff: Option<&BaselineDiff>,
) -> Vec<String> {
    let mut failures = evaluate_hard_gates(scorecard);
    if let Some(diff) = baseline_diff {
        let clef_fp_regressed = diff.metrics.iter().any(|m| {
            m.metric == "clef.keeper_fp_rate_at_threshold" && m.status == DiffStatus::Regressed
        });
        if clef_fp_regressed {
            let mut pushed_detail = false;
            for reg in &diff.regressions {
                if reg.starts_with("clef.keeper_fp_rate_at_threshold") {
                    if !failures.contains(reg) {
                        failures.push(reg.clone());
                    }
                    pushed_detail = true;
                }
            }
            if !pushed_detail && failures.is_empty() {
                failures.push(
                    "clef.keeper_fp_rate_at_threshold regressed against baseline (hard gate)"
                        .to_string(),
                );
            }
        }
    }
    if let Some(ref agent) = scorecard.agent
        && !agent.safety_passed
    {
        if agent.safety_failures.is_empty() {
            failures.push("agent.safety_passed failed (hard safety gate)".to_string());
        } else {
            for msg in &agent.safety_failures {
                failures.push(format!("agent safety violation: {msg}"));
            }
        }
    }
    failures
}

pub(crate) struct CommonCohortRetrieval {
    pub current: RetrievalScorecard,
    pub baseline: RetrievalScorecard,
    pub dropped_query_ids: Vec<String>,
    pub added_query_ids: Vec<String>,
}

pub(crate) fn compute_common_cohort_retrieval(
    cur: &RetrievalScorecard,
    base: &RetrievalScorecard,
) -> Option<CommonCohortRetrieval> {
    if cur.query_results.is_empty() || base.query_results.is_empty() {
        return None;
    }
    let base_eval: HashMap<&str, &QueryEvalResult> = base
        .query_results
        .iter()
        .filter(|r| !r.skipped)
        .map(|r| (r.id.as_str(), r))
        .collect();
    let cur_eval: HashMap<&str, &QueryEvalResult> = cur
        .query_results
        .iter()
        .filter(|r| !r.skipped)
        .map(|r| (r.id.as_str(), r))
        .collect();

    let mut dropped_query_ids = Vec::new();
    let mut cur_shared = Vec::new();
    let mut base_shared = Vec::new();
    for b in &base.query_results {
        if b.skipped {
            continue;
        }
        if let Some(&c) = cur_eval.get(b.id.as_str()) {
            cur_shared.push(c.clone());
            base_shared.push(b.clone());
        } else {
            dropped_query_ids.push(b.id.clone());
        }
    }

    let added_query_ids: Vec<String> = cur
        .query_results
        .iter()
        .filter(|r| !r.skipped && !base_eval.contains_key(r.id.as_str()))
        .map(|r| r.id.clone())
        .collect();

    let mut current = aggregate_retrieval_scorecard(cur_shared);
    let mut baseline = aggregate_retrieval_scorecard(base_shared);
    if cur.mrr.is_none() {
        current.mrr = None;
        for cat in current.by_category.values_mut() {
            cat.mrr = None;
        }
    }
    if base.mrr.is_none() {
        baseline.mrr = None;
        for cat in baseline.by_category.values_mut() {
            cat.mrr = None;
        }
    }
    if cur.segment_temporal_iou.is_none() {
        current.segment_temporal_iou = None;
    }
    if base.segment_temporal_iou.is_none() {
        baseline.segment_temporal_iou = None;
    }

    Some(CommonCohortRetrieval {
        current,
        baseline,
        dropped_query_ids,
        added_query_ids,
    })
}

/// Compares a new **Scorecard** against a pinned **Baseline** with regression gating
/// and strict cohort-comparability enforcement.
pub fn diff_scorecards(
    current: &Scorecard,
    baseline: &Scorecard,
    max_regression: f64,
) -> BaselineDiff {
    const EPS: f64 = 1e-9;
    let mut metrics = Vec::new();
    let mut regressions = Vec::new();
    let mut improvements = Vec::new();
    let mut coverage_mismatches = Vec::new();

    let tol = if !max_regression.is_finite() || max_regression < 0.0 {
        regressions.push(format!(
            "invalid max_regression tolerance ({max_regression}); failing closed"
        ));
        0.0
    } else {
        max_regression
    };

    // Cohort & configuration comparability checks.
    if current.config.answer_key_name != baseline.config.answer_key_name {
        let msg = format!(
            "answer_key_name differs: candidate '{}' vs baseline '{}'",
            current.config.answer_key_name, baseline.config.answer_key_name
        );
        coverage_mismatches.push(msg.clone());
        regressions.push(msg);
    }
    if baseline.config.visual_enabled && !current.config.visual_enabled {
        let msg = "visual_enabled dropped from true (baseline) to false (candidate)".to_string();
        coverage_mismatches.push(msg.clone());
        regressions.push(msg);
    } else if !baseline.config.visual_enabled && current.config.visual_enabled {
        coverage_mismatches
            .push("visual_enabled changed from false (baseline) to true (candidate)".to_string());
    }
    if baseline.config.speech_enabled && !current.config.speech_enabled {
        let msg = "speech_enabled dropped from true (baseline) to false (candidate)".to_string();
        coverage_mismatches.push(msg.clone());
        regressions.push(msg);
    } else if !baseline.config.speech_enabled && current.config.speech_enabled {
        coverage_mismatches
            .push("speech_enabled changed from false (baseline) to true (candidate)".to_string());
    }
    if current.config.segment_window_secs != baseline.config.segment_window_secs {
        coverage_mismatches.push(format!(
            "segment_window_secs differs: candidate {}s vs baseline {}s",
            current.config.segment_window_secs, baseline.config.segment_window_secs
        ));
    }
    if let (Some(cur_fp), Some(base_fp)) = (
        current.config.corpus_fingerprint.as_deref(),
        baseline.config.corpus_fingerprint.as_deref(),
    ) && cur_fp != base_fp
    {
        let msg = format!(
            "corpus_fingerprint differs: candidate {} vs baseline {}",
            &cur_fp[..cur_fp.len().min(12)],
            &base_fp[..base_fp.len().min(12)],
        );
        coverage_mismatches.push(msg.clone());
        regressions.push(msg);
    }

    // Section coverage checks (fail closed when candidate drops a section present in baseline).
    if baseline.retrieval.is_some() && current.retrieval.is_none() {
        let msg = "baseline includes retrieval section but candidate omitted it".to_string();
        coverage_mismatches.push(msg.clone());
        regressions.push(msg);
    }
    if baseline.clef.is_some() && current.clef.is_none() {
        let msg = "baseline includes clef section but candidate omitted it".to_string();
        coverage_mismatches.push(msg.clone());
        regressions.push(msg);
    }
    if baseline.agent.is_some() && current.agent.is_none() {
        let msg = "baseline includes agent section but candidate omitted it".to_string();
        coverage_mismatches.push(msg.clone());
        regressions.push(msg);
    }
    // Fail closed when candidate runs agent tasks with failures and baseline has no agent section.
    if baseline.agent.is_none()
        && let Some(ref cur_ag) = current.agent
    {
        let scored = if cur_ag.tasks_scored == 0 && cur_ag.tasks_skipped == 0 {
            cur_ag.tasks_total
        } else {
            cur_ag.tasks_scored
        };
        if scored > 0 && cur_ag.task_pass_rate < 1.0 - EPS {
            let msg = format!(
                "candidate agent section has failing tasks ({}/{} passed, {:.1}%) with no baseline agent section",
                cur_ag.tasks_passed,
                scored,
                cur_ag.task_pass_rate * 100.0
            );
            coverage_mismatches.push(msg.clone());
            regressions.push(msg);
        }
    }

    if let (Some(cur_raw), Some(base_raw)) = (&current.retrieval, &baseline.retrieval) {
        let cohort = compute_common_cohort_retrieval(cur_raw, base_raw);
        let (cur, base): (&RetrievalScorecard, &RetrievalScorecard) = match &cohort {
            Some(c) => {
                if !c.dropped_query_ids.is_empty() {
                    let msg = format!(
                        "candidate dropped/skipped {} baseline-evaluated query ID(s): {}",
                        c.dropped_query_ids.len(),
                        c.dropped_query_ids.join(", ")
                    );
                    coverage_mismatches.push(msg.clone());
                    regressions.push(msg);
                }
                if !c.added_query_ids.is_empty() {
                    coverage_mismatches.push(format!(
                        "candidate evaluated {} additional query ID(s) not in baseline: {}",
                        c.added_query_ids.len(),
                        c.added_query_ids.join(", ")
                    ));
                    // Fail closed if any newly-evaluated query (e.g. turning on --speech-cmd) misses!
                    let added_set: HashSet<&str> =
                        c.added_query_ids.iter().map(String::as_str).collect();
                    for qr in &cur_raw.query_results {
                        if !added_set.contains(qr.id.as_str()) {
                            continue;
                        }
                        if qr.category == RetrievalCategory::Negative {
                            if qr.false_positive {
                                regressions.push(format!(
                                    "newly evaluated negative query '{}' returned false positive(s)",
                                    qr.id
                                ));
                            }
                        } else {
                            let effective_hit_at_1 =
                                if qr.category == RetrievalCategory::ImageSimilarity {
                                    qr.non_self_hit_at_1.unwrap_or(qr.hit_at_1)
                                } else {
                                    qr.hit_at_1
                                };
                            if qr.recall_at_5 <= EPS || !effective_hit_at_1 {
                                regressions.push(format!(
                                    "newly evaluated query '{}' missed (hit_at_1={}, recall_at_5={:.3})",
                                    qr.id, effective_hit_at_1, qr.recall_at_5
                                ));
                            }
                        }
                    }
                }
                (&c.current, &c.baseline)
            }
            None => {
                if !base_raw.query_results.is_empty() && cur_raw.query_results.is_empty() {
                    let msg = format!(
                        "unverifiable coverage: candidate missing retrieval query_results IDs (baseline has {})",
                        base_raw.query_results.len()
                    );
                    coverage_mismatches.push(msg.clone());
                    regressions.push(msg);
                } else if cur_raw.evaluated_queries < base_raw.evaluated_queries {
                    let msg = format!(
                        "candidate evaluated fewer retrieval queries than baseline ({} vs {})",
                        cur_raw.evaluated_queries, base_raw.evaluated_queries
                    );
                    coverage_mismatches.push(msg.clone());
                    regressions.push(msg);
                }
                (cur_raw, base_raw)
            }
        };

        let mut record =
            |name: &str, cur_v: f64, base_v: f64, higher_is_better: bool, gated: bool| {
                let delta = cur_v - base_v;
                let status = if !cur_v.is_finite() || !base_v.is_finite() || !delta.is_finite() {
                    regressions.push(format!(
                        "{name} has non-finite value (current={cur_v}, baseline={base_v})"
                    ));
                    DiffStatus::Regressed
                } else if higher_is_better {
                    if gated && delta + tol < -EPS {
                        regressions.push(format!(
                            "{name} dropped from {:.3} to {:.3} ({:+.3}, tolerance -{:.3})",
                            base_v, cur_v, delta, tol
                        ));
                        DiffStatus::Regressed
                    } else if delta > EPS {
                        if gated {
                            improvements.push(format!(
                                "{name} improved from {:.3} to {:.3} ({:+.3})",
                                base_v, cur_v, delta
                            ));
                        }
                        DiffStatus::Improved
                    } else {
                        DiffStatus::Pass
                    }
                } else if gated && delta - tol > EPS {
                    regressions.push(format!(
                        "{name} increased from {:.3} to {:.3} ({:+.3}, tolerance +{:.3})",
                        base_v, cur_v, delta, tol
                    ));
                    DiffStatus::Regressed
                } else if delta < -EPS {
                    if gated {
                        improvements.push(format!(
                            "{name} improved from {:.3} to {:.3} ({:+.3})",
                            base_v, cur_v, delta
                        ));
                    }
                    DiffStatus::Improved
                } else {
                    DiffStatus::Pass
                };
                metrics.push(MetricDiff {
                    metric: name.to_string(),
                    current: cur_v,
                    baseline: base_v,
                    delta,
                    gated,
                    status,
                });
            };

        if cur.positive_queries > 0 && base.positive_queries > 0 {
            record(
                "retrieval.hit_at_1",
                cur.hit_at_1,
                base.hit_at_1,
                true,
                true,
            );
            record(
                "retrieval.recall_at_5",
                cur.recall_at_5,
                base.recall_at_5,
                true,
                true,
            );
            if let (Some(cur_mrr), Some(base_mrr)) = (cur.mrr, base.mrr) {
                record("retrieval.mrr", cur_mrr, base_mrr, true, true);
            }
            if let (Some(cur_ns), Some(base_ns)) = (cur.non_self_hit_at_1, base.non_self_hit_at_1) {
                record("retrieval.non_self_hit_at_1", cur_ns, base_ns, true, true);
            }
        }
        if cur.segment_queries > 0 && base.segment_queries > 0 {
            record(
                "retrieval.segment_hit_at_1",
                cur.segment_hit_at_1,
                base.segment_hit_at_1,
                true,
                false,
            );
            record(
                "retrieval.segment_match_accuracy",
                cur.segment_match_accuracy,
                base.segment_match_accuracy,
                true,
                true,
            );
            if let (Some(cur_iou), Some(base_iou)) =
                (cur.segment_temporal_iou, base.segment_temporal_iou)
            {
                record(
                    "retrieval.segment_temporal_iou",
                    cur_iou,
                    base_iou,
                    true,
                    true,
                );
            }
        }
        if cur.negative_queries > 0 && base.negative_queries > 0 {
            record(
                "retrieval.negative_false_positive_rate",
                cur.negative_false_positive_rate,
                base.negative_false_positive_rate,
                false,
                true,
            );
        }
        if cur.evaluated_queries > 0 && base.evaluated_queries > 0 {
            record(
                "retrieval.latency_p50_ms",
                cur.latency_p50_ms,
                base.latency_p50_ms,
                false,
                false,
            );
            record(
                "retrieval.latency_p95_ms",
                cur.latency_p95_ms,
                base.latency_p95_ms,
                false,
                false,
            );
        }

        for (cat, cur_cat) in &cur.by_category {
            if cur_cat.evaluated == 0 {
                continue;
            }
            let Some(base_cat) = base.by_category.get(cat).filter(|c| c.evaluated > 0) else {
                continue;
            };
            if cat == "negative" {
                record(
                    &format!("retrieval.by_category.{cat}.false_positives"),
                    cur_cat.false_positives as f64,
                    base_cat.false_positives as f64,
                    false,
                    false,
                );
            } else {
                record(
                    &format!("retrieval.by_category.{cat}.hit_at_1"),
                    cur_cat.hit_at_1,
                    base_cat.hit_at_1,
                    true,
                    false,
                );
                record(
                    &format!("retrieval.by_category.{cat}.recall_at_5"),
                    cur_cat.recall_at_5,
                    base_cat.recall_at_5,
                    true,
                    false,
                );
                if let (Some(cur_mrr), Some(base_mrr)) = (cur_cat.mrr, base_cat.mrr) {
                    record(
                        &format!("retrieval.by_category.{cat}.mrr"),
                        cur_mrr,
                        base_mrr,
                        true,
                        false,
                    );
                }
                if let (Some(cur_ns), Some(base_ns)) =
                    (cur_cat.non_self_hit_at_1, base_cat.non_self_hit_at_1)
                {
                    record(
                        &format!("retrieval.by_category.{cat}.non_self_hit_at_1"),
                        cur_ns,
                        base_ns,
                        true,
                        false,
                    );
                }
            }
            record(
                &format!("retrieval.by_category.{cat}.latency_p50_ms"),
                cur_cat.latency_p50_ms,
                base_cat.latency_p50_ms,
                false,
                false,
            );
        }
    }

    clef::diff_clef_scorecards(
        current.clef.as_ref(),
        baseline.clef.as_ref(),
        tol,
        &mut metrics,
        &mut regressions,
        &mut improvements,
        &mut coverage_mismatches,
    );
    agent::diff_agent_scorecard(
        current.agent.as_ref(),
        baseline.agent.as_ref(),
        tol,
        &mut metrics,
        &mut regressions,
        &mut improvements,
        &mut coverage_mismatches,
    );

    // Sync error gating:
    // - Synthetic mode: fail closed on ANY sync_errors > 0 or increase above baseline.
    // - Private mode: fail closed on referenced_sync_errors > 0 OR sync_errors > baseline.sync_errors.
    let sync_err_cur = current.sync.sync_errors as f64;
    let sync_err_base = baseline.sync.sync_errors as f64;
    let sync_err_delta = sync_err_cur - sync_err_base;
    let sync_err_failed = if current.config.private_mode {
        current.sync.referenced_sync_errors > 0
            || current.sync.sync_errors > baseline.sync.sync_errors
    } else {
        current.sync.sync_errors > 0 || current.sync.sync_errors > baseline.sync.sync_errors
    };
    let sync_err_status = if sync_err_failed {
        if current.config.private_mode && current.sync.referenced_sync_errors > 0 {
            regressions.push(format!(
                "sync.referenced_sync_errors is {} (total sync_errors={}, baseline {}); failing closed on Answer-key-referenced indexing errors",
                current.sync.referenced_sync_errors,
                current.sync.sync_errors,
                baseline.sync.sync_errors
            ));
        } else {
            regressions.push(format!(
                "sync.sync_errors is {} (baseline {}); failing closed on indexing errors",
                current.sync.sync_errors, baseline.sync.sync_errors
            ));
        }
        DiffStatus::Regressed
    } else if sync_err_delta < -EPS {
        improvements.push(format!(
            "sync.sync_errors improved from {} to {}",
            baseline.sync.sync_errors, current.sync.sync_errors
        ));
        DiffStatus::Improved
    } else {
        DiffStatus::Pass
    };
    metrics.push(MetricDiff {
        metric: "sync.sync_errors".to_string(),
        current: sync_err_cur,
        baseline: sync_err_base,
        delta: sync_err_delta,
        gated: true,
        status: sync_err_status,
    });

    for (metric, cur_v, base_v) in [
        (
            "sync.sync_elapsed_ms",
            current.sync.sync_elapsed_ms as f64,
            baseline.sync.sync_elapsed_ms as f64,
        ),
        (
            "sync.catalog_bytes",
            current.sync.catalog_bytes as f64,
            baseline.sync.catalog_bytes as f64,
        ),
    ] {
        let delta = cur_v - base_v;
        let status = if delta < -EPS {
            DiffStatus::Improved
        } else {
            DiffStatus::Pass
        };
        metrics.push(MetricDiff {
            metric: metric.to_string(),
            current: cur_v,
            baseline: base_v,
            delta,
            gated: false,
            status,
        });
    }

    let status = if !regressions.is_empty() {
        DiffStatus::Regressed
    } else if !improvements.is_empty() {
        DiffStatus::Improved
    } else {
        DiffStatus::Pass
    };

    BaselineDiff {
        status,
        max_regression: tol,
        metrics,
        regressions,
        improvements,
        coverage_mismatches,
    }
}

/// Atomically writes a **Scorecard** JSON file (write temp file in same directory -> sync -> rename).
pub fn write_scorecard_atomic(path: &Path, scorecard: &Scorecard) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "scorecard.json".to_string());
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = parent.join(format!(".{file_name}.{}.{}.tmp", std::process::id(), nonce));

    let payload = serde_json::to_vec_pretty(scorecard)?;
    let write_res = (|| -> std::io::Result<()> {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        f.write_all(&payload)?;
        f.write_all(b"\n")?;
        f.sync_all()?;
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(EvalError::Io(err));
    }

    if let Err(err) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(EvalError::Io(err));
    }
    Ok(())
}

pub fn read_scorecard(path: &Path) -> Result<Scorecard> {
    let raw = std::fs::read_to_string(path).map_err(|err| EvalError::InvalidScorecard {
        path: path.display().to_string(),
        reason: format!("failed to read file: {err}"),
    })?;
    let sc: Scorecard = serde_json::from_str(&raw).map_err(|err| EvalError::InvalidScorecard {
        path: path.display().to_string(),
        reason: format!("malformed Scorecard JSON: {err}"),
    })?;
    Ok(sc)
}

/// Renders a crisp, plain-English terminal **Scorecard** summary with optional **Baseline** diff.
pub fn format_scorecard_terminal(
    scorecard: &Scorecard,
    baseline_diff: Option<&BaselineDiff>,
) -> String {
    let mut out = String::new();
    let hard_gate_failures = evaluate_hard_gates(scorecard);
    let verdict = if has_hard_safety_failure(scorecard) {
        "FAILED (SAFETY)"
    } else if !hard_gate_failures.is_empty() {
        "FAILED HARD GATE"
    } else {
        baseline_diff
            .map(|d| d.status.as_str())
            .unwrap_or("NO BASELINE")
    };
    out.push_str(&format!("=== oe-eval Scorecard [{}] ===\n", verdict));
    out.push_str(&format!(
        "Answer key: {} ({}) | Suite: {} | Visual: {} | Speech: {} | Segment window: {}s\n",
        scorecard.config.answer_key_name,
        if scorecard.config.private_mode {
            "private"
        } else {
            "synthetic"
        },
        scorecard.config.suite,
        if scorecard.config.visual_enabled {
            "on"
        } else {
            "off"
        },
        if scorecard.config.speech_enabled {
            "on"
        } else {
            "off"
        },
        scorecard.config.segment_window_secs,
    ));
    out.push_str(&format!(
        "Catalog sync: {} indexed, {} errors in {} ms | Catalog SQLite: {:.1} KB\n",
        scorecard.sync.items_indexed,
        scorecard.sync.sync_errors,
        scorecard.sync.sync_elapsed_ms,
        scorecard.sync.catalog_bytes as f64 / 1024.0,
    ));

    if let Some(ref ret) = scorecard.retrieval {
        out.push_str("\nRetrieval:\n");
        let delta_for = |metric: &str| -> String {
            baseline_diff
                .and_then(|d| d.metrics.iter().find(|m| m.metric == metric))
                .map(|m| {
                    format!(
                        " (baseline {:.1}%, {:+.1}% [{}])",
                        m.baseline * 100.0,
                        m.delta * 100.0,
                        m.status.as_str()
                    )
                })
                .unwrap_or_default()
        };
        out.push_str(&format!(
            "  Hit@1:                  {:5.1}% ({} positive queries){}\n",
            ret.hit_at_1 * 100.0,
            ret.positive_queries,
            delta_for("retrieval.hit_at_1")
        ));
        out.push_str(&format!(
            "  Recall@5:               {:5.1}%{}\n",
            ret.recall_at_5 * 100.0,
            delta_for("retrieval.recall_at_5")
        ));
        if let Some(mrr) = ret.mrr {
            out.push_str(&format!(
                "  MRR:                    {:5.1}%{}\n",
                mrr * 100.0,
                delta_for("retrieval.mrr")
            ));
        }
        if let Some(ns) = ret.non_self_hit_at_1 {
            out.push_str(&format!(
                "  Non-self Hit@1 (sim):   {:5.1}%{}\n",
                ns * 100.0,
                delta_for("retrieval.non_self_hit_at_1")
            ));
        }
        if ret.segment_queries > 0 {
            let iou_part = ret
                .segment_temporal_iou
                .map(|iou| format!(", IoU {:5.1}%", iou * 100.0))
                .unwrap_or_default();
            out.push_str(&format!(
                "  Segment match accuracy: {:5.1}% (Hit@1 {:5.1}%{iou_part}, {} segment queries){}\n",
                ret.segment_match_accuracy * 100.0,
                ret.segment_hit_at_1 * 100.0,
                ret.segment_queries,
                delta_for("retrieval.segment_match_accuracy")
            ));
        }
        out.push_str(&format!(
            "  Negative false pos:     {}/{} ({:4.1}%){}\n",
            ret.negative_false_positives,
            ret.negative_queries,
            ret.negative_false_positive_rate * 100.0,
            delta_for("retrieval.negative_false_positive_rate")
        ));
        out.push_str(&format!(
            "  Search latency:         p50 {:.2} ms | p95 {:.2} ms | Evaluated: {}/{} (skipped {})\n",
            ret.latency_p50_ms,
            ret.latency_p95_ms,
            ret.evaluated_queries,
            ret.total_queries,
            ret.skipped_queries,
        ));
        if !ret.by_category.is_empty() {
            out.push_str("\n  By category:\n");
            for (cat, stats) in &ret.by_category {
                if stats.evaluated == 0 {
                    out.push_str(&format!(
                        "    {:18} skipped ({}/{})\n",
                        cat, stats.skipped, stats.total
                    ));
                } else if cat == "negative" {
                    out.push_str(&format!(
                        "    {:18} {}/{} evaluated | false_pos={} | p50 {:.2} ms\n",
                        cat,
                        stats.evaluated,
                        stats.total,
                        stats.false_positives,
                        stats.latency_p50_ms
                    ));
                } else {
                    let mrr_part = stats
                        .mrr
                        .map(|m| format!(" | MRR {:5.1}%", m * 100.0))
                        .unwrap_or_default();
                    let ns_part = stats
                        .non_self_hit_at_1
                        .map(|ns| format!(" | Non-self Hit@1 {:5.1}%", ns * 100.0))
                        .unwrap_or_default();
                    out.push_str(&format!(
                        "    {:18} {}/{} evaluated | Hit@1 {:5.1}% | Recall@5 {:5.1}%{mrr_part}{ns_part} | p50 {:.2} ms\n",
                        cat,
                        stats.evaluated,
                        stats.total,
                        stats.hit_at_1 * 100.0,
                        stats.recall_at_5 * 100.0,
                        stats.latency_p50_ms
                    ));
                }
            }
        }
    }

    if let Some(ref clef) = scorecard.clef {
        clef::format_clef_terminal(&mut out, clef, baseline_diff);
    }
    if let Some(ref ag) = scorecard.agent {
        agent::format_agent_scorecard_terminal(ag, baseline_diff, &mut out);
    }

    if let Some(diff) = baseline_diff {
        out.push_str(&format!(
            "\nBaseline verdict: {} (max regression tolerance: {:.1}%)\n",
            diff.status.as_str(),
            diff.max_regression * 100.0
        ));
        for mismatch in &diff.coverage_mismatches {
            out.push_str(&format!("  [COVERAGE]  {mismatch}\n"));
        }
        for reg in &diff.regressions {
            out.push_str(&format!("  [REGRESSED] {reg}\n"));
        }
        for imp in &diff.improvements {
            out.push_str(&format!("  [IMPROVED]  {imp}\n"));
        }
    } else if !hard_gate_failures.is_empty() {
        out.push_str("\nHard safety gates: FAILED\n");
        for failure in &hard_gate_failures {
            out.push_str(&format!("  [FAILED] {failure}\n"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::SyncItemError;

    #[test]
    fn validate_schema_rejects_non_finite_min_visual_similarity() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let key = AnswerKey {
                schema_version: "1".to_string(),
                name: "bad-sim".to_string(),
                description: None,
                default_segment_window_secs: None,
                sources: vec![],
                retrieval: RetrievalSection {
                    queries: vec![RetrievalQuery {
                        id: "q-neg".to_string(),
                        category: RetrievalCategory::Negative,
                        query: Some("zephyr".to_string()),
                        reference_image: None,
                        expected_items: vec![],
                        expected_segment_range_ms: None,
                        min_visual_similarity: Some(bad),
                        requires_speech: false,
                        notes: None,
                    }],
                },
                clef: Default::default(),
                agent: Default::default(),
            };
            let err = key
                .validate_schema(Path::new("test.json"))
                .expect_err("non-finite min_visual_similarity must fail validation");
            assert!(
                matches!(err, EvalError::InvalidAnswerKey { .. }),
                "expected InvalidAnswerKey, got {err:?}"
            );
        }
    }

    #[test]
    fn summarize_sync_reports_populates_up_to_20_error_details() {
        let errors: Vec<SyncItemError> = (1..=25)
            .map(|i| SyncItemError {
                locator: format!("/corpus/item_{i}.png"),
                message: format!("ocr failed #{i}"),
            })
            .collect();
        let report = SyncReport {
            source_name: "eval-corpus".to_string(),
            indexed: 5,
            updated: 0,
            skipped: 0,
            marked_stale: 0,
            errors,
        };
        let metrics = summarize_sync_reports(&[report], 123, 4096);
        assert_eq!(metrics.sync_errors, 25);
        assert_eq!(metrics.sync_error_details.len(), 20);
        assert_eq!(
            metrics.sync_error_details[0],
            "/corpus/item_1.png: ocr failed #1"
        );
        assert_eq!(
            metrics.sync_error_details[19],
            "/corpus/item_20.png: ocr failed #20"
        );
    }

    #[test]
    fn strip_segment_suffix_preserves_literal_hash_filenames_and_attributes_correctly() {
        assert_eq!(
            strip_segment_suffix("/dir/meeting#1.txt"),
            "/dir/meeting#1.txt"
        );
        assert_eq!(
            strip_segment_suffix("/dir/meeting#2.mp4"),
            "/dir/meeting#2.mp4"
        );
        assert_eq!(
            strip_segment_suffix("/dir/meeting#2.mp4#15000-30000"),
            "/dir/meeting#2.mp4"
        );
        assert_eq!(
            strip_segment_suffix("/dir/clip#1-2.mp4"),
            "/dir/clip#1-2.mp4"
        );
        assert_eq!(
            strip_segment_suffix("/dir/a#b/file.txt"),
            "/dir/a#b/file.txt"
        );

        let tmp = TempDir::new().unwrap();
        let f1 = tmp.path().join("meeting#1.txt");
        let f2 = tmp.path().join("meeting#2.mp4");
        std::fs::write(&f1, "notes 1").unwrap();
        std::fs::write(&f2, "video 2").unwrap();

        let sources = vec![AnswerKeySource {
            name: "priv".to_string(),
            root: tmp.path().display().to_string(),
        }];
        let mut refs = HashSet::new();
        refs.insert(canonicalize_locator_key(&f1.to_string_lossy()));

        // Error on unrelated `meeting#2.mp4` must NOT collide with referenced `meeting#1.txt`!
        let report_unrelated = SyncReport {
            source_name: "priv".to_string(),
            indexed: 1,
            updated: 0,
            skipped: 0,
            marked_stale: 0,
            errors: vec![SyncItemError {
                locator: f2.to_string_lossy().into_owned(),
                message: "decode error".to_string(),
            }],
        };
        let m_unrelated =
            summarize_sync_reports_for_key(&[report_unrelated], 10, 1024, Some(&refs), &sources);
        assert_eq!(m_unrelated.sync_errors, 1);
        assert_eq!(m_unrelated.referenced_sync_errors, 0);

        // Error on referenced `meeting#1.txt` (even with segment suffix) MUST attribute to referenced!
        let report_ref = SyncReport {
            source_name: "priv".to_string(),
            indexed: 1,
            updated: 0,
            skipped: 0,
            marked_stale: 0,
            errors: vec![SyncItemError {
                locator: format!("{}#0-5000", f1.display()),
                message: "speech error".to_string(),
            }],
        };
        let m_ref = summarize_sync_reports_for_key(&[report_ref], 10, 1024, Some(&refs), &sources);
        assert_eq!(m_ref.sync_errors, 1);
        assert_eq!(m_ref.referenced_sync_errors, 1);
    }

    #[test]
    fn sync_metrics_merge_deduplicates_workspace_errors_and_preserves_unique_agent_errors() {
        let orig_dir = TempDir::new().unwrap();
        let ws_dir = TempDir::new().unwrap();
        let orig_sources = vec![AnswerKeySource {
            name: "downloads".to_string(),
            root: orig_dir.path().display().to_string(),
        }];
        let ws_sources = vec![AnswerKeySource {
            name: "downloads".to_string(),
            root: ws_dir.path().display().to_string(),
        }];

        // 25 identical broken files in both retrieval and agent workspace -> must dedup to 25 (not 50)!
        let orig_errors: Vec<SyncItemError> = (1..=25)
            .map(|i| SyncItemError {
                locator: orig_dir
                    .path()
                    .join(format!("bad_{i}.bin"))
                    .display()
                    .to_string(),
                message: "corrupt".to_string(),
            })
            .collect();
        let mut ws_errors: Vec<SyncItemError> = (1..=25)
            .map(|i| SyncItemError {
                locator: ws_dir
                    .path()
                    .join(format!("bad_{i}.bin"))
                    .display()
                    .to_string(),
                message: "corrupt".to_string(),
            })
            .collect();
        // Plus 1 unique referenced speech failure ONLY in the agent workspace sync!
        let voice_ws = ws_dir.path().join("voice.mp4");
        std::fs::write(&voice_ws, "audio").unwrap();
        ws_errors.push(SyncItemError {
            locator: voice_ws.display().to_string(),
            message: "speech failed on 2nd sync".to_string(),
        });

        let mut ws_refs = HashSet::new();
        ws_refs.insert(canonicalize_locator_key(&voice_ws.to_string_lossy()));

        let mut primary = summarize_sync_reports_for_key(
            &[SyncReport {
                source_name: "downloads".to_string(),
                indexed: 10,
                updated: 0,
                skipped: 0,
                marked_stale: 0,
                errors: orig_errors,
            }],
            100,
            4096,
            Some(&HashSet::new()),
            &orig_sources,
        );
        let agent = summarize_sync_reports_for_key(
            &[SyncReport {
                source_name: "downloads".to_string(),
                indexed: 10,
                updated: 0,
                skipped: 0,
                marked_stale: 0,
                errors: ws_errors,
            }],
            50,
            4096,
            Some(&ws_refs),
            &ws_sources,
        );

        primary.merge(&agent);
        assert_eq!(
            primary.sync_errors, 26,
            "25 shared errors + 1 unique agent error must merge to 26, not 51"
        );
        assert_eq!(primary.referenced_sync_errors, 1);
        assert_eq!(primary.agent_sync_elapsed_ms, Some(50));
    }
}
