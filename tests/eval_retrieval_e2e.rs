use organize_everything::catalog::Match;
use organize_everything::connector::ItemMediaKind;
use organize_everything::eval::{
    AnswerKey, AnswerKeySource, DiffStatus, EvalConfig, RetrievalCategory, RetrievalEvalOptions,
    RetrievalQuery, RetrievalScorecard, Scorecard, SyncMetrics, corpus_size_bytes,
    diff_scorecards, format_scorecard_terminal, percentile, read_scorecard,
    resolve_source_item_path, run_retrieval_eval, score_retrieval_query, segments_overlap,
    utc_timestamp_filename, write_scorecard_atomic,
};
use organize_everything::interpreter::{
    CLIPSTRAL_EMBEDDING_DIM, InterpreterError, InterpreterSuite, OcrInterpreter, PdfInterpreter,
    VisualEmbeddingInterpreter,
};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn committed_eval_corpus_and_answer_key_are_valid_and_compact() {
    let corpus_dir = repo_root().join("evals/corpus");
    let answer_key_path = repo_root().join("evals/answer_key.json");

    let key = AnswerKey::load(&answer_key_path).expect("load committed evals/answer_key.json");
    assert_eq!(key.schema_version, "1");
    assert!(
        key.retrieval.queries.len() >= 20,
        "expected >= 20 retrieval queries, got {}",
        key.retrieval.queries.len()
    );

    // Every category must be represented.
    for required in [
        RetrievalCategory::ExactText,
        RetrievalCategory::Visual,
        RetrievalCategory::ImageSimilarity,
        RetrievalCategory::Negative,
    ] {
        assert!(
            key.retrieval.queries.iter().any(|q| q.category == required),
            "answer_key.json missing category {required:?}"
        );
    }

    // Must include macOS U+202F narrow no-break space filenames and video segment windows.
    assert!(
        key.retrieval
            .queries
            .iter()
            .flat_map(|q| q.expected_items.iter())
            .any(|p| p.contains('\u{202f}')),
        "expected at least one macOS U+202F filename in answer_key.json"
    );
    assert!(
        key.retrieval
            .queries
            .iter()
            .any(|q| q.expected_segment_range_ms.is_some()),
        "expected at least one video Segment window query in answer_key.json"
    );

    // Validate all referenced corpus files exist and total corpus size < 5 MB.
    let summary = key
        .validate_corpus(&corpus_dir)
        .expect("committed corpus should satisfy answer_key.json");
    assert!(
        summary.total_files >= 20,
        "expected >= 20 committed corpus files, got {}",
        summary.total_files
    );

    let total_bytes = corpus_size_bytes(&corpus_dir).expect("measure evals/corpus bytes");
    assert!(
        total_bytes < 5 * 1024 * 1024,
        "committed evals/corpus must stay under 5 MB, got {total_bytes} bytes"
    );

    // Verify audio-only .mp4 is present in the corpus.
    assert!(
        corpus_dir.join("media/telegram_voice_export.mp4").is_file(),
        "expected audio-only media/telegram_voice_export.mp4 in committed corpus"
    );
}

fn fake_match(rel_path: &str, start_ms: Option<i64>, end_ms: Option<i64>, score: f64) -> Match {
    Match {
        item_id: 1,
        segment_id: start_ms.map(|_| 10),
        segment_index: start_ms.map(|s| (s / 6000) as usize),
        start_ms,
        end_ms,
        locator: format!("/corpus/{rel_path}"),
        relative_path: rel_path.to_string(),
        source_name: "eval-corpus".to_string(),
        media_kind: ItemMediaKind::Image,
        interpretation_kind: "ocr".to_string(),
        score,
        snippet: "snippet".to_string(),
    }
}

