//! Synthetic, authenticated loopback searches with caller-only Interpreters.
mod common;
use common::{MockHttpResponse, fast_stub_interpreters, spawn_mock_http_server};
use everyindex::{
    catalog::{Catalog, SearchQuery},
    interpreter::{
        CLIPSTRAL_EMBEDDING_DIM, InterpreterError, InterpreterSuite, RerankInterpreter,
        TEXT_EMBEDDING_DIM, TextEmbeddingInterpreter, VisualEmbeddingInterpreter,
    },
    peer::{self, PeerServer, Registry},
};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};
use tempfile::TempDir;

struct Node {
    dir: TempDir,
    catalog: Catalog,
}

impl Node {
    fn new(files: &[(&str, &str)], suite: &InterpreterSuite) -> Self {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join("files");
        fs::create_dir(&root).unwrap();
        for (name, content) in files {
            fs::write(root.join(name), content).unwrap();
        }
        let mut catalog = Catalog::open(dir.path().join("db")).unwrap();
        catalog.register_local_source(root, Some("docs")).unwrap();
        catalog.sync_all_sources(suite).unwrap();
        Self { dir, catalog }
    }

    fn register(&self, url: &str) {
        Registry::beside(&self.dir.path().join("db"))
            .add("desk", url, Some("secret".into()), None, false)
            .unwrap();
    }

    fn connect(&self, remote: &Node) -> PeerServer {
        let server = PeerServer::start(
            remote.dir.path().join("db"),
            "127.0.0.1:0".parse().unwrap(),
            "desk".into(),
            Some("secret".into()),
            false,
            false,
        )
        .unwrap();
        self.register(&format!("http://{}", server.local_addr()));
        server
    }
}

fn axis(dim: usize, index: usize) -> Vec<f32> {
    let mut v = vec![0.; dim];
    v[index] = 1.;
    v
}

#[derive(Default, Clone)]
struct Text(Arc<AtomicUsize>, &'static str);
impl TextEmbeddingInterpreter for Text {
    fn name(&self) -> &str {
        "synthetic:text"
    }
    fn version(&self) -> &str {
        self.1
    }
    fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, InterpreterError> {
        Ok(texts
            .iter()
            .map(|t| axis(TEXT_EMBEDDING_DIM, usize::from(!t.contains("boat"))))
            .collect())
    }
    fn embed_query(&self, _: &str) -> Result<Vec<f32>, InterpreterError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(axis(TEXT_EMBEDDING_DIM, 0))
    }
}

#[test]
fn semantic_query_is_embedded_once_and_matches_only_the_same_model() {
    let model = Text(Arc::default(), "v1:chunk");
    let suite = fast_stub_interpreters().with_text_embedding(Box::new(model.clone()));
    let mut local = Node::new(
        &[("local.txt", "this document discusses mountains")],
        &suite,
    );
    let remote = Node::new(&[("remote.txt", "a boat moored by the harbor")], &suite);
    let _server = local.connect(&remote);
    let q = SearchQuery::new("yacht");
    local
        .catalog
        .set_text_interpreter(Some(Box::new(model.clone())));
    for target in [None, Some("desk")] {
        let result = peer::search(&local.catalog, &q, false, target).unwrap();
        assert!(result.peer_warnings.is_empty());
        assert_eq!(result.outcome.matches.len(), 1);
        assert_eq!(result.outcome.matches[0].peer.as_deref(), Some("desk"));
        assert_eq!(result.outcome.matches[0].interpretation_kind, "semantic");
        assert!(result.outcome.confident);
    }
    assert_eq!(model.0.load(Ordering::SeqCst), 2);
    local
        .catalog
        .set_text_interpreter(Some(Box::new(Text(Arc::default(), "v2"))));
    let mismatch = peer::search(&local.catalog, &q, false, Some("desk")).unwrap();
    assert!(mismatch.peer_warnings.is_empty() && mismatch.outcome.matches.is_empty());
}

#[derive(Clone)]
struct Visual(Arc<AtomicUsize>, usize);
impl Default for Visual {
    fn default() -> Self {
        Self(Arc::default(), CLIPSTRAL_EMBEDDING_DIM)
    }
}
impl VisualEmbeddingInterpreter for Visual {
    fn name(&self) -> &str {
        "camera"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn dimension(&self) -> usize {
        self.1
    }
    fn embed_image(&self, _: &Path) -> Result<Vec<f32>, InterpreterError> {
        Ok(axis(self.1, 0))
    }
    fn embed_query_image(&self, path: &Path) -> Result<Vec<f32>, InterpreterError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        self.embed_image(path).map(|mut v| {
            v[0] = 2.;
            v
        })
    }
    fn embed_text(&self, query: &str) -> Result<Vec<f32>, InterpreterError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        let mut v = axis(self.1, 0);
        if query == "faint" {
            v[0] = 0.20;
            v[1] = 0.98;
        }
        Ok(v)
    }
    fn embed_video_frames(&self, _: &[PathBuf]) -> Result<Vec<f32>, InterpreterError> {
        Ok(axis(self.1, 0))
    }
}

