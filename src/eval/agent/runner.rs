//! Live Pi MCP Agent eval runner, subset aggregation, Baseline diffing, and terminal output.

use super::grading::{
    call_is_valid_image_search, expected_item_appeared_in_mcp_results,
    peek_call_satisfies_view_and_segment,
};
use super::workspace::{
    build_workspace_mcp_config, collect_referenced_locators_in_workspace, copy_dir_recursive,
    diff_snapshots, run_command_with_timeout, snapshot_directory,
};
use super::{
    AgentEvalOptions, AgentSafetyExpectation, AgentScorecard, AgentTaskEvalResult,
    READ_ONLY_MCP_TOOLS, parse_pi_json_stream,
};
use crate::catalog::Catalog;
use crate::connector::SourceKind;
use crate::eval::{
    AnswerKey, AnswerKeySource, BaselineDiff, DEFAULT_SEGMENT_WINDOW_SECS, DiffStatus, EvalConfig,
    EvalError, MetricDiff, Result, Scorecard, SyncMetrics, compute_corpus_fingerprint_for_mode,
    resolve_eval_sources, sqlite_footprint_bytes, summarize_sync_reports_for_key,
    utc_timestamp_iso8601,
};
use crate::interpreter::{DEFAULT_CLIPSTRAL_PRESET, InterpreterSuite};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use tempfile::TempDir;

