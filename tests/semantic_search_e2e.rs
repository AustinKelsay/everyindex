//! `--semantic` (dense text search) behaviour through Module Interfaces with a fake
//! text-embedding Adapter: the `text_embedding` stage backfills from stored Interpretations
//! exactly once, cleans up with its Items, fuses into search, and never writes to a Source.

mod common;

use common::{NoopOcr, NoopPdf};
use everyindex::catalog::{Catalog, SearchQuery};
use everyindex::interpreter::{
    InterpreterError, InterpreterSuite, TEXT_EMBEDDING_DIM, TextEmbeddingInterpreter,
    normalize_text_embedding,
};
use rusqlite::Connection;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::TempDir;

/// Concept groups: words in one group embed onto the same axis, so a paraphrase query shares
/// a vector direction with a document it shares no literal word with.
const CONCEPTS: &[&[&str]] = &[
    &["invoice", "bill", "payment", "owed"],
    &["flight", "airline", "boarding", "plane"],
    &["recipe", "cooking", "ingredients", "dish"],
];

struct FakeTextEmbedder {
    version: String,
    document_texts: Arc<AtomicUsize>,
    query_calls: Arc<AtomicUsize>,
}

impl FakeTextEmbedder {
    fn new(version: &str) -> (Self, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let docs = Arc::new(AtomicUsize::new(0));
        let queries = Arc::new(AtomicUsize::new(0));
        (
            Self {
                version: version.to_string(),
                document_texts: Arc::clone(&docs),
                query_calls: Arc::clone(&queries),
            },
            docs,
            queries,
        )
    }
}

fn embed_words(text: &str) -> Vec<f32> {
    let mut v = vec![0.0f32; TEXT_EMBEDDING_DIM];
    for word in text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        let axis = CONCEPTS
            .iter()
            .position(|group| group.contains(&word))
            .unwrap_or_else(|| {
                let h = word
                    .bytes()
                    .fold(7usize, |acc, b| acc.wrapping_mul(31) + usize::from(b));
                CONCEPTS.len() + h % (TEXT_EMBEDDING_DIM - CONCEPTS.len())
            });
        v[axis] += 1.0;
    }
    if v.iter().all(|x| *x == 0.0) {
        v[TEXT_EMBEDDING_DIM - 1] = 1.0;
    }
    normalize_text_embedding(v, TEXT_EMBEDDING_DIM).unwrap()
}

impl TextEmbeddingInterpreter for FakeTextEmbedder {
    fn name(&self) -> &str {
        "fake_text_embed"
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, InterpreterError> {
        self.document_texts.fetch_add(texts.len(), Ordering::SeqCst);
        Ok(texts.iter().map(|t| embed_words(t)).collect())
    }

    fn embed_query(&self, query: &str) -> Result<Vec<f32>, InterpreterError> {
        self.query_calls.fetch_add(1, Ordering::SeqCst);
        Ok(embed_words(query))
    }
}

fn suite(embedder: Option<FakeTextEmbedder>) -> InterpreterSuite {
    let base = InterpreterSuite::new(Box::new(NoopOcr), Box::new(NoopPdf));
    match embedder {
        Some(e) => base.with_text_embedding(Box::new(e)),
        None => base,
    }
}

struct Fixture {
    _tmp: TempDir,
    root: std::path::PathBuf,
    catalog_path: std::path::PathBuf,
}

fn fixture() -> Fixture {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("Docs");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("taxes.txt"),
        "The invoice for consulting is overdue, payment due Friday",
    )
    .unwrap();
    std::fs::write(
        root.join("trip.txt"),
        "Your flight departs early, boarding starts at dawn",
    )
    .unwrap();
    std::fs::write(
        root.join("pasta.txt"),
        "Simmer tomatoes slowly, cooking takes an hour",
    )
    .unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    Fixture {
        _tmp: tmp,
        root,
        catalog_path,
    }
}

fn raw_count(catalog_path: &Path, sql: &str) -> i64 {
    let conn = Connection::open(catalog_path).unwrap();
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn vec_rows(catalog_path: &Path) -> i64 {
    // `vec0` keeps one row per vector in its `_rowids` shadow table.
    raw_count(catalog_path, "SELECT COUNT(*) FROM vec_text_chunks_rowids")
}

fn stage_markers(catalog_path: &Path) -> i64 {
    raw_count(
        catalog_path,
        "SELECT COUNT(*) FROM interpreter_runs WHERE stage = 'text_embedding'",
    )
}

fn snapshot_dir(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out: Vec<(String, Vec<u8>)> = walkdir_files(dir)
        .into_iter()
        .map(|p| {
            (
                p.strip_prefix(dir).unwrap().to_string_lossy().into_owned(),
                std::fs::read(&p).unwrap(),
            )
        })
        .collect();
    out.sort();
    out
}

fn walkdir_files(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            files.extend(walkdir_files(&path));
        } else {
            files.push(path);
        }
    }
    files
}