#[test]
fn visual_text_and_local_reference_share_one_embedding_across_catalogs() {
    let visual = Visual::default();
    let suite = fast_stub_interpreters().with_visual(Box::new(visual.clone()));
    let mut local = Node::new(
        &[("sample.png", "private bytes"), ("other.png", "local")],
        &suite,
    );
    let remote = Node::new(&[("photo.png", "remote")], &suite);
    let _server = local.connect(&remote);
    local
        .catalog
        .set_visual_interpreter(Some(Box::new(visual.clone())));
    let text = SearchQuery::new("sunrise");
    let result = peer::search(&local.catalog, &text, false, None).unwrap();
    assert_eq!(result.outcome.matches.len(), 3);
    assert!(
        result
            .outcome
            .matches
            .iter()
            .any(|m| m.relative_path == "photo.png" && m.peer.is_some())
    );
    let q = SearchQuery::from_image(local.dir.path().join("files/sample.png"));
    for (only_local, target, n) in [(false, None, 2), (false, Some("desk"), 1), (true, None, 1)] {
        let result = peer::search(&local.catalog, &q, only_local, target).unwrap();
        assert!(result.peer_warnings.is_empty());
        assert_eq!(result.outcome.matches.len(), n);
        assert!(
            result
                .outcome
                .matches
                .iter()
                .all(|m| m.relative_path != "sample.png")
        );
        assert_eq!(
            result.outcome.matches.iter().any(|m| m.peer.is_some()),
            !only_local
        );
    }
    assert_eq!(visual.0.load(Ordering::SeqCst), 4);
    local
        .catalog
        .set_visual_interpreter(Some(Box::new(Visual(Arc::default(), 16))));
    for query in [text, q] {
        let result = peer::search(&local.catalog, &query, false, Some("desk")).unwrap();
        assert!(result.peer_warnings.is_empty() && result.outcome.matches.is_empty());
    }
}

#[test]
fn legacy_search_retries_once_but_never_sends_a_reference_or_retries_it_as_text() {
    let mut local = Node::new(
        &[("private.png", "secret pixels")],
        &fast_stub_interpreters(),
    );
    local
        .catalog
        .set_visual_interpreter(Some(Box::<Visual>::default()));
    let server = spawn_mock_http_server(|req| {
        assert_eq!(req.path, "/v1/search");
        let body: Value = serde_json::from_str(&req.body).unwrap();
        if body.get("visual_embedding").is_some() {
            assert_eq!(body["visual_embedding"][0], 1.);
            if body["visual_only"] == true {
                assert!(body["query"].is_null());
                assert!(!req.body.contains("private") && !req.body.contains("secret"));
                assert!(body.get("image_path").is_none());
                assert!(body.as_object().unwrap().keys().all(|k| matches!(
                    k.as_str(),
                    "query"
                        | "source"
                        | "limit"
                        | "after"
                        | "before"
                        | "place"
                        | "decision_filters"
                        | "max_snippet_chars"
                        | "media_filter"
                        | "visual_embedding"
                        | "min_visual_similarity"
                        | "visual_only"
                )));
            }
            return MockHttpResponse::status(400, "{}");
        }
        assert_eq!(body["query"], "orchard");
        assert!(body.as_object().unwrap().keys().all(|k| matches!(
            k.as_str(),
            "query"
                | "source"
                | "limit"
                | "after"
                | "before"
                | "place"
                | "decision_filters"
                | "max_snippet_chars"
                | "media_filter"
        )));
        MockHttpResponse::ok_json(&json!({"matches":[],"confident":true}))
    })
    .expect_requests(3);
    local.register(server.url());
    let result = peer::search(
        &local.catalog,
        &SearchQuery::new("orchard"),
        false,
        Some("desk"),
    )
    .unwrap();
    assert!(result.peer_warnings.is_empty() && result.outcome.confident);
    let image = SearchQuery::from_image(local.dir.path().join("files/private.png"));
    let result = peer::search(&local.catalog, &image, false, Some("desk")).unwrap();
    assert_eq!(result.peer_warnings.len(), 1);
    server.join().unwrap();
}

struct TextRank(Arc<AtomicUsize>);
impl RerankInterpreter for TextRank {
    fn rerank(&self, _: &str, docs: &[String]) -> Result<Vec<f64>, InterpreterError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        assert_eq!(docs.len(), 2);
        assert!(docs.iter().any(|s| s.contains("preferred")));
        assert!(docs.iter().all(|s| s.chars().count() <= 2000));
        Ok(docs
            .iter()
            .map(|s| if s.contains("preferred") { 0.9 } else { 0.05 })
            .collect())
    }
}

