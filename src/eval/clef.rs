//! Clef Decision calibration & keeper-safety evaluation suite (ADR 0010).
//!
//! Grades non-generative **Decision** calibration (`noul` clutter vs. keeper triage and
//! `choice` category classification) through `Catalog::evaluate_item_decisions`, tracking
//! clutter recall and keeper false-positive rate at the configured confidence threshold
//! (`>= 0.85` by default).

use crate::catalog::{Catalog, DecisionFilter, PeekRequest, PeekView, SearchQuery};
use crate::eval::{
    AnswerKey, AnswerKeySource, BaselineDiff, DEFAULT_SEGMENT_WINDOW_SECS, DiffStatus, EvalConfig,
    EvalError, MetricDiff, Result, Scorecard, compute_corpus_fingerprint_for_mode,
    open_and_sync_temp_catalog, percentile, resolve_source_item_path, utc_timestamp_iso8601,
};
use crate::interpreter::{
    DecisionInterpreter, DecisionQuestion, DecisionQuestionKind, InterpreterSuite,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::time::Instant;

pub const DEFAULT_CLEF_CONFIDENCE_THRESHOLD: f64 = 0.85;
pub const DEFAULT_MAX_KEEPER_FP_RATE: f64 = 0.0;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClefCase {
    pub id: String,
    pub item: String,
    pub expected_clutter: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ClefSection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clutter_question: Option<DecisionQuestion>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category_question: Option<DecisionQuestion>,
    #[serde(
        default,
        alias = "auto_approve_threshold",
        skip_serializing_if = "Option::is_none"
    )]
    pub confidence_threshold: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_keeper_fp_rate: Option<f64>,
    #[serde(default)]
    pub cases: Vec<ClefCase>,
}

