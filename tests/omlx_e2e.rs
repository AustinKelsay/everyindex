mod common;

use common::{MockHttpResponse, spawn_mock_http_server};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

fn configure(home: &Path, url: &str) {
    let port: u16 = url.rsplit_once(':').unwrap().1.parse().unwrap();
    fs::create_dir_all(home.join(".omlx")).unwrap();
    fs::write(
        home.join(".omlx/settings.json"),
        json!({"server":{"host":"127.0.0.1","port":port},"auth":{"api_key":"synthetic-local-key"}})
            .to_string(),
    )
    .unwrap();
}

fn doctor(home: &Path, semantic: &str, triage: &str) -> Value {
    let out = Command::new(common::eidx_bin_path())
        .env_clear()
        .env("HOME", home)
        .env("PATH", home)
        .args([
            "--semantic-url",
            semantic,
            "--semantic-model",
            "test-embedding",
            "--triage-url",
            triage,
            "--triage-model",
            "test-triage",
            "--no-rerank",
            "--json",
            "doctor",
        ])
        .output()
        .unwrap();
    for stream in [&out.stdout, &out.stderr] {
        assert!(!String::from_utf8_lossy(stream).contains("synthetic-local-key"));
    }
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| (c["name"].as_str().unwrap().to_string(), c["status"].clone()))
        .collect()
}

fn reply(path: &str, body: &str) -> MockHttpResponse {
    let body: Value = serde_json::from_str(body).unwrap();
    match path {
        "/v1/embeddings" => {
            assert_eq!(body["model"], "test-embedding");
            MockHttpResponse::ok_json(&json!({"data":[{"index":0,"embedding":vec![1.0;1024]}]}))
        }
        "/v1/chat/completions" => {
            assert_eq!(body["model"], "test-triage");
            MockHttpResponse::ok_json(&json!({
                "choices":[{"message":{"content":r#"{"answers":{"probe":{"probability":0.9}}}"#}}]
            }))
        }
        _ => panic!("unexpected endpoint"),
    }
}

#[test]
fn opt_in_authenticates_both_local_models_without_exposing_credentials() {
    let home = tempfile::tempdir().unwrap();
    let server = spawn_mock_http_server(|req| {
        assert_eq!(
            req.authorization.as_deref(),
            Some("Bearer synthetic-local-key")
        );
        reply(&req.path, &req.body)
    })
    .expect_requests(2);
    configure(home.path(), server.url());
    let url = format!("{}?auth=omlx", server.url());
    let report = doctor(home.path(), &url, &url);
    server.join().unwrap();
    assert_eq!(report["semantic_search"], "ok");
    assert_eq!(report["triage_decision"], "ok");
}

#[test]
fn normal_urls_stay_anonymous_and_a_different_port_cannot_receive_the_key() {
    let home = tempfile::tempdir().unwrap();
    let configured = spawn_mock_http_server(|req| {
        assert!(req.authorization.is_none());
        reply(&req.path, &req.body)
    })
    .expect_requests(1);
    let other = spawn_mock_http_server(|_| panic!("unexpected request")).expect_requests(0);
    configure(home.path(), configured.url());
    let report = doctor(
        home.path(),
        configured.url(),
        &format!("{}?auth=omlx", other.url()),
    );
    configured.join().unwrap();
    other.join().unwrap();
    assert_eq!(report["semantic_search"], "ok");
    assert_eq!(report["triage_decision"], "warn");
}

#[test]
fn missing_local_settings_never_send_private_input() {
    let home = tempfile::tempdir().unwrap();
    let server = spawn_mock_http_server(|_| panic!("unexpected request")).expect_requests(0);
    let url = format!("{}?auth=omlx", server.url());
    let report = doctor(home.path(), &url, &url);
    server.join().unwrap();
    assert_eq!(report["semantic_search"], "warn");
    assert_eq!(report["triage_decision"], "warn");
}
