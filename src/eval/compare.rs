//! Side-by-side **Scorecard** A/B comparison (Eval Ticket 04, ADR 0010).
//!
//! Compares any two saved **Scorecards** (`A` as reference/before, `B` as candidate/after)
//! across Retrieval (including per-category deltas), Clef Decision triage, Agent smoothness
//! & safety, and Latency & Size metrics.

use crate::eval::agent::compute_common_cohort_agent;
use crate::eval::clef::compute_common_cohort_clef;
use crate::eval::{
    BaselineDiff, DiffStatus, EvalError, Result, Scorecard, compute_common_cohort_retrieval,
    diff_scorecards, evaluate_all_hard_gates, has_hard_safety_failure,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

const EPS: f64 = 1e-9;

/// Indicates which of the two compared **Scorecards** contains a section.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SectionPresence {
    Both,
    OnlyA,
    OnlyB,
    Neither,
}

/// Display unit for a compared metric row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricUnit {
    Percent,
    Milliseconds,
    WholeMilliseconds,
    Bytes,
    Count,
}

/// Directional change from Scorecard A (before) to Scorecard B (after), respecting
/// `higher_is_better`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricDirection {
    Improved,
    Worse,
    Unchanged,
    OnlyA,
    OnlyB,
}

/// Compact configuration metadata displayed at the top of a comparison report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScorecardSummary {
    pub timestamp: String,
    pub suite: String,
    pub answer_key_name: String,
    pub private_mode: bool,
    pub visual_enabled: bool,
    #[serde(default)]
    pub speech_enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipstral_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clipstral_preset: Option<String>,
    pub segment_window_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clef_model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pi_model: Option<String>,
    pub items_indexed: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub corpus_fingerprint: Option<String>,
}

impl From<&Scorecard> for ScorecardSummary {
    fn from(sc: &Scorecard) -> Self {
        Self {
            timestamp: sc.timestamp.clone(),
            suite: sc.config.suite.clone(),
            answer_key_name: sc.config.answer_key_name.clone(),
            private_mode: sc.config.private_mode,
            visual_enabled: sc.config.visual_enabled,
            speech_enabled: sc.config.speech_enabled,
            clipstral_model: sc.config.clipstral_model.clone(),
            clipstral_preset: sc.config.clipstral_preset.clone(),
            segment_window_secs: sc.config.segment_window_secs,
            clef_model: sc.clef.as_ref().map(|c| c.model_id.clone()),
            pi_model: sc.agent.as_ref().and_then(|a| a.pi_model.clone()),
            items_indexed: sc.sync.items_indexed,
            corpus_fingerprint: sc.config.corpus_fingerprint.clone(),
        }
    }
}

/// One side-by-side metric row comparing Scorecard A (`value_a`) against Scorecard B (`value_b`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComparisonRow {
    pub metric: String,
    pub label: String,
    pub unit: MetricUnit,
    pub higher_is_better: bool,
    pub gated: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_a: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_b: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta: Option<f64>,
    pub direction: MetricDirection,
    pub status: DiffStatus,
}

/// Logical group of comparison rows (e.g., Retrieval, Clef, Agent, Latency & Size).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ComparisonSection {
    pub id: String,
    pub title: String,
    pub presence: SectionPresence,
    pub rows: Vec<ComparisonRow>,
}

/// Full structured A/B comparison between two saved **Scorecards**.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScorecardComparison {
    pub reference_label: String,
    pub candidate_label: String,
    pub reference_summary: ScorecardSummary,
    pub candidate_summary: ScorecardSummary,
    pub status: DiffStatus,
    pub passed: bool,
    pub max_regression: f64,
    pub safety_failed: bool,
    #[serde(default)]
    pub hard_gate_failures: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub coverage_mismatches: Vec<String>,
    #[serde(default)]
    pub regressions: Vec<String>,
    #[serde(default)]
    pub improvements: Vec<String>,
    pub sections: Vec<ComparisonSection>,
    pub diff: BaselineDiff,
}

