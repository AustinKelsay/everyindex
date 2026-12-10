//! Asking for more results must never reorder the top ones: the first `k` Matches of a
//! `limit = K` search equal a `limit = k` search for every `k <= K`, under lexical, visual,
//! semantic and rerank configs. Candidate depth is fixed, not derived from `limit`
//! (`evals/hillclimb/ledgers/2026-12-10-limit-stable-ranks.md`).

mod common;

use common::{DeterministicVisual, NoopOcr, NoopPdf};
use everyindex::catalog::{Catalog, MediaFilter, SearchQuery};
use everyindex::connector::ItemMediaKind;
use everyindex::interpreter::{
    InterpreterError, InterpreterSuite, RerankInterpreter, TEXT_EMBEDDING_DIM,
    TextEmbeddingInterpreter, normalize_text_embedding,
};
use tempfile::TempDir;

const CONCEPTS: &[&[&str]] = &[
    &["invoice", "bill", "payment", "owed"],
    &["flight", "airline", "boarding", "plane"],
    &["recipe", "cooking", "ingredients", "dish"],
];
const VOCAB: &[&str] = &[
    "invoice",
    "bill",
    "payment",
    "owed",
    "flight",
    "airline",
    "boarding",
    "plane",
    "recipe",
    "cooking",
    "ingredients",
    "dish",
    "garden",
    "notes",
    "meeting",
    "budget",
    "travel",
    "report",
    "draft",
    "preferred",
];

struct FakeText;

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

impl TextEmbeddingInterpreter for FakeText {
    fn name(&self) -> &str {
        "fake_text_embed"
    }
    fn version(&self) -> &str {
        "v1"
    }
    fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, InterpreterError> {
        Ok(texts.iter().map(|t| embed_words(t)).collect())
    }
    fn embed_query(&self, query: &str) -> Result<Vec<f32>, InterpreterError> {
        Ok(embed_words(query))
    }
}

