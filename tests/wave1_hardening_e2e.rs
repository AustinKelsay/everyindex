//! Focused end-to-end tests proving Wave 1 correctness, safety, and privacy-boundary fixes.

use everyindex::catalog::{Catalog, PeekRequest, PeekView, SearchQuery, TriageOptions};
use everyindex::connector::{
    Connector, ConnectorError, IcloudDriveConnector, RcloneConnector, SourceKind,
};
#[cfg(target_os = "macos")]
use everyindex::connector::{ItemMediaKind, LocalFolderConnector};
#[cfg(feature = "eval")]
use everyindex::eval::{
    BaselineDiff, ClefScorecard, DiffStatus, EvalConfig, MetricDiff, Scorecard, SyncMetrics,
    canonicalize_with_existing_ancestor, evaluate_all_hard_gates,
};
use everyindex::interpreter::{
    CLIPSTRAL_EMBEDDING_DIM, ClipstralSubprocessInterpreter, DecisionInput, DecisionInterpreter,
    DecisionQuestion, DecisionResult, InterpreterError, InterpreterSuite, OcrInterpreter,
    PdfInterpreter, VisualEmbeddingInterpreter,
};
use everyindex::launchd::{default_plist_path, validate_launchd_label};
use everyindex::mcp::McpServer;
use rusqlite::Connection;
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tempfile::TempDir;

