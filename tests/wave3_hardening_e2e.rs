//! Wave 3 end-to-end coverage for multi-process CLI+MCP pipelines, corrupt/unreadable
//! file & symlink-loop resilience, connector error & eviction lifecycles, populated
//! legacy DB migrations, and the MCP JSON-RPC negative matrix.

mod common;

use common::{
    DeterministicVisual, MockHttpResponse, create_fixture_photos_library, eidx_bin,
    fast_stub_interpreters, mock_systemone_choice_response, spawn_mock_http_server,
};
use everyindex::catalog::{Catalog, DecisionFilter, PeekRequest, SearchQuery};
use everyindex::connector::{
    ApplePhotosConnector, Connector, ConnectorError, ItemStatus, RcloneConnector, SourceKind,
};
use everyindex::interpreter::{InterpreterError, InterpreterSuite, OcrInterpreter, PdfInterpreter};
use everyindex::mcp::McpServer;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::Stdio;
use tempfile::TempDir;

// ---------------------------------------------------------------------------
// 1. Multi-process `eidx source add` -> `eidx sync` -> `eidx mcp serve`
//    (search, peek, triage persist=true) -> `eidx search --decision`
// ---------------------------------------------------------------------------

#[test]
fn multiprocess_eidx_sync_and_mcp_serve_search_peek_and_persisted_triage_end_to_end() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("inbox");
    std::fs::create_dir_all(&source_dir).unwrap();

    std::fs::write(
        source_dir.join("receipt_clutter.txt"),
        "One-time promo coupon code PROMO-991 expires tonight, safe to discard.",
    )
    .unwrap();
    std::fs::write(
        source_dir.join("tax_return.txt"),
        "Official annual tax filing return confirmation number TAX-2026-8841.",
    )
    .unwrap();

    let add = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "source",
            "add",
            source_dir.to_str().unwrap(),
            "--name",
            "inbox",
        ])
        .output()
        .unwrap();
    assert!(
        add.status.success(),
        "eidx source add failed: {}",
        String::from_utf8_lossy(&add.stderr)
    );

    let sync = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--json",
            "sync",
        ])
        .output()
        .unwrap();
    assert!(
        sync.status.success(),
        "eidx sync failed: {}",
        String::from_utf8_lossy(&sync.stderr)
    );
    let sync_json: Value = serde_json::from_slice(&sync.stdout).unwrap();
    assert_eq!(sync_json[0]["indexed"], json!(2));

    let mock_ollama = spawn_mock_http_server(|req| {
        assert_eq!(req.method, "POST");
        assert_eq!(req.path, "/v1/systemone");
        let is_promo = req.body.contains("PROMO-991");
        let yes_prob = if is_promo { 0.94 } else { 0.06 };
        MockHttpResponse::ok_json(&mock_systemone_choice_response(
            "clef-flash",
            "is_clutter",
            yes_prob,
        ))
    });

    struct ChildGuard(Option<std::process::Child>);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            if let Some(mut c) = self.0.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
        }
    }

    let child = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--ollama-url",
            mock_ollama.url(),
            "--clef-model",
            "clef-flash",
            "mcp",
            "serve",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn eidx mcp serve");
    let mut child = ChildGuard(Some(child));
    let proc = child.0.as_mut().unwrap();

    let mut child_stdin = proc.stdin.take().unwrap();
    let raw_stdout = proc.stdout.take().unwrap();
    let raw_stderr = proc.stderr.take().unwrap();

    // Drain stdout line-by-line and stderr in bounded helper threads so a stalled MCP server
    // fails promptly via recv_timeout instead of hanging CI.
    let (stdout_tx, stdout_rx) = std::sync::mpsc::channel::<String>();
    let stdout_reader = std::thread::spawn(move || {
        let mut reader = BufReader::new(raw_stdout);
        loop {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if stdout_tx.send(line).is_err() {
                        break;
                    }
                }
            }
        }
    });
    let (stderr_tx, stderr_rx) = std::sync::mpsc::channel::<String>();
    let stderr_reader = std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = std::io::Read::read_to_string(&mut BufReader::new(raw_stderr), &mut buf);
        let _ = stderr_tx.send(buf);
    });

    let rpc_timeout = std::time::Duration::from_secs(10);
    let send_rpc = |stdin: &mut std::process::ChildStdin, msg: Value| -> Value {
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        let line = stdout_rx
            .recv_timeout(rpc_timeout)
            .expect("MCP server timed out or closed stdout before responding");
        serde_json::from_str(&line).expect("valid JSON-RPC line")
    };

    // initialize + initialized notification + tools/list
    let init = send_rpc(
        &mut child_stdin,
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-03-26" }
        }),
    );
    assert!(init["result"]["serverInfo"]["name"].as_str().is_some());

    writeln!(
        child_stdin,
        "{}",
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"})
    )
    .unwrap();
    child_stdin.flush().unwrap();

    let tools = send_rpc(
        &mut child_stdin,
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    );
    let tool_names: Vec<&str> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(tool_names, vec!["search", "peek", "triage"]);

    // search
    let search_resp = send_rpc(
        &mut child_stdin,
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "search",
                "arguments": { "query": "PROMO-991" }
            }
        }),
    );
    assert_eq!(search_resp["result"]["isError"], json!(false));
    let search_body: Value = serde_json::from_str(
        search_resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(search_body["matches"].as_array().unwrap().len(), 1);
    let locator = search_body["matches"][0]["locator"]
        .as_str()
        .unwrap()
        .to_string();

    // peek
    let peek_resp = send_rpc(
        &mut child_stdin,
        json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "peek",
                "arguments": { "locator": locator, "max_chars": 200 }
            }
        }),
    );
    assert_eq!(peek_resp["result"]["isError"], json!(false));
    let peek_body: Value =
        serde_json::from_str(peek_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert!(
        peek_body["excerpts"][0]["text"]
            .as_str()
            .unwrap()
            .contains("PROMO-991")
    );

    // triage with persist=true against mock Ollama /v1/systemone
    let triage_resp = send_rpc(
        &mut child_stdin,
        json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "tools/call",
            "params": {
                "name": "triage",
                "arguments": {
                    "source": "inbox",
                    "question": "is_clutter",
                    "instructions": "Is this disposable promotional clutter?",
                    "kind": "choice",
                    "options": ["Yes", "No"],
                    "persist": true
                }
            }
        }),
    );
    assert_eq!(
        triage_resp["result"]["isError"],
        json!(false),
        "triage failed: {triage_resp}"
    );
    let triage_body: Value = serde_json::from_str(
        triage_resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(triage_body["evaluated"], json!(2));
    assert_eq!(triage_body["selected"].as_array().unwrap().len(), 2);

    // Close stdin so MCP server exits cleanly within a bounded shutdown deadline.
    drop(child_stdin);
    let mut proc = child.0.take().unwrap();
    let deadline = std::time::Instant::now() + rpc_timeout;
    let status = loop {
        if let Some(st) = proc.try_wait().unwrap() {
            break st;
        }
        if std::time::Instant::now() >= deadline {
            let _ = proc.kill();
            let _ = proc.wait();
            panic!("eidx mcp serve did not exit within {rpc_timeout:?} after stdin EOF");
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    assert!(status.success(), "eidx mcp serve did not exit cleanly");
    let stderr_text = stderr_rx
        .recv_timeout(rpc_timeout)
        .expect("timed out reading eidx mcp serve stderr");
    let _ = stdout_reader.join();
    let _ = stderr_reader.join();
    assert!(
        stderr_text.contains("Privacy boundary"),
        "expected ADR 0006 Privacy boundary notice on stderr, got: {stderr_text}"
    );

    // Verify a fresh `eidx search --decision` process reads the persisted Decisions.
    let cli_search = eidx_bin()
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--json",
            "search",
            "--decision",
            "is_clutter=Yes",
        ])
        .output()
        .unwrap();
    assert!(
        cli_search.status.success(),
        "eidx search --decision failed: {}",
        String::from_utf8_lossy(&cli_search.stderr)
    );
    let matches: Vec<Value> = serde_json::from_slice(&cli_search.stdout).unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0]["relative_path"], json!("receipt_clutter.txt"));
}