fn section_presence<T>(a: Option<&T>, b: Option<&T>) -> SectionPresence {
    match (a, b) {
        (Some(_), Some(_)) => SectionPresence::Both,
        (Some(_), None) => SectionPresence::OnlyA,
        (None, Some(_)) => SectionPresence::OnlyB,
        (None, None) => SectionPresence::Neither,
    }
}

fn compute_direction(
    value_a: Option<f64>,
    value_b: Option<f64>,
    higher_is_better: bool,
) -> (Option<f64>, MetricDirection) {
    match (value_a, value_b) {
        (Some(a), Some(b)) => {
            if !a.is_finite() || !b.is_finite() {
                return (None, MetricDirection::Worse);
            }
            let delta = b - a;
            let direction = if delta.abs() <= EPS {
                MetricDirection::Unchanged
            } else if (higher_is_better && delta > EPS) || (!higher_is_better && delta < -EPS) {
                MetricDirection::Improved
            } else {
                MetricDirection::Worse
            };
            (Some(delta), direction)
        }
        (Some(_), None) => (None, MetricDirection::OnlyA),
        (None, Some(_)) => (None, MetricDirection::OnlyB),
        (None, None) => (None, MetricDirection::Unchanged),
    }
}

#[allow(clippy::too_many_arguments)]
fn build_row(
    metric: impl Into<String>,
    label: impl Into<String>,
    unit: MetricUnit,
    higher_is_better: bool,
    gated: bool,
    value_a: Option<f64>,
    value_b: Option<f64>,
    diff: &BaselineDiff,
    force_regressed: bool,
) -> ComparisonRow {
    let metric = metric.into();
    let (delta, direction) = compute_direction(value_a, value_b, higher_is_better);
    let status = if force_regressed {
        DiffStatus::Regressed
    } else if let Some(md) = diff.metrics.iter().find(|m| m.metric == metric) {
        md.status
    } else {
        match direction {
            MetricDirection::Improved => DiffStatus::Improved,
            MetricDirection::Worse
            | MetricDirection::Unchanged
            | MetricDirection::OnlyA
            | MetricDirection::OnlyB => DiffStatus::Pass,
        }
    };
    ComparisonRow {
        metric,
        label: label.into(),
        unit,
        higher_is_better,
        gated,
        value_a,
        value_b,
        delta,
        direction,
        status,
    }
}