#[test]
fn sync_populates_chunks_once_and_idle_sync_does_not_re_embed() {
    let fx = fixture();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("docs"))
        .unwrap();
    let (embedder, docs_embedded, _) = FakeTextEmbedder::new("v1");
    let suite = suite(Some(embedder));

    let first = catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(first.indexed, 3);
    assert!(first.errors.is_empty());
    // One head entry + one chunk per short document.
    assert_eq!(catalog.text_chunk_count().unwrap(), 6);
    assert_eq!(vec_rows(&fx.catalog_path), 6);
    assert_eq!(stage_markers(&fx.catalog_path), 3);
    assert_eq!(docs_embedded.load(Ordering::SeqCst), 6);

    let idle = catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(idle.indexed + idle.updated + idle.marked_stale, 0);
    assert_eq!(catalog.text_chunk_count().unwrap(), 6);
    assert_eq!(
        docs_embedded.load(Ordering::SeqCst),
        6,
        "idle Sync must not call the embedder"
    );
}

#[test]
fn enabling_semantic_on_an_existing_catalog_backfills_without_rescanning_or_reinterpreting() {
    let fx = fixture();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("docs"))
        .unwrap();
    catalog.sync_source("docs", &suite(None)).unwrap();
    assert_eq!(catalog.text_chunk_count().unwrap(), 0);
    let interpretations_before =
        raw_count(&fx.catalog_path, "SELECT COUNT(*) FROM interpretations");
    let max_id_before = raw_count(&fx.catalog_path, "SELECT MAX(id) FROM interpretations");

    // Even with the Source folder gone, `--no-scan`-style backfill works from stored text.
    let moved = fx.root.with_file_name("Docs_moved");
    std::fs::rename(&fx.root, &moved).unwrap();
    let (embedder, docs_embedded, _) = FakeTextEmbedder::new("v1");
    let reports = catalog
        .backfill_text_embeddings(None, &suite(Some(embedder)))
        .unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].embedded_items, 3);
    assert_eq!(reports[0].chunks, 6);
    assert!(reports[0].errors.is_empty());
    assert_eq!(docs_embedded.load(Ordering::SeqCst), 6);
    assert_eq!(
        raw_count(&fx.catalog_path, "SELECT COUNT(*) FROM interpretations"),
        interpretations_before
    );
    assert_eq!(
        raw_count(&fx.catalog_path, "SELECT MAX(id) FROM interpretations"),
        max_id_before
    );

    // A second backfill is a no-op.
    let (embedder2, docs2, _) = FakeTextEmbedder::new("v1");
    let again = catalog
        .backfill_text_embeddings(Some("docs"), &suite(Some(embedder2)))
        .unwrap();
    assert_eq!(again[0].embedded_items, 0);
    assert_eq!(docs2.load(Ordering::SeqCst), 0);
}

#[test]
fn version_bump_re_embeds_once_and_replaces_chunks() {
    let fx = fixture();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("docs"))
        .unwrap();
    let (v1, _, _) = FakeTextEmbedder::new("v1");
    catalog.sync_source("docs", &suite(Some(v1))).unwrap();
    assert_eq!(catalog.text_chunk_count().unwrap(), 6);

    let (v2, docs_v2, _) = FakeTextEmbedder::new("v2");
    let v2_suite = suite(Some(v2));
    catalog.sync_source("docs", &v2_suite).unwrap();
    assert_eq!(docs_v2.load(Ordering::SeqCst), 6);
    assert_eq!(
        catalog.text_chunk_count().unwrap(),
        6,
        "no duplicate chunks"
    );
    assert_eq!(vec_rows(&fx.catalog_path), 6);
    assert_eq!(
        raw_count(
            &fx.catalog_path,
            "SELECT COUNT(*) FROM text_chunks WHERE interpreter_version = 'v2'"
        ),
        6
    );

    catalog.sync_source("docs", &v2_suite).unwrap();
    assert_eq!(docs_v2.load(Ordering::SeqCst), 6, "second v2 Sync is idle");
}

