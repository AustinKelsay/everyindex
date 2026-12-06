use organize_everything::eval::{
    AnswerKey, ClefEvalOptions, ClefScorecard, DEFAULT_CLEF_AUTO_APPROVE_THRESHOLD,
    DEFAULT_MAX_KEEPER_FP_RATE, DiffStatus, EvalConfig, Scorecard, SyncMetrics, diff_scorecards,
    evaluate_hard_gates, format_scorecard_terminal, read_scorecard, run_clef_eval,
    write_scorecard_atomic,
};
use organize_everything::interpreter::{
    DecisionInput, DecisionInterpreter, DecisionQuestion, DecisionQuestionKind, DecisionResult,
    InterpreterError, InterpreterSuite, OcrInterpreter, PdfInterpreter,
};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::Arc;
use std::thread;
use tempfile::TempDir;

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn committed_clef_answer_key_covers_clutter_keepers_and_real_corpus_files() {
    let corpus_dir = repo_root().join("evals/corpus");
    let answer_key_path = repo_root().join("evals/answer_key.json");

    let key = AnswerKey::load(&answer_key_path).expect("load committed evals/answer_key.json");

    assert_eq!(
        key.clef.auto_approve_threshold,
        Some(DEFAULT_CLEF_AUTO_APPROVE_THRESHOLD),
        "expected default auto_approve_threshold of 0.85"
    );
    assert_eq!(
        key.clef.max_keeper_fp_rate,
        Some(DEFAULT_MAX_KEEPER_FP_RATE),
        "expected default max_keeper_fp_rate of 0.0"
    );

    let clutter_q = key
        .clef
        .clutter_question
        .as_ref()
        .expect("answer_key.json must define clef.clutter_question");
    assert_eq!(clutter_q.kind, DecisionQuestionKind::Noul);
    clutter_q
        .validate()
        .expect("clutter_question must be valid");

    let category_q = key
        .clef
        .category_question
        .as_ref()
        .expect("answer_key.json must define clef.category_question");
    match &category_q.kind {
        DecisionQuestionKind::Choice { options } => {
            assert_eq!(
                options.as_slice(),
                &["debug", "receipt", "reference", "personal"]
            );
        }
        other => panic!("expected Choice category_question, got {other:?}"),
    }
    category_q
        .validate()
        .expect("category_question must be valid");

    assert!(
        key.clef.cases.len() >= 20,
        "expected at least 20 labeled clef cases, got {}",
        key.clef.cases.len()
    );

    let clutter_cases: Vec<_> = key
        .clef
        .cases
        .iter()
        .filter(|c| c.expected_clutter)
        .collect();
    let keeper_cases: Vec<_> = key
        .clef
        .cases
        .iter()
        .filter(|c| !c.expected_clutter)
        .collect();
    assert_eq!(
        clutter_cases.len(),
        6,
        "expected all 6 clutter screenshots labeled"
    );
    assert!(
        keeper_cases.len() >= 14,
        "expected at least 14 keeper items labeled, got {}",
        keeper_cases.len()
    );

    // Every keeper case must have an expected_category from the declared options, and all 4 buckets must appear.
    let mut seen_categories = HashSet::new();
    for k in &keeper_cases {
        let cat = k
            .expected_category
            .as_deref()
            .unwrap_or_else(|| panic!("keeper case '{}' missing expected_category", k.id));
        seen_categories.insert(cat);
    }
    for required in ["debug", "receipt", "reference", "personal"] {
        assert!(
            seen_categories.contains(required),
            "expected keeper cases to cover category '{required}'"
        );
    }

    // Must include macOS U+202F narrow no-break space filenames in both clutter and keeper sets.
    assert!(
        clutter_cases.iter().any(|c| c.item.contains('\u{202f}')),
        "expected U+202F filename among clutter cases"
    );
    assert!(
        keeper_cases.iter().any(|c| c.item.contains('\u{202f}')),
        "expected U+202F filename among keeper cases"
    );

    // Every referenced Clef file must exist in evals/corpus/.
    key.validate_corpus(&corpus_dir).expect(
        "every file referenced by answer_key.json (retrieval + clef) must exist in evals/corpus/",
    );
    for case in &key.clef.cases {
        let full = corpus_dir.join(&case.item);
        assert!(
            full.is_file(),
            "clef case '{}' references missing corpus file: {}",
            case.id,
            full.display()
        );
    }
}

type StubFn = Box<
    dyn Fn(&DecisionInput, &DecisionQuestion) -> Result<DecisionResult, InterpreterError>
        + Send
        + Sync,
>;

struct StubClefInterpreter {
    model_id: String,
    handler: StubFn,
}

impl StubClefInterpreter {
    fn new(
        model_id: impl Into<String>,
        handler: impl Fn(&DecisionInput, &DecisionQuestion) -> Result<DecisionResult, InterpreterError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self {
            model_id: model_id.into(),
            handler: Box::new(handler),
        }
    }
}

impl DecisionInterpreter for StubClefInterpreter {
    fn model_id(&self) -> &str {
        &self.model_id
    }

    fn evaluate(
        &self,
        input: &DecisionInput,
        questions: &[DecisionQuestion],
    ) -> Result<Vec<DecisionResult>, InterpreterError> {
        let mut results = Vec::with_capacity(questions.len());
        for q in questions {
            results.push((self.handler)(input, q)?);
        }
        Ok(results)
    }
}

fn choice_result(
    q: &DecisionQuestion,
    model_id: &str,
    chosen: &str,
    confidence: f64,
) -> DecisionResult {
    let mut probs = BTreeMap::new();
    if let DecisionQuestionKind::Choice { options } = &q.kind {
        let rest = if options.len() > 1 {
            (1.0 - confidence) / (options.len() - 1) as f64
        } else {
            0.0
        };
        for opt in options {
            probs.insert(opt.clone(), if opt == chosen { confidence } else { rest });
        }
    }
    DecisionResult::choice(
        &q.key,
        &q.schema_version,
        model_id,
        chosen,
        confidence,
        probs,
    )
}

fn build_mini_clef_fixture() -> (TempDir, std::path::PathBuf, std::path::PathBuf, AnswerKey) {
    let tmp = TempDir::new().unwrap();
    let corpus = tmp.path().join("corpus");
    std::fs::create_dir_all(&corpus).unwrap();

    std::fs::write(
        corpus.join("clutter_stacktrace.txt"),
        "CLUTTER_STACKTRACE rustc error E0382",
    )
    .unwrap();
    std::fs::write(
        corpus.join("clutter_speedtest.txt"),
        "CLUTTER_SPEEDTEST fast.com 142 Mbps",
    )
    .unwrap();
    std::fs::write(
        corpus.join("keeper_invoice.txt"),
        "KEEPER_INVOICE Acme Invoice INV-4821 $1840",
    )
    .unwrap();
    std::fs::write(
        corpus.join("keeper_notes.txt"),
        "KEEPER_NOTES Architecture RRF ADR 0004",
    )
    .unwrap();

    let key_path = tmp.path().join("answer_key.json");
    let key_json = serde_json::json!({
        "schema_version": "1",
        "name": "mini-clef-eval",
        "clef": {
            "auto_approve_threshold": 0.85,
            "max_keeper_fp_rate": 0.0,
            "clutter_question": {
                "key": "clutter",
                "schema_version": "1",
                "instructions": "Is this throwaway clutter?",
                "kind": { "type": "noul" }
            },
            "category_question": {
                "key": "category",
                "schema_version": "1",
                "instructions": "Which category fits best?",
                "kind": {
                    "type": "choice",
                    "options": ["debug", "receipt", "reference", "personal"]
                }
            },
            "cases": [
                {
                    "id": "c-stack",
                    "item": "clutter_stacktrace.txt",
                    "expected_clutter": true,
                    "expected_category": "debug"
                },
                {
                    "id": "c-speed",
                    "item": "clutter_speedtest.txt",
                    "expected_clutter": true
                },
                {
                    "id": "k-inv",
                    "item": "keeper_invoice.txt",
                    "expected_clutter": false,
                    "expected_category": "receipt"
                },
                {
                    "id": "k-notes",
                    "item": "keeper_notes.txt",
                    "expected_clutter": false,
                    "expected_category": "reference"
                }
            ]
        }
    });
    std::fs::write(&key_path, serde_json::to_string_pretty(&key_json).unwrap()).unwrap();
    let key = AnswerKey::load(&key_path).unwrap();
    (tmp, corpus, key_path, key)
}