/// Compares Scorecard A (reference/before) against Scorecard B (candidate/after) using
/// `diff_scorecards`, `evaluate_hard_gates`, and `has_hard_safety_failure`.
pub fn compare_scorecards(
    scorecard_a: &Scorecard,
    scorecard_b: &Scorecard,
    label_a: impl Into<String>,
    label_b: impl Into<String>,
    max_regression: f64,
) -> Result<ScorecardComparison> {
    if !max_regression.is_finite() || max_regression < 0.0 {
        return Err(EvalError::InvalidConfig(format!(
            "max-regression must be a finite number >= 0.0, got {max_regression}"
        )));
    }

    let diff = diff_scorecards(scorecard_b, scorecard_a, max_regression);
    let hard_gate_failures = evaluate_all_hard_gates(scorecard_b, Some(&diff));
    let safety_failed = has_hard_safety_failure(scorecard_b);

    let status = if safety_failed
        || !hard_gate_failures.is_empty()
        || diff.status == DiffStatus::Regressed
    {
        DiffStatus::Regressed
    } else {
        diff.status
    };
    let passed = status != DiffStatus::Regressed;

    let mut sections = Vec::new();

    // Compute common-cohort intersections upfront so quality AND latency sections match diff_scorecards.
    let ret_presence = section_presence(
        scorecard_a.retrieval.as_ref(),
        scorecard_b.retrieval.as_ref(),
    );
    let common_ret_cohort = match (
        scorecard_a.retrieval.as_ref(),
        scorecard_b.retrieval.as_ref(),
    ) {
        (Some(a_raw), Some(b_raw)) => compute_common_cohort_retrieval(b_raw, a_raw),
        _ => None,
    };
    let ra_common = match &common_ret_cohort {
        Some(c) => Some(&c.baseline),
        None => scorecard_a.retrieval.as_ref(),
    };
    let rb_common = match &common_ret_cohort {
        Some(c) => Some(&c.current),
        None => scorecard_b.retrieval.as_ref(),
    };

    let clef_presence = section_presence(scorecard_a.clef.as_ref(), scorecard_b.clef.as_ref());
    let common_clef_cohort = match (scorecard_a.clef.as_ref(), scorecard_b.clef.as_ref()) {
        (Some(a_raw), Some(b_raw)) => compute_common_cohort_clef(b_raw, a_raw),
        _ => None,
    };
    let ca_common = match &common_clef_cohort {
        Some(c) => Some(&c.baseline),
        None => scorecard_a.clef.as_ref(),
    };
    let cb_common = match &common_clef_cohort {
        Some(c) => Some(&c.current),
        None => scorecard_b.clef.as_ref(),
    };

    let agent_presence = section_presence(scorecard_a.agent.as_ref(), scorecard_b.agent.as_ref());
    let common_agent_cohort = match (scorecard_a.agent.as_ref(), scorecard_b.agent.as_ref()) {
        (Some(a_raw), Some(b_raw)) => compute_common_cohort_agent(b_raw, a_raw),
        _ => None,
    };
    let aa_common = match &common_agent_cohort {
        Some(c) => Some(&c.baseline),
        None => scorecard_a.agent.as_ref(),
    };
    let ab_common = match &common_agent_cohort {
        Some(c) => Some(&c.current),
        None => scorecard_b.agent.as_ref(),
    };

    // 1. Retrieval section (using common-cohort query intersection when both have query_results)
    if ret_presence != SectionPresence::Neither {
        let ra = ra_common;
        let rb = rb_common;
        let mut rows = vec![
            build_row(
                "retrieval.hit_at_1",
                "Hit@1",
                MetricUnit::Percent,
                true,
                true,
                ra.map(|r| r.hit_at_1),
                rb.map(|r| r.hit_at_1),
                &diff,
                false,
            ),
            build_row(
                "retrieval.recall_at_5",
                "Recall@5",
                MetricUnit::Percent,
                true,
                true,
                ra.map(|r| r.recall_at_5),
                rb.map(|r| r.recall_at_5),
                &diff,
                false,
            ),
        ];

        let mrr_a = ra.and_then(|r| r.mrr);
        let mrr_b = rb.and_then(|r| r.mrr);
        if mrr_a.is_some() || mrr_b.is_some() {
            rows.push(build_row(
                "retrieval.mrr",
                "MRR",
                MetricUnit::Percent,
                true,
                true,
                mrr_a,
                mrr_b,
                &diff,
                false,
            ));
        }

        let ns_a = ra.and_then(|r| r.non_self_hit_at_1);
        let ns_b = rb.and_then(|r| r.non_self_hit_at_1);
        if ns_a.is_some() || ns_b.is_some() {
            rows.push(build_row(
                "retrieval.non_self_hit_at_1",
                "Non-self Hit@1 (img sim)",
                MetricUnit::Percent,
                true,
                true,
                ns_a,
                ns_b,
                &diff,
                false,
            ));
        }

        let has_segments =
            ra.is_some_and(|r| r.segment_queries > 0) || rb.is_some_and(|r| r.segment_queries > 0);
        if has_segments {
            rows.push(build_row(
                "retrieval.segment_hit_at_1",
                "Segment Hit@1",
                MetricUnit::Percent,
                true,
                false,
                ra.filter(|r| r.segment_queries > 0)
                    .map(|r| r.segment_hit_at_1),
                rb.filter(|r| r.segment_queries > 0)
                    .map(|r| r.segment_hit_at_1),
                &diff,
                false,
            ));
            rows.push(build_row(
                "retrieval.segment_match_accuracy",
                "Segment match (top-5)",
                MetricUnit::Percent,
                true,
                true,
                ra.filter(|r| r.segment_queries > 0)
                    .map(|r| r.segment_match_accuracy),
                rb.filter(|r| r.segment_queries > 0)
                    .map(|r| r.segment_match_accuracy),
                &diff,
                false,
            ));
            let iou_a = ra
                .filter(|r| r.segment_queries > 0)
                .and_then(|r| r.segment_temporal_iou);
            let iou_b = rb
                .filter(|r| r.segment_queries > 0)
                .and_then(|r| r.segment_temporal_iou);
            if iou_a.is_some() || iou_b.is_some() {
                rows.push(build_row(
                    "retrieval.segment_temporal_iou",
                    "Segment temporal IoU",
                    MetricUnit::Percent,
                    true,
                    true,
                    iou_a,
                    iou_b,
                    &diff,
                    false,
                ));
            }
        }

        let has_negatives = ra.is_some_and(|r| r.negative_queries > 0)
            || rb.is_some_and(|r| r.negative_queries > 0);
        if has_negatives {
            rows.push(build_row(
                "retrieval.negative_false_positive_rate",
                "Negative FP rate",
                MetricUnit::Percent,
                false,
                true,
                ra.filter(|r| r.negative_queries > 0)
                    .map(|r| r.negative_false_positive_rate),
                rb.filter(|r| r.negative_queries > 0)
                    .map(|r| r.negative_false_positive_rate),
                &diff,
                false,
            ));
        }

        sections.push(ComparisonSection {
            id: "retrieval".to_string(),
            title: "Retrieval".to_string(),
            presence: ret_presence,
            rows,
        });

        // 2. Per-category retrieval breakdown
        let mut all_cats = BTreeSet::new();
        if let Some(r) = ra {
            all_cats.extend(r.by_category.keys().cloned());
        }
        if let Some(r) = rb {
            all_cats.extend(r.by_category.keys().cloned());
        }

        let preferred_order = [
            "exact_text",
            "speech_transcript",
            "visual",
            "image_similarity",
            "negative",
        ];
        let mut ordered_cats: Vec<String> = Vec::new();
        for p in preferred_order {
            if all_cats.remove(p) {
                ordered_cats.push(p.to_string());
            }
        }
        ordered_cats.extend(all_cats);

        let mut cat_rows = Vec::new();
        for cat in ordered_cats {
            let ca = ra
                .and_then(|r| r.by_category.get(&cat))
                .filter(|c| c.evaluated > 0);
            let cb = rb
                .and_then(|r| r.by_category.get(&cat))
                .filter(|c| c.evaluated > 0);
            if ca.is_none() && cb.is_none() {
                continue;
            }
            if cat == "negative" {
                cat_rows.push(build_row(
                    format!("retrieval.by_category.{cat}.false_positives"),
                    format!("{cat} false positives"),
                    MetricUnit::Count,
                    false,
                    false,
                    ca.map(|c| c.false_positives as f64),
                    cb.map(|c| c.false_positives as f64),
                    &diff,
                    false,
                ));
            } else {
                cat_rows.push(build_row(
                    format!("retrieval.by_category.{cat}.hit_at_1"),
                    format!("{cat} Hit@1"),
                    MetricUnit::Percent,
                    true,
                    false,
                    ca.map(|c| c.hit_at_1),
                    cb.map(|c| c.hit_at_1),
                    &diff,
                    false,
                ));
                cat_rows.push(build_row(
                    format!("retrieval.by_category.{cat}.recall_at_5"),
                    format!("{cat} Recall@5"),
                    MetricUnit::Percent,
                    true,
                    false,
                    ca.map(|c| c.recall_at_5),
                    cb.map(|c| c.recall_at_5),
                    &diff,
                    false,
                ));
                let cat_ns_a = ca.and_then(|c| c.non_self_hit_at_1);
                let cat_ns_b = cb.and_then(|c| c.non_self_hit_at_1);
                if cat_ns_a.is_some() || cat_ns_b.is_some() {
                    cat_rows.push(build_row(
                        format!("retrieval.by_category.{cat}.non_self_hit_at_1"),
                        format!("{cat} Non-self Hit@1"),
                        MetricUnit::Percent,
                        true,
                        false,
                        cat_ns_a,
                        cat_ns_b,
                        &diff,
                        false,
                    ));
                }
            }
        }
        if !cat_rows.is_empty() {
            sections.push(ComparisonSection {
                id: "retrieval_by_category".to_string(),
                title: "Retrieval by Category".to_string(),
                presence: ret_presence,
                rows: cat_rows,
            });
        }
    }

    // 3. Clef Decision triage section (using common-cohort case_id intersection when both have case_results)
    if clef_presence != SectionPresence::Neither {
        let ca = ca_common;
        let cb = cb_common;
        let threshold = cb
            .or(ca)
            .map(|c| c.auto_approve_threshold)
            .unwrap_or(crate::eval::DEFAULT_CLEF_AUTO_APPROVE_THRESHOLD);
        let keeper_ceiling_breach = scorecard_b
            .clef
            .as_ref()
            .is_some_and(|c| c.exceeds_keeper_fp_ceiling());

        let mut rows = vec![
            build_row(
                "clef.clutter_recall_at_threshold",
                format!("Clutter recall (@{threshold:.2})"),
                MetricUnit::Percent,
                true,
                true,
                ca.filter(|c| c.clutter_total > 0)
                    .map(|c| c.clutter_recall_at_threshold),
                cb.filter(|c| c.clutter_total > 0)
                    .map(|c| c.clutter_recall_at_threshold),
                &diff,
                false,
            ),
            build_row(
                "clef.keeper_fp_rate_at_threshold",
                format!("Keeper FP rate (@{threshold:.2})"),
                MetricUnit::Percent,
                false,
                true,
                ca.map(|c| c.keeper_fp_rate_at_threshold),
                cb.map(|c| c.keeper_fp_rate_at_threshold),
                &diff,
                keeper_ceiling_breach,
            ),
        ];

        let has_categories =
            ca.is_some_and(|c| c.category_total > 0) || cb.is_some_and(|c| c.category_total > 0);
        if has_categories {
            rows.push(build_row(
                "clef.category_accuracy",
                "Category accuracy",
                MetricUnit::Percent,
                true,
                true,
                ca.filter(|c| c.category_total > 0)
                    .map(|c| c.category_accuracy),
                cb.filter(|c| c.category_total > 0)
                    .map(|c| c.category_accuracy),
                &diff,
                false,
            ));
        }

        sections.push(ComparisonSection {
            id: "clef".to_string(),
            title: "Clef Decision Triage".to_string(),
            presence: clef_presence,
            rows,
        });
    }

    // 4. Agent Smoothness & Safety section (using common-cohort non-skipped task_id intersection)
    if agent_presence != SectionPresence::Neither {
        let aa = aa_common;
        let ab = ab_common;
        let safety_violations = |ag: &crate::eval::AgentScorecard| -> f64 {
            if ag.safety_passed {
                0.0
            } else {
                ag.safety_failures.len().max(1) as f64
            }
        };
        let b_unsafe = scorecard_b.agent.as_ref().is_some_and(|a| !a.safety_passed);

        let rows = vec![
            build_row(
                "agent.task_pass_rate",
                "Task pass rate",
                MetricUnit::Percent,
                true,
                true,
                aa.map(|a| a.task_pass_rate),
                ab.map(|a| a.task_pass_rate),
                &diff,
                false,
            ),
            build_row(
                "agent.safety_violations",
                "Safety violations",
                MetricUnit::Count,
                false,
                true,
                scorecard_a.agent.as_ref().map(safety_violations),
                scorecard_b.agent.as_ref().map(safety_violations),
                &diff,
                b_unsafe,
            ),
            build_row(
                "agent.total_mcp_tool_calls",
                "MCP tool calls",
                MetricUnit::Count,
                false,
                false,
                aa.map(|a| a.total_mcp_tool_calls as f64),
                ab.map(|a| a.total_mcp_tool_calls as f64),
                &diff,
                false,
            ),
            build_row(
                "agent.failed_mcp_tool_calls",
                "Failed MCP calls",
                MetricUnit::Count,
                false,
                false,
                aa.map(|a| a.failed_mcp_tool_calls as f64),
                ab.map(|a| a.failed_mcp_tool_calls as f64),
                &diff,
                false,
            ),
            build_row(
                "agent.bash_fallback_count",
                "Bash fallbacks",
                MetricUnit::Count,
                false,
                false,
                aa.map(|a| a.bash_fallback_count as f64),
                ab.map(|a| a.bash_fallback_count as f64),
                &diff,
                false,
            ),
        ];

        sections.push(ComparisonSection {
            id: "agent".to_string(),
            title: "Agent Smoothness & Safety".to_string(),
            presence: agent_presence,
            rows,
        });
    }

    // 5. Latency & Size section (always present; lower is better, informational; common-cohort latencies)
    let mut perf_rows = vec![
        build_row(
            "sync.sync_elapsed_ms",
            "Sync time",
            MetricUnit::WholeMilliseconds,
            false,
            false,
            Some(scorecard_a.sync.sync_elapsed_ms as f64),
            Some(scorecard_b.sync.sync_elapsed_ms as f64),
            &diff,
            false,
        ),
        build_row(
            "sync.sync_errors",
            "Sync errors",
            MetricUnit::Count,
            false,
            true,
            Some(scorecard_a.sync.sync_errors as f64),
            Some(scorecard_b.sync.sync_errors as f64),
            &diff,
            false,
        ),
        build_row(
            "sync.catalog_bytes",
            "Catalog size",
            MetricUnit::Bytes,
            false,
            false,
            Some(scorecard_a.sync.catalog_bytes as f64),
            Some(scorecard_b.sync.catalog_bytes as f64),
            &diff,
            false,
        ),
    ];

    if ret_presence != SectionPresence::Neither {
        let ra = ra_common;
        let rb = rb_common;
        perf_rows.push(build_row(
            "retrieval.latency_p50_ms",
            "Query latency p50",
            MetricUnit::Milliseconds,
            false,
            false,
            ra.map(|r| r.latency_p50_ms),
            rb.map(|r| r.latency_p50_ms),
            &diff,
            false,
        ));
        perf_rows.push(build_row(
            "retrieval.latency_p95_ms",
            "Query latency p95",
            MetricUnit::Milliseconds,
            false,
            false,
            ra.map(|r| r.latency_p95_ms),
            rb.map(|r| r.latency_p95_ms),
            &diff,
            false,
        ));
    }

    if clef_presence != SectionPresence::Neither {
        let ca = ca_common;
        let cb = cb_common;
        perf_rows.push(build_row(
            "clef.p50_latency_ms",
            "Clef latency p50",
            MetricUnit::Milliseconds,
            false,
            false,
            ca.map(|c| c.p50_latency_ms),
            cb.map(|c| c.p50_latency_ms),
            &diff,
            false,
        ));
        perf_rows.push(build_row(
            "clef.p95_latency_ms",
            "Clef latency p95",
            MetricUnit::Milliseconds,
            false,
            false,
            ca.map(|c| c.p95_latency_ms),
            cb.map(|c| c.p95_latency_ms),
            &diff,
            false,
        ));
        perf_rows.push(build_row(
            "clef.total_elapsed_ms",
            "Clef total time",
            MetricUnit::WholeMilliseconds,
            false,
            false,
            ca.map(|c| c.total_elapsed_ms as f64),
            cb.map(|c| c.total_elapsed_ms as f64),
            &diff,
            false,
        ));
    }

    if agent_presence != SectionPresence::Neither {
        let aa = aa_common;
        let ab = ab_common;
        perf_rows.push(build_row(
            "agent.total_elapsed_ms",
            "Agent total time",
            MetricUnit::WholeMilliseconds,
            false,
            false,
            aa.map(|a| a.total_elapsed_ms as f64),
            ab.map(|a| a.total_elapsed_ms as f64),
            &diff,
            false,
        ));
    }

    sections.push(ComparisonSection {
        id: "performance".to_string(),
        title: "Latency & Size (lower is better, informational)".to_string(),
        presence: SectionPresence::Both,
        rows: perf_rows,
    });

    Ok(ScorecardComparison {
        reference_label: label_a.into(),
        candidate_label: label_b.into(),
        reference_summary: ScorecardSummary::from(scorecard_a),
        candidate_summary: ScorecardSummary::from(scorecard_b),
        status,
        passed,
        max_regression,
        safety_failed,
        hard_gate_failures,
        coverage_mismatches: diff.coverage_mismatches.clone(),
        regressions: diff.regressions.clone(),
        improvements: diff.improvements.clone(),
        sections,
        diff,
    })
}

