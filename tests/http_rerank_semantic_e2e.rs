//! Synthetic loopback servers only. No model downloads or live helpers.
mod common;

use common::{MockHttpResponse, spawn_mock_http_server};
use everyindex::interpreter::{HttpRerankInterpreter, RerankInterpreter};
use serde_json::{Value, json};

#[test]
fn rerank_restores_input_order_for_both_wire_formats() {
    let server = spawn_mock_http_server(|req| {
        assert_eq!(req.method, "POST");
        let body: Value = serde_json::from_str(&req.body).unwrap();
        match req.path.as_str() {
            "/v1/rerank" => {
                assert_eq!(body, json!({"model":"local", "query":"find", "documents":["a","b"]}));
                MockHttpResponse::ok_json(&json!({"results":[{"index":1,"relevance_score":0.91},{"index":0,"score":0.1}]}))
            }
            "/rerank" => {
                assert_eq!(body, json!({"query":"find","texts":["a","b"]}));
                MockHttpResponse::ok_json(&json!([{"index":1,"score":2.0},{"index":0,"score":0.0}]))
            }
            _ => panic!("unexpected endpoint"),
        }
    }).expect_requests(2);
    let docs = ["a".to_owned(), "b".to_owned()];
    let client = HttpRerankInterpreter::new(server.url(), Some("local")).unwrap();
    assert_eq!(client.rerank("find", &docs).unwrap(), [0.1, 0.91]);
    let tei = HttpRerankInterpreter::new(&format!("{}/rerank", server.url()), None).unwrap();
    let scores = tei.rerank("find", &docs).unwrap();
    assert_eq!(scores[0], 0.5);
    assert!((scores[1] - 0.880797).abs() < 1e-6);
    server.join().unwrap();
}

use everyindex::interpreter::{
    OpenAiTextEmbeddingInterpreter, TEXT_EMBEDDING_DIM, TextEmbeddingInterpreter,
};

fn vector(axis: usize) -> Vec<f32> {
    let mut v = vec![0.0; TEXT_EMBEDDING_DIM];
    v[axis] = 3.0;
    v
}