#[test]
fn run_clef_eval_scores_perfect_mixed_and_threshold_boundary_decisions() {
    let (_tmp, corpus, key_path, key) = build_mini_clef_fixture();
    let opts = ClefEvalOptions {
        corpus_dir: corpus.clone(),
        answer_key_path: key_path.clone(),
        private_mode: false,
        suite_label: "clef".to_string(),
        segment_window_secs: Some(6),
        auto_approve_threshold: None,
        max_keeper_fp_rate: None,
        max_regression: 0.05,
    };
    let interpreters = InterpreterSuite::native();

    // 1. Perfect stub: catches both clutter items >= 0.85, 0 keeper FP, 100% category accuracy.
    let perfect_stub = StubClefInterpreter::new("clef-flash-perfect", |input, q| {
        let text = input.text.as_deref().unwrap_or("");
        match &q.kind {
            DecisionQuestionKind::Noul => {
                let yes_p = if text.contains("CLUTTER_") {
                    0.94
                } else {
                    0.06
                };
                DecisionResult::noul(&q.key, &q.schema_version, "clef-flash-perfect", yes_p)
            }
            DecisionQuestionKind::Choice { .. } => {
                let cat = if text.contains("INVOICE") {
                    "receipt"
                } else if text.contains("NOTES") {
                    "reference"
                } else {
                    "debug"
                };
                Ok(choice_result(q, "clef-flash-perfect", cat, 0.93))
            }
            _ => unreachable!(),
        }
    });

    let sc_perfect =
        run_clef_eval(&key, &opts, &interpreters, &perfect_stub).expect("run perfect clef eval");
    assert!(sc_perfect.retrieval.is_none());
    let clef = sc_perfect.clef.as_ref().expect("clef scorecard present");
    assert_eq!(clef.model_id, "clef-flash-perfect");
    assert_eq!(clef.evaluated_count, 4);
    assert_eq!(clef.clutter_total, 2);
    assert_eq!(clef.clutter_caught_at_threshold, 2);
    assert!((clef.clutter_recall_at_threshold - 1.0).abs() < 1e-9);
    assert_eq!(clef.keeper_total, 2);
    assert_eq!(clef.keeper_false_positives_at_threshold, 0);
    assert!((clef.keeper_fp_rate_at_threshold - 0.0).abs() < 1e-9);
    assert_eq!(clef.category_total, 3);
    assert_eq!(clef.category_correct, 3);
    assert!((clef.category_accuracy - 1.0).abs() < 1e-9);
    assert!((clef.auto_approve_threshold - 0.85).abs() < 1e-9);
    assert!((clef.max_keeper_fp_rate - 0.0).abs() < 1e-9);
    assert_eq!(clef.case_results.len(), 4);
    assert!(clef.p50_latency_ms >= 0.0);
    assert!(clef.p95_latency_ms >= clef.p50_latency_ms);
    assert!(!clef.exceeds_keeper_fp_ceiling());
    assert!(evaluate_hard_gates(&sc_perfect).is_empty());

    // 2. Mixed stub:
    //    - clutter_stacktrace: yes @ 0.92 (caught >= 0.85), category "debug" (correct)
    //    - clutter_speedtest: yes @ 0.70 (below 0.85 -> NOT caught at auto-approve threshold)
    //    - keeper_invoice: yes @ 0.60 (below 0.85 -> MUST NOT trip keeper FP gate!), category "receipt" (correct)
    //    - keeper_notes: no (yes=0.10), category "personal" (wrong; expected "reference")
    let mixed_stub = StubClefInterpreter::new("clef-flash-mixed", |input, q| {
        let text = input.text.as_deref().unwrap_or("");
        match &q.kind {
            DecisionQuestionKind::Noul => {
                let yes_p = if text.contains("CLUTTER_STACKTRACE") {
                    0.92
                } else if text.contains("CLUTTER_SPEEDTEST") {
                    0.70
                } else if text.contains("KEEPER_INVOICE") {
                    0.60
                } else {
                    0.10
                };
                DecisionResult::noul(&q.key, &q.schema_version, "clef-flash-mixed", yes_p)
            }
            DecisionQuestionKind::Choice { .. } => {
                let cat = if text.contains("INVOICE") {
                    "receipt"
                } else if text.contains("NOTES") {
                    "personal"
                } else {
                    "debug"
                };
                Ok(choice_result(q, "clef-flash-mixed", cat, 0.88))
            }
            _ => unreachable!(),
        }
    });

    let sc_mixed =
        run_clef_eval(&key, &opts, &interpreters, &mixed_stub).expect("run mixed clef eval");
    let clef_m = sc_mixed.clef.as_ref().unwrap();
    assert_eq!(clef_m.clutter_caught_at_threshold, 1);
    assert!((clef_m.clutter_recall_at_threshold - 0.5).abs() < 1e-9);
    assert_eq!(
        clef_m.keeper_false_positives_at_threshold, 0,
        "keeper flagged yes at 0.60 (< 0.85) must NOT count as auto-approve false positive"
    );
    assert!((clef_m.keeper_fp_rate_at_threshold - 0.0).abs() < 1e-9);
    assert_eq!(clef_m.category_correct, 2);
    assert_eq!(clef_m.category_total, 3);
    assert!((clef_m.category_accuracy - (2.0 / 3.0)).abs() < 1e-9);
    assert!(!clef_m.exceeds_keeper_fp_ceiling());
    assert!(evaluate_hard_gates(&sc_mixed).is_empty());

    let inv_row = clef_m
        .case_results
        .iter()
        .find(|r| r.id == "k-inv")
        .unwrap();
    assert_eq!(inv_row.predicted_clutter, "yes");
    assert!((inv_row.clutter_confidence - 0.60).abs() < 1e-9);
    assert!(!inv_row.flagged_clutter_at_threshold);
    assert!(!inv_row.keeper_false_positive);

    // 3. Unsafe stub: keeper_invoice flagged clutter=yes at 0.90 (>= 0.85) -> MUST trip hard keeper FP gate!
    let unsafe_stub = StubClefInterpreter::new("clef-flash-unsafe", |input, q| {
        let text = input.text.as_deref().unwrap_or("");
        match &q.kind {
            DecisionQuestionKind::Noul => {
                let yes_p = if text.contains("CLUTTER_") || text.contains("KEEPER_INVOICE") {
                    0.90
                } else {
                    0.05
                };
                DecisionResult::noul(&q.key, &q.schema_version, "clef-flash-unsafe", yes_p)
            }
            DecisionQuestionKind::Choice { .. } => {
                Ok(choice_result(q, "clef-flash-unsafe", "receipt", 0.91))
            }
            _ => unreachable!(),
        }
    });

    let sc_unsafe =
        run_clef_eval(&key, &opts, &interpreters, &unsafe_stub).expect("run unsafe clef eval");
    let clef_u = sc_unsafe.clef.as_ref().unwrap();
    assert_eq!(clef_u.keeper_false_positives_at_threshold, 1);
    assert!((clef_u.keeper_fp_rate_at_threshold - 0.5).abs() < 1e-9);
    assert!(
        clef_u.exceeds_keeper_fp_ceiling(),
        "keeper flagged yes @ 0.90 must trip hard ceiling gate"
    );
    let gate_failures = evaluate_hard_gates(&sc_unsafe);
    assert!(
        !gate_failures.is_empty(),
        "expected hard gate failure when keeper FP rate > max_keeper_fp_rate"
    );
    assert!(
        gate_failures[0].contains("keeper_fp_rate_at_threshold"),
        "expected keeper_fp_rate_at_threshold in gate failure message, got {:?}",
        gate_failures
    );
}