#[test]
fn changed_content_re_embeds_and_removals_and_source_removal_clean_up() {
    let fx = fixture();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("docs"))
        .unwrap();
    let (embedder, docs_embedded, _) = FakeTextEmbedder::new("v1");
    let suite = suite(Some(embedder));
    catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(docs_embedded.load(Ordering::SeqCst), 6);

    // Changed content: the Item is re-embedded and its stale chunks replaced.
    std::fs::write(
        fx.root.join("pasta.txt"),
        "A completely different note about garden tools and a long walk",
    )
    .unwrap();
    catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(docs_embedded.load(Ordering::SeqCst), 8);
    assert_eq!(catalog.text_chunk_count().unwrap(), 6);
    assert_eq!(vec_rows(&fx.catalog_path), 6);
    assert_eq!(stage_markers(&fx.catalog_path), 3);

    // Removing the Source drops every chunk, vector, and marker.
    catalog.remove_source("docs").unwrap();
    assert_eq!(catalog.text_chunk_count().unwrap(), 0);
    assert_eq!(vec_rows(&fx.catalog_path), 0);
    assert_eq!(stage_markers(&fx.catalog_path), 0);
}

#[test]
fn paraphrase_query_finds_document_that_lexical_search_misses() {
    let fx = fixture();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("docs"))
        .unwrap();
    let (embedder, _, query_calls) = FakeTextEmbedder::new("v1");
    catalog.sync_source("docs", &suite(Some(embedder))).unwrap();

    // "bill owed" shares no literal word with the invoice note.
    let query = SearchQuery::new("bill owed").with_limit(3);
    let lexical_only = catalog.search(&query).unwrap();
    assert!(
        lexical_only.is_empty(),
        "lexical search must miss the paraphrase"
    );
    assert_eq!(query_calls.load(Ordering::SeqCst), 0);

    let (query_embedder, _, query_calls) = FakeTextEmbedder::new("v1");
    catalog.set_text_interpreter(Some(Box::new(query_embedder)));
    let hits = catalog.search(&query).unwrap();
    assert_eq!(query_calls.load(Ordering::SeqCst), 1);
    assert!(!hits.is_empty());
    assert!(hits[0].relative_path.ends_with("taxes.txt"));
}

#[test]
fn semantic_disabled_search_is_unchanged_by_stored_chunks() {
    let fx = fixture();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("docs"))
        .unwrap();
    catalog.sync_source("docs", &suite(None)).unwrap();
    let query = SearchQuery::new("flight boarding").with_limit(5);
    let before = catalog.search(&query).unwrap();

    let (embedder, _, _) = FakeTextEmbedder::new("v1");
    catalog.sync_source("docs", &suite(Some(embedder))).unwrap();
    assert_eq!(catalog.text_chunk_count().unwrap(), 6);

    // No text interpreter configured on the Catalog: results are byte-identical.
    let after = catalog.search(&query).unwrap();
    assert_eq!(before, after);
}

#[test]
fn semantic_search_respects_the_source_filter() {
    let fx = fixture();
    let other_root = fx.root.with_file_name("Other");
    std::fs::create_dir_all(&other_root).unwrap();
    std::fs::write(
        other_root.join("ledger.txt"),
        "Outstanding payment, the bill is owed to the vendor",
    )
    .unwrap();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("docs"))
        .unwrap();
    catalog
        .register_local_source(&other_root, Some("other"))
        .unwrap();
    let (embedder, _, _) = FakeTextEmbedder::new("v1");
    catalog.sync_all_sources(&suite(Some(embedder))).unwrap();
    let (query_embedder, _, _) = FakeTextEmbedder::new("v1");
    catalog.set_text_interpreter(Some(Box::new(query_embedder)));

    let mut q = SearchQuery::new("invoice payment bill").with_limit(10);
    q.source = Some("other".to_string());
    let hits = catalog.search(&q).unwrap();
    assert!(!hits.is_empty());
    assert!(hits.iter().all(|m| m.source_name == "other"));

    q.source = Some("docs".to_string());
    let hits = catalog.search(&q).unwrap();
    assert!(!hits.is_empty());
    assert!(hits.iter().all(|m| m.source_name == "docs"));
}

#[test]
fn text_embedding_never_writes_to_sources() {
    let fx = fixture();
    let before = snapshot_dir(&fx.root);
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("docs"))
        .unwrap();
    let (embedder, _, _) = FakeTextEmbedder::new("v1");
    let suite = suite(Some(embedder));
    catalog.sync_source("docs", &suite).unwrap();
    catalog.backfill_text_embeddings(None, &suite).unwrap();
    assert_eq!(snapshot_dir(&fx.root), before);
}

