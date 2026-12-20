//! End-to-end tests for cross-platform loopback HTTP visual embeddings (`--visual-url`, ADR 0030).
//! Synthetic loopback servers only; no model downloads or external binaries required.
mod common;

use common::{MockHttpResponse, spawn_mock_http_server};
use everyindex::catalog::{Catalog, SearchQuery};
use everyindex::connector::SourceKind;
use everyindex::interpreter::{
    CLIPSTRAL_EMBEDDING_DIM, HttpVisualEmbeddingInterpreter, InterpreterSuite,
    VisualEmbeddingInterpreter, embedding_to_le_bytes,
};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// Minimal valid 1x1 RGB PNG with an embedded `tEXt` chunk before `IEND` so each fixture has
/// distinct base64 bytes while passing strict PNG chunk framing validation.
fn tiny_png(tag_byte: u8) -> Vec<u8> {
    let mut bytes = vec![
        0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, // PNG signature
        0x00, 0x00, 0x00, 0x0D, b'I', b'H', b'D', b'R', // IHDR len + type
        0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, // 1x1
        0x08, 0x02, 0x00, 0x00, 0x00, // 8-bit RGB
        0x90, 0x77, 0x53, 0xDE, // IHDR CRC
        0x00, 0x00, 0x00, 0x0C, b'I', b'D', b'A', b'T', // IDAT
        0x08, 0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, // zlib
        0x18, 0xDD, 0x8D, 0xB0, // IDAT CRC
        0x00, 0x00, 0x00, 0x03, b't', b'E', b'X', b't', // tEXt len=3
        b'k', 0x00, tag_byte, // keyword + NUL + tag
        0x00, 0x00, 0x00, 0x00, // placeholder CRC (framing validated)
        0x00, 0x00, 0x00, 0x00, b'I', b'E', b'N', b'D', // IEND
        0xAE, 0x42, 0x60, 0x82,
    ];
    let _ = &mut bytes;
    bytes
}

fn axis_vec(axis: usize) -> Vec<f32> {
    let mut v = vec![0.0; CLIPSTRAL_EMBEDDING_DIM];
    v[axis] = 5.0;
    v
}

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
        "{:?} failed:\nstdout: {}\nstderr: {}",
        cmd,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
    out
}

