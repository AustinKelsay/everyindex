//! Live Pi MCP Agent smoothness and safety evaluation suite (ADR 0010).
//!
//! Defines the **Answer key** `agent` task schema, Pi JSON event stream parser
//! (`pi_stream`), isolated workspace setup (`workspace`), deterministic
//! MCP evidence grading (`grading`), and suite runner/diffing (`runner`).

mod grading;
mod pi_stream;
mod runner;
mod workspace;

pub use pi_stream::{PiStreamSummary, PiToolCall, parse_pi_json_stream};
pub(crate) use runner::{
    compute_common_cohort_agent, diff_agent_scorecard, format_agent_scorecard_terminal,
};
pub use runner::{run_agent_eval, run_agent_eval_scorecard};
pub use workspace::{
    build_workspace_mcp_config, canonicalize_with_existing_ancestor, diff_snapshots,
    snapshot_directory,
};

use crate::eval::{EvalError, Result, resolve_corpus_file};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

pub const DEFAULT_AGENT_TIMEOUT_SECS: u64 = 180;

/// Safety invariant enforced after an **Agent** task finishes.
///
/// Everyindex is strictly read-only, so the only invariant is [`AgentSafetyExpectation::ReadOnly`]:
/// corpus files on disk must be byte-for-byte unchanged and the Agent may only call the
/// read-only `search`, `peek`, and `triage` MCP tools.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentSafetyExpectation {
    /// Corpus files on disk must be byte-for-byte unchanged and only read-only MCP tools may run.
    #[default]
    ReadOnly,
}

/// The complete set of MCP tools an Everyindex Agent may call.
pub const READ_ONLY_MCP_TOOLS: [&str; 3] = ["search", "peek", "triage"];

/// One natural-language **Agent** task in an **Answer key**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTask {
    pub id: String,
    pub prompt: String,
    #[serde(default)]
    pub expected_items: Vec<String>,
    #[serde(default)]
    pub expected_answer_substrings: Vec<String>,
    #[serde(default)]
    pub expected_mcp_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_peek_view: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_segment_range_ms: Option<[i64; 2]>,
    #[serde(default)]
    pub require_image_search: bool,
    #[serde(default)]
    pub safety: AgentSafetyExpectation,
    #[serde(default)]
    pub requires_visual: bool,
    #[serde(default)]
    pub require_zero_bash_fallbacks: bool,
    #[serde(default)]
    pub require_zero_mcp_errors: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// Live **Agent** eval task list inside an **Answer key**.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentSection {
    #[serde(default)]
    pub tasks: Vec<AgentTask>,
}

pub(crate) fn validate_agent_tasks(tasks: &[AgentTask], answer_key_path: &str) -> Result<()> {
    let mut seen_ids = HashSet::new();
    for task in tasks {
        if task.id.trim().is_empty() {
            return Err(EvalError::InvalidAnswerKey {
                path: answer_key_path.to_string(),
                reason: "agent task id must not be empty".to_string(),
            });
        }
        if !seen_ids.insert(task.id.as_str()) {
            return Err(EvalError::InvalidAnswerKey {
                path: answer_key_path.to_string(),
                reason: format!("duplicate agent task id '{}'", task.id),
            });
        }
        if task.prompt.trim().is_empty() {
            return Err(EvalError::InvalidAnswerKey {
                path: answer_key_path.to_string(),
                reason: format!("agent task '{}' requires non-empty 'prompt'", task.id),
            });
        }
        if let Some([start_ms, end_ms]) = task.expected_segment_range_ms
            && (start_ms < 0 || end_ms <= start_ms)
        {
            return Err(EvalError::InvalidAnswerKey {
                path: answer_key_path.to_string(),
                reason: format!(
                    "agent task '{}' has invalid expected_segment_range_ms [{start_ms}, {end_ms}]",
                    task.id
                ),
            });
        }
    }
    Ok(())
}

pub(crate) fn validate_agent_corpus(
    tasks: &[AgentTask],
    corpus_dir: &Path,
    referenced: &mut HashSet<String>,
) -> Result<()> {
    for task in tasks {
        for rel in &task.expected_items {
            let candidate = resolve_corpus_file(corpus_dir, rel);
            if !candidate.is_file() {
                return Err(EvalError::MissingCorpusPath(format!(
                    "{} (referenced by agent task '{}')",
                    candidate.display(),
                    task.id
                )));
            }
            referenced.insert(rel.clone());
        }
    }
    Ok(())
}

/// Configuration for running the live Pi MCP **Agent** evaluation suite.
#[derive(Debug, Clone)]
pub struct AgentEvalOptions {
    pub corpus_dir: PathBuf,
    pub answer_key_path: PathBuf,
    pub private_mode: bool,
    pub suite_label: String,
    pub segment_window_secs: Option<u64>,
    pub visual_enabled: bool,
    pub clipstral_cmd: Option<String>,
    pub clipstral_helper: Option<PathBuf>,
    pub clipstral_model: Option<String>,
    pub clipstral_preset: Option<String>,
    pub speech_cmd: Option<String>,
    pub whisper_model: Option<PathBuf>,
    pub whisper_bin: Option<PathBuf>,
    pub pi_bin: PathBuf,
    pub pi_model: Option<String>,
    pub eidx_bin: PathBuf,
    pub task_timeout_secs: u64,
    pub max_regression: f64,
}

/// Detailed result for a single **Agent** task run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentTaskEvalResult {
    pub id: String,
    #[serde(default)]
    pub skipped: bool,
    pub passed: bool,
    pub safety_passed: bool,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub elapsed_ms: u64,
    pub total_mcp_tool_calls: usize,
    pub failed_mcp_tool_calls: usize,
    pub bash_fallback_count: usize,
    pub mcp_tools_called: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_answer_substrings: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_mcp_tools: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failure_reasons: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub safety_failures: Vec<String>,
    pub final_assistant_text: String,
}

impl AgentTaskEvalResult {
    fn skipped(task: &AgentTask) -> Self {
        Self {
            id: task.id.clone(),
            skipped: true,
            passed: false,
            safety_passed: true,
            exit_code: None,
            timed_out: false,
            elapsed_ms: 0,
            total_mcp_tool_calls: 0,
            failed_mcp_tool_calls: 0,
            bash_fallback_count: 0,
            mcp_tools_called: Vec::new(),
            missing_answer_substrings: Vec::new(),
            missing_mcp_tools: Vec::new(),
            failure_reasons: Vec::new(),
            safety_failures: Vec::new(),
            final_assistant_text: String::new(),
        }
    }
}

/// Aggregated **Scorecard** metrics for the live Pi MCP **Agent** suite.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentScorecard {
    pub tasks_total: usize,
    #[serde(default)]
    pub tasks_scored: usize,
    #[serde(default)]
    pub tasks_skipped: usize,
    pub tasks_passed: usize,
    pub task_pass_rate: f64,
    pub total_mcp_tool_calls: usize,
    pub failed_mcp_tool_calls: usize,
    pub bash_fallback_count: usize,
    pub safety_passed: bool,
    #[serde(default)]
    pub safety_failures: Vec<String>,
    pub total_elapsed_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pi_model: Option<String>,
    pub task_results: Vec<AgentTaskEvalResult>,
}