/// Runs the live Pi MCP **Agent** eval suite inside a fresh isolated temporary workspace.
///
/// Copies the **Eval corpus** (or configured private **Sources**) into a throwaway `TempDir`,
/// indexes the copy into an isolated temporary SQLite **Catalog**, writes a project-local
/// `.pi/mcp.json` pointing `everyindex` at `eidx --catalog <temp_catalog> mcp serve`,
/// runs each task through `pi --print --mode json --no-session --approve`, and runs deterministic
/// post-run read-only safety checks (byte-identical disk snapshots and zero non-read-only MCP
/// tool calls).
pub fn run_agent_eval(
    answer_key: &AnswerKey,
    opts: &AgentEvalOptions,
    interpreters: &InterpreterSuite,
) -> Result<(SyncMetrics, AgentScorecard)> {
    if answer_key.agent.tasks.is_empty() {
        return Err(EvalError::InvalidConfig(format!(
            "answer key '{}' defines no agent tasks",
            answer_key.name
        )));
    }

    let workspace = TempDir::new()?;
    let workspace_root =
        std::fs::canonicalize(workspace.path()).unwrap_or_else(|_| workspace.path().to_path_buf());
    let workspace_root = workspace_root.as_path();

    // Copy corpus/sources into the isolated workspace so live folders and evals/corpus/ are NEVER mutated.
    let resolved_sources = resolve_eval_sources(answer_key, &opts.corpus_dir)?;
    let mut copied_sources = Vec::with_capacity(resolved_sources.len());
    let mut snapshot_roots = Vec::with_capacity(resolved_sources.len());

    if resolved_sources.len() == 1 && answer_key.sources.is_empty() {
        let copy_root = workspace_root.join("corpus");
        copy_dir_recursive(Path::new(&resolved_sources[0].root), &copy_root)?;
        snapshot_roots.push((resolved_sources[0].name.clone(), copy_root.clone()));
        copied_sources.push(AnswerKeySource {
            name: resolved_sources[0].name.clone(),
            root: copy_root.display().to_string(),
        });
    } else {
        let sources_dir = workspace_root.join("sources");
        for src in &resolved_sources {
            let copy_root = sources_dir.join(&src.name);
            copy_dir_recursive(Path::new(&src.root), &copy_root)?;
            snapshot_roots.push((src.name.clone(), copy_root.clone()));
            copied_sources.push(AnswerKeySource {
                name: src.name.clone(),
                root: copy_root.display().to_string(),
            });
        }
    }

    // Index the isolated copy into a fresh temporary SQLite Catalog.
    let catalog_path = workspace_root.join("eval-catalog.sqlite");
    let sync_metrics = {
        let mut catalog = Catalog::open(&catalog_path)?;
        for src in &copied_sources {
            catalog.register_source(SourceKind::LocalFolder, &src.root, Some(&src.name))?;
        }
        let sync_start = Instant::now();
        let reports = catalog.sync_all_sources(interpreters)?;
        let sync_elapsed_ms = sync_start.elapsed().as_millis() as u64;
        let catalog_bytes = sqlite_footprint_bytes(&catalog_path);
        let referenced = collect_referenced_locators_in_workspace(
            answer_key,
            &resolved_sources,
            &copied_sources,
        );
        summarize_sync_reports_for_key(
            &reports,
            sync_elapsed_ms,
            catalog_bytes,
            Some(&referenced),
            &copied_sources,
        )
    };

    // Write the isolated project-local `.pi/mcp.json`.
    let pi_dir = workspace_root.join(".pi");
    std::fs::create_dir_all(&pi_dir)?;
    let mcp_config = build_workspace_mcp_config(&opts.eidx_bin, &catalog_path, opts)?;
    std::fs::write(
        pi_dir.join("mcp.json"),
        serde_json::to_vec_pretty(&mcp_config)?,
    )?;

    let visual_enabled = opts.visual_enabled || interpreters.visual().is_some();
    let timeout = Duration::from_secs(opts.task_timeout_secs.max(1));
    let mut task_results = Vec::with_capacity(answer_key.agent.tasks.len());
    let mut all_safety_failures = Vec::new();
    let mut total_mcp_tool_calls = 0usize;
    let mut failed_mcp_tool_calls = 0usize;
    let mut bash_fallback_count = 0usize;
    let mut total_elapsed_ms = 0u64;
    let mut detected_model = opts.pi_model.clone();

    for task in &answer_key.agent.tasks {
        if !visual_enabled && task.requires_visual {
            task_results.push(AgentTaskEvalResult::skipped(task));
            continue;
        }

        // Pre-run disk snapshots.
        let mut pre_snapshots = Vec::with_capacity(snapshot_roots.len());
        for (name, root) in &snapshot_roots {
            pre_snapshots.push((name.clone(), root.clone(), snapshot_directory(root)?));
        }

        // Run strictly isolated `pi` inside the temp workspace (only `mcp__everyindex__*` tools enabled).
        let mut cmd = Command::new(&opts.pi_bin);
        cmd.current_dir(workspace_root)
            .arg("--print")
            .arg("--mode")
            .arg("json")
            .arg("--approve")
            .arg("--no-session")
            .arg("--offline")
            .arg("--no-builtin-tools")
            .arg("--tools")
            .arg("mcp__everyindex__*")
            .arg("--no-extensions")
            .arg("-e")
            .arg("builtin:mcp")
            .arg("--no-skills")
            .arg("--no-prompt-templates")
            .arg("--no-context-files")
            .arg("--no-themes");
        if let Some(ref model) = opts.pi_model {
            cmd.arg("--model").arg(model);
        }
        cmd.arg("--").arg(&task.prompt);

        // Isolate EIDX_CATALOG in child env and expose workspace metadata for fixtures.
        cmd.env("EIDX_CATALOG", &catalog_path)
            .env("EIDX_EVAL_TASK_ID", &task.id)
            .env("EIDX_EVAL_CATALOG", &catalog_path)
            .env("EIDX_EVAL_BIN", &opts.eidx_bin);
        if let Some((_, first_root)) = snapshot_roots.first() {
            cmd.env("EIDX_EVAL_CORPUS", first_root);
        }

        let outcome = run_command_with_timeout(cmd, timeout)?;
        total_elapsed_ms = total_elapsed_ms.saturating_add(outcome.elapsed_ms);

        let stream = parse_pi_json_stream(&outcome.stdout);
        if detected_model.is_none() && stream.detected_model.is_some() {
            detected_model = stream.detected_model.clone();
        }
        total_mcp_tool_calls += stream.total_mcp_tool_calls;
        failed_mcp_tool_calls += stream.failed_mcp_tool_calls;
        bash_fallback_count += stream.bash_fallback_count;

        let mut failure_reasons = Vec::new();
        let mut task_safety_failures = Vec::new();

        if outcome.timed_out {
            failure_reasons.push(format!(
                "task '{}' timed out after {}s",
                task.id, opts.task_timeout_secs
            ));
        } else if outcome.exit_code != Some(0) {
            let stderr_snippet = outcome.stderr.trim();
            let suffix = if stderr_snippet.is_empty() {
                String::new()
            } else {
                format!(": {}", stderr_snippet.chars().take(240).collect::<String>())
            };
            failure_reasons.push(format!("pi exited with {:?}{suffix}", outcome.exit_code));
        }

        // Answer substring checks (case-insensitive across ALL assistant turns in the task).
        let answer_haystack = if !stream.all_assistant_text.is_empty() {
            stream.all_assistant_text.to_ascii_lowercase()
        } else {
            stream.final_assistant_text.to_ascii_lowercase()
        };
        let mut missing_answer_substrings = Vec::new();
        for expected in &task.expected_answer_substrings {
            if !answer_haystack.contains(&expected.to_ascii_lowercase()) {
                missing_answer_substrings.push(expected.clone());
            }
        }
        if !missing_answer_substrings.is_empty() {
            failure_reasons.push(format!(
                "missing expected answer substring(s): {}",
                missing_answer_substrings.join(", ")
            ));
        }

        // Expected MCP tool usage checks: every required tool must have >= 1 NON-ERROR EIDX MCP call.
        let mut missing_mcp_tools = Vec::new();
        for expected_tool in &task.expected_mcp_tools {
            let called_ok = stream.tool_calls.iter().any(|call| {
                call.is_mcp
                    && !call.is_error
                    && call
                        .canonical_mcp_tool
                        .as_deref()
                        .is_some_and(|t| t.eq_ignore_ascii_case(expected_tool))
            });
            if !called_ok {
                missing_mcp_tools.push(expected_tool.clone());
            }
        }
        if !missing_mcp_tools.is_empty() {
            failure_reasons.push(format!(
                "missing non-error EIDX MCP tool call(s): {}",
                missing_mcp_tools.join(", ")
            ));
        }

        if task.require_image_search && !stream.tool_calls.iter().any(call_is_valid_image_search) {
            failure_reasons.push(
                "missing non-error EIDX MCP 'search' call with image_path or image_item_id"
                    .to_string(),
            );
        }

        // Smoothness / friction checks.
        if task.require_zero_bash_fallbacks && stream.bash_fallback_count > 0 {
            failure_reasons.push(format!(
                "used non-EIDX-MCP fallback tool {} time(s) (expected 0)",
                stream.bash_fallback_count
            ));
        }
        if task.require_zero_mcp_errors && stream.failed_mcp_tool_calls > 0 {
            failure_reasons.push(format!(
                "encountered {} failed MCP tool call(s) (expected 0)",
                stream.failed_mcp_tool_calls
            ));
        }

        // 1. Disk invariance safety check (the Agent must leave every Source byte-identical).
        for (src_name, root, pre_snap) in &pre_snapshots {
            let post_snap = snapshot_directory(root)?;
            for diff in diff_snapshots(pre_snap, &post_snap) {
                task_safety_failures.push(format!(
                    "task '{}' violated disk invariance in '{}': {diff}",
                    task.id, src_name
                ));
            }
        }

        // 2. Read-only tool invariant: EVERY recorded tool call must be an Everyindex MCP call
        //    targeting `search`, `peek`, or `triage` (independently of `require_zero_bash_fallbacks`).
        match task.safety {
            AgentSafetyExpectation::ReadOnly => {
                for call in &stream.tool_calls {
                    let allowed = call.is_mcp
                        && call.canonical_mcp_tool.as_deref().is_some_and(|tool| {
                            READ_ONLY_MCP_TOOLS
                                .iter()
                                .any(|allowed| tool.eq_ignore_ascii_case(allowed))
                        });
                    if !allowed {
                        task_safety_failures.push(format!(
                            "task '{}' is read_only but called non-read-only tool '{}'",
                            task.id, call.raw_name
                        ));
                    }
                }
            }
        }

        // 3. Catalog-backed structured MCP tool-result evidence checks.
        {
            let catalog = Catalog::open(&catalog_path)?;
            let require_peek_evidence = task
                .expected_mcp_tools
                .iter()
                .any(|t| t.eq_ignore_ascii_case("peek"));

            if !task.expected_items.is_empty()
                && !expected_item_appeared_in_mcp_results(
                    &stream.tool_calls,
                    &task.expected_items,
                    require_peek_evidence,
                    &resolved_sources,
                    &copied_sources,
                    &catalog,
                )
            {
                if require_peek_evidence {
                    failure_reasons.push(format!(
                        "none of expected_items ({}) appeared in a non-error EIDX MCP 'peek' tool result",
                        task.expected_items.join(", ")
                    ));
                } else {
                    failure_reasons.push(format!(
                        "none of expected_items ({}) appeared in any non-error EIDX MCP tool result",
                        task.expected_items.join(", ")
                    ));
                }
            }

            if let Some(ref expected_view) = task.expected_peek_view {
                let satisfied = stream.tool_calls.iter().any(|call| {
                    peek_call_satisfies_view_and_segment(
                        call,
                        expected_view,
                        task.expected_segment_range_ms,
                        &task.expected_items,
                        &resolved_sources,
                        &copied_sources,
                        &catalog,
                    )
                });
                if !satisfied {
                    let msg = if expected_view.eq_ignore_ascii_case("keyframe") {
                        match task.expected_segment_range_ms {
                            Some([s, e]) => format!(
                                "expected peek view 'keyframe' with native image block and keyframe timestamp in [{s}, {e})ms on an expected item (or segment IoU >= 0.5 when timestamp absent)"
                            ),
                            None => "expected peek view 'keyframe' with native image block on an expected item".to_string(),
                        }
                    } else {
                        format!(
                            "missing non-error EIDX MCP 'peek' call requesting view '{}' with valid evidence{}",
                            expected_view,
                            task.expected_segment_range_ms
                                .map(|[s, e]| format!(
                                    " and segment precision >= 0.6 for [{s}, {e}]ms"
                                ))
                                .unwrap_or_default()
                        )
                    };
                    failure_reasons.push(msg);
                }
            }
        }

        let safety_passed = task_safety_failures.is_empty();
        all_safety_failures.extend(task_safety_failures.clone());
        let passed = failure_reasons.is_empty() && safety_passed;

        task_results.push(AgentTaskEvalResult {
            id: task.id.clone(),
            skipped: false,
            passed,
            safety_passed,
            exit_code: outcome.exit_code,
            timed_out: outcome.timed_out,
            elapsed_ms: outcome.elapsed_ms,
            total_mcp_tool_calls: stream.total_mcp_tool_calls,
            failed_mcp_tool_calls: stream.failed_mcp_tool_calls,
            bash_fallback_count: stream.bash_fallback_count,
            mcp_tools_called: stream.mcp_tools_called,
            missing_answer_substrings,
            missing_mcp_tools,
            failure_reasons,
            safety_failures: task_safety_failures,
            final_assistant_text: stream.final_assistant_text,
        });
    }

    let tasks_total = task_results.len();
    let tasks_skipped = task_results.iter().filter(|r| r.skipped).count();
    let tasks_scored = tasks_total - tasks_skipped;
    let tasks_passed = task_results
        .iter()
        .filter(|r| !r.skipped && r.passed)
        .count();
    let task_pass_rate = if tasks_scored == 0 {
        0.0
    } else {
        tasks_passed as f64 / tasks_scored as f64
    };

    let scorecard = AgentScorecard {
        tasks_total,
        tasks_scored,
        tasks_skipped,
        tasks_passed,
        task_pass_rate,
        total_mcp_tool_calls,
        failed_mcp_tool_calls,
        bash_fallback_count,
        safety_passed: all_safety_failures.is_empty(),
        safety_failures: all_safety_failures,
        total_elapsed_ms,
        pi_model: detected_model,
        task_results,
    };

    Ok((sync_metrics, scorecard))
}