struct EmptyOcr;
impl OcrInterpreter for EmptyOcr {
    fn name(&self) -> &str {
        "empty_ocr"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn extract_text(&self, _path: &Path) -> Result<String, InterpreterError> {
        Ok(String::new())
    }
}

struct EmptyPdf;
impl PdfInterpreter for EmptyPdf {
    fn name(&self) -> &str {
        "empty_pdf"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn extract_text(&self, _path: &Path) -> Result<String, InterpreterError> {
        Ok(String::new())
    }
}

struct UnitVisual;
impl VisualEmbeddingInterpreter for UnitVisual {
    fn name(&self) -> &str {
        "unit_visual"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn embed_text(&self, _text: &str) -> Result<Vec<f32>, InterpreterError> {
        let mut v = vec![0.0f32; CLIPSTRAL_EMBEDDING_DIM];
        v[0] = 1.0;
        Ok(v)
    }
    fn embed_image(&self, _path: &Path) -> Result<Vec<f32>, InterpreterError> {
        let mut v = vec![0.0f32; CLIPSTRAL_EMBEDDING_DIM];
        v[0] = 1.0;
        Ok(v)
    }
    fn embed_video_frames(&self, _frames: &[PathBuf]) -> Result<Vec<f32>, InterpreterError> {
        let mut v = vec![0.0f32; CLIPSTRAL_EMBEDDING_DIM];
        v[0] = 1.0;
        Ok(v)
    }
}

struct YesDecision;
impl DecisionInterpreter for YesDecision {
    fn model_id(&self) -> &str {
        "stub-clef"
    }
    fn evaluate(
        &self,
        _input: &DecisionInput,
        questions: &[DecisionQuestion],
    ) -> Result<Vec<DecisionResult>, InterpreterError> {
        Ok(questions
            .iter()
            .map(|q| DecisionResult {
                model_id: "stub-clef".to_string(),
                question_key: q.key.clone(),
                schema_version: q.schema_version.clone(),
                decision_type: "noul".to_string(),
                outcome: "yes".to_string(),
                score: None,
                confidence: 0.95,
                probabilities: BTreeMap::from([
                    ("yes".to_string(), 0.95),
                    ("no".to_string(), 0.05),
                ]),
            })
            .collect())
    }
}

#[cfg(unix)]
#[test]
fn clipstral_worker_times_out_and_cleans_up_process_group() {
    let interp = ClipstralSubprocessInterpreter::from_command(
        "sh",
        vec!["-c".to_string(), "sleep 30 & wait".to_string()],
        "hung-model",
    )
    .with_timeout(Duration::from_millis(150));

    let start = Instant::now();
    let err = interp
        .ping()
        .expect_err("hung Clipstral worker must time out");
    assert!(
        err.to_string().contains("timed out"),
        "expected timeout error, got: {err}"
    );
    assert!(
        start.elapsed() < Duration::from_secs(3),
        "timeout + drop cleanup took too long: {:?}",
        start.elapsed()
    );
}

#[test]
fn rclone_rfc3339_rejects_non_ascii_and_out_of_range_without_panicking() {
    use everyindex::connector::rclone::parse_rfc3339_ns;

    assert!(parse_rfc3339_ns("2026-04-12T18:30:45Z").is_some());
    assert!(parse_rfc3339_ns("2026-04-12T18:30:45+02:30").is_some());
    // Multi-byte UTF-8 straddling slice indices must return None rather than panic.
    assert!(parse_rfc3339_ns("éé-ééTéé:éé:ééZ123456").is_none());
    assert!(parse_rfc3339_ns("2026-04-12T25:00:00Z").is_none());
    assert!(parse_rfc3339_ns("2026-04-12T10:60:00Z").is_none());
    assert!(parse_rfc3339_ns("2026-04-12T10:00:00+0200").is_none());
    assert!(parse_rfc3339_ns("2026-04-12T10:00:00+25:00").is_none());
}

#[cfg(unix)]
#[test]
fn rclone_materialize_enforces_max_size_cap_before_copyto() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    let fake_rclone = tmp.path().join("fake_rclone.sh");
    let copyto_marker = tmp.path().join("copyto_was_called");
    std::fs::write(
        &fake_rclone,
        format!(
            "#!/bin/sh\n\
             if [ \"$1\" = \"lsjson\" ]; then\n\
               printf '[{{\"Path\":\"big.txt\",\"Name\":\"big.txt\",\"Size\":1024,\"MimeType\":\"text/plain\",\"ModTime\":\"2026-04-12T18:30:45Z\",\"IsDir\":false}}]'\n\
               exit 0\n\
             fi\n\
             touch \"{}\"\n\
             exit 0\n",
            copyto_marker.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_rclone, std::fs::Permissions::from_mode(0o755)).unwrap();

    let conn = RcloneConnector::new("gdrive:docs")
        .with_binary(&fake_rclone)
        .with_max_materialize_bytes(128);
    let scanned = conn.scan().unwrap();
    assert_eq!(scanned.len(), 1);

    let err = conn
        .materialize(&scanned[0].locator)
        .expect_err("oversized remote file must be rejected before copyto");
    assert!(
        err.to_string().contains("exceeds limit"),
        "expected size-limit error, got: {err}"
    );
    assert!(
        !copyto_marker.exists(),
        "copyto should not have been invoked when scanned size exceeds limit"
    );

    // Also enforce size cap on a fresh RcloneConnector (peek/triage path with no prior scan()).
    let fresh_conn = RcloneConnector::new("gdrive:docs")
        .with_binary(&fake_rclone)
        .with_max_materialize_bytes(128);
    let fresh_err = fresh_conn
        .materialize(&scanned[0].locator)
        .expect_err("fresh RcloneConnector must still enforce max_materialize_bytes via lsjson");
    assert!(fresh_err.to_string().contains("exceeds limit"));
    assert!(!copyto_marker.exists());

    // Also enforce size cap when lsjson reports unknown size (-1) and copyto writes > limit (S3).
    let unknown_size_rclone = tmp.path().join("unknown_size_rclone.sh");
    std::fs::write(
        &unknown_size_rclone,
        "#!/bin/sh\n\
         if [ \"$1\" = \"lsjson\" ]; then\n\
           printf '[{\"Path\":\"stream.txt\",\"Name\":\"stream.txt\",\"Size\":-1,\"MimeType\":\"text/plain\",\"ModTime\":\"2026-04-12T18:30:45Z\",\"IsDir\":false}]'\n\
           exit 0\n\
         fi\n\
         if [ \"$1\" = \"copyto\" ]; then\n\
           dd if=/dev/zero of=\"$3\" bs=1024 count=2 2>/dev/null\n\
           exit 0\n\
         fi\n\
         exit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&unknown_size_rclone, std::fs::Permissions::from_mode(0o755)).unwrap();
    let unknown_conn = RcloneConnector::new("gdrive:docs")
        .with_binary(&unknown_size_rclone)
        .with_max_materialize_bytes(512);
    let unknown_err = unknown_conn
        .materialize("rclone://gdrive/docs/stream.txt")
        .expect_err("copyto output exceeding cap must fail even when lsjson reports Size=-1");
    assert!(
        unknown_err.to_string().contains("exceeds limit")
            || unknown_err
                .to_string()
                .contains("exceeded maximum allowed size"),
        "unexpected error: {unknown_err}"
    );
}

#[cfg(unix)]
#[test]
fn local_folder_sync_survives_unreadable_subdir_and_preserves_existing_items() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("docs");
    let locked = root.join("locked");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::write(root.join("visible.txt"), "quarterly roadmap notes").unwrap();
    std::fs::write(locked.join("secret.txt"), "protected memo").unwrap();

    let catalog_path = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&catalog_path).unwrap();
    let suite = InterpreterSuite::new(Box::new(EmptyOcr), Box::new(EmptyPdf));
    catalog.register_local_source(&root, Some("docs")).unwrap();
    let first = catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(first.indexed, 2);
    assert!(first.errors.is_empty());