#[test]
fn unavailable_backend_stops_the_pass_and_retries_on_the_next_sync() {
    struct Down;
    impl TextEmbeddingInterpreter for Down {
        fn name(&self) -> &str {
            "down"
        }
        fn version(&self) -> &str {
            "1"
        }
        fn embed_documents(&self, _: &[String]) -> Result<Vec<Vec<f32>>, InterpreterError> {
            Err(InterpreterError::TextEmbeddingUnavailable {
                message: "connection refused".to_string(),
            })
        }
        fn embed_query(&self, _: &str) -> Result<Vec<f32>, InterpreterError> {
            unreachable!()
        }
    }
    let fx = fixture();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("docs"))
        .unwrap();
    let down = InterpreterSuite::new(Box::new(NoopOcr), Box::new(NoopPdf))
        .with_text_embedding(Box::new(Down));
    let report = catalog.sync_source("docs", &down).unwrap();
    assert_eq!(report.indexed, 3);
    assert_eq!(
        report.errors.len(),
        1,
        "pass stops at the first unavailable error"
    );
    assert_eq!(stage_markers(&fx.catalog_path), 0);

    let (embedder, _, _) = FakeTextEmbedder::new("v1");
    let ok = catalog.sync_source("docs", &suite(Some(embedder))).unwrap();
    assert!(ok.errors.is_empty());
    assert_eq!(stage_markers(&fx.catalog_path), 3);
}

#[test]
fn stale_items_drop_out_of_semantic_results() {
    let fx = fixture();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("docs"))
        .unwrap();
    let (embedder, _, _) = FakeTextEmbedder::new("v1");
    let suite = suite(Some(embedder));
    catalog.sync_source("docs", &suite).unwrap();
    let (query_embedder, _, _) = FakeTextEmbedder::new("v1");
    catalog.set_text_interpreter(Some(Box::new(query_embedder)));

    let query = SearchQuery::new("airline plane").with_limit(5);
    assert!(
        catalog.search(&query).unwrap()[0]
            .relative_path
            .ends_with("trip.txt")
    );

    std::fs::remove_file(fx.root.join("trip.txt")).unwrap();
    let report = catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(report.marked_stale, 1);
    assert!(
        catalog
            .search(&query)
            .unwrap()
            .iter()
            .all(|m| !m.relative_path.ends_with("trip.txt"))
    );
}

/// Query-side embedder whose `embed_query` misbehaves in a configurable way.
type QueryReply = fn() -> Result<Vec<f32>, InterpreterError>;

struct BrokenQuery {
    reply: QueryReply,
    dim: usize,
}

impl TextEmbeddingInterpreter for BrokenQuery {
    fn name(&self) -> &str {
        "broken_query"
    }
    fn version(&self) -> &str {
        "v1"
    }
    fn dimension(&self) -> usize {
        self.dim
    }
    fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, InterpreterError> {
        Ok(texts.iter().map(|t| embed_words(t)).collect())
    }
    fn embed_query(&self, _: &str) -> Result<Vec<f32>, InterpreterError> {
        (self.reply)()
    }
}

#[test]
fn any_query_time_embedding_failure_degrades_to_lexical_search() {
    let fx = fixture();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("docs"))
        .unwrap();
    let (embedder, _, _) = FakeTextEmbedder::new("v1");
    catalog.sync_source("docs", &suite(Some(embedder))).unwrap();

    let query = SearchQuery::new("invoice consulting").with_limit(5);
    let cases: Vec<(&str, QueryReply, usize)> = vec![
        (
            "http 5xx / malformed JSON",
            || {
                Err(InterpreterError::TextEmbedding {
                    message: "invalid Ollama embed response (HTTP 500)".to_string(),
                })
            },
            TEXT_EMBEDDING_DIM,
        ),
        (
            "timeout / unreachable",
            || {
                Err(InterpreterError::TextEmbeddingUnavailable {
                    message: "timed out".to_string(),
                })
            },
            TEXT_EMBEDDING_DIM,
        ),
        (
            "wrong-dimension vector",
            || Ok(vec![1.0; 7]),
            TEXT_EMBEDDING_DIM,
        ),
        (
            "zero-norm vector",
            || Ok(vec![0.0; TEXT_EMBEDDING_DIM]),
            TEXT_EMBEDDING_DIM,
        ),
        (
            "non-finite vector",
            || Ok(vec![f32::NAN; TEXT_EMBEDDING_DIM]),
            TEXT_EMBEDDING_DIM,
        ),
        (
            "model dimension differs from the table",
            || Ok(vec![1.0; 768]),
            768,
        ),
    ];
    for (label, reply, dim) in cases {
        catalog.set_text_interpreter(Some(Box::new(BrokenQuery { reply, dim })));
        let matches = catalog
            .search(&query)
            .unwrap_or_else(|err| panic!("{label}: search must degrade, got {err}"));
        assert!(
            matches
                .first()
                .is_some_and(|m| m.relative_path.ends_with("taxes.txt")),
            "{label}: lexical match must survive"
        );
    }
}

