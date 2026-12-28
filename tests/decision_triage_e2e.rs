mod common;

use common::{MockHttpResponse, MockHttpServer, eidx_bin, spawn_mock_http_server};
use everyindex::catalog::{
    Catalog, DecisionFilter, PeekRequest, PeekView, SearchQuery, TriageOptions, TriageTextInput,
    triage_texts,
};
use everyindex::interpreter::{
    DEFAULT_CLEF_MODEL, DecisionImage, DecisionInput, DecisionInterpreter, DecisionQuestion,
    DecisionQuestionKind, DecisionResult, InterpreterError, InterpreterSuite, OcrInterpreter,
    OllamaClefInterpreter, PdfInterpreter, encode_base64, validate_decision_results,
};
use serde_json::Value;
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

type StubDecisionHandler = Box<
    dyn Fn(&DecisionInput, &DecisionQuestion) -> Result<DecisionResult, InterpreterError>
        + Send
        + Sync,
>;

struct DeterministicDecisionStub {
    model_id: String,
    handler: StubDecisionHandler,
}

impl DeterministicDecisionStub {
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

impl DecisionInterpreter for DeterministicDecisionStub {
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

#[test]
fn decision_schema_enforces_noul_choice_and_score_invariants() {
    let noul_q = DecisionQuestion::noul("clutter", "Is this screenshot temporary debug clutter?");
    let choice_q = DecisionQuestion::choice(
        "bucket",
        "Which bucket best fits this item?",
        vec!["receipt".into(), "debug".into(), "notes".into()],
    );
    let score_q = DecisionQuestion::score("priority", "Rate urgency from 0 to 10", 0.0, 10.0);

    let input = DecisionInput::from_text("Stack trace: panic at main.rs:42").with_image(
        DecisionImage::from_bytes(vec![0xFF, 0xD8, 0xFF], "image/jpeg"),
    );

    let stub = DeterministicDecisionStub::new("clef-flash-stub", |_input, q| match &q.kind {
        DecisionQuestionKind::Noul => Ok(DecisionResult::noul(
            &q.key,
            &q.schema_version,
            "clef-flash-stub",
            0.91,
        )?),
        DecisionQuestionKind::Choice { .. } => {
            let mut probs = BTreeMap::new();
            probs.insert("receipt".to_string(), 0.03);
            probs.insert("debug".to_string(), 0.92);
            probs.insert("notes".to_string(), 0.05);
            Ok(DecisionResult::choice(
                &q.key,
                &q.schema_version,
                "clef-flash-stub",
                "debug",
                0.92,
                probs,
            ))
        }
        DecisionQuestionKind::Score { .. } => {
            let mut probs = BTreeMap::new();
            probs.insert("8".to_string(), 0.85);
            probs.insert("9".to_string(), 0.15);
            Ok(DecisionResult::score(
                &q.key,
                &q.schema_version,
                "clef-flash-stub",
                8.15,
                0.85,
                probs,
            ))
        }
    });

    let questions = vec![noul_q.clone(), choice_q.clone(), score_q.clone()];
    let results = stub.evaluate(&input, &questions).unwrap();
    validate_decision_results(&questions, &results).unwrap();

    assert_eq!(results[0].outcome, "yes");
    assert!((results[0].confidence - 0.91).abs() < 1e-9);
    assert!((results[0].probabilities["yes"] - 0.91).abs() < 1e-9);
    assert!((results[0].probabilities["no"] - 0.09).abs() < 1e-9);

    assert_eq!(results[1].outcome, "debug");
    assert!((results[1].confidence - 0.92).abs() < 1e-9);

    assert_eq!(results[2].score, Some(8.15));
    assert!((results[2].confidence - 0.85).abs() < 1e-9);

    // Reject out-of-schema choice option (no generative prose allowed)
    let bad_choice = DecisionResult::choice(
        "bucket",
        "1",
        "clef-flash-stub",
        "probably a stack trace",
        0.90,
        BTreeMap::from([("receipt".to_string(), 0.1)]),
    );
    assert!(matches!(
        bad_choice.validate_against(&choice_q),
        Err(InterpreterError::DecisionValidation { .. })
    ));

    // Reject out-of-range probability (> 1.0)
    let bad_prob = DecisionResult::choice(
        "bucket",
        "1",
        "clef-flash-stub",
        "debug",
        1.25,
        BTreeMap::from([("debug".to_string(), 1.25)]),
    );
    assert!(matches!(
        bad_prob.validate_against(&choice_q),
        Err(InterpreterError::DecisionValidation { .. })
    ));

    // Reject out-of-range score (> max)
    let bad_score = DecisionResult::score(
        "priority",
        "1",
        "clef-flash-stub",
        12.5,
        0.8,
        BTreeMap::new(),
    );
    assert!(matches!(
        bad_score.validate_against(&score_q),
        Err(InterpreterError::DecisionValidation { .. })
    ));

    // Reject prose in Noul outcome
    let bad_noul = DecisionResult {
        question_key: "clutter".to_string(),
        schema_version: "1".to_string(),
        model_id: "clef-flash-stub".to_string(),
        decision_type: "noul".to_string(),
        outcome: "Yes, this looks like clutter".to_string(),
        score: None,
        confidence: 0.9,
        probabilities: BTreeMap::from([("yes".to_string(), 0.9), ("no".to_string(), 0.1)]),
    };
    assert!(matches!(
        bad_noul.validate_against(&noul_q),
        Err(InterpreterError::DecisionValidation { .. })
    ));
}

#[derive(Debug, Clone)]
struct CapturedHttpRequest {
    request_line: String,
    body: Value,
}

fn spawn_mock_systemone_server(
    responses: Vec<(u16, String)>,
) -> (String, Arc<Mutex<Vec<CapturedHttpRequest>>>, MockHttpServer) {
    let expected = responses.len();
    let queue = Arc::new(Mutex::new(VecDeque::from(responses)));
    let captured = Arc::new(Mutex::new(Vec::new()));
    let captured_bg = Arc::clone(&captured);

    let server = spawn_mock_http_server(move |req| {
        let parsed_body: Value = serde_json::from_str(&req.body).unwrap();
        captured_bg.lock().unwrap().push(CapturedHttpRequest {
            request_line: req.request_line,
            body: parsed_body,
        });
        let (status, body) = queue
            .lock()
            .unwrap()
            .pop_front()
            .expect("unexpected extra HTTP request to mock systemone server");
        MockHttpResponse::status(status, body)
    })
    .expect_requests(expected);

    let url = server.url().to_string();
    (url, captured, server)
}

#[test]
fn ollama_clef_interpreter_formats_text_and_multimodal_systemone_requests_and_parses_responses() {
    let ok_response_1 = serde_json::json!({
        "model": "clef-flash",
        "answers": {
            "clutter": {
                "type": "noul",
                "noul": 0.92
            },
            "bucket": {
                "type": "choice",
                "choice": "debug",
                "confidence": 0.88,
                "probabilities": {
                    "receipt": 0.04,
                    "debug": 0.88,
                    "notes": 0.08
                }
            },
            "urgency": {
                "type": "score",
                "score": 3.0,
                "confidence": 0.84,
                "legend": {
                    "0": "0",
                    "1": "2.5",
                    "2": "5",
                    "3": "7.5",
                    "4": "10"
                },
                "probabilities": {
                    "0": 0.02,
                    "1": 0.04,
                    "2": 0.06,
                    "3": 0.84,
                    "4": 0.04
                }
            }
        }
    })
    .to_string();

    let ok_response_2 = serde_json::json!({
        "model": "clef",
        "answers": {
            "clutter": {
                "type": "noul",
                "probability": 0.14
            }
        }
    })
    .to_string();

    let bad_schema_response = serde_json::json!({
        "model": "clef-flash",
        "answers": {
            "bucket": {
                "type": "choice",
                "choice": "invented_category",
                "confidence": 0.95,
                "probabilities": {
                    "invented_category": 0.95
                }
            }
        }
    })
    .to_string();

    let (base_url, captured, handle) = spawn_mock_systemone_server(vec![
        (200, ok_response_1),
        (200, ok_response_2),
        (200, bad_schema_response),
    ]);

    // 1. Text-only multi-question evaluation (noul + choice + score)
    let interp = OllamaClefInterpreter::new(&base_url, DEFAULT_CLEF_MODEL);
    let questions = vec![
        DecisionQuestion::noul("clutter", "Is this throwaway debug clutter?"),
        DecisionQuestion::choice(
            "bucket",
            "Which bucket fits this item?",
            vec!["receipt".into(), "debug".into(), "notes".into()],
        ),
        DecisionQuestion::score(
            "urgency",
            "How urgent is this item from 0 to 10?",
            0.0,
            10.0,
        ),
    ];
    let text_input = DecisionInput::from_text("Temporary terminal crash dump");
    let results = interp.evaluate(&text_input, &questions).unwrap();
    assert_eq!(results.len(), 3);
    assert_eq!(results[0].outcome, "yes");
    assert!((results[0].confidence - 0.92).abs() < 1e-6);
    assert_eq!(results[1].outcome, "debug");
    assert!((results[1].confidence - 0.88).abs() < 1e-6);
    // score 3.0 on 5-level legend (0..=4) maps to 7.5 on 0.0..=10.0
    assert!((results[2].score.unwrap() - 7.5).abs() < 1e-6);
    assert_eq!(results[2].outcome, "7.5");
    assert!((results[2].confidence - 0.84).abs() < 1e-6);

    // 2. Multimodal image + text evaluation with custom 27B model name ("clef")
    let raw_img = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let expected_b64 = encode_base64(&raw_img);
    let clef27 = OllamaClefInterpreter::new(&base_url, "clef");
    let mm_input = DecisionInput::from_text("INVOICE 4821 Total $42.00")
        .with_image(DecisionImage::from_bytes(raw_img, "image/png"));
    let mm_results = clef27.evaluate(&mm_input, &questions[0..1]).unwrap();
    assert_eq!(mm_results.len(), 1);
    assert_eq!(mm_results[0].outcome, "no");
    assert!((mm_results[0].confidence - 0.86).abs() < 1e-6);
    assert!((mm_results[0].probabilities["yes"] - 0.14).abs() < 1e-6);
    assert!((mm_results[0].probabilities["no"] - 0.86).abs() < 1e-6);

    // 3. Out-of-schema response from server must be strictly rejected
    let err = interp.evaluate(&text_input, &questions[1..2]).unwrap_err();
    assert!(matches!(err, InterpreterError::DecisionValidation { .. }));

    handle.join().unwrap();

    let reqs = captured.lock().unwrap();
    assert_eq!(reqs.len(), 3);
    assert_eq!(reqs[0].request_line, "POST /v1/systemone HTTP/1.1");
    assert_eq!(reqs[0].body["model"], "clef-flash");
    assert_eq!(reqs[0].body["state"], "Temporary terminal crash dump");
    assert!(reqs[0].body.get("images").is_none());
    assert_eq!(reqs[0].body["questions"]["clutter"]["type"], "noul");
    assert_eq!(reqs[0].body["questions"]["bucket"]["type"], "choice");
    assert!(reqs[0].body["questions"]["bucket"]["criteria"].is_object());
    assert_eq!(reqs[0].body["questions"]["urgency"]["type"], "score");
    assert!(reqs[0].body["questions"]["urgency"]["criteria"].is_array());

    assert_eq!(reqs[1].request_line, "POST /v1/systemone HTTP/1.1");
    assert_eq!(reqs[1].body["model"], "clef");
    assert_eq!(reqs[1].body["images"][0], expected_b64);
}

/// Opt-in live smoke test against a local Ollama server with `clef-flash` pulled.
///
/// Run with:
/// ```bash
/// ollama pull clef-flash
/// cargo test --test decision_triage_e2e live_ollama_clef_flash_smoke_test -- --ignored --nocapture
/// ```
#[test]
#[ignore = "requires local Ollama running with `clef-flash` pulled (see doc comment)"]
fn live_ollama_clef_flash_smoke_test() {
    let interp = OllamaClefInterpreter::from_env();
    let questions = vec![
        DecisionQuestion::noul("clutter", "Is this text a temporary debug stack trace?"),
        DecisionQuestion::choice(
            "category",
            "Which category best fits this text?",
            vec!["receipt".into(), "debug".into(), "personal_note".into()],
        ),
    ];
    let input =
        DecisionInput::from_text("thread 'main' panicked at src/main.rs:17:5: index out of bounds");
    let results = interp.evaluate(&input, &questions).unwrap();
    validate_decision_results(&questions, &results).unwrap();
    eprintln!("Live Clef results: {results:#?}");
    assert_eq!(results.len(), 2);
}

struct StubOcr;
impl OcrInterpreter for StubOcr {
    fn name(&self) -> &str {
        "stub-ocr"
    }
    fn version(&self) -> &str {
        "1.0"
    }
    fn extract_text(&self, path: &Path) -> Result<String, InterpreterError> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name.contains("clutter") {
            Ok("DEBUG TRACE console.log temp error 0xdeadbeef".to_string())
        } else {
            Ok("RECEIPT #9042 Coffee Roasters Total $18.50".to_string())
        }
    }
}

struct StubPdf;
impl PdfInterpreter for StubPdf {
    fn name(&self) -> &str {
        "stub-pdf"
    }
    fn version(&self) -> &str {
        "1.0"
    }
    fn extract_text(&self, _path: &Path) -> Result<String, InterpreterError> {
        Ok("Stub PDF text".to_string())
    }
}

fn stub_interpreters() -> InterpreterSuite {
    InterpreterSuite::new(Box::new(StubOcr), Box::new(StubPdf))
}

#[test]
fn decision_input_labels_file_folder_media_kind_and_interpretation_sections() {
    let tmp = TempDir::new().unwrap();
    let folder = tmp.path().join("Screens");
    std::fs::create_dir_all(folder.join("nested")).unwrap();
    let png_fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/receipt_sample.png");
    std::fs::copy(&png_fixture, folder.join("nested/debug_clutter.png")).unwrap();
    std::fs::write(folder.join("note.txt"), "plain note body").unwrap();

    let mut catalog = Catalog::open(tmp.path().join("catalog.sqlite")).unwrap();
    catalog
        .register_local_source(&folder, Some("screens"))
        .unwrap();
    catalog.sync_all_sources(&stub_interpreters()).unwrap();

    let captured: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&captured);
    let stub = DeterministicDecisionStub::new("clef-flash", move |input, q| {
        sink.lock()
            .unwrap()
            .push(input.text.clone().unwrap_or_default());
        DecisionResult::noul(&q.key, &q.schema_version, "clef-flash", 0.5)
    });
    let q = DecisionQuestion::noul("clutter", "Is this clutter?");

