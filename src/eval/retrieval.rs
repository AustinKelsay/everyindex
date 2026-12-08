//! Sync metrics, retrieval scoring, segment localization metrics, and eval runners.

use super::{
    AgentScorecard, AnswerKey, AnswerKeySource, ClefScorecard, DEFAULT_SEGMENT_PRECISION_THRESHOLD,
    DEFAULT_SEGMENT_WINDOW_SECS, DEFAULT_TOP_K, EvalConfig, EvalError, Result, RetrievalCategory,
    RetrievalQuery, compute_corpus_fingerprint_for_mode, evaluate_clef_on_catalog,
    utc_timestamp_iso8601,
};
use crate::catalog::{Catalog, Match, SearchQuery, SyncReport};
use crate::connector::SourceKind;
use crate::interpreter::{DecisionInterpreter, InterpreterSuite};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Instant;
use tempfile::TempDir;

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

/// Returns true if the **Scorecard** violated any hard safety gate (such as a filesystem
/// mutation or a non-read-only MCP tool call in the **Agent** suite).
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
    // `--semantic`: search with the same embedder that indexed the Catalog.
    if let Some(text) = interpreters.shared_text_embedding() {
        catalog.set_text_interpreter(Some(Box::new(text)));
    }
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
        if q.category == RetrievalCategory::Semantic && interpreters.text_embedding().is_none() {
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
            semantic_enabled: interpreters.text_embedding().is_some(),
            semantic_model: interpreters
                .text_embedding()
                .map(|t| t.version().to_string()),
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
            semantic_enabled: interpreters.text_embedding().is_some(),
            semantic_model: interpreters
                .text_embedding()
                .map(|t| t.version().to_string()),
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
        RetrievalCategory::Semantic,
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
        | RetrievalCategory::Visual
        | RetrievalCategory::Semantic => {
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