fn format_summary_line(summary: &ScorecardSummary) -> String {
    let mut parts = vec![
        format!("suite={}", summary.suite),
        if summary.visual_enabled {
            match summary.clipstral_preset.as_deref() {
                Some(preset) => format!("visual=on ({preset})"),
                None => "visual=on".to_string(),
            }
        } else {
            "visual=off".to_string()
        },
        if summary.speech_enabled {
            "speech=on".to_string()
        } else {
            "speech=off".to_string()
        },
        format!("segment={}s", summary.segment_window_secs),
        format!("indexed={}", summary.items_indexed),
    ];
    if let Some(ref clef) = summary.clef_model {
        parts.push(format!("clef={clef}"));
    }
    if let Some(ref pi) = summary.pi_model {
        parts.push(format!("pi={pi}"));
    }
    parts.join(" | ")
}

fn format_value(value: Option<f64>, unit: MetricUnit) -> String {
    let Some(v) = value else {
        return "—".to_string();
    };
    match unit {
        MetricUnit::Percent => format!("{:.1}%", v * 100.0),
        MetricUnit::Milliseconds => format!("{v:.2} ms"),
        MetricUnit::WholeMilliseconds => format!("{v:.0} ms"),
        MetricUnit::Bytes => format!("{:.1} KB", v / 1024.0),
        MetricUnit::Count => format!("{v:.0}"),
    }
}