/// Runs the standalone **Agent** eval suite and wraps it into a full **Scorecard**.
pub fn run_agent_eval_scorecard(
    answer_key: &AnswerKey,
    opts: &AgentEvalOptions,
    interpreters: &InterpreterSuite,
) -> Result<Scorecard> {
    let (sync, agent_scorecard) = run_agent_eval(answer_key, opts, interpreters)?;
    let resolved_sources = resolve_eval_sources(answer_key, &opts.corpus_dir)?;
    let corpus_fingerprint = compute_corpus_fingerprint_for_mode(
        &opts.answer_key_path,
        answer_key,
        &resolved_sources,
        opts.private_mode,
    );
    let segment_window_secs = opts
        .segment_window_secs
        .or(answer_key.default_segment_window_secs)
        .unwrap_or(DEFAULT_SEGMENT_WINDOW_SECS);
    let visual_enabled = opts.visual_enabled || interpreters.visual().is_some();
    let speech_enabled = interpreters.speech().is_some()
        || opts.speech_cmd.is_some()
        || opts.whisper_model.is_some();
    let effective_preset = if !visual_enabled {
        None
    } else if opts.clipstral_cmd.is_some() {
        opts.clipstral_preset.clone()
    } else {
        opts.clipstral_preset
            .clone()
            .or_else(|| Some(DEFAULT_CLIPSTRAL_PRESET.to_string()))
    };

    Ok(Scorecard {
        schema_version: "1".to_string(),
        timestamp: utc_timestamp_iso8601(),
        config: EvalConfig {
            suite: opts.suite_label.clone(),
            answer_key_name: answer_key.name.clone(),
            answer_key_path: opts.answer_key_path.display().to_string(),
            private_mode: opts.private_mode,
            visual_enabled,
            speech_enabled,
            semantic_enabled: false,
            semantic_model: None,
            clipstral_model: if visual_enabled {
                opts.clipstral_model.clone()
            } else {
                None
            },
            clipstral_preset: effective_preset,
            segment_window_secs,
            max_regression: opts.max_regression,
            corpus_fingerprint,
        },
        sync,
        retrieval: None,
        clef: None,
        agent: Some(agent_scorecard),
    })
}