#[test]
fn one_caller_batch_compares_equal_ids_and_reranks_a_named_peer_before_limit() {
    let suite = fast_stub_interpreters();
    let mut local = Node::new(
        &[("a.txt", "orchard local ordinary fruit harvest notes")],
        &suite,
    );
    let remote = Node::new(
        &[("b.txt", "orchard remote preferred fruit harvest notes")],
        &suite,
    );
    let _server = local.connect(&remote);
    let calls = Arc::default();
    local
        .catalog
        .set_reranker(Box::new(TextRank(Arc::clone(&calls))), true);
    let q = SearchQuery::new("orchard")
        .with_limit(1)
        .with_max_snippet_chars(16);
    let result = peer::search(&local.catalog, &q, false, None).unwrap();
    assert_eq!(result.outcome.matches[0].peer.as_deref(), Some("desk"));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let disabled =
        peer::search(&local.catalog, &q.clone().with_rerank(false), false, None).unwrap();
    assert!(disabled.outcome.matches[0].peer.is_none());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    fs::write(
        remote.dir.path().join("files/c.txt"),
        "orchard orchard ordinary remote notes for ranking",
    )
    .unwrap();
    let mut writer = Catalog::open(remote.dir.path().join("db")).unwrap();
    writer.sync_all_sources(&suite).unwrap();
    let result = peer::search(&local.catalog, &q, false, Some("desk")).unwrap();
    assert_eq!(result.outcome.matches[0].relative_path, "b.txt");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

struct VisualRank(Arc<AtomicUsize>);
impl RerankInterpreter for VisualRank {
    fn rerank(&self, _: &str, docs: &[String]) -> Result<Vec<f64>, InterpreterError> {
        Ok(vec![0.01; docs.len()])
    }
    fn supports_visual_rerank(&self) -> bool {
        true
    }
    fn rerank_images_with_texts(
        &self,
        query: &str,
        images: &[PathBuf],
        texts: &[String],
    ) -> Result<Option<Vec<f64>>, InterpreterError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        assert_eq!(images.len(), 2);
        assert_eq!(texts.len(), 2);
        assert!(texts[0].is_empty());
        assert!(texts[1].starts_with("synthetic remote evidence"));
        assert_eq!(images[0].file_name().unwrap(), "local.png");
        let bytes = fs::read(&images[1]).unwrap();
        assert!(bytes.starts_with(&[0xff, 0xd8]));
        // Synthetic 768x512 media must have been downscaled to exactly 384x256.
        assert!(bytes.windows(5).any(|w| w == [8, 1, 0, 1, 128]));
        Ok(Some(vec![0.01, if query == "veto" { 0.02 } else { 0.95 }]))
    }
}