#[test]
fn http_visual_text_image_video_batch_pooling_subsampling_and_error_validation() {
    let tmp = tempfile::tempdir().unwrap();
    let img_a = tmp.path().join("frame_a.png");
    let img_b = tmp.path().join("frame_b.png");
    fs::write(&img_a, tiny_png(b'A')).unwrap();
    fs::write(&img_b, tiny_png(b'B')).unwrap();

    // 20 frames to verify even subsampling to 16 frames (preserving first and last frame).
    let mut many_frames = Vec::new();
    for i in 0..20u8 {
        let p = tmp.path().join(format!("seq_{i:02}.png"));
        fs::write(&p, tiny_png(b'0' + i)).unwrap();
        many_frames.push(p);
    }
    let last_frame_b64 = everyindex::interpreter::encode_base64(&tiny_png(b'0' + 19));
    let last_frame_b64_srv = last_frame_b64.clone();

    let server = spawn_mock_http_server(move |req| {
        assert_eq!(req.method, "POST");
        assert!(
            !req.body.contains("frame_a.png") && !req.body.contains("seq_"),
            "raw filesystem path leaked into HTTP body"
        );
        let body: Value = serde_json::from_str(&req.body).unwrap();
        let input = body["input"].as_array().unwrap();
        match req.path.as_str() {
            "/v1/embeddings" => {
                assert_eq!(body["model"], "siglip2-1024");
                if input.len() == 1 && input[0].is_string() {
                    assert_eq!(input[0], "red barn");
                    MockHttpResponse::ok_json(&json!({
                        "data": [{"index": 0, "embedding": axis_vec(0)}]
                    }))
                } else if input.len() == 1 {
                    let url = input[0]["image_url"]["url"].as_str().unwrap();
                    assert!(url.starts_with("data:image/png;base64,"), "{url}");
                    assert_eq!(input[0]["type"], "image_url");
                    MockHttpResponse::ok_json(&json!({
                        "data": [{"index": 0, "embedding": axis_vec(1)}]
                    }))
                } else if input.len() == 2 {
                    // Return out of order to verify index restoration + mean-pooling.
                    MockHttpResponse::ok_json(&json!({
                        "data": [
                            {"index": 1, "embedding": axis_vec(3)},
                            {"index": 0, "embedding": axis_vec(2)},
                        ]
                    }))
                } else {
                    assert_eq!(input.len(), 16, "must subsample >16 frames to 16");
                    let last_url = input[15]["image_url"]["url"].as_str().unwrap();
                    assert!(
                        last_url.ends_with(&last_frame_b64_srv),
                        "even subsampling must preserve the final frame"
                    );
                    let data: Vec<Value> = (0..16)
                        .map(|idx| json!({"index": idx, "embedding": axis_vec(5)}))
                        .collect();
                    MockHttpResponse::ok_json(&json!({"data": data}))
                }
            }
            "/custom/vision" => {
                assert!(
                    body.get("model").is_none(),
                    "omitted model must stay absent"
                );
                MockHttpResponse::ok_json(&json!({
                    "data": [{"index": 0, "embedding": axis_vec(4)}]
                }))
            }
            "/bad-dim" => MockHttpResponse::ok_json(&json!({
                "data": [{"index": 0, "embedding": [1.0, 2.0, 3.0]}]
            })),
            "/dup-index" => MockHttpResponse::ok_json(&json!({
                "data": [
                    {"index": 0, "embedding": axis_vec(0)},
                    {"index": 0, "embedding": axis_vec(1)},
                ]
            })),
            "/zero-norm" => MockHttpResponse::ok_json(&json!({
                "data": [{"index": 0, "embedding": vec![0.0f32; CLIPSTRAL_EMBEDDING_DIM]}]
            })),
            "/fail" => MockHttpResponse::status(500, "boom"),
            other => panic!("unexpected path: {other}"),
        }
    })
    .expect_requests(9);

    let client = HttpVisualEmbeddingInterpreter::new(server.url(), Some("siglip2-1024")).unwrap();
    assert_eq!(client.name(), "http_visual");
    assert_eq!(client.version(), "v1:siglip2-1024");

    let text_vec = client.embed_text("red barn").unwrap();
    assert!((text_vec[0] - 1.0).abs() < 1e-6);

    let img_vec = client.embed_image(&img_a).unwrap();
    assert!((img_vec[1] - 1.0).abs() < 1e-6);

    let pooled = client
        .embed_video_frames(&[img_a.clone(), img_b.clone()])
        .unwrap();
    let expected = std::f32::consts::FRAC_1_SQRT_2;
    assert!((pooled[2] - expected).abs() < 1e-6);
    assert!((pooled[3] - expected).abs() < 1e-6);

    let subsampled = client.embed_video_frames(&many_frames).unwrap();
    assert!((subsampled[5] - 1.0).abs() < 1e-6);

    // Non-root custom path without `--visual-model`.
    let custom =
        HttpVisualEmbeddingInterpreter::new(&format!("{}/custom/vision", server.url()), None)
            .unwrap();
    assert_eq!(custom.version(), "v1:default");
    let custom_vec = custom.embed_query_image(&img_b).unwrap();
    assert!((custom_vec[4] - 1.0).abs() < 1e-6);

    // Invalid payloads and errors must fail cleanly.
    let bad_dim =
        HttpVisualEmbeddingInterpreter::new(&format!("{}/bad-dim", server.url()), None).unwrap();
    assert!(bad_dim.embed_text("test").is_err());

    let dup_idx =
        HttpVisualEmbeddingInterpreter::new(&format!("{}/dup-index", server.url()), None).unwrap();
    assert!(
        dup_idx
            .embed_video_frames(&[img_a.clone(), img_b.clone()])
            .is_err()
    );

    let zero =
        HttpVisualEmbeddingInterpreter::new(&format!("{}/zero-norm", server.url()), None).unwrap();
    assert!(zero.embed_text("test").is_err());

    let failing =
        HttpVisualEmbeddingInterpreter::new(&format!("{}/fail", server.url()), None).unwrap();
    assert!(failing.embed_text("test").is_err());

    // Local validation before hitting the network (and no path leakage in error messages).
    assert!(client.embed_text("   ").is_err());
    assert!(client.embed_video_frames(&[]).is_err());
    let empty_img = tmp.path().join("empty_secret_name.png");
    fs::write(&empty_img, b"").unwrap();
    let empty_err = client.embed_image(&empty_img).unwrap_err().to_string();
    assert!(
        !empty_err.contains("empty_secret_name"),
        "error leaked path: {empty_err}"
    );
    let dir_err = client.embed_image(tmp.path()).unwrap_err().to_string();
    assert!(
        !dir_err.contains(&tmp.path().display().to_string()),
        "error leaked dir path: {dir_err}"
    );

    server.join().unwrap();
}