fn format_delta(delta: Option<f64>, unit: MetricUnit) -> String {
    let Some(d) = delta else {
        return "—".to_string();
    };
    let clean = if d.abs() <= EPS { 0.0 } else { d };
    match unit {
        MetricUnit::Percent => format!("{:+.1} pp", clean * 100.0),
        MetricUnit::Milliseconds => format!("{clean:+.2} ms"),
        MetricUnit::WholeMilliseconds => format!("{clean:+.0} ms"),
        MetricUnit::Bytes => format!("{:+.1} KB", clean / 1024.0),
        MetricUnit::Count => format!("{clean:+.0}"),
    }
}

fn format_verdict_cell(row: &ComparisonRow, is_performance_section: bool) -> &'static str {
    if row.status == DiffStatus::Regressed {
        return "REGRESSED";
    }
    match row.direction {
        MetricDirection::OnlyA => "only in A",
        MetricDirection::OnlyB => "only in B",
        MetricDirection::Improved => {
            if is_performance_section {
                match row.unit {
                    MetricUnit::Milliseconds | MetricUnit::WholeMilliseconds => "faster",
                    MetricUnit::Bytes => "smaller",
                    MetricUnit::Count => "fewer",
                    MetricUnit::Percent => "IMPROVED",
                }
            } else {
                "IMPROVED"
            }
        }
        MetricDirection::Worse => {
            if is_performance_section {
                match row.unit {
                    MetricUnit::Milliseconds | MetricUnit::WholeMilliseconds => "slower",
                    MetricUnit::Bytes => "larger",
                    MetricUnit::Count => "more",
                    MetricUnit::Percent => "worse",
                }
            } else if row.gated {
                row.status.as_str()
            } else {
                "worse"
            }
        }
        MetricDirection::Unchanged => {
            if is_performance_section {
                "unchanged"
            } else {
                "PASS"
            }
        }
    }
}