    let image_loc = catalog
        .search(&SearchQuery::new("DEBUG TRACE"))
        .unwrap()
        .remove(0)
        .locator;
    catalog
        .evaluate_item_decisions(&image_loc, None, std::slice::from_ref(&q), &stub)
        .unwrap();
    let note_loc = catalog
        .search(&SearchQuery::new("plain note body"))
        .unwrap()
        .remove(0)
        .locator;
    catalog
        .evaluate_item_decisions(&note_loc, None, std::slice::from_ref(&q), &stub)
        .unwrap();

    let texts = captured.lock().unwrap();
    assert_eq!(
        texts[0],
        "File name: debug_clutter.png\nFolder: nested\nMedia kind: image\n\n\
         Text visible in the image (OCR):\nDEBUG TRACE console.log temp error 0xdeadbeef"
    );
    assert_eq!(
        texts[1],
        "File name: note.txt\nMedia kind: text\n\nFile contents:\nplain note body"
    );
}

#[test]
fn versioned_decisions_upsert_cleanly_in_sqlite_and_appear_in_peek_decisions_view() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let folder = tmp.path().join("Screens");
    std::fs::create_dir_all(&folder).unwrap();

    let png_fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/receipt_sample.png");
    let img_path = folder.join("debug_clutter.png");
    std::fs::copy(&png_fixture, &img_path).unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&folder, Some("screens"))
        .unwrap();
    catalog.sync_all_sources(&stub_interpreters()).unwrap();

    let matches = catalog.search(&SearchQuery::new("DEBUG TRACE")).unwrap();
    assert_eq!(matches.len(), 1);
    let locator = matches[0].locator.clone();

    let saw_image = Arc::new(Mutex::new(false));
    let saw_image_clone = Arc::clone(&saw_image);
    let q_v1 = DecisionQuestion::noul("clutter", "Is this screenshot temporary debug clutter?")
        .with_schema_version("1");

    // First evaluation (v1, clef-flash): probability 0.80 -> yes
    let stub_v1_a = DeterministicDecisionStub::new("clef-flash", move |input, q| {
        if !input.images.is_empty() {
            *saw_image_clone.lock().unwrap() = true;
        }
        assert!(input.text.as_deref().unwrap_or("").contains("DEBUG TRACE"));
        DecisionResult::noul(&q.key, &q.schema_version, "clef-flash", 0.80)
    });
    let stored_a = catalog
        .evaluate_item_decisions(&locator, None, std::slice::from_ref(&q_v1), &stub_v1_a)
        .unwrap();
    assert_eq!(stored_a.len(), 1);
    assert!(
        *saw_image.lock().unwrap(),
        "image item must pass image bytes/path to DecisionInterpreter"
    );
    assert_eq!(stored_a[0].outcome, "yes");
    assert!((stored_a[0].confidence - 0.80).abs() < 1e-6);

    // Re-evaluation with same (question_key, schema_version=1, model_id=clef-flash) updates in place
    let stub_v1_b = DeterministicDecisionStub::new("clef-flash", |_input, q| {
        DecisionResult::noul(&q.key, &q.schema_version, "clef-flash", 0.94)
    });
    let stored_b = catalog
        .evaluate_item_decisions(&locator, None, std::slice::from_ref(&q_v1), &stub_v1_b)
        .unwrap();
    assert_eq!(
        stored_b[0].id, stored_a[0].id,
        "re-evaluating same version/model must upsert in place"
    );
    assert!((stored_b[0].confidence - 0.94).abs() < 1e-6);

    // Evaluating with schema_version=2 and with model_id=clef stores distinct versioned rows
    let q_v2 = DecisionQuestion::noul("clutter", "Is this screenshot temporary debug clutter?")
        .with_schema_version("2");
    let stub_v2 = DeterministicDecisionStub::new("clef", |_input, q| {
        DecisionResult::noul(&q.key, &q.schema_version, "clef", 0.97)
    });
    catalog
        .evaluate_item_decisions(&locator, None, std::slice::from_ref(&q_v2), &stub_v2)
        .unwrap();

    // Peek without Decisions view omits decisions
    let peek_default = catalog.peek(&PeekRequest::new(&locator)).unwrap();
    assert!(peek_default.decisions.is_empty());

    // Peek with Decisions view returns both versioned rows
    let peek_with_decisions = catalog
        .peek(&PeekRequest::new(&locator).with_view(PeekView::Decisions))
        .unwrap();
    assert_eq!(peek_with_decisions.decisions.len(), 2);
    assert!(
        peek_with_decisions
            .decisions
            .iter()
            .any(|d| d.schema_version == "1"
                && d.model_id == "clef-flash"
                && (d.confidence - 0.94).abs() < 1e-6)
    );
    assert!(
        peek_with_decisions
            .decisions
            .iter()
            .any(|d| d.schema_version == "2"
                && d.model_id == "clef"
                && (d.confidence - 0.97).abs() < 1e-6)
    );
}