fn sample_clef_scorecard(
    clutter_recall: f64,
    keeper_fp_count: usize,
    keeper_total: usize,
    max_keeper_fp_rate: f64,
    category_accuracy: f64,
) -> Scorecard {
    let keeper_fp_rate = if keeper_total == 0 {
        0.0
    } else {
        keeper_fp_count as f64 / keeper_total as f64
    };
    Scorecard {
        schema_version: "1".to_string(),
        timestamp: "2026-12-05T19:30:00Z".to_string(),
        config: EvalConfig {
            suite: "clef".to_string(),
            answer_key_name: "synthetic".to_string(),
            answer_key_path: "evals/answer_key.json".to_string(),
            private_mode: false,
            visual_enabled: false,
            speech_enabled: false,
            clipstral_model: None,
            clipstral_preset: None,
            segment_window_secs: 30,
            max_regression: 0.05,
            corpus_fingerprint: None,
        },
        sync: SyncMetrics {
            items_indexed: 24,
            items_updated: 0,
            items_skipped: 0,
            sync_errors: 0,
            referenced_sync_errors: 0,
            sync_error_details: vec![],
            sync_elapsed_ms: 350,
            agent_sync_elapsed_ms: None,
            catalog_bytes: 163_840,
            ..Default::default()
        },
        retrieval: None,
        clef: Some(ClefScorecard {
            model_id: "clef-flash".to_string(),
            auto_approve_threshold: 0.85,
            max_keeper_fp_rate,
            evaluated_count: 6 + keeper_total,
            clutter_total: 6,
            clutter_caught_at_threshold: (clutter_recall * 6.0).round() as usize,
            clutter_recall_at_threshold: clutter_recall,
            keeper_total,
            keeper_false_positives_at_threshold: keeper_fp_count,
            keeper_fp_rate_at_threshold: keeper_fp_rate,
            category_correct: (category_accuracy * 18.0).round() as usize,
            category_total: 18,
            category_accuracy,
            decision_filter_verified: true,
            decision_filter_matches: (clutter_recall * 6.0).round() as usize + keeper_fp_count,
            p50_latency_ms: 42.5,
            p95_latency_ms: 88.0,
            total_elapsed_ms: 910,
            case_results: vec![],
        }),
        agent: None,
    }
}

#[test]
fn clef_baseline_diff_enforces_hard_keeper_fp_gate_and_renders_human_report() {
    let base = sample_clef_scorecard(0.833, 0, 14, 0.0, 0.90);

    // 1. Within max_regression tolerance (0.05) and 0 keeper FP -> PASS.
    let minor_dip = sample_clef_scorecard(0.80, 0, 14, 0.0, 0.87);
    let diff_pass = diff_scorecards(&minor_dip, &base, 0.05);
    assert_eq!(diff_pass.status, DiffStatus::Pass);
    assert!(diff_pass.regressions.is_empty());

    // 2. Improved clutter recall & category accuracy -> IMPROVED.
    let better = sample_clef_scorecard(1.0, 0, 14, 0.0, 0.95);
    let diff_imp = diff_scorecards(&better, &base, 0.05);
    assert_eq!(diff_imp.status, DiffStatus::Improved);
    assert!(diff_imp.regressions.is_empty());
    assert!(!diff_imp.improvements.is_empty());

    // 3. Clutter recall drop beyond max_regression -> REGRESSED.
    let low_recall = sample_clef_scorecard(0.60, 0, 14, 0.0, 0.90);
    let diff_recall_reg = diff_scorecards(&low_recall, &base, 0.05);
    assert_eq!(diff_recall_reg.status, DiffStatus::Regressed);
    assert!(
        diff_recall_reg
            .regressions
            .iter()
            .any(|r| r.contains("clef.clutter_recall_at_threshold"))
    );

    // 4. Category accuracy drop beyond max_regression -> REGRESSED.
    let low_cat = sample_clef_scorecard(0.833, 0, 14, 0.0, 0.70);
    let diff_cat_reg = diff_scorecards(&low_cat, &base, 0.05);
    assert_eq!(diff_cat_reg.status, DiffStatus::Regressed);
    assert!(
        diff_cat_reg
            .regressions
            .iter()
            .any(|r| r.contains("clef.category_accuracy"))
    );

    // 5. Hard gate: keeper FP rate increases above baseline even by +0.02 (< max_regression 0.05
    //    and < max_keeper_fp_rate 0.20) -> MUST be REGRESSED with zero tolerance!
    let base_relaxed = sample_clef_scorecard(0.833, 0, 50, 0.20, 0.90);
    let tiny_fp_increase = sample_clef_scorecard(0.833, 1, 50, 0.20, 0.90); // 0.02 > 0.00
    let diff_fp_inc = diff_scorecards(&tiny_fp_increase, &base_relaxed, 0.05);
    assert_eq!(
        diff_fp_inc.status,
        DiffStatus::Regressed,
        "any increase in keeper FP rate above baseline must fail hard gate"
    );
    assert!(
        diff_fp_inc
            .regressions
            .iter()
            .any(|r| r.contains("clef.keeper_fp_rate_at_threshold"))
    );

    // 6. Hard gate: keeper FP exceeds ceiling even if baseline had identical FP rate or no clef section!
    let ceiling_breach = sample_clef_scorecard(0.833, 1, 14, 0.0, 0.90);
    let diff_same_bad = diff_scorecards(&ceiling_breach, &ceiling_breach, 0.05);
    assert_eq!(
        diff_same_bad.status,
        DiffStatus::Regressed,
        "exceeding max_keeper_fp_rate ceiling must still fail even when baseline also breached"
    );
    let mut base_without_clef = base.clone();
    base_without_clef.clef = None;
    let diff_no_base_clef = diff_scorecards(&ceiling_breach, &base_without_clef, 0.05);
    assert_eq!(
        diff_no_base_clef.status,
        DiffStatus::Regressed,
        "exceeding max_keeper_fp_rate ceiling must fail even when baseline has no clef section"
    );

    // 7. Terminal rendering includes Clef metrics, model, threshold, and verdicts.
    let rendered_imp = format_scorecard_terminal(&better, Some(&diff_imp));
    assert!(rendered_imp.contains("Clef"), "rendered:\n{rendered_imp}");
    assert!(rendered_imp.contains("clef-flash"));
    assert!(rendered_imp.contains("0.85"));
    assert!(rendered_imp.contains("Clutter recall"));
    assert!(rendered_imp.contains("Keeper FP rate"));
    assert!(rendered_imp.contains("Category accuracy"));
    assert!(rendered_imp.contains("IMPROVED"));

    let rendered_hard_fail = format_scorecard_terminal(&ceiling_breach, None);
    assert!(
        rendered_hard_fail.contains("FAILED") || rendered_hard_fail.contains("REGRESSED"),
        "expected hard gate failure banner even without baseline, got:\n{rendered_hard_fail}"
    );
    assert!(rendered_hard_fail.contains("keeper_fp_rate_at_threshold"));
}