    // Lock the subdirectory so WalkDir encounters EACCES.
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let second = catalog.sync_source("docs", &suite).unwrap();
    // Restore permissions immediately so TempDir cleanup always succeeds.
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();

    assert!(
        !second.errors.is_empty(),
        "expected non-fatal scan error for unreadable directory"
    );
    assert_eq!(
        second.marked_stale, 0,
        "items inside an errored directory must not be falsely marked stale"
    );
    let matches = catalog
        .search(&SearchQuery::new("quarterly roadmap"))
        .unwrap();
    assert_eq!(matches.len(), 1);
    let protected = catalog.search(&SearchQuery::new("protected memo")).unwrap();
    assert_eq!(protected.len(), 1);
}

#[test]
fn mcp_search_blocks_image_path_outside_registered_sources_and_fixes_clamping_and_protocol() {
    let tmp = TempDir::new().unwrap();
    let src_dir = tmp.path().join("indexed");
    let outside_dir = tmp.path().join("outside");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::create_dir_all(&outside_dir).unwrap();

    let indexed_img = src_dir.join("cat.png");
    let outside_img = outside_dir.join("private.png");
    std::fs::write(&indexed_img, b"fake-png-1").unwrap();
    std::fs::write(&outside_img, b"fake-png-2").unwrap();
    std::fs::write(src_dir.join("note.txt"), "alpha beta gamma delta").unwrap();

    let catalog_path = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&catalog_path).unwrap();
    let suite = InterpreterSuite::new(Box::new(EmptyOcr), Box::new(EmptyPdf))
        .with_visual(Box::new(UnitVisual));
    catalog
        .register_local_source(&src_dir, Some("indexed"))
        .unwrap();
    catalog.sync_source("indexed", &suite).unwrap();
    catalog.set_visual_interpreter(Some(Box::new(UnitVisual)));

    let mut server = McpServer::new(catalog).with_decision_interpreter(Box::new(YesDecision));

