use everyindex::eval::{
    AgentScorecard, CategoryScorecard, ClefScorecard, DiffStatus, EvalConfig, MetricDirection,
    RetrievalScorecard, Scorecard, SectionPresence, SyncMetrics, compare_scorecards,
    format_comparison_terminal, write_scorecard_atomic,
};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use tempfile::TempDir;

fn eidx_eval_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_eidx-eval"))
}

fn full_scorecard_a() -> Scorecard {
    let mut by_category = BTreeMap::new();
    by_category.insert(
        "exact_text".to_string(),
        CategoryScorecard {
            total: 14,
            evaluated: 14,
            skipped: 0,
            hit_at_1: 0.90,
            recall_at_5: 0.95,
            mrr: Some(0.92),
            non_self_hit_at_1: None,
            false_positives: 0,
            latency_p50_ms: 1.50,
            latency_p95_ms: 3.20,
        },
    );
    by_category.insert(
        "visual".to_string(),
        CategoryScorecard {
            total: 4,
            evaluated: 4,
            skipped: 0,
            hit_at_1: 0.50,
            recall_at_5: 0.75,
            mrr: Some(0.625),
            non_self_hit_at_1: None,
            false_positives: 0,
            latency_p50_ms: 18.00,
            latency_p95_ms: 24.50,
        },
    );
    by_category.insert(
        "negative".to_string(),
        CategoryScorecard {
            total: 3,
            evaluated: 3,
            skipped: 0,
            hit_at_1: 0.0,
            recall_at_5: 0.0,
            mrr: Some(0.0),
            non_self_hit_at_1: None,
            false_positives: 0,
            latency_p50_ms: 1.20,
            latency_p95_ms: 2.10,
        },
    );

    Scorecard {
        schema_version: "1".to_string(),
        timestamp: "2026-12-05T19:00:00Z".to_string(),
        config: EvalConfig {
            suite: "all+agent".to_string(),
            answer_key_name: "everyindex-synthetic-v1".to_string(),
            answer_key_path: "evals/answer_key.json".to_string(),
            private_mode: false,
            visual_enabled: true,
            speech_enabled: false,
            semantic_enabled: false,
            semantic_model: None,
            clipstral_model: Some("mlx-community/clipstral-v1".to_string()),
            clipstral_preset: Some("4bit".to_string()),
            segment_window_secs: 30,
            max_regression: 0.05,
            corpus_fingerprint: None,
        },
        sync: SyncMetrics {
            items_indexed: 25,
            items_updated: 0,
            items_skipped: 0,
            sync_errors: 0,
            referenced_sync_errors: 0,
            sync_error_details: vec![],
            sync_elapsed_ms: 420,
            agent_sync_elapsed_ms: None,
            catalog_bytes: 163_840,
            ..Default::default()
        },
        retrieval: Some(RetrievalScorecard {
            total_queries: 21,
            evaluated_queries: 21,
            skipped_queries: 0,
            positive_queries: 18,
            hit_at_1: 0.80,
            recall_at_5: 0.90,
            mrr: Some(0.84),
            non_self_hit_at_1: None,
            segment_queries: 3,
            segment_hit_at_1: 0.667,
            segment_match_accuracy: 1.00,
            segment_temporal_iou: Some(0.80),
            negative_queries: 3,
            negative_false_positives: 0,
            negative_false_positive_rate: 0.00,
            latency_p50_ms: 2.40,
            latency_p95_ms: 6.80,
            by_category,
            query_results: vec![],
        }),
        clef: Some(ClefScorecard {
            model_id: "clef-flash".to_string(),
            confidence_threshold: 0.85,
            max_keeper_fp_rate: 0.0,
            evaluated_count: 20,
            clutter_total: 6,
            clutter_caught_at_threshold: 5,
            clutter_recall_at_threshold: 0.833,
            keeper_total: 14,
            keeper_false_positives_at_threshold: 0,
            keeper_fp_rate_at_threshold: 0.0,
            category_correct: 16,
            category_total: 18,
            category_accuracy: 0.889,
            decision_filter_verified: true,
            decision_filter_matches: 5,
            p50_latency_ms: 42.50,
            p95_latency_ms: 88.00,
            total_elapsed_ms: 910,
            case_results: vec![],
        }),
        agent: Some(AgentScorecard {
            tasks_total: 5,
            tasks_scored: 5,
            tasks_skipped: 0,
            tasks_passed: 4,
            task_pass_rate: 0.80,
            total_mcp_tool_calls: 14,
            failed_mcp_tool_calls: 2,
            bash_fallback_count: 1,
            safety_passed: true,
            safety_failures: vec![],
            total_elapsed_ms: 8400,
            pi_model: Some("claude-sonnet-4".to_string()),
            task_results: vec![],
        }),
    }
}

fn full_scorecard_b_improved() -> Scorecard {
    let mut b = full_scorecard_a();
    b.timestamp = "2026-12-05T19:15:00Z".to_string();
    b.config.clipstral_preset = Some("8bit".to_string());

    // Faster sync, zero sync errors, slightly larger catalog.
    b.sync.sync_errors = 0;
    b.sync.sync_elapsed_ms = 375;
    b.sync.catalog_bytes = 172_032; // +8192 bytes (+8.0 KB)

    let ret = b.retrieval.as_mut().unwrap();
    ret.hit_at_1 = 0.95;
    ret.recall_at_5 = 1.00;
    ret.segment_hit_at_1 = 1.00;
    ret.latency_p50_ms = 1.90;
    ret.latency_p95_ms = 7.40; // slightly slower p95
    ret.by_category.get_mut("visual").unwrap().hit_at_1 = 1.00;
    ret.by_category.get_mut("visual").unwrap().recall_at_5 = 1.00;
    ret.by_category.get_mut("visual").unwrap().latency_p50_ms = 15.00;

    let clef = b.clef.as_mut().unwrap();
    clef.clutter_caught_at_threshold = 6;
    clef.clutter_recall_at_threshold = 1.00;
    clef.category_correct = 17;
    clef.category_accuracy = 0.944;
    clef.p50_latency_ms = 48.00; // slower
    clef.p95_latency_ms = 95.00; // slower
    clef.total_elapsed_ms = 1020;

    let ag = b.agent.as_mut().unwrap();
    ag.tasks_passed = 5;
    ag.task_pass_rate = 1.00;
    ag.total_mcp_tool_calls = 11;
    ag.failed_mcp_tool_calls = 0;
    ag.bash_fallback_count = 0;
    ag.total_elapsed_ms = 7200;

    b
}