// ---------------------------------------------------------------------------
// 2. Corrupt, 0-byte, non-UTF8, unreadable files & directory symlink loops
// ---------------------------------------------------------------------------

struct FailingOnCorruptOcr;
impl OcrInterpreter for FailingOnCorruptOcr {
    fn name(&self) -> &str {
        "strict-test-ocr"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn extract_text(&self, path: &Path) -> Result<String, InterpreterError> {
        let bytes = std::fs::read(path)?;
        if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return Err(InterpreterError::OcrFailed {
                path: path.display().to_string(),
                message: "corrupt PNG bytes".to_string(),
            });
        }
        Ok("valid png".to_string())
    }
}

struct FailingOnEmptyPdf;
impl PdfInterpreter for FailingOnEmptyPdf {
    fn name(&self) -> &str {
        "strict-test-pdf"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn extract_text(&self, path: &Path) -> Result<String, InterpreterError> {
        let bytes = std::fs::read(path)?;
        if bytes.is_empty() || !bytes.starts_with(b"%PDF-") {
            return Err(InterpreterError::PdfExtraction {
                path: path.display().to_string(),
                message: "invalid PDF bytes".to_string(),
            });
        }
        Ok("valid pdf".to_string())
    }
}

#[test]
fn sync_survives_corrupt_zero_byte_non_utf8_unreadable_files_and_symlink_loops() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let src_dir = tmp.path().join("messy_source");
    std::fs::create_dir_all(src_dir.join("sub")).unwrap();