#[test]
fn search_filters_by_decision_outcome_and_min_confidence_with_and_without_text_query() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let folder = tmp.path().join("Desktop");
    std::fs::create_dir_all(&folder).unwrap();

    let high_clutter = folder.join("screenshot_crash_1.md");
    let low_clutter = folder.join("screenshot_crash_2.md");
    let keeper_note = folder.join("screenshot_receipt.md");

    std::fs::write(&high_clutter, "canary crash dump temp debug screenshot").unwrap();
    std::fs::write(&low_clutter, "canary crash dump maybe useful screenshot").unwrap();
    std::fs::write(&keeper_note, "canary receipt invoice screenshot").unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&folder, Some("desktop"))
        .unwrap();
    catalog.sync_all_sources(&stub_interpreters()).unwrap();

    let q_clutter = DecisionQuestion::noul("clutter", "Is this item throwaway debug clutter?");
    let q_bucket = DecisionQuestion::choice(
        "bucket",
        "Which bucket fits?",
        vec!["debug".into(), "receipt".into(), "notes".into()],
    );
    let questions = vec![q_clutter, q_bucket];

    let stub = DeterministicDecisionStub::new("clef-flash", |input, q| {
        let text = input.text.as_deref().unwrap_or("");
        match q.key.as_str() {
            "clutter" => {
                let p = if text.contains("temp debug") {
                    0.94
                } else if text.contains("maybe useful") {
                    0.72
                } else {
                    0.08
                };
                DecisionResult::noul(&q.key, &q.schema_version, "clef-flash", p)
            }
            "bucket" => {
                let (choice, conf) = if text.contains("receipt") {
                    ("receipt", 0.96)
                } else {
                    ("debug", 0.89)
                };
                let mut probs = BTreeMap::new();
                probs.insert(
                    "debug".to_string(),
                    if choice == "debug" { conf } else { 0.02 },
                );
                probs.insert(
                    "receipt".to_string(),
                    if choice == "receipt" { conf } else { 0.02 },
                );
                probs.insert("notes".to_string(), 1.0 - conf - 0.02);
                Ok(DecisionResult::choice(
                    &q.key,
                    &q.schema_version,
                    "clef-flash",
                    choice,
                    conf,
                    probs,
                ))
            }
            _ => unreachable!(),
        }
    });

    for path in [&high_clutter, &low_clutter, &keeper_note] {
        catalog
            .evaluate_item_decisions(path.to_str().unwrap(), None, &questions, &stub)
            .unwrap();
    }

    // 1. Decision-only search (NO text query): clutter=yes with confidence >= 0.85
    let decision_only = catalog
        .search(&SearchQuery::by_decision(
            DecisionFilter::new("clutter")
                .with_outcome("yes")
                .with_min_confidence(0.85),
        ))
        .unwrap();
    assert_eq!(decision_only.len(), 1);
    assert_eq!(decision_only[0].relative_path, "screenshot_crash_1.md");
    assert_eq!(decision_only[0].interpretation_kind, "decision");
    assert!((decision_only[0].score - 0.94).abs() < 1e-6);

    let scoped = SearchQuery::by_decision(DecisionFilter::new("clutter").with_outcome("yes"))
        .with_source("desktop");
    assert!(
        catalog
            .search(
                &scoped
                    .clone()
                    .with_source_kinds([everyindex::connector::SourceKind::AppleMail])
            )
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        catalog
            .search(&scoped.with_source_kinds([everyindex::connector::SourceKind::LocalFolder]))
            .unwrap()
            .len(),
        2
    );

    // 2. Lowering min_confidence to 0.70 returns both clutter=yes items ranked by confidence desc
    let decision_lower = catalog
        .search(&SearchQuery::by_decision(
            DecisionFilter::new("clutter")
                .with_outcome("yes")
                .with_min_confidence(0.70),
        ))
        .unwrap();
    assert_eq!(decision_lower.len(), 2);
    assert_eq!(decision_lower[0].relative_path, "screenshot_crash_1.md");
    assert_eq!(decision_lower[1].relative_path, "screenshot_crash_2.md");

    // 3. Combined text query + decision filter ("canary" + bucket=receipt >= 0.90)
    let combined = catalog
        .search(
            &SearchQuery::new("canary").with_decision_filter(
                DecisionFilter::new("bucket")
                    .with_outcome("receipt")
                    .with_min_confidence(0.90),
            ),
        )
        .unwrap();
    assert_eq!(combined.len(), 1);
    assert_eq!(combined[0].relative_path, "screenshot_receipt.md");

    // 4. Multiple chained decision filters (AND semantics)
    let multi = catalog
        .search(
            &SearchQuery::by_decision(
                DecisionFilter::new("clutter")
                    .with_outcome("no")
                    .with_min_confidence(0.85),
            )
            .with_decision_filter(DecisionFilter::new("bucket").with_outcome("receipt")),
        )
        .unwrap();
    assert_eq!(multi.len(), 1);
    assert_eq!(multi[0].relative_path, "screenshot_receipt.md");
}