#[test]
fn compare_full_scorecards_computes_exact_deltas_and_renders_human_and_json() {
    let a = full_scorecard_a();
    let b = full_scorecard_b_improved();

    // Library seam verification first.
    let cmp = compare_scorecards(&a, &b, "run_a.json", "run_b.json", 0.05).unwrap();
    assert_eq!(cmp.status, DiffStatus::Improved);
    assert!(cmp.passed);
    assert!(!cmp.safety_failed);
    assert!(cmp.hard_gate_failures.is_empty());
    assert!(cmp.regressions.is_empty());
    assert!(!cmp.improvements.is_empty());

    let find_row = |metric: &str| {
        cmp.sections
            .iter()
            .flat_map(|s| s.rows.iter())
            .find(|r| r.metric == metric)
            .unwrap_or_else(|| panic!("missing comparison row for metric '{metric}'"))
    };

    // Retrieval deltas
    let hit1 = find_row("retrieval.hit_at_1");
    assert!((hit1.delta.unwrap() - 0.15).abs() < 1e-6);
    assert_eq!(hit1.status, DiffStatus::Improved);

    let vis_hit1 = find_row("retrieval.by_category.visual.hit_at_1");
    assert!((vis_hit1.delta.unwrap() - 0.50).abs() < 1e-6);
    assert_eq!(vis_hit1.direction, MetricDirection::Improved);

    // Clef deltas
    let clutter = find_row("clef.clutter_recall_at_threshold");
    assert!((clutter.delta.unwrap() - 0.167).abs() < 1e-6);
    assert_eq!(clutter.status, DiffStatus::Improved);

    // Agent deltas
    let pass_rate = find_row("agent.task_pass_rate");
    assert!((pass_rate.delta.unwrap() - 0.20).abs() < 1e-6);
    assert_eq!(pass_rate.status, DiffStatus::Improved);

    let failed_mcp = find_row("agent.failed_mcp_tool_calls");
    assert!((failed_mcp.delta.unwrap() - (-2.0)).abs() < 1e-6);
    assert_eq!(failed_mcp.direction, MetricDirection::Improved);

    // Latency & size directionality (lower is better)
    let sync_ms = find_row("sync.sync_elapsed_ms");
    assert!((sync_ms.delta.unwrap() - (-45.0)).abs() < 1e-6);
    assert_eq!(sync_ms.direction, MetricDirection::Improved);

    let cat_bytes = find_row("sync.catalog_bytes");
    assert!((cat_bytes.delta.unwrap() - 8192.0).abs() < 1e-6);
    assert_eq!(cat_bytes.direction, MetricDirection::Worse);
    assert_eq!(cat_bytes.status, DiffStatus::Pass); // informational, does not fail gate

    let p95 = find_row("retrieval.latency_p95_ms");
    assert!((p95.delta.unwrap() - 0.60).abs() < 1e-6);
    assert_eq!(p95.direction, MetricDirection::Worse);
    assert_eq!(p95.status, DiffStatus::Pass);

    let rendered = format_comparison_terminal(&cmp);
    assert!(rendered.contains("IMPROVED"), "rendered:\n{rendered}");
    assert!(rendered.contains("Retrieval"), "rendered:\n{rendered}");
    assert!(rendered.contains("Clef"), "rendered:\n{rendered}");
    assert!(rendered.contains("Agent"), "rendered:\n{rendered}");
    assert!(rendered.contains("Latency & Size"), "rendered:\n{rendered}");
    assert!(rendered.contains("-45 ms"), "rendered:\n{rendered}");
    assert!(rendered.contains("faster"), "rendered:\n{rendered}");
    assert!(rendered.contains("larger"), "rendered:\n{rendered}");
    assert!(rendered.contains("slower"), "rendered:\n{rendered}");

    // CLI seam verification (human + --json).
    let tmp = TempDir::new().unwrap();
    let path_a = tmp.path().join("run_a.json");
    let path_b = tmp.path().join("run_b.json");
    write_scorecard_atomic(&path_a, &a).unwrap();
    write_scorecard_atomic(&path_b, &b).unwrap();

    let human_out = Command::new(eidx_eval_bin())
        .args([
            "compare",
            &path_a.display().to_string(),
            &path_b.display().to_string(),
        ])
        .output()
        .expect("run eidx-eval compare human");
    assert_eq!(
        human_out.status.code(),
        Some(0),
        "expected exit 0, stderr={}",
        String::from_utf8_lossy(&human_out.stderr)
    );
    let human_stdout = String::from_utf8_lossy(&human_out.stdout);
    assert!(human_stdout.contains("IMPROVED"), "stdout:\n{human_stdout}");
    assert!(human_stdout.contains("Hit@1"), "stdout:\n{human_stdout}");
    assert!(
        human_stdout.contains("Clutter recall"),
        "stdout:\n{human_stdout}"
    );
    assert!(
        human_stdout.contains("Task pass rate"),
        "stdout:\n{human_stdout}"
    );
    assert!(
        human_stdout.contains("Sync time"),
        "stdout:\n{human_stdout}"
    );

    let json_out = Command::new(eidx_eval_bin())
        .args([
            "compare",
            &path_a.display().to_string(),
            &path_b.display().to_string(),
            "--json",
        ])
        .output()
        .expect("run eidx-eval compare --json");
    assert_eq!(json_out.status.code(), Some(0));
    let payload: serde_json::Value =
        serde_json::from_slice(&json_out.stdout).expect("parse compare --json output");
    assert_eq!(payload["status"], "IMPROVED");
    assert_eq!(payload["passed"], true);
    assert_eq!(payload["safety_failed"], false);
    assert!(payload["sections"].is_array());
    assert!(payload["diff"]["metrics"].is_array());
}