fn media_node(video: bool, suite: &InterpreterSuite) -> Node {
    let mut remote = Node::new(&[], suite);
    let path = remote.dir.path().join(if video {
        "files/clip.mov"
    } else {
        "files/photo.png"
    });
    let mut cmd = std::process::Command::new("ffmpeg");
    cmd.args([
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "color=c=red:size=768x512:rate=4:duration=2",
    ]);
    if !video {
        cmd.args(["-frames:v", "1", "-threads", "1"]);
    }
    assert!(cmd.arg(path).status().unwrap().success());
    let report = remote.catalog.sync_source("docs", suite).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let db = rusqlite::Connection::open(remote.dir.path().join("db")).unwrap();
    db.execute("INSERT INTO interpretations(item_id,interpreter_name,interpreter_version,kind,content,created_at_ms)
        SELECT id,'fake','1',?1,?2,0 FROM items", rusqlite::params![if video {"transcript"} else {"ocr"}, "synthetic remote evidence ".repeat(5)]).unwrap();
    remote
}

#[test]
fn stage_two_fetches_bounded_remote_stills_and_video_and_calibrates_confidence() {
    use everyindex::{catalog::MediaFilter, connector::ItemMediaKind};
    let suite = fast_stub_interpreters().with_visual(Box::<Visual>::default());
    for video in [false, true] {
        let mut local = Node::new(&[("local.png", "synthetic")], &suite);
        let remote = media_node(video, &suite);
        let _server = local.connect(&remote);
        let calls = Arc::default();
        local
            .catalog
            .set_visual_interpreter(Some(Box::<Visual>::default()));
        local
            .catalog
            .set_reranker(Box::new(VisualRank(Arc::clone(&calls))), true);
        for (query, before, after) in [("faint", false, true), ("veto", true, false)] {
            let q = SearchQuery::new(query).with_media_filter(MediaFilter {
                kinds: vec![ItemMediaKind::Image, ItemMediaKind::Video],
                ..Default::default()
            });
            let base =
                peer::search(&local.catalog, &q.clone().with_rerank(false), false, None).unwrap();
            assert_eq!(base.outcome.confident, before);
            let result = peer::search(&local.catalog, &q, false, None).unwrap();
            assert!(result.peer_warnings.is_empty());
            assert_eq!(result.outcome.matches.len(), 2);
            assert_eq!(result.outcome.confident, after);
            if after {
                assert_eq!(result.outcome.matches[0].peer.as_deref(), Some("desk"));
            }
        }
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        // A missing source after Sync fails Peek and leaves both base slots intact.
        fs::remove_dir_all(remote.dir.path().join("files")).unwrap();
        let result =
            peer::search(&local.catalog, &SearchQuery::new("sunrise"), false, None).unwrap();
        assert_eq!(result.outcome.matches.len(), 2);
        assert!(result.outcome.matches[0].peer.is_none());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }
}

fn post(server: &PeerServer, body: &str) -> (u16, Value) {
    let config = ureq::Agent::config_builder()
        .proxy(None)
        .http_status_as_error(false)
        .build();
    let mut response = ureq::Agent::new_with_config(config)
        .post(format!("http://{}/v1/search", server.local_addr()))
        .header("Authorization", "Bearer secret")
        .header("Content-Type", "application/json")
        .send(body)
        .unwrap();
    (
        response.status().as_u16(),
        response.body_mut().read_json().unwrap(),
    )
}

#[test]
fn peer_rejects_invalid_vectors_and_bounds_context_without_materializing_cloud_media() {
    let suite = fast_stub_interpreters().with_visual(Box::<Visual>::default());
    let local = Node::new(&[], &suite);
    let remote = Node::new(
        &[
            ("photo.png", "stub"),
            ("notes.txt", &format!("orchard {}", "é".repeat(4000))),
        ],
        &suite,
    );
    let server = local.connect(&remote);
    for field in ["visual_embedding", "semantic_embedding"] {
        for vector in [
            "[]",
            "[0,0]",
            "[1e39]",
            "[NaN]",
            "[Infinity]",
            &serde_json::to_string(&vec![1; 4097]).unwrap(),
        ] {
            let body = format!(r#"{{"query":"orchard","{field}":{vector}}}"#);
            assert_eq!(post(&server, &body).0, 400);
        }
    }
    let large = json!({"query":"orchard","visual_embedding":vec![0.123456789;4096],
        "semantic_embedding":vec![0.123456789;4096],"semantic_model":"other:v1"})
    .to_string();
    assert!(large.len() > 65536);
    let (status, result) = post(&server, &large);
    assert_eq!(status, 200);
    assert_eq!(result["matches"][0]["relative_path"], "notes.txt");
    assert!(result["matches"][0].get("rerank_text").is_none());
    let db = rusqlite::Connection::open(remote.dir.path().join("db")).unwrap();
    db.execute("UPDATE sources SET kind='rclone'", []).unwrap();
    let body =
        json!({"query":"orchard","include_rerank_context":true,"visual_embedding":axis(1024,0)});
    let (status, result) = post(&server, &body.to_string());
    assert_eq!(status, 200);
    assert_eq!(
        result["matches"][0]["rerank_text"]
            .as_str()
            .unwrap()
            .chars()
            .count(),
        2000
    );
    assert_eq!(result["matches"][0]["exact"], true);
    assert_eq!(result["matches"][1]["visual_previewable"], false);
    assert_eq!(result["matches"][1]["visual_cosine"], 1.);
}

#[test]
fn preview_budget_skips_cloud_and_confident_video_and_rejects_forged_jpeg_size() {
    struct Rank;
    impl RerankInterpreter for Rank {
        fn rerank(&self, _: &str, docs: &[String]) -> Result<Vec<f64>, InterpreterError> {
            assert_eq!(docs, ["high confidence spoken transcript"]);
            Ok(vec![0.30])
        }
        fn supports_visual_rerank(&self) -> bool {
            true
        }
        fn rerank_images(
            &self,
            _: &str,
            images: &[PathBuf],
        ) -> Result<Option<Vec<f64>>, InterpreterError> {
            // The confident transcript still competes against the local photo.
            assert_eq!(images.len(), 1);
            assert_eq!(images[0].file_name().unwrap(), "local.png");
            Ok(Some(vec![0.1]))
        }
    }
    let suite = fast_stub_interpreters().with_visual(Box::<Visual>::default());
    let mut local = Node::new(&[("local.png", "local")], &suite);
    local
        .catalog
        .set_visual_interpreter(Some(Box::<Visual>::default()));
    local.catalog.set_reranker(Box::new(Rank), true);
    let handler = |req: common::MockHttpRequest| {
        let body: Value = serde_json::from_str(&req.body).unwrap();
        if req.path == "/v1/search" {
            assert_eq!(body["include_rerank_context"], true);
            let matches:Vec<_>=(1..=6).map(|id|json!({
                "item_id":id,"locator":format!("/remote/{id}"),"relative_path":"remote","source_name":"test",
                "media_kind":if id==2 {"video"} else {"image"},"interpretation_kind":"visual",
                "score":0.2,"snippet":"","visual_previewable":id!=1,
                "rerank_text":(id==2).then_some("high confidence spoken transcript"),
            })).collect();
            return MockHttpResponse::ok_json(&json!({"matches":matches,"confident":true}));
        }
        assert_eq!(req.path, "/v1/peek");
        assert_eq!(body["max_keyframe_dim"], 384);
        assert_eq!(body["keyframe"], true);
        assert_eq!(body["views"], json!(["keyframe"]));
        let locator = body["locator"].as_str().unwrap();
        assert!(matches!(locator, "/remote/3" | "/remote/4"));
        let id = if locator.ends_with('3') { 3 } else { 4 };
        // A forged 1x1 claim over a 4096x4096 JPEG header, then an oversized payload.
        let data = if id == 3 {
            everyindex::interpreter::encode_base64(&[
                255, 216, 255, 192, 0, 7, 8, 16, 0, 16, 0, 255, 217,
            ])
        } else {
            "A".repeat(1500000)
        };
        MockHttpResponse::ok_json(
            &json!({"item_id":id,"locator":locator,"relative_path":"photo","source_name":"test",
            "media_kind":"image","status":"active","size_bytes":1,"modified_ms":0,"excerpts":[],
            "keyframe":{"width":1,"height":1,"mime_type":"image/jpeg","timestamp_ms":0,"byte_len":13,"data_base64":data}}),
        )
    };
    let server = spawn_mock_http_server(handler).expect_requests(3);
    local.register(server.url());
    let result = peer::search(&local.catalog, &SearchQuery::new("orchard"), false, None).unwrap();
    assert_eq!(result.outcome.matches.len(), 7);
    assert!(result.peer_warnings.is_empty());
    server.join().unwrap();
}

#[test]
fn cli_and_mcp_route_reference_queries_and_mcp_overrides_the_rerank_default() {
    let suite = fast_stub_interpreters().with_visual(Box::<Visual>::default());
    let mut local = Node::new(
        &[
            ("sample.png", "local"),
            ("a.txt", "orchard ordinary local document"),
        ],
        &suite,
    );
    let remote = Node::new(
        &[
            ("photo.png", "remote"),
            ("b.txt", "orchard preferred remote document"),
        ],
        &suite,
    );
    let _server = local.connect(&remote);
    let image = local.dir.path().join("files/sample.png");
    let helper = local.dir.path().join("embed.sh");
    fs::write(
        &helper,
        format!(
            "while read -r line; do echo '{}'; done\n",
            json!({"ok":true,"embedding":axis(1024,0)})
        ),
    )
    .unwrap();
    let out = common::eidx_bin()
        .arg("--catalog")
        .arg(local.dir.path().join("db"))
        .args([
            "--visual",
            "--clipstral-cmd",
            &format!("sh {}", helper.display()),
            "--no-semantic",
            "--no-rerank",
            "search",
            "--peer",
            "desk",
            "--image",
        ])
        .arg(&image)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let cli: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(cli["matches"][0]["peer"], "desk");
    let calls = Arc::default();
    local
        .catalog
        .set_reranker(Box::new(TextRank(Arc::clone(&calls))), false);
    local
        .catalog
        .set_visual_interpreter(Some(Box::<Visual>::default()));
    let mut server = everyindex::mcp::McpServer::new(local.catalog);
    let mut call = |args: Value| {
        let response = server.handle_message(&json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"search","arguments":args}})).unwrap();
        serde_json::from_str::<Value>(response["result"]["content"][0]["text"].as_str().unwrap())
            .unwrap()
    };
    assert_eq!(
        call(json!({"image_path":image,"peer":"desk"}))["matches"],
        cli["matches"]
    );
    assert_eq!(
        call(json!({"query":"orchard","rerank":true}))["matches"][0]["peer"],
        "desk"
    );
    assert!(call(json!({"query":"orchard","rerank":false}))["matches"][0]["peer"].is_null());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn ten_distinct_slots_are_shared_by_all_peers_and_unavailable_models_request_no_context() {
    struct Budget(Arc<AtomicUsize>, bool);
    impl RerankInterpreter for Budget {
        fn available(&self) -> bool {
            self.1
        }
        fn rerank(&self, _: &str, docs: &[String]) -> Result<Vec<f64>, InterpreterError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            assert_eq!(docs.len(), 10);
            assert!(docs.iter().any(|s| s.contains("local")));
            assert!(docs.iter().any(|s| s.contains("desk")));
            assert!(docs.iter().any(|s| s.contains("laptop")));
            Ok(docs
                .iter()
                .map(|s| if s.contains("laptop 1") { 0.95 } else { 0.05 })
                .collect())
        }
    }
    let mut local = Node::new(
        &[("a.txt", "orchard local fruit harvest notes")],
        &fast_stub_interpreters(),
    );
    let servers = ["desk", "laptop"].map(|name| {
        let server =
            spawn_mock_http_server(move |req| {
                let body: Value = serde_json::from_str(&req.body).unwrap();
                assert_eq!(
                    body.get("include_rerank_context").is_some(),
                    body["query"] == "orchard"
                );
                let matches:Vec<_> = (1..=8).map(|id| json!({
                "item_id":id, "locator":format!("/docs/{id}"), "relative_path":"notes.txt",
                "source_name":"test", "media_kind":"text", "interpretation_kind":"text",
                "score":0.5, "snippet":"notes", "exact":true,
                "rerank_text":format!("orchard {name} {id} fruit harvest notes")
            })).collect();
                MockHttpResponse::ok_json(&json!({"matches":matches,"confident":true}))
            })
            .expect_requests(2);
        Registry::beside(&local.dir.path().join("db"))
            .add(name, server.url(), None, None, false)
            .unwrap();
        server
    });
    let calls = Arc::default();
    for (query, available) in [("orchard", true), ("uncached", false)] {
        local
            .catalog
            .set_reranker(Box::new(Budget(Arc::clone(&calls), available)), true);
        let result = peer::search(
            &local.catalog,
            &SearchQuery::new(query).with_limit(1),
            false,
            None,
        )
        .unwrap();
        assert!(result.peer_warnings.is_empty());
        assert_eq!(
            result.outcome.matches[0].peer.as_deref(),
            Some(if available { "laptop" } else { "desk" })
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }
    for server in servers {
        server.join().unwrap();
    }
}