#[test]
fn triage_matches_and_triage_texts_rank_filter_and_optionally_persist_high_priority_candidates() {
    // 1. Message-list triage (no DB required): score 5 messages and select only high-priority ones
    let messages = vec![
        TriageTextInput::new("msg-1", "FYI lunch menu updated for Friday"),
        TriageTextInput::new("msg-2", "URGENT: Production database disk at 99% capacity"),
        TriageTextInput::new("msg-3", "Reminder: submit Q4 travel receipts next week"),
        TriageTextInput::new(
            "msg-4",
            "CRITICAL: Checkout API returning 500 for all users",
        ),
        TriageTextInput::new("msg-5", "Weekly newsletter digest"),
    ];

    let urgency_q = DecisionQuestion::score(
        "urgency",
        "Rate message urgency from 0 (noise) to 10 (immediate outage)",
        0.0,
        10.0,
    );

    let msg_stub = DeterministicDecisionStub::new("clef-flash", |input, q| {
        let text = input.text.as_deref().unwrap_or("");
        let (score, conf) = if text.contains("CRITICAL") {
            (9.6, 0.95)
        } else if text.contains("URGENT") {
            (8.8, 0.91)
        } else if text.contains("receipts") {
            (4.5, 0.78)
        } else {
            (1.2, 0.92)
        };
        Ok(DecisionResult::score(
            &q.key,
            &q.schema_version,
            "clef-flash",
            score,
            conf,
            BTreeMap::new(),
        ))
    });

    let report = triage_texts(
        &messages,
        std::slice::from_ref(&urgency_q),
        &msg_stub,
        &TriageOptions::default()
            .with_min_score(8.0)
            .with_min_confidence(0.85)
            .with_top_k(2),
    )
    .unwrap();

    assert_eq!(report.evaluated, 5);
    assert_eq!(report.selected.len(), 2);
    assert_eq!(report.selected[0].id, "msg-4");
    assert!((report.selected[0].priority_score - 9.6).abs() < 1e-6);
    assert_eq!(report.selected[1].id, "msg-2");
    assert!((report.selected[1].priority_score - 8.8).abs() < 1e-6);

    // 2. Catalog::triage_matches over indexed items with persistence enabled
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let folder = tmp.path().join("Downloads");
    std::fs::create_dir_all(&folder).unwrap();

    std::fs::write(folder.join("old_dump.md"), "alert log temporary crash dump").unwrap();
    std::fs::write(
        folder.join("tax_return.md"),
        "alert log official 2026 tax return",
    )
    .unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&folder, Some("downloads"))
        .unwrap();
    catalog.sync_all_sources(&stub_interpreters()).unwrap();

    let candidates = catalog.search(&SearchQuery::new("alert log")).unwrap();
    assert_eq!(candidates.len(), 2);

    let clutter_q = DecisionQuestion::noul("clutter", "Is this file safe to archive as clutter?");
    let clutter_stub = DeterministicDecisionStub::new("clef-flash", |input, q| {
        let text = input.text.as_deref().unwrap_or("");
        let p = if text.contains("temporary crash dump") {
            0.93
        } else {
            0.05
        };
        DecisionResult::noul(&q.key, &q.schema_version, "clef-flash", p)
    });

    let match_report = catalog
        .triage_matches(
            &candidates,
            std::slice::from_ref(&clutter_q),
            &clutter_stub,
            &TriageOptions::default()
                .with_persist(true)
                .with_expected_outcome("yes")
                .with_min_confidence(0.85),
        )
        .unwrap();

    assert_eq!(match_report.evaluated, 2);
    assert_eq!(match_report.selected.len(), 1);
    assert_eq!(
        match_report.selected[0].matched.relative_path,
        "old_dump.md"
    );

    // Because persist=true, Decisions are now queryable in Catalog::search!
    let stored_clutter = catalog
        .search(&SearchQuery::by_decision(
            DecisionFilter::new("clutter")
                .with_outcome("yes")
                .with_min_confidence(0.85),
        ))
        .unwrap();
    assert_eq!(stored_clutter.len(), 1);
    assert_eq!(stored_clutter[0].relative_path, "old_dump.md");
}

