//! Shared test helpers across Everyindex integration suites.
//!
//! Includes binary locators, fast stub **Interpreters**, a timeout-safe local
//! mock HTTP server (for Ollama/Clef tests), and synthetic Apple Photos
//! fixtures.

#![allow(dead_code)]

use everyindex::interpreter::{
    CLIPSTRAL_EMBEDDING_DIM, InterpreterError, InterpreterSuite, OcrInterpreter, PdfInterpreter,
    VisualEmbeddingInterpreter, l2_normalize_embedding,
};
use rusqlite::Connection;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

/// Path to the workspace root directory.
pub fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// Path to the compiled `eidx` binary.
pub fn eidx_bin_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_eidx"))
}

/// Fresh [`Command`] invoking the compiled `eidx` binary, with semantic search off
/// (`EIDX_SEMANTIC=0`) and reranking off (`EIDX_RERANK=0`), so results never depend on a local
/// Ollama or the reranker model, and `sync` never downloads it.
pub fn eidx_bin() -> Command {
    // Semantic search is on by default; keep tests off the developer's local Ollama and config file.
    let mut cmd = Command::new(eidx_bin_path());
    cmd.env("EIDX_NO_CONFIG", "1");
    cmd.env_remove("EIDX_CONFIG");
    cmd.env("EIDX_SEMANTIC", "0");
    cmd.env("EIDX_RERANK", "0");
    // The query log is opt-in (ADR 0015); a developer's own setting must not leak into tests.
    cmd.env_remove("EIDX_QUERY_LOG");
    cmd.env_remove("EIDX_SEMANTIC_URL");
    cmd.env_remove("EIDX_SEMANTIC_MODEL");
    cmd.env_remove("EIDX_RERANK_URL");
    cmd.env_remove("EIDX_RERANK_MODEL");
    cmd.env_remove("EIDX_VISUAL_URL");
    cmd.env_remove("EIDX_VISUAL_MODEL");
    cmd.env_remove("EIDX_SPEECH_URL");
    cmd.env_remove("EIDX_SPEECH_MODEL");
    cmd.env_remove("EIDX_TRIAGE_URL");
    cmd.env_remove("EIDX_TRIAGE_MODEL");
    cmd
}

/// Path to the compiled `eidx-eval` binary (only available with `--features eval`).
#[cfg(feature = "eval")]
pub fn eidx_eval_bin_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_eidx-eval"))
}

/// Minimal no-op OCR stub for fast tests that do not need Apple Vision.
pub struct NoopOcr;

impl OcrInterpreter for NoopOcr {
    fn name(&self) -> &str {
        "noop-ocr"
    }

    fn version(&self) -> &str {
        "1"
    }

    fn extract_text(&self, _path: &Path) -> Result<String, InterpreterError> {
        Ok(String::new())
    }
}

/// Minimal no-op PDF stub for fast tests that do not need `pdftotext`.
pub struct NoopPdf;

impl PdfInterpreter for NoopPdf {
    fn name(&self) -> &str {
        "noop-pdf"
    }

    fn version(&self) -> &str {
        "1"
    }

    fn extract_text(&self, _path: &Path) -> Result<String, InterpreterError> {
        Ok(String::new())
    }
}

/// Deterministic stub visual embedding interpreter hashing inputs onto unit vectors.
pub struct DeterministicVisual {
    pub model_name: String,
}

impl Default for DeterministicVisual {
    fn default() -> Self {
        Self {
            model_name: "stub-visual-v1".to_string(),
        }
    }
}

impl DeterministicVisual {
    fn embed_seed(&self, seed: &str) -> Vec<f32> {
        let mut raw = vec![0.0f32; CLIPSTRAL_EMBEDDING_DIM];
        for (i, b) in seed.as_bytes().iter().enumerate() {
            raw[i % CLIPSTRAL_EMBEDDING_DIM] += (*b as f32) + 1.0;
        }
        if raw.iter().all(|v| *v == 0.0) {
            raw[0] = 1.0;
        }
        l2_normalize_embedding(raw, CLIPSTRAL_EMBEDDING_DIM)
            .expect("non-zero stub vector normalizes")
    }
}

impl VisualEmbeddingInterpreter for DeterministicVisual {
    fn name(&self) -> &str {
        &self.model_name
    }

    fn version(&self) -> &str {
        "1"
    }

    fn embed_image(&self, path: &Path) -> Result<Vec<f32>, InterpreterError> {
        let key = path.file_name().and_then(|s| s.to_str()).unwrap_or("image");
        Ok(self.embed_seed(key))
    }

    fn embed_text(&self, query: &str) -> Result<Vec<f32>, InterpreterError> {
        Ok(self.embed_seed(query))
    }

    fn embed_video_frames(&self, frame_paths: &[PathBuf]) -> Result<Vec<f32>, InterpreterError> {
        let seed = frame_paths
            .first()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            .unwrap_or("video");
        Ok(self.embed_seed(seed))
    }
}

