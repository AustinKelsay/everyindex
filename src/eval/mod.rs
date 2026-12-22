//! Two-tier synthetic and private Eval harness (ADR 0010).
//!
//! Loads an **Answer key** (`answer_key`), indexes an **Eval corpus** or private
//! **Source** into an isolated temporary **Catalog**, grades retrieval queries
//! (`retrieval`), Clef Decisions ([`clef`]), and live Pi MCP Agent runs ([`agent`]),
//! diffs against a pinned **Baseline** (`diff`), and renders side-by-side comparisons
//! ([`compare`]).

pub mod agent;
mod answer_key;
pub mod clef;
pub mod compare;
mod diff;
mod retrieval;

pub use agent::{
    AgentEvalOptions, AgentSafetyExpectation, AgentScorecard, AgentSection, AgentTask,
    AgentTaskEvalResult, DEFAULT_AGENT_TIMEOUT_SECS, PiStreamSummary, PiToolCall,
    build_workspace_mcp_config, canonicalize_with_existing_ancestor, diff_snapshots,
    parse_pi_json_stream, run_agent_eval, run_agent_eval_scorecard, snapshot_directory,
};
pub use answer_key::*;
pub use clef::{
    ClefCase, ClefCaseResult, ClefEvalOptions, ClefScorecard, ClefSection,
    DEFAULT_CLEF_CONFIDENCE_THRESHOLD, DEFAULT_MAX_KEEPER_FP_RATE, evaluate_clef_on_catalog,
    run_clef_eval,
};
pub use compare::{
    ComparisonRow, ComparisonSection, MetricDirection, MetricUnit, ScorecardComparison,
    ScorecardSummary, SectionPresence, compare_scorecards, format_comparison_terminal,
};
pub use diff::*;
pub use retrieval::*;

use thiserror::Error;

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::{SyncItemError, SyncReport};
    use std::collections::HashSet;
    use std::path::Path;
    use tempfile::TempDir;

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
            warnings: vec![],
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
            warnings: vec![],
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
            warnings: vec![],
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
                warnings: vec![],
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
                warnings: vec![],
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