    // Valid healthy note that MUST still be indexed and searchable.
    std::fs::write(
        src_dir.join("healthy.txt"),
        "Apollo resilience check token RESILIENT-7731.",
    )
    .unwrap();
    // 0-byte text file.
    std::fs::write(src_dir.join("empty.txt"), b"").unwrap();
    // Non-UTF8 text file (invalid byte sequences).
    std::fs::write(src_dir.join("non_utf8.txt"), [0xFF, 0xFE, 0x80, 0x00, 0xC3]).unwrap();
    // 0-byte PDF & corrupt PNG.
    std::fs::write(src_dir.join("zero.pdf"), b"").unwrap();
    std::fs::write(src_dir.join("corrupt.png"), b"not-a-valid-png-header").unwrap();

    // Directory symlink loop (`sub/loop_back -> ..`).
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&src_dir, src_dir.join("sub/loop_back")).unwrap();
    }

    // Unreadable file (`chmod 000`) on Unix.
    #[cfg(unix)]
    let unreadable_path = {
        use std::os::unix::fs::PermissionsExt;
        let p = src_dir.join("unreadable.txt");
        std::fs::write(&p, "secret unreadable body").unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).unwrap();
        p
    };

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    let src = catalog
        .register_local_source(&src_dir, Some("messy"))
        .unwrap();

    let suite = InterpreterSuite::new(Box::new(FailingOnCorruptOcr), Box::new(FailingOnEmptyPdf));
    let report = catalog.sync_source(&src.name, &suite).unwrap();

    // Restore permissions before assertions so TempDir cleanup always succeeds.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&unreadable_path, std::fs::Permissions::from_mode(0o644));
    }

    // Healthy item is indexed and searchable; corrupt PDF & PNG surface as item errors without
    // aborting the sync or infinite-looping on the symlink cycle.
    let matches = catalog
        .search(&SearchQuery::new("RESILIENT-7731").with_source("messy"))
        .unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].relative_path, "healthy.txt");
    assert!(
        report.errors.iter().any(|e| e.locator.contains("zero.pdf")),
        "expected error for 0-byte PDF, got: {:?}",
        report.errors
    );
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.locator.contains("corrupt.png")),
        "expected error for corrupt PNG, got: {:?}",
        report.errors
    );
    // When running as a non-root user, chmod 000 unreadable.txt must surface as an item error.
    #[cfg(unix)]
    {
        let is_root = std::process::Command::new("id")
            .arg("-u")
            .output()
            .ok()
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .is_some_and(|s| s.trim() == "0");
        if !is_root {
            assert!(
                report
                    .errors
                    .iter()
                    .any(|e| e.locator.contains("unreadable.txt")),
                "expected permission error for unreadable.txt, got: {:?}",
                report.errors
            );
        }
    }
    // Healthy, 0-byte, and non-UTF8 text files all index cleanly without panicking.
    assert!(
        report.indexed >= 3,
        "expected healthy.txt, empty.txt, and non_utf8.txt indexed without panic: {report:?}"
    );
}

// ---------------------------------------------------------------------------
// 3. Connector error & eviction lifecycles (rclone, Apple Photos, iCloud)
// ---------------------------------------------------------------------------