/// Fast [`InterpreterSuite`] with no-op OCR and PDF interpreters (no Vision/poppler spawns).
pub fn fast_stub_interpreters() -> InterpreterSuite {
    InterpreterSuite::new(Box::new(NoopOcr), Box::new(NoopPdf))
}

/// Captured HTTP request delivered to [`MockHttpServer`] handlers.
#[derive(Debug, Clone)]
pub struct MockHttpRequest {
    pub authorization: Option<String>,
    pub request_line: String,
    pub method: String,
    pub path: String,
    pub body: String,
}

/// HTTP response returned by a [`MockHttpServer`] handler.
#[derive(Debug, Clone)]
pub struct MockHttpResponse {
    pub status_code: u16,
    pub body: String,
    pub location: Option<String>,
}

impl MockHttpResponse {
    pub fn ok_json(body: &Value) -> Self {
        Self {
            status_code: 200,
            location: None,
            body: body.to_string(),
        }
    }

    pub fn status(status_code: u16, body: impl Into<String>) -> Self {
        Self {
            status_code,
            location: None,
            body: body.into(),
        }
    }
}

/// Timeout-safe local HTTP server that shuts down cleanly and propagates handler panics.
pub struct MockHttpServer {
    pub base_url: String,
    shutdown: Arc<AtomicBool>,
    handled_requests: Arc<AtomicUsize>,
    expected_requests: Option<usize>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl MockHttpServer {
    pub fn url(&self) -> &str {
        &self.base_url
    }

    pub fn handled_requests(&self) -> usize {
        self.handled_requests.load(Ordering::SeqCst)
    }

    pub fn expect_requests(mut self, expected: usize) -> Self {
        self.expected_requests = Some(expected);
        self
    }

    /// Gracefully shut down the server, join its worker thread, and verify any expected
    /// request count. Returns `Err` if the handler thread panicked.
    pub fn join(mut self) -> std::thread::Result<()> {
        let res = self.shutdown_and_join();
        if res.is_ok()
            && let Some(expected) = self.expected_requests
        {
            assert_eq!(
                self.handled_requests(),
                expected,
                "mock HTTP server handled unexpected number of requests"
            );
        }
        res
    }

    fn shutdown_and_join(&mut self) -> std::thread::Result<()> {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(addr) = self.base_url.strip_prefix("http://") {
            let _ = TcpStream::connect(addr);
        }
        if let Some(handle) = self.handle.take() {
            return handle.join();
        }
        Ok(())
    }
}

impl Drop for MockHttpServer {
    fn drop(&mut self) {
        let res = self.shutdown_and_join();
        if let Err(payload) = res
            && !std::thread::panicking()
        {
            std::panic::resume_unwind(payload);
        }
    }
}

/// Spawn a timeout-safe single-host HTTP/1.1 server on `127.0.0.1:0`.
///
/// Every accepted socket has 5-second read/write timeouts so a stalled client
/// cannot hang a test forever, and dropping (or calling [`MockHttpServer::join`])
/// signals shutdown, joins the background thread, and propagates handler panics.
pub fn spawn_mock_http_server<F>(handler: F) -> MockHttpServer
where
    F: Fn(MockHttpRequest) -> MockHttpResponse + Send + Sync + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock HTTP server");
    let addr = listener.local_addr().expect("local addr");
    listener.set_nonblocking(false).expect("blocking listener");

    let shutdown = Arc::new(AtomicBool::new(false));
    let shutdown_bg = Arc::clone(&shutdown);
    let handled_requests = Arc::new(AtomicUsize::new(0));
    let handled_bg = Arc::clone(&handled_requests);
    let handler = Arc::new(handler);

    let handle = std::thread::spawn(move || {
        while !shutdown_bg.load(Ordering::SeqCst) {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            if shutdown_bg.load(Ordering::SeqCst) {
                break;
            }
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));

            let Some(req) = read_http_request(&mut stream) else {
                continue;
            };
            handled_bg.fetch_add(1, Ordering::SeqCst);
            let resp = handler(req);
            let reason = match resp.status_code {
                200 => "OK",
                400 => "Bad Request",
                404 => "Not Found",
                500 => "Internal Server Error",
                _ => "Status",
            };
            let location = resp
                .location
                .map(|url| format!("Location: {url}\r\n"))
                .unwrap_or_default();
            let payload = format!(
                "HTTP/1.1 {} {}\r\n{location}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                resp.status_code,
                reason,
                resp.body.len(),
                resp.body
            );
            let _ = stream.write_all(payload.as_bytes());
            let _ = stream.flush();
        }
    });

    MockHttpServer {
        base_url: format!("http://{addr}"),
        shutdown,
        handled_requests,
        expected_requests: None,
        handle: Some(handle),
    }
}