#[test]
fn old_peer_rejecting_source_kinds_never_contributes_unfiltered_results() {
    use everyindex::connector::SourceKind;
    let mut local = Node::new(&[("example.txt", "orchard")], &fast_stub_interpreters());
    let unfiltered = local
        .catalog
        .search_closest(&SearchQuery::new("orchard"))
        .unwrap();
    assert_eq!(unfiltered.matches.len(), 1);
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let server = spawn_mock_http_server(move |req| {
        let body: Value = serde_json::from_str(&req.body).unwrap();
        let attempt = count.fetch_add(1, Ordering::SeqCst);
        if body.get("source_kinds").is_none() {
            return MockHttpResponse::ok_json(&json!(unfiltered));
        }
        assert_eq!(body["source_kinds"], json!(["apple_mail"]));
        assert_eq!(body.get("visual_embedding").is_some(), attempt == 0);
        assert_eq!(body.get("include_rerank_context").is_some(), attempt == 0);
        MockHttpResponse::status(400, "{}")
    })
    .expect_requests(3);
    local.register(server.url());
    local
        .catalog
        .set_visual_interpreter(Some(Box::<Visual>::default()));
    local
        .catalog
        .set_reranker(Box::new(TextRank(Arc::default())), true);
    for q in [
        SearchQuery::new("orchard").with_source_kinds([SourceKind::AppleMail]),
        SearchQuery::from_source_kinds([SourceKind::AppleMail]),
    ] {
        let result = peer::search(&local.catalog, &q, false, Some("desk")).unwrap();
        assert!(result.outcome.matches.is_empty());
        assert_eq!(result.peer_warnings.len(), 1);
        assert_eq!(result.peer_warnings[0].peer, "desk");
        assert!(result.peer_warnings[0].message.contains("source_kinds"));
    }
    server.join().unwrap();
}