#[test]
fn cli_http_visual_sync_search_image_query_mcp_and_model_space_isolation() {
    let tmp = tempfile::tempdir().unwrap();
    let photos = tmp.path().join("photos");
    fs::create_dir(&photos).unwrap();
    let barn_bytes = tiny_png(b'R');
    let lake_bytes = tiny_png(b'B');
    fs::write(photos.join("red_barn.png"), &barn_bytes).unwrap();
    fs::write(photos.join("blue_lake.png"), &lake_bytes).unwrap();
    let query_ref = tmp.path().join("ref_lake.png");
    fs::write(&query_ref, &lake_bytes).unwrap();

    let barn_b64 = everyindex::interpreter::encode_base64(&barn_bytes);
    let lake_b64 = everyindex::interpreter::encode_base64(&lake_bytes);
    let barn_b64_srv = barn_b64.clone();
    let lake_b64_srv = lake_b64.clone();

    let server = spawn_mock_http_server(move |req| {
        assert_eq!(req.path, "/v1/embeddings");
        let body: Value = serde_json::from_str(&req.body).unwrap();
        let model = body["model"].as_str().unwrap_or("");
        if model == "vis-broken" {
            return MockHttpResponse::status(500, "model failure");
        }
        let offset = if model == "vis-v2" { 10 } else { 0 };
        let input = body["input"].as_array().unwrap();
        let data: Vec<Value> = input
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let axis = if let Some(text) = item.as_str() {
                    if text.contains("barn") {
                        offset
                    } else {
                        offset + 1
                    }
                } else {
                    let url = item["image_url"]["url"].as_str().unwrap();
                    if url.ends_with(&barn_b64_srv) {
                        offset
                    } else if url.ends_with(&lake_b64_srv) {
                        offset + 1
                    } else {
                        offset + 2
                    }
                };
                json!({"index": index, "embedding": axis_vec(axis)})
            })
            .collect();
        MockHttpResponse::ok_json(&json!({"data": data}))
    });

    success(
        eidx(tmp.path())
            .args(["source", "add", "--name", "photos"])
            .arg(&photos),
    );

    // 1. Sync with vis-v1 via EIDX_VISUAL_URL env var (overriding bogus EIDX_CLIPSTRAL_CMD).
    success(
        eidx(tmp.path())
            .env("EIDX_VISUAL_URL", server.url())
            .env("EIDX_VISUAL_MODEL", "vis-v1")
            .env("EIDX_CLIPSTRAL_CMD", "nonexistent-clipstral-cmd")
            .env("HTTP_PROXY", "http://192.0.2.1:1")
            .env("http_proxy", "http://192.0.2.1:1")
            .args(["--no-semantic", "--no-rerank", "sync"]),
    );

    // 2. Text-to-image search finds red_barn.png first.
    let text_out = success(eidx(tmp.path()).args([
        "--visual-url",
        server.url(),
        "--visual-model",
        "vis-v1",
        "--no-semantic",
        "--no-rerank",
        "--json",
        "search",
        "sunset red barn",
    ]));
    let text_hits: Value = serde_json::from_slice(&text_out.stdout).unwrap();
    let matches = text_hits.as_array().unwrap();
    assert!(!matches.is_empty(), "{text_hits}");
    assert_eq!(matches[0]["relative_path"], "red_barn.png");

    // 3. Reference image-to-image search finds blue_lake.png first.
    let img_out = success(eidx(tmp.path()).args([
        "--visual-url",
        server.url(),
        "--visual-model",
        "vis-v1",
        "--no-semantic",
        "--no-rerank",
        "--json",
        "search",
        "--image",
        query_ref.to_str().unwrap(),
    ]));
    let img_hits: Value = serde_json::from_slice(&img_out.stdout).unwrap();
    assert_eq!(
        img_hits.as_array().unwrap()[0]["relative_path"],
        "blue_lake.png"
    );

    // 4. `eidx mcp serve` works end-to-end with EIDX_VISUAL_URL, ignores HTTP_PROXY, and
    //    overrides EIDX_CLIPSTRAL_CMD for both text and reference-image tool calls.
    let mcp_ref = photos.join("mcp_ref_lake.png");
    fs::write(&mcp_ref, &lake_bytes).unwrap();
    let mut mcp = eidx(tmp.path())
        .env("EIDX_VISUAL_URL", server.url())
        .env("EIDX_VISUAL_MODEL", "vis-v1")
        .env("EIDX_CLIPSTRAL_CMD", "nonexistent-clipstral-cmd")
        .env("HTTP_PROXY", "http://192.0.2.1:1")
        .args(["--no-semantic", "--no-rerank", "mcp", "serve"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        let stdin = mcp.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            "{}",
            json!({
                "jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocolVersion": "2025-03-26", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}}
            })
        )
        .unwrap();
        writeln!(
            stdin,
            "{}",
            json!({
                "jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": "search", "arguments": {"query": "sunset red barn"}}
            })
        )
        .unwrap();
        writeln!(
            stdin,
            "{}",
            json!({
                "jsonrpc": "2.0", "id": 3, "method": "tools/call",
                "params": {"name": "search", "arguments": {"image_path": mcp_ref}}
            })
        )
        .unwrap();
    }
    drop(mcp.stdin.take());
    let mut reader = BufReader::new(mcp.stdout.take().unwrap());
    let mut lines = Vec::new();
    for _ in 0..3 {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        lines.push(serde_json::from_str::<Value>(&line).unwrap());
    }
    let mcp_status = mcp.wait().unwrap();
    assert!(mcp_status.success());
    let mcp_text_str = lines[1]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(mcp_text_str.contains("red_barn.png"), "{mcp_text_str}");
    let mcp_img_str = lines[2]["result"]["content"][0]["text"].as_str().unwrap();
    assert!(mcp_img_str.contains("blue_lake.png"), "{mcp_img_str}");
    fs::remove_file(&mcp_ref).unwrap();

    // 5. Switching to vis-v2 BEFORE syncing must NOT compare against vis-v1 vectors!
    let mismatched_out = success(eidx(tmp.path()).args([
        "--visual-url",
        server.url(),
        "--visual-model",
        "vis-v2",
        "--no-semantic",
        "--no-rerank",
        "--json",
        "search",
        "--image",
        query_ref.to_str().unwrap(),
    ]));
    let mismatched_hits: Value = serde_json::from_slice(&mismatched_out.stdout).unwrap();
    assert_eq!(
        mismatched_hits.as_array().unwrap().len(),
        0,
        "incompatible visual model must not search vis-v1 vectors: {mismatched_hits}"
    );

    // 6. Syncing with vis-v2 backfills cleanly and makes vis-v2 searchable.
    success(eidx(tmp.path()).args([
        "--visual-url",
        server.url(),
        "--visual-model",
        "vis-v2",
        "--no-semantic",
        "--no-rerank",
        "sync",
    ]));
    let v2_out = success(eidx(tmp.path()).args([
        "--visual-url",
        server.url(),
        "--visual-model",
        "vis-v2",
        "--no-semantic",
        "--no-rerank",
        "--json",
        "search",
        "--image",
        query_ref.to_str().unwrap(),
    ]));
    let v2_hits: Value = serde_json::from_slice(&v2_out.stdout).unwrap();
    assert_eq!(
        v2_hits.as_array().unwrap()[0]["relative_path"],
        "blue_lake.png"
    );

    // 7. A failing replacement Sync (vis-broken) must preserve existing vis-v2 embeddings.
    let _ = eidx(tmp.path())
        .args([
            "--visual-url",
            server.url(),
            "--visual-model",
            "vis-broken",
            "--no-semantic",
            "--no-rerank",
            "sync",
        ])
        .output()
        .unwrap();
    let conn = Connection::open(tmp.path().join("catalog.sqlite")).unwrap();
    let versions: Vec<String> = conn
        .prepare("SELECT interpreter_version FROM embeddings ORDER BY id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(versions, vec!["v1:vis-v2", "v1:vis-v2"]);
}