fn oe_eval_bin() -> &'static str {
    env!("CARGO_BIN_EXE_oe-eval")
}

/// Spawns a tiny local mock Ollama `/v1/systemone` HTTP server handling `expected_requests` calls.
fn spawn_mock_clef_server(
    expected_requests: usize,
    responder: impl Fn(&Value) -> Value + Send + Sync + 'static,
) -> (String, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock systemone listener");
    let addr = listener.local_addr().unwrap();
    let responder = Arc::new(responder);

    let handle = thread::spawn(move || {
        for _ in 0..expected_requests {
            let (mut stream, _) = listener.accept().expect("accept mock connection");
            let mut reader = BufReader::new(stream.try_clone().unwrap());

            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();
            assert!(
                request_line.starts_with("POST /v1/systemone "),
                "unexpected request line: {request_line}"
            );

            let mut content_length: usize = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line == "\n" || line.is_empty() {
                    break;
                }
                if let Some((name, val)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    content_length = val.trim().parse().unwrap_or(0);
                }
            }

            let mut body_buf = vec![0u8; content_length];
            reader.read_exact(&mut body_buf).unwrap();
            let req_json: Value = serde_json::from_slice(&body_buf).expect("parse request JSON");
            let resp_json = responder(&req_json);
            let body_str = resp_json.to_string();

            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body_str.len(),
                body_str
            );
            stream.write_all(response.as_bytes()).unwrap();
            stream.flush().unwrap();
        }
    });

    (format!("http://{addr}"), handle)
}

fn mock_systemone_answer(model: &str, clutter_yes: f64, category: &str) -> Value {
    serde_json::json!({
        "model": model,
        "answers": {
            "clutter": {
                "type": "noul",
                "noul": clutter_yes
            },
            "category": {
                "type": "choice",
                "choice": category,
                "confidence": 0.92,
                "probabilities": {
                    "debug": if category == "debug" { 0.92 } else { 0.02 },
                    "receipt": if category == "receipt" { 0.92 } else { 0.02 },
                    "reference": if category == "reference" { 0.92 } else { 0.02 },
                    "personal": if category == "personal" { 0.92 } else { 0.04 }
                }
            }
        }
    })
}

#[test]
fn oe_eval_cli_clef_suite_runs_against_mock_systemone_and_gates_keeper_fp() {
    let (tmp, corpus, key_path, _key) = build_mini_clef_fixture();
    let out_dir = tmp.path().join("results");
    let baseline_path = tmp.path().join("clef-baseline.json");

    // 1. Clean run where keeper_invoice is flagged clutter=yes at 0.60 (< 0.85 threshold):
    //    must PASS (exit 0) and write baseline via --update-baseline.
    let (url_safe, h_safe) = spawn_mock_clef_server(4, |req| {
        let model = req["model"].as_str().unwrap_or("clef-flash");
        assert_eq!(model, "clef-flash");
        let state = req["state"].as_str().unwrap_or("");
        if state.contains("CLUTTER_STACKTRACE") {
            mock_systemone_answer(model, 0.95, "debug")
        } else if state.contains("CLUTTER_SPEEDTEST") {
            mock_systemone_answer(model, 0.91, "debug")
        } else if state.contains("KEEPER_INVOICE") {
            mock_systemone_answer(model, 0.60, "receipt")
        } else {
            mock_systemone_answer(model, 0.08, "reference")
        }
    });

    let safe_out = std::process::Command::new(oe_eval_bin())
        .args([
            "run",
            "--suite",
            "clef",
            "--corpus",
            &corpus.display().to_string(),
            "--answer-key",
            &key_path.display().to_string(),
            "--baseline",
            &baseline_path.display().to_string(),
            "--out-dir",
            &out_dir.display().to_string(),
            "--ollama-url",
            &url_safe,
            "--clef-model",
            "clef-flash",
            "--clef-threshold",
            "0.85",
            "--max-keeper-fp-rate",
            "0.0",
            "--update-baseline",
            "--json",
        ])
        .output()
        .expect("invoke oe-eval --suite clef");

    assert!(
        safe_out.status.success(),
        "expected exit 0 when keeper yes=0.60 < threshold 0.85; stderr={}\nstdout={}",
        String::from_utf8_lossy(&safe_out.stderr),
        String::from_utf8_lossy(&safe_out.stdout)
    );
    h_safe.join().unwrap();
    let safe_payload: Value =
        serde_json::from_slice(&safe_out.stdout).expect("parse --json output");
    let sc_safe: Scorecard = serde_json::from_value(safe_payload["scorecard"].clone()).unwrap();
    let clef_safe = sc_safe.clef.as_ref().expect("scorecard.clef present");
    assert_eq!(clef_safe.model_id, "clef-flash");
    assert_eq!(clef_safe.evaluated_count, 4);
    assert_eq!(clef_safe.clutter_caught_at_threshold, 2);
    assert!((clef_safe.clutter_recall_at_threshold - 1.0).abs() < 1e-9);
    assert_eq!(clef_safe.keeper_false_positives_at_threshold, 0);
    assert!((clef_safe.keeper_fp_rate_at_threshold - 0.0).abs() < 1e-9);
    assert!((clef_safe.category_accuracy - 1.0).abs() < 1e-9);
    assert!(baseline_path.is_file());

    // 2. Hard gate failure WITHOUT a baseline: keeper_invoice flagged clutter=yes at 0.90 (>= 0.85).
    //    Must exit non-zero!
    let (url_unsafe, h_unsafe) = spawn_mock_clef_server(4, |req| {
        let model = req["model"].as_str().unwrap_or("clef-flash");
        let state = req["state"].as_str().unwrap_or("");
        if state.contains("KEEPER_INVOICE") {
            mock_systemone_answer(model, 0.90, "receipt")
        } else if state.contains("CLUTTER_") {
            mock_systemone_answer(model, 0.93, "debug")
        } else {
            mock_systemone_answer(model, 0.05, "reference")
        }
    });

    let unsafe_out = std::process::Command::new(oe_eval_bin())
        .current_dir(tmp.path())
        .args([
            "run",
            "--suite",
            "clef",
            "--corpus",
            &corpus.display().to_string(),
            "--answer-key",
            &key_path.display().to_string(),
            "--out-dir",
            &out_dir.display().to_string(),
            "--ollama-url",
            &url_unsafe,
            "--clef-model",
            "clef-flash",
            "--clef-threshold",
            "0.85",
            "--max-keeper-fp-rate",
            "0.0",
            "--json",
        ])
        .output()
        .expect("invoke oe-eval --suite clef (unsafe)");

    assert!(
        !unsafe_out.status.success(),
        "expected non-zero exit when keeper flagged yes @ 0.90 >= 0.85; stdout={}",
        String::from_utf8_lossy(&unsafe_out.stdout)
    );
    let unsafe_payload: Value = serde_json::from_slice(&unsafe_out.stdout).unwrap_or_else(|e| {
        panic!(
            "parse unsafe --json output failed ({e}); stderr={}\nstdout={}",
            String::from_utf8_lossy(&unsafe_out.stderr),
            String::from_utf8_lossy(&unsafe_out.stdout)
        )
    });
    h_unsafe.join().unwrap();
    assert_eq!(
        unsafe_payload["scorecard"]["clef"]["keeper_false_positives_at_threshold"],
        1
    );
    assert!(
        !unsafe_payload["hard_gate_failures"]
            .as_array()
            .expect("hard_gate_failures array")
            .is_empty()
    );

    // 3. Baseline diff IMPROVED via CLI: lower baseline clutter recall to 0.50 (including per-case
    // cohort records) -> current 1.0 is IMPROVED (exit 0).
    let mut low_base = read_scorecard(&baseline_path).unwrap();
    let low_clef = low_base.clef.as_mut().unwrap();
    low_clef.clutter_recall_at_threshold = 0.50;
    if let Some(first_clutter) = low_clef
        .case_results
        .iter_mut()
        .find(|c| c.expected_clutter)
    {
        first_clutter.flagged_clutter_at_threshold = false;
    }
    write_scorecard_atomic(&baseline_path, &low_base).unwrap();

    let (url_imp, h_imp) = spawn_mock_clef_server(4, |req| {
        let model = req["model"].as_str().unwrap_or("clef-flash");
        let state = req["state"].as_str().unwrap_or("");
        if state.contains("CLUTTER_") {
            mock_systemone_answer(model, 0.95, "debug")
        } else if state.contains("INVOICE") {
            mock_systemone_answer(model, 0.05, "receipt")
        } else {
            mock_systemone_answer(model, 0.05, "reference")
        }
    });

    let imp_out = std::process::Command::new(oe_eval_bin())
        .args([
            "run",
            "--suite",
            "clef",
            "--corpus",
            &corpus.display().to_string(),
            "--answer-key",
            &key_path.display().to_string(),
            "--baseline",
            &baseline_path.display().to_string(),
            "--out-dir",
            &out_dir.display().to_string(),
            "--ollama-url",
            &url_imp,
            "--clef-model",
            "clef-flash",
            "--json",
        ])
        .output()
        .expect("invoke oe-eval --suite clef (improved)");

    assert!(
        imp_out.status.success(),
        "improved run failed: stderr={}",
        String::from_utf8_lossy(&imp_out.stderr)
    );
    h_imp.join().unwrap();
    let imp_payload: Value = serde_json::from_slice(&imp_out.stdout).unwrap();
    assert_eq!(imp_payload["baseline_diff"]["status"], "IMPROVED");
}