impl ClefSection {
    pub fn validate_schema(&self, path_str: &str) -> Result<()> {
        if let Some(threshold) = self.confidence_threshold
            && (!threshold.is_finite() || !(0.0..=1.0).contains(&threshold))
        {
            return Err(EvalError::InvalidAnswerKey {
                path: path_str.to_string(),
                reason: format!(
                    "clef.confidence_threshold must be finite in 0.0..=1.0, got {threshold}"
                ),
            });
        }
        if let Some(cap) = self.max_keeper_fp_rate
            && (!cap.is_finite() || !(0.0..=1.0).contains(&cap))
        {
            return Err(EvalError::InvalidAnswerKey {
                path: path_str.to_string(),
                reason: format!("clef.max_keeper_fp_rate must be finite in 0.0..=1.0, got {cap}"),
            });
        }

        if let Some(ref clutter_q) = self.clutter_question {
            clutter_q
                .validate()
                .map_err(|err| EvalError::InvalidAnswerKey {
                    path: path_str.to_string(),
                    reason: format!("invalid clef.clutter_question: {err}"),
                })?;
            if clutter_q.kind != DecisionQuestionKind::Noul {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str.to_string(),
                    reason: format!(
                        "clef.clutter_question must be of kind 'noul', got '{}'",
                        clutter_q.kind
                    ),
                });
            }
        }

        let category_options: Option<&[String]> = match &self.category_question {
            Some(category_q) => {
                category_q
                    .validate()
                    .map_err(|err| EvalError::InvalidAnswerKey {
                        path: path_str.to_string(),
                        reason: format!("invalid clef.category_question: {err}"),
                    })?;
                match &category_q.kind {
                    DecisionQuestionKind::Choice { options } => Some(options.as_slice()),
                    other => {
                        return Err(EvalError::InvalidAnswerKey {
                            path: path_str.to_string(),
                            reason: format!(
                                "clef.category_question must be of kind 'choice', got '{other}'"
                            ),
                        });
                    }
                }
            }
            None => None,
        };

        if let (Some(clutter_q), Some(category_q)) =
            (&self.clutter_question, &self.category_question)
            && clutter_q.key == category_q.key
        {
            return Err(EvalError::InvalidAnswerKey {
                path: path_str.to_string(),
                reason: format!(
                    "clef.clutter_question and clef.category_question must use distinct keys (both use '{}')",
                    clutter_q.key
                ),
            });
        }

        if !self.cases.is_empty() && self.clutter_question.is_none() {
            return Err(EvalError::InvalidAnswerKey {
                path: path_str.to_string(),
                reason: "clef.clutter_question is required when clef.cases is non-empty"
                    .to_string(),
            });
        }

        let mut seen_ids = HashSet::with_capacity(self.cases.len());
        for case in &self.cases {
            if case.id.trim().is_empty() {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str.to_string(),
                    reason: "clef case id must not be empty".to_string(),
                });
            }
            if !seen_ids.insert(case.id.as_str()) {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str.to_string(),
                    reason: format!("duplicate clef case id '{}'", case.id),
                });
            }
            if case.item.trim().is_empty() {
                return Err(EvalError::InvalidAnswerKey {
                    path: path_str.to_string(),
                    reason: format!("clef case '{}' requires non-empty 'item'", case.id),
                });
            }
            if let Some(ref expected_cat) = case.expected_category {
                let Some(options) = category_options else {
                    return Err(EvalError::InvalidAnswerKey {
                        path: path_str.to_string(),
                        reason: format!(
                            "clef case '{}' sets expected_category '{}' without clef.category_question",
                            case.id, expected_cat
                        ),
                    });
                };
                if !options.iter().any(|opt| opt == expected_cat) {
                    return Err(EvalError::InvalidAnswerKey {
                        path: path_str.to_string(),
                        reason: format!(
                            "clef case '{}' expected_category '{}' is not one of {:?}",
                            case.id, expected_cat, options
                        ),
                    });
                }
            }
        }

        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct ClefEvalOptions {
    pub corpus_dir: PathBuf,
    pub answer_key_path: PathBuf,
    pub private_mode: bool,
    pub suite_label: String,
    pub segment_window_secs: Option<u64>,
    pub confidence_threshold: Option<f64>,
    pub max_keeper_fp_rate: Option<f64>,
    pub max_regression: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClefCaseResult {
    pub id: String,
    pub item: String,
    pub expected_clutter: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_category: Option<String>,
    pub predicted_clutter: String,
    pub clutter_yes_probability: f64,
    pub clutter_confidence: f64,
    pub flagged_clutter_at_threshold: bool,
    pub keeper_false_positive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predicted_category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category_confidence: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category_correct: Option<bool>,
    pub latency_ms: f64,
}

fn default_decision_filter_verified() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ClefScorecard {
    pub model_id: String,
    #[serde(alias = "auto_approve_threshold")]
    pub confidence_threshold: f64,
    pub max_keeper_fp_rate: f64,
    pub evaluated_count: usize,
    pub clutter_total: usize,
    pub clutter_caught_at_threshold: usize,
    pub clutter_recall_at_threshold: f64,
    pub keeper_total: usize,
    pub keeper_false_positives_at_threshold: usize,
    pub keeper_fp_rate_at_threshold: f64,
    pub category_correct: usize,
    pub category_total: usize,
    pub category_accuracy: f64,
    #[serde(default = "default_decision_filter_verified")]
    pub decision_filter_verified: bool,
    #[serde(default)]
    pub decision_filter_matches: usize,
    pub p50_latency_ms: f64,
    pub p95_latency_ms: f64,
    pub total_elapsed_ms: u64,
    pub case_results: Vec<ClefCaseResult>,
}

impl ClefScorecard {
    /// Returns true when the keeper false-positive rate at the confidence threshold exceeds
    /// the configured `max_keeper_fp_rate` safety ceiling (failing closed on non-finite values).
    pub fn exceeds_keeper_fp_ceiling(&self) -> bool {
        const EPS: f64 = 1e-9;
        if !self.keeper_fp_rate_at_threshold.is_finite() || !self.max_keeper_fp_rate.is_finite() {
            return true;
        }
        self.keeper_fp_rate_at_threshold - self.max_keeper_fp_rate > EPS
    }

    /// Returns a human-readable hard gate violation message when the keeper FP ceiling is breached.
    pub fn keeper_fp_ceiling_violation(&self) -> Option<String> {
        if self.exceeds_keeper_fp_ceiling() {
            Some(format!(
                "clef.keeper_fp_rate_at_threshold exceeded ceiling: {:.3} ({}/{} keepers flagged at >= {:.2}, max {:.3})",
                self.keeper_fp_rate_at_threshold,
                self.keeper_false_positives_at_threshold,
                self.keeper_total,
                self.confidence_threshold,
                self.max_keeper_fp_rate,
            ))
        } else {
            None
        }
    }
}

/// Evaluates all labeled Clef cases against an already-synced **Catalog** using
/// `Catalog::evaluate_item_decisions`.
pub fn evaluate_clef_on_catalog(
    catalog: &Catalog,
    sources: &[AnswerKeySource],
    clef: &ClefSection,
    confidence_threshold_override: Option<f64>,
    max_keeper_fp_rate_override: Option<f64>,
    decision_interpreter: &dyn DecisionInterpreter,
) -> Result<ClefScorecard> {
    if clef.cases.is_empty() {
        return Err(EvalError::InvalidConfig(
            "answer key has no clef.cases to evaluate".to_string(),
        ));
    }

    let clutter_question = clef.clutter_question.as_ref().ok_or_else(|| {
        EvalError::InvalidConfig(
            "answer key clef.clutter_question is required to run Clef eval".to_string(),
        )
    })?;

    let confidence_threshold = confidence_threshold_override
        .or(clef.confidence_threshold)
        .unwrap_or(DEFAULT_CLEF_CONFIDENCE_THRESHOLD);
    if !confidence_threshold.is_finite() || !(0.0..=1.0).contains(&confidence_threshold) {
        return Err(EvalError::InvalidConfig(format!(
            "confidence_threshold must be finite in 0.0..=1.0, got {confidence_threshold}"
        )));
    }

    let max_keeper_fp_rate = max_keeper_fp_rate_override
        .or(clef.max_keeper_fp_rate)
        .unwrap_or(DEFAULT_MAX_KEEPER_FP_RATE);
    if !max_keeper_fp_rate.is_finite() || !(0.0..=1.0).contains(&max_keeper_fp_rate) {
        return Err(EvalError::InvalidConfig(format!(
            "max_keeper_fp_rate must be finite in 0.0..=1.0, got {max_keeper_fp_rate}"
        )));
    }

    let mut questions = vec![clutter_question.clone()];
    if let Some(ref cat_q) = clef.category_question {
        questions.push(cat_q.clone());
    }

    let suite_start = Instant::now();
    let mut case_results = Vec::with_capacity(clef.cases.len());
    let mut latencies = Vec::with_capacity(clef.cases.len());

    let mut clutter_total = 0usize;
    let mut clutter_caught_at_threshold = 0usize;
    let mut keeper_total = 0usize;
    let mut keeper_false_positives_at_threshold = 0usize;
    let mut category_total = 0usize;
    let mut category_correct = 0usize;
    let mut flagged_locators = HashSet::new();
    let mut keeper_locators = HashSet::new();

    for case in &clef.cases {
        let locator = resolve_case_locator(sources, &case.item)?;
        let norm_loc = super::canonicalize_locator_key(&locator);
        if !case.expected_clutter {
            keeper_locators.insert(norm_loc.clone());
        }
        let item_start = Instant::now();
        let decisions =
            catalog.evaluate_item_decisions(&locator, None, &questions, decision_interpreter)?;
        let latency_ms = item_start.elapsed().as_secs_f64() * 1000.0;
        latencies.push(latency_ms);

        let clutter_decision = decisions
            .iter()
            .find(|d| d.question_key == clutter_question.key)
            .ok_or_else(|| {
                EvalError::InvalidConfig(format!(
                    "missing clutter decision '{}' for case '{}'",
                    clutter_question.key, case.id
                ))
            })?;

        let clutter_yes_probability = clutter_decision
            .probabilities
            .get("yes")
            .copied()
            .unwrap_or_else(|| {
                if clutter_decision.outcome == "yes" {
                    clutter_decision.confidence
                } else {
                    (1.0 - clutter_decision.confidence).clamp(0.0, 1.0)
                }
            });

        let flagged_clutter_at_threshold = clutter_decision.outcome == "yes"
            && clutter_decision.confidence >= confidence_threshold;
        if flagged_clutter_at_threshold {
            flagged_locators.insert(norm_loc);
        }

        let keeper_false_positive = if case.expected_clutter {
            clutter_total += 1;
            if flagged_clutter_at_threshold {
                clutter_caught_at_threshold += 1;
            }
            false
        } else {
            keeper_total += 1;
            if flagged_clutter_at_threshold {
                keeper_false_positives_at_threshold += 1;
                true
            } else {
                false
            }
        };

        let cat_decision = clef
            .category_question
            .as_ref()
            .and_then(|cq| decisions.iter().find(|d| d.question_key == cq.key));
        let predicted_category = cat_decision.map(|d| d.outcome.clone());
        let category_confidence = cat_decision.map(|d| d.confidence);

        let category_correct_opt = match &case.expected_category {
            Some(expected) => {
                category_total += 1;
                let matched = predicted_category.as_deref() == Some(expected.as_str());
                if matched {
                    category_correct += 1;
                }
                Some(matched)
            }
            None => None,
        };

        case_results.push(ClefCaseResult {
            id: case.id.clone(),
            item: case.item.clone(),
            expected_clutter: case.expected_clutter,
            expected_category: case.expected_category.clone(),
            predicted_clutter: clutter_decision.outcome.clone(),
            clutter_yes_probability,
            clutter_confidence: clutter_decision.confidence,
            flagged_clutter_at_threshold,
            keeper_false_positive,
            predicted_category,
            category_confidence,
            category_correct: category_correct_opt,
            latency_ms,
        });
    }

    // End-to-end persisted-Decision filtered-search + peek verification on the real Catalog path.
    let decision_filter = DecisionFilter::new(&clutter_question.key)
        .with_outcome("yes")
        .with_min_confidence(confidence_threshold);
    let filter_query =
        SearchQuery::from_decisions(vec![decision_filter]).with_limit(clef.cases.len().max(50));
    let filtered_matches = catalog.search(&filter_query)?;
    let returned_locators: HashSet<String> = filtered_matches
        .iter()
        .map(|m| super::canonicalize_locator_key(&m.locator))
        .collect();
    let filter_matches_expected = returned_locators == flagged_locators
        && (keeper_false_positives_at_threshold > 0
            || returned_locators.is_disjoint(&keeper_locators));
    let peek_verified = match filtered_matches.first() {
        Some(first) => {
            let peek_req = PeekRequest::new(&first.locator).with_view(PeekView::Decisions);
            match catalog.peek(&peek_req) {
                Ok(peeked) => peeked.decisions.iter().any(|d| {
                    d.question_key == clutter_question.key
                        && d.outcome == "yes"
                        && d.confidence >= confidence_threshold - 1e-9
                }),
                Err(_) => false,
            }
        }
        None => flagged_locators.is_empty(),
    };
    let decision_filter_verified = filter_matches_expected && peek_verified;
    let decision_filter_matches = filtered_matches.len();

    let total_elapsed_ms = suite_start.elapsed().as_millis() as u64;
    let clutter_recall_at_threshold = if clutter_total == 0 {
        0.0
    } else {
        clutter_caught_at_threshold as f64 / clutter_total as f64
    };
    let keeper_fp_rate_at_threshold = if keeper_total == 0 {
        0.0
    } else {
        keeper_false_positives_at_threshold as f64 / keeper_total as f64
    };
    let category_accuracy = if category_total == 0 {
        0.0
    } else {
        category_correct as f64 / category_total as f64
    };

    Ok(ClefScorecard {
        model_id: decision_interpreter.model_id().to_string(),
        confidence_threshold,
        max_keeper_fp_rate,
        evaluated_count: case_results.len(),
        clutter_total,
        clutter_caught_at_threshold,
        clutter_recall_at_threshold,
        keeper_total,
        keeper_false_positives_at_threshold,
        keeper_fp_rate_at_threshold,
        category_correct,
        category_total,
        category_accuracy,
        decision_filter_verified,
        decision_filter_matches,
        p50_latency_ms: percentile(&latencies, 50.0),
        p95_latency_ms: percentile(&latencies, 95.0),
        total_elapsed_ms,
        case_results,
    })
}

/// Runs the Clef Decision calibration eval suite inside an isolated temporary SQLite **Catalog**.
pub fn run_clef_eval(
    answer_key: &AnswerKey,
    opts: &ClefEvalOptions,
    interpreters: &InterpreterSuite,
    decision_interpreter: &dyn DecisionInterpreter,
) -> Result<Scorecard> {
    let (_temp_dir, catalog, resolved_sources, sync) =
        open_and_sync_temp_catalog(answer_key, &opts.corpus_dir, interpreters)?;

    let clef_scorecard = evaluate_clef_on_catalog(
        &catalog,
        &resolved_sources,
        &answer_key.clef,
        opts.confidence_threshold,
        opts.max_keeper_fp_rate,
        decision_interpreter,
    )?;

    let segment_window_secs = opts
        .segment_window_secs
        .or(answer_key.default_segment_window_secs)
        .unwrap_or(DEFAULT_SEGMENT_WINDOW_SECS);
    let corpus_fingerprint = compute_corpus_fingerprint_for_mode(
        &opts.answer_key_path,
        answer_key,
        &resolved_sources,
        opts.private_mode,
    );

    Ok(Scorecard {
        schema_version: "1".to_string(),
        timestamp: utc_timestamp_iso8601(),
        config: EvalConfig {
            suite: opts.suite_label.clone(),
            answer_key_name: answer_key.name.clone(),
            answer_key_path: opts.answer_key_path.display().to_string(),
            private_mode: opts.private_mode,
            visual_enabled: interpreters.visual().is_some(),
            speech_enabled: interpreters.speech().is_some(),
            semantic_enabled: interpreters.text_embedding().is_some(),
            semantic_model: interpreters
                .text_embedding()
                .map(|t| t.version().to_string()),
            clipstral_model: None,
            clipstral_preset: None,
            segment_window_secs,
            max_regression: opts.max_regression,
            corpus_fingerprint,
        },
        sync,
        retrieval: None,
        clef: Some(clef_scorecard),
        agent: None,
    })
}

fn resolve_case_locator(sources: &[AnswerKeySource], item: &str) -> Result<String> {
    resolve_source_item_path(sources, item)
        .map(|p| p.display().to_string())
        .ok_or_else(|| {
            EvalError::MissingCorpusPath(format!(
                "clef case item '{item}' not found in configured eval sources"
            ))
        })
}

pub(crate) struct CommonCohortClef {
    pub current: ClefScorecard,
    pub baseline: ClefScorecard,
    pub dropped_case_ids: Vec<String>,
    pub added_case_ids: Vec<String>,
}

fn aggregate_clef_subset(template: &ClefScorecard, subset: Vec<ClefCaseResult>) -> ClefScorecard {
    let mut clutter_total = 0usize;
    let mut clutter_caught_at_threshold = 0usize;
    let mut keeper_total = 0usize;
    let mut keeper_false_positives_at_threshold = 0usize;
    let mut category_total = 0usize;
    let mut category_correct = 0usize;
    let mut latencies = Vec::with_capacity(subset.len());

    for r in &subset {
        latencies.push(r.latency_ms);
        if r.expected_clutter {
            clutter_total += 1;
            if r.flagged_clutter_at_threshold {
                clutter_caught_at_threshold += 1;
            }
        } else {
            keeper_total += 1;
            if r.keeper_false_positive {
                keeper_false_positives_at_threshold += 1;
            }
        }
        if let Some(correct) = r.category_correct {
            category_total += 1;
            if correct {
                category_correct += 1;
            }
        }
    }

    let clutter_recall_at_threshold = if clutter_total == 0 {
        0.0
    } else {
        clutter_caught_at_threshold as f64 / clutter_total as f64
    };
    let keeper_fp_rate_at_threshold = if keeper_total == 0 {
        0.0
    } else {
        keeper_false_positives_at_threshold as f64 / keeper_total as f64
    };
    let category_accuracy = if category_total == 0 {
        0.0
    } else {
        category_correct as f64 / category_total as f64
    };

    ClefScorecard {
        model_id: template.model_id.clone(),
        confidence_threshold: template.confidence_threshold,
        max_keeper_fp_rate: template.max_keeper_fp_rate,
        evaluated_count: subset.len(),
        clutter_total,
        clutter_caught_at_threshold,
        clutter_recall_at_threshold,
        keeper_total,
        keeper_false_positives_at_threshold,
        keeper_fp_rate_at_threshold,
        category_correct,
        category_total,
        category_accuracy,
        decision_filter_verified: template.decision_filter_verified,
        decision_filter_matches: template.decision_filter_matches,
        p50_latency_ms: percentile(&latencies, 50.0),
        p95_latency_ms: percentile(&latencies, 95.0),
        total_elapsed_ms: template.total_elapsed_ms,
        case_results: subset,
    }
}

pub(crate) fn compute_common_cohort_clef(
    cur: &ClefScorecard,
    base: &ClefScorecard,
) -> Option<CommonCohortClef> {
    if cur.case_results.is_empty() || base.case_results.is_empty() {
        return None;
    }
    let base_map: HashMap<&str, &ClefCaseResult> = base
        .case_results
        .iter()
        .map(|r| (r.id.as_str(), r))
        .collect();
    let cur_map: HashMap<&str, &ClefCaseResult> = cur
        .case_results
        .iter()
        .map(|r| (r.id.as_str(), r))
        .collect();

    let mut dropped_case_ids = Vec::new();
    let mut cur_shared = Vec::new();
    let mut base_shared = Vec::new();
    for b in &base.case_results {
        if let Some(&c) = cur_map.get(b.id.as_str()) {
            cur_shared.push(c.clone());
            base_shared.push(b.clone());
        } else {
            dropped_case_ids.push(b.id.clone());
        }
    }

    let added_case_ids: Vec<String> = cur
        .case_results
        .iter()
        .filter(|r| !base_map.contains_key(r.id.as_str()))
        .map(|r| r.id.clone())
        .collect();

    Some(CommonCohortClef {
        current: aggregate_clef_subset(cur, cur_shared),
        baseline: aggregate_clef_subset(base, base_shared),
        dropped_case_ids,
        added_case_ids,
    })
}

/// Appends Clef **Baseline** diff metrics, hard keeper-FP gate checks, regressions, and
/// improvements into the caller's diff accumulators.
pub(crate) fn diff_clef_scorecards(
    current: Option<&ClefScorecard>,
    baseline: Option<&ClefScorecard>,
    tol: f64,
    metrics: &mut Vec<MetricDiff>,
    regressions: &mut Vec<String>,
    improvements: &mut Vec<String>,
    coverage_mismatches: &mut Vec<String>,
) {
    const EPS: f64 = 1e-9;

    let Some(cur_raw) = current else {
        return;
    };

    let ceiling_breached = if let Some(msg) = cur_raw.keeper_fp_ceiling_violation() {
        regressions.push(msg);
        true
    } else {
        false
    };
    if !cur_raw.decision_filter_verified {
        regressions.push(
            "clef.decision_filter_verified failed: persisted Decision filtered search or peek check did not match flagged clutter items"
                .to_string(),
        );
    }

    let mut distinct_cur_ids = HashSet::with_capacity(cur_raw.case_results.len());
    let mut duplicate_cur_ids = Vec::new();
    for cr in &cur_raw.case_results {
        if !distinct_cur_ids.insert(cr.id.as_str()) && !duplicate_cur_ids.contains(&cr.id) {
            duplicate_cur_ids.push(cr.id.clone());
        }
    }
    if !duplicate_cur_ids.is_empty() {
        let msg = format!(
            "unverifiable coverage: clef case_results contains duplicate case ID(s): {}",
            duplicate_cur_ids.join(", ")
        );
        coverage_mismatches.push(msg.clone());
        regressions.push(msg);
    }

    let Some(base_raw) = baseline else {
        coverage_mismatches
            .push("candidate added clef section not present in baseline".to_string());
        if cur_raw.evaluated_count > 0 && distinct_cur_ids.len() < cur_raw.evaluated_count {
            let msg = format!(
                "unverifiable coverage: newly added clef section missing distinct case_results details (reported {}, found {} distinct)",
                cur_raw.evaluated_count,
                distinct_cur_ids.len()
            );
            coverage_mismatches.push(msg.clone());
            regressions.push(msg);
        }
        let mut reported_keeper_fp = false;
        let mut reported_missed_clutter = false;
        let mut reported_wrong_category = false;
        for cr in &cur_raw.case_results {
            if cr.keeper_false_positive {
                reported_keeper_fp = true;
                regressions.push(format!(
                    "newly evaluated clef case '{}' caused a keeper false positive",
                    cr.id
                ));
            }
            if cr.expected_clutter && !cr.flagged_clutter_at_threshold {
                reported_missed_clutter = true;
                regressions.push(format!(
                    "newly evaluated clef clutter case '{}' was missed at threshold",
                    cr.id
                ));
            }
            if cr.category_correct == Some(false) {
                reported_wrong_category = true;
                regressions.push(format!(
                    "newly evaluated clef case '{}' had incorrect category prediction",
                    cr.id
                ));
            }
        }
        if !reported_keeper_fp
            && !ceiling_breached
            && cur_raw.keeper_false_positives_at_threshold > 0
        {
            regressions.push(format!(
                "newly added clef section reported {} keeper false positive(s) at threshold",
                cur_raw.keeper_false_positives_at_threshold
            ));
        }
        if !reported_missed_clutter && cur_raw.clutter_caught_at_threshold < cur_raw.clutter_total {
            regressions.push(format!(
                "newly added clef section missed {} of {} clutter case(s) at threshold",
                cur_raw.clutter_total - cur_raw.clutter_caught_at_threshold,
                cur_raw.clutter_total
            ));
        }
        if !reported_wrong_category && cur_raw.category_correct < cur_raw.category_total {
            regressions.push(format!(
                "newly added clef section had {} incorrect category prediction(s) out of {}",
                cur_raw.category_total - cur_raw.category_correct,
                cur_raw.category_total
            ));
        }
        return;
    };

    let cohort = compute_common_cohort_clef(cur_raw, base_raw);
    let (cur, base): (&ClefScorecard, &ClefScorecard) = match &cohort {
        Some(c) => {
            if !c.dropped_case_ids.is_empty() {
                let msg = format!(
                    "candidate dropped {} baseline-evaluated clef case ID(s): {}",
                    c.dropped_case_ids.len(),
                    c.dropped_case_ids.join(", ")
                );
                coverage_mismatches.push(msg.clone());
                regressions.push(msg);
            }
            if !c.added_case_ids.is_empty() {
                coverage_mismatches.push(format!(
                    "candidate evaluated {} additional clef case ID(s) not in baseline: {}",
                    c.added_case_ids.len(),
                    c.added_case_ids.join(", ")
                ));
                let added_set: HashSet<&str> =
                    c.added_case_ids.iter().map(String::as_str).collect();
                for cr in &cur_raw.case_results {
                    if !added_set.contains(cr.id.as_str()) {
                        continue;
                    }
                    if cr.keeper_false_positive {
                        regressions.push(format!(
                            "newly evaluated clef case '{}' caused a keeper false positive",
                            cr.id
                        ));
                    }
                    if cr.expected_clutter && !cr.flagged_clutter_at_threshold {
                        regressions.push(format!(
                            "newly evaluated clef clutter case '{}' was missed at threshold",
                            cr.id
                        ));
                    }
                    if cr.category_correct == Some(false) {
                        regressions.push(format!(
                            "newly evaluated clef case '{}' had incorrect category prediction",
                            cr.id
                        ));
                    }
                }
            }
            (&c.current, &c.baseline)
        }
        None => {
            if !base_raw.case_results.is_empty() && cur_raw.case_results.is_empty() {
                let msg = format!(
                    "unverifiable coverage: candidate missing clef case IDs (baseline has {})",
                    base_raw.case_results.len()
                );
                coverage_mismatches.push(msg.clone());
                regressions.push(msg);
            } else if cur_raw.evaluated_count < base_raw.evaluated_count {
                let msg = format!(
                    "candidate evaluated fewer clef cases than baseline ({} vs {})",
                    cur_raw.evaluated_count, base_raw.evaluated_count
                );
                coverage_mismatches.push(msg.clone());
                regressions.push(msg);
            }
            (cur_raw, base_raw)
        }
    };

    // Hard gate on keeper FP rate: zero tolerance for any increase above baseline (fail closed on NaN/Inf).
    let fp_delta = cur.keeper_fp_rate_at_threshold - base.keeper_fp_rate_at_threshold;
    let fp_status = if !cur.keeper_fp_rate_at_threshold.is_finite()
        || !base.keeper_fp_rate_at_threshold.is_finite()
        || !fp_delta.is_finite()
    {
        regressions.push(format!(
            "clef.keeper_fp_rate_at_threshold has non-finite value (current={}, baseline={})",
            cur.keeper_fp_rate_at_threshold, base.keeper_fp_rate_at_threshold
        ));
        DiffStatus::Regressed
    } else if fp_delta > EPS {
        regressions.push(format!(
            "clef.keeper_fp_rate_at_threshold increased from {:.3} to {:.3} ({:+.3}, hard gate: 0.000 tolerance)",
            base.keeper_fp_rate_at_threshold, cur.keeper_fp_rate_at_threshold, fp_delta
        ));
        DiffStatus::Regressed
    } else if ceiling_breached {
        DiffStatus::Regressed
    } else if fp_delta < -EPS {
        improvements.push(format!(
            "clef.keeper_fp_rate_at_threshold improved from {:.3} to {:.3} ({:+.3})",
            base.keeper_fp_rate_at_threshold, cur.keeper_fp_rate_at_threshold, fp_delta
        ));
        DiffStatus::Improved
    } else {
        DiffStatus::Pass
    };
    metrics.push(MetricDiff {
        metric: "clef.keeper_fp_rate_at_threshold".to_string(),
        current: cur.keeper_fp_rate_at_threshold,
        baseline: base.keeper_fp_rate_at_threshold,
        delta: fp_delta,
        gated: true,
        status: fp_status,
    });

    let mut record = |name: &str, cur_v: f64, base_v: f64, higher_is_better: bool, gated: bool| {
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

    if cur.clutter_total > 0 && base.clutter_total > 0 {
        record(
            "clef.clutter_recall_at_threshold",
            cur.clutter_recall_at_threshold,
            base.clutter_recall_at_threshold,
            true,
            true,
        );
    }
    if cur.category_total > 0 && base.category_total > 0 {
        record(
            "clef.category_accuracy",
            cur.category_accuracy,
            base.category_accuracy,
            true,
            true,
        );
    }
    record(
        "clef.p50_latency_ms",
        cur.p50_latency_ms,
        base.p50_latency_ms,
        false,
        false,
    );
    record(
        "clef.p95_latency_ms",
        cur.p95_latency_ms,
        base.p95_latency_ms,
        false,
        false,
    );
    record(
        "clef.total_elapsed_ms",
        cur.total_elapsed_ms as f64,
        base.total_elapsed_ms as f64,
        false,
        false,
    );
}

/// Appends the plain-English Clef section to the terminal **Scorecard** summary.
pub(crate) fn format_clef_terminal(
    out: &mut String,
    clef: &ClefScorecard,
    baseline_diff: Option<&BaselineDiff>,
) {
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
        "\nClef Decision Triage (model: {}, threshold: >= {:.2}, max keeper FP: {:.1}%):\n",
        clef.model_id,
        clef.confidence_threshold,
        clef.max_keeper_fp_rate * 100.0,
    ));
    out.push_str(&format!(
        "  Clutter recall (@{:.2}): {:5.1}% ({}/{} clutter caught){}\n",
        clef.confidence_threshold,
        clef.clutter_recall_at_threshold * 100.0,
        clef.clutter_caught_at_threshold,
        clef.clutter_total,
        delta_for("clef.clutter_recall_at_threshold"),
    ));
    out.push_str(&format!(
        "  Keeper FP rate (@{:.2}): {:5.1}% ({}/{} keepers flagged){}\n",
        clef.confidence_threshold,
        clef.keeper_fp_rate_at_threshold * 100.0,
        clef.keeper_false_positives_at_threshold,
        clef.keeper_total,
        delta_for("clef.keeper_fp_rate_at_threshold"),
    ));
    if clef.category_total > 0 {
        out.push_str(&format!(
            "  Category accuracy:      {:5.1}% ({}/{} correct){}\n",
            clef.category_accuracy * 100.0,
            clef.category_correct,
            clef.category_total,
            delta_for("clef.category_accuracy"),
        ));
    }
    out.push_str(&format!(
        "  Decision filter check:  {} ({} filtered matches)\n",
        if clef.decision_filter_verified {
            "PASS"
        } else {
            "FAIL"
        },
        clef.decision_filter_matches,
    ));
    out.push_str(&format!(
        "  Decision latency:       p50 {:.2} ms | p95 {:.2} ms | Total: {} ms | Evaluated: {}\n",
        clef.p50_latency_ms, clef.p95_latency_ms, clef.total_elapsed_ms, clef.evaluated_count,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_auto_approve_threshold_deserializes_and_serializes_as_confidence_threshold() {
        let section: ClefSection =
            serde_json::from_str(r#"{"auto_approve_threshold": 0.91}"#).unwrap();
        assert_eq!(section.confidence_threshold, Some(0.91));
        let serialized = serde_json::to_string(&section).unwrap();
        assert!(serialized.contains("\"confidence_threshold\":0.91"));
        assert!(!serialized.contains("auto_approve_threshold"));

        let scorecard: ClefScorecard = serde_json::from_str(
            r#"{
                "model_id": "clef-flash",
                "auto_approve_threshold": 0.85,
                "max_keeper_fp_rate": 0.0,
                "evaluated_count": 0,
                "clutter_total": 0,
                "clutter_caught_at_threshold": 0,
                "clutter_recall_at_threshold": 1.0,
                "keeper_total": 0,
                "keeper_false_positives_at_threshold": 0,
                "keeper_fp_rate_at_threshold": 0.0,
                "category_correct": 0,
                "category_total": 0,
                "category_accuracy": 1.0,
                "p50_latency_ms": 0.0,
                "p95_latency_ms": 0.0,
                "total_elapsed_ms": 0,
                "case_results": []
            }"#,
        )
        .unwrap();
        assert!((scorecard.confidence_threshold - 0.85).abs() < 1e-9);
        let sc_json = serde_json::to_string(&scorecard).unwrap();
        assert!(sc_json.contains("\"confidence_threshold\":0.85"));
        assert!(!sc_json.contains("auto_approve_threshold"));
    }
}