fn spawn_dynamic_mock_systemone_server(expected_requests: usize) -> (String, MockHttpServer) {
    let server = spawn_mock_http_server(|req| {
        let req_json: Value = serde_json::from_str(&req.body).unwrap();
        let state = req_json["state"].as_str().unwrap_or("");
        let model = req_json["model"].as_str().unwrap_or("clef-flash");
        let questions = req_json["questions"].as_object().unwrap();

        let mut answers = serde_json::Map::new();
        for (key, spec) in questions {
            match spec["type"].as_str().unwrap_or("") {
                "noul" => {
                    let p = if state.contains("TRASH_DEBUG_DUMP") {
                        0.93
                    } else if state.contains("BORDERLINE_DUMP") {
                        0.62
                    } else {
                        0.07
                    };
                    answers.insert(
                        key.clone(),
                        serde_json::json!({ "type": "noul", "noul": p }),
                    );
                }
                "score" => {
                    let raw_idx = if state.contains("OUTAGE_P0") {
                        4.0
                    } else if state.contains("LATENCY_P1") {
                        3.2
                    } else {
                        0.5
                    };
                    answers.insert(
                        key.clone(),
                        serde_json::json!({
                            "type": "score",
                            "score": raw_idx,
                            "confidence": 0.91,
                            "legend": { "0": "0", "1": "2.5", "2": "5", "3": "7.5", "4": "10" },
                            "probabilities": { "0": 0.02, "1": 0.02, "2": 0.02, "3": 0.03, "4": 0.91 }
                        }),
                    );
                }
                _ => {}
            }
        }

        MockHttpResponse::ok_json(&serde_json::json!({
            "model": model,
            "answers": answers,
        }))
    })
    .expect_requests(expected_requests);

    let url = server.url().to_string();
    (url, server)
}