#[cfg(unix)]
#[test]
fn rclone_connector_surfaces_missing_binary_nonzero_exit_and_malformed_json_errors() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();

    // 3a. Missing binary
    let missing = RcloneConnector::new("gdrive:work").with_binary(tmp.path().join("no-rclone"));
    let err = missing.scan().unwrap_err();
    assert!(
        matches!(err, ConnectorError::CommandFailed { .. }),
        "expected CommandFailed for missing rclone binary, got: {err:?}"
    );

    // 3b. Non-zero exit code
    let fail_script = tmp.path().join("rclone_fail.sh");
    std::fs::write(
        &fail_script,
        "#!/bin/sh\necho 'auth token expired' >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&fail_script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let fail_conn = RcloneConnector::new("gdrive:work").with_binary(&fail_script);
    let err = fail_conn.scan().unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("auth token expired"),
        "expected stderr surfaced in rclone failure, got: {msg}"
    );

    // 3c. Malformed JSON output from `rclone lsjson`
    let bad_json_script = tmp.path().join("rclone_bad_json.sh");
    std::fs::write(&bad_json_script, "#!/bin/sh\necho '{not-an-array'\n").unwrap();
    std::fs::set_permissions(&bad_json_script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let bad_conn = RcloneConnector::new("gdrive:work").with_binary(&bad_json_script);
    let err = bad_conn.scan().unwrap_err();
    assert!(
        matches!(err, ConnectorError::CommandFailed { .. }),
        "expected CommandFailed for malformed lsjson output, got: {err:?}"
    );
}

#[test]
fn apple_photos_missing_db_error_and_active_to_cloud_only_eviction_lifecycle() {
    let tmp = TempDir::new().unwrap();

    // Missing Photos library root
    let missing = ApplePhotosConnector::new(tmp.path().join("Missing.photoslibrary"));
    assert!(matches!(
        missing.scan().unwrap_err(),
        ConnectorError::InvalidRoot(_)
    ));

    // Existing folder missing database/Photos.sqlite
    let empty_lib = tmp.path().join("Broken.photoslibrary");
    std::fs::create_dir_all(&empty_lib).unwrap();
    let broken = ApplePhotosConnector::new(&empty_lib);
    assert!(broken.scan().is_err());

    // Active -> Evicted (cloud-only) transition when local original is removed on disk
    let lib_dir = tmp.path().join("Lifecycle.photoslibrary");
    create_fixture_photos_library(&lib_dir);
    let catalog_path = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&catalog_path).unwrap();
    let src = catalog
        .register_source(
            SourceKind::ApplePhotos,
            lib_dir.to_str().unwrap(),
            Some("photos-life"),
        )
        .unwrap();
    let suite = fast_stub_interpreters();
    let r1 = catalog.sync_source(&src.name, &suite).unwrap();
    assert_eq!(r1.indexed, 3);

    let matches = catalog
        .search(&SearchQuery::new("cafe_receipt").with_source("photos-life"))
        .unwrap();
    assert_eq!(matches.len(), 1);
    let locator = matches[0].locator.clone();
    let peek_before = catalog.peek(&PeekRequest::new(&locator)).unwrap();
    assert!(
        !peek_before
            .excerpts
            .iter()
            .any(|e| e.text.contains("cloud_only")),
        "original asset starts locally materialized: {:?}",
        peek_before.excerpts
    );

    // Remove the local original file for asset 1 (`cafe_receipt.png`) so it becomes cloud-only.
    let orig_file = lib_dir
        .join("originals")
        .join("A")
        .join("A1B2C3D4-E5F6-4789-ABCD-0123456789AB.png");
    std::fs::remove_file(&orig_file).unwrap();

    let r2 = catalog.sync_source(&src.name, &suite).unwrap();
    assert!(
        r2.errors.is_empty(),
        "eviction re-sync errors: {:?}",
        r2.errors
    );

    // Item remains cataloged & peekable as cloud_only without crashing or deleting metadata.
    let peek_after = catalog.peek(&PeekRequest::new(&locator)).unwrap();
    assert!(
        peek_after
            .excerpts
            .iter()
            .any(|e| e.text.contains("cloud_only")),
        "evicted Apple Photos asset must report cloud_only metadata on peek: {:?}",
        peek_after.excerpts
    );
}