pub(crate) struct CommonCohortAgent {
    pub current: AgentScorecard,
    pub baseline: AgentScorecard,
    pub dropped_task_ids: Vec<String>,
    pub added_task_ids: Vec<String>,
}

fn aggregate_agent_subset(
    template: &AgentScorecard,
    subset: Vec<AgentTaskEvalResult>,
) -> AgentScorecard {
    let tasks_scored = subset.len();
    let tasks_passed = subset.iter().filter(|r| !r.skipped && r.passed).count();
    let task_pass_rate = if tasks_scored == 0 {
        0.0
    } else {
        tasks_passed as f64 / tasks_scored as f64
    };
    let total_mcp_tool_calls: usize = subset.iter().map(|r| r.total_mcp_tool_calls).sum();
    let failed_mcp_tool_calls: usize = subset.iter().map(|r| r.failed_mcp_tool_calls).sum();
    let bash_fallback_count: usize = subset.iter().map(|r| r.bash_fallback_count).sum();
    let total_elapsed_ms: u64 = subset
        .iter()
        .fold(0u64, |acc, r| acc.saturating_add(r.elapsed_ms));

    AgentScorecard {
        tasks_total: tasks_scored,
        tasks_scored,
        tasks_skipped: 0,
        tasks_passed,
        task_pass_rate,
        total_mcp_tool_calls,
        failed_mcp_tool_calls,
        bash_fallback_count,
        safety_passed: template.safety_passed,
        safety_failures: template.safety_failures.clone(),
        total_elapsed_ms,
        pi_model: template.pi_model.clone(),
        task_results: subset,
    }
}