#[test]
fn video_segment_visual_search_and_over_4096_exact_fallback_preserve_model_isolation() {
    let tmp = tempfile::tempdir().unwrap();
    let media = tmp.path().join("media");
    fs::create_dir(&media).unwrap();
    let photo = media.join("cabin.png");
    fs::write(&photo, tiny_png(b'C')).unwrap();

    let server = spawn_mock_http_server(|req| {
        let body: Value = serde_json::from_str(&req.body).unwrap();
        let input = body["input"].as_array().unwrap();
        let data: Vec<Value> = input
            .iter()
            .enumerate()
            .map(|(idx, _)| json!({"index": idx, "embedding": axis_vec(7)}))
            .collect();
        MockHttpResponse::ok_json(&json!({"data": data}))
    });

    let db = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&db).unwrap();
    catalog
        .register_source(
            SourceKind::LocalFolder,
            media.to_str().unwrap(),
            Some("media"),
        )
        .unwrap();
    let interp_v1 = HttpVisualEmbeddingInterpreter::new(server.url(), Some("vis-v1")).unwrap();
    let suite = InterpreterSuite::native().with_visual(Box::new(interp_v1));
    let report = catalog.sync_source("media", &suite).unwrap();
    assert_eq!(report.indexed, 1);

    // Insert a video item + Segment with the exact `+video-frames-v2` version tag written by Sync,
    // plus 4,100 unrelated `clipstral_mlx` embeddings that saturate global top-4096 kNN so the
    // exact `vec_distance_L2` fallback path with `model = Some(...)` is exercised too!
    {
        let conn = Connection::open(&db).unwrap();
        let source_id: i64 = conn
            .query_row("SELECT id FROM sources WHERE name = 'media'", [], |r| {
                r.get(0)
            })
            .unwrap();
        conn.execute(
            "INSERT INTO items (source_id, locator, relative_path, media_kind, status, size_bytes, modified_ns, content_hash, first_seen_at_ms, last_seen_at_ms)
             VALUES (?1, ?2, 'clip.mp4', 'video', 'active', 1000, 1, 'h_vid', 1, 1)",
            params![source_id, media.join("clip.mp4").display().to_string()],
        )
        .unwrap();
        let vid_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO segments (item_id, segment_index, start_ms, end_ms) VALUES (?1, 0, 0, 15000)",
            [vid_id],
        )
        .unwrap();
        let seg_id = conn.last_insert_rowid();

        // Video Segment embedding stored with `v1:vis-v1+video-frames-v2`.
        let mut vid_vec = vec![0.0f32; CLIPSTRAL_EMBEDDING_DIM];
        vid_vec[7] = 1.0;
        let vid_blob = embedding_to_le_bytes(&vid_vec);
        conn.execute(
            "INSERT INTO embeddings (item_id, segment_id, interpreter_name, interpreter_version, created_at_ms)
             VALUES (?1, ?2, 'http_visual', 'v1:vis-v1+video-frames-v2', 1)",
            params![vid_id, seg_id],
        )
        .unwrap();
        let vid_emb_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO vec_embeddings (rowid, embedding) VALUES (?1, ?2)",
            params![vid_emb_id, vid_blob],
        )
        .unwrap();

        // Saturate global top-4096 with 4,100 `clipstral_mlx` embeddings on the exact same axis.
        conn.execute(
            "INSERT INTO items (source_id, locator, relative_path, media_kind, status, size_bytes, modified_ns, content_hash, first_seen_at_ms, last_seen_at_ms)
             VALUES (?1, ?2, 'clipstral_other.png', 'image', 'active', 100, 1, 'h_other', 1, 1)",
            params![source_id, media.join("clipstral_other.png").display().to_string()],
        )
        .unwrap();
        let other_id = conn.last_insert_rowid();
        let tx = conn.unchecked_transaction().unwrap();
        {
            let mut emb_stmt = tx
                .prepare(
                    "INSERT INTO embeddings (item_id, segment_id, interpreter_name, interpreter_version, created_at_ms)
                     VALUES (?1, NULL, 'clipstral_mlx', 'legacy@8bit', 1)",
                )
                .unwrap();
            let mut vec_stmt = tx
                .prepare("INSERT INTO vec_embeddings (rowid, embedding) VALUES (?1, ?2)")
                .unwrap();
            for _ in 0..4100 {
                emb_stmt.execute([other_id]).unwrap();
                let rid = tx.last_insert_rowid();
                vec_stmt.execute(params![rid, &vid_blob]).unwrap();
            }
        }
        tx.commit().unwrap();
    }

    // Reopen Catalog with `http_visual` (`vis-v1`): must find BOTH `clip.mp4` video Segment
    // (`v1:vis-v1+video-frames-v2`) AND `cabin.png` (`v1:vis-v1`) via the >4096 exact fallback,
    // and NEVER return `clipstral_other.png`!
    let mut cat_v1 = Catalog::open(&db).unwrap();
    cat_v1.set_visual_interpreter(Some(Box::new(
        HttpVisualEmbeddingInterpreter::new(server.url(), Some("vis-v1")).unwrap(),
    )));

    let text_hits = cat_v1.search(&SearchQuery::new("video scene")).unwrap();
    let paths: Vec<&str> = text_hits.iter().map(|m| m.relative_path.as_str()).collect();
    assert!(
        paths.contains(&"clip.mp4"),
        "video Segment missing: {paths:?}"
    );
    assert!(paths.contains(&"cabin.png"), "image missing: {paths:?}");
    assert!(
        !paths.contains(&"clipstral_other.png"),
        "clipstral_mlx leaked into http_visual search: {paths:?}"
    );

    // Reference image search must also match the `+video-frames-v2` video Segment!
    let img_hits = cat_v1
        .search(&SearchQuery::from_image(&photo).with_exclude_self(true))
        .unwrap();
    assert_eq!(img_hits.len(), 1, "{img_hits:?}");
    assert_eq!(img_hits[0].relative_path, "clip.mp4");
    assert!(img_hits[0].segment_id.is_some());

    // Switching to `vis-v2` excludes both `vis-v1` images and `vis-v1+video-frames-v2` video Segments.
    let mut cat_v2 = Catalog::open(&db).unwrap();
    cat_v2.set_visual_interpreter(Some(Box::new(
        HttpVisualEmbeddingInterpreter::new(server.url(), Some("vis-v2")).unwrap(),
    )));
    let v2_hits = cat_v2
        .search(&SearchQuery::from_image(&photo).with_exclude_self(false))
        .unwrap();
    assert!(
        v2_hits.is_empty(),
        "vis-v2 must not match vis-v1 rows: {v2_hits:?}"
    );
}