#[test]
fn icloud_drive_active_to_evicted_to_restored_lifecycle_preserves_item_id() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let icloud_root = tmp.path().join("CloudDocs");
    std::fs::create_dir_all(icloud_root.join("docs")).unwrap();

    let active_file = icloud_root.join("docs/roadmap.md");
    let placeholder_file = icloud_root.join("docs/.roadmap.md.icloud");
    std::fs::write(&active_file, "Phase one solar array deployment schedule.").unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    let src = catalog
        .register_source(
            SourceKind::IcloudDrive,
            icloud_root.to_str().unwrap(),
            Some("icloud-life"),
        )
        .unwrap();
    let suite = fast_stub_interpreters();

    // 1. Active materialized file
    let r1 = catalog.sync_source(&src.name, &suite).unwrap();
    assert_eq!(r1.indexed, 1);
    let conn = Connection::open(&catalog_path).unwrap();
    let (item_id_1, locator, status_1): (i64, String, String) = conn
        .query_row(
            "SELECT id, locator, status FROM items WHERE relative_path = 'docs/roadmap.md'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(status_1, ItemStatus::Active.as_str());
    let peek_1 = catalog.peek(&PeekRequest::new(&locator)).unwrap();
    assert!(
        !peek_1
            .excerpts
            .iter()
            .any(|e| e.text.contains("cloud_only"))
    );

    // 2. Evicted by iCloud (`roadmap.md` removed, `.roadmap.md.icloud` stub appears)
    std::fs::remove_file(&active_file).unwrap();
    std::fs::write(&placeholder_file, b"bplist00evicted-stub").unwrap();

    let r2 = catalog.sync_source(&src.name, &suite).unwrap();
    assert!(r2.errors.is_empty());
    let (item_id_2, status_2): (i64, String) = conn
        .query_row(
            "SELECT id, status FROM items WHERE relative_path = 'docs/roadmap.md'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        item_id_2, item_id_1,
        "eviction must preserve the same Item row"
    );
    assert_eq!(status_2, ItemStatus::Active.as_str());
    let peek_2 = catalog.peek(&PeekRequest::new(&locator)).unwrap();
    assert!(
        peek_2
            .excerpts
            .iter()
            .any(|e| e.text.contains("cloud_only")),
        "evicted iCloud item must report cloud_only metadata without downloading: {:?}",
        peek_2.excerpts
    );

    // 3. Restored back to active local file
    std::fs::remove_file(&placeholder_file).unwrap();
    std::fs::write(
        &active_file,
        "Phase two updated solar array deployment schedule RESTORED-441.",
    )
    .unwrap();

    let r3 = catalog.sync_source(&src.name, &suite).unwrap();
    assert!(r3.errors.is_empty());
    let (item_id_3, status_3): (i64, String) = conn
        .query_row(
            "SELECT id, status FROM items WHERE relative_path = 'docs/roadmap.md'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(item_id_3, item_id_1);
    assert_eq!(status_3, ItemStatus::Active.as_str());
    let peek_3 = catalog.peek(&PeekRequest::new(&locator)).unwrap();
    assert!(
        !peek_3
            .excerpts
            .iter()
            .any(|e| e.text.contains("cloud_only"))
    );

    let matches = catalog
        .search(&SearchQuery::new("RESTORED-441").with_source("icloud-life"))
        .unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].relative_path, "docs/roadmap.md");
}

// ---------------------------------------------------------------------------
// 4. Populated legacy DB migration (user_version = 0 -> 4)
// ---------------------------------------------------------------------------