#[test]
fn retrieval_scoring_handles_hit_at_1_recall_at_5_segment_overlap_and_negatives() {
    // Segment overlap boundary checks.
    assert!(segments_overlap(6000, 12000, 6000, 12000));
    assert!(segments_overlap(5000, 7000, 6000, 12000));
    assert!(!segments_overlap(0, 6000, 6000, 12000));
    assert!(!segments_overlap(12000, 18000, 6000, 12000));

    // Latency percentiles.
    assert!((percentile(&[10.0, 20.0, 30.0, 40.0, 50.0], 50.0) - 30.0).abs() < 1e-6);
    assert!((percentile(&[1.0, 2.0, 3.0, 4.0, 100.0], 95.0) - 100.0).abs() < 1e-6);
    assert_eq!(percentile(&[], 50.0), 0.0);

    // Video segment query: wrong segment at rank 1, right segment at rank 2 -> Hit@1 false, Recall@5 1.0, segment_matched true.
    let seg_query = RetrievalQuery {
        id: "vid-seg".to_string(),
        category: RetrievalCategory::ExactText,
        query: Some("FAILED CANARY 503".to_string()),
        reference_image: None,
        expected_items: vec!["media/clip.mov".to_string()],
        expected_segment_range_ms: Some([6000, 12000]),
        min_visual_similarity: None,
        notes: None,
    };
    let matches_rank2 = vec![
        fake_match("media/clip.mov", Some(0), Some(6000), 10.0),
        fake_match("media/clip.mov", Some(6000), Some(12000), 8.0),
    ];
    let scored = score_retrieval_query(&seg_query, &matches_rank2, 4.2);
    assert!(!scored.hit_at_1);
    assert!((scored.recall_at_5 - 1.0).abs() < 1e-6);
    assert_eq!(scored.segment_matched, Some(true));

    // Video segment query with only non-overlapping segment -> neither Hit@1 nor Recall@5 nor segment match!
    let wrong_only = vec![fake_match("media/clip.mov", Some(0), Some(6000), 10.0)];
    let scored_wrong = score_retrieval_query(&seg_query, &wrong_only, 3.1);
    assert!(!scored_wrong.hit_at_1);
    assert_eq!(scored_wrong.recall_at_5, 0.0);
    assert_eq!(scored_wrong.segment_matched, Some(false));

    // Image similarity excludes exact self-match (the reference image itself) so near-duplicate at rank 2 becomes rank 1.
    let sim_query = RetrievalQuery {
        id: "img-sim".to_string(),
        category: RetrievalCategory::ImageSimilarity,
        query: None,
        reference_image: Some("screenshots/debug_01.png".to_string()),
        expected_items: vec!["screenshots/debug_02.png".to_string()],
        expected_segment_range_ms: None,
        min_visual_similarity: None,
        notes: None,
    };
    let sim_matches = vec![
        fake_match("screenshots/debug_01.png", None, None, 1.0),
        fake_match("screenshots/debug_02.png", None, None, 0.94),
    ];
    let scored_sim = score_retrieval_query(&sim_query, &sim_matches, 2.5);
    assert!(scored_sim.hit_at_1);
    assert!((scored_sim.recall_at_5 - 1.0).abs() < 1e-6);

    // Negative query: 0 matches = pass, >=1 match = false positive.
    let neg_query = RetrievalQuery {
        id: "neg".to_string(),
        category: RetrievalCategory::Negative,
        query: Some("zephyr catamaran".to_string()),
        reference_image: None,
        expected_items: vec![],
        expected_segment_range_ms: None,
        min_visual_similarity: None,
        notes: None,
    };
    assert!(!score_retrieval_query(&neg_query, &[], 1.0).false_positive);
    assert!(
        score_retrieval_query(
            &neg_query,
            &[fake_match("docs/other.txt", None, None, 1.0)],
            1.0
        )
        .false_positive
    );
}

