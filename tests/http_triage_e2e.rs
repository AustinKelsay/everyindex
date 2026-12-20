//! End-to-end tests for cross-platform loopback HTTP triage / Decision Interpreter (`--triage-url`, ADR 0033).
//! Synthetic loopback servers only; no Ollama or model downloads required.
mod common;

use common::{MockHttpResponse, spawn_mock_http_server};
use everyindex::interpreter::{
    DecisionImage, DecisionInput, DecisionInterpreter, DecisionQuestion, HttpDecisionInterpreter,
    MAX_DECISION_IMAGE_BYTES,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// Minimal valid 1x1 PNG bytes for multimodal triage image tests.
fn valid_png_1x1() -> Vec<u8> {
    vec![
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, // PNG signature
        0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52, // IHDR
        0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77,
        0x53, 0xDE, // IHDR CRC
        0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, // IDAT
        0x08, 0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D,
        0xB0, // IDAT CRC
        0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82, // IEND
    ]
}

fn eidx_isolated(home: &Path) -> Command {
    let mut cmd = Command::new(common::eidx_bin_path());
    cmd.env_clear()
        .env("HOME", home)
        .env("PATH", home)
        .env("EIDX_OLLAMA_URL", "http://127.0.0.1:1")
        .arg("--catalog")
        .arg(home.join("catalog.sqlite"));
    cmd
}

fn success(cmd: &mut Command) -> Output {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{:?} failed:\nstdout: {}\nstderr: {}",
        cmd,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    out
}

#[test]
fn http_decision_openai_chat_and_systemone_multimodal_fences_and_validation() {
    let tmp = tempfile::tempdir().unwrap();
    let png_path = tmp.path().join("secret_screenshot_name.png");
    fs::write(&png_path, valid_png_1x1()).unwrap();

    let server = spawn_mock_http_server(|req| {
        assert_eq!(req.method, "POST");
        assert!(
            !req.body.contains("secret_screenshot_name"),
            "host filename leaked into triage request body"
        );
        let body: Value = serde_json::from_str(&req.body).unwrap();
        match req.path.as_str() {
            "/v1/chat/completions" => {
                assert_eq!(body["temperature"], 0.0);
                assert_eq!(body["response_format"]["type"], "json_object");
                let user_content = &body["messages"][1]["content"];
                if user_content.is_array() {
                    // Multimodal path: verify data:image/png;base64,... part and fence stripping.
                    assert_eq!(body["model"], "qwen-vl");
                    let parts = user_content.as_array().unwrap();
                    assert_eq!(parts[0]["type"], "text");
                    assert_eq!(parts[1]["type"], "image_url");
                    let url = parts[1]["image_url"]["url"].as_str().unwrap();
                    assert!(url.starts_with("data:image/png;base64,"), "{url}");
                    MockHttpResponse::ok_json(&json!({
                        "choices": [{
                            "message": {
                                "content": "```json\n{\"answers\":{\"clutter\":{\"outcome\":\"yes\",\"confidence\":0.91},\"cat\":{\"choice\":\"receipt\",\"confidence\":0.88}}}\n```"
                            }
                        }]
                    }))
                } else {
                    // Text-only path: plain string content, model omitted when None, array content response.
                    assert!(user_content.is_string());
                    assert!(body.get("model").is_none());
                    MockHttpResponse::ok_json(&json!({
                        "choices": [{
                            "message": {
                                "content": [
                                    {"type": "text", "text": "{\"answers\":{\"clutter\":{\"probability\":0.15},\"quality\":{\"score\":4.5,\"confidence\":0.92}}}"}
                                ]
                            }
                        }]
                    }))
                }
            }
            "/v1/systemone" => {
                assert_eq!(body["model"], "clef-local");
                assert!(body["questions"]["clutter"]["type"] == "noul");
                assert_eq!(body["images"].as_array().unwrap().len(), 1);
                MockHttpResponse::ok_json(&json!({
                    "answers": {
                        "clutter": { "noul": 0.82 }
                    }
                }))
            }
            "/prose" => MockHttpResponse::ok_json(&json!({
                "choices": [{"message": {"content": "Yes, this definitely looks like clutter!"}}]
            })),
            "/bad-score" => MockHttpResponse::ok_json(&json!({
                "choices": [{"message": {"content": "{\"answers\":{\"quality\":{\"score\":99.0,\"confidence\":0.9}}}"}}]
            })),
            "/secret-invalid-choice" => MockHttpResponse::ok_json(&json!({
                "choices": [{"message": {"content": "{\"answers\":{\"cat\":{\"choice\":\"SECRET_MODEL_BODY_LEAK\",\"confidence\":0.9}}}"}}]
            })),
            "/fail" => MockHttpResponse::status(500, "SECRET_TRIAGE_500_BODY"),
            other => panic!("unexpected path: {other}"),
        }
    })
    .expect_requests(7);

    // 1. Text-only OpenAI chat completions (default model omitted).
    let text_client = HttpDecisionInterpreter::new(server.url(), None).unwrap();
    assert_eq!(text_client.model_id(), "http_triage:default");
    let qs_text = vec![
        DecisionQuestion::noul("clutter", "Is this throwaway clutter?"),
        DecisionQuestion::score("quality", "Rate usefulness 1..5", 1.0, 5.0),
    ];
    let res_text = text_client
        .evaluate(
            &DecisionInput::from_text("Signed tax return 2025"),
            &qs_text,
        )
        .unwrap();
    assert_eq!(res_text.len(), 2);
    assert_eq!(res_text[0].outcome, "no");
    assert_eq!(res_text[0].model_id, "http_triage:default");
    assert_eq!(res_text[1].score, Some(4.5));

    // 2. Multimodal OpenAI chat completions with named model + fenced JSON response.
    let vl_client = HttpDecisionInterpreter::new(server.url(), Some("qwen-vl")).unwrap();
    assert_eq!(vl_client.model_id(), "http_triage:qwen-vl");
    let qs_vl = vec![
        DecisionQuestion::noul("clutter", "Is this throwaway clutter?"),
        DecisionQuestion::choice(
            "cat",
            "Classify document",
            vec!["invoice".into(), "receipt".into(), "note".into()],
        ),
    ];
    let res_vl = vl_client
        .evaluate(
            &DecisionInput::from_text("Store receipt")
                .with_image(DecisionImage::from_path(&png_path)),
            &qs_vl,
        )
        .unwrap();
    assert_eq!(res_vl[0].outcome, "yes");
    assert_eq!(res_vl[1].outcome, "receipt");
    assert_eq!(res_vl[1].model_id, "http_triage:qwen-vl");

    // 3. Explicit `/v1/systemone` route over hardened loopback transport.
    let sys1 = HttpDecisionInterpreter::new(
        &format!("{}/v1/systemone", server.url()),
        Some("clef-local"),
    )
    .unwrap();
    assert_eq!(sys1.model_id(), "http_triage:clef-local");
    let res_sys1 = sys1
        .evaluate(
            &DecisionInput::from_image_path(&png_path),
            &[DecisionQuestion::noul("clutter", "Clutter?")],
        )
        .unwrap();
    assert_eq!(res_sys1[0].outcome, "yes");

    // 4. Prose response, out-of-range score, and HTTP 500 fail cleanly without leaking body/URL.
    let prose = HttpDecisionInterpreter::new(&format!("{}/prose", server.url()), None).unwrap();
    assert!(
        prose
            .evaluate(
                &DecisionInput::from_text("x"),
                &[DecisionQuestion::noul("clutter", "Clutter?")]
            )
            .is_err()
    );

    let bad_score =
        HttpDecisionInterpreter::new(&format!("{}/bad-score", server.url()), None).unwrap();
    assert!(
        bad_score
            .evaluate(
                &DecisionInput::from_text("x"),
                &[DecisionQuestion::score("quality", "Rate", 1.0, 5.0)]
            )
            .is_err()
    );

    let bad_choice_srv =
        HttpDecisionInterpreter::new(&format!("{}/secret-invalid-choice", server.url()), None)
            .unwrap();
    let bad_choice_err = bad_choice_srv
        .evaluate(
            &DecisionInput::from_text("x"),
            &[DecisionQuestion::choice(
                "cat",
                "Pick",
                vec!["a".into(), "b".into()],
            )],
        )
        .unwrap_err()
        .to_string();
    assert!(
        !bad_choice_err.contains("SECRET_MODEL_BODY_LEAK"),
        "{bad_choice_err}"
    );

    let fail_srv = HttpDecisionInterpreter::new(&format!("{}/fail", server.url()), None).unwrap();
    let fail_err = fail_srv
        .evaluate(
            &DecisionInput::from_text("x"),
            &[DecisionQuestion::noul("clutter", "Clutter?")],
        )
        .unwrap_err()
        .to_string();
    assert!(!fail_err.contains("SECRET_TRIAGE_500_BODY"), "{fail_err}");
    assert!(!fail_err.contains(server.url()), "{fail_err}");

    server.join().unwrap();

    // 5. Redirects never followed, oversized responses (> 2 MiB) rejected.
    let target = spawn_mock_http_server(|_| panic!("followed redirect")).expect_requests(0);
    let location = target.url().to_owned();
    let redirect = spawn_mock_http_server(move |_| MockHttpResponse {
        location: Some(location.clone()),
        ..MockHttpResponse::status(307, "private")
    })
    .expect_requests(1);
    let redir_client = HttpDecisionInterpreter::new(redirect.url(), None).unwrap();
    assert!(
        redir_client
            .evaluate(
                &DecisionInput::from_text("x"),
                &[DecisionQuestion::noul("clutter", "Clutter?")]
            )
            .is_err()
    );
    redirect.join().unwrap();
    target.join().unwrap();

    let huge_server = spawn_mock_http_server(|_| {
        let mut body = String::with_capacity(3 * 1024 * 1024);
        body.push_str(r#"{"choices":[{"message":{"content":""#);
        for _ in 0..(2 * 1024 * 1024 + 4096) {
            body.push('a');
        }
        body.push_str(r#""}}]}"#);
        MockHttpResponse::status(200, body)
    })
    .expect_requests(1);
    let huge_client = HttpDecisionInterpreter::new(huge_server.url(), None).unwrap();
    assert!(
        huge_client
            .evaluate(
                &DecisionInput::from_text("x"),
                &[DecisionQuestion::noul("clutter", "Clutter?")]
            )
            .is_err()
    );
    huge_server.join().unwrap();

    // 6. Oversized image (> 4 MiB), non-image text file, invalid MIME, and Unix FIFO rejected before HTTP.
    let quiet =
        spawn_mock_http_server(|_| panic!("bad image must not send HTTP")).expect_requests(0);
    let quiet_client = HttpDecisionInterpreter::new(quiet.url(), None).unwrap();
    let q_one = [DecisionQuestion::noul("clutter", "Clutter?")];

    let oversized_img = tmp.path().join("huge.png");
    let f = fs::File::create(&oversized_img).unwrap();
    f.set_len(MAX_DECISION_IMAGE_BYTES as u64 + 1).unwrap();
    drop(f);
    assert!(
        quiet_client
            .evaluate(&DecisionInput::from_image_path(&oversized_img), &q_one)
            .is_err()
    );

    let fake_img = tmp.path().join("not_an_image.png");
    fs::write(&fake_img, b"this is actually /etc/passwd text").unwrap();
    assert!(
        quiet_client
            .evaluate(&DecisionInput::from_image_path(&fake_img), &q_one)
            .is_err()
    );

    assert!(
        quiet_client
            .evaluate(
                &DecisionInput::from_image_bytes(valid_png_1x1(), "image/svg+xml"),
                &q_one
            )
            .is_err()
    );
    // DecisionImage::Bytes with non-image bytes claiming image/png must be rejected before HTTP.
    assert!(
        quiet_client
            .evaluate(
                &DecisionInput::from_image_bytes(b"plain text not png".to_vec(), "image/png"),
                &q_one
            )
            .is_err()
    );

    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let fifo_path = tmp.path().join("img.fifo");
        let c_path = CString::new(fifo_path.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c_path.as_ptr(), 0o600) }, 0);
        assert!(
            quiet_client
                .evaluate(&DecisionInput::from_image_path(&fifo_path), &q_one)
                .is_err()
        );
    }
    quiet.join().unwrap();
}