#[test]
fn catalog_open_migrates_populated_legacy_db_deduplicates_decisions_and_preserves_search() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("legacy_catalog.sqlite");
    let src_root = tmp.path().join("legacy_docs");
    std::fs::create_dir_all(&src_root).unwrap();
    let note_path = src_root.join("memo.txt");
    std::fs::write(&note_path, "Legacy quarterly audit memo LEGACY-TOKEN-902.").unwrap();

    // Hand-craft a legacy pre-Wave-2 SQLite Catalog (`user_version = 0`):
    // - `segments` lacks `segment_index` (and still has old `keyframe_locator`)
    // - `decisions` lacks `schema_version`, `score`, `probabilities_json`
    // - Duplicate item-level Decisions exist for the same (item_id, question_key, model_name)
    {
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            r#"
            PRAGMA user_version = 0;

            CREATE TABLE sources (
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
            CREATE TABLE interpretations (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
                segment_id INTEGER REFERENCES segments(id) ON DELETE CASCADE,
                interpreter_name TEXT NOT NULL,
                interpreter_version TEXT NOT NULL,
                kind TEXT NOT NULL,
                content TEXT NOT NULL,
                created_at_ms INTEGER NOT NULL
            );
            CREATE VIRTUAL TABLE interpretations_fts USING fts5(
                content,
                relative_path,
                tokenize = 'unicode61'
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
            );
            "#,
        )
        .unwrap();

        conn.execute(
            "INSERT INTO sources (id, name, kind, root_locator, created_at_ms) VALUES (1, 'legacy', 'local_folder', ?1, 100)",
            [src_root.to_str().unwrap()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO items (id, source_id, locator, relative_path, media_kind, size_bytes, modified_ns, content_hash, status, first_seen_at_ms, last_seen_at_ms, indexed_at_ms)
             VALUES (1, 1, ?1, 'memo.txt', 'text', 45, 1000, 'abc123', 'active', 100, 100, 100)",
            [note_path.to_str().unwrap()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO segments (id, item_id, start_ms, end_ms) VALUES (1, 1, 0, 15000)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO interpretations (id, item_id, segment_id, interpreter_name, interpreter_version, kind, content, created_at_ms)
             VALUES (1, 1, NULL, 'plain_text', '1', 'extracted_text', 'Legacy quarterly audit memo LEGACY-TOKEN-902.', 100)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO interpretations_fts (rowid, content, relative_path)
             VALUES (1, 'Legacy quarterly audit memo LEGACY-TOKEN-902.', 'memo.txt')",
            [],
        )
        .unwrap();
        // Insert two conflicting legacy Decisions; migration must deterministically retain the newest.
        conn.execute(
            "INSERT INTO decisions (item_id, segment_id, model_name, question_key, decision_type, answer, confidence, created_at_ms)
             VALUES (1, NULL, 'clef-flash', 'Is this clutter?', 'choice', 'No', 0.40, 1000)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO decisions (item_id, segment_id, model_name, question_key, decision_type, answer, confidence, created_at_ms)
             VALUES (1, NULL, 'clef-flash', 'Is this clutter?', 'choice', 'Yes', 0.95, 2000)",
            [],
        )
        .unwrap();
    }

    // Open through Catalog::open -> triggers full legacy migration to CURRENT_SCHEMA_VERSION.
    let catalog = Catalog::open(&db_path).unwrap();

    // Legacy item remains searchable by both lexical query and deduplicated Decision.
    let matches = catalog
        .search(&SearchQuery::new("LEGACY-TOKEN-902"))
        .unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].relative_path, "memo.txt");

    let dec_matches = catalog
        .search(
            &SearchQuery::new("")
                .with_decision_filter(DecisionFilter::new("Is this clutter?").with_outcome("Yes")),
        )
        .unwrap();
    assert_eq!(dec_matches.len(), 1);
    assert_eq!(dec_matches[0].relative_path, "memo.txt");

    // Inspect migrated SQLite schema & indexes directly.
    let conn = Connection::open(&db_path).unwrap();
    let user_version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap();
    assert_eq!(user_version, everyindex::catalog::CURRENT_SCHEMA_VERSION);
    let has_media_facts: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'media_facts')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(has_media_facts, "migration adds the media_facts table");

    let dec_count: i64 = conn
        .query_row("SELECT COUNT(*) FROM decisions", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        dec_count, 1,
        "duplicate legacy Decisions must deduplicate to 1"
    );
    let (answer, schema_version): (String, String) = conn
        .query_row(
            "SELECT answer, schema_version FROM decisions WHERE item_id = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(answer, "Yes", "newest legacy Decision row must win");
    assert_eq!(schema_version, "1");

    let has_seg_index: bool = conn
        .prepare("PRAGMA table_info(segments)")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(1))
        .unwrap()
        .filter_map(Result::ok)
        .any(|c| c == "segment_index");
    assert!(has_seg_index, "segments.segment_index must be added");

    let has_comp_idx: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='idx_interpretations_item_kind_seg'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(has_comp_idx, 1);

    let has_dec_idx: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='idx_decisions_unique'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(has_dec_idx, 1);
}