fn read_http_request(stream: &mut TcpStream) -> Option<MockHttpRequest> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).ok()? == 0 {
        return None;
    }
    let trimmed_line = request_line.trim().to_string();
    let mut parts = trimmed_line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();

    let mut authorization = None;
    let mut content_length: usize = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':')
            && name.eq_ignore_ascii_case("authorization")
        {
            authorization = Some(value.trim().to_owned());
        }
        if let Some((name, value)) = trimmed.split_once(':')
            && name.eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse::<usize>().unwrap_or(0);
        }
    }

    let mut body_bytes = vec![0u8; content_length];
    if content_length > 0 && reader.read_exact(&mut body_bytes).is_err() {
        return None;
    }
    let body = String::from_utf8_lossy(&body_bytes).into_owned();
    Some(MockHttpRequest {
        authorization,
        request_line: trimmed_line,
        method,
        path,
        body,
    })
}

/// Build an Ollama `/v1/systemone` mock JSON payload for a single-choice question.
pub fn mock_systemone_choice_response(model: &str, question_key: &str, yes_prob: f64) -> Value {
    let no_prob = (1.0 - yes_prob).clamp(0.0, 1.0);
    let choice = if yes_prob >= no_prob { "Yes" } else { "No" };
    let prob = yes_prob.max(no_prob);
    json!({
        "model": model,
        "answers": {
            question_key: {
                "type": "choice",
                "choice": choice,
                "confidence": prob,
                "probabilities": {
                    "Yes": yes_prob,
                    "No": no_prob
                }
            }
        }
    })
}

/// Build a synthetic Apple Photos `.photoslibrary` bundle with `Photos.sqlite`,
/// one local original, one derivative-only asset, and one cloud-only asset.
pub fn create_fixture_photos_library(library_dir: &Path) {
    let db_dir = library_dir.join("database");
    let orig_a = library_dir.join("originals").join("A");
    let deriv_b = library_dir.join("resources").join("derivatives").join("B");
    std::fs::create_dir_all(&db_dir).unwrap();
    std::fs::create_dir_all(&orig_a).unwrap();
    std::fs::create_dir_all(&deriv_b).unwrap();

    let png_fixture = repo_root().join("tests/fixtures/receipt_sample.png");
    std::fs::copy(
        &png_fixture,
        orig_a.join("A1B2C3D4-E5F6-4789-ABCD-0123456789AB.png"),
    )
    .unwrap();
    std::fs::copy(
        &png_fixture,
        deriv_b.join("B2C3D4E5-F6A7-4890-BCDE-112233445566_1_105_c.png"),
    )
    .unwrap();

    let db_path = db_dir.join("Photos.sqlite");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(
        r#"
        CREATE TABLE ZADDITIONALASSETATTRIBUTES (
            Z_PK INTEGER PRIMARY KEY,
            ZASSET INTEGER,
            ZORIGINALFILENAME TEXT,
            ZORIGINALFILESIZE INTEGER
        );
        CREATE TABLE ZASSET (
            Z_PK INTEGER PRIMARY KEY,
            ZUUID TEXT NOT NULL,
            ZDIRECTORY TEXT,
            ZFILENAME TEXT,
            ZKIND INTEGER NOT NULL,
            ZDATECREATED REAL,
            ZTRASHEDSTATE INTEGER DEFAULT 0,
            ZADDITIONALATTRIBUTES INTEGER
        );

        INSERT INTO ZADDITIONALASSETATTRIBUTES (Z_PK, ZASSET, ZORIGINALFILENAME, ZORIGINALFILESIZE)
        VALUES
            (1, 1, 'cafe_receipt.png', 12345),
            (2, 2, 'whiteboard_preview.heic', 54321),
            (3, 3, 'kyoto_sunset_clip.mov', 9876543),
            (4, 4, 'deleted_photo.jpg', 1111);

        INSERT INTO ZASSET (Z_PK, ZUUID, ZDIRECTORY, ZFILENAME, ZKIND, ZDATECREATED, ZTRASHEDSTATE, ZADDITIONALATTRIBUTES)
        VALUES
            (1, 'A1B2C3D4-E5F6-4789-ABCD-0123456789AB', 'A', 'A1B2C3D4-E5F6-4789-ABCD-0123456789AB.png', 0, 760000000.0, 0, 1),
            (2, 'B2C3D4E5-F6A7-4890-BCDE-112233445566', 'B', 'B2C3D4E5-F6A7-4890-BCDE-112233445566.heic', 0, 760001000.0, 0, 2),
            (3, 'C3D4E5F6-A7B8-4901-CDEF-223344556677', 'C', 'C3D4E5F6-A7B8-4901-CDEF-223344556677.mov', 1, 760002000.0, 0, 3),
            (4, 'D4E5F6A7-B8C9-4012-DEF0-334455667788', 'D', 'D4E5F6A7-B8C9-4012-DEF0-334455667788.jpg', 0, 760003000.0, 1, 4);
        "#,
    )
    .unwrap();
}