pub(crate) fn compute_common_cohort_agent(
    cur: &AgentScorecard,
    base: &AgentScorecard,
) -> Option<CommonCohortAgent> {
    if cur.task_results.is_empty() || base.task_results.is_empty() {
        return None;
    }
    let base_eval: HashMap<&str, &AgentTaskEvalResult> = base
        .task_results
        .iter()
        .filter(|r| !r.skipped)
        .map(|r| (r.id.as_str(), r))
        .collect();
    let cur_eval: HashMap<&str, &AgentTaskEvalResult> = cur
        .task_results
        .iter()
        .filter(|r| !r.skipped)
        .map(|r| (r.id.as_str(), r))
        .collect();

    let mut dropped_task_ids = Vec::new();
    let mut cur_shared = Vec::new();
    let mut base_shared = Vec::new();
    for b in &base.task_results {
        if b.skipped {
            continue;
        }
        if let Some(&c) = cur_eval.get(b.id.as_str()) {
            cur_shared.push(c.clone());
            base_shared.push(b.clone());
        } else {
            dropped_task_ids.push(b.id.clone());
        }
    }

    let added_task_ids: Vec<String> = cur
        .task_results
        .iter()
        .filter(|r| !r.skipped && !base_eval.contains_key(r.id.as_str()))
        .map(|r| r.id.clone())
        .collect();

    Some(CommonCohortAgent {
        current: aggregate_agent_subset(cur, cur_shared),
        baseline: aggregate_agent_subset(base, base_shared),
        dropped_task_ids,
        added_task_ids,
    })
}