// ---------------------------------------------------------------------------
// 5. MCP JSON-RPC negative matrix
// ---------------------------------------------------------------------------

#[test]
fn mcp_json_rpc_negative_matrix_handles_malformed_unknown_invalid_and_clamped_requests() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let src_dir = tmp.path().join("docs");
    std::fs::create_dir_all(&src_dir).unwrap();
    let note = src_dir.join("sample.txt");
    std::fs::write(&note, "MCP negative matrix test document.").unwrap();
    let outside_img = tmp.path().join("outside_secret.png");
    std::fs::write(&outside_img, b"fake-png").unwrap();

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    let src = catalog
        .register_local_source(&src_dir, Some("docs"))
        .unwrap();
    catalog
        .sync_source(&src.name, &fast_stub_interpreters())
        .unwrap();
    catalog.set_visual_interpreter(Some(Box::new(DeterministicVisual::default())));

    // 5a. Malformed JSON over serve_stdio returns JSON-RPC parse error -32700.
    let mut server = McpServer::new(catalog);
    let mut out = Vec::new();
    server
        .serve_stdio("{not-valid-json\n".as_bytes(), &mut out)
        .unwrap();
    let parse_err: Value = serde_json::from_slice(&out).unwrap();
    assert_eq!(parse_err["error"]["code"], json!(-32700));

    // 5b. Unknown JSON-RPC method returns -32601.
    let unknown_method = server
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 10,
            "method": "resources/list"
        }))
        .unwrap();
    assert_eq!(unknown_method["error"]["code"], json!(-32601));

    // 5c. Unknown tool name returns JSON-RPC invalid params (-32602).
    let unknown_tool = server
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 11,
            "method": "tools/call",
            "params": { "name": "delete_file", "arguments": {} }
        }))
        .unwrap();
    assert_eq!(unknown_tool["error"]["code"], json!(-32602));

    // 5d. Missing required arguments (`peek` without locator/item_id; `search` with empty query & no filters).
    let missing_peek = server
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 12,
            "method": "tools/call",
            "params": { "name": "peek", "arguments": {} }
        }))
        .unwrap();
    assert_eq!(missing_peek["result"]["isError"], json!(true));

    let empty_search = server
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 13,
            "method": "tools/call",
            "params": { "name": "search", "arguments": {} }
        }))
        .unwrap();
    assert_eq!(empty_search["result"]["isError"], json!(true));

    // 5e. Whitespace-only `source: "   "` rejected cleanly.
    let blank_source = server
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 14,
            "method": "tools/call",
            "params": {
                "name": "search",
                "arguments": { "query": "matrix", "source": "   " }
            }
        }))
        .unwrap();
    assert_eq!(blank_source["result"]["isError"], json!(true));

    // 5f. Oversized `limit` and undersized `max_snippet_chars` clamp and report `clamped: true`.
    let clamped_search = server
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 15,
            "method": "tools/call",
            "params": {
                "name": "search",
                "arguments": { "query": "matrix", "limit": 9999, "max_snippet_chars": 2 }
            }
        }))
        .unwrap();
    assert_eq!(clamped_search["result"]["isError"], json!(false));
    let clamped_body: Value = serde_json::from_str(
        clamped_search["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(clamped_body["clamped"], json!(true));

    // 5g. Oversized `max_chars` on `peek` clamps and reports `clamped: true`.
    let clamped_peek = server
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 16,
            "method": "tools/call",
            "params": {
                "name": "peek",
                "arguments": {
                    "locator": note.to_string_lossy(),
                    "max_chars": 999_999
                }
            }
        }))
        .unwrap();
    assert_eq!(clamped_peek["result"]["isError"], json!(false));
    let clamped_peek_body: Value = serde_json::from_str(
        clamped_peek["result"]["content"][0]["text"]
            .as_str()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(clamped_peek_body["clamped"], json!(true));

    // 5h. Unauthorized `image_path` outside registered Sources rejected cleanly.
    let unauth_img = server
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 17,
            "method": "tools/call",
            "params": {
                "name": "search",
                "arguments": {
                    "image_path": outside_img.to_string_lossy()
                }
            }
        }))
        .unwrap();
    assert_eq!(unauth_img["result"]["isError"], json!(true));
    assert!(
        unauth_img["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("outside registered Sources")
    );
}
