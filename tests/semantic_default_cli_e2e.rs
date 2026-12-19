//! Semantic search is on by default (ADR 0012 amendment, 2026-12-08): the CLI embeds stored
//! text when Ollama serves the model, skips the step with one note when it does not, and
//! `--no-semantic` / `EIDX_SEMANTIC=0` turn it off. Every test points `--ollama-url` at a mock
//! or a closed port, so none of them touches a local Ollama.

mod common;

use everyindex::interpreter::TEXT_EMBEDDING_DIM;
use rusqlite::Connection;
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};
use tempfile::TempDir;

/// `eidx` with the test-wide `EIDX_SEMANTIC=0` removed, so the default applies.
fn eidx_default(catalog: &Path, ollama_url: &str, args: &[&str]) -> Output {
    Command::new(common::eidx_bin_path())
        .env_remove("EIDX_SEMANTIC")
        .env_remove("EIDX_SEMANTIC_URL")
        .env_remove("EIDX_SEMANTIC_MODEL")
        .env_remove("EIDX_RERANK_URL")
        .env_remove("EIDX_RERANK_MODEL")
        .env("EIDX_RERANK", "0")
        .args([
            "--catalog",
            catalog.to_str().unwrap(),
            "--ollama-url",
            ollama_url,
        ])
        .args(args)
        .output()
        .unwrap()
}

fn text_source(tmp: &TempDir) -> std::path::PathBuf {
    let dir = tmp.path().join("notes");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("rent.txt"),
        "the quarterly invoice for server rental",
    )
    .unwrap();
    dir
}

fn add_source(catalog: &Path, url: &str, dir: &Path) {
    let out = eidx_default(
        catalog,
        url,
        &["source", "add", dir.to_str().unwrap(), "--name", "notes"],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn chunk_rows(catalog: &Path) -> i64 {
    Connection::open(catalog)
        .unwrap()
        .query_row("SELECT COUNT(*) FROM text_chunks", [], |r| r.get(0))
        .unwrap()
}

/// A URL nothing listens on: bind an ephemeral port, then release it.
fn closed_url() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    format!("http://127.0.0.1:{port}")
}

fn embed_server() -> common::MockHttpServer {
    common::spawn_mock_http_server(|req| {
        let body: Value = serde_json::from_str(&req.body).unwrap();
        let n = body["input"].as_array().map_or(0, Vec::len);
        let mut v = vec![0.0f32; TEXT_EMBEDDING_DIM];
        v[0] = 1.0;
        common::MockHttpResponse::ok_json(&serde_json::json!({ "embeddings": vec![v; n] }))
    })
}

#[test]
fn sync_embeds_by_default_and_no_semantic_turns_it_off() {
    let tmp = TempDir::new().unwrap();
    let dir = text_source(&tmp);
    let server = embed_server();

    let off = tmp.path().join("off.sqlite");
    add_source(&off, server.url(), &dir);
    for flag in ["--no-semantic", "--semantic=false"] {
        let out = eidx_default(&off, server.url(), &[flag, "sync"]);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let out = Command::new(common::eidx_bin_path())
        .env("EIDX_SEMANTIC", "0")
        .env("EIDX_RERANK", "0")
        .args([
            "--catalog",
            off.to_str().unwrap(),
            "--ollama-url",
            server.url(),
            "sync",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(
        server.handled_requests(),
        0,
        "semantic off must not call Ollama"
    );
    assert_eq!(chunk_rows(&off), 0);

    let on = tmp.path().join("on.sqlite");
    add_source(&on, server.url(), &dir);
    let out = eidx_default(&on, server.url(), &["sync"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("errors=0"));
    assert!(
        server.handled_requests() >= 2,
        "probe plus the document batch"
    );
    assert!(chunk_rows(&on) > 0, "default sync should store text chunks");
    server.join().unwrap();
}

#[test]
fn default_sync_without_ollama_skips_with_one_note_but_an_explicit_request_reports_the_error() {
    let tmp = TempDir::new().unwrap();
    let dir = text_source(&tmp);
    let url = closed_url();
    let catalog = tmp.path().join("catalog.sqlite");
    add_source(&catalog, &url, &dir);

    let out = eidx_default(&catalog, &url, &["sync"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stdout.contains("indexed=1") && stdout.contains("errors=0"),
        "{stdout}"
    );
    assert_eq!(
        stderr.matches("semantic search skipped").count(),
        1,
        "{stderr}"
    );
    assert!(stderr.contains("--no-semantic"), "{stderr}");

    // Lexical search still works on the skipped Catalog.
    let out = eidx_default(&catalog, &url, &["search", "quarterly invoice"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("rent.txt"));

    // `--semantic` means the user asked for it: an unavailable model is a reported error.
    std::fs::write(
        dir.join("rent.txt"),
        "the quarterly invoice for server rental, paid",
    )
    .unwrap();
    let out = eidx_default(&catalog, &url, &["--semantic", "sync"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stdout.contains("errors=1"), "{stdout}");
    assert!(
        stderr.contains("text embedding backend unavailable"),
        "{stderr}"
    );
    assert!(!stderr.contains("semantic search skipped"), "{stderr}");
}

#[test]
fn mcp_setup_passes_no_semantic_only_when_semantic_is_off() {
    let tmp = TempDir::new().unwrap();
    let catalog = tmp.path().join("catalog.sqlite");
    // `mcp setup` never calls Ollama.
    let url = closed_url();
    let args_for = |extra: &[&str]| -> Vec<String> {
        let mut args = vec!["--json"];
        args.extend_from_slice(extra);
        args.extend(["mcp", "setup"]);
        let out = eidx_default(&catalog, &url, &args);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let payload: Value = serde_json::from_slice(&out.stdout).unwrap();
        payload["mcpServers"]["everyindex"]["args"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_string())
            .collect()
    };
    let default_args = args_for(&[]);
    assert!(
        !default_args.iter().any(|a| a.contains("semantic")),
        "{default_args:?}"
    );
    assert!(args_for(&["--no-semantic"]).contains(&"--no-semantic".to_string()));
}

#[test]
fn doctor_reports_semantic_search_state() {
    let tmp = TempDir::new().unwrap();
    let catalog = tmp.path().join("catalog.sqlite");
    let check = |extra: &[&str], url: &str| -> Value {
        let mut args = vec!["--json"];
        args.extend_from_slice(extra);
        args.push("doctor");
        let out = eidx_default(&catalog, url, &args);
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        report["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["name"] == "semantic_search")
            .cloned()
            .expect("semantic_search check")
    };
    let off = check(&["--no-semantic"], &closed_url());
    assert_eq!(off["status"], "ok");
    assert!(off["detail"].as_str().unwrap().starts_with("off"));

    let down = check(&[], &closed_url());
    assert_eq!(down["status"], "warn");
    assert!(down["hint"].as_str().unwrap().contains("ollama pull"));

    let server = common::spawn_mock_http_server(|_| {
        common::MockHttpResponse::ok_json(
            &serde_json::json!({ "models": [{ "name": "qwen3-embedding:0.6b" }] }),
        )
    });
    let ready = check(&[], server.url());
    assert_eq!(ready["status"], "ok", "{ready}");
    assert!(ready["detail"].as_str().unwrap().starts_with("on"));
    server.join().unwrap();
}