    // 1. MCP image_path outside registered Sources is refused.
    let resp = server
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "search",
                "arguments": {
                    "image_path": outside_img.to_string_lossy()
                }
            }
        }))
        .unwrap();
    assert_eq!(resp["result"]["isError"], json!(true));
    assert!(
        resp["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("outside registered Sources")
    );

    // Also test a symlink inside a registered Source pointing outside: MCP must refuse it (S4).
    #[cfg(unix)]
    {
        let escape_link = src_dir.join("escape_link.png");
        std::os::unix::fs::symlink(&outside_img, &escape_link).unwrap();
        let resp_escape = server
            .handle_message(&json!({
                "jsonrpc": "2.0",
                "id": 21,
                "method": "tools/call",
                "params": {
                    "name": "search",
                    "arguments": {
                        "image_path": escape_link.to_string_lossy()
                    }
                }
            }))
            .unwrap();
        assert_eq!(resp_escape["result"]["isError"], json!(true));
        assert!(
            resp_escape["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("outside registered Sources")
        );

        // A FIFO inside a registered Source must be rejected immediately without blocking (O_NONBLOCK).
        // Run the MCP call in a helper thread with an independent channel timeout so any future
        // regression fails promptly rather than hanging CI.
        let fifo_path = src_dir.join("trap.png");
        let mkfifo_ok = std::process::Command::new("mkfifo")
            .arg(&fifo_path)
            .status()
            .unwrap()
            .success();
        assert!(mkfifo_ok);
        let fifo_catalog_path = catalog_path.clone();
        let fifo_path_str = fifo_path.to_string_lossy().into_owned();
        let (tx, rx) = std::sync::mpsc::channel();
        let fifo_thread = std::thread::spawn(move || {
            let mut cat = Catalog::open(&fifo_catalog_path).unwrap();
            cat.set_visual_interpreter(Some(Box::new(UnitVisual)));
            let mut srv = McpServer::new(cat);
            let resp = srv
                .handle_message(&json!({
                    "jsonrpc": "2.0",
                    "id": 22,
                    "method": "tools/call",
                    "params": {
                        "name": "search",
                        "arguments": {
                            "image_path": fifo_path_str
                        }
                    }
                }))
                .unwrap();
            let _ = tx.send(resp);
        });
        let resp_fifo = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("FIFO reference image must fail fast without blocking");
        fifo_thread.join().unwrap();
        assert_eq!(resp_fifo["result"]["isError"], json!(true));
    }

    // 2. MCP image_path inside registered Source works.
    let resp_ok = server
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "search",
                "arguments": {
                    "image_path": indexed_img.to_string_lossy(),
                    "include_self": true
                }
            }
        }))
        .unwrap();
    assert_eq!(resp_ok["result"]["isError"], json!(false));

    // 3. max_snippet_chars < 16 clamps honestly to 16 with clamped=true.
    let resp_clamp = server
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "search",
                "arguments": {
                    "query": "alpha",
                    "max_snippet_chars": 8
                }
            }
        }))
        .unwrap();
    let body: serde_json::Value =
        serde_json::from_str(resp_clamp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["applied_max_snippet_chars"], json!(16));
    assert_eq!(body["clamped"], json!(true));

    // 4. Empty source in search and triage returns an explicit argument error.
    let resp_search_empty_src = server
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 40,
            "method": "tools/call",
            "params": {
                "name": "search",
                "arguments": {
                    "query": "alpha",
                    "source": "   "
                }
            }
        }))
        .unwrap();
    assert_eq!(resp_search_empty_src["result"]["isError"], json!(true));

    let resp_triage = server
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "triage",
                "arguments": {
                    "question": "is_important",
                    "instructions": "Is this important?",
                    "query": "alpha",
                    "source": "   "
                }
            }
        }))
        .unwrap();
    assert_eq!(resp_triage["result"]["isError"], json!(true));

    // 5. Request with an `id` whose method starts with `notifications/` still gets a JSON-RPC error.
    let resp_notif = server
        .handle_message(&json!({
            "jsonrpc": "2.0",
            "id": "req-5",
            "method": "notifications/unknown"
        }))
        .expect("requests carrying an id must receive a JSON-RPC response");
    assert_eq!(resp_notif["id"], json!("req-5"));
    assert_eq!(resp_notif["error"]["code"], json!(-32601));
}

#[test]
fn fts_punctuation_query_and_exact_one_visual_similarity_work() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("docs");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("budget.txt"), "Q1 budget approval signed").unwrap();
    std::fs::write(dir.join("photo.png"), b"fake-png").unwrap();

    let catalog_path = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&catalog_path).unwrap();
    let suite = InterpreterSuite::new(Box::new(EmptyOcr), Box::new(EmptyPdf))
        .with_visual(Box::new(UnitVisual));
    catalog.register_local_source(&dir, Some("docs")).unwrap();
    catalog.sync_source("docs", &suite).unwrap();
    // 1. Standalone "-" punctuation token must not empty the FTS5 AND query (lexical-only).
    let matches = catalog.search(&SearchQuery::new("Q1 - budget")).unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].relative_path, "budget.txt");

    // 2. Exact 1.0 cosine similarity must pass min_visual_similarity = 1.0.
    catalog.set_visual_interpreter(Some(Box::new(UnitVisual)));
    let exact_vis = catalog
        .search(&SearchQuery::new("unrelated visual query").with_min_visual_similarity(1.0))
        .unwrap();
    assert!(
        exact_vis.iter().any(|m| m.relative_path == "photo.png"),
        "exact 1.0 visual match must survive min_visual_similarity=1.0: {exact_vis:?}"
    );
}