#[test]
fn cli_end_to_end_triage_decision_search_and_peek_decisions() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let folder = tmp.path().join("Inbox");
    std::fs::create_dir_all(&folder).unwrap();

    std::fs::write(
        folder.join("trash.md"),
        "incident note TRASH_DEBUG_DUMP scratch output",
    )
    .unwrap();
    std::fs::write(
        folder.join("maybe.md"),
        "incident note BORDERLINE_DUMP scratch output",
    )
    .unwrap();
    std::fs::write(
        folder.join("keep.md"),
        "incident note IMPORTANT_ARCHITECTURE_SPEC",
    )
    .unwrap();

    let eidx = eidx_bin;

    // 1. Register source and sync
    let add = eidx()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "source",
            "add",
            folder.to_str().unwrap(),
            "--name",
            "inbox",
        ])
        .output()
        .unwrap();
    assert!(
        add.status.success(),
        "{}",
        String::from_utf8_lossy(&add.stderr)
    );

    let sync = eidx()
        .args(["--catalog", catalog_path.to_str().unwrap(), "sync"])
        .output()
        .unwrap();
    assert!(
        sync.status.success(),
        "{}",
        String::from_utf8_lossy(&sync.stderr)
    );

    // 3 catalog items + 3 JSONL messages = 6 mock /v1/systemone requests
    let (mock_url, handle) = spawn_dynamic_mock_systemone_server(6);

    // 2. eidx triage over catalog matches (persisting Decisions into SQLite)
    let triage_out = eidx()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--ollama-url",
            &mock_url,
            "--clef-model",
            "clef-flash",
            "triage",
            "--query",
            "incident note",
            "--question",
            "clutter",
            "--instructions",
            "Is this file temporary debug clutter?",
            "--kind",
            "noul",
            "--expect",
            "yes",
            "--min-confidence",
            "0.85",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        triage_out.status.success(),
        "eidx triage failed: {}",
        String::from_utf8_lossy(&triage_out.stderr)
    );
    let triage_json: Value = serde_json::from_slice(&triage_out.stdout).unwrap();
    assert_eq!(triage_json["evaluated"], 3);
    let selected = triage_json["selected"].as_array().unwrap();
    assert_eq!(selected.len(), 1);
    assert_eq!(selected[0]["matched"]["relative_path"], "trash.md");
    let trash_locator = selected[0]["matched"]["locator"]
        .as_str()
        .unwrap()
        .to_string();

    // 3. eidx search --decision clutter=yes --min-confidence 0.85 --json (no text query!)
    let search_out = eidx()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "search",
            "--decision",
            "clutter=yes",
            "--min-confidence",
            "0.85",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        search_out.status.success(),
        "eidx search --decision failed: {}",
        String::from_utf8_lossy(&search_out.stderr)
    );
    let search_json: Value = serde_json::from_slice(&search_out.stdout).unwrap();
    let arr = search_json.as_array().unwrap();
    assert_eq!(arr.len(), 1);
    assert_eq!(arr[0]["relative_path"], "trash.md");
    assert_eq!(arr[0]["interpretation_kind"], "decision");

    // 4. eidx peek <locator> --decisions --json
    let peek_out = eidx()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "peek",
            &trash_locator,
            "--decisions",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        peek_out.status.success(),
        "eidx peek --decisions failed: {}",
        String::from_utf8_lossy(&peek_out.stderr)
    );
    let peek_json: Value = serde_json::from_slice(&peek_out.stdout).unwrap();
    let decisions = peek_json["decisions"].as_array().unwrap();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0]["question_key"], "clutter");
    assert_eq!(decisions[0]["outcome"], "yes");
    assert_eq!(decisions[0]["model_id"], "clef-flash");
    assert_eq!(
        decisions[0]["schema_version"],
        everyindex::interpreter::DEFAULT_DECISION_SCHEMA_VERSION
    );

    // 5. eidx triage --messages <jsonl_file> (message-list triage filtering)
    let jsonl_path = tmp.path().join("messages.jsonl");
    std::fs::write(
        &jsonl_path,
        concat!(
            "{\"id\":\"m1\",\"text\":\"Weekly cafeteria menu\"}\n",
            "{\"id\":\"m2\",\"text\":\"LATENCY_P1 elevated checkout latency\"}\n",
            "{\"id\":\"m3\",\"text\":\"OUTAGE_P0 payments completely down\"}\n"
        ),
    )
    .unwrap();

    let msg_triage = eidx()
        .args([
            "--ollama-url",
            &mock_url,
            "--clef-model",
            "clef-flash",
            "triage",
            "--messages",
            jsonl_path.to_str().unwrap(),
            "--question",
            "urgency",
            "--instructions",
            "Score message urgency 0 to 10",
            "--kind",
            "score",
            "--min",
            "0",
            "--max",
            "10",
            "--min-score",
            "7.5",
            "--top",
            "2",
            "--json",
        ])
        .output()
        .unwrap();
    assert!(
        msg_triage.status.success(),
        "eidx triage --messages failed: {}",
        String::from_utf8_lossy(&msg_triage.stderr)
    );
    let msg_json: Value = serde_json::from_slice(&msg_triage.stdout).unwrap();
    assert_eq!(msg_json["evaluated"], 3);
    let msg_selected = msg_json["selected"].as_array().unwrap();
    assert_eq!(msg_selected.len(), 2);
    assert_eq!(msg_selected[0]["id"], "m3");
    assert_eq!(msg_selected[1]["id"], "m2");

    handle.join().unwrap();
}