#[test]
fn stale_items_lose_their_chunk_vector_and_marker_rows() {
    let fx = fixture();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("docs"))
        .unwrap();
    let (embedder, _, _) = FakeTextEmbedder::new("v1");
    let suite = suite(Some(embedder));
    catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(vec_rows(&fx.catalog_path), 6);

    std::fs::remove_file(fx.root.join("trip.txt")).unwrap();
    let report = catalog.sync_source("docs", &suite).unwrap();
    assert_eq!(report.marked_stale, 1);
    assert_eq!(catalog.text_chunk_count().unwrap(), 4);
    assert_eq!(vec_rows(&fx.catalog_path), 4);
    assert_eq!(
        raw_count(
            &fx.catalog_path,
            "SELECT COUNT(*) FROM text_chunks
             JOIN items ON items.id = text_chunks.item_id WHERE items.status <> 'active'"
        ),
        0
    );
    assert_eq!(stage_markers(&fx.catalog_path), 2);
}

#[test]
fn model_dimension_mismatch_fails_the_stage_with_an_actionable_error() {
    let fx = fixture();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("docs"))
        .unwrap();
    let wrong = InterpreterSuite::new(Box::new(NoopOcr), Box::new(NoopPdf)).with_text_embedding(
        Box::new(BrokenQuery {
            reply: || Ok(vec![1.0; 768]),
            dim: 768,
        }),
    );
    let report = catalog.sync_source("docs", &wrong).unwrap();
    assert_eq!(report.indexed, 3, "the scan itself still succeeds");
    assert_eq!(report.errors.len(), 1);
    let message = &report.errors[0].message;
    assert!(
        message.contains("broken_query"),
        "names the model: {message}"
    );
    assert!(
        message.contains("768") && message.contains("1024"),
        "{message}"
    );
    assert_eq!(catalog.text_chunk_count().unwrap(), 0);
    assert_eq!(stage_markers(&fx.catalog_path), 0);
}

#[test]
fn dense_match_snippet_comes_from_the_best_matching_chunk() {
    let fx = fixture();
    let mut long = String::new();
    for i in 0..400 {
        long.push_str(&format!("filler{i} "));
    }
    long.push_str("the invoice shows payment owed marker-zq");
    std::fs::write(fx.root.join("long.txt"), &long).unwrap();

    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("docs"))
        .unwrap();
    let (embedder, _, _) = FakeTextEmbedder::new("v1");
    catalog.sync_source("docs", &suite(Some(embedder))).unwrap();
    let (query_embedder, _, _) = FakeTextEmbedder::new("v1");
    catalog.set_text_interpreter(Some(Box::new(query_embedder)));

    let mut query = SearchQuery::new("bill owed").with_limit(5);
    query.max_snippet_chars = 600;
    let matches = catalog.search(&query).unwrap();
    let long_match = matches
        .iter()
        .find(|m| m.relative_path.ends_with("long.txt"))
        .expect("long document surfaces through the dense pass");
    assert!(
        long_match.snippet.contains("marker-zq"),
        "snippet must come from the best chunk, not the document head"
    );
    assert!(!long_match.snippet.contains("filler0 "));
}

#[test]
fn ollama_query_embedding_uses_the_personal_document_instruction_and_documents_do_not() {
    let bodies = Arc::new(std::sync::Mutex::new(Vec::<serde_json::Value>::new()));
    let seen = Arc::clone(&bodies);
    let server = common::spawn_mock_http_server(move |req| {
        let body: serde_json::Value = serde_json::from_str(&req.body).unwrap();
        let n = body["input"].as_array().map_or(0, Vec::len);
        seen.lock().unwrap().push(body);
        let mut v = vec![0.0f32; TEXT_EMBEDDING_DIM];
        v[0] = 1.0;
        common::MockHttpResponse::ok_json(&serde_json::json!({ "embeddings": vec![v; n] }))
    })
    .expect_requests(2);

    let embedder =
        everyindex::interpreter::OllamaTextEmbeddingInterpreter::new(server.url(), "test-embed");
    embedder
        .embed_query("tax receipts from last spring")
        .unwrap();
    embedder
        .embed_documents(&["plain document text".to_string()])
        .unwrap();
    server.join().unwrap();

    let bodies = bodies.lock().unwrap();
    // Chosen by the 2026-12-08 hill climb (evals/hillclimb/ledgers/2026-12-08-semantic-gate.md).
    assert_eq!(
        bodies[0]["input"][0],
        "Instruct: Retrieve the personal document that matches this description\nQuery:tax receipts from last spring"
    );
    assert_eq!(bodies[1]["input"][0], "plain document text");
}