#[test]
fn icloud_eviction_preserves_item_id_and_decisions_and_clears_video_segments_and_fts() {
    let tmp = TempDir::new().unwrap();
    let icloud_root = tmp.path().join("CloudDocs");
    std::fs::create_dir_all(&icloud_root).unwrap();

    // Generate a 2-second test video inside the simulated iCloud Drive folder.
    let video_path = icloud_root.join("clip.mp4");
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=160x120:d=2",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&video_path)
        .status()
        .expect("ffmpeg must be available");
    assert!(status.success());

    struct VideoFrameOcr;
    impl OcrInterpreter for VideoFrameOcr {
        fn name(&self) -> &str {
            "video_frame_ocr"
        }
        fn version(&self) -> &str {
            "1"
        }
        fn extract_text(&self, _path: &Path) -> Result<String, InterpreterError> {
            Ok("unique_eviction_segment_marker".to_string())
        }
    }

    let catalog_path = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&catalog_path).unwrap();
    let suite = InterpreterSuite::new(Box::new(VideoFrameOcr), Box::new(EmptyPdf));
    catalog
        .register_source(
            SourceKind::IcloudDrive,
            icloud_root.to_str().unwrap(),
            Some("icloud"),
        )
        .unwrap();
    catalog.sync_source("icloud", &suite).unwrap();

    let initial_matches = catalog
        .search(&SearchQuery::new("unique_eviction_segment_marker").with_source("icloud"))
        .unwrap();
    assert_eq!(initial_matches.len(), 1);
    let original_item_id = initial_matches[0].item_id;
    let logical_locator = catalog
        .list_active_matches(Some("icloud"), 10, 120)
        .unwrap()
        .into_iter()
        .next()
        .unwrap()
        .locator;
    assert!(
        !catalog.list_segments(&logical_locator).unwrap().is_empty(),
        "materialized video must have segments"
    );

    // Attach a stored Decision to the item before eviction.
    let q = DecisionQuestion::noul("is_keeper", "Keep this clip?");
    let stored = catalog
        .evaluate_item_decisions(&logical_locator, None, &[q], &YesDecision)
        .unwrap();
    assert_eq!(stored.len(), 1);

    // Simulate iCloud evicting `clip.mp4` -> `.clip.mp4.icloud`.
    let video_bytes = std::fs::read(&video_path).unwrap();
    std::fs::remove_file(&video_path).unwrap();
    let placeholder = icloud_root.join(".clip.mp4.icloud");
    std::fs::write(&placeholder, b"bplist00evicted").unwrap();

    let evict_report = catalog.sync_source("icloud", &suite).unwrap();
    assert_eq!(evict_report.updated, 1);
    assert_eq!(evict_report.marked_stale, 0);

    // Item ID and stored Decisions must survive eviction, while segments are cleared.
    let peek_evicted = catalog
        .peek(
            &PeekRequest::new(&logical_locator)
                .with_view(PeekView::Metadata)
                .with_view(PeekView::Excerpts)
                .with_view(PeekView::Decisions),
        )
        .unwrap();
    assert_eq!(peek_evicted.item_id, original_item_id);
    assert_eq!(peek_evicted.decisions.len(), 1);
    assert!(
        catalog.list_segments(&logical_locator).unwrap().is_empty(),
        "evicting a video to cloud_only must clear its segments"
    );
    assert!(
        catalog
            .search(&SearchQuery::new("unique_eviction_segment_marker").with_source("icloud"))
            .unwrap()
            .is_empty(),
        "evicting a video to cloud_only must clear segment FTS5 rows"
    );

    // Materializing the evicted logical locator must return CloudOnlyItem.
    let conn = IcloudDriveConnector::new(&icloud_root);
    assert!(matches!(
        conn.materialize(&logical_locator),
        Err(ConnectorError::CloudOnlyItem(_))
    ));

    // Re-download: remove placeholder, restore `clip.mp4` -> same item_id preserved!
    std::fs::remove_file(&placeholder).unwrap();
    std::fs::write(&video_path, &video_bytes).unwrap();
    let redownload_report = catalog.sync_source("icloud", &suite).unwrap();
    assert_eq!(redownload_report.updated, 1);
    let peek_restored = catalog.peek(&PeekRequest::new(&logical_locator)).unwrap();
    assert_eq!(peek_restored.item_id, original_item_id);

    // S5 + S7: Simulate a legacy pre-upgrade Catalog row stored under `.clip.mp4.icloud`
    // with an attached Decision and a dangling segment; post-upgrade sync must reconcile the
    // locator in place (preserving item_id + Decision) and clear the dangling segment.
    std::fs::remove_file(&video_path).unwrap();
    std::fs::write(&placeholder, b"bplist00evicted").unwrap();
    catalog.sync_source("icloud", &suite).unwrap();
    drop(catalog);

    let db_path = tmp.path().join("catalog.sqlite");
    let raw = Connection::open(&db_path).unwrap();
    let placeholder_locator = std::fs::canonicalize(&placeholder)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    raw.execute(
        "UPDATE items SET locator = ?1 WHERE id = ?2",
        rusqlite::params![placeholder_locator, original_item_id],
    )
    .unwrap();
    raw.execute(
        "INSERT INTO segments (item_id, segment_index, start_ms, end_ms) VALUES (?1, 0, 0, 1000)",
        [original_item_id],
    )
    .unwrap();
    drop(raw);

    let mut reopened = Catalog::open(&db_path).unwrap();
    reopened.sync_source("icloud", &suite).unwrap();
    let reconciled = reopened
        .peek(
            &PeekRequest::new(&logical_locator)
                .with_view(PeekView::Metadata)
                .with_view(PeekView::Decisions),
        )
        .unwrap();
    assert_eq!(reconciled.item_id, original_item_id);
    assert_eq!(reconciled.decisions.len(), 1);
    assert!(
        reopened.list_segments(&logical_locator).unwrap().is_empty(),
        "unchanged cloud_only item must self-heal legacy dangling segments"
    );

    // S5 duplicate-row migration: when both a legacy `.clip.mp4.icloud` row and a logical
    // `clip.mp4` row already exist in the same Source, non-conflicting Decisions migrate onto
    // the logical row and conflicting Decisions deterministically retain the newest timestamp.
    drop(reopened);
    let raw = Connection::open(&db_path).unwrap();
    let source_id: i64 = raw
        .query_row(
            "SELECT source_id FROM items WHERE id = ?1",
            [original_item_id],
            |r| r.get(0),
        )
        .unwrap();
    raw.execute(
        "UPDATE decisions SET answer = 'no', created_at_ms = 100 WHERE item_id = ?1 AND question_key = 'is_keeper'",
        [original_item_id],
    )
    .unwrap();
    raw.execute(
        "INSERT INTO items (source_id, locator, relative_path, media_kind, size_bytes, modified_ns, content_hash, status, first_seen_at_ms, last_seen_at_ms, indexed_at_ms)
         VALUES (?1, ?2, 'clip.mp4', 'video', 15, 0, 'legacy-dup', 'stale', 1, 1, 1)",
        rusqlite::params![source_id, placeholder_locator],
    )
    .unwrap();
    let legacy_dup_id = raw.last_insert_rowid();
    // Newer conflicting `is_keeper` (ts=500 -> 'yes') + unique `is_starred` Decision on legacy row.
    raw.execute(
        "INSERT INTO decisions (item_id, segment_id, model_name, question_key, schema_version, decision_type, answer, confidence, probabilities_json, created_at_ms)
         VALUES (?1, NULL, 'stub-clef', 'is_keeper', ?2, 'noul', 'yes', 0.99, '{}', 500),
                (?1, NULL, 'stub-clef', 'is_starred', ?2, 'noul', 'yes', 0.91, '{}', 300)",
        rusqlite::params![legacy_dup_id, everyindex::interpreter::DEFAULT_DECISION_SCHEMA_VERSION],
    )
    .unwrap();
    drop(raw);

    let mut reopened2 = Catalog::open(&db_path).unwrap();
    reopened2.sync_source("icloud", &suite).unwrap();
    let merged_decisions = reopened2.list_decisions(&logical_locator, None).unwrap();
    assert_eq!(
        merged_decisions.len(),
        2,
        "expected merged decisions: {merged_decisions:?}"
    );
    let keeper = merged_decisions
        .iter()
        .find(|d| d.question_key == "is_keeper")
        .unwrap();
    assert_eq!(
        keeper.outcome, "yes",
        "newer conflicting Decision on legacy placeholder row must win deterministically"
    );
    assert!(
        merged_decisions
            .iter()
            .any(|d| d.question_key == "is_starred"),
        "non-conflicting Decision on legacy placeholder row must be preserved"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn peek_keyframe_handles_apple_heic_images_and_heif_classification() {
    assert_eq!(
        LocalFolderConnector::classify_extension(Path::new("photo.heif")),
        Some(ItemMediaKind::Image)
    );

    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("photos");
    std::fs::create_dir_all(&dir).unwrap();
    let png_path = tmp.path().join("seed.png");
    let heic_path = dir.join("capture.heic");

    let status = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=256x192",
            "-frames:v",
            "1",
        ])
        .arg(&png_path)
        .status()
        .unwrap();
    assert!(status.success());

    let sips_status = std::process::Command::new("sips")
        .args(["-s", "format", "heic"])
        .arg(&png_path)
        .arg("--out")
        .arg(&heic_path)
        .status()
        .unwrap();
    assert!(sips_status.success());

    let catalog_path = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&catalog_path).unwrap();
    let suite = InterpreterSuite::new(Box::new(EmptyOcr), Box::new(EmptyPdf));
    catalog.register_local_source(&dir, Some("photos")).unwrap();
    catalog.sync_source("photos", &suite).unwrap();

    let peeked = catalog
        .peek(
            &PeekRequest::new(heic_path.to_str().unwrap())
                .with_view(PeekView::Metadata)
                .with_view(PeekView::Keyframe)
                .with_keyframe_max_dim(128),
        )
        .unwrap();
    let kf = peeked
        .keyframe
        .expect("HEIC peek --keyframe must return a JPEG keyframe");
    assert_eq!(kf.mime_type, "image/jpeg");
    assert!(kf.width <= 128 && kf.height <= 128 && kf.width > 0 && kf.height > 0);
}

