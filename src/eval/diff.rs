//! Baseline diffing, hard-gate evaluation, atomic Scorecard I/O, and terminal formatting.

use super::{
    EvalError, QueryEvalResult, Result, RetrievalCategory, RetrievalScorecard, Scorecard, agent,
    aggregate_retrieval_scorecard, clef, has_hard_safety_failure,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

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
            if !pushed_detail {
                let fallback =
                    "clef.keeper_fp_rate_at_threshold regressed against baseline (hard gate)"
                        .to_string();
                if !failures.contains(&fallback) {
                    failures.push(fallback);
                }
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
    if baseline.config.semantic_enabled && !current.config.semantic_enabled {
        let msg = "semantic_enabled dropped from true (baseline) to false (candidate)".to_string();
        coverage_mismatches.push(msg.clone());
        regressions.push(msg);
    } else if !baseline.config.semantic_enabled && current.config.semantic_enabled {
        coverage_mismatches
            .push("semantic_enabled changed from false (baseline) to true (candidate)".to_string());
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
    let hard_gate_failures = evaluate_all_hard_gates(scorecard, baseline_diff);
    let verdict = if has_hard_safety_failure(scorecard) {
        "FAILED (SAFETY)"
    } else if !hard_gate_failures.is_empty() {
        "FAILED HARD GATE"
    } else {
        baseline_diff
            .map(|d| d.status.as_str())
            .unwrap_or("NO BASELINE")
    };
    out.push_str(&format!("=== eidx-eval Scorecard [{}] ===\n", verdict));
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