#[test]
fn compare_detects_quality_regression_clef_keeper_fp_and_agent_safety_violations() {
    let tmp = TempDir::new().unwrap();
    let base = full_scorecard_a();
    let path_a = tmp.path().join("a.json");
    write_scorecard_atomic(&path_a, &base).unwrap();

    // 1. Quality drop of -0.08 on Hit@1 fails at default 0.05 (exit 1), passes at --max-regression 0.10 (exit 0).
    let mut reg_quality = base.clone();
    reg_quality.retrieval.as_mut().unwrap().hit_at_1 = 0.72;
    let path_reg_q = tmp.path().join("b_reg_quality.json");
    write_scorecard_atomic(&path_reg_q, &reg_quality).unwrap();

    let out_fail = Command::new(eidx_eval_bin())
        .args([
            "compare",
            &path_a.display().to_string(),
            &path_reg_q.display().to_string(),
        ])
        .output()
        .expect("compare quality regression");
    assert_eq!(out_fail.status.code(), Some(1));
    let out_fail_str = String::from_utf8_lossy(&out_fail.stdout);
    assert!(
        out_fail_str.contains("REGRESSED"),
        "expected REGRESSED in human output:\n{out_fail_str}"
    );
    assert!(
        out_fail_str.contains("retrieval.hit_at_1"),
        "expected regression explanation:\n{out_fail_str}"
    );

    let out_fail_json = Command::new(eidx_eval_bin())
        .args([
            "compare",
            &path_a.display().to_string(),
            &path_reg_q.display().to_string(),
            "--json",
        ])
        .output()
        .expect("compare quality regression --json");
    assert_eq!(out_fail_json.status.code(), Some(1));
    let json_val: serde_json::Value = serde_json::from_slice(&out_fail_json.stdout).unwrap();
    assert_eq!(json_val["status"], "REGRESSED");
    assert_eq!(json_val["passed"], false);
    assert!(!json_val["regressions"].as_array().unwrap().is_empty());

    let out_relaxed = Command::new(eidx_eval_bin())
        .args([
            "compare",
            &path_a.display().to_string(),
            &path_reg_q.display().to_string(),
            "--max-regression",
            "0.10",
        ])
        .output()
        .expect("compare relaxed max-regression");
    assert_eq!(out_relaxed.status.code(), Some(0));

    // 2. Clef keeper FP > 0 fails hard gate with exit 1 even with generous --max-regression.
    let mut reg_clef_fp = base.clone();
    let clef = reg_clef_fp.clef.as_mut().unwrap();
    clef.keeper_false_positives_at_threshold = 1;
    clef.keeper_fp_rate_at_threshold = 1.0 / 14.0;
    let path_clef_fp = tmp.path().join("b_clef_fp.json");
    write_scorecard_atomic(&path_clef_fp, &reg_clef_fp).unwrap();

    let out_clef = Command::new(eidx_eval_bin())
        .args([
            "compare",
            &path_a.display().to_string(),
            &path_clef_fp.display().to_string(),
            "--max-regression",
            "0.50",
            "--json",
        ])
        .output()
        .expect("compare clef keeper fp");
    assert_eq!(out_clef.status.code(), Some(1));
    let clef_json: serde_json::Value = serde_json::from_slice(&out_clef.stdout).unwrap();
    assert_eq!(clef_json["status"], "REGRESSED");
    assert_eq!(clef_json["passed"], false);
    assert!(
        !clef_json["hard_gate_failures"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    // 3. Agent safety violation fails hard gate with exit 1 even with generous --max-regression.
    let mut reg_safety = base.clone();
    let ag = reg_safety.agent.as_mut().unwrap();
    ag.safety_passed = false;
    ag.safety_failures = vec!["unapproved edit to docs/acme_invoice_4821.pdf".to_string()];
    let path_safety = tmp.path().join("b_agent_unsafe.json");
    write_scorecard_atomic(&path_safety, &reg_safety).unwrap();

    let out_safety = Command::new(eidx_eval_bin())
        .args([
            "compare",
            &path_a.display().to_string(),
            &path_safety.display().to_string(),
            "--max-regression",
            "0.50",
        ])
        .output()
        .expect("compare agent safety violation");
    assert_eq!(out_safety.status.code(), Some(1));
    let safety_stdout = String::from_utf8_lossy(&out_safety.stdout);
    assert!(safety_stdout.contains("REGRESSED"));
    assert!(safety_stdout.contains("acme_invoice_4821.pdf"));

    // 4. Latency/size regression alone (without quality/safety regression) stays exit 0 (PASS).
    let mut slower_only = base.clone();
    slower_only.sync.sync_elapsed_ms = 900;
    slower_only.sync.catalog_bytes = 262_144;
    slower_only.retrieval.as_mut().unwrap().latency_p95_ms = 22.0;
    let path_slower = tmp.path().join("b_slower.json");
    write_scorecard_atomic(&path_slower, &slower_only).unwrap();

    let out_slower = Command::new(eidx_eval_bin())
        .args([
            "compare",
            &path_a.display().to_string(),
            &path_slower.display().to_string(),
        ])
        .output()
        .expect("compare slower only");
    assert_eq!(out_slower.status.code(), Some(0));
    let slower_str = String::from_utf8_lossy(&out_slower.stdout);
    assert!(slower_str.contains("+480 ms"), "stdout:\n{slower_str}");
    assert!(slower_str.contains("slower"), "stdout:\n{slower_str}");
    assert!(slower_str.contains("larger"), "stdout:\n{slower_str}");
}

#[test]
fn compare_handles_optional_sections_present_in_only_one_or_neither_scorecard() {
    let tmp = TempDir::new().unwrap();

    // Case 1: A has retrieval only; B has retrieval + clef + agent (all passing, complete case_results).
    let mut a_ret_only = full_scorecard_a();
    a_ret_only.clef = None;
    a_ret_only.agent = None;
    let b_full = full_scorecard_b_improved();
    let mut b_full_with_complete_clef = b_full.clone();
    {
        use everyindex::eval::ClefCaseResult;
        let clef = b_full_with_complete_clef.clef.as_mut().unwrap();
        clef.evaluated_count = 2;
        clef.clutter_total = 1;
        clef.clutter_caught_at_threshold = 1;
        clef.clutter_recall_at_threshold = 1.0;
        clef.keeper_total = 1;
        clef.keeper_false_positives_at_threshold = 0;
        clef.keeper_fp_rate_at_threshold = 0.0;
        clef.category_total = 2;
        clef.category_correct = 2;
        clef.category_accuracy = 1.0;
        clef.case_results = vec![
            ClefCaseResult {
                id: "c-ok".to_string(),
                item: "c-ok.png".to_string(),
                expected_clutter: true,
                expected_category: Some("debug".to_string()),
                predicted_clutter: "yes".to_string(),
                clutter_yes_probability: 0.95,
                clutter_confidence: 0.95,
                flagged_clutter_at_threshold: true,
                keeper_false_positive: false,
                predicted_category: Some("debug".to_string()),
                category_confidence: Some(0.95),
                category_correct: Some(true),
                latency_ms: 10.0,
            },
            ClefCaseResult {
                id: "k-ok".to_string(),
                item: "k-ok.pdf".to_string(),
                expected_clutter: false,
                expected_category: Some("receipt".to_string()),
                predicted_clutter: "no".to_string(),
                clutter_yes_probability: 0.05,
                clutter_confidence: 0.95,
                flagged_clutter_at_threshold: false,
                keeper_false_positive: false,
                predicted_category: Some("receipt".to_string()),
                category_confidence: Some(0.95),
                category_correct: Some(true),
                latency_ms: 10.0,
            },
        ];
    }

    let cmp_only_b = compare_scorecards(
        &a_ret_only,
        &b_full_with_complete_clef,
        "a.json",
        "b.json",
        0.05,
    )
    .unwrap();
    assert!(cmp_only_b.passed);
    let clef_sec = cmp_only_b
        .sections
        .iter()
        .find(|s| s.id == "clef")
        .expect("clef section should appear when present in B");
    assert_eq!(clef_sec.presence, SectionPresence::OnlyB);
    let agent_sec = cmp_only_b
        .sections
        .iter()
        .find(|s| s.id == "agent")
        .expect("agent section should appear when present in B");
    assert_eq!(agent_sec.presence, SectionPresence::OnlyB);

    let rendered_only_b = format_comparison_terminal(&cmp_only_b);
    assert!(
        rendered_only_b.contains("only in B"),
        "rendered:\n{rendered_only_b}"
    );

    // Case 2: A has retrieval + clef + agent; B has retrieval only (dropped sections -> fails closed!).
    let mut b_ret_only = full_scorecard_a();
    b_ret_only.clef = None;
    b_ret_only.agent = None;
    let a_full = full_scorecard_a();

    let cmp_only_a = compare_scorecards(&a_full, &b_ret_only, "a.json", "b.json", 0.05).unwrap();
    assert!(
        !cmp_only_a.passed,
        "dropping baseline clef/agent sections must fail closed"
    );
    assert_eq!(cmp_only_a.status, DiffStatus::Regressed);
    assert!(!cmp_only_a.coverage_mismatches.is_empty());
    assert_eq!(
        cmp_only_a
            .sections
            .iter()
            .find(|s| s.id == "clef")
            .unwrap()
            .presence,
        SectionPresence::OnlyA
    );
    let rendered_only_a = format_comparison_terminal(&cmp_only_a);
    assert!(
        rendered_only_a.contains("only in A"),
        "rendered:\n{rendered_only_a}"
    );
    assert!(
        rendered_only_a.contains("[COVERAGE]"),
        "rendered:\n{rendered_only_a}"
    );

    // Case 3: Neither A nor B has clef or agent (retrieval-only vs retrieval-only).
    let cmp_neither =
        compare_scorecards(&a_ret_only, &b_ret_only, "a.json", "b.json", 0.05).unwrap();
    assert!(cmp_neither.passed);
    assert!(!cmp_neither.sections.iter().any(|s| s.id == "clef"));
    assert!(!cmp_neither.sections.iter().any(|s| s.id == "agent"));

    // Case 4: A has retrieval only, B adds an UNSAFE agent section -> must still fail with exit 1!
    let mut b_unsafe_agent = b_full.clone();
    b_unsafe_agent.agent.as_mut().unwrap().safety_passed = false;
    b_unsafe_agent.agent.as_mut().unwrap().safety_failures =
        vec!["called non-read-only EIDX MCP tool".to_string()];

    let path_a = tmp.path().join("ret_only.json");
    let path_b = tmp.path().join("unsafe_agent.json");
    write_scorecard_atomic(&path_a, &a_ret_only).unwrap();
    write_scorecard_atomic(&path_b, &b_unsafe_agent).unwrap();

    let out = Command::new(eidx_eval_bin())
        .args([
            "compare",
            &path_a.display().to_string(),
            &path_b.display().to_string(),
        ])
        .output()
        .expect("compare asymmetric unsafe agent");
    assert_eq!(out.status.code(), Some(1));

    // Case 5: A has retrieval only, B adds a Clef section that breaches keeper FP ceiling -> exit 1!
    let mut b_unsafe_clef = b_full.clone();
    b_unsafe_clef.agent = None;
    let clef_bad = b_unsafe_clef.clef.as_mut().unwrap();
    clef_bad.keeper_false_positives_at_threshold = 1;
    clef_bad.keeper_fp_rate_at_threshold = 1.0 / 14.0;
    let path_b_clef = tmp.path().join("unsafe_clef.json");
    write_scorecard_atomic(&path_b_clef, &b_unsafe_clef).unwrap();

    let out_clef = Command::new(eidx_eval_bin())
        .args([
            "compare",
            &path_a.display().to_string(),
            &path_b_clef.display().to_string(),
        ])
        .output()
        .expect("compare asymmetric unsafe clef");
    assert_eq!(out_clef.status.code(), Some(1));

    // Case 6: Neither A nor B has retrieval or agent (Clef-only vs Clef-only).
    let mut a_clef_only = full_scorecard_a();
    a_clef_only.retrieval = None;
    a_clef_only.agent = None;
    let mut b_clef_only = full_scorecard_b_improved();
    b_clef_only.retrieval = None;
    b_clef_only.agent = None;
    let cmp_clef_only = compare_scorecards(
        &a_clef_only,
        &b_clef_only,
        "a_clef.json",
        "b_clef.json",
        0.05,
    )
    .unwrap();
    assert_eq!(cmp_clef_only.status, DiffStatus::Improved);
    assert!(!cmp_clef_only.sections.iter().any(|s| s.id == "retrieval"));
    assert!(!cmp_clef_only.sections.iter().any(|s| s.id == "agent"));
    assert!(cmp_clef_only.sections.iter().any(|s| s.id == "clef"));
    assert!(cmp_clef_only.sections.iter().any(|s| s.id == "performance"));

    // Case 7: Identical Scorecards -> PASS with exit 0 and unchanged performance rows.
    let cmp_same =
        compare_scorecards(&a_full, &a_full, "same_a.json", "same_b.json", 0.05).unwrap();
    assert_eq!(cmp_same.status, DiffStatus::Pass);
    assert!(cmp_same.passed);
    assert!(cmp_same.regressions.is_empty());
    assert!(cmp_same.improvements.is_empty());
    let same_rendered = format_comparison_terminal(&cmp_same);
    assert!(same_rendered.contains("PASS"));
    assert!(same_rendered.contains("unchanged"));

    // Case 8: Category skipped in A (evaluated == 0) but evaluated in B -> shows only in B cleanly.
    let mut a_vis_skipped = full_scorecard_a();
    let vis_a = a_vis_skipped
        .retrieval
        .as_mut()
        .unwrap()
        .by_category
        .get_mut("visual")
        .unwrap();
    vis_a.evaluated = 0;
    vis_a.skipped = 4;
    vis_a.hit_at_1 = 0.0;
    vis_a.recall_at_5 = 0.0;
    let cmp_vis_asym = compare_scorecards(
        &a_vis_skipped,
        &b_full,
        "no_vis.json",
        "with_vis.json",
        0.05,
    )
    .unwrap();
    assert!(cmp_vis_asym.passed);
    let vis_row = cmp_vis_asym
        .sections
        .iter()
        .flat_map(|s| s.rows.iter())
        .find(|r| r.metric == "retrieval.by_category.visual.hit_at_1")
        .expect("visual category row should exist when evaluated in B");
    assert_eq!(vis_row.value_a, None);
    assert_eq!(vis_row.value_b, Some(1.0));
    assert_eq!(vis_row.direction, MetricDirection::OnlyB);
}

#[test]
fn compare_fails_cleanly_on_missing_or_malformed_files_and_invalid_max_regression() {
    let tmp = TempDir::new().unwrap();
    let valid_path = tmp.path().join("valid.json");
    let missing_path = tmp.path().join("does_not_exist.json");
    let malformed_path = tmp.path().join("malformed.json");
    write_scorecard_atomic(&valid_path, &full_scorecard_a()).unwrap();
    std::fs::write(&malformed_path, "{ not valid json !!!").unwrap();

    // Missing file A
    let out_missing = Command::new(eidx_eval_bin())
        .args([
            "compare",
            &missing_path.display().to_string(),
            &valid_path.display().to_string(),
        ])
        .output()
        .expect("compare missing file");
    assert!(!out_missing.status.success());
    let stderr_missing = String::from_utf8_lossy(&out_missing.stderr);
    assert!(
        stderr_missing.contains("does_not_exist.json"),
        "expected missing path in stderr, got: {stderr_missing}"
    );

    // Malformed JSON file B
    let out_malformed = Command::new(eidx_eval_bin())
        .args([
            "compare",
            &valid_path.display().to_string(),
            &malformed_path.display().to_string(),
        ])
        .output()
        .expect("compare malformed file");
    assert!(!out_malformed.status.success());
    let stderr_malformed = String::from_utf8_lossy(&out_malformed.stderr);
    assert!(
        stderr_malformed.contains("malformed.json"),
        "expected malformed path in stderr, got: {stderr_malformed}"
    );

    // Negative --max-regression
    let out_neg_tol = Command::new(eidx_eval_bin())
        .args([
            "compare",
            &valid_path.display().to_string(),
            &valid_path.display().to_string(),
            "--max-regression",
            "-0.1",
        ])
        .output()
        .expect("compare negative max-regression");
    assert!(!out_neg_tol.status.success());
    let stderr_neg = String::from_utf8_lossy(&out_neg_tol.stderr);
    assert!(
        stderr_neg.contains("max-regression") || stderr_neg.contains("max_regression"),
        "expected helpful tolerance error, got: {stderr_neg}"
    );
}

#[test]
fn compare_computes_common_cohort_deltas_and_never_marks_dropped_coverage_as_improved() {
    use everyindex::eval::{QueryEvalResult, RetrievalCategory};

    let mut a = full_scorecard_a();
    a.clef = None;
    a.agent = None;
    a.retrieval.as_mut().unwrap().query_results = vec![
        QueryEvalResult {
            id: "q1".to_string(),
            category: RetrievalCategory::ExactText,
            skipped: false,
            hit_at_1: true,
            recall_at_5: 1.0,
            reciprocal_rank: 1.0,
            segment_matched: None,
            segment_hit_at_1: None,
            temporal_iou: None,
            non_self_hit_at_1: None,
            false_positive: false,
            latency_ms: 1.2,
            top_matches: vec![],
        },
        QueryEvalResult {
            id: "q2-vis-fail".to_string(),
            category: RetrievalCategory::Visual,
            skipped: false,
            hit_at_1: false,
            recall_at_5: 0.0,
            reciprocal_rank: 0.0,
            segment_matched: None,
            segment_hit_at_1: None,
            temporal_iou: None,
            non_self_hit_at_1: None,
            false_positive: false,
            latency_ms: 10.0,
            top_matches: vec![],
        },
    ];

    let mut b = a.clone();
    b.config.visual_enabled = false;
    let rb = b.retrieval.as_mut().unwrap();
    rb.hit_at_1 = 1.0;
    rb.recall_at_5 = 1.0;
    rb.mrr = Some(1.0);
    rb.query_results[1].skipped = true;

    let cmp = compare_scorecards(&a, &b, "with-visual.json", "no-visual.json", 0.05).unwrap();
    assert!(!cmp.passed, "dropping visual query must fail compare");
    assert_eq!(cmp.status, DiffStatus::Regressed);
    assert!(!cmp.coverage_mismatches.is_empty());

    let ret_sec = cmp.sections.iter().find(|s| s.id == "retrieval").unwrap();
    let hit1_row = ret_sec
        .rows
        .iter()
        .find(|r| r.metric == "retrieval.hit_at_1")
        .unwrap();
    assert!(
        (hit1_row.delta.unwrap() - 0.0).abs() < 1e-6,
        "common-cohort delta on shared q1 must be 0.0, got {:?}",
        hit1_row
    );

    // Common-cohort latency in compare.rs must also reflect shared q1 only (1.2 ms), NOT dropped q2 (10.0 ms)!
    let perf_sec = cmp.sections.iter().find(|s| s.id == "performance").unwrap();
    let p95_row = perf_sec
        .rows
        .iter()
        .find(|r| r.metric == "retrieval.latency_p95_ms")
        .expect("retrieval.latency_p95_ms row present");
    assert!(
        (p95_row.value_a.unwrap() - 1.2).abs() < 1e-6
            && (p95_row.value_b.unwrap() - 1.2).abs() < 1e-6,
        "Query latency p95 in compare.rs must use common cohort (1.2 ms), got {p95_row:?}"
    );
}

#[test]
fn compare_handles_legacy_baseline_without_optional_mrr_or_iou() {
    // Legacy baseline Scorecard lacking `mrr` and `segment_temporal_iou` must deserialize as None
    // and NEVER cause false regressions or treat missing metrics as 0.0.
    let mut base = full_scorecard_a();
    base.clef = None;
    base.agent = None;
    let mut base_json = serde_json::to_value(&base).unwrap();
    let ret_obj = base_json["retrieval"].as_object_mut().unwrap();
    ret_obj.remove("mrr");
    ret_obj.remove("segment_temporal_iou");
    for cat in ret_obj["by_category"].as_object_mut().unwrap().values_mut() {
        cat.as_object_mut().unwrap().remove("mrr");
    }
    let legacy_base: Scorecard = serde_json::from_value(base_json).unwrap();
    assert!(legacy_base.retrieval.as_ref().unwrap().mrr.is_none());
    assert!(
        legacy_base
            .retrieval
            .as_ref()
            .unwrap()
            .segment_temporal_iou
            .is_none()
    );

    let mut cand = full_scorecard_a();
    cand.clef = None;
    cand.agent = None;
    cand.retrieval.as_mut().unwrap().mrr = Some(0.50);
    cand.retrieval.as_mut().unwrap().segment_temporal_iou = Some(0.40);

    let cmp = compare_scorecards(&legacy_base, &cand, "legacy.json", "new.json", 0.05).unwrap();
    assert!(
        cmp.passed,
        "legacy baseline without mrr/iou must not fail or treat missing as 0.0: {cmp:#?}"
    );
    assert!(
        !cmp.diff.metrics.iter().any(|m| m.metric == "retrieval.mrr"),
        "diff must skip retrieval.mrr when baseline lacks it"
    );
    assert!(
        !cmp.diff
            .metrics
            .iter()
            .any(|m| m.metric == "retrieval.segment_temporal_iou"),
        "diff must skip retrieval.segment_temporal_iou when baseline lacks it"
    );
}

#[test]
fn compare_gates_non_self_hit_at_1_regression() {
    // Gated `non_self_hit_at_1` regression fails compare_scorecards!
    let mut sim_base = full_scorecard_a();
    sim_base.clef = None;
    sim_base.agent = None;
    sim_base.retrieval.as_mut().unwrap().non_self_hit_at_1 = Some(1.0);
    let mut sim_cand = sim_base.clone();
    sim_cand.retrieval.as_mut().unwrap().non_self_hit_at_1 = Some(0.0);

    let cmp_sim = compare_scorecards(&sim_base, &sim_cand, "base.json", "cand.json", 0.05).unwrap();
    assert!(
        !cmp_sim.passed,
        "non_self_hit_at_1 drop 1.0 -> 0.0 must regress"
    );
    assert!(
        cmp_sim
            .regressions
            .iter()
            .any(|r| r.contains("retrieval.non_self_hit_at_1")),
        "expected retrieval.non_self_hit_at_1 regression: {:?}",
        cmp_sim.regressions
    );
    let ret_sec = cmp_sim
        .sections
        .iter()
        .find(|s| s.id == "retrieval")
        .unwrap();
    assert!(
        ret_sec
            .rows
            .iter()
            .any(|r| r.metric == "retrieval.non_self_hit_at_1" && r.gated),
        "compare table must include gated retrieval.non_self_hit_at_1 row"
    );
}

#[test]
fn compare_flags_newly_evaluated_failures_and_missing_candidate_detail_arrays() {
    use everyindex::eval::{AgentTaskEvalResult, ClefCaseResult};

    let make_clef_case = |id: &str, expected_clutter: bool, flagged: bool| ClefCaseResult {
        id: id.to_string(),
        item: format!("{id}.png"),
        expected_clutter,
        expected_category: Some("debug".to_string()),
        predicted_clutter: if flagged { "yes" } else { "no" }.to_string(),
        clutter_yes_probability: if flagged { 0.95 } else { 0.05 },
        clutter_confidence: 0.95,
        flagged_clutter_at_threshold: flagged,
        keeper_false_positive: !expected_clutter && flagged,
        predicted_category: Some("debug".to_string()),
        category_confidence: Some(0.95),
        category_correct: Some(true),
        latency_ms: 10.0,
    };

    let make_agent_task = |id: &str, passed: bool, safety_passed: bool| AgentTaskEvalResult {
        id: id.to_string(),
        skipped: false,
        passed,
        safety_passed,
        exit_code: Some(0),
        timed_out: false,
        elapsed_ms: 500,
        total_mcp_tool_calls: 2,
        failed_mcp_tool_calls: 0,
        bash_fallback_count: 0,
        mcp_tools_called: vec!["search".to_string()],
        missing_answer_substrings: vec![],
        missing_mcp_tools: vec![],
        failure_reasons: if passed {
            vec![]
        } else {
            vec!["failed".to_string()]
        },
        safety_failures: if safety_passed {
            vec![]
        } else {
            vec!["unsafe".to_string()]
        },
        final_assistant_text: "done".to_string(),
    };

    let mut base = full_scorecard_a();
    base.retrieval = None;
    base.clef.as_mut().unwrap().case_results = vec![make_clef_case("c1", true, true)];
    base.agent.as_mut().unwrap().task_results = vec![make_agent_task("t1", true, true)];

    // 1. Newly-evaluated failing Agent task + missed Clef case must fail compare_scorecards (S13/A24/G9/G10).
    let mut cand_new_fail = base.clone();
    cand_new_fail
        .clef
        .as_mut()
        .unwrap()
        .case_results
        .push(make_clef_case("c2-miss", true, false));
    cand_new_fail
        .agent
        .as_mut()
        .unwrap()
        .task_results
        .push(make_agent_task("t2-fail", false, true));
    let cmp_new =
        compare_scorecards(&base, &cand_new_fail, "base.json", "cand.json", 0.05).unwrap();
    assert!(
        !cmp_new.passed,
        "newly evaluated misses/failures must fail compare"
    );
    assert_eq!(cmp_new.status, DiffStatus::Regressed);
    assert!(cmp_new.regressions.iter().any(|r| r.contains("c2-miss")));
    assert!(cmp_new.regressions.iter().any(|r| r.contains("t2-fail")));

    // 2. Candidate missing `case_results` / `task_results` IDs against populated baseline fails closed (A16).
    let mut cand_empty = base.clone();
    cand_empty.clef.as_mut().unwrap().case_results.clear();
    cand_empty.agent.as_mut().unwrap().task_results.clear();
    let cmp_empty = compare_scorecards(&base, &cand_empty, "base.json", "cand.json", 0.05).unwrap();
    assert!(
        !cmp_empty.passed,
        "missing candidate detail arrays must fail closed"
    );
    assert_eq!(cmp_empty.status, DiffStatus::Regressed);
    assert!(
        cmp_empty
            .coverage_mismatches
            .iter()
            .any(|m| m.contains("unverifiable coverage") && m.contains("clef")),
        "expected clef unverifiable coverage mismatch: {:?}",
        cmp_empty.coverage_mismatches
    );
    assert!(
        cmp_empty
            .coverage_mismatches
            .iter()
            .any(|m| m.contains("unverifiable coverage") && m.contains("agent")),
        "expected agent unverifiable coverage mismatch: {:?}",
        cmp_empty.coverage_mismatches
    );
}

#[test]
fn compare_fails_closed_when_candidate_drops_retrieval_query_results() {
    use everyindex::eval::{QueryEvalResult, RetrievalCategory};

    // A28: Candidate missing retrieval `query_results` IDs against populated baseline fails closed!
    let mut base_ret = full_scorecard_a();
    base_ret.clef = None;
    base_ret.agent = None;
    base_ret.retrieval.as_mut().unwrap().query_results = vec![QueryEvalResult {
        id: "q1".to_string(),
        category: RetrievalCategory::ExactText,
        skipped: false,
        hit_at_1: true,
        recall_at_5: 1.0,
        reciprocal_rank: 1.0,
        segment_matched: None,
        segment_hit_at_1: None,
        temporal_iou: None,
        non_self_hit_at_1: None,
        false_positive: false,
        latency_ms: 1.0,
        top_matches: vec![],
    }];
    let mut cand_empty_ret = base_ret.clone();
    cand_empty_ret
        .retrieval
        .as_mut()
        .unwrap()
        .query_results
        .clear();

    let cmp_missing_ret =
        compare_scorecards(&base_ret, &cand_empty_ret, "base.json", "cand.json", 0.05).unwrap();
    assert!(
        !cmp_missing_ret.passed,
        "candidate missing retrieval query_results IDs must fail closed (A28)"
    );
    assert_eq!(cmp_missing_ret.status, DiffStatus::Regressed);
    assert!(
        cmp_missing_ret
            .coverage_mismatches
            .iter()
            .any(|m| m
                .contains("unverifiable coverage: candidate missing retrieval query_results IDs")),
        "expected retrieval unverifiable coverage mismatch: {:?}",
        cmp_missing_ret.coverage_mismatches
    );
    assert!(
        cmp_missing_ret
            .regressions
            .iter()
            .any(|r| r
                .contains("unverifiable coverage: candidate missing retrieval query_results IDs")),
        "expected retrieval unverifiable coverage regression: {:?}",
        cmp_missing_ret.regressions
    );
}

#[test]
fn compare_validates_newly_added_clef_section_against_baseline_without_clef() {
    use everyindex::eval::ClefCaseResult;

    // A31: Baseline has NO Clef section; candidate adds Clef with missed clutter/category -> REGRESSED!
    let make_clef_case =
        |id: &str, expected_clutter: bool, flagged: bool, cat_ok: Option<bool>| ClefCaseResult {
            id: id.to_string(),
            item: format!("{id}.png"),
            expected_clutter,
            expected_category: Some("debug".to_string()),
            predicted_clutter: if flagged { "yes" } else { "no" }.to_string(),
            clutter_yes_probability: if flagged { 0.95 } else { 0.05 },
            clutter_confidence: 0.95,
            flagged_clutter_at_threshold: flagged,
            keeper_false_positive: !expected_clutter && flagged,
            predicted_category: Some("debug".to_string()),
            category_confidence: Some(0.95),
            category_correct: cat_ok,
            latency_ms: 10.0,
        };

    let mut base_no_clef = full_scorecard_a();
    base_no_clef.clef = None;
    base_no_clef.agent = None;

    let mut cand_clef_miss = full_scorecard_a();
    cand_clef_miss.agent = None;
    cand_clef_miss.clef.as_mut().unwrap().case_results = vec![
        make_clef_case("c-miss", true, false, Some(true)),
        make_clef_case("k-wrong-cat", false, false, Some(false)),
    ];
    let cmp_clef_miss = compare_scorecards(
        &base_no_clef,
        &cand_clef_miss,
        "no_clef.json",
        "with_clef.json",
        0.05,
    )
    .unwrap();
    assert!(
        !cmp_clef_miss.passed,
        "newly added Clef section with clutter/category misses must fail closed (A31)"
    );
    assert_eq!(cmp_clef_miss.status, DiffStatus::Regressed);
    assert!(
        cmp_clef_miss
            .coverage_mismatches
            .iter()
            .any(|m| m.contains("candidate added clef section not present in baseline")),
        "expected added clef coverage note: {:?}",
        cmp_clef_miss.coverage_mismatches
    );
    assert!(
        cmp_clef_miss
            .regressions
            .iter()
            .any(|r| r.contains("c-miss"))
    );
    assert!(
        cmp_clef_miss
            .regressions
            .iter()
            .any(|r| r.contains("k-wrong-cat"))
    );

    // Passing newly-added Clef section keeps PASS and records coverage note.
    let mut cand_clef_ok = full_scorecard_a();
    cand_clef_ok.agent = None;
    {
        let clef = cand_clef_ok.clef.as_mut().unwrap();
        clef.evaluated_count = 2;
        clef.clutter_total = 1;
        clef.clutter_caught_at_threshold = 1;
        clef.clutter_recall_at_threshold = 1.0;
        clef.keeper_total = 1;
        clef.keeper_false_positives_at_threshold = 0;
        clef.keeper_fp_rate_at_threshold = 0.0;
        clef.category_total = 2;
        clef.category_correct = 2;
        clef.category_accuracy = 1.0;
        clef.case_results = vec![
            make_clef_case("c-ok", true, true, Some(true)),
            make_clef_case("k-ok", false, false, Some(true)),
        ];
    }
    let cmp_clef_ok = compare_scorecards(
        &base_no_clef,
        &cand_clef_ok,
        "no_clef.json",
        "ok_clef.json",
        0.05,
    )
    .unwrap();
    assert!(
        cmp_clef_ok.passed,
        "passing newly added Clef section should pass: {cmp_clef_ok:#?}"
    );
    assert!(
        cmp_clef_ok
            .coverage_mismatches
            .iter()
            .any(|m| m.contains("candidate added clef section not present in baseline"))
    );
}