#[test]
fn opening_legacy_catalog_migrates_decisions_table_idempotently() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("legacy_catalog.sqlite");
    let folder = tmp.path().join("Docs");
    std::fs::create_dir_all(&folder).unwrap();
    let note_path = folder.join("note.md");
    std::fs::write(&note_path, "legacy catalog migration note").unwrap();

    // Seed an older v1 decisions table missing schema_version, score, probabilities_json.
    {
        let conn = rusqlite::Connection::open(&catalog_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE sources (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL UNIQUE,
                kind TEXT NOT NULL,
                root_locator TEXT NOT NULL UNIQUE,
                created_at_ms INTEGER NOT NULL,
                last_synced_at_ms INTEGER
             );
             CREATE TABLE items (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
                locator TEXT NOT NULL UNIQUE,
                relative_path TEXT NOT NULL,
                media_kind TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                modified_ns INTEGER NOT NULL,
                content_hash TEXT NOT NULL,
                status TEXT NOT NULL DEFAULT 'active',
                first_seen_at_ms INTEGER NOT NULL,
                last_seen_at_ms INTEGER NOT NULL,
                indexed_at_ms INTEGER
             );
             CREATE TABLE segments (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
                start_ms INTEGER NOT NULL,
                end_ms INTEGER NOT NULL,
                keyframe_locator TEXT,
                UNIQUE(item_id, start_ms, end_ms)
             );
             CREATE TABLE decisions (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
                segment_id INTEGER REFERENCES segments(id) ON DELETE CASCADE,
                model_name TEXT NOT NULL,
                question_key TEXT NOT NULL,
                decision_type TEXT NOT NULL,
                answer TEXT NOT NULL,
                confidence REAL NOT NULL,
                created_at_ms INTEGER NOT NULL
             );",
        )
        .unwrap();
    }

    // Opening twice confirms the migration is clean and idempotent.
    let mut catalog = Catalog::open(&catalog_path).unwrap();
    drop(catalog);
    catalog = Catalog::open(&catalog_path).unwrap();

    catalog
        .register_local_source(&folder, Some("docs"))
        .unwrap();
    catalog.sync_all_sources(&stub_interpreters()).unwrap();

    let q = DecisionQuestion::noul("keep", "Should we keep this note?");
    let stub = DeterministicDecisionStub::new("clef-flash", |_input, q| {
        DecisionResult::noul(&q.key, &q.schema_version, "clef-flash", 0.91)
    });
    let stored = catalog
        .evaluate_item_decisions(note_path.to_str().unwrap(), None, &[q], &stub)
        .unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(
        stored[0].schema_version,
        everyindex::interpreter::DEFAULT_DECISION_SCHEMA_VERSION
    );

    let hits = catalog
        .search(&SearchQuery::by_decision(
            DecisionFilter::new("keep")
                .with_outcome("yes")
                .with_min_confidence(0.90),
        ))
        .unwrap();
    assert_eq!(hits.len(), 1);
}