#[test]
fn triage_errors_when_textless_image_cannot_be_materialized_and_legacy_duplicate_decisions_migrate()
{
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().join("imgs");
    std::fs::create_dir_all(&dir).unwrap();
    let img_path = dir.join("missing_later.png");
    std::fs::write(&img_path, b"not-a-valid-png").unwrap();

    let db_path = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&db_path).unwrap();
    let suite = InterpreterSuite::new(Box::new(EmptyOcr), Box::new(EmptyPdf));
    catalog.register_local_source(&dir, Some("imgs")).unwrap();
    catalog.sync_source("imgs", &suite).unwrap();

    let canonical_img = std::fs::canonicalize(&img_path).unwrap();
    let canonical_img_str = canonical_img.to_string_lossy().into_owned();

    // Remove the image on disk so materialization fails; triage must return Err, not grade filename only.
    std::fs::remove_file(&img_path).unwrap();
    let q = DecisionQuestion::noul("is_blurry", "Is this blurry?");
    let err = catalog
        .evaluate_item_decisions(&canonical_img_str, None, &[q], &YesDecision)
        .expect_err("textless unmaterializable image must fail triage instead of grading filename");
    assert!(
        err.to_string().contains("does not exist") || err.to_string().contains("source"),
        "unexpected error: {err}"
    );
    drop(catalog);

    // Simulate a legacy DB (user_version = 0, no idx_decisions_unique) containing duplicate decision rows.
    let raw = Connection::open(&db_path).unwrap();
    raw.execute_batch("DROP INDEX idx_decisions_unique; PRAGMA user_version = 0;")
        .unwrap();
    let item_id: i64 = raw
        .query_row("SELECT id FROM items LIMIT 1", [], |r| r.get(0))
        .unwrap();
    raw.execute(
        "INSERT INTO decisions (item_id, segment_id, model_name, question_key, schema_version, decision_type, answer, confidence, probabilities_json, created_at_ms)
         VALUES (?1, NULL, 'clef', 'is_clutter', '1', 'noul', 'NO', 0.6, '{}', 100),
                (?1, NULL, 'clef', 'is_clutter', '1', 'noul', 'YES', 0.9, '{}', 200)",
        [item_id],
    )
    .unwrap();
    drop(raw);

    // Re-opening must deduplicate legacy rows cleanly and recreate idx_decisions_unique.
    let reopened = Catalog::open(&db_path).unwrap();
    let decisions = reopened.list_decisions(&canonical_img_str, None).unwrap();
    assert_eq!(decisions.len(), 1);
    assert_eq!(decisions[0].outcome, "YES");
    let _ = TriageOptions::default();
}