/// Visual stub: every image sits on axis 0 and every text query at cosine 0.19 to it, which
/// clears the 0.18 text-query visual floor but not the 0.24 no-match floor.
struct WeakVisual;

impl everyindex::interpreter::VisualEmbeddingInterpreter for WeakVisual {
    fn name(&self) -> &str {
        "weak-visual"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn embed_image(&self, _path: &Path) -> Result<Vec<f32>, InterpreterError> {
        let mut v = vec![0.0f32; everyindex::interpreter::CLIPSTRAL_EMBEDDING_DIM];
        v[0] = 1.0;
        Ok(v)
    }
    fn embed_text(&self, _query: &str) -> Result<Vec<f32>, InterpreterError> {
        let mut v = vec![0.0f32; everyindex::interpreter::CLIPSTRAL_EMBEDDING_DIM];
        v[0] = 0.19;
        v[1] = (1.0f32 - 0.19 * 0.19).sqrt();
        Ok(v)
    }
    fn embed_video_frames(
        &self,
        _frames: &[std::path::PathBuf],
    ) -> Result<Vec<f32>, InterpreterError> {
        self.embed_image(Path::new("frame"))
    }
}

/// A 1x1 PNG.
const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F, 0x15, 0xC4,
    0x89, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0xF0,
    0x1F, 0x00, 0x05, 0x00, 0x01, 0xFF, 0x89, 0x99, 0x3D, 0x1D, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
];

#[test]
fn unconfident_queries_return_nothing_strictly_but_the_closest_matches_flagged() {
    let fx = fixture();
    std::fs::write(fx.root.join("sunset.png"), TINY_PNG).unwrap();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("docs"))
        .unwrap();
    let (embedder, _, _) = FakeTextEmbedder::new("v1");
    catalog
        .sync_source(
            "docs",
            &suite(Some(embedder)).with_visual(Box::new(WeakVisual)),
        )
        .unwrap();
    let (query_embedder, _, _) = FakeTextEmbedder::new("v1");
    catalog.set_text_interpreter(Some(Box::new(query_embedder)));
    catalog.set_visual_interpreter(Some(Box::new(WeakVisual)));

    // No exact lexical match, no confident dense match, visual below the 0.24 floor.
    let broad = SearchQuery::new("zebra quantum").with_limit(5);
    assert!(catalog.search(&broad).unwrap().is_empty());
    let closest = catalog.search_closest(&broad).unwrap();
    assert!(!closest.confident);
    assert!(
        closest
            .matches
            .iter()
            .any(|m| m.relative_path == "sunset.png"),
        "{:?}",
        closest.matches
    );

    // An exact lexical match is confident, and strict search agrees with it.
    let exact = SearchQuery::new("boarding").with_limit(5);
    let outcome = catalog.search_closest(&exact).unwrap();
    assert!(outcome.confident);
    assert_eq!(outcome.matches, catalog.search(&exact).unwrap());
}

/// Visual stub whose every text query sits at a fixed cosine to every image (images on axis 0).
struct VisualAtCosine(f32);