#[test]
fn cli_visual_url_validation_doctor_redaction_config_generation_and_setup_dry_run() {
    let tmp = tempfile::tempdir().unwrap();

    // 1. Non-loopback URL, whitespace-only URL, and control-char model rejected BEFORE Catalog.
    for args in [
        vec!["--visual-url", "http://192.0.2.3:8082", "status"],
        vec!["--visual-url", "   ", "status"],
        vec![
            "--visual-url",
            "http://127.0.0.1:8082",
            "--visual-model",
            "bad\nmodel",
            "status",
        ],
    ] {
        let bad = eidx(tmp.path()).args(&args).output().unwrap();
        assert!(!bad.status.success(), "expected failure for {args:?}");
    }
    assert!(!tmp.path().join("catalog.sqlite").exists());

    // Empty EIDX_VISUAL_URL="" acts as unset.
    let empty_env_doc = success(
        eidx(tmp.path())
            .env("EIDX_VISUAL_URL", "")
            .env("EIDX_VISUAL_MODEL", "")
            .args(["--no-semantic", "--no-rerank", "--json", "doctor"]),
    );
    let empty_doc_json: Value = serde_json::from_slice(&empty_env_doc.stdout).unwrap();
    let empty_vis = empty_doc_json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "visual_search")
        .unwrap();
    assert_eq!(empty_vis["status"], "ok");
    assert!(
        empty_vis["detail"].as_str().unwrap().contains("off"),
        "{empty_vis}"
    );

    // 2. Doctor probes --visual-url with BOTH text + image_url, marks clipstral_helper & uv unused,
    //    fixes duplicate "HTTP HTTP", and redacts URL & model.
    let server = spawn_mock_http_server(|req| {
        assert_eq!(req.path, "/v1/embeddings");
        let body: Value = serde_json::from_str(&req.body).unwrap();
        assert_eq!(body["model"], "secret-vision-tag");
        let input = body["input"].as_array().unwrap();
        assert_eq!(input.len(), 2, "probe must test text + image_url");
        assert_eq!(input[0], "everyindex");
        assert_eq!(input[1]["type"], "image_url");
        assert!(
            input[1]["image_url"]["url"]
                .as_str()
                .unwrap()
                .starts_with("data:image/png;base64,")
        );
        MockHttpResponse::ok_json(&json!({
            "data": [
                {"index": 0, "embedding": axis_vec(0)},
                {"index": 1, "embedding": axis_vec(1)},
            ]
        }))
    })
    .expect_requests(1);

    let doc_ok = success(eidx(tmp.path()).args([
        "--visual-url",
        server.url(),
        "--visual-model",
        "secret-vision-tag",
        "--no-semantic",
        "--no-rerank",
        "--json",
        "doctor",
    ]));
    let doc_text = String::from_utf8(doc_ok.stdout).unwrap();
    assert!(
        !doc_text.contains(server.url()),
        "doctor leaked URL: {doc_text}"
    );
    assert!(
        !doc_text.contains("secret-vision-tag"),
        "doctor leaked model: {doc_text}"
    );
    assert!(
        !doc_text.contains("HTTP HTTP"),
        "duplicate HTTP: {doc_text}"
    );
    let doc_json: Value = serde_json::from_str(&doc_text).unwrap();
    let checks = doc_json["checks"].as_array().unwrap();
    let clipstral = checks
        .iter()
        .find(|c| c["name"] == "clipstral_helper")
        .unwrap();
    assert_eq!(clipstral["status"], "ok", "{clipstral}");
    let uv = checks.iter().find(|c| c["name"] == "uv").unwrap();
    assert_eq!(uv["status"], "ok", "{uv}");
    let visual = checks
        .iter()
        .find(|c| c["name"] == "visual_search")
        .unwrap();
    assert_eq!(visual["status"], "ok", "{visual}");
    assert_eq!(visual["detail"], "local HTTP visual embeddings ready");
    server.join().unwrap();

    // 3. Doctor warns if the server rejects image_url (e.g. text-only server) or URL is invalid.
    let text_only_srv = spawn_mock_http_server(|req| {
        let body: Value = serde_json::from_str(&req.body).unwrap();
        let has_img = body["input"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v.is_object());
        if has_img {
            MockHttpResponse::status(422, "images unsupported")
        } else {
            MockHttpResponse::ok_json(&json!({"data": [{"index": 0, "embedding": axis_vec(0)}]}))
        }
    })
    .expect_requests(1);
    let doc_text_only = success(eidx(tmp.path()).args([
        "--visual-url",
        text_only_srv.url(),
        "--no-semantic",
        "--no-rerank",
        "--json",
        "doctor",
    ]));
    let text_only_json: Value = serde_json::from_slice(&doc_text_only.stdout).unwrap();
    let vis_text_only = text_only_json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "visual_search")
        .unwrap();
    assert_eq!(vis_text_only["status"], "warn", "{vis_text_only}");
    text_only_srv.join().unwrap();

    let doc_warn = success(eidx(tmp.path()).args([
        "--visual-url",
        "http://192.0.2.99:9999/secret-path",
        "--visual-model",
        "secret-vision-tag",
        "--no-semantic",
        "--no-rerank",
        "--json",
        "doctor",
    ]));
    let warn_text = String::from_utf8(doc_warn.stdout).unwrap();
    assert!(!warn_text.contains("192.0.2.99"), "{warn_text}");
    assert!(!warn_text.contains("secret-vision-tag"), "{warn_text}");
    let warn_json: Value = serde_json::from_str(&warn_text).unwrap();
    let visual_warn = warn_json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["name"] == "visual_search")
        .unwrap();
    assert_eq!(visual_warn["status"], "warn", "{visual_warn}");

    // 4. MCP setup, systemd print, and launchd print carry --visual-url/--visual-model and
    //    suppress Clipstral MLX flags.
    let common_flags = [
        "--visual-url",
        "http://127.0.0.1:8082",
        "--visual-model",
        "vis-v1",
        "--visual",
        "--clipstral-cmd",
        "should-not-appear",
        "--no-semantic",
        "--no-rerank",
        "--json",
    ];
    let mcp_out = success(eidx(tmp.path()).args(common_flags).args(["mcp", "setup"]));
    let mcp_json: Value = serde_json::from_slice(&mcp_out.stdout).unwrap();
    let mcp_args: Vec<&str> = mcp_json["mcpServers"]["everyindex"]["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(mcp_args.contains(&"--visual-url"), "{mcp_args:?}");
    assert!(mcp_args.contains(&"http://127.0.0.1:8082"), "{mcp_args:?}");
    assert!(mcp_args.contains(&"--visual-model"), "{mcp_args:?}");
    assert!(mcp_args.contains(&"vis-v1"), "{mcp_args:?}");
    assert!(!mcp_args.contains(&"--visual"), "{mcp_args:?}");
    assert!(!mcp_args.contains(&"--clipstral-cmd"), "{mcp_args:?}");

    let systemd_out = success(
        eidx(tmp.path())
            .args(common_flags)
            .args(["systemd", "print"]),
    );
    let systemd_json: Value = serde_json::from_slice(&systemd_out.stdout).unwrap();
    let sd_args: Vec<&str> = systemd_json["program_arguments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(sd_args.contains(&"--visual-url"), "{sd_args:?}");
    assert!(sd_args.contains(&"--visual-model"), "{sd_args:?}");
    assert!(!sd_args.contains(&"--visual"), "{sd_args:?}");
    assert!(!sd_args.contains(&"--clipstral-cmd"), "{sd_args:?}");

    let launchd_out = success(
        eidx(tmp.path())
            .args(common_flags)
            .args(["launchd", "print"]),
    );
    let launchd_json: Value = serde_json::from_slice(&launchd_out.stdout).unwrap();
    let ld_args: Vec<&str> = launchd_json["program_arguments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    assert!(ld_args.contains(&"--visual-url"), "{ld_args:?}");
    assert!(ld_args.contains(&"--visual-model"), "{ld_args:?}");
    assert!(!ld_args.contains(&"--visual"), "{ld_args:?}");
    assert!(!ld_args.contains(&"--clipstral-cmd"), "{ld_args:?}");

    // 5. `eidx setup --dry-run --json` makes zero HTTP requests and redacts URL & model.
    let quiet_server = spawn_mock_http_server(|req| {
        panic!(
            "setup --dry-run must not send HTTP requests: {:?}",
            req.path
        );
    })
    .expect_requests(0);
    let setup_out = success(eidx(tmp.path()).args([
        "--visual-url",
        quiet_server.url(),
        "--visual-model",
        "secret-setup-model",
        "--no-semantic",
        "--no-rerank",
        "--json",
        "setup",
        "--dry-run",
    ]));
    let setup_stdout = String::from_utf8(setup_out.stdout).unwrap();
    assert!(!setup_stdout.contains(quiet_server.url()), "{setup_stdout}");
    assert!(
        !setup_stdout.contains("secret-setup-model"),
        "{setup_stdout}"
    );
    quiet_server.join().unwrap();

    // 6. Redirects are never followed and oversized (>1 MiB) responses are rejected.
    let target = spawn_mock_http_server(|_| panic!("followed redirect")).expect_requests(0);
    let location = target.url().to_owned();
    let redirect = spawn_mock_http_server(move |_| MockHttpResponse {
        location: Some(location.clone()),
        ..MockHttpResponse::status(307, "private")
    })
    .expect_requests(1);
    let redir_client = HttpVisualEmbeddingInterpreter::new(redirect.url(), None).unwrap();
    assert!(redir_client.embed_text("private").is_err());
    redirect.join().unwrap();
    target.join().unwrap();

    let huge_body = format!(
        r#"{{"data":[{{"index":0,"embedding":{}}}]}}{}"#,
        serde_json::to_string(&axis_vec(0)).unwrap(),
        " ".repeat(1024 * 1024)
    );
    let huge_srv =
        spawn_mock_http_server(move |_| MockHttpResponse::status(200, huge_body.clone()))
            .expect_requests(1);
    let huge_client = HttpVisualEmbeddingInterpreter::new(huge_srv.url(), None).unwrap();
    assert!(huge_client.embed_text("test").is_err());
    huge_srv.join().unwrap();
}