struct StubOcr;
impl OcrInterpreter for StubOcr {
    fn name(&self) -> &str {
        "stub_ocr"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn extract_text(&self, path: &Path) -> Result<String, InterpreterError> {
        let name = path.file_name().unwrap().to_string_lossy();
        if name.contains("debug_01") {
            Ok("borrow of moved value catalog_handle".to_string())
        } else if name.contains("debug_02") {
            Ok("borrow of moved value catalog_handle warning unused".to_string())
        } else {
            Ok(String::new())
        }
    }
}

struct StubPdf;
impl PdfInterpreter for StubPdf {
    fn name(&self) -> &str {
        "stub_pdf"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn extract_text(&self, _path: &Path) -> Result<String, InterpreterError> {
        Ok("INVOICE INV-4821 Acme Cloud".to_string())
    }
}

struct StubVisual;
impl StubVisual {
    fn basis(axis: usize) -> Vec<f32> {
        let mut v = vec![0.0f32; CLIPSTRAL_EMBEDDING_DIM];
        v[axis % CLIPSTRAL_EMBEDDING_DIM] = 1.0;
        v
    }
}
impl VisualEmbeddingInterpreter for StubVisual {
    fn name(&self) -> &str {
        "stub_visual"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn embed_text(&self, text: &str) -> Result<Vec<f32>, InterpreterError> {
        if text.contains("sunset") {
            Ok(Self::basis(1))
        } else if text.contains("zephyr") {
            Ok(Self::basis(99))
        } else {
            Ok(Self::basis(0))
        }
    }
    fn embed_image(&self, path: &Path) -> Result<Vec<f32>, InterpreterError> {
        let name = path.file_name().unwrap().to_string_lossy();
        if name.contains("sunset") {
            Ok(Self::basis(1))
        } else if name.contains("debug_01") || name.contains("debug_02") {
            Ok(Self::basis(2))
        } else {
            Ok(Self::basis(3))
        }
    }
    fn embed_video_frames(&self, _frame_paths: &[PathBuf]) -> Result<Vec<f32>, InterpreterError> {
        Ok(Self::basis(4))
    }
}

#[test]
fn run_retrieval_eval_indexes_isolated_temp_catalog_and_scores_all_categories() {
    let tmp = TempDir::new().unwrap();
    let corpus = tmp.path().join("corpus");
    std::fs::create_dir_all(corpus.join("docs")).unwrap();
    std::fs::create_dir_all(corpus.join("shots")).unwrap();

    std::fs::write(corpus.join("docs/note.md"), "Reciprocal Rank Fusion ADR 0004").unwrap();
    // Minimal dummy PNG files (StubOcr & StubVisual do not decode image bytes).
    std::fs::write(corpus.join("shots/sunset.png"), b"fake-png-sunset").unwrap();
    std::fs::write(corpus.join("shots/debug_01.png"), b"fake-png-debug-1").unwrap();
    std::fs::write(corpus.join("shots/debug_02.png"), b"fake-png-debug-2").unwrap();

    let key = AnswerKey {
        schema_version: "1".to_string(),
        name: "stub-mini".to_string(),
        description: None,
        default_segment_window_secs: Some(6),
        sources: vec![],
        retrieval: organize_everything::eval::RetrievalSection {
            queries: vec![
                RetrievalQuery {
                    id: "txt-1".to_string(),
                    category: RetrievalCategory::ExactText,
                    query: Some("Reciprocal Rank Fusion".to_string()),
                    reference_image: None,
                    expected_items: vec!["docs/note.md".to_string()],
                    expected_segment_range_ms: None,
                    min_visual_similarity: None,
                    notes: None,
                },
                RetrievalQuery {
                    id: "vis-1".to_string(),
                    category: RetrievalCategory::Visual,
                    query: Some("orange sunset landscape".to_string()),
                    reference_image: None,
                    expected_items: vec!["shots/sunset.png".to_string()],
                    expected_segment_range_ms: None,
                    min_visual_similarity: None,
                    notes: None,
                },
                RetrievalQuery {
                    id: "sim-1".to_string(),
                    category: RetrievalCategory::ImageSimilarity,
                    query: None,
                    reference_image: Some("shots/debug_01.png".to_string()),
                    expected_items: vec!["shots/debug_02.png".to_string()],
                    expected_segment_range_ms: None,
                    min_visual_similarity: None,
                    notes: None,
                },
                RetrievalQuery {
                    id: "neg-1".to_string(),
                    category: RetrievalCategory::Negative,
                    query: Some("zephyr catamaran".to_string()),
                    reference_image: None,
                    expected_items: vec![],
                    expected_segment_range_ms: None,
                    min_visual_similarity: Some(0.5),
                    notes: None,
                },
            ],
        },
        clef: Default::default(),
        agent: Default::default(),
    };

    let opts = RetrievalEvalOptions {
        corpus_dir: corpus.clone(),
        answer_key_path: tmp.path().join("answer_key.json"),
        private_mode: false,
        suite_label: "retrieval".to_string(),
        segment_window_secs: Some(6),
        clipstral_model: Some("stub-visual".to_string()),
        clipstral_preset: None,
        max_regression: 0.05,
        top_k: 5,
    };

    // With visual enabled: all 4 queries evaluated and 100% accurate.
    let suite_visual = InterpreterSuite::new(Box::new(StubOcr), Box::new(StubPdf))
        .with_visual(Box::new(StubVisual));
    let sc = run_retrieval_eval(&key, &opts, &suite_visual).expect("run retrieval eval with visual");
    assert_eq!(sc.sync.items_indexed, 4);
    assert_eq!(sc.sync.sync_errors, 0);
    assert!(sc.sync.catalog_bytes > 0);
    let ret = sc.retrieval.as_ref().expect("retrieval scorecard present");
    assert_eq!(ret.evaluated_queries, 4);
    assert_eq!(ret.skipped_queries, 0);
    assert!((ret.hit_at_1 - 1.0).abs() < 1e-6);
    assert!((ret.recall_at_5 - 1.0).abs() < 1e-6);
    assert_eq!(ret.negative_false_positives, 0);
    assert_eq!(ret.negative_false_positive_rate, 0.0);

    // Without visual: visual & image_similarity queries cleanly skipped; exact_text & negative evaluated.
    let suite_lexical = InterpreterSuite::new(Box::new(StubOcr), Box::new(StubPdf));
    let sc_lex =
        run_retrieval_eval(&key, &opts, &suite_lexical).expect("run retrieval eval lexical-only");
    let ret_lex = sc_lex.retrieval.as_ref().expect("retrieval scorecard");
    assert!(!sc_lex.config.visual_enabled);
    assert_eq!(ret_lex.evaluated_queries, 2);
    assert_eq!(ret_lex.skipped_queries, 2);
    assert!((ret_lex.hit_at_1 - 1.0).abs() < 1e-6);
    assert_eq!(ret_lex.negative_false_positives, 0);
}

fn sample_scorecard(
    hit_at_1: f64,
    recall_at_5: f64,
    segment_match_accuracy: f64,
    negative_fp_rate: f64,
) -> Scorecard {
    Scorecard {
        schema_version: "1".to_string(),
        timestamp: "2026-12-05T19:00:00Z".to_string(),
        config: EvalConfig {
            suite: "retrieval".to_string(),
            answer_key_name: "synthetic".to_string(),
            answer_key_path: "evals/answer_key.json".to_string(),
            private_mode: false,
            visual_enabled: false,
            clipstral_model: None,
            clipstral_preset: None,
            segment_window_secs: 6,
            max_regression: 0.05,
        },
        sync: SyncMetrics {
            items_indexed: 24,
            items_updated: 0,
            items_skipped: 0,
            sync_errors: 0,
            sync_error_details: vec![],
            sync_elapsed_ms: 420,
            catalog_bytes: 163_840,
        },
        retrieval: Some(RetrievalScorecard {
            total_queries: 22,
            evaluated_queries: 17,
            skipped_queries: 5,
            positive_queries: 14,
            hit_at_1,
            recall_at_5,
            segment_queries: 2,
            segment_hit_at_1: segment_match_accuracy,
            segment_match_accuracy,
            negative_queries: 3,
            negative_false_positives: if negative_fp_rate > 0.0 { 1 } else { 0 },
            negative_false_positive_rate: negative_fp_rate,
            latency_p50_ms: 1.5,
            latency_p95_ms: 3.8,
            by_category: Default::default(),
            query_results: vec![],
        }),
        clef: None,
        agent: None,
    }
}

#[test]
fn baseline_diff_classifies_pass_improved_and_regressed_and_persists_atomically() {
    let base = sample_scorecard(0.90, 0.95, 1.00, 0.00);

    // Within tolerance -> PASS
    let minor_dip = sample_scorecard(0.87, 0.94, 1.00, 0.00);
    let diff_pass = diff_scorecards(&minor_dip, &base, 0.05);
    assert_eq!(diff_pass.status, DiffStatus::Pass);
    assert!(diff_pass.regressions.is_empty());

    // Clear improvement -> IMPROVED
    let better = sample_scorecard(0.98, 1.00, 1.00, 0.00);
    let diff_imp = diff_scorecards(&better, &base, 0.05);
    assert_eq!(diff_imp.status, DiffStatus::Improved);
    assert!(diff_imp.regressions.is_empty());

    // Hit@1 drop beyond 0.05 tolerance -> REGRESSED
    let worse_hit = sample_scorecard(0.80, 0.95, 1.00, 0.00);
    let diff_reg = diff_scorecards(&worse_hit, &base, 0.05);
    assert_eq!(diff_reg.status, DiffStatus::Regressed);
    assert!(!diff_reg.regressions.is_empty());

    // Negative false-positive jump beyond tolerance -> REGRESSED
    let worse_fp = sample_scorecard(0.90, 0.95, 1.00, 0.33);
    let diff_fp = diff_scorecards(&worse_fp, &base, 0.05);
    assert_eq!(diff_fp.status, DiffStatus::Regressed);

    // Atomic write & round-trip read + plain-English terminal formatting.
    let tmp = TempDir::new().unwrap();
    let baseline_path = tmp.path().join("nested/baseline.json");
    write_scorecard_atomic(&baseline_path, &better).expect("atomic write scorecard");
    let loaded = read_scorecard(&baseline_path).expect("read written scorecard");
    assert_eq!(loaded, better);

    let rendered = format_scorecard_terminal(&worse_hit, Some(&diff_reg));
    assert!(rendered.contains("REGRESSED"));
    assert!(rendered.contains("Hit@1"));
    assert!(rendered.contains("Recall@5"));
}

fn oe_eval_bin() -> &'static str {
    env!("CARGO_BIN_EXE_oe-eval")
}

#[test]
fn oe_eval_cli_runs_real_retrieval_smoke_against_committed_corpus_and_writes_scorecard() {
    let out_tmp = TempDir::new().unwrap();
    let output = std::process::Command::new(oe_eval_bin())
        .current_dir(out_tmp.path())
        .args([
            "run",
            "--suite",
            "retrieval",
            "--corpus",
            &repo_root().join("evals/corpus").display().to_string(),
            "--answer-key",
            &repo_root().join("evals/answer_key.json").display().to_string(),
            "--out-dir",
            &out_tmp.path().display().to_string(),
            "--json",
        ])
        .output()
        .expect("invoke oe-eval binary");

    assert!(
        output.status.success(),
        "oe-eval failed: stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let payload: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("parse oe-eval --json output");
    let scorecard_path = PathBuf::from(
        payload["scorecard_path"]
            .as_str()
            .expect("scorecard_path string"),
    );
    assert!(scorecard_path.is_file(), "timestamped scorecard file must exist");

    let sc: Scorecard =
        serde_json::from_value(payload["scorecard"].clone()).expect("deserialize Scorecard");
    assert_eq!(sc.sync.items_indexed, 24, "all 24 synthetic corpus items indexed");
    assert_eq!(
        sc.sync.sync_errors, 0,
        "zero sync errors including audio-only .mp4 and U+202F files"
    );
    assert!(sc.sync.catalog_bytes > 0);

    let ret = sc.retrieval.as_ref().expect("retrieval scorecard");
    assert_eq!(ret.positive_queries, 14, "14 exact_text queries evaluated without --visual");
    assert_eq!(ret.skipped_queries, 5, "4 visual + 1 image_similarity skipped without --visual");
    assert_eq!(ret.negative_queries, 3);
    assert_eq!(
        ret.negative_false_positives, 0,
        "zero false positives on negative queries"
    );
    assert!(
        ret.hit_at_1 >= 0.90,
        "expected Hit@1 >= 0.90 on committed corpus, got {:.3} (results: {:?})",
        ret.hit_at_1,
        ret.query_results
    );
    assert!(
        ret.recall_at_5 >= 0.95,
        "expected Recall@5 >= 0.95 on committed corpus, got {:.3}",
        ret.recall_at_5
    );
    assert_eq!(
        ret.segment_queries, 2,
        "both video keyframe OCR segment queries evaluated"
    );
    assert!(
        (ret.segment_match_accuracy - 1.0).abs() < 1e-6,
        "expected 100% video Segment match accuracy, got {:.3} (results: {:?})",
        ret.segment_match_accuracy,
        ret.query_results
    );
}

#[test]
fn oe_eval_cli_baseline_diff_gates_regressions_and_supports_update_baseline() {
    let tmp = TempDir::new().unwrap();
    let corpus = tmp.path().join("mini_corpus");
    std::fs::create_dir_all(&corpus).unwrap();
    std::fs::write(corpus.join("alpha.txt"), "quantum flux capacitor calibration").unwrap();
    std::fs::write(corpus.join("beta.txt"), "quarterly financial audit report").unwrap();

    let key_path = tmp.path().join("key.json");
    let key_json = serde_json::json!({
        "schema_version": "1",
        "name": "cli-baseline-test",
        "retrieval": {
            "queries": [
                {
                    "id": "q-alpha",
                    "category": "exact_text",
                    "query": "flux capacitor calibration",
                    "expected_items": ["alpha.txt"]
                },
                {
                    "id": "q-miss",
                    "category": "exact_text",
                    "query": "nonexistent keyword phrase",
                    "expected_items": ["beta.txt"]
                },
                {
                    "id": "q-neg",
                    "category": "negative",
                    "query": "zephyr submarine blueprints",
                    "expected_items": []
                }
            ]
        }
    });
    std::fs::write(&key_path, serde_json::to_string_pretty(&key_json).unwrap()).unwrap();

    let baseline_path = tmp.path().join("baseline.json");
    let out_dir = tmp.path().join("results");

    // 1. Capture initial baseline via --update-baseline (Hit@1 = 0.50).
    let init_out = std::process::Command::new(oe_eval_bin())
        .args([
            "run",
            "--suite",
            "retrieval",
            "--corpus",
            &corpus.display().to_string(),
            "--answer-key",
            &key_path.display().to_string(),
            "--baseline",
            &baseline_path.display().to_string(),
            "--out-dir",
            &out_dir.display().to_string(),
            "--update-baseline",
            "--json",
        ])
        .output()
        .expect("run initial update-baseline");
    assert!(
        init_out.status.success(),
        "initial --update-baseline failed: {}",
        String::from_utf8_lossy(&init_out.stderr)
    );
    assert!(baseline_path.is_file(), "baseline.json should be written");

    // 2. Re-run against identical baseline -> PASS (exit 0).
    let pass_out = std::process::Command::new(oe_eval_bin())
        .args([
            "run",
            "--suite",
            "retrieval",
            "--corpus",
            &corpus.display().to_string(),
            "--answer-key",
            &key_path.display().to_string(),
            "--baseline",
            &baseline_path.display().to_string(),
            "--out-dir",
            &out_dir.display().to_string(),
            "--json",
        ])
        .output()
        .expect("run pass check");
    assert!(pass_out.status.success());
    let pass_payload: serde_json::Value = serde_json::from_slice(&pass_out.stdout).unwrap();
    assert_eq!(pass_payload["baseline_diff"]["status"], "PASS");

    // 3. Raise baseline Hit@1 to 1.00 so current 0.50 regresses -> REGRESSED (non-zero exit!).
    let mut strict_base = read_scorecard(&baseline_path).unwrap();
    strict_base.retrieval.as_mut().unwrap().hit_at_1 = 1.0;
    strict_base.retrieval.as_mut().unwrap().recall_at_5 = 1.0;
    write_scorecard_atomic(&baseline_path, &strict_base).unwrap();

    let reg_out = std::process::Command::new(oe_eval_bin())
        .args([
            "run",
            "--suite",
            "retrieval",
            "--corpus",
            &corpus.display().to_string(),
            "--answer-key",
            &key_path.display().to_string(),
            "--baseline",
            &baseline_path.display().to_string(),
            "--out-dir",
            &out_dir.display().to_string(),
            "--max-regression",
            "0.05",
        ])
        .output()
        .expect("run regression check");
    assert!(
        !reg_out.status.success(),
        "expected non-zero exit code on regression"
    );
    let stdout = String::from_utf8_lossy(&reg_out.stdout);
    assert!(
        stdout.contains("REGRESSED"),
        "expected plain-English REGRESSED verdict in stdout, got:\n{stdout}"
    );

    // 4. Lower baseline Hit@1 to 0.20 so current 0.50 improves -> IMPROVED (exit 0).
    let mut low_base = read_scorecard(&baseline_path).unwrap();
    low_base.retrieval.as_mut().unwrap().hit_at_1 = 0.2;
    low_base.retrieval.as_mut().unwrap().recall_at_5 = 0.2;
    write_scorecard_atomic(&baseline_path, &low_base).unwrap();

    let imp_out = std::process::Command::new(oe_eval_bin())
        .args([
            "run",
            "--suite",
            "retrieval",
            "--corpus",
            &corpus.display().to_string(),
            "--answer-key",
            &key_path.display().to_string(),
            "--baseline",
            &baseline_path.display().to_string(),
            "--out-dir",
            &out_dir.display().to_string(),
            "--json",
        ])
        .output()
        .expect("run improved check");
    assert!(imp_out.status.success());
    let imp_payload: serde_json::Value = serde_json::from_slice(&imp_out.stdout).unwrap();
    assert_eq!(imp_payload["baseline_diff"]["status"], "IMPROVED");
}

#[test]
fn oe_eval_cli_private_answer_key_runs_isolated_against_external_folder() {
    let tmp = TempDir::new().unwrap();
    let private_docs = tmp.path().join("owner_screens");
    std::fs::create_dir_all(&private_docs).unwrap();
    std::fs::write(
        private_docs.join("tax_notice_2026.txt"),
        "Private Owner Notice Reference PRIV-7712",
    )
    .unwrap();

    let private_key_path = tmp.path().join("private-eval.json");
    let private_key = serde_json::json!({
        "schema_version": "1",
        "name": "owner-private-local",
        "sources": [
            {
                "name": "owner-screens",
                "root": private_docs.display().to_string()
            }
        ],
        "retrieval": {
            "queries": [
                {
                    "id": "priv-1",
                    "category": "exact_text",
                    "query": "PRIV-7712",
                    "expected_items": ["tax_notice_2026.txt"]
                }
            ]
        }
    });
    std::fs::write(
        &private_key_path,
        serde_json::to_string_pretty(&private_key).unwrap(),
    )
    .unwrap();

    let out_dir = tmp.path().join("private_results");
    let out = std::process::Command::new(oe_eval_bin())
        .current_dir(repo_root())
        .args([
            "run",
            "--suite",
            "retrieval",
            "--private-answer-key",
            &private_key_path.display().to_string(),
            "--out-dir",
            &out_dir.display().to_string(),
            "--json",
        ])
        .output()
        .expect("run private answer key eval");

    assert!(
        out.status.success(),
        "private eval failed: stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let payload: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(payload["scorecard"]["config"]["private_mode"], true);
    assert_eq!(payload["scorecard"]["sync"]["items_indexed"], 1);
    assert_eq!(payload["scorecard"]["retrieval"]["hit_at_1"], 1.0);
    assert!(
        payload.get("baseline_diff").is_none() || payload["baseline_diff"].is_null(),
        "private mode without explicit --baseline should not diff against committed synthetic baseline"
    );

    // Refuses --update-baseline in private mode unless an explicit --baseline path is supplied.
    let guard_out = std::process::Command::new(oe_eval_bin())
        .current_dir(repo_root())
        .args([
            "run",
            "--suite",
            "retrieval",
            "--private-answer-key",
            &private_key_path.display().to_string(),
            "--out-dir",
            &out_dir.display().to_string(),
            "--update-baseline",
        ])
        .output()
        .expect("run private update-baseline guard");
    assert!(
        !guard_out.status.success(),
        "private mode must refuse --update-baseline without explicit --baseline"
    );

    // Refuses --update-baseline in private mode if --baseline points inside repo's evals/ directory!
    for bad_baseline in [
        "evals/baseline.json".to_string(),
        "evals/private-leak.json".to_string(),
        repo_root().join("evals/baseline.json").display().to_string(),
        "./evals/../evals/baseline.json".to_string(),
    ] {
        let leak_out = std::process::Command::new(oe_eval_bin())
            .current_dir(repo_root())
            .args([
                "run",
                "--suite",
                "retrieval",
                "--private-answer-key",
                &private_key_path.display().to_string(),
                "--out-dir",
                &out_dir.display().to_string(),
                "--baseline",
                &bad_baseline,
                "--update-baseline",
            ])
            .output()
            .expect("run private repo-evals guard");
        assert!(
            !leak_out.status.success(),
            "private mode must refuse --update-baseline for '{bad_baseline}'; stdout={}",
            String::from_utf8_lossy(&leak_out.stdout)
        );
        let stderr = String::from_utf8_lossy(&leak_out.stderr);
        assert!(
            stderr.contains("evals/"),
            "expected evals/ protection error for '{bad_baseline}', got: {stderr}"
        );
    }

    // Omitting --out-dir in private mode defaults to $HOME/.local/share/organize-everything/eval-results.
    let fake_home = tmp.path().join("fake_home");
    std::fs::create_dir_all(&fake_home).unwrap();
    let default_out_run = std::process::Command::new(oe_eval_bin())
        .current_dir(repo_root())
        .env("HOME", &fake_home)
        .args([
            "run",
            "--suite",
            "retrieval",
            "--private-answer-key",
            &private_key_path.display().to_string(),
            "--json",
        ])
        .output()
        .expect("run private eval with default out-dir");
    assert!(
        default_out_run.status.success(),
        "private eval default out-dir failed: stderr={}",
        String::from_utf8_lossy(&default_out_run.stderr)
    );
    let default_payload: serde_json::Value =
        serde_json::from_slice(&default_out_run.stdout).unwrap();
    let saved_path = PathBuf::from(default_payload["scorecard_path"].as_str().unwrap());
    let expected_private_dir = fake_home.join(".local/share/organize-everything/eval-results");
    assert!(
        saved_path.starts_with(&expected_private_dir),
        "private default scorecard should save under {}, got {}",
        expected_private_dir.display(),
        saved_path.display()
    );
    assert!(saved_path.is_file());
}

#[test]
fn answer_key_validates_source_path_traversal_and_non_finite_similarity_and_resolves_multi_source() {
    let tmp = TempDir::new().unwrap();

    // Reject path traversal, empty, control char, and duplicate source names + empty root.
    let invalid_sources_cases: Vec<serde_json::Value> = vec![
        serde_json::json!([{"name": "../escape", "root": "/tmp"}]),
        serde_json::json!([{"name": "..", "root": "/tmp"}]),
        serde_json::json!([{"name": ".", "root": "/tmp"}]),
        serde_json::json!([{"name": "a/b", "root": "/tmp"}]),
        serde_json::json!([{"name": "a\\b", "root": "/tmp"}]),
        serde_json::json!([{"name": "bad\nname", "root": "/tmp"}]),
        serde_json::json!([{"name": "   ", "root": "/tmp"}]),
        serde_json::json!([{"name": "ok", "root": "   "}]),
        serde_json::json!([{"name": "dup", "root": "/tmp"}, {"name": "dup", "root": "/var"}]),
    ];
    for (idx, sources) in invalid_sources_cases.into_iter().enumerate() {
        let p = tmp.path().join(format!("bad_src_{idx}.json"));
        let doc = serde_json::json!({
            "schema_version": "1",
            "name": "bad-source-test",
            "sources": sources
        });
        std::fs::write(&p, serde_json::to_string_pretty(&doc).unwrap()).unwrap();
        let err = AnswerKey::load(&p).expect_err(&format!("case {idx} should fail validation"));
        assert!(
            matches!(err, organize_everything::eval::EvalError::InvalidAnswerKey { .. }),
            "expected InvalidAnswerKey for case {idx}, got {err:?}"
        );
    }

    // Shared multi-source `<source_name>/<relative_path>` resolver disambiguates identical filenames.
    let src_a = tmp.path().join("src_a");
    let src_b = tmp.path().join("src_b");
    std::fs::create_dir_all(&src_a).unwrap();
    std::fs::create_dir_all(&src_b).unwrap();
    let file_a = src_a.join("shared.png");
    let file_b = src_b.join("shared.png");
    std::fs::write(&file_a, b"a").unwrap();
    std::fs::write(&file_b, b"b").unwrap();
    let sources = vec![
        AnswerKeySource {
            name: "alpha".to_string(),
            root: src_a.display().to_string(),
        },
        AnswerKeySource {
            name: "beta".to_string(),
            root: src_b.display().to_string(),
        },
    ];
    assert_eq!(
        resolve_source_item_path(&sources, "beta/shared.png"),
        Some(file_b.clone())
    );
    assert_eq!(
        resolve_source_item_path(&sources, "alpha/shared.png"),
        Some(file_a.clone())
    );
    assert_eq!(
        resolve_source_item_path(&sources, "shared.png"),
        Some(file_a)
    );
    assert_eq!(
        resolve_source_item_path(&sources, &file_b.display().to_string()),
        Some(file_b)
    );

    // Millisecond filename timestamp format check: YYYYMMDD-HHMMSS-mmmZ.
    let ts = utc_timestamp_filename();
    assert_eq!(ts.len(), 20, "expected YYYYMMDD-HHMMSS-mmmZ, got '{ts}'");
    assert!(ts.ends_with('Z'));
}

#[test]
fn oe_eval_run_validates_max_regression_and_explicit_missing_baseline_and_fails_closed_on_nan() {
    let tmp = TempDir::new().unwrap();
    let corpus = tmp.path().join("corpus");
    std::fs::create_dir_all(&corpus).unwrap();
    std::fs::write(corpus.join("doc.txt"), "hello world").unwrap();
    let key_path = tmp.path().join("key.json");
    let key_json = serde_json::json!({
        "schema_version": "1",
        "name": "validation-test",
        "retrieval": {
            "queries": [
                {
                    "id": "q1",
                    "category": "exact_text",
                    "query": "hello",
                    "expected_items": ["doc.txt"]
                }
            ]
        }
    });
    std::fs::write(&key_path, serde_json::to_string_pretty(&key_json).unwrap()).unwrap();

    // 1. Invalid --max-regression (negative, NaN, inf) rejected immediately.
    for bad in ["-0.05", "NaN", "inf", "-inf"] {
        let out = std::process::Command::new(oe_eval_bin())
            .args([
                "run",
                "--suite",
                "retrieval",
                "--corpus",
                &corpus.display().to_string(),
                "--answer-key",
                &key_path.display().to_string(),
                "--out-dir",
                &tmp.path().join("res").display().to_string(),
                "--max-regression",
                bad,
            ])
            .output()
            .expect("invoke oe-eval with bad max-regression");
        assert!(
            !out.status.success(),
            "--max-regression {bad} must fail; stdout={}",
            String::from_utf8_lossy(&out.stdout)
        );
    }

    // 2. Explicitly passing a missing --baseline without --update-baseline MUST fail non-zero!
    let missing_baseline = tmp.path().join("does-not-exist-baseline.json");
    let missing_out = std::process::Command::new(oe_eval_bin())
        .args([
            "run",
            "--suite",
            "retrieval",
            "--corpus",
            &corpus.display().to_string(),
            "--answer-key",
            &key_path.display().to_string(),
            "--out-dir",
            &tmp.path().join("res").display().to_string(),
            "--baseline",
            &missing_baseline.display().to_string(),
        ])
        .output()
        .expect("invoke oe-eval with missing explicit baseline");
    assert!(
        !missing_out.status.success(),
        "explicit missing --baseline without --update-baseline must fail"
    );
    let missing_stderr = String::from_utf8_lossy(&missing_out.stderr);
    assert!(
        missing_stderr.contains("baseline") && missing_stderr.contains("not found"),
        "expected helpful missing baseline error, got: {missing_stderr}"
    );

    // 3. diff_scorecards fails closed (Regressed) on NaN/Inf values or NaN tolerance.
    let base = sample_scorecard(0.90, 0.95, 1.00, 0.00);
    let nan_sc = sample_scorecard(f64::NAN, 0.95, 1.00, 0.00);
    let diff_nan = diff_scorecards(&nan_sc, &base, 0.05);
    assert_eq!(diff_nan.status, DiffStatus::Regressed);

    let inf_sc = sample_scorecard(f64::INFINITY, 0.95, 1.00, 0.00);
    let diff_inf = diff_scorecards(&inf_sc, &base, 0.05);
    assert_eq!(diff_inf.status, DiffStatus::Regressed);

    let diff_nan_tol = diff_scorecards(&base, &base, f64::NAN);
    assert_eq!(diff_nan_tol.status, DiffStatus::Regressed);
}