impl everyindex::interpreter::VisualEmbeddingInterpreter for VisualAtCosine {
    fn name(&self) -> &str {
        "fixed-cosine-visual"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn embed_image(&self, path: &Path) -> Result<Vec<f32>, InterpreterError> {
        WeakVisual.embed_image(path)
    }
    fn embed_text(&self, _query: &str) -> Result<Vec<f32>, InterpreterError> {
        let mut v = vec![0.0f32; everyindex::interpreter::CLIPSTRAL_EMBEDDING_DIM];
        v[0] = self.0;
        v[1] = (1.0f32 - self.0 * self.0).sqrt();
        Ok(v)
    }
    fn embed_video_frames(
        &self,
        frames: &[std::path::PathBuf],
    ) -> Result<Vec<f32>, InterpreterError> {
        WeakVisual.embed_video_frames(frames)
    }
}

/// The no-match floor is 0.24: a visual-only best match at 0.225 is flagged as not confident
/// (it was confident under the old 0.21 floor), while 0.25 still counts as a real match.
#[test]
fn visual_only_matches_below_the_floor_are_flagged_and_above_it_are_confident() {
    for (cosine, confident) in [(0.225f32, false), (0.25f32, true)] {
        let fx = fixture();
        std::fs::write(fx.root.join("sunset.png"), TINY_PNG).unwrap();
        let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
        catalog
            .register_local_source(&fx.root, Some("docs"))
            .unwrap();
        let (embedder, _, _) = FakeTextEmbedder::new("v1");
        catalog
            .sync_source(
                "docs",
                &suite(Some(embedder)).with_visual(Box::new(VisualAtCosine(cosine))),
            )
            .unwrap();
        let (query_embedder, _, _) = FakeTextEmbedder::new("v1");
        catalog.set_text_interpreter(Some(Box::new(query_embedder)));
        catalog.set_visual_interpreter(Some(Box::new(VisualAtCosine(cosine))));

        let query = SearchQuery::new("zebra quantum").with_limit(5);
        let closest = catalog.search_closest(&query).unwrap();
        assert_eq!(closest.confident, confident, "visual cosine {cosine}");
        assert!(
            closest
                .matches
                .iter()
                .any(|m| m.relative_path == "sunset.png"),
            "closest matches are still returned at cosine {cosine}: {:?}",
            closest.matches
        );
        assert_eq!(
            catalog.search(&query).unwrap().is_empty(),
            !confident,
            "strict search agrees with the flag at cosine {cosine}"
        );
    }
}

/// Visual query embedder for the concurrency test: the query call waits until the text query
/// embedding has started (proving the two run at the same time), then answers or fails.
struct RendezvousVisual {
    text_started: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
    fail: bool,
}

impl everyindex::interpreter::VisualEmbeddingInterpreter for RendezvousVisual {
    fn name(&self) -> &str {
        "weak-visual"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn embed_image(&self, path: &Path) -> Result<Vec<f32>, InterpreterError> {
        WeakVisual.embed_image(path)
    }
    fn embed_text(&self, query: &str) -> Result<Vec<f32>, InterpreterError> {
        let waited = self
            .text_started
            .lock()
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(5));
        if waited.is_err() {
            return Err(InterpreterError::VisualEmbedding {
                message: "text query embedding never ran concurrently".to_string(),
            });
        }
        if self.fail {
            return Err(InterpreterError::VisualEmbedding {
                message: "visual helper failed".to_string(),
            });
        }
        WeakVisual.embed_text(query)
    }
    fn embed_video_frames(
        &self,
        frames: &[std::path::PathBuf],
    ) -> Result<Vec<f32>, InterpreterError> {
        WeakVisual.embed_video_frames(frames)
    }
}

/// Text query embedder that announces it has started, then answers, fails or panics.
struct SignallingText {
    started: std::sync::mpsc::Sender<()>,
    reply: fn() -> Result<Vec<f32>, InterpreterError>,
}

impl TextEmbeddingInterpreter for SignallingText {
    fn name(&self) -> &str {
        "fake_text_embed"
    }
    fn version(&self) -> &str {
        "v1"
    }
    fn dimension(&self) -> usize {
        TEXT_EMBEDDING_DIM
    }
    fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, InterpreterError> {
        Ok(texts.iter().map(|t| embed_words(t)).collect())
    }
    fn embed_query(&self, _: &str) -> Result<Vec<f32>, InterpreterError> {
        self.started.send(()).unwrap();
        (self.reply)()
    }
}

#[test]
fn visual_and_text_query_embeddings_run_concurrently_and_keep_error_precedence() {
    let fx = fixture();
    std::fs::write(fx.root.join("sunset.png"), TINY_PNG).unwrap();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("docs"))
        .unwrap();
    let (embedder, _, _) = FakeTextEmbedder::new("v1");
    catalog
        .sync_source(
            "docs",
            &suite(Some(embedder)).with_visual(Box::new(WeakVisual)),
        )
        .unwrap();
    let query = SearchQuery::new("invoice consulting").with_limit(5);

    let mut arm = |visual_fails: bool, reply: fn() -> Result<Vec<f32>, InterpreterError>| {
        let (tx, rx) = std::sync::mpsc::channel();
        catalog.set_visual_interpreter(Some(Box::new(RendezvousVisual {
            text_started: std::sync::Mutex::new(rx),
            fail: visual_fails,
        })));
        catalog.set_text_interpreter(Some(Box::new(SignallingText { started: tx, reply })));
        catalog.search(&query)
    };