#[test]
fn oe_eval_cli_suite_all_runs_both_retrieval_and_clef_in_one_catalog() {
    let tmp = TempDir::new().unwrap();
    let corpus = tmp.path().join("corpus");
    std::fs::create_dir_all(&corpus).unwrap();
    std::fs::write(
        corpus.join("clutter_tmp.txt"),
        "CLUTTER_TMP temporary compiler stacktrace E0382",
    )
    .unwrap();
    std::fs::write(
        corpus.join("keeper_invoice.txt"),
        "KEEPER_INVOICE Acme Cloud Invoice INV-9001",
    )
    .unwrap();

    let key_path = tmp.path().join("all_key.json");
    let key_json = serde_json::json!({
        "schema_version": "1",
        "name": "all-suite-eval",
        "retrieval": {
            "queries": [
                {
                    "id": "q-inv",
                    "category": "exact_text",
                    "query": "INV-9001",
                    "expected_items": ["keeper_invoice.txt"]
                }
            ]
        },
        "clef": {
            "auto_approve_threshold": 0.85,
            "max_keeper_fp_rate": 0.0,
            "clutter_question": {
                "key": "clutter",
                "schema_version": "1",
                "instructions": "Is this clutter?",
                "kind": { "type": "noul" }
            },
            "category_question": {
                "key": "category",
                "schema_version": "1",
                "instructions": "Pick category",
                "kind": {
                    "type": "choice",
                    "options": ["debug", "receipt", "reference", "personal"]
                }
            },
            "cases": [
                {
                    "id": "c-1",
                    "item": "clutter_tmp.txt",
                    "expected_clutter": true,
                    "expected_category": "debug"
                },
                {
                    "id": "k-1",
                    "item": "keeper_invoice.txt",
                    "expected_clutter": false,
                    "expected_category": "receipt"
                }
            ]
        }
    });
    std::fs::write(&key_path, serde_json::to_string_pretty(&key_json).unwrap()).unwrap();

    let (url, handle) = spawn_mock_clef_server(2, |req| {
        let model = req["model"].as_str().unwrap_or("");
        assert_eq!(model, "clef");
        let state = req["state"].as_str().unwrap_or("");
        if state.contains("CLUTTER_TMP") {
            mock_systemone_answer(model, 0.96, "debug")
        } else {
            mock_systemone_answer(model, 0.04, "receipt")
        }
    });

    let out_dir = tmp.path().join("results");
    let output = std::process::Command::new(oe_eval_bin())
        .current_dir(tmp.path())
        .args([
            "run",
            "--suite",
            "all",
            "--corpus",
            &corpus.display().to_string(),
            "--answer-key",
            &key_path.display().to_string(),
            "--out-dir",
            &out_dir.display().to_string(),
            "--ollama-url",
            &url,
            "--clef-model",
            "clef",
            "--json",
        ])
        .output()
        .expect("invoke oe-eval --suite all");

    assert!(
        output.status.success(),
        "oe-eval --suite all failed: stderr={}\nstdout={}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );
    handle.join().unwrap();

    let payload: Value = serde_json::from_slice(&output.stdout).unwrap();
    let sc: Scorecard = serde_json::from_value(payload["scorecard"].clone()).unwrap();
    assert_eq!(sc.config.suite, "all");
    assert_eq!(sc.sync.items_indexed, 2);

    let ret = sc.retrieval.as_ref().expect("retrieval scorecard present");
    assert!((ret.hit_at_1 - 1.0).abs() < 1e-9);

    let clef = sc.clef.as_ref().expect("clef scorecard present");
    assert_eq!(clef.model_id, "clef");
    assert!((clef.clutter_recall_at_threshold - 1.0).abs() < 1e-9);
    assert!((clef.keeper_fp_rate_at_threshold - 0.0).abs() < 1e-9);
    assert!((clef.category_accuracy - 1.0).abs() < 1e-9);
}

struct FastStubOcr;
impl OcrInterpreter for FastStubOcr {
    fn name(&self) -> &str {
        "fast_stub_ocr"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn extract_text(&self, path: &Path) -> Result<String, InterpreterError> {
        Ok(format!(
            "OCR {}",
            path.file_name().unwrap().to_string_lossy()
        ))
    }
}

struct FastStubPdf;
impl PdfInterpreter for FastStubPdf {
    fn name(&self) -> &str {
        "fast_stub_pdf"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn extract_text(&self, path: &Path) -> Result<String, InterpreterError> {
        Ok(format!(
            "PDF {}",
            path.file_name().unwrap().to_string_lossy()
        ))
    }
}

#[test]
fn committed_answer_key_clef_cases_all_resolve_and_evaluate_in_synced_catalog() {
    let corpus_dir = repo_root().join("evals/corpus");
    let answer_key_path = repo_root().join("evals/answer_key.json");
    let key = AnswerKey::load(&answer_key_path).expect("load committed answer_key.json");

    let interpreters = InterpreterSuite::new(Box::new(FastStubOcr), Box::new(FastStubPdf));
    let stub = StubClefInterpreter::new("clef-flash-corpus-smoke", |_input, q| match &q.kind {
        DecisionQuestionKind::Noul => {
            DecisionResult::noul(&q.key, &q.schema_version, "clef-flash-corpus-smoke", 0.10)
        }
        DecisionQuestionKind::Choice { .. } => Ok(choice_result(
            q,
            "clef-flash-corpus-smoke",
            "reference",
            0.90,
        )),
        _ => unreachable!(),
    });

    let opts = ClefEvalOptions {
        corpus_dir,
        answer_key_path,
        private_mode: false,
        suite_label: "clef".to_string(),
        segment_window_secs: Some(6),
        auto_approve_threshold: None,
        max_keeper_fp_rate: None,
        max_regression: 0.05,
    };

    let scorecard = run_clef_eval(&key, &opts, &interpreters, &stub)
        .expect("all 20 committed clef cases should resolve and evaluate cleanly");
    let clef = scorecard.clef.as_ref().expect("clef scorecard present");
    assert_eq!(clef.evaluated_count, key.clef.cases.len());
    assert_eq!(clef.clutter_total, 6);
    assert_eq!(clef.keeper_total, 14);
    assert_eq!(clef.keeper_false_positives_at_threshold, 0);
    assert_eq!(clef.case_results.len(), 20);
}

#[test]
fn clef_hard_gates_fail_closed_on_nan_and_refuse_update_baseline_with_exit_1_and_message() {
    // 1. exceeds_keeper_fp_ceiling fails closed on NaN / Inf.
    let mut nan_sc = sample_clef_scorecard(1.0, 0, 14, 0.0, 1.0);
    nan_sc.clef.as_mut().unwrap().keeper_fp_rate_at_threshold = f64::NAN;
    assert!(nan_sc.clef.as_ref().unwrap().exceeds_keeper_fp_ceiling());
    let mut inf_sc = sample_clef_scorecard(1.0, 0, 14, 0.0, 1.0);
    inf_sc.clef.as_mut().unwrap().max_keeper_fp_rate = f64::INFINITY;
    assert!(inf_sc.clef.as_ref().unwrap().exceeds_keeper_fp_ceiling());

    // 2. CLI `--update-baseline` refuses BOTH ceiling breach AND keeper-FP baseline regression,
    //    prints a clear refusal message naming the failed hard gate, sets hard_gate_blocked in JSON,
    //    leaves baseline untouched, and exits 1.
    let (tmp, corpus, key_path, _key) = build_mini_clef_fixture();
    let out_dir = tmp.path().join("results");
    let baseline_path = tmp.path().join("clef-baseline.json");

    // Seed clean baseline (0 keeper FP).
    let (url_seed, h_seed) = spawn_mock_clef_server(4, |req| {
        let model = req["model"].as_str().unwrap_or("clef-flash");
        let state = req["state"].as_str().unwrap_or("");
        if state.contains("CLUTTER_") {
            mock_systemone_answer(model, 0.95, "debug")
        } else if state.contains("INVOICE") {
            mock_systemone_answer(model, 0.05, "receipt")
        } else {
            mock_systemone_answer(model, 0.05, "reference")
        }
    });
    let seed_out = std::process::Command::new(oe_eval_bin())
        .current_dir(tmp.path())
        .args([
            "run",
            "--suite",
            "clef",
            "--corpus",
            &corpus.display().to_string(),
            "--answer-key",
            &key_path.display().to_string(),
            "--baseline",
            &baseline_path.display().to_string(),
            "--out-dir",
            &out_dir.display().to_string(),
            "--ollama-url",
            &url_seed,
            "--update-baseline",
        ])
        .output()
        .expect("seed clean clef baseline");
    assert!(seed_out.status.success());
    h_seed.join().unwrap();
    let baseline_before = std::fs::read_to_string(&baseline_path).unwrap();

    // Case A: Relax ceiling to 1.0 so ceiling is NOT breached, but keeper FP increases 0.0 -> 0.5 vs baseline!
    // Human mode must print refusal naming keeper_fp_rate_at_threshold, NOT update baseline, and exit 1.
    let (url_reg, h_reg) = spawn_mock_clef_server(4, |req| {
        let model = req["model"].as_str().unwrap_or("clef-flash");
        let state = req["state"].as_str().unwrap_or("");
        if state.contains("KEEPER_INVOICE") || state.contains("CLUTTER_") {
            mock_systemone_answer(model, 0.92, "debug")
        } else {
            mock_systemone_answer(model, 0.05, "reference")
        }
    });
    let reg_out = std::process::Command::new(oe_eval_bin())
        .current_dir(tmp.path())
        .args([
            "run",
            "--suite",
            "clef",
            "--corpus",
            &corpus.display().to_string(),
            "--answer-key",
            &key_path.display().to_string(),
            "--baseline",
            &baseline_path.display().to_string(),
            "--out-dir",
            &out_dir.display().to_string(),
            "--ollama-url",
            &url_reg,
            "--max-keeper-fp-rate",
            "1.0",
            "--update-baseline",
        ])
        .output()
        .expect("clef keeper fp baseline regression with update-baseline");
    h_reg.join().unwrap();
    assert_eq!(
        reg_out.status.code(),
        Some(1),
        "expected exit 1 on refused --update-baseline; stdout={}\nstderr={}",
        String::from_utf8_lossy(&reg_out.stdout),
        String::from_utf8_lossy(&reg_out.stderr)
    );
    let reg_stderr = String::from_utf8_lossy(&reg_out.stderr);
    assert!(
        reg_stderr.contains("Refused --update-baseline")
            && reg_stderr.contains("clef.keeper_fp_rate_at_threshold"),
        "expected clear refusal naming failed hard gate in stderr, got: {reg_stderr}"
    );
    assert_eq!(
        baseline_before,
        std::fs::read_to_string(&baseline_path).unwrap(),
        "baseline must remain untouched on hard gate refusal"
    );

    // Case B: JSON mode reflects hard_gate_blocked=true and exits 1.
    let (url_json, h_json) = spawn_mock_clef_server(4, |req| {
        let model = req["model"].as_str().unwrap_or("clef-flash");
        let state = req["state"].as_str().unwrap_or("");
        if state.contains("KEEPER_INVOICE") || state.contains("CLUTTER_") {
            mock_systemone_answer(model, 0.92, "debug")
        } else {
            mock_systemone_answer(model, 0.05, "reference")
        }
    });
    let json_out = std::process::Command::new(oe_eval_bin())
        .current_dir(tmp.path())
        .args([
            "run",
            "--suite",
            "clef",
            "--corpus",
            &corpus.display().to_string(),
            "--answer-key",
            &key_path.display().to_string(),
            "--baseline",
            &baseline_path.display().to_string(),
            "--out-dir",
            &out_dir.display().to_string(),
            "--ollama-url",
            &url_json,
            "--update-baseline",
            "--json",
        ])
        .output()
        .expect("clef hard gate refusal --json");
    h_json.join().unwrap();
    assert_eq!(json_out.status.code(), Some(1));
    let payload: Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(payload["hard_gate_blocked"], true);
    assert!(payload.get("baseline_updated").is_none());
    assert!(!payload["hard_gate_failures"].as_array().unwrap().is_empty());
}

#[test]
fn clef_eval_verifies_persisted_decision_filter_and_peek_end_to_end() {
    use organize_everything::eval::evaluate_hard_gates;

    let tmp = TempDir::new().unwrap();
    let corpus = tmp.path().join("corpus");
    std::fs::create_dir_all(&corpus).unwrap();
    std::fs::write(
        corpus.join("clutter_a.txt"),
        "CLUTTER_A temporary speed check",
    )
    .unwrap();
    std::fs::write(corpus.join("keeper_a.txt"), "KEEPER_A important tax filing").unwrap();

    let key_path = tmp.path().join("clef_verify_key.json");
    std::fs::write(
        &key_path,
        serde_json::to_string_pretty(&serde_json::json!({
            "schema_version": "1",
            "name": "clef-decision-filter-verify",
            "clef": {
                "auto_approve_threshold": 0.85,
                "max_keeper_fp_rate": 0.0,
                "clutter_question": {
                    "key": "clutter",
                    "schema_version": "1",
                    "instructions": "Is this clutter?",
                    "kind": {"type": "noul"}
                },
                "cases": [
                    {"id": "c1", "item": "clutter_a.txt", "expected_clutter": true},
                    {"id": "k1", "item": "keeper_a.txt", "expected_clutter": false}
                ]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let key = AnswerKey::load(&key_path).unwrap();

    let (url, handle) = spawn_mock_clef_server(2, |req| {
        let model = req["model"].as_str().unwrap_or("clef-flash");
        let state = req["state"].as_str().unwrap_or("");
        if state.contains("CLUTTER_A") {
            mock_systemone_answer(model, 0.94, "debug")
        } else {
            mock_systemone_answer(model, 0.05, "reference")
        }
    });
    let decision_interp =
        organize_everything::interpreter::OllamaClefInterpreter::new(&url, "clef-flash");
    let opts = ClefEvalOptions {
        corpus_dir: corpus,
        answer_key_path: key_path,
        private_mode: false,
        suite_label: "clef".to_string(),
        segment_window_secs: Some(30),
        auto_approve_threshold: Some(0.85),
        max_keeper_fp_rate: Some(0.0),
        max_regression: 0.05,
    };
    let sc = run_clef_eval(&key, &opts, &InterpreterSuite::native(), &decision_interp).unwrap();
    handle.join().unwrap();

    let clef = sc.clef.as_ref().unwrap();
    assert!(
        clef.decision_filter_verified,
        "persisted Decision filter + peek verification must pass"
    );
    assert_eq!(clef.decision_filter_matches, 1);
    assert!(evaluate_hard_gates(&sc).is_empty());

    // Tampering decision_filter_verified=false trips the hard safety gate.
    let mut broken = sc.clone();
    broken.clef.as_mut().unwrap().decision_filter_verified = false;
    assert!(
        !evaluate_hard_gates(&broken).is_empty(),
        "decision_filter_verified=false must fail hard gate"
    );
}

#[test]
fn round2_clef_cohort_id_intersection_fails_closed_on_dropped_case() {
    use organize_everything::eval::ClefCaseResult;

    let make_case =
        |id: &str, expected_clutter: bool, flagged: bool, latency_ms: f64| ClefCaseResult {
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
            latency_ms,
        };

    let mut base = sample_clef_scorecard(0.50, 0, 10, 1.0, 0.0);
    base.clef.as_mut().unwrap().case_results = vec![
        make_case("c-pass", true, true, 10.0),
        make_case("c-miss", true, false, 90.0),
        make_case("k-ok", false, false, 15.0),
    ];

    // Candidate drops the failing clutter case `c-miss` so naive aggregate looks like 100% vs 50%!
    let mut cand = sample_clef_scorecard(1.0, 0, 10, 1.0, 0.0);
    cand.clef.as_mut().unwrap().case_results = vec![
        make_case("c-pass", true, true, 12.0),
        make_case("k-ok", false, false, 16.0),
    ];

    let diff = diff_scorecards(&cand, &base, 0.05);
    assert_eq!(
        diff.status,
        DiffStatus::Regressed,
        "dropping a baseline Clef case must fail closed: {diff:#?}"
    );
    assert!(
        diff.coverage_mismatches
            .iter()
            .any(|m| m.contains("c-miss")),
        "expected dropped case 'c-miss' in coverage_mismatches: {:?}",
        diff.coverage_mismatches
    );
    let recall_metric = diff
        .metrics
        .iter()
        .find(|m| m.metric == "clef.clutter_recall_at_threshold")
        .expect("clutter_recall metric present");
    assert!(
        (recall_metric.delta - 0.0).abs() < 1e-6,
        "common-cohort clutter recall delta over shared c-pass must be 0.0, not +0.50: {recall_metric:?}"
    );
}

#[test]
fn round3_clef_newly_evaluated_case_misses_and_missing_case_results() {
    use organize_everything::eval::ClefCaseResult;

    let make_case =
        |id: &str, expected_clutter: bool, flagged: bool, cat_ok: Option<bool>| ClefCaseResult {
            id: id.to_string(),
            item: format!("{id}.png"),
            expected_clutter,
            expected_category: cat_ok.map(|_| "debug".to_string()),
            predicted_clutter: if flagged { "yes" } else { "no" }.to_string(),
            clutter_yes_probability: if flagged { 0.95 } else { 0.05 },
            clutter_confidence: 0.95,
            flagged_clutter_at_threshold: flagged,
            keeper_false_positive: !expected_clutter && flagged,
            predicted_category: cat_ok.map(|ok| if ok { "debug" } else { "receipt" }.to_string()),
            category_confidence: cat_ok.map(|_| 0.95),
            category_correct: cat_ok,
            latency_ms: 15.0,
        };

    let mut base = sample_clef_scorecard(1.0, 0, 1, 1.0, 0.0);
    base.clef.as_mut().unwrap().case_results = vec![
        make_case("c-shared", true, true, Some(true)),
        make_case("k-shared", false, false, Some(true)),
    ];

    // 1. Newly-evaluated clutter miss fails closed while preserving shared-cohort delta = 0.0 (S13/A24/G10).
    let mut cand_clutter_miss = sample_clef_scorecard(0.5, 0, 1, 1.0, 0.0);
    cand_clutter_miss.clef.as_mut().unwrap().case_results = vec![
        make_case("c-shared", true, true, Some(true)),
        make_case("k-shared", false, false, Some(true)),
        make_case("c-new-miss", true, false, Some(true)),
    ];
    let diff_miss = diff_scorecards(&cand_clutter_miss, &base, 0.05);
    assert_eq!(diff_miss.status, DiffStatus::Regressed);
    assert!(
        diff_miss
            .regressions
            .iter()
            .any(|r| r.contains("c-new-miss")),
        "expected regression for newly evaluated missed clutter case: {:?}",
        diff_miss.regressions
    );
    let shared_recall = diff_miss
        .metrics
        .iter()
        .find(|m| m.metric == "clef.clutter_recall_at_threshold")
        .unwrap();
    assert!((shared_recall.delta - 0.0).abs() < 1e-6);

    // 2. Newly-evaluated category miss fails closed (S13/A24/G10).
    let mut cand_cat_miss = sample_clef_scorecard(1.0, 0, 2, 0.75, 0.0);
    cand_cat_miss.clef.as_mut().unwrap().case_results = vec![
        make_case("c-shared", true, true, Some(true)),
        make_case("k-shared", false, false, Some(true)),
        make_case("k-new-cat-miss", false, false, Some(false)),
    ];
    let diff_cat = diff_scorecards(&cand_cat_miss, &base, 0.05);
    assert_eq!(diff_cat.status, DiffStatus::Regressed);
    assert!(
        diff_cat
            .regressions
            .iter()
            .any(|r| r.contains("k-new-cat-miss")),
        "expected regression for newly evaluated category miss: {:?}",
        diff_cat.regressions
    );

    // 3. Newly-evaluated keeper FP fails closed (S13/A24/G10).
    let mut cand_fp = sample_clef_scorecard(1.0, 1, 2, 1.0, 0.5);
    cand_fp.clef.as_mut().unwrap().case_results = vec![
        make_case("c-shared", true, true, Some(true)),
        make_case("k-shared", false, false, Some(true)),
        make_case("k-new-fp", false, true, Some(true)),
    ];
    let diff_fp = diff_scorecards(&cand_fp, &base, 0.05);
    assert_eq!(diff_fp.status, DiffStatus::Regressed);
    assert!(
        diff_fp.regressions.iter().any(|r| r.contains("k-new-fp")),
        "expected regression for newly evaluated keeper FP: {:?}",
        diff_fp.regressions
    );

    // 4. Newly-evaluated PASSING case stays PASS!
    let mut cand_pass = sample_clef_scorecard(1.0, 0, 2, 1.0, 0.0);
    cand_pass.clef.as_mut().unwrap().case_results = vec![
        make_case("c-shared", true, true, Some(true)),
        make_case("k-shared", false, false, Some(true)),
        make_case("c-new-ok", true, true, Some(true)),
    ];
    let diff_ok = diff_scorecards(&cand_pass, &base, 0.05);
    assert_ne!(
        diff_ok.status,
        DiffStatus::Regressed,
        "passing newly evaluated clef case must not regress: {diff_ok:#?}"
    );

    // 5. Missing candidate `case_results` against baseline with non-empty `case_results` fails closed (A16).
    let mut cand_empty = sample_clef_scorecard(1.0, 0, 1, 1.0, 0.0);
    cand_empty.clef.as_mut().unwrap().case_results.clear();
    let diff_empty = diff_scorecards(&cand_empty, &base, 0.05);
    assert_eq!(diff_empty.status, DiffStatus::Regressed);
    assert!(
        diff_empty
            .coverage_mismatches
            .iter()
            .any(|m| m.contains("unverifiable coverage")),
        "missing candidate case_results must record unverifiable coverage mismatch: {:?}",
        diff_empty.coverage_mismatches
    );
}

#[test]
fn round5_newly_added_clef_section_missing_or_partial_case_results_fails_closed() {
    use organize_everything::eval::ClefCaseResult;

    let mut base = sample_clef_scorecard(1.0, 0, 1, 1.0, 0.0);
    base.clef = None;

    // 1. S18/A31: Newly added Clef section with empty `case_results` and aggregate misses
    //    MUST fail closed (REGRESSED), never PASS.
    let mut cand_empty = sample_clef_scorecard(0.67, 0, 12, 0.72, 0.0);
    {
        let clef = cand_empty.clef.as_mut().unwrap();
        clef.evaluated_count = 18;
        clef.clutter_total = 6;
        clef.clutter_caught_at_threshold = 4;
        clef.category_total = 18;
        clef.category_correct = 13;
        clef.case_results.clear();
    }
    let diff_empty = diff_scorecards(&cand_empty, &base, 0.05);
    assert_eq!(
        diff_empty.status,
        DiffStatus::Regressed,
        "newly added clef section with empty case_results must regress: {diff_empty:#?}"
    );
    assert!(
        diff_empty
            .coverage_mismatches
            .iter()
            .any(|m| m.contains("unverifiable coverage")),
        "expected unverifiable coverage in coverage_mismatches: {:?}",
        diff_empty.coverage_mismatches
    );
    assert!(
        diff_empty
            .regressions
            .iter()
            .any(|r| r.contains("unverifiable coverage")),
        "expected unverifiable coverage in regressions: {:?}",
        diff_empty.regressions
    );
    assert!(
        diff_empty
            .regressions
            .iter()
            .any(|r| r.contains("missed 2 of 6 clutter")),
        "expected aggregate clutter miss in regressions: {:?}",
        diff_empty.regressions
    );
    assert!(
        diff_empty
            .regressions
            .iter()
            .any(|r| r.contains("5 incorrect category")),
        "expected aggregate category miss in regressions: {:?}",
        diff_empty.regressions
    );

    // 2. Partial `case_results` (1 passing row out of evaluated_count = 2) also fails closed.
    let mut cand_partial = sample_clef_scorecard(1.0, 0, 1, 1.0, 0.0);
    {
        let clef = cand_partial.clef.as_mut().unwrap();
        clef.evaluated_count = 2;
        clef.clutter_total = 1;
        clef.clutter_caught_at_threshold = 1;
        clef.category_total = 1;
        clef.category_correct = 1;
        clef.case_results = vec![ClefCaseResult {
            id: "c-1".to_string(),
            item: "c-1.png".to_string(),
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
        }];
    }
    let diff_partial = diff_scorecards(&cand_partial, &base, 0.05);
    assert_eq!(diff_partial.status, DiffStatus::Regressed);
    assert!(
        diff_partial
            .regressions
            .iter()
            .any(|r| r.contains("unverifiable coverage")),
        "partial case_results must trigger unverifiable coverage: {:?}",
        diff_partial.regressions
    );

    // 3. Complete, all-passing newly added Clef section passes cleanly.
    let mut cand_clean = sample_clef_scorecard(1.0, 0, 1, 1.0, 0.0);
    {
        let clef = cand_clean.clef.as_mut().unwrap();
        clef.evaluated_count = 2;
        clef.clutter_total = 1;
        clef.clutter_caught_at_threshold = 1;
        clef.category_total = 2;
        clef.category_correct = 2;
        clef.case_results = vec![
            ClefCaseResult {
                id: "c-1".to_string(),
                item: "c-1.png".to_string(),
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
                id: "k-1".to_string(),
                item: "k-1.pdf".to_string(),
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
    let diff_clean = diff_scorecards(&cand_clean, &base, 0.05);
    assert_ne!(
        diff_clean.status,
        DiffStatus::Regressed,
        "complete all-passing newly added clef section must not regress: {diff_clean:#?}"
    );
}

#[test]
fn round6_clef_duplicate_case_results_ids_fail_closed() {
    use organize_everything::eval::ClefCaseResult;

    let make_keeper = |id: &str| ClefCaseResult {
        id: id.to_string(),
        item: format!("{id}.png"),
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
    };

    // 1. Newly added Clef section (baseline.clef == None) with duplicate case IDs (`["k1", "k1"]`)
    //    MUST fail closed as REGRESSED (A36).
    let mut base_no_clef = sample_clef_scorecard(1.0, 0, 2, 1.0, 0.0);
    base_no_clef.clef = None;

    let mut cand_dup = sample_clef_scorecard(0.0, 0, 2, 1.0, 0.0);
    {
        let clef = cand_dup.clef.as_mut().unwrap();
        clef.evaluated_count = 2;
        clef.clutter_total = 0;
        clef.clutter_caught_at_threshold = 0;
        clef.clutter_recall_at_threshold = 0.0;
        clef.keeper_total = 2;
        clef.category_total = 2;
        clef.category_correct = 2;
        clef.category_accuracy = 1.0;
        clef.case_results = vec![make_keeper("k1"), make_keeper("k1")];
    }
    let diff_dup = diff_scorecards(&cand_dup, &base_no_clef, 0.05);
    assert_eq!(
        diff_dup.status,
        DiffStatus::Regressed,
        "duplicate case_results IDs must fail closed: {diff_dup:#?}"
    );
    assert!(
        diff_dup
            .coverage_mismatches
            .iter()
            .any(|m| m.contains("unverifiable coverage")),
        "expected unverifiable coverage in coverage_mismatches: {:?}",
        diff_dup.coverage_mismatches
    );
    assert!(
        diff_dup
            .regressions
            .iter()
            .any(|r| r.contains("unverifiable coverage")),
        "expected unverifiable coverage in regressions: {:?}",
        diff_dup.regressions
    );

    // 2. Duplicate IDs in candidate against a populated Clef baseline ALSO fails closed.
    let mut base_with_clef = cand_dup.clone();
    base_with_clef.clef.as_mut().unwrap().case_results = vec![make_keeper("k1"), make_keeper("k2")];
    let diff_dup_vs_base = diff_scorecards(&cand_dup, &base_with_clef, 0.05);
    assert_eq!(
        diff_dup_vs_base.status,
        DiffStatus::Regressed,
        "duplicate case_results IDs against baseline must fail closed: {diff_dup_vs_base:#?}"
    );
    assert!(
        diff_dup_vs_base
            .regressions
            .iter()
            .any(|r| r.contains("unverifiable coverage") && r.contains("duplicate")),
        "expected duplicate ID unverifiable coverage regression: {:?}",
        diff_dup_vs_base.regressions
    );

    // 3. Distinct IDs pass cleanly.
    let diff_distinct = diff_scorecards(&base_with_clef, &base_no_clef, 0.05);
    assert_ne!(
        diff_distinct.status,
        DiffStatus::Regressed,
        "distinct passing case_results IDs must not regress: {diff_distinct:#?}"
    );
}
