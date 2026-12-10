//! `--captions` through the CLI against a mock Ollama (ADR 0016): off by default, one note and no
//! calls when the model is missing, captions made and searchable when it is there, `--no-scan`
//! backfills, `clear-captions` removes them, and only `fetch-caption-model` ever pulls a model.

mod common;

use rusqlite::Connection;
use serde_json::{Value, json};
use std::path::Path;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

const MODEL: &str = "qwen3-vl:2b-instruct";

struct Calls {
    chat: usize,
    pull: usize,
    last_chat: Option<Value>,
}

fn mock_ollama(installed: bool) -> (common::MockHttpServer, Arc<Mutex<Calls>>) {
    let calls = Arc::new(Mutex::new(Calls {
        chat: 0,
        pull: 0,
        last_chat: None,
    }));
    let seen = Arc::clone(&calls);
    let server = common::spawn_mock_http_server(move |req| {
        let mut calls = seen.lock().unwrap();
        match req.path.as_str() {
            "/api/tags" => {
                let models = if installed {
                    json!([{ "name": MODEL }])
                } else {
                    json!([])
                };
                common::MockHttpResponse::ok_json(&json!({ "models": models }))
            }
            "/api/chat" => {
                calls.chat += 1;
                calls.last_chat = serde_json::from_str(&req.body).ok();
                common::MockHttpResponse::ok_json(
                    &json!({ "message": { "role": "assistant", "content": "A red balloon over a harbour." } }),
                )
            }
            "/api/pull" => {
                calls.pull += 1;
                common::MockHttpResponse::ok_json(&json!({ "status": "success" }))
            }
            _ => common::MockHttpResponse::status(404, "{}"),
        }
    });
    (server, calls)
}

fn eidx(catalog: &Path, url: &str, args: &[&str]) -> Output {
    Command::new(common::eidx_bin_path())
        .env("EIDX_SEMANTIC", "0")
        .env("EIDX_RERANK", "0")
        .env_remove("EIDX_CAPTIONS")
        .args(["--catalog", catalog.to_str().unwrap(), "--ollama-url", url])
        .args(args)
        .output()
        .unwrap()
}

fn ok(out: &Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn caption_rows(catalog: &Path) -> i64 {
    Connection::open(catalog)
        .unwrap()
        .query_row(
            "SELECT COUNT(*) FROM interpretations WHERE kind = 'caption'",
            [],
            |r| r.get(0),
        )
        .unwrap()
}

fn setup(url: &str) -> (TempDir, std::path::PathBuf) {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("Clips");
    std::fs::create_dir_all(&dir).unwrap();
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=160x120:r=8:d=2",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(dir.join("clip.mp4"))
        .status()
        .unwrap();
    assert!(status.success());
    let catalog = tmp.path().join("catalog.sqlite");
    ok(&eidx(
        &catalog,
        url,
        &["source", "add", dir.to_str().unwrap(), "--name", "clips"],
    ));
    (tmp, catalog)
}

#[test]
fn captions_are_off_by_default() {
    let (server, calls) = mock_ollama(true);
    let (_tmp, catalog) = setup(server.url());
    ok(&eidx(&catalog, server.url(), &["sync"]));
    assert_eq!(caption_rows(&catalog), 0);
    assert_eq!(calls.lock().unwrap().chat, 0);
}

#[test]
fn a_missing_model_gives_one_note_and_no_calls_and_never_pulls() {
    let (server, calls) = mock_ollama(false);
    let (_tmp, catalog) = setup(server.url());
    let out = eidx(&catalog, server.url(), &["--captions", "sync"]);
    ok(&out);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("captions skipped"), "{stderr}");
    assert!(stderr.contains("eidx fetch-caption-model"), "{stderr}");
    let calls = calls.lock().unwrap();
    assert_eq!((calls.chat, calls.pull), (0, 0));
    assert_eq!(caption_rows(&catalog), 0);
}

#[test]
fn sync_captions_searchable_then_clear_removes_them() {
    let (server, calls) = mock_ollama(true);
    let (_tmp, catalog) = setup(server.url());
    ok(&eidx(&catalog, server.url(), &["--captions", "sync"]));
    assert_eq!(caption_rows(&catalog), 1);
    {
        let calls = calls.lock().unwrap();
        assert_eq!(calls.chat, 1);
        let body = calls.last_chat.as_ref().unwrap();
        assert_eq!(body["model"], MODEL);
        assert_eq!(body["stream"], false);
        assert!(
            body["messages"][0]["images"][0]
                .as_str()
                .is_some_and(|b| !b.is_empty())
        );
    }
    // Captions are found by meaning, not by word rank, so this CLI test (semantic off) checks
    // that lexical search does not rank them.
    let none = ok(&eidx(&catalog, server.url(), &["search", "balloon"]));
    assert!(!none.contains("clip.mp4"), "{none}");
    // An idle Sync makes no further calls.
    ok(&eidx(&catalog, server.url(), &["--captions", "sync"]));
    assert_eq!(calls.lock().unwrap().chat, 1);

    let cleared = ok(&eidx(&catalog, server.url(), &["clear-captions"]));
    assert!(cleared.contains("Removed 1 caption"), "{cleared}");
    assert_eq!(caption_rows(&catalog), 0);
}

#[test]
fn no_scan_backfills_captions_for_items_already_indexed() {
    let (server, calls) = mock_ollama(true);
    let (_tmp, catalog) = setup(server.url());
    ok(&eidx(&catalog, server.url(), &["sync"]));
    assert_eq!(caption_rows(&catalog), 0);
    let out = ok(&eidx(
        &catalog,
        server.url(),
        &["--captions", "sync", "--no-scan"],
    ));
    assert!(
        out.contains("Captioned 'clips': items=1, keyframes=1"),
        "{out}"
    );
    assert_eq!(caption_rows(&catalog), 1);
    assert_eq!(calls.lock().unwrap().chat, 1);
}

#[test]
fn only_fetch_caption_model_pulls_and_doctor_reports_the_state() {
    let (server, calls) = mock_ollama(false);
    let tmp = TempDir::new().unwrap();
    let catalog = tmp.path().join("catalog.sqlite");
    let off = ok(&eidx(&catalog, server.url(), &["doctor"]));
    assert!(off.contains("video_captions"), "{off}");
    let on = ok(&eidx(&catalog, server.url(), &["--captions", "doctor"]));
    assert!(on.contains("not in Ollama"), "{on}");
    assert_eq!(calls.lock().unwrap().pull, 0);

    let out = ok(&eidx(&catalog, server.url(), &["fetch-caption-model"]));
    assert!(out.contains("downloaded"), "{out}");
    assert_eq!(calls.lock().unwrap().pull, 1);
}