#[test]
fn cli_http_triage_catalog_messages_persistence_and_mcp_serve() {
    let tmp = tempfile::tempdir().unwrap();
    let docs_dir = tmp.path().join("docs");
    fs::create_dir(&docs_dir).unwrap();
    fs::write(
        docs_dir.join("invoice.txt"),
        "Quarterly tax invoice #8841 due Friday",
    )
    .unwrap();
    fs::write(
        docs_dir.join("scratch.txt"),
        "random temporary debug log dump",
    )
    .unwrap();

    let messages_path = tmp.path().join("msgs.jsonl");
    fs::write(
        &messages_path,
        concat!(
            "{\"id\":\"m1\",\"text\":\"Urgent production alert: disk full\"}\n",
            "{\"id\":\"m2\",\"text\":\"Weekly cafeteria lunch menu\"}\n"
        ),
    )
    .unwrap();

    let server = spawn_mock_http_server(|req| {
        assert_eq!(req.path, "/v1/chat/completions");
        let body: Value = serde_json::from_str(&req.body).unwrap();
        let content = body["messages"][1]["content"].as_str().unwrap_or("");
        if content.contains("Urgent production alert") {
            MockHttpResponse::ok_json(&json!({
                "choices": [{"message": {"content": "{\"answers\":{\"urgent\":{\"probability\":0.96}}}"}}]
            }))
        } else if content.contains("cafeteria lunch") {
            MockHttpResponse::ok_json(&json!({
                "choices": [{"message": {"content": "{\"answers\":{\"urgent\":{\"probability\":0.05}}}"}}]
            }))
        } else if content.contains("Quarterly tax invoice") {
            MockHttpResponse::ok_json(&json!({
                "choices": [{"message": {"content": "{\"answers\":{\"important\":{\"probability\":0.94}}}"}}]
            }))
        } else {
            MockHttpResponse::ok_json(&json!({
                "choices": [{"message": {"content": "{\"answers\":{\"important\":{\"probability\":0.12}}}"}}]
            }))
        }
    })
    .expect_requests(8); // 2 msgs + 2 catalog (m1) + 2 catalog (m2) + 2 mcp triage

    // 1. Stateless `eidx triage --messages` using EIDX_TRIAGE_URL (ignoring HTTP_PROXY).
    let msg_out = success(
        eidx_isolated(tmp.path())
            .env("EIDX_TRIAGE_URL", server.url())
            .env("EIDX_TRIAGE_MODEL", "triage-v1")
            .env("HTTP_PROXY", "http://192.0.2.1:1")
            .args([
                "--no-semantic",
                "--no-rerank",
                "--json",
                "triage",
                "--messages",
                messages_path.to_str().unwrap(),
                "--question",
                "urgent",
                "--instructions",
                "Is this urgent?",
                "--expect",
                "yes",
            ]),
    );
    let msg_json: Value = serde_json::from_slice(&msg_out.stdout).unwrap();
    assert_eq!(msg_json["evaluated"], 2);
    assert_eq!(msg_json["selected"].as_array().unwrap().len(), 1);
    assert_eq!(msg_json["selected"][0]["id"], "m1");
    assert_eq!(
        msg_json["selected"][0]["decisions"][0]["model_id"],
        "http_triage:triage-v1"
    );

    // 2. Index docs and persist Decisions via `eidx triage --all` under `http_triage:triage-v1`.
    success(
        eidx_isolated(tmp.path())
            .args(["source", "add", "--name", "docs"])
            .arg(&docs_dir),
    );
    success(eidx_isolated(tmp.path()).args(["--no-semantic", "--no-rerank", "sync"]));

    let cat_out = success(eidx_isolated(tmp.path()).args([
        "--triage-url",
        server.url(),
        "--triage-model",
        "triage-v1",
        "--no-semantic",
        "--no-rerank",
        "--json",
        "triage",
        "--all",
        "--question",
        "important",
        "--instructions",
        "Is this an important financial record?",
        "--expect",
        "yes",
    ]));
    let cat_json: Value = serde_json::from_slice(&cat_out.stdout).unwrap();
    assert_eq!(cat_json["evaluated"], 2);
    assert_eq!(cat_json["selected"].as_array().unwrap().len(), 1);
    assert_eq!(
        cat_json["selected"][0]["matched"]["relative_path"],
        "invoice.txt"
    );

    // Persisted Decision is filterable in `eidx search --decision important=yes`.
    let dec_search = success(eidx_isolated(tmp.path()).args([
        "--no-semantic",
        "--no-rerank",
        "--json",
        "search",
        "invoice",
        "--decision",
        "important=yes",
    ]));
    let dec_hits: Value = serde_json::from_slice(&dec_search.stdout).unwrap();
    assert_eq!(dec_hits.as_array().unwrap().len(), 1);

    // 3. Re-running triage with a different `--triage-model` persists a separate `model_id` row.
    success(eidx_isolated(tmp.path()).args([
        "--triage-url",
        server.url(),
        "--triage-model",
        "triage-v2",
        "--no-semantic",
        "--no-rerank",
        "--json",
        "triage",
        "--all",
        "--question",
        "important",
        "--instructions",
        "Is this an important financial record?",
    ]));
    let conn = Connection::open(tmp.path().join("catalog.sqlite")).unwrap();
    let distinct_models: i64 = conn
        .query_row(
            "SELECT COUNT(DISTINCT model_name) FROM decisions",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(distinct_models, 2);

    // 4. `eidx mcp serve` uses `--triage-url` for the MCP `triage` tool.
    let mut mcp_child = eidx_isolated(tmp.path())
        .args([
            "--triage-url",
            server.url(),
            "--triage-model",
            "triage-mcp",
            "--no-semantic",
            "--no-rerank",
            "mcp",
            "serve",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    {
        let stdin = mcp_child.stdin.as_mut().unwrap();
        let reqs = [
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "triage",
                    "arguments": {
                        "messages": [
                            {"id": "a1", "text": "Urgent production alert: disk full"},
                            {"id": "a2", "text": "Weekly cafeteria lunch menu"}
                        ],
                        "question": "urgent",
                        "instructions": "Is this urgent?",
                        "kind": "noul",
                        "expected_outcome": "yes"
                    }
                }
            }),
        ];
        for r in reqs {
            writeln!(stdin, "{}", serde_json::to_string(&r).unwrap()).unwrap();
        }
    }
    let mcp_out = mcp_child.wait_with_output().unwrap();
    assert!(
        mcp_out.status.success(),
        "mcp serve failed: {}",
        String::from_utf8_lossy(&mcp_out.stderr)
    );
    let stdout_str = String::from_utf8(mcp_out.stdout).unwrap();
    let lines: Vec<Value> = stdout_str
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let triage_resp = lines.iter().find(|v| v["id"] == 2).unwrap();
    let content_text = triage_resp["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    let mcp_report: Value = serde_json::from_str(content_text).unwrap();
    assert_eq!(mcp_report["selected"][0]["id"], "a1");
    assert_eq!(
        mcp_report["selected"][0]["decisions"][0]["model_id"],
        "http_triage:triage-mcp"
    );

    server.join().unwrap();
}

#[test]
fn cli_triage_url_validation_doctor_redaction_mcp_setup_and_setup_dry_run() {
    let tmp = tempfile::tempdir().unwrap();

    // 1. Non-loopback URL, whitespace URL, and control-char model rejected BEFORE Catalog,
    //    without echoing the rejected URL or model in stderr.
    for args in [
        vec![
            "--triage-url",
            "http://192.0.2.4:8084/secret-triage",
            "status",
        ],
        vec!["--triage-url", "   ", "status"],
        vec![
            "--triage-url",
            "http://127.0.0.1:8084",
            "--triage-model",
            "bad\ntriage-secret",
            "status",
        ],
    ] {
        let bad = eidx_isolated(tmp.path()).args(&args).output().unwrap();
        assert!(!bad.status.success(), "expected failure for {args:?}");
        let err = String::from_utf8_lossy(&bad.stderr);
        assert!(!err.contains("192.0.2.4"), "leaked URL: {err}");
        assert!(!err.contains("secret-triage"), "leaked path: {err}");
        assert!(!err.contains("triage-secret"), "leaked model: {err}");
    }
    assert!(!tmp.path().join("catalog.sqlite").exists());

    // Doctor warns on trailing/leading control chars in EIDX_TRIAGE_MODEL even without URL.
    let doc_bad_m = success(
        eidx_isolated(tmp.path())
            .env("EIDX_TRIAGE_MODEL", "triage-1\n")
            .args(["--no-semantic", "--no-rerank", "--json", "doctor"]),
    );
    let bad_m_text = String::from_utf8(doc_bad_m.stdout).unwrap();
    assert!(!bad_m_text.contains("triage-1"), "{bad_m_text}");
    let bad_m_json: Value = serde_json::from_str(&bad_m_text).unwrap();
    let bad_m_check = bad_m_json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "triage_decision")
        .unwrap();
    assert_eq!(bad_m_check["status"], "warn", "{bad_m_check}");

    // Empty EIDX_TRIAGE_URL="" acts as unset.
    let empty_doc = success(
        eidx_isolated(tmp.path())
            .env("EIDX_TRIAGE_URL", "")
            .env("EIDX_TRIAGE_MODEL", "")
            .args(["--no-semantic", "--no-rerank", "--json", "doctor"]),
    );
    let empty_json: Value = serde_json::from_slice(&empty_doc.stdout).unwrap();
    let tri_off = empty_json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "triage_decision")
        .unwrap();
    assert_eq!(tri_off["status"], "ok");

    // 2. Doctor probes --triage-url, marks ollama_clef unused, NEVER touches Ollama when
    //    semantic search is off (or --semantic-url is set), and redacts URL & model.
    let unused_ollama =
        spawn_mock_http_server(|_| panic!("doctor must not probe Ollama when unused"))
            .expect_requests(0);
    let triage_srv = spawn_mock_http_server(|req| {
        assert_eq!(req.path, "/v1/chat/completions");
        let body: Value = serde_json::from_str(&req.body).unwrap();
        assert_eq!(body["model"], "secret-triage-tag");
        MockHttpResponse::ok_json(&json!({
            "choices": [{"message": {"content": "{\"answers\":{\"probe\":{\"probability\":0.9}}}"}}]
        }))
    })
    .expect_requests(1);

    let doc_ok = success(
        eidx_isolated(tmp.path())
            .env("EIDX_OLLAMA_URL", unused_ollama.url())
            .args([
                "--triage-url",
                triage_srv.url(),
                "--triage-model",
                "secret-triage-tag",
                "--no-semantic",
                "--no-rerank",
                "--json",
                "doctor",
            ]),
    );
    let doc_text = String::from_utf8(doc_ok.stdout).unwrap();
    assert!(!doc_text.contains(triage_srv.url()), "{doc_text}");
    assert!(!doc_text.contains("secret-triage-tag"), "{doc_text}");
    let doc_json: Value = serde_json::from_str(&doc_text).unwrap();
    let checks = doc_json["checks"].as_array().unwrap();
    let ollama_clef = checks.iter().find(|c| c["name"] == "ollama_clef").unwrap();
    assert_eq!(ollama_clef["status"], "ok", "{ollama_clef}");
    let tri = checks
        .iter()
        .find(|c| c["name"] == "triage_decision")
        .unwrap();
    assert_eq!(tri["status"], "ok", "{tri}");
    assert_eq!(tri["detail"], "local HTTP triage decision ready");

    // Trailing newline in --triage-model with live --triage-url must warn without hitting server.
    let doc_nl = success(
        eidx_isolated(tmp.path())
            .env("EIDX_OLLAMA_URL", unused_ollama.url())
            .args([
                "--triage-url",
                triage_srv.url(),
                "--triage-model",
                "secret-triage-tag\n",
                "--no-semantic",
                "--no-rerank",
                "--json",
                "doctor",
            ]),
    );
    let nl_json: Value = serde_json::from_slice(&doc_nl.stdout).unwrap();
    let nl_check = nl_json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "triage_decision")
        .unwrap();
    assert_eq!(nl_check["status"], "warn", "{nl_check}");
    triage_srv.join().unwrap();
    unused_ollama.join().unwrap();

    // 3. Doctor warns on bad/unreachable --triage-url without leaking URL or model.
    let doc_warn = success(eidx_isolated(tmp.path()).args([
        "--triage-url",
        "http://192.0.2.88:8084/secret",
        "--triage-model",
        "secret-triage-tag",
        "--no-semantic",
        "--no-rerank",
        "--json",
        "doctor",
    ]));
    let warn_text = String::from_utf8(doc_warn.stdout).unwrap();
    assert!(!warn_text.contains("192.0.2.88"), "{warn_text}");
    assert!(!warn_text.contains("secret-triage-tag"), "{warn_text}");
    let warn_json: Value = serde_json::from_str(&warn_text).unwrap();
    let tri_warn = warn_json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "triage_decision")
        .unwrap();
    assert_eq!(tri_warn["status"], "warn", "{tri_warn}");

    // 4. `eidx mcp setup` forwards --triage-url and --triage-model=<model> and suppresses --clef-model.
    let mcp_setup = success(eidx_isolated(tmp.path()).args([
        "--triage-url",
        "http://127.0.0.1:8084",
        "--triage-model",
        "qwen-triage",
        "--clef-model",
        "clef",
        "--no-semantic",
        "--no-rerank",
        "--json",
        "mcp",
        "setup",
    ]));
    let mcp_json: Value = serde_json::from_slice(&mcp_setup.stdout).unwrap();
    let mcp_args: Vec<&str> = mcp_json["mcpServers"]["everyindex"]["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(mcp_args.contains(&"--triage-url"), "{mcp_args:?}");
    assert!(mcp_args.contains(&"http://127.0.0.1:8084"), "{mcp_args:?}");
    assert!(
        mcp_args.contains(&"--triage-model=qwen-triage"),
        "{mcp_args:?}"
    );
    assert!(!mcp_args.contains(&"--clef-model"), "{mcp_args:?}");

    // Background Sync (`systemd print` / `launchd print`) omits triage flags.
    for sub in [["systemd", "print"], ["launchd", "print"]] {
        let out = success(
            eidx_isolated(tmp.path())
                .args([
                    "--triage-url",
                    "http://127.0.0.1:8084",
                    "--triage-model",
                    "qwen-triage",
                    "--no-semantic",
                    "--no-rerank",
                    "--json",
                ])
                .args(sub),
        );
        let j: Value = serde_json::from_slice(&out.stdout).unwrap();
        let args: Vec<&str> = j["program_arguments"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert!(!args.contains(&"--triage-url"), "{sub:?}: {args:?}");
        assert!(
            !args.iter().any(|a| a.starts_with("--triage-model")),
            "{sub:?}: {args:?}"
        );
    }

    // 5. `eidx setup --dry-run --json` makes zero HTTP requests and redacts URL & model.
    let quiet_server = spawn_mock_http_server(|req| {
        panic!(
            "setup --dry-run must not send HTTP requests: {:?}",
            req.path
        );
    })
    .expect_requests(0);
    let setup_out = success(eidx_isolated(tmp.path()).args([
        "--triage-url",
        quiet_server.url(),
        "--triage-model",
        "secret-setup-triage",
        "--no-semantic",
        "--no-rerank",
        "--json",
        "setup",
        "--dry-run",
    ]));
    let setup_stdout = String::from_utf8(setup_out.stdout).unwrap();
    assert!(!setup_stdout.contains(quiet_server.url()), "{setup_stdout}");
    assert!(
        !setup_stdout.contains("secret-setup-triage"),
        "{setup_stdout}"
    );
    quiet_server.join().unwrap();
}

#[test]
fn cli_http_triage_image_choice_score_peek_mcp_persist_systemone_and_doctor_semantic_combo() {
    let tmp = tempfile::tempdir().unwrap();
    let media_dir = tmp.path().join("media");
    fs::create_dir(&media_dir).unwrap();
    let img_path = media_dir.join("receipt_scan.png");
    fs::write(&img_path, valid_png_1x1()).unwrap();

    success(
        eidx_isolated(tmp.path())
            .args(["source", "add", "--name", "media"])
            .arg(&media_dir),
    );
    success(eidx_isolated(tmp.path()).args(["--no-semantic", "--no-rerank", "sync"]));

    let srv = spawn_mock_http_server(|req| {
        let body: Value = serde_json::from_str(&req.body).unwrap();
        match req.path.as_str() {
            "/v1/chat/completions" => {
                let sys = body["messages"][0]["content"].as_str().unwrap_or("");
                let user_content = &body["messages"][1]["content"];
                // Verify real Catalog::triage attached the PNG as an image_url data URL!
                let parts = user_content
                    .as_array()
                    .expect("Catalog::triage must attach image_url part for PNG Item");
                assert!(
                    parts.iter().any(|p| p["type"] == "image_url"
                        && p["image_url"]["url"]
                            .as_str()
                            .is_some_and(|u| u.starts_with("data:image/"))),
                    "missing image_url data URL: {parts:?}"
                );
                if sys.contains("\"bucket\"") {
                    MockHttpResponse::ok_json(&json!({
                        "choices": [{"message": {"content": "{\"answers\":{\"bucket\":{\"choice\":\"receipt\",\"confidence\":0.91,\"probabilities\":null}}}"}}]
                    }))
                } else if sys.contains("\"clarity\"") {
                    MockHttpResponse::ok_json(&json!({
                        "choices": [{"message": {"content": "{\"answers\":{\"clarity\":{\"score\":4.5,\"confidence\":0.85}}}"}}]
                    }))
                } else {
                    MockHttpResponse::ok_json(&json!({
                        "choices": [{"message": {"content": "{\"answers\":{\"mcp_flag\":{\"probability\":0.88}}}"}}]
                    }))
                }
            }
            "/proxy/v1/systemone" => {
                assert_eq!(body["questions"]["keep"]["type"], "noul");
                MockHttpResponse::ok_json(&json!({
                    "answers": {"keep": {"noul": 0.93}}
                }))
            }
            "/err500" => MockHttpResponse::status(500, "CLI_SECRET_500_BODY"),
            other => panic!("unexpected path: {other}"),
        }
    })
    .expect_requests(5);

    // 1. CLI `--kind choice` over PNG Item (exercising Catalog::triage -> DecisionImage::Bytes).
    let choice_out = success(eidx_isolated(tmp.path()).args([
        "--triage-url",
        srv.url(),
        "--triage-model",
        "vl-choice",
        "--no-semantic",
        "--no-rerank",
        "--json",
        "triage",
        "--all",
        "--question",
        "bucket",
        "--instructions",
        "Classify image",
        "--kind",
        "choice",
        "--option",
        "receipt",
        "--option",
        "photo",
    ]));
    let choice_json: Value = serde_json::from_slice(&choice_out.stdout).unwrap();
    let img_locator = choice_json["selected"][0]["matched"]["locator"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        choice_json["selected"][0]["decisions"][0]["outcome"],
        "receipt"
    );

    // 2. CLI `--kind score` over same PNG Item.
    let score_out = success(eidx_isolated(tmp.path()).args([
        "--triage-url",
        srv.url(),
        "--triage-model",
        "vl-score",
        "--no-semantic",
        "--no-rerank",
        "--json",
        "triage",
        "--all",
        "--question",
        "clarity",
        "--instructions",
        "Score clarity 1..5",
        "--kind",
        "score",
        "--min",
        "1",
        "--max",
        "5",
    ]));
    let score_json: Value = serde_json::from_slice(&score_out.stdout).unwrap();
    assert_eq!(score_json["selected"][0]["decisions"][0]["score"], 4.5);

    // 3. CLI via reverse-proxy `/proxy/v1/systemone` suffix route.
    let sys1_out = success(eidx_isolated(tmp.path()).args([
        "--triage-url",
        &format!("{}/proxy/v1/systemone", srv.url()),
        "--triage-model",
        "clef-proxy",
        "--no-semantic",
        "--no-rerank",
        "--json",
        "triage",
        "--all",
        "--question",
        "keep",
        "--instructions",
        "Keep this?",
    ]));
    let sys1_json: Value = serde_json::from_slice(&sys1_out.stdout).unwrap();
    assert_eq!(sys1_json["selected"][0]["decisions"][0]["outcome"], "yes");
    assert_eq!(
        sys1_json["selected"][0]["decisions"][0]["model_id"],
        "http_triage:clef-proxy"
    );

    // 4. MCP `triage` on Catalog candidates with `persist: true`.
    let mut mcp_child = eidx_isolated(tmp.path())
        .args([
            "--triage-url",
            srv.url(),
            "--triage-model",
            "vl-mcp",
            "--no-semantic",
            "--no-rerank",
            "mcp",
            "serve",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = mcp_child.stdin.as_mut().unwrap();
        for r in [
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "initialize",
                "params": {"protocolVersion": "2024-11-05", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "tools/call",
                "params": {
                    "name": "triage",
                    "arguments": {
                        "all": true,
                        "question": "mcp_flag",
                        "instructions": "Flag it?",
                        "kind": "noul",
                        "persist": true
                    }
                }
            }),
        ] {
            writeln!(stdin, "{}", serde_json::to_string(&r).unwrap()).unwrap();
        }
    }
    let mcp_out = mcp_child.wait_with_output().unwrap();
    assert!(mcp_out.status.success());

    // 5. `eidx peek --decisions --json` exposes all persisted `http_triage:<model>` Decisions.
    let peek_out = success(eidx_isolated(tmp.path()).args([
        "--no-semantic",
        "--no-rerank",
        "--json",
        "peek",
        "--decisions",
        "--",
        &img_locator,
    ]));
    let peek_json: Value = serde_json::from_slice(&peek_out.stdout).unwrap();
    let models: Vec<&str> = peek_json["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["model_id"].as_str().unwrap())
        .collect();
    assert!(models.contains(&"http_triage:vl-choice"), "{models:?}");
    assert!(models.contains(&"http_triage:vl-score"), "{models:?}");
    assert!(models.contains(&"http_triage:clef-proxy"), "{models:?}");
    assert!(models.contains(&"http_triage:vl-mcp"), "{models:?}");

    // 6. CLI `eidx triage` HTTP 500 redacts URL and response body from stderr.
    let err500 = eidx_isolated(tmp.path())
        .args([
            "--triage-url",
            &format!("{}/err500", srv.url()),
            "--no-semantic",
            "--no-rerank",
            "triage",
            "--all",
            "--question",
            "fail_q",
            "--instructions",
            "Fail?",
        ])
        .output()
        .unwrap();
    let err_out = format!(
        "{}\n{}",
        String::from_utf8_lossy(&err500.stdout),
        String::from_utf8_lossy(&err500.stderr)
    );
    assert!(!err_out.contains("CLI_SECRET_500_BODY"), "{err_out}");
    assert!(!err_out.contains(srv.url()), "{err_out}");
    srv.join().unwrap();

    // 7. `doctor` with BOTH `--semantic-url` (semantic ON) and `--triage-url` never touches Ollama.
    let unused_ollama =
        spawn_mock_http_server(|_| panic!("Ollama must not be probed when both URLs are set"))
            .expect_requests(0);
    let combo_srv = spawn_mock_http_server(|req| match req.path.as_str() {
        "/v1/embeddings" => MockHttpResponse::ok_json(&json!({
            "data": [{"index": 0, "embedding": vec![0.1_f32; 1024]}]
        })),
        "/v1/chat/completions" => MockHttpResponse::ok_json(&json!({
            "choices": [{"message": {"content": "{\"answers\":{\"probe\":{\"probability\":0.9}}}"}}]
        })),
        other => panic!("unexpected path: {other}"),
    })
    .expect_requests(2);

    let combo_doc = success(
        eidx_isolated(tmp.path())
            .env("EIDX_OLLAMA_URL", unused_ollama.url())
            .args([
                "--semantic-url",
                combo_srv.url(),
                "--triage-url",
                combo_srv.url(),
                "--no-rerank",
                "--json",
                "doctor",
            ]),
    );
    let combo_json: Value = serde_json::from_slice(&combo_doc.stdout).unwrap();
    let checks = combo_json["checks"].as_array().unwrap();
    assert_eq!(
        checks.iter().find(|c| c["name"] == "ollama_clef").unwrap()["status"],
        "ok"
    );
    assert_eq!(
        checks
            .iter()
            .find(|c| c["name"] == "triage_decision")
            .unwrap()["status"],
        "ok"
    );
    assert_eq!(
        checks
            .iter()
            .find(|c| c["name"] == "semantic_search")
            .unwrap()["status"],
        "ok"
    );
    combo_srv.join().unwrap();
    unused_ollama.join().unwrap();
}