    // Both succeed: the visual call only answers once the text call is running.
    let matches = arm(false, || Ok(embed_words("invoice consulting"))).unwrap();
    assert!(
        matches[0].relative_path.ends_with("taxes.txt"),
        "{matches:?}"
    );

    // A semantic failure still degrades to lexical + visual.
    let matches = arm(false, || {
        Err(InterpreterError::TextEmbeddingUnavailable {
            message: "timed out".to_string(),
        })
    })
    .unwrap();
    assert!(
        matches[0].relative_path.ends_with("taxes.txt"),
        "{matches:?}"
    );

    // A visual error fails the search, even when the text call succeeds or panics.
    assert!(arm(true, || Ok(embed_words("invoice"))).is_err());
    assert!(arm(true, || panic!("text embedder bug")).is_err());
}

#[test]
fn dense_search_only_uses_chunks_from_the_active_model_and_version() {
    let fx = fixture();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("docs"))
        .unwrap();
    let (index, _, _) = FakeTextEmbedder::new("v1");
    catalog.sync_source("docs", &suite(Some(index))).unwrap();
    let (query, _, calls) = FakeTextEmbedder::new("v1");
    catalog.set_text_interpreter(Some(Box::new(query)));
    let paraphrase = SearchQuery::new("bill owed");
    assert!(!catalog.search(&paraphrase).unwrap().is_empty());

    let db = Connection::open(&fx.catalog_path).unwrap();
    // Keep other compatible chunks active so the kNN query really runs.
    for (name, version) in [("other", "v1"), ("fake_text_embed", "v2")] {
        db.execute(
            "UPDATE text_chunks SET interpreter_name=?1, interpreter_version=?2
                    WHERE item_id=(SELECT id FROM items WHERE relative_path='taxes.txt')",
            [name, version],
        )
        .unwrap();
        assert!(
            catalog
                .search_closest(&paraphrase)
                .unwrap()
                .matches
                .is_empty()
        );
    }
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    db.execute("UPDATE text_chunks SET interpreter_version='obsolete'", [])
        .unwrap();
    assert!(catalog.search(&paraphrase).unwrap().is_empty());
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn source_kind_recovers_a_semantic_match_below_the_global_knn_ceiling() {
    use everyindex::connector::SourceKind;
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("db");
    let mut catalog = Catalog::open(&path).unwrap();
    let docs = tmp.path().join("docs");
    std::fs::create_dir(&docs).unwrap();
    std::fs::write(
        docs.join("target.txt"),
        "invoice invoice invoice invoice due",
    )
    .unwrap();
    catalog.register_local_source(&docs, Some("docs")).unwrap();
    catalog
        .register_icloud_source(tmp.path(), Some("cloud"))
        .unwrap();
    let (model, _, queries) = FakeTextEmbedder::new("v1");
    catalog
        .sync_source("docs", &suite(Some(FakeTextEmbedder::new("v1").0)))
        .unwrap();
    catalog.set_text_interpreter(Some(Box::new(model)));

    // Each of the 4,100 iCloud Items is closer than the one local paraphrase.
    let db = Connection::open(&path).unwrap();
    db.execute_batch("WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<4100)
        INSERT INTO items(source_id, locator, relative_path, media_kind, size_bytes, modified_ns, content_hash, first_seen_at_ms, last_seen_at_ms)
        SELECT sources.id, 'cloud/'||x, x||'.txt', 'text', 1, 1, x, 1, 1 FROM n, sources WHERE sources.name='cloud';
        INSERT INTO text_chunks(item_id,chunk_index,interpreter_name,interpreter_version,created_at_ms)
        SELECT id,0,'fake_text_embed','v1',1 FROM items WHERE locator LIKE 'cloud/%';").unwrap();
    let blob: Vec<u8> = embed_words("payment")
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    db.execute("INSERT INTO vec_text_chunks(rowid,embedding) SELECT id,?1 FROM text_chunks WHERE item_id IN (SELECT id FROM items WHERE locator LIKE 'cloud/%')", [blob]).unwrap();
    let query = SearchQuery::new("payment");
    let hits = catalog
        .search(&query.clone().with_source_kinds([SourceKind::LocalFolder]))
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].relative_path, "target.txt");
    assert_eq!(hits[0].interpretation_kind, "semantic");
    assert!(
        catalog
            .search(&query.with_source_kinds([SourceKind::AppleMail]))
            .unwrap()
            .is_empty()
    );
    assert_eq!(queries.load(Ordering::SeqCst), 1);
}