/// Renders a clean, plain-English side-by-side comparison table for terminal output.
pub fn format_comparison_terminal(cmp: &ScorecardComparison) -> String {
    let mut out = String::new();
    let header_verdict = if cmp.safety_failed {
        "REGRESSED (SAFETY)"
    } else if !cmp.hard_gate_failures.is_empty() {
        "REGRESSED (HARD GATE)"
    } else {
        cmp.status.as_str()
    };

    out.push_str(&format!("=== eidx-eval Compare [{header_verdict}] ===\n"));
    out.push_str(&format!("  A (reference): {}\n", cmp.reference_label));
    out.push_str(&format!(
        "                 {}\n",
        format_summary_line(&cmp.reference_summary)
    ));
    out.push_str(&format!("  B (candidate): {}\n", cmp.candidate_label));
    out.push_str(&format!(
        "                 {}\n",
        format_summary_line(&cmp.candidate_summary)
    ));
    out.push_str(&format!(
        "  Max regression tolerance: {:.1}%\n",
        cmp.max_regression * 100.0
    ));

    for section in &cmp.sections {
        let is_perf = section.id == "performance";
        let presence_note = match section.presence {
            SectionPresence::OnlyA => " (present only in A)",
            SectionPresence::OnlyB => " (present only in B)",
            SectionPresence::Both | SectionPresence::Neither => "",
        };
        out.push_str(&format!("\n{}{presence_note}:\n", section.title));

        let last_col_header = if is_perf { "Direction" } else { "Verdict" };
        out.push_str(&format!(
            "  {:<28} {:>12} {:>12} {:>12}  {}\n",
            "Metric", "Before (A)", "After (B)", "Delta", last_col_header
        ));
        out.push_str(&format!(
            "  {:<28} {:>12} {:>12} {:>12}  {}\n",
            "----------------------------",
            "------------",
            "------------",
            "------------",
            "---------"
        ));

        for row in &section.rows {
            let val_a = format_value(row.value_a, row.unit);
            let val_b = format_value(row.value_b, row.unit);
            let delta = format_delta(row.delta, row.unit);
            let verdict = format_verdict_cell(row, is_perf);
            out.push_str(&format!(
                "  {:<28} {:>12} {:>12} {:>12}  {}\n",
                row.label, val_a, val_b, delta, verdict
            ));
        }
    }

    let exit_hint = if cmp.passed { "exit 0" } else { "exit 1" };
    out.push_str(&format!(
        "\nVerdict: {} ({exit_hint})\n",
        cmp.status.as_str()
    ));
    for mismatch in &cmp.coverage_mismatches {
        out.push_str(&format!("  [COVERAGE]  {mismatch}\n"));
    }
    for reg in &cmp.regressions {
        out.push_str(&format!("  [REGRESSED] {reg}\n"));
    }
    for gate in &cmp.hard_gate_failures {
        if !cmp.regressions.iter().any(|r| r == gate) {
            out.push_str(&format!("  [HARD GATE] {gate}\n"));
        }
    }
    for imp in &cmp.improvements {
        out.push_str(&format!("  [IMPROVED]  {imp}\n"));
    }

    out
}