#[test]
fn an_excluded_locator_is_never_sent_to_a_decision_model() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("docs");
    std::fs::create_dir(&root).unwrap();
    let file = root.join("export.md");
    std::fs::write(&file, "hyacinth private transcript").unwrap();
    let mut catalog = Catalog::open(tmp.path().join("db.sqlite")).unwrap();
    catalog.register_local_source(&root, Some("docs")).unwrap();
    let suite = InterpreterSuite::native();
    catalog.sync_source("docs", &suite).unwrap();
    let locator = file.to_str().unwrap();
    let question = DecisionQuestion::noul("relevant", "Is this relevant?");
    let model = DeterministicDecisionStub::new("fixture", |_, q| {
        DecisionResult::noul(&q.key, &q.schema_version, "fixture", 0.96)
    });
    catalog
        .evaluate_item_decisions(locator, None, std::slice::from_ref(&question), &model)
        .unwrap();
    assert_eq!(catalog.list_decisions(locator, None).unwrap().len(), 1);
    catalog
        .add_source_excludes("docs", &["export.md".into()])
        .unwrap();
    catalog.sync_source("docs", &suite).unwrap();
    assert!(catalog.list_decisions(locator, None).unwrap().is_empty());
    let forbidden = DeterministicDecisionStub::new("fixture", |_, _| {
        panic!("an excluded file reached the model")
    });
    assert!(
        catalog
            .evaluate_item_decisions(locator, None, &[question], &forbidden)
            .is_err()
    );
    assert!(catalog.match_for_locator(locator, 50).is_err());
}