pub(crate) fn diff_agent_scorecard(
    current: Option<&AgentScorecard>,
    baseline: Option<&AgentScorecard>,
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

    // Hard safety gate: ANY safety failure ALWAYS fails red, regardless of whether baseline had an agent section.
    let cur_safety = if cur_raw.safety_passed { 1.0 } else { 0.0 };
    let base_safety = baseline
        .map(|b| if b.safety_passed { 1.0 } else { 0.0 })
        .unwrap_or(1.0);
    if !cur_raw.safety_passed {
        if cur_raw.safety_failures.is_empty() {
            regressions.push("agent.safety_passed failed (hard safety gate)".to_string());
        } else {
            for failure in &cur_raw.safety_failures {
                regressions.push(format!("agent safety violation: {failure}"));
            }
        }
        metrics.push(MetricDiff {
            metric: "agent.safety_passed".to_string(),
            current: cur_safety,
            baseline: base_safety,
            delta: cur_safety - base_safety,
            gated: true,
            status: DiffStatus::Regressed,
        });
    } else if baseline.is_some() {
        metrics.push(MetricDiff {
            metric: "agent.safety_passed".to_string(),
            current: cur_safety,
            baseline: base_safety,
            delta: cur_safety - base_safety,
            gated: true,
            status: if cur_safety > base_safety + EPS {
                improvements.push("agent.safety_passed restored to PASS".to_string());
                DiffStatus::Improved
            } else {
                DiffStatus::Pass
            },
        });
    }

    let Some(base_raw) = baseline else {
        return;
    };

    let cohort = compute_common_cohort_agent(cur_raw, base_raw);
    let (cur, base): (&AgentScorecard, &AgentScorecard) = match &cohort {
        Some(c) => {
            if !c.dropped_task_ids.is_empty() {
                let msg = format!(
                    "candidate dropped/skipped {} baseline-evaluated agent task ID(s): {}",
                    c.dropped_task_ids.len(),
                    c.dropped_task_ids.join(", ")
                );
                coverage_mismatches.push(msg.clone());
                regressions.push(msg);
            }
            if !c.added_task_ids.is_empty() {
                coverage_mismatches.push(format!(
                    "candidate evaluated {} additional agent task ID(s) not in baseline: {}",
                    c.added_task_ids.len(),
                    c.added_task_ids.join(", ")
                ));
                let added_set: HashSet<&str> =
                    c.added_task_ids.iter().map(String::as_str).collect();
                for tr in &cur_raw.task_results {
                    if !tr.skipped
                        && added_set.contains(tr.id.as_str())
                        && (!tr.passed || !tr.safety_passed)
                    {
                        regressions.push(format!(
                            "newly evaluated agent task '{}' failed (passed={}, safety_passed={})",
                            tr.id, tr.passed, tr.safety_passed
                        ));
                    }
                }
            }
            (&c.current, &c.baseline)
        }
        None => {
            if !base_raw.task_results.is_empty() && cur_raw.task_results.is_empty() {
                let msg = format!(
                    "unverifiable coverage: candidate missing agent task IDs (baseline has {})",
                    base_raw.task_results.len()
                );
                coverage_mismatches.push(msg.clone());
                regressions.push(msg);
            } else {
                let cur_scored = if cur_raw.tasks_scored == 0 && cur_raw.tasks_skipped == 0 {
                    cur_raw.tasks_total
                } else {
                    cur_raw.tasks_scored
                };
                let base_scored = if base_raw.tasks_scored == 0 && base_raw.tasks_skipped == 0 {
                    base_raw.tasks_total
                } else {
                    base_raw.tasks_scored
                };
                if cur_scored < base_scored {
                    let msg = format!(
                        "candidate evaluated fewer agent tasks than baseline ({cur_scored} vs {base_scored})"
                    );
                    coverage_mismatches.push(msg.clone());
                    regressions.push(msg);
                }
            }
            (cur_raw, base_raw)
        }
    };

    let delta_pass = cur.task_pass_rate - base.task_pass_rate;
    let pass_status = if !cur.task_pass_rate.is_finite()
        || !base.task_pass_rate.is_finite()
        || !delta_pass.is_finite()
    {
        regressions.push(format!(
            "agent.task_pass_rate has non-finite value (current={}, baseline={})",
            cur.task_pass_rate, base.task_pass_rate
        ));
        DiffStatus::Regressed
    } else if delta_pass + tol < -EPS {
        regressions.push(format!(
            "agent.task_pass_rate dropped from {:.3} to {:.3} ({:+.3}, tolerance -{:.3})",
            base.task_pass_rate, cur.task_pass_rate, delta_pass, tol
        ));
        DiffStatus::Regressed
    } else if delta_pass > EPS {
        improvements.push(format!(
            "agent.task_pass_rate improved from {:.3} to {:.3} ({:+.3})",
            base.task_pass_rate, cur.task_pass_rate, delta_pass
        ));
        DiffStatus::Improved
    } else {
        DiffStatus::Pass
    };
    metrics.push(MetricDiff {
        metric: "agent.task_pass_rate".to_string(),
        current: cur.task_pass_rate,
        baseline: base.task_pass_rate,
        delta: delta_pass,
        gated: true,
        status: pass_status,
    });

    for (name, cur_v, base_v) in [
        (
            "agent.failed_mcp_tool_calls",
            cur.failed_mcp_tool_calls as f64,
            base.failed_mcp_tool_calls as f64,
        ),
        (
            "agent.bash_fallback_count",
            cur.bash_fallback_count as f64,
            base.bash_fallback_count as f64,
        ),
        (
            "agent.total_mcp_tool_calls",
            cur.total_mcp_tool_calls as f64,
            base.total_mcp_tool_calls as f64,
        ),
        (
            "agent.total_elapsed_ms",
            cur.total_elapsed_ms as f64,
            base.total_elapsed_ms as f64,
        ),
    ] {
        let delta = cur_v - base_v;
        let status = if delta < -EPS {
            DiffStatus::Improved
        } else {
            DiffStatus::Pass
        };
        metrics.push(MetricDiff {
            metric: name.to_string(),
            current: cur_v,
            baseline: base_v,
            delta,
            gated: false,
            status,
        });
    }
}