#[test]
fn embedding_batches_normalize_and_restore_indices_and_only_instruct_qwen_queries() {
    let server = spawn_mock_http_server(|req| {
        assert_eq!(req.path, "/v1/embeddings");
        let body: Value = serde_json::from_str(&req.body).unwrap();
        let input = body["input"].as_array().unwrap();
        assert!(input.len() <= 16);
        if body["model"] == "local" {
            assert_eq!(input, &["hello"]);
        } else if input[0].as_str().unwrap().parse::<usize>().is_err() {
            assert_eq!(input, &["Instruct: Retrieve the personal document that matches this description\nQuery:hello"]);
        }
        let data:Vec<_> = input.iter().enumerate().rev().map(|(index, text)| {
            let axis = text.as_str().unwrap().parse().unwrap_or(0);
            json!({"index":index, "embedding":vector(axis)})
        }).collect();
        MockHttpResponse::ok_json(&json!({"data":data}))
    }).expect_requests(4);
    let qwen =
        OpenAiTextEmbeddingInterpreter::new(server.url(), "Qwen/Qwen3-Embedding-0.6B").unwrap();
    let inputs: Vec<_> = (0..17).map(|i| i.to_string()).collect();
    let vectors = qwen.embed_documents(&inputs).unwrap();
    assert_eq!(vectors.len(), 17);
    for (i, v) in vectors.iter().enumerate() {
        assert_eq!(v[i], 1.0);
    }
    qwen.embed_query("hello").unwrap();
    let plain = OpenAiTextEmbeddingInterpreter::new(server.url(), "local").unwrap();
    plain.embed_query("hello").unwrap();
    server.join().unwrap();
}

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn eidx(home: &Path) -> Command {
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
        "{:?}: {}",
        cmd,
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn notes() -> tempfile::TempDir {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("notes");
    fs::create_dir(&dir).unwrap();
    fs::write(
        dir.join("a.txt"),
        "orchard budget apple invoice for the entire summer",
    )
    .unwrap();
    fs::write(
        dir.join("b.txt"),
        "orchard budget preferred receipt for the new greenhouse building",
    )
    .unwrap();
    success(eidx(tmp.path()).args(["source", "add"]).arg(dir));
    tmp
}

#[test]
fn sync_stores_only_compatible_vectors_and_search_degrades_when_down() {
    let tmp = notes();
    let server = spawn_mock_http_server(|req| {
        assert_eq!(req.path, "/custom/embed");
        let body: Value = serde_json::from_str(&req.body).unwrap();
        let data: Vec<_> = body["input"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .rev()
            .map(|(index, text)| {
                let text = text.as_str().unwrap();
                let axis = usize::from(text.contains("greenhouse") || text == "glasshouse");
                let embedding = if body["model"] == "bad" {
                    vec![1.0]
                } else {
                    vector(axis)
                };
                json!({"index":index,"embedding":embedding})
            })
            .collect();
        MockHttpResponse::ok_json(&json!({"data":data}))
    });
    let url = format!("{}/custom/embed", server.url());
    let run = |model: &str, args: &[&str]| {
        success(
            eidx(tmp.path())
                .args([
                    "--no-rerank",
                    "--semantic-url",
                    &url,
                    "--semantic-model",
                    model,
                ])
                .args(args),
        )
    };
    run("local", &["sync"]);
    let stored = || {
        rusqlite::Connection::open(tmp.path().join("catalog.sqlite"))
            .unwrap()
            .query_row(
                "SELECT count(*), min(interpreter_name), min(interpreter_version) FROM text_chunks",
                [],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                },
            )
            .unwrap()
    };
    let before = stored();
    assert_eq!(before.0, 4);
    assert_eq!(before.1, "openai_embed");
    let result: Value =
        serde_json::from_slice(&run("local", &["search", "glasshouse", "--json"]).stdout).unwrap();
    assert_eq!(result[0]["relative_path"], "b.txt");
    assert_eq!(result[0]["interpretation_kind"], "semantic");
    let bad = run("bad", &["sync", "--no-scan"]);
    assert!(String::from_utf8_lossy(&bad.stderr).contains("1024"));
    assert_eq!(stored(), before);
    run("new-model", &["sync", "--no-scan"]);
    assert_ne!(stored().2, before.2);
    server.join().unwrap();
    let out = run("new-model", &["search", "invoice"]);
    assert!(String::from_utf8_lossy(&out.stdout).contains("a.txt"));
    let skipped = run("new-model", &["sync"]);
    assert!(String::from_utf8_lossy(&skipped.stderr).contains("semantic search skipped"));
}

#[test]
fn http_reranking_changes_order_but_unavailable_or_slow_servers_preserve_matches() {
    let tmp = notes();
    let run = |url: &str| {
        let out = success(eidx(tmp.path()).env("EIDX_RERANK_URL", url).args([
            "--no-semantic",
            "search",
            "orchard budget",
            "--json",
        ]));
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    success(eidx(tmp.path()).args(["--no-semantic", "--no-rerank", "sync"]));
    let base: Value = serde_json::from_slice(
        &success(eidx(tmp.path()).args([
            "--no-semantic",
            "--no-rerank",
            "search",
            "orchard budget",
            "--json",
        ]))
        .stdout,
    )
    .unwrap();
    let server = spawn_mock_http_server(|req| {
        let body: Value = serde_json::from_str(&req.body).unwrap();
        assert!(body.get("model").is_none());
        assert_eq!(body["documents"].as_array().unwrap().len(), 2);
        MockHttpResponse::ok_json(
            &json!({"results":[{"index":1,"score":0.99},{"index":0,"score":0.01}]}),
        )
    })
    .expect_requests(1);
    let url = server.url().to_owned();
    assert_eq!(run(&url)[0]["item_id"], base[1]["item_id"]);
    server.join().unwrap();
    assert_eq!(run(&url), base);
    let slow = spawn_mock_http_server(|_| {
        std::thread::sleep(std::time::Duration::from_millis(3500));
        MockHttpResponse::ok_json(&json!([{"index":0,"score":0.01},{"index":1,"score":0.99}]))
    })
    .expect_requests(1);
    assert_eq!(run(slow.url()), base);
    slow.join().unwrap();
}

#[test]
fn generated_configs_keep_http_settings_and_sync_and_fetch_never_call_mlx() {
    let tmp = notes();
    let home = tmp.path();
    let server = spawn_mock_http_server(|_| panic!("unexpected model call")).expect_requests(0);
    let helper = home.join("rerank.py");
    fs::write(&helper, "").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let uv = home.join("uv");
        fs::write(&uv, "#!/bin/sh\necho called > \"$HOME/called\"\nexit 1\n").unwrap();
        fs::set_permissions(&uv, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let configured = || {
        let mut cmd = eidx(home);
        cmd.env("EIDX_RERANK_HELPER", &helper)
            .env("EIDX_SEMANTIC_URL", server.url())
            .env("EIDX_RERANK_MODEL", "rank-private")
            .args([
                "--rerank-url",
                server.url(),
                "--semantic-model",
                "embed-private",
            ]);
        cmd
    };
    let json: Value =
        serde_json::from_slice(&success(configured().args(["mcp", "setup", "--json"])).stdout)
            .unwrap();
    let args = json["mcpServers"]["everyindex"]["args"].as_array().unwrap();
    let plist = String::from_utf8(success(configured().args(["launchd", "print"])).stdout).unwrap();
    for (key, value) in [
        ("--rerank-url", server.url()),
        ("--semantic-url", server.url()),
        ("--semantic-model", "embed-private"),
        ("--rerank-model", "rank-private"),
    ] {
        assert!(
            args.windows(2)
                .any(|pair| pair[0] == key && pair[1] == value),
            "{args:?}"
        );
        assert!(plist.contains(key) && plist.contains(value), "{plist}");
    }
    let fetch = success(configured().arg("fetch-rerank-model"));
    assert!(String::from_utf8_lossy(&fetch.stdout).contains("HTTP"));
    let sync = success(configured().args(["--no-semantic", "sync"]));
    assert!(!String::from_utf8_lossy(&sync.stderr).contains("download"));
    assert!(!home.join("called").exists());
    let dry = success(configured().args(["setup", "--dry-run", "--json"]));
    assert!(!String::from_utf8_lossy(&dry.stdout).contains("private"));
    assert!(!String::from_utf8_lossy(&dry.stdout).contains(server.url()));
    server.join().unwrap();
}

#[test]
fn doctor_probes_only_enabled_loopback_models_and_redacts_configuration() {
    let tmp = tempfile::tempdir().unwrap();
    let server = spawn_mock_http_server(|req| {
        let body: Value = serde_json::from_str(&req.body).unwrap();
        assert_eq!(body["model"], "private-model");
        match req.path.as_str() {
            "/v1/rerank" => {
                MockHttpResponse::ok_json(&json!({"results":[{"index":0,"score":0.7}]}))
            }
            "/v1/embeddings" => {
                MockHttpResponse::ok_json(&json!({"data":[{"index":0,"embedding":vector(0)}]}))
            }
            _ => panic!("unexpected route"),
        }
    })
    .expect_requests(2);
    let report = |url: &str, disabled: bool| {
        let mut cmd = eidx(tmp.path());
        cmd.args([
            "--semantic-url",
            url,
            "--rerank-url",
            url,
            "--semantic-model",
            "private-model",
            "--rerank-model",
            "private-model",
            "doctor",
            "--json",
        ]);
        if disabled {
            cmd.args(["--no-rerank", "--no-semantic"]);
        }
        let out = success(&mut cmd);
        for stream in [&out.stdout, &out.stderr] {
            let text = String::from_utf8_lossy(stream);
            for private in ["private-model", "http://", "127.0.0.1", "private-host"] {
                assert!(!text.contains(private), "{text}");
            }
        }
        let json: Value = serde_json::from_slice(&out.stdout).unwrap();
        json["checks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| (c["name"].as_str().unwrap().to_owned(), c.clone()))
            .collect::<Value>()
    };
    let url = server.url().to_owned();
    let ready = report(&url, false);
    for name in ["rerank_helper", "rerank_model", "semantic_search"] {
        assert_eq!(ready[name]["status"], "ok", "{name}: {}", ready[name]);
        assert!(ready[name]["detail"].as_str().unwrap().contains("HTTP"));
    }
    report(&url, true);
    server.join().unwrap();
    for endpoint in [&url, "http://private-host.invalid"] {
        let down = report(endpoint, false);
        for name in ["rerank_model", "semantic_search"] {
            assert_eq!(down[name]["status"], "warn");
        }
    }
    assert!(!tmp.path().join("catalog.sqlite").exists());
}

#[test]
fn invalid_endpoints_fail_before_catalog_access_and_redirects_never_replay_inputs() {
    let tmp = tempfile::tempdir().unwrap();
    for url in [
        "http://private-host.invalid",
        "ftp://localhost",
        "http://127.0.0.1@192.0.2.1",
    ] {
        assert!(HttpRerankInterpreter::new(url, None).is_err());
        assert!(OpenAiTextEmbeddingInterpreter::new(url, "local").is_err());
        for flag in ["--rerank-url", "--semantic-url"] {
            let out = eidx(tmp.path()).args([flag, url, "sync"]).output().unwrap();
            let error = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success() && error.contains("loopback") && error.contains(flag));
            assert!(!error.contains(url));
        }
    }
    assert!(!tmp.path().join("catalog.sqlite").exists());

    let target = spawn_mock_http_server(|_| panic!("followed redirect")).expect_requests(0);
    let location = target.url().to_owned();
    let redirect = spawn_mock_http_server(move |_| MockHttpResponse {
        location: Some(location.clone()),
        ..MockHttpResponse::status(307, "private")
    })
    .expect_requests(2);
    let rank = HttpRerankInterpreter::new(redirect.url(), None).unwrap();
    assert!(rank.rerank("private", &["input".into()]).is_err());
    let embed = OpenAiTextEmbeddingInterpreter::new(redirect.url(), "local").unwrap();
    assert!(embed.embed_query("private").is_err());
    redirect.join().unwrap();
    target.join().unwrap();
}

#[test]
fn rejects_malformed_scores_vectors_and_oversized_responses() {
    for body in [
        r#"[{"index":0,"score":0},{"index":0,"score":1}]"#.into(),
        r#"[{"index":0,"score":0},{"index":2,"score":1}]"#.into(),
        r#"[{"index":0,"score":0}]"#.into(),
        r#"[{"index":0,"score":NaN},{"index":1,"score":1}]"#.into(),
        r#"[{"index":0,"score":1e999},{"index":1,"score":1}]"#.into(),
        r#"[{"index":0},{"index":1,"score":1}]"#.into(),
        format!(
            r#"[{{"index":0,"score":0}},{{"index":1,"score":1}}]{}"#,
            " ".repeat(1024 * 1024)
        ),
    ] {
        let server = spawn_mock_http_server(move |_| MockHttpResponse::status(200, body.clone()))
            .expect_requests(1);
        let rank = HttpRerankInterpreter::new(server.url(), None).unwrap();
        assert!(rank.rerank("find", &["a".into(), "b".into()]).is_err());
        server.join().unwrap();
    }
    for data in [
        json!([{"index":0,"embedding":vector(0)},{"index":0,"embedding":vector(1)}]),
        json!([{"index":1,"embedding":vector(0)},{"index":2,"embedding":vector(1)}]),
        json!([{"index":0,"embedding":vector(0)}]),
        json!([{"index":0,"embedding":vector(0)},{"index":1,"embedding":vec![1e100;1024]}]),
        json!([{"index":0,"embedding":vector(0)},{"index":1,"embedding":vec![0;1024]}]),
    ] {
        let server =
            spawn_mock_http_server(move |_| MockHttpResponse::ok_json(&json!({"data":data})))
                .expect_requests(1);
        let embed = OpenAiTextEmbeddingInterpreter::new(server.url(), "test").unwrap();
        assert!(embed.embed_documents(&["a".into(), "b".into()]).is_err());
        server.join().unwrap();
    }
}

#[test]
fn mcp_recovers_after_a_bad_response_and_ignores_proxy_settings_and_command() {
    use std::{
        io::Write,
        process::Stdio,
        sync::atomic::{AtomicUsize, Ordering},
    };
    let tmp = notes();
    success(eidx(tmp.path()).args(["--no-semantic", "--no-rerank", "sync"]));
    let proxy = spawn_mock_http_server(|_| panic!("sent inputs to proxy")).expect_requests(0);
    let requests = AtomicUsize::new(0);
    let server = spawn_mock_http_server(move |_| {
        if requests.fetch_add(1, Ordering::SeqCst) == 0 {
            MockHttpResponse::status(503, "private-error")
        } else {
            MockHttpResponse::ok_json(
                &json!({"results":[{"index":0,"score":0.01},{"index":1,"score":0.99}]}),
            )
        }
    })
    .expect_requests(2);
    let mut child = eidx(tmp.path())
        .env("HTTP_PROXY", proxy.url())
        .env("http_proxy", proxy.url())
        .env("EIDX_RERANK_CMD", "unavailable-command")
        .args([
            "--no-semantic",
            "--rerank-url",
            &server.url().replace("127.0.0.1", "localhost"),
            "mcp",
            "serve",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for id in 1..=2 {
        writeln!(stdin,"{}",json!({"jsonrpc":"2.0","id":id,"method":"tools/call","params":{"name":"search","arguments":{"query":"orchard budget"}}})).unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(!String::from_utf8_lossy(&out.stderr).contains("private-error"));
    let results: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| {
            let response: Value = serde_json::from_str(line).unwrap();
            serde_json::from_str(response["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap()
        })
        .collect();
    assert_eq!(results.len(), 2);
    assert_eq!(
        results[0]["matches"][1]["item_id"],
        results[1]["matches"][0]["item_id"]
    );
    server.join().unwrap();
    proxy.join().unwrap();
}

#[test]
fn empty_env_vars_act_as_unset_and_dual_score_fields_validate_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    // Empty env vars must not break unrelated CLI commands or emit empty `--rerank-model`.
    let out = eidx(tmp.path())
        .env("EIDX_RERANK_URL", "")
        .env("EIDX_RERANK_MODEL", "")
        .env("EIDX_SEMANTIC_URL", "")
        .env("EIDX_SEMANTIC_MODEL", "")
        .args(["mcp", "setup", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let setup: Value = serde_json::from_slice(&out.stdout).unwrap();
    let args = setup["mcpServers"]["everyindex"]["args"]
        .as_array()
        .unwrap();
    assert!(!args.iter().any(|a| a == "--rerank-url"
        || a == "--rerank-model"
        || a == "--semantic-url"
        || a == "--semantic-model"));

    // A proxy returning both `relevance_score` and `score` succeeds when they agree and fails
    // when they disagree; an empty model string omits `"model"` from the request JSON.
    let agree = spawn_mock_http_server(|req| {
        let body: Value = serde_json::from_str(&req.body).unwrap();
        assert!(body.get("model").is_none(), "empty model should be omitted");
        MockHttpResponse::ok_json(
            &json!({"results":[{"index":0,"relevance_score":0.8,"score":0.8}]}),
        )
    })
    .expect_requests(1);
    let rank = HttpRerankInterpreter::new(agree.url(), Some("  ")).unwrap();
    assert_eq!(rank.rerank("q", &["doc".into()]).unwrap(), vec![0.8]);
    agree.join().unwrap();

    let disagree = spawn_mock_http_server(|_| {
        MockHttpResponse::ok_json(
            &json!({"results":[{"index":0,"relevance_score":0.8,"score":0.2}]}),
        )
    })
    .expect_requests(1);
    let rank = HttpRerankInterpreter::new(disagree.url(), None).unwrap();
    assert!(rank.rerank("q", &["doc".into()]).is_err());
    disagree.join().unwrap();
}
