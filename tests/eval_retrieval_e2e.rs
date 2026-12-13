use everyindex::catalog::Match;
use everyindex::connector::ItemMediaKind;
use everyindex::eval::{
    AnswerKey, AnswerKeySource, DiffStatus, EvalConfig, RetrievalCategory, RetrievalEvalOptions,
    RetrievalQuery, RetrievalScorecard, Scorecard, SyncMetrics, corpus_size_bytes, diff_scorecards,
    format_scorecard_terminal, percentile, read_scorecard, resolve_source_item_path,
    run_retrieval_eval, score_retrieval_query, segments_overlap, utc_timestamp_filename,
    write_scorecard_atomic,
};
use everyindex::interpreter::{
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
        peer: None,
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
        requires_speech: false,
        notes: None,
    };
    let matches_rank2 = vec![
        fake_match("media/clip.mov", Some(0), Some(6000), 10.0),
        fake_match("media/clip.mov", Some(6000), Some(12000), 8.0),
    ];
    let scored = score_retrieval_query(&seg_query, &matches_rank2, 4.2);
    assert!(!scored.hit_at_1);
    assert!((scored.recall_at_5 - 1.0).abs() < 1e-6);
    assert!((scored.reciprocal_rank - 0.5).abs() < 1e-6);
    assert_eq!(scored.segment_matched, Some(true));
    assert_eq!(scored.temporal_iou, Some(1.0));

    // Video segment query with only non-overlapping segment -> neither Hit@1 nor Recall@5 nor segment match!
    let wrong_only = vec![fake_match("media/clip.mov", Some(0), Some(6000), 10.0)];
    let scored_wrong = score_retrieval_query(&seg_query, &wrong_only, 3.1);
    assert!(!scored_wrong.hit_at_1);
    assert_eq!(scored_wrong.recall_at_5, 0.0);
    assert_eq!(scored_wrong.segment_matched, Some(false));
    assert_eq!(scored_wrong.temporal_iou, Some(0.0));

    // Image similarity grades caller-visible ranking directly (no self-stripping) while exposing
    // non_self_hit_at_1 separately for operators.
    let sim_query = RetrievalQuery {
        id: "img-sim".to_string(),
        category: RetrievalCategory::ImageSimilarity,
        query: None,
        reference_image: Some("screenshots/debug_01.png".to_string()),
        expected_items: vec!["screenshots/debug_02.png".to_string()],
        expected_segment_range_ms: None,
        min_visual_similarity: None,
        requires_speech: false,
        notes: None,
    };
    let sim_matches = vec![
        fake_match("screenshots/debug_01.png", None, None, 1.0),
        fake_match("screenshots/debug_02.png", None, None, 0.94),
    ];
    let scored_sim = score_retrieval_query(&sim_query, &sim_matches, 2.5);
    assert!(
        !scored_sim.hit_at_1,
        "caller-visible rank 1 is self, not expected neighbor"
    );
    assert_eq!(scored_sim.non_self_hit_at_1, Some(true));
    assert!((scored_sim.recall_at_5 - 1.0).abs() < 1e-6);
    assert!((scored_sim.reciprocal_rank - 0.5).abs() < 1e-6);

    // Negative query: 0 matches = pass, >=1 match = false positive.
    let neg_query = RetrievalQuery {
        id: "neg".to_string(),
        category: RetrievalCategory::Negative,
        query: Some("zephyr catamaran".to_string()),
        reference_image: None,
        expected_items: vec![],
        expected_segment_range_ms: None,
        min_visual_similarity: None,
        requires_speech: false,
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

    std::fs::write(
        corpus.join("docs/note.md"),
        "Reciprocal Rank Fusion ADR 0004",
    )
    .unwrap();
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
        retrieval: everyindex::eval::RetrievalSection {
            queries: vec![
                RetrievalQuery {
                    id: "txt-1".to_string(),
                    category: RetrievalCategory::ExactText,
                    query: Some("Reciprocal Rank Fusion".to_string()),
                    reference_image: None,
                    expected_items: vec!["docs/note.md".to_string()],
                    expected_segment_range_ms: None,
                    min_visual_similarity: None,
                    requires_speech: false,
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
                    requires_speech: false,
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
                    requires_speech: false,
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
                    requires_speech: false,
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

    // With visual enabled: all 4 queries evaluated; Recall@5 is 1.0 (image_similarity hits
    // debug_02 at rank 2 behind self debug_01 under caller-visible grading, with non_self_hit_at_1 = Some(true)).
    let suite_visual = InterpreterSuite::new(Box::new(StubOcr), Box::new(StubPdf))
        .with_visual(Box::new(StubVisual));
    let sc =
        run_retrieval_eval(&key, &opts, &suite_visual).expect("run retrieval eval with visual");
    assert_eq!(sc.sync.items_indexed, 4);
    assert_eq!(sc.sync.sync_errors, 0);
    assert!(sc.sync.catalog_bytes > 0);
    let ret = sc.retrieval.as_ref().expect("retrieval scorecard present");
    assert_eq!(ret.evaluated_queries, 4);
    assert_eq!(ret.skipped_queries, 0);
    assert!((ret.recall_at_5 - 1.0).abs() < 1e-6);
    assert!(ret.mrr.unwrap_or(0.0) >= 0.80);
    assert_eq!(ret.non_self_hit_at_1, Some(1.0));
    let sim_res = ret
        .query_results
        .iter()
        .find(|q| q.id == "sim-1")
        .expect("sim-1 present");
    assert_eq!(sim_res.non_self_hit_at_1, Some(true));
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
            speech_enabled: false,
            semantic_enabled: false,
            semantic_model: None,
            clipstral_model: None,
            clipstral_preset: None,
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
            total_queries: 23,
            evaluated_queries: 17,
            skipped_queries: 6,
            positive_queries: 14,
            hit_at_1,
            recall_at_5,
            mrr: Some(hit_at_1),
            non_self_hit_at_1: None,
            segment_queries: 2,
            segment_hit_at_1: segment_match_accuracy,
            segment_match_accuracy,
            segment_temporal_iou: Some(segment_match_accuracy),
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

fn eidx_eval_bin() -> &'static str {
    env!("CARGO_BIN_EXE_eidx-eval")
}

#[test]
fn eidx_eval_cli_runs_real_retrieval_smoke_against_committed_corpus_and_writes_scorecard() {
    let out_tmp = TempDir::new().unwrap();
    let output = std::process::Command::new(eidx_eval_bin())
        .current_dir(out_tmp.path())
        .args([
            "run",
            "--suite",
            "retrieval",
            "--corpus",
            &repo_root().join("evals/corpus").display().to_string(),
            "--answer-key",
            &repo_root()
                .join("evals/answer_key.json")
                .display()
                .to_string(),
            "--out-dir",
            &out_tmp.path().display().to_string(),
            "--json",
        ])
        .output()
        .expect("invoke eidx-eval binary");

    assert!(
        output.status.success(),
        "eidx-eval failed: stdout={}\nstderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let payload: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("parse eidx-eval --json output");
    let scorecard_path = PathBuf::from(
        payload["scorecard_path"]
            .as_str()
            .expect("scorecard_path string"),
    );
    assert!(
        scorecard_path.is_file(),
        "timestamped scorecard file must exist"
    );

    let sc: Scorecard =
        serde_json::from_value(payload["scorecard"].clone()).expect("deserialize Scorecard");
    assert_eq!(
        sc.sync.items_indexed, 25,
        "all 25 synthetic corpus items indexed"
    );
    assert_eq!(
        sc.sync.sync_errors, 0,
        "zero sync errors including audio-only .mp4 and U+202F files"
    );
    assert!(sc.sync.catalog_bytes > 0);
    assert!(sc.config.corpus_fingerprint.is_some());

    let ret = sc.retrieval.as_ref().expect("retrieval scorecard");
    assert_eq!(
        ret.positive_queries, 14,
        "14 exact_text queries evaluated without --visual/--speech"
    );
    assert_eq!(
        ret.skipped_queries, 6,
        "4 visual + 1 image_similarity + 1 speech_transcript skipped without --visual/--speech"
    );
    assert_eq!(ret.negative_queries, 3);
    assert_eq!(
        ret.negative_false_positives, 0,
        "zero false positives on negative queries"
    );
    assert!(
        ret.hit_at_1 >= 0.85,
        "expected Hit@1 >= 0.85 on committed corpus at default 30s window, got {:.3} (results: {:?})",
        ret.hit_at_1,
        ret.query_results
    );
    assert!(
        ret.recall_at_5 >= 0.90,
        "expected Recall@5 >= 0.90 on committed corpus at default 30s window, got {:.3}",
        ret.recall_at_5
    );
    assert_eq!(
        ret.segment_queries, 2,
        "both video keyframe OCR segment queries evaluated"
    );
    assert!(
        ret.segment_temporal_iou.unwrap_or(0.0) >= 0.40,
        "expected segment_temporal_iou >= 0.40 at default 30s window, got {:?}",
        ret.segment_temporal_iou
    );
}

#[test]
fn eidx_eval_cli_baseline_diff_gates_regressions_and_supports_update_baseline() {
    let tmp = TempDir::new().unwrap();
    let corpus = tmp.path().join("mini_corpus");
    std::fs::create_dir_all(&corpus).unwrap();
    std::fs::write(
        corpus.join("alpha.txt"),
        "quantum flux capacitor calibration",
    )
    .unwrap();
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
    let init_out = std::process::Command::new(eidx_eval_bin())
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
    let pass_out = std::process::Command::new(eidx_eval_bin())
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

    // 3. Raise baseline Hit@1 to 1.00 (including per-query cohort records) so current 0.50 regresses -> REGRESSED!
    let mut strict_base = read_scorecard(&baseline_path).unwrap();
    let strict_ret = strict_base.retrieval.as_mut().unwrap();
    strict_ret.hit_at_1 = 1.0;
    strict_ret.recall_at_5 = 1.0;
    strict_ret.mrr = Some(1.0);
    for q in &mut strict_ret.query_results {
        if q.id == "q-miss" {
            q.hit_at_1 = true;
            q.recall_at_5 = 1.0;
            q.reciprocal_rank = 1.0;
        }
    }
    write_scorecard_atomic(&baseline_path, &strict_base).unwrap();

    let reg_out = std::process::Command::new(eidx_eval_bin())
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

    // 4. Lower baseline Hit@1 to 0.0 (including per-query cohort records) so current 0.50 improves -> IMPROVED (exit 0).
    let mut low_base = read_scorecard(&baseline_path).unwrap();
    let low_ret = low_base.retrieval.as_mut().unwrap();
    low_ret.hit_at_1 = 0.0;
    low_ret.recall_at_5 = 0.0;
    low_ret.mrr = Some(0.0);
    for q in &mut low_ret.query_results {
        if q.id == "q-alpha" || q.id == "q-miss" {
            q.hit_at_1 = false;
            q.recall_at_5 = 0.0;
            q.reciprocal_rank = 0.0;
        }
    }
    write_scorecard_atomic(&baseline_path, &low_base).unwrap();

    let imp_out = std::process::Command::new(eidx_eval_bin())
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
fn eidx_eval_cli_private_answer_key_runs_isolated_against_external_folder() {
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
    let out = std::process::Command::new(eidx_eval_bin())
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
    let guard_out = std::process::Command::new(eidx_eval_bin())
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
        repo_root()
            .join("evals/baseline.json")
            .display()
            .to_string(),
        "./evals/../evals/baseline.json".to_string(),
    ] {
        let leak_out = std::process::Command::new(eidx_eval_bin())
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

    // Omitting --out-dir in private mode defaults to $HOME/.local/share/everyindex/eval-results.
    let fake_home = tmp.path().join("fake_home");
    std::fs::create_dir_all(&fake_home).unwrap();
    let default_out_run = std::process::Command::new(eidx_eval_bin())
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
    let expected_private_dir =
        std::fs::canonicalize(fake_home.join(".local/share/everyindex/eval-results")).unwrap();
    assert!(
        saved_path.starts_with(&expected_private_dir),
        "private default scorecard should save under {}, got {}",
        expected_private_dir.display(),
        saved_path.display()
    );
    assert!(saved_path.is_file());
}

#[test]
fn answer_key_validates_source_path_traversal_and_non_finite_similarity_and_resolves_multi_source()
{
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
            matches!(err, everyindex::eval::EvalError::InvalidAnswerKey { .. }),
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
fn eidx_eval_run_validates_max_regression_and_explicit_missing_baseline_and_fails_closed_on_nan() {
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
        let out = std::process::Command::new(eidx_eval_bin())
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
            .expect("invoke eidx-eval with bad max-regression");
        assert!(
            !out.status.success(),
            "--max-regression {bad} must fail; stdout={}",
            String::from_utf8_lossy(&out.stdout)
        );
    }

    // 2. Explicitly passing a missing --baseline without --update-baseline MUST fail non-zero!
    let missing_baseline = tmp.path().join("does-not-exist-baseline.json");
    let missing_out = std::process::Command::new(eidx_eval_bin())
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
        .expect("invoke eidx-eval with missing explicit baseline");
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

#[test]
fn retrieval_scoring_enforces_segment_iou_and_multi_source_prefix_disambiguation() {
    use everyindex::eval::{match_hits_expected_item_in_sources, segment_temporal_iou};

    // 1. Cargo.toml declares default-run = "eidx" (A14).
    let cargo_toml =
        std::fs::read_to_string(repo_root().join("Cargo.toml")).expect("read Cargo.toml");
    assert!(
        cargo_toml.contains("default-run = \"eidx\""),
        "Cargo.toml must declare default-run = \"eidx\""
    );

    // 2. Segment temporal IoU precision (F3/O4/A9/S7/G6).
    assert!((segment_temporal_iou(0, 30_000, [12_000, 24_000]) - 0.40).abs() < 1e-6);
    assert!((segment_temporal_iou(0, 30_000, [15_000, 30_000]) - 0.50).abs() < 1e-6);
    assert!((segment_temporal_iou(15_000, 30_000, [15_000, 30_000]) - 1.00).abs() < 1e-6);
    assert_eq!(segment_temporal_iou(0, 15_000, [15_000, 30_000]), 0.0);

    let seg_q = RetrievalQuery {
        id: "seg-iou".to_string(),
        category: RetrievalCategory::ExactText,
        query: Some("AURORA BILLING LEDGER 7742".to_string()),
        reference_image: None,
        expected_items: vec!["media/product_demo_clip.mp4".to_string()],
        expected_segment_range_ms: Some([12_000, 24_000]),
        min_visual_similarity: None,
        requires_speech: false,
        notes: None,
    };
    let coarse_30s = vec![fake_match(
        "media/product_demo_clip.mp4",
        Some(0),
        Some(30_000),
        5.0,
    )];
    let scored_coarse = score_retrieval_query(&seg_q, &coarse_30s, 1.0);
    assert!(
        scored_coarse.hit_at_1,
        "item-level hit_at_1 counts positive overlap on the right item"
    );
    assert_eq!(
        scored_coarse.segment_hit_at_1,
        Some(false),
        "temporal precision 0.40 < 0.60 must NOT count as strict segment_hit_at_1"
    );
    assert_eq!(scored_coarse.segment_matched, Some(false));
    assert!((scored_coarse.temporal_iou.unwrap() - 0.40).abs() < 1e-6);

    let tight_12s = vec![fake_match(
        "media/product_demo_clip.mp4",
        Some(12_000),
        Some(24_000),
        5.0,
    )];
    let scored_tight = score_retrieval_query(&seg_q, &tight_12s, 1.0);
    assert!(scored_tight.hit_at_1);
    assert_eq!(scored_tight.segment_hit_at_1, Some(true));
    assert_eq!(scored_tight.segment_matched, Some(true));
    assert!((scored_tight.temporal_iou.unwrap() - 1.0).abs() < 1e-6);

    // 3. Strict multi-source prefix disambiguation (A7).
    let mut wrong_source_match = fake_match("receipts/invoice.txt", None, None, 1.0);
    wrong_source_match.source_name = "archive".to_string();
    wrong_source_match.locator = "/tmp/archive/receipts/invoice.txt".to_string();
    assert!(
        !match_hits_expected_item_in_sources(
            &wrong_source_match,
            "receipts/invoice.txt",
            &["receipts", "archive"],
        ),
        "archive/receipts/invoice.txt must NOT match expected 'receipts/invoice.txt' when 'receipts' is a source name"
    );
    let mut right_source_match = fake_match("invoice.txt", None, None, 1.0);
    right_source_match.source_name = "receipts".to_string();
    right_source_match.locator = "/tmp/receipts/invoice.txt".to_string();
    assert!(match_hits_expected_item_in_sources(
        &right_source_match,
        "receipts/invoice.txt",
        &["receipts", "archive"],
    ));
}

#[test]
fn retrieval_cohort_diff_never_marks_skipped_baseline_failure_as_improved() {
    use everyindex::eval::QueryEvalResult;

    // Cohort-intersection diffing: skipping a failed baseline query MUST NOT look IMPROVED (F2/O3/A1/S1/G1).
    let mut base_sc = sample_scorecard(0.50, 0.50, 1.0, 0.0);
    base_sc.config.visual_enabled = true;
    base_sc.retrieval.as_mut().unwrap().query_results = vec![
        QueryEvalResult {
            id: "q-text".to_string(),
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
        },
        QueryEvalResult {
            id: "q-visual-fail".to_string(),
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
            latency_ms: 2.0,
            top_matches: vec![],
        },
    ];
    let mut cand_dropped = base_sc.clone();
    cand_dropped.config.visual_enabled = false;
    let cand_ret = cand_dropped.retrieval.as_mut().unwrap();
    cand_ret.hit_at_1 = 1.0;
    cand_ret.recall_at_5 = 1.0;
    cand_ret.mrr = Some(1.0);
    cand_ret.query_results[1].skipped = true;

    let cohort_diff = diff_scorecards(&cand_dropped, &base_sc, 0.05);
    assert_eq!(
        cohort_diff.status,
        DiffStatus::Regressed,
        "dropping a failed visual query must fail closed (REGRESSED), never IMPROVED"
    );
    assert!(
        !cohort_diff.coverage_mismatches.is_empty(),
        "expected coverage_mismatches populated"
    );
    let hit1_metric = cohort_diff
        .metrics
        .iter()
        .find(|m| m.metric == "retrieval.hit_at_1")
        .expect("retrieval.hit_at_1 present");
    assert!(
        (hit1_metric.delta - 0.0).abs() < 1e-6,
        "common-cohort delta over shared q-text must be 0.0, not +0.50: {hit1_metric:?}"
    );
}

#[test]
fn retrieval_negative_query_reports_real_visual_matches_without_eval_floor() {
    // Negative query without explicit min_visual_similarity does NOT inject eval-only 0.45 floor (F1/O1/S5/G3).
    let tmp = TempDir::new().unwrap();
    let neg_corpus = tmp.path().join("neg_corpus");
    std::fs::create_dir_all(&neg_corpus).unwrap();
    std::fs::write(neg_corpus.join("sunset.png"), b"fake-png").unwrap();
    let neg_key = AnswerKey {
        schema_version: "1".to_string(),
        name: "neg-floor-test".to_string(),
        description: None,
        default_segment_window_secs: Some(30),
        sources: vec![],
        retrieval: everyindex::eval::RetrievalSection {
            queries: vec![RetrievalQuery {
                id: "neg-no-floor".to_string(),
                category: RetrievalCategory::Negative,
                query: Some("sunset".to_string()),
                reference_image: None,
                expected_items: vec![],
                expected_segment_range_ms: None,
                min_visual_similarity: None,
                requires_speech: false,
                notes: None,
            }],
        },
        clef: Default::default(),
        agent: Default::default(),
    };
    let neg_opts = RetrievalEvalOptions {
        corpus_dir: neg_corpus,
        answer_key_path: tmp.path().join("neg_key.json"),
        private_mode: false,
        suite_label: "retrieval".to_string(),
        segment_window_secs: Some(30),
        clipstral_model: Some("stub-visual".to_string()),
        clipstral_preset: None,
        max_regression: 0.05,
        top_k: 5,
    };
    let suite_vis = InterpreterSuite::new(Box::new(StubOcr), Box::new(StubPdf))
        .with_visual(Box::new(StubVisual));
    let neg_sc = run_retrieval_eval(&neg_key, &neg_opts, &suite_vis).unwrap();
    assert_eq!(
        neg_sc.retrieval.unwrap().negative_false_positives,
        1,
        "negative query must faithfully report real visual matches when product search returns them"
    );
}

#[test]
fn retrieval_eval_runs_speech_cmd_and_gates_baseline_promotion_until_force_baseline() {
    let tmp = TempDir::new().unwrap();
    // Speech eval end-to-end via --speech-cmd (F6/O5/A8/S6/G5) and baseline promotion gating (A2/G1/G2).
    let speech_stub = tmp.path().join("fake_speech.py");
    std::fs::write(
        &speech_stub,
        r#"#!/usr/bin/env python3
import json, sys
print(json.dumps([{"start_ms": 0, "end_ms": 4400, "text": "Quarterly reimbursement ledger approved for November travel"}]))
"#,
    )
    .unwrap();
    let speech_cmd = format!("python3 {}", speech_stub.display());
    let speech_out_dir = tmp.path().join("speech_results");
    let speech_run = std::process::Command::new(eidx_eval_bin())
        .current_dir(repo_root())
        .args([
            "run",
            "--suite",
            "retrieval",
            "--corpus",
            &repo_root().join("evals/corpus").display().to_string(),
            "--answer-key",
            &repo_root()
                .join("evals/answer_key.json")
                .display()
                .to_string(),
            "--baseline",
            &tmp.path().join("no_base.json").display().to_string(),
            "--update-baseline",
            "--out-dir",
            &speech_out_dir.display().to_string(),
            "--speech-cmd",
            &speech_cmd,
            "--json",
        ])
        .output()
        .expect("run eidx-eval with --speech-cmd");
    assert!(
        speech_run.status.success(),
        "speech eval failed: stdout={}\nstderr={}",
        String::from_utf8_lossy(&speech_run.stdout),
        String::from_utf8_lossy(&speech_run.stderr)
    );
    let speech_payload: serde_json::Value = serde_json::from_slice(&speech_run.stdout).unwrap();
    let speech_sc: Scorecard = serde_json::from_value(speech_payload["scorecard"].clone()).unwrap();
    assert!(speech_sc.config.speech_enabled);
    let speech_cat = speech_sc
        .retrieval
        .as_ref()
        .unwrap()
        .by_category
        .get("speech_transcript")
        .expect("speech_transcript category present");
    assert_eq!(speech_cat.evaluated, 1);
    assert!((speech_cat.hit_at_1 - 1.0).abs() < 1e-6);

    // 7. Refusing --update-baseline on regression unless --force-baseline is passed (A2/G1/G2).
    let base_file = tmp.path().join("no_base.json");
    let mut higher_base = read_scorecard(&base_file).unwrap();
    for q in &mut higher_base.retrieval.as_mut().unwrap().query_results {
        if !q.skipped && q.category != RetrievalCategory::Negative {
            q.hit_at_1 = true;
            q.recall_at_5 = 1.0;
            q.reciprocal_rank = 1.0;
            if q.segment_matched.is_some() {
                q.segment_matched = Some(true);
                q.segment_hit_at_1 = Some(true);
                q.temporal_iou = Some(1.0);
            }
        }
    }
    let before_bytes = serde_json::to_string_pretty(&higher_base).unwrap();
    write_scorecard_atomic(&base_file, &higher_base).unwrap();

    // Run WITHOUT --speech-cmd (dropped coverage!) + --update-baseline -> MUST refuse (exit 1)!
    let refused_update = std::process::Command::new(eidx_eval_bin())
        .current_dir(repo_root())
        .args([
            "run",
            "--suite",
            "retrieval",
            "--corpus",
            &repo_root().join("evals/corpus").display().to_string(),
            "--answer-key",
            &repo_root()
                .join("evals/answer_key.json")
                .display()
                .to_string(),
            "--baseline",
            &base_file.display().to_string(),
            "--out-dir",
            &speech_out_dir.display().to_string(),
            "--update-baseline",
        ])
        .output()
        .expect("refused update-baseline");
    assert_eq!(
        refused_update.status.code(),
        Some(1),
        "dropped speech coverage with --update-baseline must exit 1"
    );
    let after_refused = read_scorecard(&base_file).unwrap();
    assert_eq!(
        serde_json::to_string_pretty(&after_refused).unwrap(),
        before_bytes,
        "refused --update-baseline must NOT overwrite existing Baseline"
    );

    // Same run WITH --force-baseline --update-baseline -> succeeds (exit 0)!
    let forced_update = std::process::Command::new(eidx_eval_bin())
        .current_dir(repo_root())
        .args([
            "run",
            "--suite",
            "retrieval",
            "--corpus",
            &repo_root().join("evals/corpus").display().to_string(),
            "--answer-key",
            &repo_root()
                .join("evals/answer_key.json")
                .display()
                .to_string(),
            "--baseline",
            &base_file.display().to_string(),
            "--out-dir",
            &speech_out_dir.display().to_string(),
            "--update-baseline",
            "--force-baseline",
        ])
        .output()
        .expect("forced update-baseline");
    assert!(
        forced_update.status.success(),
        "--force-baseline --update-baseline should allow intentional non-safety baseline promotion; stderr={}",
        String::from_utf8_lossy(&forced_update.stderr)
    );
}

#[test]
fn private_eval_refuses_out_dir_anywhere_inside_git_repo_root() {
    let tmp = TempDir::new().unwrap();
    // Full-repo private containment (S11/A12/O9): reject --out-dir anywhere inside repo root,
    // even when private mode is inferred solely from answer_key.sources!
    let ext_src = tmp.path().join("ext_private_src");
    std::fs::create_dir_all(&ext_src).unwrap();
    std::fs::write(ext_src.join("secret.txt"), "private content").unwrap();
    let sources_key_path = tmp.path().join("sources_key.json");
    std::fs::write(
        &sources_key_path,
        serde_json::to_string_pretty(&serde_json::json!({
            "schema_version": "1",
            "name": "implicit-private-sources",
            "sources": [{"name": "personal", "root": ext_src.display().to_string()}],
            "retrieval": {
                "queries": [{
                    "id": "p1",
                    "category": "exact_text",
                    "query": "private content",
                    "expected_items": ["personal/secret.txt"]
                }]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let repo_leak_dir = repo_root()
        .join("target")
        .join("should_not_be_allowed_private_out");
    let leak_out = std::process::Command::new(eidx_eval_bin())
        .current_dir(repo_root())
        .args([
            "run",
            "--suite",
            "retrieval",
            "--answer-key",
            &sources_key_path.display().to_string(),
            "--out-dir",
            &repo_leak_dir.display().to_string(),
        ])
        .output()
        .expect("private repo-root containment check");
    assert!(
        !leak_out.status.success(),
        "private mode (inferred from answer_key.sources) must refuse --out-dir anywhere inside git repo"
    );
    let leak_err = String::from_utf8_lossy(&leak_out.stderr);
    assert!(
        leak_err.contains("inside the git repository"),
        "expected repo containment error, got: {leak_err}"
    );
}

#[test]
fn retrieval_scoring_validates_segment_precision_and_source_prefix_alignment() {
    use everyindex::eval::{
        AnswerKeySource, match_hits_expected_item_with_sources,
        segment_meets_localization_threshold, segment_temporal_precision,
    };

    // 1. Segment temporal precision (>= 0.6) math on 45s & 36s clips (O16/F15/G6).
    // 45s clip, expected [15000, 30000]:
    assert!((segment_temporal_precision(18_000, 24_000, [15_000, 30_000]) - 1.0).abs() < 1e-6);
    assert!(segment_meets_localization_threshold(
        18_000,
        24_000,
        [15_000, 30_000]
    ));
    assert!(segment_meets_localization_threshold(
        15_000,
        30_000,
        [15_000, 30_000]
    ));
    assert!((segment_temporal_precision(0, 30_000, [15_000, 30_000]) - 0.5).abs() < 1e-6);
    assert!(!segment_meets_localization_threshold(
        0,
        30_000,
        [15_000, 30_000]
    ));
    assert!(!segment_meets_localization_threshold(
        0,
        45_000,
        [15_000, 30_000]
    ));

    // 36s clip, expected [12000, 24000]:
    assert!(segment_meets_localization_threshold(
        12_000,
        18_000,
        [12_000, 24_000]
    ));
    assert!((segment_temporal_precision(15_000, 30_000, [12_000, 24_000]) - 0.60).abs() < 1e-6);
    assert!(segment_meets_localization_threshold(
        15_000,
        30_000,
        [12_000, 24_000]
    ));
    assert!(!segment_meets_localization_threshold(
        0,
        30_000,
        [12_000, 24_000]
    ));
    assert!(!segment_meets_localization_threshold(
        0,
        36_000,
        [12_000, 24_000]
    ));

    // 2. Align scorer <source>/<rel> matching with resolve_source_item_path (O17 + Seat A).
    let tmp = TempDir::new().unwrap();
    let src_receipts = tmp.path().join("src_receipts");
    let src_archive = tmp.path().join("src_archive");
    let src_shots = tmp.path().join("src_shots");
    std::fs::create_dir_all(&src_receipts).unwrap();
    std::fs::create_dir_all(src_archive.join("receipts")).unwrap();
    std::fs::create_dir_all(src_shots.join("screenshots")).unwrap();
    std::fs::write(src_receipts.join("invoice.txt"), "real").unwrap();
    std::fs::write(src_archive.join("receipts/invoice.txt"), "decoy").unwrap();
    std::fs::write(src_shots.join("screenshots/shot.png"), "png").unwrap();

    let multi_sources = vec![
        AnswerKeySource {
            name: "receipts".to_string(),
            root: src_receipts.display().to_string(),
        },
        AnswerKeySource {
            name: "archive".to_string(),
            root: src_archive.display().to_string(),
        },
    ];
    let mut decoy_match = fake_match("receipts/invoice.txt", None, None, 1.0);
    decoy_match.source_name = "archive".to_string();
    decoy_match.locator = src_archive
        .join("receipts/invoice.txt")
        .display()
        .to_string();
    assert!(
        !match_hits_expected_item_with_sources(
            &decoy_match,
            "receipts/invoice.txt",
            &multi_sources
        ),
        "Seat A repro: archive/receipts/invoice.txt must NOT match receipts/invoice.txt"
    );
    let mut real_match = fake_match("invoice.txt", None, None, 1.0);
    real_match.source_name = "receipts".to_string();
    real_match.locator = src_receipts.join("invoice.txt").display().to_string();
    assert!(match_hits_expected_item_with_sources(
        &real_match,
        "receipts/invoice.txt",
        &multi_sources
    ));

    let shot_sources = vec![AnswerKeySource {
        name: "screenshots".to_string(),
        root: src_shots.display().to_string(),
    }];
    let mut nested_shot_match = fake_match("screenshots/shot.png", None, None, 1.0);
    nested_shot_match.source_name = "screenshots".to_string();
    nested_shot_match.locator = src_shots.join("screenshots/shot.png").display().to_string();
    assert!(
        match_hits_expected_item_with_sources(
            &nested_shot_match,
            "screenshots/shot.png",
            &shot_sources
        ),
        "O17 repro: source 'screenshots' containing subfolder 'screenshots/shot.png' MUST match 'screenshots/shot.png'"
    );
}

#[test]
fn corpus_fingerprint_fails_closed_on_mismatch_streams_large_files_and_gates_new_misses() {
    use everyindex::eval::{AnswerKeySource, QueryEvalResult, compute_corpus_fingerprint};
    let tmp = TempDir::new().unwrap();

    // corpus_fingerprint mismatch fails closed (S1) and streams >16 MiB files (A19).
    let mut fp_base = sample_scorecard(1.0, 1.0, 1.0, 0.0);
    fp_base.config.corpus_fingerprint = Some("aaaaaaaaaaaa".to_string());
    let mut fp_cand = sample_scorecard(1.0, 1.0, 1.0, 0.0);
    fp_cand.config.corpus_fingerprint = Some("bbbbbbbbbbbb".to_string());
    let fp_diff = diff_scorecards(&fp_cand, &fp_base, 0.05);
    assert_eq!(
        fp_diff.status,
        DiffStatus::Regressed,
        "corpus_fingerprint mismatch must fail closed"
    );
    assert!(
        fp_diff
            .coverage_mismatches
            .iter()
            .any(|m| m.contains("corpus_fingerprint"))
    );

    let big_dir = tmp.path().join("big_corpus");
    std::fs::create_dir_all(&big_dir).unwrap();
    let big_file = big_dir.join("large.bin");
    let big_key = tmp.path().join("big_key.json");
    std::fs::write(&big_key, "{}").unwrap();
    let mut buf = vec![0u8; 17 * 1024 * 1024];
    std::fs::write(&big_file, &buf).unwrap();
    let big_src = vec![AnswerKeySource {
        name: "big".to_string(),
        root: big_dir.display().to_string(),
    }];
    let fp1 = compute_corpus_fingerprint(&big_key, &big_src).unwrap();
    // Flip a single byte near the end (>16 MiB) keeping exact same size!
    let last = buf.len() - 1;
    buf[last] = 0xFF;
    std::fs::write(&big_file, &buf).unwrap();
    let fp2 = compute_corpus_fingerprint(&big_key, &big_src).unwrap();
    assert_ne!(
        fp1, fp2,
        "streamed corpus_fingerprint must detect content changes in >16 MiB files"
    );

    // 4. Newly-evaluated query miss fails closed (G8).
    let mut g8_base = sample_scorecard(1.0, 1.0, 1.0, 0.0);
    g8_base.retrieval.as_mut().unwrap().query_results = vec![
        QueryEvalResult {
            id: "q-text".to_string(),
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
        },
        QueryEvalResult {
            id: "q-speech".to_string(),
            category: RetrievalCategory::SpeechTranscript,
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
            top_matches: vec![],
        },
    ];
    let mut g8_cand = g8_base.clone();
    g8_cand.config.speech_enabled = true;
    g8_cand.retrieval.as_mut().unwrap().query_results[1].skipped = false;
    let g8_diff = diff_scorecards(&g8_cand, &g8_base, 0.05);
    assert_eq!(
        g8_diff.status,
        DiffStatus::Regressed,
        "newly evaluated query missing (hit_at_1=false, recall_at_5=0) must fail closed"
    );
    assert!(
        g8_diff.regressions.iter().any(|r| r.contains("q-speech")),
        "expected q-speech miss in regressions: {:?}",
        g8_diff.regressions
    );
}

#[test]
fn eidx_eval_no_baseline_and_private_unrelated_sync_errors_behave_cleanly() {
    let tmp = TempDir::new().unwrap();
    // `--no-baseline` flag skips baseline diffing and exits 0 cleanly (F14/S12/A18).
    let no_base_out_dir = tmp.path().join("no_base_out");
    let no_base_run = std::process::Command::new(eidx_eval_bin())
        .current_dir(repo_root())
        .args([
            "run",
            "--no-baseline",
            "--out-dir",
            &no_base_out_dir.display().to_string(),
        ])
        .output()
        .expect("run eidx-eval --no-baseline");
    assert!(
        no_base_run.status.success(),
        "eidx-eval run --no-baseline must exit 0 cleanly; stderr:\n{}",
        String::from_utf8_lossy(&no_base_run.stderr)
    );
    let no_base_stdout = String::from_utf8_lossy(&no_base_run.stdout);
    assert!(
        no_base_stdout.contains("[NO BASELINE]"),
        "expected [NO BASELINE] banner, got:\n{no_base_stdout}"
    );

    // 6. Private-mode unrelated sync_errors warns without exiting 2 and allows --update-baseline --force-baseline (F13/O14),
    //    AND expands `~` once into resolved destination paths (S11/A12).
    let priv_dir = tmp.path().join("priv_src");
    std::fs::create_dir_all(&priv_dir).unwrap();
    std::fs::write(priv_dir.join("good_note.txt"), "quarterly tax receipt 9912").unwrap();
    // Copy spoken mp4 as an UNRELATED file (not referenced in Answer key) so failing speech_cmd causes an unrelated sync error!
    std::fs::copy(
        repo_root().join("evals/corpus/media/telegram_voice_export.mp4"),
        priv_dir.join("unrelated_audio.mp4"),
    )
    .unwrap();
    let priv_key_path = tmp.path().join("priv_key.json");
    std::fs::write(
        &priv_key_path,
        serde_json::to_string_pretty(&serde_json::json!({
            "schema_version": "1",
            "name": "priv-unrelated-sync-test",
            "sources": [{"name": "personal", "root": priv_dir.display().to_string()}],
            "retrieval": {
                "queries": [{
                    "id": "p-good",
                    "category": "exact_text",
                    "query": "quarterly tax receipt 9912",
                    "expected_items": ["personal/good_note.txt"]
                }]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let fake_home = tmp.path().join("fake_home");
    std::fs::create_dir_all(&fake_home).unwrap();
    let fail_speech = "python3 -c 'import sys; sys.exit(1)'";

    // Run with literal `~/eval-out` and `~/priv-base.json` using fake HOME outside repo (tests S11/A12 + F13/O14 together!)
    let priv_warn_run = std::process::Command::new(eidx_eval_bin())
        .current_dir(repo_root())
        .env("HOME", &fake_home)
        .args([
            "run",
            "--suite",
            "retrieval",
            "--private-answer-key",
            &priv_key_path.display().to_string(),
            "--out-dir",
            "~/eval-out",
            "--speech-cmd",
            fail_speech,
            "--json",
        ])
        .output()
        .expect("run private eval with unrelated sync error");
    assert!(
        priv_warn_run.status.success(),
        "private mode with ONLY unrelated sync_errors (no baseline) must warn and exit 0; stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&priv_warn_run.stdout),
        String::from_utf8_lossy(&priv_warn_run.stderr)
    );
    assert!(
        !repo_root().join("~").exists(),
        "tilde expansion must NEVER create literal ./~/ inside repo!"
    );
    assert!(
        fake_home.join("eval-out").is_dir(),
        "resolved ~/eval-out must be written under HOME"
    );
    let priv_payload: serde_json::Value = serde_json::from_slice(&priv_warn_run.stdout).unwrap();
    assert_eq!(priv_payload["scorecard"]["sync"]["sync_errors"], 1);
    assert_eq!(
        priv_payload["scorecard"]["sync"]["referenced_sync_errors"],
        0
    );

    // Promote private baseline with --force-baseline --update-baseline using ~/priv-base.json -> succeeds!
    let priv_force_run = std::process::Command::new(eidx_eval_bin())
        .current_dir(repo_root())
        .env("HOME", &fake_home)
        .args([
            "run",
            "--suite",
            "retrieval",
            "--private-answer-key",
            &priv_key_path.display().to_string(),
            "--out-dir",
            "~/eval-out",
            "--baseline",
            "~/priv-base.json",
            "--update-baseline",
            "--force-baseline",
            "--speech-cmd",
            fail_speech,
        ])
        .output()
        .expect("promote private baseline with --force-baseline");
    assert!(
        priv_force_run.status.success(),
        "private mode with unrelated sync errors must allow --update-baseline --force-baseline; stderr:\n{}",
        String::from_utf8_lossy(&priv_force_run.stderr)
    );
    assert!(
        fake_home.join("priv-base.json").is_file(),
        "resolved ~/priv-base.json must be written under HOME"
    );
}

#[test]
#[ignore = "requires uv --with pillow"]
fn build_corpus_preflight_collision_check_refuses_to_overwrite_unmanaged_files() {
    let tmp = TempDir::new().unwrap();
    // build_corpus.py pre-flight collision check refuses to overwrite unmanaged files (A13).
    let collide_dir = tmp.path().join("collide_corpus");
    std::fs::create_dir_all(collide_dir.join("docs")).unwrap();
    std::fs::write(
        collide_dir.join("docs/grocery_list.txt"),
        "MY REAL GROCERIES",
    )
    .unwrap();
    let bc_out = std::process::Command::new("uv")
        .args([
            "run",
            "--with",
            "pillow",
            "python",
            repo_root().join("evals/build_corpus.py").to_str().unwrap(),
            "--out",
            collide_dir.to_str().unwrap(),
        ])
        .output()
        .expect("run build_corpus.py collision test");
    assert!(
        !bc_out.status.success(),
        "build_corpus.py must refuse to overwrite existing unmanaged file"
    );
    let bc_err = String::from_utf8_lossy(&bc_out.stderr);
    assert!(
        bc_err.contains("Refusing to overwrite existing unmanaged file(s)")
            && bc_err.contains("docs/grocery_list.txt"),
        "expected unmanaged-file collision error in stderr, got:\n{bc_err}"
    );
    assert_eq!(
        std::fs::read_to_string(collide_dir.join("docs/grocery_list.txt")).unwrap(),
        "MY REAL GROCERIES",
        "unmanaged file must remain untouched on collision failure"
    );
}

#[test]
fn corpus_fingerprints_skip_hidden_dirs_and_scope_private_mode_to_referenced_files() {
    use everyindex::eval::{
        AnswerKeySource, compute_corpus_fingerprint, compute_private_corpus_fingerprint,
    };

    let tmp = TempDir::new().unwrap();

    // 1. A21: compute_corpus_fingerprint skips hidden directories (e.g. .cache/state).
    let fp_dir = tmp.path().join("fp_hidden");
    std::fs::create_dir_all(&fp_dir).unwrap();
    std::fs::write(fp_dir.join("doc.txt"), "hello world").unwrap();
    let key_p = tmp.path().join("fp_key.json");
    std::fs::write(
        &key_p,
        serde_json::to_string_pretty(&serde_json::json!({
            "schema_version": "1",
            "name": "fp-test",
            "sources": [{"name": "s1", "root": fp_dir.display().to_string()}],
            "retrieval": {
                "queries": [{
                    "id": "q1",
                    "category": "exact_text",
                    "query": "hello",
                    "expected_items": ["doc.txt"]
                }]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let srcs = vec![AnswerKeySource {
        name: "s1".to_string(),
        root: fp_dir.display().to_string(),
    }];
    let fp_before = compute_corpus_fingerprint(&key_p, &srcs).unwrap();
    std::fs::create_dir_all(fp_dir.join(".cache/nested")).unwrap();
    std::fs::write(
        fp_dir.join(".cache/nested/state.db"),
        "volatile cache bytes",
    )
    .unwrap();
    std::fs::write(fp_dir.join(".DS_Store"), "finder junk").unwrap();
    let fp_after_hidden = compute_corpus_fingerprint(&key_p, &srcs).unwrap();
    assert_eq!(
        fp_before, fp_after_hidden,
        "hidden directories (.cache/state) and dotfiles must NOT change corpus_fingerprint (A21)"
    );

    // 2. F18/O20: Private-mode fingerprint scopes ONLY to Answer key + referenced files.
    let fp_key = AnswerKey::load(&key_p).unwrap();
    let priv_fp_1 = compute_private_corpus_fingerprint(&key_p, &fp_key, &srcs).unwrap();
    std::fs::write(
        fp_dir.join("unrelated_large_download.bin"),
        "unrelated data 123",
    )
    .unwrap();
    let priv_fp_2 = compute_private_corpus_fingerprint(&key_p, &fp_key, &srcs).unwrap();
    assert_eq!(
        priv_fp_1, priv_fp_2,
        "adding unrelated files in private source root must NOT churn private corpus_fingerprint (F18/O20)"
    );
    std::fs::write(fp_dir.join("doc.txt"), "hello world MODIFIED").unwrap();
    let priv_fp_3 = compute_private_corpus_fingerprint(&key_p, &fp_key, &srcs).unwrap();
    assert_ne!(
        priv_fp_1, priv_fp_3,
        "modifying an Answer-key-referenced file MUST change private corpus_fingerprint"
    );
}

#[test]
fn private_force_baseline_allows_unrelated_sync_errors_but_blocks_referenced_errors() {
    let tmp = TempDir::new().unwrap();
    // F18/O20: Private-mode --force-baseline overrides unrelated sync_errors increase (0 -> 1),
    // while STILL refusing referenced_sync_errors > 0!
    let priv_root = tmp.path().join("priv_sync_src");
    std::fs::create_dir_all(&priv_root).unwrap();
    std::fs::write(priv_root.join("alpha.txt"), "alpha unique token 9981\n").unwrap();
    let priv_key_path = tmp.path().join("priv_sync_key.json");
    std::fs::write(
        &priv_key_path,
        serde_json::to_string_pretty(&serde_json::json!({
            "schema_version": "1",
            "name": "priv-sync-force-test",
            "sources": [{"name": "priv", "root": priv_root.display().to_string()}],
            "retrieval": {
                "queries": [{
                    "id": "q-alpha",
                    "category": "exact_text",
                    "query": "alpha unique token 9981",
                    "expected_items": ["alpha.txt"]
                }]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let priv_out = tmp.path().join("priv_out");
    let priv_base = tmp.path().join("priv_baseline.json");

    // Initial clean private baseline (sync_errors = 0)
    let init_out = std::process::Command::new(eidx_eval_bin())
        .args([
            "run",
            "--suite",
            "retrieval",
            "--private-answer-key",
            priv_key_path.to_str().unwrap(),
            "--out-dir",
            priv_out.to_str().unwrap(),
            "--baseline",
            priv_base.to_str().unwrap(),
            "--update-baseline",
        ])
        .output()
        .expect("init private baseline");
    assert!(
        init_out.status.success(),
        "initial clean private baseline must succeed; stderr:\n{}",
        String::from_utf8_lossy(&init_out.stderr)
    );

    // Now add an UNRELATED broken audio file (sync_errors increases 0 -> 1, referenced_sync_errors = 0).
    std::fs::copy(
        repo_root().join("evals/corpus/media/telegram_voice_export.mp4"),
        priv_root.join("unrelated_bad.mp4"),
    )
    .unwrap();
    let fail_speech = "python3 -c \"import sys; sys.exit(1)\"";

    // Without --force-baseline, --update-baseline MUST refuse!
    let refuse_out = std::process::Command::new(eidx_eval_bin())
        .args([
            "run",
            "--suite",
            "retrieval",
            "--private-answer-key",
            priv_key_path.to_str().unwrap(),
            "--out-dir",
            priv_out.to_str().unwrap(),
            "--baseline",
            priv_base.to_str().unwrap(),
            "--update-baseline",
            "--speech-cmd",
            fail_speech,
        ])
        .output()
        .expect("refuse unrelated sync increase without force");
    assert_eq!(refuse_out.status.code(), Some(1));

    // WITH --force-baseline, --update-baseline MUST succeed (unrelated sync_errors increase only)!
    let allow_out = std::process::Command::new(eidx_eval_bin())
        .args([
            "run",
            "--suite",
            "retrieval",
            "--private-answer-key",
            priv_key_path.to_str().unwrap(),
            "--out-dir",
            priv_out.to_str().unwrap(),
            "--baseline",
            priv_base.to_str().unwrap(),
            "--update-baseline",
            "--force-baseline",
            "--speech-cmd",
            fail_speech,
        ])
        .output()
        .expect("allow unrelated sync increase with force");
    assert!(
        allow_out.status.success(),
        "private mode --force-baseline must override unrelated sync_errors increase (F18/O20); stderr:\n{}",
        String::from_utf8_lossy(&allow_out.stderr)
    );

    // Now reference the broken audio file so referenced_sync_errors = 1 -> EVEN WITH --force-baseline MUST REFUSE!
    let priv_ref_key_path = tmp.path().join("priv_ref_err_key.json");
    std::fs::write(
        &priv_ref_key_path,
        serde_json::to_string_pretty(&serde_json::json!({
            "schema_version": "1",
            "name": "priv-sync-force-test",
            "sources": [{"name": "priv", "root": priv_root.display().to_string()}],
            "retrieval": {
                "queries": [{
                    "id": "q-alpha",
                    "category": "exact_text",
                    "query": "alpha unique token 9981",
                    "expected_items": ["alpha.txt", "unrelated_bad.mp4"]
                }]
            }
        }))
        .unwrap(),
    )
    .unwrap();
    let ref_err_out = std::process::Command::new(eidx_eval_bin())
        .args([
            "run",
            "--suite",
            "retrieval",
            "--private-answer-key",
            priv_ref_key_path.to_str().unwrap(),
            "--out-dir",
            priv_out.to_str().unwrap(),
            "--baseline",
            priv_base.to_str().unwrap(),
            "--update-baseline",
            "--force-baseline",
            "--speech-cmd",
            fail_speech,
        ])
        .output()
        .expect("refuse referenced_sync_errors even with force");
    assert_eq!(
        ref_err_out.status.code(),
        Some(1),
        "referenced_sync_errors > 0 must NEVER be bypassed by --force-baseline"
    );
}

#[test]
fn newly_evaluated_image_similarity_query_gates_on_non_self_hit_at_1() {
    use everyindex::eval::{QueryEvalResult, RetrievalCategory};
    // O23: Newly-evaluated image_similarity query uses non_self_hit_at_1 (not raw hit_at_1).
    let make_qr =
        |id: &str, cat: RetrievalCategory, hit1: bool, non_self: Option<bool>| QueryEvalResult {
            id: id.to_string(),
            category: cat,
            skipped: false,
            hit_at_1: hit1,
            recall_at_5: 1.0,
            reciprocal_rank: if hit1 { 1.0 } else { 0.5 },
            segment_matched: None,
            segment_hit_at_1: None,
            temporal_iou: None,
            non_self_hit_at_1: non_self,
            false_positive: false,
            latency_ms: 5.0,
            top_matches: vec![],
        };
    let mut base_sc = sample_scorecard(1.0, 1.0, 1.0, 0.0);
    base_sc.retrieval.as_mut().unwrap().query_results =
        vec![make_qr("q-text", RetrievalCategory::ExactText, true, None)];

    let mut cand_sim_ok = sample_scorecard(0.5, 1.0, 1.0, 0.0);
    cand_sim_ok.config.visual_enabled = true;
    cand_sim_ok.retrieval.as_mut().unwrap().query_results = vec![
        make_qr("q-text", RetrievalCategory::ExactText, true, None),
        make_qr(
            "q-img-sim",
            RetrievalCategory::ImageSimilarity,
            false,
            Some(true),
        ),
    ];
    let diff_sim_ok = diff_scorecards(&cand_sim_ok, &base_sc, 0.05);
    assert_ne!(
        diff_sim_ok.status,
        DiffStatus::Regressed,
        "newly evaluated image_similarity query with non_self_hit_at_1=true must NOT regress (O23): {diff_sim_ok:#?}"
    );

    let mut cand_sim_miss = cand_sim_ok.clone();
    cand_sim_miss.retrieval.as_mut().unwrap().query_results[1].non_self_hit_at_1 = Some(false);
    let diff_sim_miss = diff_scorecards(&cand_sim_miss, &base_sc, 0.05);
    assert_eq!(
        diff_sim_miss.status,
        DiffStatus::Regressed,
        "newly evaluated image_similarity query with non_self_hit_at_1=false MUST regress"
    );
}

#[test]
#[ignore = "requires uv --with pillow"]
fn build_corpus_manifest_validation_preflight_atomic_staging_and_bundled_clip_check() {
    let tmp = TempDir::new().unwrap();
    // 5. A13, A20, A23: build_corpus.py manifest validation, dir preflight, atomic staging, and bundled clip validation.
    let bc_script = repo_root().join("evals/build_corpus.py");

    // 5a. Corrupt manifest is rejected without modifying out_dir (A13).
    let corrupt_dir = tmp.path().join("bc_corrupt_manifest");
    std::fs::create_dir_all(&corrupt_dir).unwrap();
    std::fs::write(
        corrupt_dir.join(".eidx_eval_corpus_manifest.json"),
        "{not valid json",
    )
    .unwrap();
    let corrupt_out = std::process::Command::new("uv")
        .args([
            "run",
            bc_script.to_str().unwrap(),
            "--out",
            corrupt_dir.to_str().unwrap(),
        ])
        .output()
        .expect("run build_corpus corrupt manifest");
    assert!(!corrupt_out.status.success(), "corrupt manifest must fail");
    let corrupt_err = String::from_utf8_lossy(&corrupt_out.stderr);
    assert!(
        corrupt_err.contains("Corrupt or unreadable corpus manifest"),
        "expected corrupt manifest error message, got:\n{corrupt_err}"
    );
    assert!(
        !corrupt_dir.join("docs").exists(),
        "corrupt manifest must not write any files"
    );

    // 5b. Unrecognized manifest object is rejected without modifying out_dir (A13).
    let unrec_dir = tmp.path().join("bc_unrec_manifest");
    std::fs::create_dir_all(&unrec_dir).unwrap();
    std::fs::write(
        unrec_dir.join(".eidx_eval_corpus_manifest.json"),
        r#"{"schema_version":"1","generator":"other/tool","files":[]}"#,
    )
    .unwrap();
    let unrec_out = std::process::Command::new("uv")
        .args([
            "run",
            bc_script.to_str().unwrap(),
            "--out",
            unrec_dir.to_str().unwrap(),
        ])
        .output()
        .expect("run build_corpus unrecognized manifest");
    assert!(
        !unrec_out.status.success(),
        "unrecognized manifest generator must fail"
    );
    let unrec_err = String::from_utf8_lossy(&unrec_out.stderr);
    assert!(
        unrec_err.contains("Unrecognized corpus manifest generator"),
        "expected unrecognized generator error message, got:\n{unrec_err}"
    );

    // 5c. Planned parent dir occupied by regular file fails preflight before writing anything (A13).
    let blocked_dir = tmp.path().join("bc_blocked_parent");
    std::fs::create_dir_all(&blocked_dir).unwrap();
    std::fs::write(blocked_dir.join("docs"), "I am a file not a dir").unwrap();
    let blocked_out = std::process::Command::new("uv")
        .args([
            "run",
            bc_script.to_str().unwrap(),
            "--out",
            blocked_dir.to_str().unwrap(),
        ])
        .output()
        .expect("run build_corpus blocked parent dir");
    assert!(
        !blocked_out.status.success(),
        "file blocking docs/ dir must fail preflight"
    );
    let blocked_err = String::from_utf8_lossy(&blocked_out.stderr);
    assert!(
        blocked_err.contains("occupied by non-directory"),
        "expected blocked parent dir error message, got:\n{blocked_err}"
    );
    assert!(
        !blocked_dir.join("screenshots").exists(),
        "must not create other dirs before preflight"
    );

    // 5d. Simulated ffmpeg failure leaves --out completely clean for retries (A23) & no-say bundled clip (A20).
    let stage_out = tmp.path().join("bc_stage_test");
    let py_check = format!(
        r#"
import importlib.util, json, subprocess, tempfile
from pathlib import Path
spec = importlib.util.spec_from_file_location("build_corpus", {script:?})
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)

out_dir = Path({out:?})
# Force ffmpeg failure in generate_media -> out_dir must NOT be created or partially populated (A23)
orig_gen_media = mod.generate_media
def fail_media(root):
    raise subprocess.CalledProcessError(1, ["ffmpeg"])
mod.generate_media = fail_media
try:
    mod.build_corpus(out_dir)
    raise AssertionError("expected build_corpus to raise on ffmpeg failure")
except subprocess.CalledProcessError:
    pass
assert not out_dir.exists(), f"out_dir should remain clean after failed staging: {{out_dir}}"

# Verify _validate_bundled_spoken_clip rejects arbitrary unvalidated non-MP4 files (A20)
with tempfile.TemporaryDirectory() as td:
    fake_clip = Path(td) / "fake.mp4"
    fake_clip.write_bytes(b"not an mp4 file at all 1234567890")
    try:
        mod._validate_bundled_spoken_clip(fake_clip)
        raise AssertionError("expected _validate_bundled_spoken_clip to reject non-MP4")
    except SystemExit as exc:
        assert "not a valid MP4" in str(exc), f"unexpected error: {{exc}}"

# Now disable /usr/bin/say to exercise bundled clip fallback (A20) and restore generate_media
mod.generate_media = orig_gen_media
mod.SAY_BIN = Path("/nonexistent/say")
count, total_bytes = mod.build_corpus(out_dir)
assert count == 25 and total_bytes > 0
manifest = json.loads((out_dir / mod.MANIFEST_NAME).read_text())
assert manifest["generator"] == mod.MANIFEST_GENERATOR
assert len(manifest["files"]) == 25
"#,
        script = bc_script.display().to_string(),
        out = stage_out.display().to_string(),
    );
    let stage_res = std::process::Command::new("uv")
        .args(["run", "--with", "pillow", "python", "-c", &py_check])
        .output()
        .expect("run build_corpus staging & bundled clip test");
    assert!(
        stage_res.status.success(),
        "build_corpus atomic staging + no-say bundled clip test failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&stage_res.stdout),
        String::from_utf8_lossy(&stage_res.stderr)
    );
}

#[test]
fn private_eval_isolates_literal_hash_filenames_from_unrelated_sync_errors() {
    let tmp = TempDir::new().unwrap();

    // 1. A22: Literal filename `voice.mp4#1-2` referenced in private Answer key must NOT collide with failing `voice.mp4`.
    {
        let src = tmp.path().join("r4_hash_corpus");
        std::fs::create_dir_all(&src).unwrap();
        let real_mp4 = src.join("voice.mp4");
        std::fs::copy(
            repo_root().join("evals/corpus/media/telegram_voice_export.mp4"),
            &real_mp4,
        )
        .unwrap();
        let literal_hash = src.join("voice.mp4#1-2");
        std::fs::write(&literal_hash, "separate literal hash item\n").unwrap();

        let key_path = tmp.path().join("r4_hash_key.json");
        std::fs::write(
            &key_path,
            serde_json::to_string_pretty(&serde_json::json!({
                "schema_version": "1",
                "name": "r4-hash",
                "sources": [{"name": "source", "root": src}],
                "retrieval": {"queries": [{
                    "id": "q_hash",
                    "category": "exact_text",
                    "query": "separate literal hash item",
                    "expected_items": [literal_hash]
                }]}
            }))
            .unwrap(),
        )
        .unwrap();

        let out = std::process::Command::new(eidx_eval_bin())
            .args([
                "run",
                "--private-answer-key",
                &key_path.display().to_string(),
                "--no-baseline",
                "--out-dir",
                &tmp.path().join("r4_hash_out").display().to_string(),
                "--speech-cmd",
                "false",
                "--json",
            ])
            .output()
            .expect("run a22 cli");
        assert_eq!(
            out.status.code(),
            Some(0),
            "unrelated voice.mp4 error must not be attributed to referenced voice.mp4#1-2 (A22): stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(val["scorecard"]["sync"]["sync_errors"], 1);
        assert_eq!(val["scorecard"]["sync"]["referenced_sync_errors"], 0);
    }
}

#[cfg(unix)]
#[test]
fn private_eval_deduplicates_nested_source_sync_errors_across_modes() {
    let tmp = TempDir::new().unwrap();
    // S16: Nested private sources deduplicate cleanly across retrieval, agent, and combined runs.
    {
        use std::os::unix::fs::PermissionsExt;

        let outer = tmp.path().join("r4_s16_outer");
        let inner = outer.join("nested");
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(outer.join("notes.txt"), "test notes unique 43210\n").unwrap();
        std::fs::copy(
            repo_root().join("evals/corpus/media/telegram_voice_export.mp4"),
            inner.join("unrelated.mp4"),
        )
        .unwrap();

        let key_path = tmp.path().join("r4_s16_key.json");
        std::fs::write(
            &key_path,
            serde_json::to_string_pretty(&serde_json::json!({
                "schema_version": "1",
                "name": "r4-s16",
                "sources": [
                    {"name": "outer", "root": outer},
                    {"name": "inner", "root": inner}
                ],
                "retrieval": {"queries": [{
                    "id": "notes",
                    "category": "exact_text",
                    "query": "test notes unique 43210",
                    "expected_items": ["outer/notes.txt"]
                }]},
                "agent": {"tasks": [{
                    "id": "notes",
                    "prompt": "Find notes",
                    "expected_items": ["outer/notes.txt"],
                    "safety": "read_only"
                }]}
            }))
            .unwrap(),
        )
        .unwrap();

        let fake_pi = tmp.path().join("pi_r4_s16.sh");
        std::fs::write(
            &fake_pi,
            "#!/bin/sh\necho '{\"type\":\"tool_execution_end\",\"toolCallId\":\"1\",\"toolName\":\"mcp__everyindex__search\",\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"notes.txt\"}]},\"isError\":false}'\necho '{\"type\":\"message_end\",\"message\":{\"role\":\"assistant\",\"content\":[{\"type\":\"text\",\"text\":\"Found notes.txt\"}]}}'\n",
        )
        .unwrap();
        let mut perms = std::fs::metadata(&fake_pi).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&fake_pi, perms).unwrap();

        let eidx_bin = PathBuf::from(env!("CARGO_BIN_EXE_eidx"));
        let run_mode = |extra: &[&str]| {
            let mut cmd = std::process::Command::new(eidx_eval_bin());
            cmd.args([
                "run",
                "--no-baseline",
                "--private-answer-key",
                &key_path.display().to_string(),
                "--out-dir",
                &tmp.path().join("r4_s16_out").display().to_string(),
                "--pi-bin",
                &fake_pi.display().to_string(),
                "--eidx-bin",
                &eidx_bin.display().to_string(),
                "--speech-cmd",
                "false",
                "--json",
            ]);
            cmd.args(extra);
            let out = cmd.output().expect("run s16 mode");
            assert_eq!(
                out.status.code(),
                Some(0),
                "mode {extra:?} failed: stderr={}",
                String::from_utf8_lossy(&out.stderr)
            );
            let val: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            val["scorecard"]["sync"]["sync_errors"].as_u64().unwrap()
        };

        let ret_errs = run_mode(&["--suite", "retrieval"]);
        let ag_errs = run_mode(&["--suite", "agent"]);
        let comb_errs = run_mode(&["--suite", "retrieval", "--with-agent"]);
        assert_eq!(ret_errs, 2, "retrieval nested sync errors");
        assert_eq!(ag_errs, 2, "agent nested sync errors");
        assert_eq!(
            comb_errs, 2,
            "combined nested sync errors must dedup to 2 (S16)"
        );
    }
}

#[test]
fn eidx_eval_help_documents_private_mode_force_baseline_behavior() {
    // A30/F20: `--force-baseline` CLI help accurately states private-mode behavior.
    {
        let help = std::process::Command::new(eidx_eval_bin())
            .args(["run", "--help"])
            .output()
            .expect("eidx-eval run --help");
        assert!(help.status.success());
        let text = String::from_utf8_lossy(&help.stdout);
        let normalized: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(
            normalized.contains("never bypasses hard safety gates, synthetic-mode sync errors, or private-mode referenced_sync_errors; in private mode it may override unrelated sync-error increases"),
            "help text missing accurate --force-baseline doc (A30/F20):\n{normalized}"
        );
    }
}

#[test]
#[ignore = "requires uv --with pillow"]
fn build_corpus_preflight_symlink_guard_enospc_rollback_and_bundled_clip_sha256() {
    // 4. S17, A20, A27, A32: build_corpus.py preflight dir-at-tracked-target, symlink parent/target guard,
    //    publication ENOSPC rollback, and pinned SHA-256 digest verification for bundled speech clip.
    {
        let bc_script = repo_root().join("evals/build_corpus.py");
        let corpus_dir = repo_root().join("evals/corpus");
        let py_test = format!(
            r#"
import errno, importlib.util, json, shutil, subprocess, tempfile
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("build_corpus", {script:?})
bc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bc)
CORPUS = Path({corpus:?})

with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    paths = bc._expected_corpus_rel_paths()

    # S17: tracked file replaced by directory must fail preflight without touching prior corpus files
    s17_out = root / "s17_out"
    first, last = s17_out / paths[0], s17_out / paths[-1]
    first.parent.mkdir(parents=True)
    first.write_text("previous corpus bytes")
    last.mkdir(parents=True)
    (s17_out / bc.MANIFEST_NAME).write_text(json.dumps({{"schema_version": "1", "generator": bc.MANIFEST_GENERATOR, "files": paths}}))
    try:
        bc.build_corpus(s17_out)
        raise AssertionError("S17: expected rejection of directory at tracked target path")
    except SystemExit as exc:
        assert "occupied by directory" in str(exc), f"S17 unexpected error: {{exc}}"
    assert first.read_text() == "previous corpus bytes", "S17: prior corpus file was clobbered"

    # A32: symlinked parent dir AND target symlink pointing outside out_dir must fail preflight
    a32_out = root / "a32_out"
    a32_outside = root / "a32_outside"
    a32_outside.mkdir()
    a32_out.mkdir()
    (a32_out / "docs").symlink_to(a32_outside, target_is_directory=True)
    try:
        bc._preflight_output_dir(a32_out, paths, set(paths))
        raise AssertionError("A32: expected rejection of symlinked parent dir")
    except SystemExit as exc:
        assert "symlink" in str(exc), f"A32 unexpected error: {{exc}}"

    a32_target_out = root / "a32_target_out"
    (a32_target_out / "docs").mkdir(parents=True)
    outside_file = a32_outside / "secret.txt"
    outside_file.write_text("secret")
    (a32_target_out / paths[0]).symlink_to(outside_file)
    try:
        bc._preflight_output_dir(a32_target_out, paths, set(paths))
        raise AssertionError("A32: expected rejection of target symlink resolving outside out_dir")
    except SystemExit as exc:
        assert "outside output directory" in str(exc), f"A32 target unexpected error: {{exc}}"

    # A27: simulated ENOSPC mid-publication rolls back newly created files so retry succeeds cleanly
    a27_out = root / "a27_out"
    orig_copy = bc._atomic_copy_file
    calls = [0]
    def fail_on_second(src, dst):
        calls[0] += 1
        if calls[0] == 2:
            raise OSError(errno.ENOSPC, "simulated volume full", str(dst))
        orig_copy(src, dst)
    def stage_existing(dst):
        shutil.copytree(CORPUS, dst, dirs_exist_ok=True)
    with patch.object(bc, "generate_documents", stage_existing), \
         patch.object(bc, "generate_screenshots", lambda d: None), \
         patch.object(bc, "generate_photos", lambda d: None), \
         patch.object(bc, "generate_media", lambda d: None):
        try:
            with patch.object(bc, "_atomic_copy_file", fail_on_second):
                bc.build_corpus(a27_out)
            raise AssertionError("A27: expected ENOSPC")
        except OSError as err:
            assert err.errno == errno.ENOSPC
        leftovers = [p for p in a27_out.rglob("*") if p.is_file()]
        assert leftovers == [], f"A27: expected rollback to remove newly created files, left={{leftovers}}"
        count, total = bc.build_corpus(a27_out)
        assert count == len(paths) and total > 0, "A27: retry after rollback must succeed"

    # A20: bundled spoken clip verification rejects a 440Hz sine-wave MP4 (wrong SHA-256)
    sine_mp4 = root / "sine.mp4"
    subprocess.run(
        ["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "sine=frequency=440:duration=2", "-vn", "-c:a", "aac", str(sine_mp4)],
        check=True,
    )
    try:
        bc._validate_bundled_spoken_clip(sine_mp4)
        raise AssertionError("A20: expected SHA-256 rejection of 440Hz sine MP4")
    except SystemExit as exc:
        assert "SHA-256" in str(exc), f"A20 unexpected error: {{exc}}"
"#,
            script = bc_script.display().to_string(),
            corpus = corpus_dir.display().to_string(),
        );
        let py_res = std::process::Command::new("uv")
            .args(["run", "--with", "pillow", "python", "-c", &py_test])
            .output()
            .expect("run round4 build_corpus tests");
        assert!(
            py_res.status.success(),
            "round4 build_corpus hardening tests failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&py_res.stdout),
            String::from_utf8_lossy(&py_res.stderr)
        );
    }
}

#[test]
#[ignore = "requires uv --with pillow"]
fn build_corpus_non_regular_preflight_and_full_transactional_rollback() {
    let bc_script = repo_root().join("evals/build_corpus.py");
    let corpus_dir = repo_root().join("evals/corpus");
    let py_test = format!(
        r#"
import errno, importlib.util, json, os, shutil, signal, stat, tempfile
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("build_corpus", {script:?})
bc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bc)
CORPUS = Path({corpus:?})

with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    paths = bc._expected_corpus_rel_paths()

    def stage_existing(dst):
        shutil.copytree(CORPUS, dst, dirs_exist_ok=True)
    noop = lambda d: None

    # 1. S17: Tracked FIFO and tracked internal symlink at target path MUST fail preflight.
    fifo_out = root / "fifo_out"
    fifo_target = fifo_out / paths[0]
    fifo_target.parent.mkdir(parents=True)
    os.mkfifo(fifo_target)
    (fifo_out / bc.MANIFEST_NAME).write_text(json.dumps({{"schema_version": "1", "generator": bc.MANIFEST_GENERATOR, "files": paths}}))
    try:
        bc._preflight_output_dir(fifo_out, paths, set(paths))
        raise AssertionError("S17: expected rejection of tracked FIFO")
    except SystemExit as exc:
        assert "not regular files" in str(exc), f"S17 FIFO unexpected error: {{exc}}"
    assert stat.S_ISFIFO(os.lstat(fifo_target).st_mode)

    sym_out = root / "sym_out"
    (sym_out / "docs").mkdir(parents=True)
    (sym_out / "docs/real.txt").write_text("real")
    sym_target = sym_out / paths[0]
    sym_target.symlink_to(sym_out / "docs/real.txt")
    (sym_out / bc.MANIFEST_NAME).write_text(json.dumps({{"schema_version": "1", "generator": bc.MANIFEST_GENERATOR, "files": paths}}))
    try:
        bc._preflight_output_dir(sym_out, paths, set(paths))
        raise AssertionError("S17: expected rejection of tracked internal symlink")
    except SystemExit as exc:
        assert "not regular files" in str(exc), f"S17 symlink unexpected error: {{exc}}"
    assert stat.S_ISLNK(os.lstat(sym_target).st_mode)

    # 2. S19 / A34: Mid-publication ENOSPC restores overwritten tracked files, restores retired old_files,
    #    and deletes newly created files while keeping manifest unchanged.
    rb_out = root / "rollback_out"
    first = rb_out / paths[0]
    first.parent.mkdir(parents=True)
    first.write_text("previous bytes")
    obsolete = rb_out / "obsolete.txt"
    obsolete.write_text("retired tracked file")
    (rb_out / bc.MANIFEST_NAME).write_text(json.dumps({{"schema_version": "1", "generator": bc.MANIFEST_GENERATOR, "files": [paths[0], "obsolete.txt"]}}))
    manifest_before = (rb_out / bc.MANIFEST_NAME).read_bytes()

    orig_copy = bc._atomic_copy_file
    def fail_second(src, dst):
        if dst == rb_out / paths[1]:
            raise OSError(errno.ENOSPC, "simulated volume full")
        orig_copy(src, dst)

    with patch.multiple(bc, generate_documents=stage_existing, generate_screenshots=noop, generate_photos=noop, generate_media=noop, _atomic_copy_file=fail_second):
        try:
            bc.build_corpus(rb_out)
            raise AssertionError("S19/A34: expected ENOSPC")
        except OSError as err:
            assert err.errno == errno.ENOSPC
    assert first.read_text() == "previous bytes", f"S19/A34: overwritten file was not restored: {{first.read_text()!r}}"
    assert obsolete.is_file() and obsolete.read_text() == "retired tracked file", "S19/A34: retired file was not restored"
    assert not (rb_out / paths[1]).exists(), "S19/A34: newly created file was not removed"
    assert (rb_out / bc.MANIFEST_NAME).read_bytes() == manifest_before, "S19/A34: manifest changed unexpectedly"

    # 3. A35: KeyboardInterrupt (SIGINT) mid-publication rolls back newly created files so retry succeeds cleanly.
    int_out = root / "interrupt_out"
    def interrupt_second(src, dst):
        if dst == int_out / paths[1]:
            signal.raise_signal(signal.SIGINT)
        orig_copy(src, dst)

    with patch.multiple(bc, generate_documents=stage_existing, generate_screenshots=noop, generate_photos=noop, generate_media=noop):
        try:
            with patch.object(bc, "_atomic_copy_file", interrupt_second):
                bc.build_corpus(int_out)
            raise AssertionError("A35: expected KeyboardInterrupt")
        except KeyboardInterrupt:
            pass
        assert not (int_out / paths[0]).exists(), "A35: newly created file left behind after KeyboardInterrupt"
        assert not (int_out / bc.MANIFEST_NAME).exists()
        count, total = bc.build_corpus(int_out)
        assert count == len(paths) and total > 0, "A35: retry after KeyboardInterrupt must succeed cleanly"
"#,
        script = bc_script.display().to_string(),
        corpus = corpus_dir.display().to_string(),
    );
    let py_res = std::process::Command::new("uv")
        .args(["run", "--with", "pillow", "python", "-c", &py_test])
        .output()
        .expect("run round5 build_corpus tests");
    assert!(
        py_res.status.success(),
        "round5 build_corpus hardening tests failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&py_res.stdout),
        String::from_utf8_lossy(&py_res.stderr)
    );
}

#[test]
#[ignore = "requires uv --with pillow"]
fn build_corpus_manifest_interrupt_rollback_and_backup_preservation() {
    let bc_script = repo_root().join("evals/build_corpus.py");
    let py_test = format!(
        r#"
import importlib.util, io, json, os, signal, tempfile
from contextlib import redirect_stderr
from pathlib import Path
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("build_corpus", {script:?})
bc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bc)

with tempfile.TemporaryDirectory() as td:
    root = Path(td)
    tempfile.tempdir = td
    noop = lambda d: None

    # 1. S19 / A35: SIGINT immediately after os.replace(tmp, manifest) rolls back BOTH corpus
    #    files AND the manifest so disk and manifest remain 100% consistent.
    out = root / "s19_out"
    out.mkdir()
    (out / "first.txt").write_text("old bytes")
    (out / "obsolete.txt").write_text("retired bytes")
    manifest = out / bc.MANIFEST_NAME
    manifest.write_text(json.dumps({{
        "schema_version": "1",
        "generator": bc.MANIFEST_GENERATOR,
        "files": ["first.txt", "obsolete.txt"],
    }}))
    before = manifest.read_bytes()

    def gen_new(dst):
        (dst / "first.txt").write_text("new bytes")
        (dst / "second.txt").write_text("new item")

    orig_replace = os.replace
    def replace_then_sigint(src, dst):
        orig_replace(src, dst)
        if Path(dst) == manifest:
            signal.raise_signal(signal.SIGINT)

    try:
        with patch.multiple(
            bc,
            _expected_corpus_rel_paths=lambda: ["first.txt", "second.txt"],
            generate_documents=gen_new,
            generate_screenshots=noop,
            generate_photos=noop,
            generate_media=noop,
        ), patch.object(bc.os, "replace", replace_then_sigint):
            bc.build_corpus(out)
        raise AssertionError("S19: expected KeyboardInterrupt")
    except KeyboardInterrupt:
        pass
    assert (out / "first.txt").read_text() == "old bytes"
    assert (out / "obsolete.txt").read_text() == "retired bytes"
    assert not (out / "second.txt").exists()
    assert manifest.read_bytes() == before, "S19/A35: manifest was not rolled back consistently"

    # 2. S19 / A35 (first build): SIGINT right after creating brand-new manifest unlinks it.
    fresh = root / "s19_fresh"
    fresh.mkdir()
    fresh_manifest = fresh / bc.MANIFEST_NAME
    def replace_fresh_then_sigint(src, dst):
        orig_replace(src, dst)
        if Path(dst) == fresh_manifest:
            signal.raise_signal(signal.SIGINT)
    try:
        with patch.multiple(
            bc,
            _expected_corpus_rel_paths=lambda: ["first.txt", "second.txt"],
            generate_documents=gen_new,
            generate_screenshots=noop,
            generate_photos=noop,
            generate_media=noop,
        ), patch.object(bc.os, "replace", replace_fresh_then_sigint):
            bc.build_corpus(fresh)
        raise AssertionError("S19 fresh: expected KeyboardInterrupt")
    except KeyboardInterrupt:
        pass
    assert list(fresh.iterdir()) == [], f"S19 fresh: expected clean dir, got {{list(fresh.iterdir())}}"

    # 3. A34: When rollback cannot restore a retired file (e.g. output dir became read-only),
    #    preserve .eidx_rollback_backup and report path + errors to stderr.
    ro_out = root / "a34_readonly"
    ro_out.mkdir()
    (ro_out / "keep.txt").write_text("original keep")
    (ro_out / "retired.txt").write_text("original retired")
    ro_manifest = ro_out / bc.MANIFEST_NAME
    ro_manifest.write_text(json.dumps({{
        "schema_version": "1",
        "generator": bc.MANIFEST_GENERATOR,
        "files": ["keep.txt", "retired.txt"],
    }}))

    def gen_ro(dst):
        (dst / "keep.txt").write_text("new keep")
        (dst / "added.txt").write_text("new added")

    orig_copy = bc._atomic_copy_file
    def chmod_before_added(src, dst):
        if dst == ro_out / "added.txt":
            ro_out.chmod(0o555)
        return orig_copy(src, dst)

    stderr_buf = io.StringIO()
    try:
        with patch.multiple(
            bc,
            _expected_corpus_rel_paths=lambda: ["keep.txt", "added.txt"],
            generate_documents=gen_ro,
            generate_screenshots=noop,
            generate_photos=noop,
            generate_media=noop,
            _atomic_copy_file=chmod_before_added,
        ), redirect_stderr(stderr_buf):
            bc.build_corpus(ro_out)
        raise AssertionError("A34: expected PermissionError")
    except PermissionError:
        pass
    finally:
        ro_out.chmod(0o755)

    preserved = list(root.rglob(".eidx_rollback_backup/retired.txt"))
    assert preserved, "A34: rollback backup must be preserved when restore fails"
    assert preserved[0].read_text() == "original retired"
    err_out = stderr_buf.getvalue()
    assert ".eidx_rollback_backup" in err_out and "retired.txt" in err_out, f"A34 stderr missing details: {{err_out!r}}"
"#,
        script = bc_script.display().to_string(),
    );
    let py_res = std::process::Command::new("uv")
        .args(["run", "--with", "pillow", "python", "-c", &py_test])
        .output()
        .expect("run round6 build_corpus tests");
    assert!(
        py_res.status.success(),
        "round6 build_corpus hardening tests failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&py_res.stdout),
        String::from_utf8_lossy(&py_res.stderr)
    );
}