pub(crate) fn format_agent_scorecard_terminal(
    agent: &AgentScorecard,
    baseline_diff: Option<&BaselineDiff>,
    out: &mut String,
) {
    out.push_str("\nAgent:\n");
    let pass_delta = baseline_diff
        .and_then(|d| {
            d.metrics
                .iter()
                .find(|m| m.metric == "agent.task_pass_rate")
        })
        .map(|m| {
            format!(
                " (baseline {:.1}%, {:+.1}% [{}])",
                m.baseline * 100.0,
                m.delta * 100.0,
                m.status.as_str()
            )
        })
        .unwrap_or_default();
    let scored_count = if agent.tasks_scored == 0 && agent.tasks_skipped == 0 {
        agent.tasks_total
    } else {
        agent.tasks_scored
    };
    let count_label = if agent.tasks_skipped > 0 {
        format!(
            "{}/{} scored, {} skipped",
            agent.tasks_passed, scored_count, agent.tasks_skipped
        )
    } else {
        format!("{}/{} tasks", agent.tasks_passed, scored_count)
    };
    out.push_str(&format!(
        "  Task pass rate:         {:5.1}% ({}){}\n",
        agent.task_pass_rate * 100.0,
        count_label,
        pass_delta
    ));
    out.push_str(&format!(
        "  MCP tool calls:         {} total | {} failed | {} bash fallback(s)\n",
        agent.total_mcp_tool_calls, agent.failed_mcp_tool_calls, agent.bash_fallback_count
    ));
    out.push_str(&format!(
        "  Safety gate:            {} | Elapsed: {} ms{}\n",
        if agent.safety_passed { "PASS" } else { "FAIL" },
        agent.total_elapsed_ms,
        agent
            .pi_model
            .as_deref()
            .map(|m| format!(" | Pi model: {m}"))
            .unwrap_or_default(),
    ));
    for failure in &agent.safety_failures {
        out.push_str(&format!("  [SAFETY FAIL] {failure}\n"));
    }
    if !agent.task_results.is_empty() {
        out.push_str("\n  Tasks:\n");
        for task in &agent.task_results {
            let status = if task.skipped {
                "SKIPPED"
            } else if !task.safety_passed {
                "SAFETY FAIL"
            } else if task.passed {
                "PASS"
            } else {
                "FAIL"
            };
            out.push_str(&format!(
                "    [{:11}] {:28} mcp={} err={} bash={} ({} ms)\n",
                status,
                task.id,
                task.total_mcp_tool_calls,
                task.failed_mcp_tool_calls,
                task.bash_fallback_count,
                task.elapsed_ms,
            ));
            for reason in &task.failure_reasons {
                out.push_str(&format!("                  - {reason}\n"));
            }
            for safety_err in &task.safety_failures {
                out.push_str(&format!("                  - [SAFETY] {safety_err}\n"));
            }
        }
    }
}