#[test]
fn launchd_rejects_traversal_labels() {
    assert!(validate_launchd_label("com.everyindex.sync").is_ok());
    assert!(validate_launchd_label("../evil").is_err());
    assert!(validate_launchd_label("a/b").is_err());
    assert!(validate_launchd_label("").is_err());
    let plist = default_plist_path("../evil");
    assert!(
        !plist.to_string_lossy().contains(".."),
        "default_plist_path must neutralize traversal: {}",
        plist.display()
    );
}

#[cfg(feature = "eval")]
#[test]
fn eval_hard_gates_and_symlink_containment_work() {
    // Eval hard gates must NOT drop clef.keeper_fp_rate_at_threshold when another failure is present.
    let scorecard = Scorecard {
        schema_version: "1".to_string(),
        timestamp: "2026-12-07T00:00:00Z".to_string(),
        config: EvalConfig {
            suite: "clef".to_string(),
            answer_key_name: "test".to_string(),
            answer_key_path: "evals/answer_key.json".to_string(),
            private_mode: false,
            visual_enabled: false,
            speech_enabled: false,
            semantic_enabled: false,
            semantic_model: None,
            segment_window_secs: 15,
            max_regression: 0.05,
            clipstral_model: None,
            clipstral_preset: None,
            corpus_fingerprint: Some("fp".to_string()),
        },
        sync: SyncMetrics {
            items_indexed: 1,
            sync_elapsed_ms: 1,
            catalog_bytes: 10,
            ..SyncMetrics::default()
        },
        retrieval: None,
        clef: Some(ClefScorecard {
            model_id: "clef-flash".to_string(),
            confidence_threshold: 0.85,
            max_keeper_fp_rate: 0.0,
            evaluated_count: 2,
            clutter_total: 1,
            clutter_caught_at_threshold: 1,
            clutter_recall_at_threshold: 1.0,
            keeper_total: 1,
            keeper_false_positives_at_threshold: 0,
            keeper_fp_rate_at_threshold: 0.0,
            category_correct: 0,
            category_total: 0,
            category_accuracy: 1.0,
            decision_filter_verified: false,
            decision_filter_matches: 0,
            p50_latency_ms: 1.0,
            p95_latency_ms: 1.0,
            total_elapsed_ms: 2,
            case_results: Vec::new(),
        }),
        agent: None,
    };
    let diff = BaselineDiff {
        max_regression: 0.05,
        status: DiffStatus::Regressed,
        metrics: vec![MetricDiff {
            metric: "clef.keeper_fp_rate_at_threshold".to_string(),
            baseline: 0.0,
            current: 0.1,
            delta: 0.1,
            gated: true,
            status: DiffStatus::Regressed,
        }],
        regressions: Vec::new(),
        improvements: Vec::new(),
        coverage_mismatches: Vec::new(),
    };
    let failures = evaluate_all_hard_gates(&scorecard, Some(&diff));
    assert!(
        failures
            .iter()
            .any(|f| f.contains("clef.keeper_fp_rate_at_threshold")),
        "clef keeper_fp regression must not be suppressed when decision_filter_verified also fails: {failures:?}"
    );

    // Symlink-before-`..` containment test.
    #[cfg(unix)]
    {
        let tmp = TempDir::new().unwrap();
        let target = tmp.path().join("repo").join("subdir");
        std::fs::create_dir_all(&target).unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let link = outside.join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let resolved = canonicalize_with_existing_ancestor(&link.join("..").join("escape.json"));
        let canonical_repo = std::fs::canonicalize(tmp.path().join("repo")).unwrap();
        assert_eq!(resolved, canonical_repo.join("escape.json"));
    }
}