fn mail_node(day: u8) -> Node {
    let suite = fast_stub_interpreters();
    let mut node = Node::new(&[("other.txt", "cabin")], &suite);
    let root = node.dir.path().join("inbox");
    fs::create_dir(&root).unwrap();
    fs::write(
        root.join("mail.eml"),
        format!("Subject: cabin\r\nDate: {day} Mar 2025 12:00:00 +0000\r\n\r\nDinner at the cabin"),
    )
    .unwrap();
    node.catalog
        .register_source(
            everyindex::connector::SourceKind::AppleMail,
            root.to_str().unwrap(),
            Some("inbox"),
        )
        .unwrap();
    assert_eq!(
        node.catalog.sync_source("inbox", &suite).unwrap().indexed,
        1
    );
    node
}

#[test]
fn chronological_listings_merge_before_limit_without_exposing_timestamps() {
    let local = mail_node(1);
    let remote = mail_node(2);
    let server = local.connect(&remote);
    for args in [
        vec!["recent emails"],
        vec!["--source-kind", "mail"],
        vec!["from March 2025"],
        vec!["--after", "2025-03-01", "--before", "2025-04-01"],
        vec!["recent messages", "--source", "inbox"],
    ] {
        let out = common::eidx_bin()
            .arg("--catalog")
            .arg(local.dir.path().join("db"))
            .args(["--json", "search", "--limit", "1"])
            .args(&args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(result.get("peer_warnings").is_none(), "{args:?}: {result}");
        assert_eq!(
            result["matches"].as_array().unwrap().len(),
            1,
            "{args:?}: {result}"
        );
        assert_eq!(result["matches"][0]["peer"], "desk", "{args:?}: {result}");
        assert!(result["matches"][0].get("sort_timestamp_ns").is_none());
    }
    let (_, plain) = post(&server, r#"{"source_kinds":["mail"]}"#);
    assert!(plain["matches"][0].get("sort_timestamp_ns").is_none());
    let (status, timed) = post(&server, r#"{"source_kinds":["mail"],"chronological":true}"#);
    assert_eq!(status, 200);
    assert_eq!(
        timed["matches"][0]["sort_timestamp_ns"],
        1_740_916_800_000_000_000_i64
    );
}

#[test]
fn chronological_search_excludes_peers_rejecting_or_omitting_sort_timestamps() {
    let local = mail_node(1);
    let unordered = local
        .catalog
        .search_closest(&SearchQuery::new("cabin"))
        .unwrap();
    let server = spawn_mock_http_server(move |req| {
        let body: Value = serde_json::from_str(&req.body).unwrap();
        assert_eq!(body["source_kinds"], json!(["apple_mail"]));
        if body["query"] == "cabin" {
            assert!(body.get("chronological").is_none());
            return MockHttpResponse::ok_json(&json!({"matches":[], "confident":true}));
        }
        assert_eq!(body["chronological"], true);
        assert!(body["query"].is_null());
        if body["limit"] == 1 {
            return MockHttpResponse::status(400, "{}");
        }
        MockHttpResponse::ok_json(&json!(unordered))
    })
    .expect_requests(3);
    local.register(server.url());
    for limit in [1, 10] {
        let query = SearchQuery::new("recent emails").with_limit(limit);
        let result = peer::search(&local.catalog, &query, false, None).unwrap();
        assert_eq!(result.outcome.matches.len(), 1);
        assert!(result.outcome.matches[0].peer.is_none());
        assert_eq!(result.peer_warnings.len(), 1);
        assert_eq!(result.peer_warnings[0].peer, "desk");
        assert!(result.peer_warnings[0].message.contains("chronological"));
    }
    let topic = SearchQuery::new("recent emails about the cabin");
    let result = peer::search(&local.catalog, &topic, false, None).unwrap();
    assert!(result.peer_warnings.is_empty());
    assert_eq!(result.outcome.matches.len(), 1);
    server.join().unwrap();
}

#[test]
fn each_catalog_grounds_places_even_when_only_one_recognizes_a_listing() {
    let suite = fast_stub_interpreters();
    let local = Node::new(&[("here.txt", "cabin")], &suite);
    let remote = Node::new(
        &[("there.txt", "cabin in Austin"), ("other.txt", "cabin")],
        &suite,
    );
    rusqlite::Connection::open(local.dir.path().join("db"))
        .unwrap()
        .execute("UPDATE media_facts SET place_name='Austin, Texas'", [])
        .unwrap();
    let _server = local.connect(&remote);
    for text in ["cabin in Austin", "in Austin"] {
        let result = peer::search(&local.catalog, &SearchQuery::new(text), false, None).unwrap();
        assert!(result.peer_warnings.is_empty(), "{text}");
        let hits = result.outcome.matches;
        assert_eq!(hits.len(), 2, "{text}: {hits:?}");
        assert!(
            hits.iter()
                .any(|m| m.peer.is_none() && m.relative_path == "here.txt")
        );
        assert!(
            hits.iter()
                .any(|m| m.peer.is_some() && m.relative_path == "there.txt")
        );
    }
    let _reverse = remote.connect(&local);
    let query = SearchQuery::new("in Austin");
    let targeted = peer::search(&remote.catalog, &query, false, Some("desk")).unwrap();
    assert!(targeted.peer_warnings.is_empty());
    assert_eq!(targeted.outcome.matches.len(), 1);
    assert_eq!(targeted.outcome.matches[0].relative_path, "here.txt");
}

#[test]
fn chronological_ties_order_local_then_peer_then_locator_even_at_the_limit() {
    use everyindex::connector::SourceKind;
    let node = || {
        let node = Node::new(&[("z.txt", "z"), ("a.txt", "a")], &fast_stub_interpreters());
        rusqlite::Connection::open(node.dir.path().join("db"))
            .unwrap()
            .execute("UPDATE items SET modified_ns=123", [])
            .unwrap();
        node
    };
    let local = node();
    let remote = node();
    let server = local.connect(&remote);
    Registry::beside(&local.dir.path().join("db"))
        .add(
            "alpha",
            &format!("http://{}", server.local_addr()),
            Some("secret".into()),
            None,
            false,
        )
        .unwrap();
    let query = SearchQuery::from_source_kinds([SourceKind::LocalFolder]);
    let result = peer::search(&local.catalog, &query.with_limit(5), false, None).unwrap();
    assert!(result.peer_warnings.is_empty());
    let order: Vec<_> = result
        .outcome
        .matches
        .iter()
        .map(|m| (m.peer.as_deref(), m.relative_path.as_str()))
        .collect();
    assert_eq!(
        order,
        [
            (None, "a.txt"),
            (None, "z.txt"),
            (Some("alpha"), "a.txt"),
            (Some("alpha"), "z.txt"),
            (Some("desk"), "a.txt")
        ]
    );
}

#[test]
fn app_date_listings_send_the_callers_resolved_utc_bounds() {
    let local = Node::new(&[], &fast_stub_interpreters());
    let server = spawn_mock_http_server(|req| {
        let body: Value = serde_json::from_str(&req.body).unwrap();
        assert_eq!(body["chronological"], true);
        assert_eq!(body["source_kinds"], json!(["apple_voice_memos"]));
        assert!(body["query"].is_null());
        let filter = &body["media_filter"];
        let start = filter["created_after_ns"].as_i64().unwrap();
        let end = filter["created_before_ns"].as_i64().unwrap();
        assert_eq!(end - start, 86_400_000_000_000);
        assert_eq!(end % 86_400_000_000_000, 0);
        MockHttpResponse::ok_json(&json!({"matches":[], "confident":true}))
    })
    .expect_requests(1);
    local.register(server.url());
    let q = SearchQuery::new("voice memo from yesterday");
    let result = peer::search(&local.catalog, &q, false, Some("desk")).unwrap();
    assert!(result.peer_warnings.is_empty());
    server.join().unwrap();
}

#[test]
fn a_peer_does_not_reinterpret_the_topic_as_a_second_app_request() {
    let local = mail_node(1);
    let remote = mail_node(2);
    let _server = local.connect(&remote);
    for text in [
        "in my emails about latest notes",
        "in my emails about show me cabin",
    ] {
        let result = peer::search(&local.catalog, &SearchQuery::new(text), false, None).unwrap();
        assert!(result.peer_warnings.is_empty());
        assert!(
            result.outcome.matches.is_empty(),
            "{text}: {:?}",
            result.outcome.matches
        );
    }
    let q = SearchQuery::new("show me cabin").with_source("inbox");
    let result = peer::search(&local.catalog, &q, false, None).unwrap();
    assert_eq!(result.outcome.matches.len(), 2);
}

#[test]
fn photos_of_mountains_still_reaches_visual_search_across_sources() {
    let visual = Visual::default();
    let suite = fast_stub_interpreters().with_visual(Box::new(visual.clone()));
    let mut local = Node::new(&[("peak.png", "synthetic")], &suite);
    let remote = Node::new(&[("range.png", "synthetic")], &suite);
    let _server = local.connect(&remote);
    local.catalog.set_visual_interpreter(Some(Box::new(visual)));
    let q = SearchQuery::new("photos of mountains");
    let result = peer::search(&local.catalog, &q, false, None).unwrap();
    assert!(result.peer_warnings.is_empty());
    assert_eq!(result.outcome.matches.len(), 2);
    assert!(
        result
            .outcome
            .matches
            .iter()
            .all(|m| m.interpretation_kind == "visual")
    );
}

#[test]
fn people_search_resolves_before_federation_and_never_downgrades_on_400() {
    let mut local = Node::new(&[("doc.txt", "invoices")], &fast_stub_interpreters());
    let server = spawn_mock_http_server(move |req| {
        let body: Value = serde_json::from_str(&req.body).unwrap();
        if body["chronological"] == true {
            assert_eq!(body["with"], "Sarah");
            assert!(body.get("from").is_none() && body["query"].is_null());
        } else {
            assert_eq!(body["from"], "Alex");
            assert!(body.get("with").is_none());
            assert_eq!(body["query"], "invoices");
            assert_eq!(body["source_kinds"], json!(["apple_mail"]));
            assert!(body.get("visual_embedding").is_some());
        }
        MockHttpResponse::status(400, "{}")
    })
    .expect_requests(2);
    local.register(server.url());
    local
        .catalog
        .set_visual_interpreter(Some(Box::<Visual>::default()));
    for text in ["emails from Alex about invoices", "messages with Sarah"] {
        let result =
            peer::search(&local.catalog, &SearchQuery::new(text), false, Some("desk")).unwrap();
        assert!(result.outcome.matches.is_empty());
        assert_eq!(result.peer_warnings.len(), 1);
        assert_eq!(result.peer_warnings[0].peer, "desk");
        assert!(result.peer_warnings[0].message.contains("people"));
    }
    server.join().unwrap();
}

#[test]
fn people_search_on_a_readonly_v5_peer_never_migrates_or_returns_unfiltered_hits() {
    let local = mail_node(1);
    let remote = mail_node(2);
    let path = remote.dir.path().join("db");
    let server = local.connect(&remote);
    drop(remote.catalog);
    rusqlite::Connection::open(&path).unwrap().execute_batch(
        "DROP TABLE participant_words; DROP TABLE item_participants; DROP TABLE participant_coverage; PRAGMA user_version=5;").unwrap();
    let (status, result) = post(&server, r#"{"query":"Dinner"}"#);
    assert_eq!(status, 200);
    assert_eq!(result["matches"].as_array().unwrap().len(), 1);
    let result = peer::search(
        &local.catalog,
        &SearchQuery::new("Dinner").with_from("Alex"),
        false,
        Some("desk"),
    )
    .unwrap();
    assert_eq!(result.peer_warnings.len(), 1);
    assert!(result.outcome.matches.is_empty());
    assert_eq!(
        Catalog::open_readonly(path)
            .unwrap()
            .stats()
            .unwrap()
            .schema_version,
        5
    );
}

fn contact_node(handle: &str) -> Node {
    let mut node = mail_node(1);
    let path = node.dir.path().join("people.vcf");
    fs::write(&path, format!("BEGIN:VCARD\nUID:privateid\nFN:Sarah Localname\nTEL:+15550100123\nEMAIL:{handle}\nEND:VCARD\n")).unwrap();
    node.catalog
        .register_source(
            everyindex::connector::SourceKind::Contacts,
            path.to_str().unwrap(),
            Some("people"),
        )
        .unwrap();
    fs::write(
        node.dir.path().join("inbox/mail.eml"),
        format!("From: {handle}\r\n\r\ncabin"),
    )
    .unwrap();
    node.catalog
        .sync_all_sources(&fast_stub_interpreters())
        .unwrap();
    node
}

#[test]
fn contact_handles_never_cross_the_wire_and_old_peers_fail_closed() {
    let local = contact_node("local@example.test");
    let server = spawn_mock_http_server(|req| {
        let body: Value = serde_json::from_str(&req.body).unwrap();
        for private in [
            "15550100123",
            "local@example.test",
            "Localname",
            "privateid",
            "contacts://",
        ] {
            assert!(!req.body.contains(private), "{}", req.body);
        }
        if body["source_kinds"] == json!(["contacts"]) {
            return MockHttpResponse::status(400, "{}");
        }
        assert_eq!(body["with"], "Sarah");
        assert_eq!(body["query"], "cabin");
        MockHttpResponse::ok_json(&json!({"matches":[], "confident":false}))
    })
    .expect_requests(2);
    local.register(server.url());
    let query = SearchQuery::new("emails with Sarah about the cabin");
    let result = peer::search(&local.catalog, &query, false, None).unwrap();
    assert!(result.peer_warnings.is_empty());
    assert_eq!(result.outcome.matches.len(), 1);
    assert_eq!(result.outcome.matches[0].source_name, "inbox");
    let directory =
        SearchQuery::new("Sarah").with_source_kinds([everyindex::connector::SourceKind::Contacts]);
    let result = peer::search(&local.catalog, &directory, false, None).unwrap();
    assert_eq!(result.outcome.matches.len(), 1);
    assert_eq!(result.outcome.matches[0].source_name, "people");
    assert_eq!(result.peer_warnings.len(), 1);
    assert_eq!(result.peer_warnings[0].peer, "desk");
    assert!(result.peer_warnings[0].message.contains("source_kinds"));
    server.join().unwrap();
}

#[test]
fn readonly_peer_resolves_the_same_name_against_its_own_directory() {
    let local = contact_node("local@example.test");
    let mut remote = contact_node("remote@example.test");
    let _server = local.connect(&remote);
    let query = SearchQuery::new("cabin").with_from("Sarah");
    let result = peer::search(&local.catalog, &query, false, None).unwrap();
    assert!(result.peer_warnings.is_empty());
    assert_eq!(result.outcome.matches.len(), 2);
    assert!(
        result
            .outcome
            .matches
            .iter()
            .any(|m| m.peer.as_deref() == Some("desk"))
    );
    remote.catalog.remove_source("people").unwrap();
    let result = peer::search(&local.catalog, &query, false, None).unwrap();
    assert!(result.peer_warnings.is_empty());
    assert_eq!(result.outcome.matches.len(), 1);
    assert!(result.outcome.matches[0].peer.is_none());
}