struct FakeReranker;
impl RerankInterpreter for FakeReranker {
    fn rerank(&self, _: &str, documents: &[String]) -> Result<Vec<f64>, InterpreterError> {
        Ok(documents
            .iter()
            .map(|d| if d.contains("preferred") { 0.9 } else { 0.1 })
            .collect())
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

const DOC_COUNT: usize = 320;
const IMAGE_COUNT: usize = 140;

/// Synthetic library big enough that every signal's candidate list is deeper than any default
/// limit: pseudo-random word salads (deterministic) plus many images with stub visual vectors.
fn build_library() -> (TempDir, std::path::PathBuf) {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("lib");
    std::fs::create_dir_all(&root).unwrap();
    let mut state: u64 = 0x2026_1210;
    let mut next = move || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (state >> 33) as usize
    };
    for i in 0..DOC_COUNT {
        let words = 6 + next() % 14;
        let body: Vec<&str> = (0..words).map(|_| VOCAB[next() % VOCAB.len()]).collect();
        std::fs::write(
            root.join(format!("doc{i:03}.txt")),
            format!("{} with some searchable padding text", body.join(" ")),
        )
        .unwrap();
    }
    for i in 0..IMAGE_COUNT {
        std::fs::write(
            root.join(format!("pic{i:03}-{}.png", next() % 97)),
            TINY_PNG,
        )
        .unwrap();
    }
    let catalog_path = tmp.path().join("catalog.sqlite");
    {
        let mut catalog = Catalog::open(&catalog_path).unwrap();
        catalog.register_local_source(&root, Some("lib")).unwrap();
        let suite = InterpreterSuite::new(Box::new(NoopOcr), Box::new(NoopPdf))
            .with_visual(Box::new(DeterministicVisual::default()))
            .with_text_embedding(Box::new(FakeText));
        catalog.sync_source("lib", &suite).unwrap();
    }
    // Stored Interpretations only: a few documents become transcripts, so reranking has
    // transcript OR candidates to pull in.
    let db = rusqlite::Connection::open(&catalog_path).unwrap();
    db.execute(
        "UPDATE items SET media_kind='audio' WHERE relative_path IN ('doc007.txt', 'doc113.txt', 'doc201.txt')",
        [],
    )
    .unwrap();
    db.execute(
        "UPDATE interpretations SET kind='transcript' WHERE item_id IN (SELECT id FROM items WHERE media_kind='audio')",
        [],
    )
    .unwrap();
    (tmp, catalog_path)
}

#[derive(Clone, Copy, Debug)]
enum Config {
    Lexical,
    Visual,
    Semantic,
    SemanticVisual,
    Rerank,
}

fn open(path: &std::path::Path, config: Config) -> Catalog {
    let catalog = Catalog::open(path).unwrap();
    match config {
        Config::Lexical => catalog,
        Config::Visual => catalog.with_visual_interpreter(Box::new(DeterministicVisual::default())),
        Config::Semantic => catalog.with_text_interpreter(Box::new(FakeText)),
        Config::SemanticVisual => catalog
            .with_text_interpreter(Box::new(FakeText))
            .with_visual_interpreter(Box::new(DeterministicVisual::default())),
        Config::Rerank => catalog
            .with_text_interpreter(Box::new(FakeText))
            .with_visual_interpreter(Box::new(DeterministicVisual::default()))
            .with_reranker(Box::new(FakeReranker)),
    }
}

const QUERIES: &[&str] = &[
    "invoice",
    "invoice payment",
    "bill owed",
    "flight boarding plane",
    "recipe dish preferred",
    "garden budget",
    "invoice flight recipe",
    "meeting notes draft report",
    "travel preferred",
];
const LIMITS: &[usize] = &[1, 2, 3, 5, 8, 10, 15, 20, 30, 50];

type Ids = Vec<(i64, Option<i64>)>;

fn ranked(catalog: &Catalog, query: &SearchQuery) -> (Ids, bool) {
    let outcome = catalog.search_closest(query).unwrap();
    let ids = outcome
        .matches
        .iter()
        .map(|m| (m.item_id, m.segment_id))
        .collect();
    (ids, outcome.confident)
}

/// Every pair of limits agrees on the shorter list's order, and on the confidence flag.
fn assert_limit_stable(catalog: &Catalog, base: &SearchQuery, label: &str) -> usize {
    let runs: Vec<(usize, Ids, bool)> = LIMITS
        .iter()
        .map(|&limit| {
            let (ids, confident) = ranked(catalog, &base.clone().with_limit(limit));
            (limit, ids, confident)
        })
        .collect();
    let mut compared = 0;
    for (i, (small, small_ids, small_confident)) in runs.iter().enumerate() {
        for (large, large_ids, large_confident) in &runs[i + 1..] {
            let n = small_ids.len();
            assert!(
                large_ids.len() >= n,
                "{label}: limit {large} returned fewer results than limit {small}"
            );
            assert_eq!(
                &large_ids[..n],
                &small_ids[..],
                "{label}: top {n} of limit {large} differs from limit {small}"
            );
            assert_eq!(
                small_confident, large_confident,
                "{label}: confidence flag differs between limit {small} and {large}"
            );
            compared += 1;
        }
    }
    compared
}

fn assert_config_is_limit_stable(config: Config) {
    let (_tmp, path) = build_library();
    let catalog = open(&path, config);
    let mut compared = 0;
    for &query in QUERIES {
        let label = format!("{config:?} {query:?}");
        compared += assert_limit_stable(&catalog, &SearchQuery::new(query), &label);
    }
    assert!(
        compared >= 9 * 45,
        "property check ran only {compared} pairs"
    );
}

#[test]
fn lexical_top_k_does_not_depend_on_limit() {
    assert_config_is_limit_stable(Config::Lexical);
}

#[test]
fn visual_top_k_does_not_depend_on_limit() {
    assert_config_is_limit_stable(Config::Visual);
}

#[test]
fn semantic_top_k_does_not_depend_on_limit() {
    assert_config_is_limit_stable(Config::Semantic);
}

#[test]
fn semantic_with_visual_top_k_does_not_depend_on_limit() {
    assert_config_is_limit_stable(Config::SemanticVisual);
}

#[test]
fn rerank_top_k_does_not_depend_on_limit() {
    assert_config_is_limit_stable(Config::Rerank);
}

#[test]
fn the_result_list_still_fills_up_to_the_limit() {
    let (_tmp, path) = build_library();
    let catalog = open(&path, Config::SemanticVisual);
    for limit in [10, 20, 50] {
        let (ids, _) = ranked(&catalog, &SearchQuery::new("invoice").with_limit(limit));
        assert_eq!(ids.len(), limit, "limit {limit} must fill");
    }
}

#[test]
fn filtered_searches_are_limit_stable_too() {
    let (_tmp, path) = build_library();
    for &config in &[Config::Lexical, Config::SemanticVisual, Config::Rerank] {
        let catalog = open(&path, config);
        for kind in [
            ItemMediaKind::Text,
            ItemMediaKind::Image,
            ItemMediaKind::Audio,
        ] {
            let filter = MediaFilter {
                kinds: vec![kind],
                ..MediaFilter::default()
            };
            for &query in QUERIES {
                let filtered = SearchQuery::new(query).with_media_filter(filter.clone());
                assert_limit_stable(
                    &catalog,
                    &filtered,
                    &format!("{config:?} {kind:?} {query:?}"),
                );
            }
        }
    }
}
