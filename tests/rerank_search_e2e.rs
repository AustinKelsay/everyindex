//! Search-time reranking through the Catalog Interface and a local model Seam.
mod common;
use common::{NoopOcr, NoopPdf};
use everyindex::catalog::{Catalog, SearchQuery};
use everyindex::interpreter::{InterpreterError, InterpreterSuite, RerankInterpreter};
use tempfile::TempDir;

struct FakeReranker;
impl RerankInterpreter for FakeReranker {
    fn rerank(&self, _: &str, documents: &[String]) -> Result<Vec<f64>, InterpreterError> {
        Ok(documents
            .iter()
            .map(|d| if d.contains("preferred") { 0.9 } else { 0.1 })
            .collect())
    }
}

#[test]
fn text_matches_reorder_while_off_and_failure_preserve_exact_results() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("docs");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(
        root.join("a.txt"),
        "orchard orchard ordinary notes with enough searchable text",
    )
    .unwrap();
    std::fs::write(
        root.join("b.txt"),
        "orchard preferred notes with enough searchable text for ranking",
    )
    .unwrap();
    let mut catalog = Catalog::open(tmp.path().join("catalog.sqlite")).unwrap();
    let source = catalog.register_local_source(&root, Some("docs")).unwrap();
    catalog
        .sync_source(
            &source.name,
            &InterpreterSuite::new(Box::new(NoopOcr), Box::new(NoopPdf)),
        )
        .unwrap();
    let query = SearchQuery::new("orchard");
    let baseline = catalog.search_closest(&query).unwrap();
    assert!(baseline.matches[0].relative_path.ends_with("a.txt"));
    catalog = catalog.with_reranker(Box::new(FakeReranker));
    assert_eq!(
        catalog
            .search_closest(&query.clone().with_rerank(false))
            .unwrap(),
        baseline
    );
    let ranked = catalog.search_closest(&query).unwrap();
    assert!(ranked.matches[0].relative_path.ends_with("b.txt"));
    assert_eq!(ranked.confident, baseline.confident);
    assert_eq!(ranked.matches[0].score, baseline.matches[1].score);
}

struct BrokenReranker(u8);
impl RerankInterpreter for BrokenReranker {
    fn rerank(&self, _: &str, docs: &[String]) -> Result<Vec<f64>, InterpreterError> {
        match self.0 {
            0 => Err(InterpreterError::Rerank {
                message: "unavailable".into(),
            }),
            1 => Ok(vec![]),
            _ => Ok(vec![f64::NAN; docs.len()]),
        }
    }
}

fn fixture() -> (TempDir, Catalog) {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("docs");
    std::fs::create_dir(&root).unwrap();
    for (name, content) in [
        (
            "a.txt",
            "orchard budget alpha ordinary notes with enough searchable text",
        ),
        (
            "b.txt",
            "orchard budget beta ordinary notes with enough searchable text",
        ),
        (
            "c.txt",
            "orchard budget gamma ordinary notes with enough searchable text",
        ),
        (
            "d.txt",
            "orchard budget delta ordinary notes with enough searchable text",
        ),
        (
            "e.txt",
            "orchard budget epsilon ordinary notes with enough searchable text",
        ),
        (
            "f.txt",
            "orchard budget zeta ordinary notes with enough searchable text",
        ),
        (
            "transcript.txt",
            "orchard preferred spoken notes on planting trees and irrigation",
        ),
    ] {
        std::fs::write(root.join(name), content).unwrap();
    }
    let mut catalog = Catalog::open(tmp.path().join("catalog.sqlite")).unwrap();
    catalog.register_local_source(&root, Some("docs")).unwrap();
    catalog
        .sync_source(
            "docs",
            &InterpreterSuite::new(Box::new(NoopOcr), Box::new(NoopPdf)),
        )
        .unwrap();
    // Synthetic Catalog fixture: metadata and an already-stored speech Interpretation.
    let db = rusqlite::Connection::open(tmp.path().join("catalog.sqlite")).unwrap();
    db.execute(
        "UPDATE items SET media_kind='image' WHERE relative_path IN ('a.txt','c.txt')",
        [],
    )
    .unwrap();
    db.execute(
        "UPDATE items SET media_kind='audio' WHERE relative_path='transcript.txt'",
        [],
    )
    .unwrap();
    db.execute("UPDATE interpretations SET kind='transcript' WHERE item_id IN (SELECT id FROM items WHERE relative_path='transcript.txt')", []).unwrap();
    (tmp, catalog)
}

#[test]
fn images_keep_top_five_positions_and_transcript_or_candidate_can_enter() {
    let (_tmp, catalog) = fixture();
    let q = SearchQuery::new("orchard budget").with_limit(20);
    let baseline = catalog.search_closest(&q).unwrap();
    assert!(
        !baseline
            .matches
            .iter()
            .any(|m| m.relative_path == "transcript.txt")
    );
    let reranked = catalog
        .with_reranker(Box::new(FakeReranker))
        .search_closest(&q)
        .unwrap();
    for (i, m) in baseline.matches.iter().take(5).enumerate() {
        if m.media_kind == everyindex::connector::ItemMediaKind::Image {
            assert_eq!(&reranked.matches[i], m);
        }
    }
    assert_eq!(reranked.matches[1].relative_path, "transcript.txt");
    assert_eq!(reranked.confident, baseline.confident);
    let mut ids: Vec<_> = reranked.matches.iter().map(|m| m.item_id).collect();
    let n = ids.len();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), n);
}

/// Gives `c.txt` (an image in the fixture) the stored OCR text `ocr`, which mentions "preferred".
fn give_image_ocr(tmp: &TempDir, ocr: &str) {
    let db = rusqlite::Connection::open(tmp.path().join("catalog.sqlite")).unwrap();
    db.execute(
        "UPDATE interpretations SET kind='ocr', content=?1 WHERE item_id IN (SELECT id FROM items WHERE relative_path='c.txt')",
        [ocr],
    )
    .unwrap();
}

#[test]
fn images_with_enough_ocr_text_are_reranked_and_photos_keep_their_position() {
    let long_ocr = format!(
        "orchard budget preferred screenshot text {}",
        "readable words on the screen ".repeat(4)
    );
    assert!(long_ocr.chars().count() >= 100);
    let short_ocr = "orchard budget preferred photo sign";
    assert!(short_ocr.chars().count() < 100);
    let q = SearchQuery::new("orchard budget").with_limit(20);

    let (tmp, catalog) = fixture();
    give_image_ocr(&tmp, &long_ocr);
    let baseline = catalog.search_closest(&q).unwrap();
    let before = baseline
        .matches
        .iter()
        .position(|m| m.relative_path == "c.txt")
        .unwrap();
    assert!(
        before > 0 && before < 5,
        "fixture: the image sits in the top five"
    );
    let reranked = catalog
        .with_reranker(Box::new(FakeReranker))
        .search_closest(&q)
        .unwrap();
    let after = reranked
        .matches
        .iter()
        .position(|m| m.relative_path == "c.txt")
        .unwrap();
    assert!(
        after < before,
        "a screenshot with real text moves up ({before} -> {after})"
    );
    let a_position = |r: &everyindex::catalog::SearchOutcome| {
        r.matches
            .iter()
            .position(|m| m.relative_path == "a.txt")
            .unwrap()
    };
    assert_eq!(
        a_position(&reranked),
        a_position(&baseline),
        "the image without OCR stays put"
    );
    assert_eq!(reranked.confident, baseline.confident);

    let (tmp, catalog) = fixture();
    give_image_ocr(&tmp, short_ocr);
    let baseline = catalog.search_closest(&q).unwrap();
    let reranked = catalog
        .with_reranker(Box::new(FakeReranker))
        .search_closest(&q)
        .unwrap();
    let position = |r: &everyindex::catalog::SearchOutcome| {
        r.matches
            .iter()
            .position(|m| m.relative_path == "c.txt")
            .unwrap()
    };
    assert_eq!(
        position(&reranked),
        position(&baseline),
        "little OCR text means a photo: it stays put"
    );
}

struct NearlyEqualReranker;
impl RerankInterpreter for NearlyEqualReranker {
    fn rerank(&self, _: &str, docs: &[String]) -> Result<Vec<f64>, InterpreterError> {
        Ok(docs
            .iter()
            .map(|d| if d.contains("delta") { 0.505 } else { 0.5 })
            .collect())
    }
}

#[test]
fn rank_prior_overcomes_a_small_probability_increase_and_tail_is_untouched() {
    let (_tmp, catalog) = fixture();
    let q = SearchQuery::new("orchard budget").with_limit(6);
    let baseline = catalog.search_closest(&q).unwrap();
    let reranked = catalog
        .with_reranker(Box::new(NearlyEqualReranker))
        .search_closest(&q)
        .unwrap();
    // The rank-2 text's blend is .5667, versus .5469 for rank-4 at p=.505.
    assert_eq!(reranked, baseline);
}

#[test]
fn model_errors_and_invalid_scores_fall_back_byte_for_byte() {
    for mode in 0..3 {
        let (_tmp, catalog) = fixture();
        let q = SearchQuery::new("orchard budget");
        let expected = serde_json::to_vec(&catalog.search_closest(&q).unwrap()).unwrap();
        let actual = catalog
            .with_reranker(Box::new(BrokenReranker(mode)))
            .search_closest(&q)
            .unwrap();
        assert_eq!(serde_json::to_vec(&actual).unwrap(), expected);
    }
}

#[test]
fn missing_helper_and_timeout_fall_back_exactly() {
    use everyindex::interpreter::RerankSubprocessInterpreter;
    for (program, args) in [
        ("/nonexistent/eidx-reranker", vec![]),
        (
            "python3",
            vec!["-c".into(), "import time; time.sleep(10)".into()],
        ),
    ] {
        let (_tmp, catalog) = fixture();
        let q = SearchQuery::new("orchard budget");
        let baseline = catalog.search_closest(&q).unwrap();
        let client = RerankSubprocessInterpreter::from_command(program, args, "fake")
            .with_timeout(std::time::Duration::from_millis(50));
        assert_eq!(
            catalog
                .with_reranker(Box::new(client))
                .search_closest(&q)
                .unwrap(),
            baseline
        );
    }
}

#[test]
fn mcp_search_parameter_can_enable_and_disable_reranking() {
    let (_tmp, mut catalog) = fixture();
    catalog.set_reranker(Box::new(FakeReranker), false);
    let mut server = everyindex::mcp::McpServer::new(catalog);
    let mut search = |enabled| {
        let response = server.handle_message(&serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"search","arguments":{"query":"orchard budget","rerank":enabled}}})).unwrap();
        serde_json::from_str::<serde_json::Value>(
            response["result"]["content"][0]["text"].as_str().unwrap(),
        )
        .unwrap()
    };
    let off = search(false);
    let on = search(true);
    assert_eq!(on["matches"][1]["relative_path"], "transcript.txt");
    assert_eq!(search(false), off);
    assert_eq!(on["confident"], off["confident"]);
}

#[test]
fn transcript_candidates_respect_source_and_media_filters() {
    use everyindex::catalog::MediaFilter;
    use everyindex::connector::ItemMediaKind;
    let (_tmp, catalog) = fixture();
    let catalog = catalog.with_reranker(Box::new(FakeReranker));
    let query = SearchQuery::new("orchard budget")
        .with_source("docs")
        .with_media_filter(MediaFilter {
            kinds: vec![ItemMediaKind::Text],
            ..Default::default()
        });
    let result = catalog.search_closest(&query).unwrap();
    assert!(
        result
            .matches
            .iter()
            .all(|m| m.media_kind == ItemMediaKind::Text)
    );
    assert!(
        !result
            .matches
            .iter()
            .any(|m| m.relative_path == "transcript.txt")
    );
    assert!(
        catalog
            .search(&query.with_source("missing"))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn exact_duplicate_transcript_stays_behind_distinct_matches_after_reranking() {
    let (tmp, catalog) = fixture();
    let db = rusqlite::Connection::open(tmp.path().join("catalog.sqlite")).unwrap();
    db.execute("UPDATE items SET content_hash=(SELECT content_hash FROM items WHERE relative_path='a.txt') WHERE relative_path='transcript.txt'", []).unwrap();
    let result = catalog
        .with_reranker(Box::new(FakeReranker))
        .search(&SearchQuery::new("orchard budget").with_limit(20))
        .unwrap();
    assert_eq!(result.last().unwrap().relative_path, "transcript.txt");
}

#[test]
fn small_limits_are_prefixes_of_the_full_reranked_window() {
    let (tmp, catalog) = fixture();
    let db = rusqlite::Connection::open(tmp.path().join("catalog.sqlite")).unwrap();
    db.execute("UPDATE items SET media_kind='text'", [])
        .unwrap();
    struct PreferBeta;
    impl RerankInterpreter for PreferBeta {
        fn rerank(&self, _: &str, docs: &[String]) -> Result<Vec<f64>, InterpreterError> {
            Ok(docs
                .iter()
                .map(|d| if d.contains("beta") { 0.9 } else { 0.1 })
                .collect())
        }
    }
    let catalog = catalog.with_reranker(Box::new(PreferBeta));
    let full = catalog
        .search(&SearchQuery::new("orchard budget").with_limit(20))
        .unwrap();
    assert_eq!(full[0].relative_path, "b.txt");
    for limit in 1..=6 {
        assert_eq!(
            catalog
                .search(&SearchQuery::new("orchard budget").with_limit(limit))
                .unwrap(),
            full[..limit]
        );
    }
}

#[test]
fn each_segment_keeps_its_own_fused_rank_prior() {
    let (tmp, catalog) = fixture();
    let db = rusqlite::Connection::open(tmp.path().join("catalog.sqlite")).unwrap();
    db.execute("DELETE FROM interpretations WHERE item_id NOT IN (SELECT id FROM items WHERE relative_path IN ('a.txt','b.txt'))", []).unwrap();
    db.execute(
        "UPDATE items SET media_kind='audio' WHERE relative_path='a.txt'",
        [],
    )
    .unwrap();
    db.execute("INSERT INTO segments(item_id,segment_index,start_ms,end_ms) SELECT id,0,0,1000 FROM items WHERE relative_path='a.txt'", []).unwrap();
    db.execute("UPDATE interpretations SET segment_id=(SELECT id FROM segments), content='orchard budget orchard budget orchard budget enough searchable text' WHERE item_id=(SELECT id FROM items WHERE relative_path='a.txt')", []).unwrap();
    db.execute("INSERT INTO segments(item_id,segment_index,start_ms,end_ms) SELECT id,1,1000,2000 FROM items WHERE relative_path='a.txt'", []).unwrap();
    db.execute("INSERT INTO interpretations(item_id,segment_id,interpreter_name,interpreter_version,kind,content,created_at_ms) SELECT item_id,id,'fake','1','text','orchard budget ordinary notes with enough searchable text and several extra words for the final segment',0 FROM segments WHERE segment_index=1", []).unwrap();
    db.execute("DELETE FROM interpretations_fts", []).unwrap();
    db.execute("INSERT INTO interpretations_fts(rowid,content,relative_path) SELECT interpretations.id,content,relative_path FROM interpretations JOIN items ON items.id=interpretations.item_id", []).unwrap();
    let q = SearchQuery::new("orchard budget");
    let base = catalog.search(&q).unwrap();
    assert_eq!(
        base.iter()
            .map(|m| (m.relative_path.as_str(), m.segment_index))
            .collect::<Vec<_>>(),
        vec![("a.txt", Some(0)), ("b.txt", None), ("a.txt", Some(1))]
    );
    assert_eq!(
        catalog
            .with_reranker(Box::new(NearlyEqualReranker))
            .search(&q)
            .unwrap(),
        base
    );
}

#[test]
fn transcript_in_fused_tail_uses_the_phase_one_fused_prior() {
    let (tmp, catalog) = fixture();
    let db = rusqlite::Connection::open(tmp.path().join("catalog.sqlite")).unwrap();
    db.execute("UPDATE items SET media_kind='text'", [])
        .unwrap();
    db.execute("UPDATE interpretations SET kind='transcript' WHERE item_id=(SELECT id FROM items WHERE relative_path='f.txt')", []).unwrap();
    struct TailProbability;
    impl RerankInterpreter for TailProbability {
        fn rerank(&self, _: &str, docs: &[String]) -> Result<Vec<f64>, InterpreterError> {
            Ok(docs
                .iter()
                .map(|d| if d.contains("zeta") { 0.53 } else { 0.5 })
                .collect())
        }
    }
    let query = SearchQuery::new("orchard budget");
    assert_eq!(catalog.search(&query).unwrap()[5].relative_path, "f.txt");
    let ranked = catalog
        .with_reranker(Box::new(TailProbability))
        .search(&query)
        .unwrap();
    // With 0.90/0.10 blend, f.txt at fused rank 6 (0.90*0.53 + 0.10/1.6 = 0.5395)
    // lands at index 1 behind rank-1 a.txt (0.5409) and ahead of rank-2 b.txt (0.5333).
    assert_eq!(ranked[1].relative_path, "f.txt");
}

#[test]
fn top_ten_distinct_items_promote_deep_matches_without_segment_starvation() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("docs");
    std::fs::create_dir(&root).unwrap();
    // 10 distinct items: item 1 has 4 repeated segments; item 10 is the preferred match.
    for i in 1..=10 {
        let marker = if i == 10 { "preferred" } else { "ordinary" };
        let repeats = 12 - i;
        let body = format!(
            "{} {} notes with enough searchable text for ranking",
            "orchard ".repeat(repeats),
            marker
        );
        std::fs::write(root.join(format!("doc_{i:02}.txt")), body).unwrap();
    }
    let mut catalog = Catalog::open(tmp.path().join("catalog.sqlite")).unwrap();
    catalog.register_local_source(&root, Some("docs")).unwrap();
    catalog
        .sync_source(
            "docs",
            &InterpreterSuite::new(Box::new(NoopOcr), Box::new(NoopPdf)),
        )
        .unwrap();
    // Turn doc_01.txt into a 4-segment audio item so its repeated segments occupy 4 raw slots
    // ahead of doc_10.txt (pushing doc_10.txt past raw slot 10, while staying within 10 distinct items).
    let db = rusqlite::Connection::open(tmp.path().join("catalog.sqlite")).unwrap();
    db.execute(
        "UPDATE items SET media_kind='audio' WHERE relative_path='doc_01.txt'",
        [],
    )
    .unwrap();
    let doc1_id: i64 = db
        .query_row(
            "SELECT id FROM items WHERE relative_path='doc_01.txt'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    db.execute("DELETE FROM interpretations WHERE item_id=?1", [doc1_id])
        .unwrap();
    for seg_idx in 0..4 {
        db.execute(
            "INSERT INTO segments(item_id,segment_index,start_ms,end_ms) VALUES (?1,?2,?3,?4)",
            rusqlite::params![doc1_id, seg_idx, seg_idx * 1000, (seg_idx + 1) * 1000],
        )
        .unwrap();
        let seg_id = db.last_insert_rowid();
        let content = format!(
            "{} ordinary segment {seg_idx} notes with enough searchable text",
            "orchard ".repeat(14 - seg_idx as usize)
        );
        db.execute(
            "INSERT INTO interpretations(item_id,segment_id,interpreter_name,interpreter_version,kind,content,created_at_ms) VALUES (?1,?2,'fake','1','transcript',?3,0)",
            rusqlite::params![doc1_id, seg_id, content],
        )
        .unwrap();
    }
    db.execute("DELETE FROM interpretations_fts", []).unwrap();
    db.execute(
        "INSERT INTO interpretations_fts(rowid,content,relative_path) SELECT interpretations.id,content,relative_path FROM interpretations JOIN items ON items.id=interpretations.item_id",
        [],
    )
    .unwrap();

    let query = SearchQuery::new("orchard").with_limit(20);
    let baseline = catalog.search_closest(&query).unwrap();
    let base_slot = baseline
        .matches
        .iter()
        .position(|m| m.relative_path == "doc_10.txt")
        .unwrap();
    assert!(
        base_slot >= 10,
        "fixture: repeated segments should push doc_10.txt past raw slot 10, got {base_slot}"
    );
    let reranked = catalog
        .with_reranker(Box::new(FakeReranker))
        .search_closest(&query)
        .unwrap();
    assert_eq!(reranked.matches[0].relative_path, "doc_10.txt");
}

#[test]
fn transcript_cutoff_counts_only_eligible_candidates() {
    use everyindex::catalog::MediaFilter;
    use everyindex::connector::ItemMediaKind;
    let (tmp, catalog) = fixture();
    let db = rusqlite::Connection::open(tmp.path().join("catalog.sqlite")).unwrap();
    db.execute("UPDATE interpretations SET kind='transcript' WHERE item_id IN (SELECT id FROM items WHERE relative_path IN ('a.txt','b.txt','c.txt'))", []).unwrap();
    db.execute("UPDATE items SET media_kind=CASE WHEN relative_path IN ('a.txt','b.txt','c.txt') THEN 'audio' ELSE 'text' END", []).unwrap();
    let query = SearchQuery::new("orchard budget")
        .with_source("docs")
        .with_media_filter(MediaFilter {
            kinds: vec![ItemMediaKind::Text],
            ..Default::default()
        });
    let result = catalog
        .with_reranker(Box::new(FakeReranker))
        .search(&query)
        .unwrap();
    assert_eq!(result[0].relative_path, "transcript.txt");
    assert!(
        result
            .iter()
            .all(|m| m.media_kind == ItemMediaKind::Text && m.source_name == "docs")
    );
}

#[test]
fn warm_hung_helper_falls_back_within_four_seconds_and_respawns_lazily() {
    use everyindex::interpreter::RerankSubprocessInterpreter;
    use std::time::{Duration, Instant};
    let (tmp, catalog) = fixture();
    let marker = tmp.path().join("spawned");
    let code = r#"import json,sys,time,pathlib
marker=pathlib.Path(sys.argv[1]); first=not marker.exists(); marker.touch(); n=0
for line in sys.stdin:
 r=json.loads(line); n+=1
 if first and n==2: time.sleep(6)
 print(json.dumps({'ok':True,'scores':[.9 if 'preferred' in d else .1 for d in r['documents']]}),flush=True)
"#;
    let q = SearchQuery::new("orchard budget");
    let baseline = catalog.search_closest(&q).unwrap();
    let client = RerankSubprocessInterpreter::from_command(
        "python3",
        vec![
            "-c".into(),
            code.into(),
            marker.to_string_lossy().into_owned(),
        ],
        "fake",
    );
    let catalog = catalog.with_reranker(Box::new(client));
    let ranked = catalog.search_closest(&q).unwrap();
    assert_ne!(ranked, baseline);
    let started = Instant::now();
    assert_eq!(catalog.search_closest(&q).unwrap(), baseline);
    assert!(started.elapsed() < Duration::from_secs(4));
    assert_eq!(catalog.search_closest(&q).unwrap(), ranked);
}

/// Minimal valid 1x1 PNG bytes so local PIL-native image materialization succeeds without ffmpeg.
const TINY_PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0xF8, 0xCF, 0xC0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E,
    0x44, 0xAE, 0x42, 0x60, 0x82,
];

fn visual_fixture(include_doc: bool, screen_long_ocr: bool) -> (TempDir, Catalog) {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("media");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("alpha.png"), TINY_PNG).unwrap();
    // These tests model distinct photos. A second copy of the same PNG
    // would correctly be excluded from both reranker budgets.
    const BLUE_PNG: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2,
        0, 0, 0, 144, 119, 83, 222, 0, 0, 0, 12, 73, 68, 65, 84, 120, 156, 99, 96, 96, 248, 15, 0,
        1, 3, 1, 0, 8, 137, 194, 236, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    std::fs::write(root.join("beta.png"), BLUE_PNG).unwrap();
    if include_doc {
        std::fs::write(
            root.join("note.txt"),
            "orchard orchard middle document with enough searchable text for ranking",
        )
        .unwrap();
    }
    let mut catalog = Catalog::open(tmp.path().join("catalog.sqlite")).unwrap();
    catalog.register_local_source(&root, Some("media")).unwrap();
    catalog
        .sync_source(
            "media",
            &InterpreterSuite::new(Box::new(NoopOcr), Box::new(NoopPdf)),
        )
        .unwrap();
    let db = rusqlite::Connection::open(tmp.path().join("catalog.sqlite")).unwrap();
    let alpha_ocr = if screen_long_ocr {
        format!(
            "orchard orchard orchard preferred screenshot text {}",
            "readable words on screen ".repeat(5)
        )
    } else {
        "orchard orchard orchard photo".to_string()
    };
    // Keep beta below the document by BM25, independently of duplicate handling.
    let beta_ocr =
        "orchard photo with a few incidental words on a sign beside the road".to_string();
    for (name, ocr) in [("alpha.png", alpha_ocr), ("beta.png", beta_ocr)] {
        db.execute(
            "INSERT INTO interpretations(item_id,segment_id,interpreter_name,interpreter_version,kind,content,created_at_ms)
             SELECT id, NULL, 'fake_ocr', '1', 'ocr', ?2, 0 FROM items WHERE relative_path=?1",
            rusqlite::params![name, ocr],
        )
        .unwrap();
    }
    db.execute("DELETE FROM interpretations_fts", []).unwrap();
    db.execute(
        "INSERT INTO interpretations_fts(rowid,content,relative_path)
         SELECT interpretations.id,content,relative_path FROM interpretations
         JOIN items ON items.id=interpretations.item_id",
        [],
    )
    .unwrap();
    (tmp, catalog)
}

#[test]
fn visual_reranking_promotes_matching_photo_while_leaving_documents_pinned() {
    struct PreferBetaPhoto;
    impl RerankInterpreter for PreferBetaPhoto {
        fn rerank(&self, _: &str, docs: &[String]) -> Result<Vec<f64>, InterpreterError> {
            Ok(vec![0.5; docs.len()])
        }
        fn supports_visual_rerank(&self) -> bool {
            true
        }
        fn rerank_images(
            &self,
            _: &str,
            paths: &[std::path::PathBuf],
        ) -> Result<Option<Vec<f64>>, InterpreterError> {
            Ok(Some(
                paths
                    .iter()
                    .map(|p| {
                        if p.file_name().and_then(|n| n.to_str()) == Some("beta.png") {
                            0.95
                        } else {
                            0.05
                        }
                    })
                    .collect(),
            ))
        }
    }

    // With a document sitting between two photos, Stage 2 swaps ONLY the photo slots.
    let (_tmp, catalog) = visual_fixture(true, false);
    let q = SearchQuery::new("orchard").with_limit(10);
    let base = catalog.search_closest(&q).unwrap();
    let base_names: Vec<_> = base
        .matches
        .iter()
        .map(|m| m.relative_path.as_str())
        .collect();
    assert_eq!(base_names, vec!["alpha.png", "note.txt", "beta.png"]);
    let ranked = catalog
        .with_reranker(Box::new(PreferBetaPhoto))
        .search_closest(&q)
        .unwrap();
    let ranked_names: Vec<_> = ranked
        .matches
        .iter()
        .map(|m| m.relative_path.as_str())
        .collect();
    assert_eq!(ranked_names, vec!["beta.png", "note.txt", "alpha.png"]);
    assert_eq!(ranked.confident, base.confident);

    // Pure-photo query (zero Stage-1 text slots): Stage 2 still runs and promotes beta.png.
    let (_tmp2, photo_only) = visual_fixture(false, false);
    let base_photos = photo_only.search_closest(&q).unwrap();
    assert_eq!(base_photos.matches[0].relative_path, "alpha.png");
    let ranked_photos = photo_only
        .with_reranker(Box::new(PreferBetaPhoto))
        .search_closest(&q)
        .unwrap();
    assert_eq!(ranked_photos.matches[0].relative_path, "beta.png");
}

#[test]
fn visual_reranking_uses_max_of_text_and_visual_prob_to_protect_screenshots() {
    struct HybridReranker {
        alpha_text: f64,
        alpha_vl: f64,
        beta_vl: f64,
    }
    impl RerankInterpreter for HybridReranker {
        fn rerank(&self, _: &str, docs: &[String]) -> Result<Vec<f64>, InterpreterError> {
            Ok(vec![self.alpha_text; docs.len()])
        }
        fn supports_visual_rerank(&self) -> bool {
            true
        }
        fn rerank_images(
            &self,
            _: &str,
            paths: &[std::path::PathBuf],
        ) -> Result<Option<Vec<f64>>, InterpreterError> {
            Ok(Some(
                paths
                    .iter()
                    .map(|p| {
                        if p.file_name().and_then(|n| n.to_str()) == Some("alpha.png") {
                            self.alpha_vl
                        } else {
                            self.beta_vl
                        }
                    })
                    .collect(),
            ))
        }
    }

    let q = SearchQuery::new("orchard").with_limit(10);

    // Case A: alpha.png is a relevant screenshot (high text_prob, low vl_prob); max() keeps it #1.
    let (_tmp_a, cat_a) = visual_fixture(false, true);
    let kept = cat_a
        .with_reranker(Box::new(HybridReranker {
            alpha_text: 0.92,
            alpha_vl: 0.15,
            beta_vl: 0.70,
        }))
        .search_closest(&q)
        .unwrap();
    assert_eq!(kept.matches[0].relative_path, "alpha.png");

    // Case B: alpha.png is an irrelevant screenshot (low text_prob and vl_prob); beta.png photo wins.
    let (_tmp_b, cat_b) = visual_fixture(false, true);
    let promoted = cat_b
        .with_reranker(Box::new(HybridReranker {
            alpha_text: 0.10,
            alpha_vl: 0.15,
            beta_vl: 0.95,
        }))
        .search_closest(&q)
        .unwrap();
    assert_eq!(promoted.matches[0].relative_path, "beta.png");
}

#[test]
fn visual_rerank_errors_and_invalid_scores_preserve_stage_one_byte_for_byte() {
    struct BrokenVisual(u8);
    impl RerankInterpreter for BrokenVisual {
        fn rerank(&self, _: &str, docs: &[String]) -> Result<Vec<f64>, InterpreterError> {
            Ok(vec![0.5; docs.len()])
        }
        fn supports_visual_rerank(&self) -> bool {
            true
        }
        fn rerank_images(
            &self,
            _: &str,
            paths: &[std::path::PathBuf],
        ) -> Result<Option<Vec<f64>>, InterpreterError> {
            match self.0 {
                0 => Err(InterpreterError::Rerank {
                    message: "visual failed".into(),
                }),
                1 => Ok(None),
                2 => Ok(Some(vec![])),
                _ => Ok(Some(vec![f64::NAN; paths.len()])),
            }
        }
    }

    let q = SearchQuery::new("orchard").with_limit(10);
    for mode in 0..4 {
        let (_tmp, catalog) = visual_fixture(true, false);
        let expected = serde_json::to_vec(&catalog.search_closest(&q).unwrap()).unwrap();
        let actual = catalog
            .with_reranker(Box::new(BrokenVisual(mode)))
            .search_closest(&q)
            .unwrap();
        assert_eq!(serde_json::to_vec(&actual).unwrap(), expected);
    }
}

#[test]
fn visual_stage_skips_when_doc_is_slam_dunk_or_all_top_visuals_are_ocr_screenshots() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CountingVisualReranker {
        doc_prob: f64,
        other_prob: f64,
        visual_calls: Arc<AtomicUsize>,
    }
    impl RerankInterpreter for CountingVisualReranker {
        fn rerank(&self, _: &str, docs: &[String]) -> Result<Vec<f64>, InterpreterError> {
            Ok(docs
                .iter()
                .map(|d| {
                    if d.contains("middle document") {
                        self.doc_prob
                    } else {
                        self.other_prob
                    }
                })
                .collect())
        }
        fn supports_visual_rerank(&self) -> bool {
            true
        }
        fn rerank_images(
            &self,
            _: &str,
            paths: &[std::path::PathBuf],
        ) -> Result<Option<Vec<f64>>, InterpreterError> {
            self.visual_calls.fetch_add(1, Ordering::SeqCst);
            Ok(Some(vec![0.5; paths.len()]))
        }
    }

    let q = SearchQuery::new("orchard").with_limit(10);

    // Case 1: Slam-dunk non-visual doc at slot 0 (0.95 vs 0.10) skips Stage 2 visual.
    let (_tmp1, cat1) = visual_fixture(true, false);
    // Make note.txt win slot 0 in Stage 1 by giving it a higher initial rank or strong score.
    let calls1 = Arc::new(AtomicUsize::new(0));
    let db1 = rusqlite::Connection::open(_tmp1.path().join("catalog.sqlite")).unwrap();
    // Ensure note.txt sits at slot 0 in Stage 1 ahead of both photos.
    db1.execute(
        "UPDATE interpretations SET content = 'orchard photo' WHERE item_id = (SELECT id FROM items WHERE relative_path = 'alpha.png')",
        [],
    )
    .unwrap();
    db1.execute(
        "UPDATE interpretations SET content = 'orchard orchard orchard orchard orchard middle document with enough searchable text' WHERE item_id = (SELECT id FROM items WHERE relative_path = 'note.txt')",
        [],
    )
    .unwrap();
    db1.execute("DELETE FROM interpretations_fts", []).unwrap();
    db1.execute(
        "INSERT INTO interpretations_fts(rowid,content,relative_path) SELECT interpretations.id,content,relative_path FROM interpretations JOIN items ON items.id=interpretations.item_id",
        [],
    )
    .unwrap();
    let res1 = cat1
        .with_reranker(Box::new(CountingVisualReranker {
            doc_prob: 0.95,
            other_prob: 0.10,
            visual_calls: Arc::clone(&calls1),
        }))
        .search_closest(&q)
        .unwrap();
    assert_eq!(res1.matches[0].relative_path, "note.txt");
    assert_eq!(
        calls1.load(Ordering::SeqCst),
        0,
        "slam-dunk slot-0 document should skip Stage 2 visual"
    );

    // Case 2: Ambiguous slot-0 document (0.55 vs 0.50) still allows Stage 2 visual to run.
    let calls2 = Arc::new(AtomicUsize::new(0));
    let (_tmp2, cat2) = visual_fixture(true, false);
    let _res2 = cat2
        .with_reranker(Box::new(CountingVisualReranker {
            doc_prob: 0.55,
            other_prob: 0.50,
            visual_calls: Arc::clone(&calls2),
        }))
        .search_closest(&q)
        .unwrap();
    assert_eq!(
        calls2.load(Ordering::SeqCst),
        1,
        "non-slam-dunk queries must still run Stage 2 visual"
    );
}

#[test]
fn stage2_visual_rerank_skips_slam_dunk_slot0_ocr_screenshot_only() {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    struct CountingVisualScreenshotReranker {
        alpha_prob: f64,
        beta_prob: f64,
        visual_calls: Arc<AtomicUsize>,
    }
    impl RerankInterpreter for CountingVisualScreenshotReranker {
        fn rerank(&self, _: &str, documents: &[String]) -> Result<Vec<f64>, InterpreterError> {
            Ok(documents
                .iter()
                .map(|d| {
                    if d.contains("alpha") {
                        self.alpha_prob
                    } else {
                        self.beta_prob
                    }
                })
                .collect())
        }
        fn supports_visual_rerank(&self) -> bool {
            true
        }
        fn rerank_images(
            &self,
            _: &str,
            image_paths: &[std::path::PathBuf],
        ) -> Result<Option<Vec<f64>>, InterpreterError> {
            self.visual_calls.fetch_add(1, Ordering::SeqCst);
            Ok(Some(vec![0.20; image_paths.len()]))
        }
    }

    let make_ocr_catalog = || {
        let (tmp, cat) = visual_fixture(true, false);
        let db = rusqlite::Connection::open(tmp.path().join("catalog.sqlite")).unwrap();
        let long_alpha = "alpha orchard screenshot text ".repeat(8);
        let long_beta = "beta orchard screenshot text ".repeat(8);
        db.execute(
            "UPDATE interpretations SET kind = 'ocr', content = ?1 WHERE item_id = (SELECT id FROM items WHERE relative_path = 'alpha.png')",
            [&long_alpha],
        )
        .unwrap();
        db.execute(
            "UPDATE interpretations SET kind = 'ocr', content = ?1 WHERE item_id = (SELECT id FROM items WHERE relative_path = 'beta.png')",
            [&long_beta],
        )
        .unwrap();
        db.execute(
            "DELETE FROM interpretations WHERE item_id = (SELECT id FROM items WHERE relative_path = 'note.txt')",
            [],
        )
        .unwrap();
        db.execute("DELETE FROM interpretations_fts", []).unwrap();
        db.execute(
            "INSERT INTO interpretations_fts(rowid,content,relative_path) SELECT interpretations.id,content,relative_path FROM interpretations JOIN items ON items.id=interpretations.item_id",
            [],
        )
        .unwrap();
        (tmp, cat)
    };

    let q = SearchQuery::new("orchard");

    // Case 1: Slot-0 OCR screenshot clears >= 0.45 with >= 0.20 margin -> skips Stage 2 visual.
    let calls1 = Arc::new(AtomicUsize::new(0));
    let (_tmp1, cat1) = make_ocr_catalog();
    let res1 = cat1
        .with_reranker(Box::new(CountingVisualScreenshotReranker {
            alpha_prob: 0.48,
            beta_prob: 0.20,
            visual_calls: Arc::clone(&calls1),
        }))
        .search_closest(&q)
        .unwrap();
    assert_eq!(res1.matches[0].relative_path, "alpha.png");
    assert_eq!(
        calls1.load(Ordering::SeqCst),
        0,
        "slam-dunk slot-0 OCR screenshot (>=0.45 with >=0.20 margin) should skip Stage 2 visual"
    );

    // Case 2: Narrower margin (0.48 vs 0.35, margin 0.13 < 0.20) still runs Stage 2 visual.
    let calls2 = Arc::new(AtomicUsize::new(0));
    let (_tmp2, cat2) = make_ocr_catalog();
    let _res2 = cat2
        .with_reranker(Box::new(CountingVisualScreenshotReranker {
            alpha_prob: 0.48,
            beta_prob: 0.35,
            visual_calls: Arc::clone(&calls2),
        }))
        .search_closest(&q)
        .unwrap();
    assert_eq!(
        calls2.load(Ordering::SeqCst),
        1,
        "visual slot-0 without >=0.20 margin must still run Stage 2 visual"
    );
}

mod invariants {
    use super::*;
    use everyindex::catalog::MediaFilter;
    use everyindex::connector::ItemMediaKind;
    use everyindex::interpreter::{
        CLIPSTRAL_EMBEDDING_DIM, TEXT_EMBEDDING_DIM, TextEmbeddingInterpreter,
        VisualEmbeddingInterpreter, extract_keyframe_jpeg,
    };
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};

    // Retrieval finds the video at cosine 0.19, below the confidence floor. Only
    // the document can provide exact or dense evidence, and only for "orchard".
    struct WeakVideo;
    impl VisualEmbeddingInterpreter for WeakVideo {
        fn name(&self) -> &str {
            "weak"
        }
        fn version(&self) -> &str {
            "1"
        }
        fn embed_image(&self, _: &Path) -> Result<Vec<f32>, InterpreterError> {
            let mut v = vec![0.; CLIPSTRAL_EMBEDDING_DIM];
            v[0] = 1.;
            Ok(v)
        }
        fn embed_video_frames(&self, paths: &[PathBuf]) -> Result<Vec<f32>, InterpreterError> {
            self.embed_image(&paths[0])
        }
        fn embed_text(&self, _: &str) -> Result<Vec<f32>, InterpreterError> {
            let mut v = vec![0.; CLIPSTRAL_EMBEDDING_DIM];
            v[0] = 0.19;
            v[1] = (1.0f32 - v[0] * v[0]).sqrt();
            Ok(v)
        }
    }
    struct Document;
    impl TextEmbeddingInterpreter for Document {
        fn name(&self) -> &str {
            "doc"
        }
        fn version(&self) -> &str {
            "1"
        }
        fn embed_documents(&self, docs: &[String]) -> Result<Vec<Vec<f32>>, InterpreterError> {
            docs.iter().map(|_| self.embed_query("orchard")).collect()
        }
        fn embed_query(&self, text: &str) -> Result<Vec<f32>, InterpreterError> {
            let mut v = vec![0.; TEXT_EMBEDDING_DIM];
            v[usize::from(text != "orchard" && text != "trees")] = 1.;
            Ok(v)
        }
    }

    fn video() -> (TempDir, Catalog) {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("media");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("notes.txt"), "orchard notes about pruning fruit").unwrap();
        assert!(
            std::process::Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=96x64:rate=4:duration=30"
                ])
                .arg(root.join("clip.mov"))
                .status()
                .unwrap()
                .success()
        );
        let mut catalog = Catalog::open(tmp.path().join("catalog.sqlite")).unwrap();
        catalog.register_local_source(&root, Some("media")).unwrap();
        let suite = common::fast_stub_interpreters()
            .with_visual(Box::new(WeakVideo))
            .with_text_embedding(Box::new(Document))
            .with_video_segment_window_ms(15_000);
        let sync = catalog.sync_source("media", &suite).unwrap();
        assert!(sync.errors.is_empty(), "{:?}", sync.errors);
        catalog.set_visual_interpreter(Some(Box::new(WeakVideo)));
        catalog.set_text_interpreter(Some(Box::new(Document)));
        (tmp, catalog)
    }

    #[derive(Default, Clone)]
    struct Frames(Arc<Mutex<Vec<Vec<u8>>>>);
    impl RerankInterpreter for Frames {
        fn rerank(&self, _: &str, docs: &[String]) -> Result<Vec<f64>, InterpreterError> {
            Ok(docs
                .iter()
                .map(|d| if d.contains("preferred") { 0.98 } else { 0.0 })
                .collect())
        }
        fn supports_visual_rerank(&self) -> bool {
            true
        }
        fn rerank_images(
            &self,
            _: &str,
            paths: &[PathBuf],
        ) -> Result<Option<Vec<f64>>, InterpreterError> {
            self.0
                .lock()
                .unwrap()
                .extend(paths.iter().map(|p| std::fs::read(p).unwrap()));
            // Only B clears 0.22. The prior still keeps A at slot zero.
            Ok(Some([0.21, 0.23][..paths.len()].to_vec()))
        }
    }

    #[test]
    fn t1_timestamped_video_materializes_midpoint_frames() {
        let (tmp, catalog) = video();
        let frames = Frames::default();
        let outcome = catalog
            .with_reranker(Box::new(frames.clone()))
            .search_closest(&SearchQuery::new("waterfall"))
            .unwrap();
        assert!(outcome.matches[1].locator.ends_with("clip.mov#15000-30000"));
        let seen = frames.0.lock().unwrap();
        assert_eq!(seen.len(), 2);
        for (bytes, ms) in seen.iter().zip([7500, 22500]) {
            let expected =
                extract_keyframe_jpeg(&tmp.path().join("media/clip.mov"), ms, 384).unwrap();
            assert!(bytes == &expected.bytes, "wrong frame at {ms}");
        }
    }

    #[test]
    fn t2_topical_date_promotes_before_limit() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("docs");
        std::fs::create_dir(&root).unwrap();
        for i in 0..55 {
            std::fs::write(
                root.join(format!("{i:02}.txt")),
                format!("orchard budget entry {i:02}"),
            )
            .unwrap();
        }
        let path = tmp.path().join("catalog.sqlite");
        let mut catalog = Catalog::open(&path).unwrap();
        catalog.register_local_source(&root, Some("docs")).unwrap();
        catalog
            .sync_source("docs", &common::fast_stub_interpreters())
            .unwrap();
        let db = rusqlite::Connection::open(path).unwrap();
        let target = catalog
            .search(&SearchQuery::new("orchard budget").with_limit(55))
            .unwrap()
            .pop()
            .unwrap();
        db.execute("INSERT OR REPLACE INTO media_facts(item_id,captured_at_ns,size_bytes,modified_ns,facts_version,updated_at_ms) VALUES (?1,1717200000000000000,0,0,1,0)",[target.item_id]).unwrap();
        let q = SearchQuery::new("orchard budget from 2024");
        let full = catalog.search(&q.clone().with_limit(50)).unwrap();
        assert_eq!(full.len(), 50);
        assert_eq!(full[0].item_id, target.item_id);
        for k in [1, 5, 10, 20, 50] {
            assert_eq!(catalog.search(&q.clone().with_limit(k)).unwrap(), full[..k]);
        }

        // Even when the promoted Item is a copy, prefer the in-window
        // representative and demote the out-of-window one.
        db.execute("UPDATE items SET content_hash=(SELECT content_hash FROM items WHERE id=?1) WHERE id=?2",
            [target.item_id, full[1].item_id]).unwrap();
        let boosted = catalog.search(&q.with_limit(55)).unwrap();
        assert_eq!(boosted[0].item_id, target.item_id);
        assert_eq!(boosted.last().unwrap().item_id, full[1].item_id);
    }

    #[test]
    fn t3_filtered_exact_and_dense_hits_cannot_certify_video() {
        let (_tmp, mut catalog) = video();
        for (query, semantic) in [("orchard", true), ("trees", true), ("orchard", false)] {
            if !semantic {
                catalog.set_text_interpreter(None);
            }
            let q = SearchQuery::new(query);
            assert!(catalog.search_closest(&q).unwrap().confident);
            let q = q.with_media_filter(MediaFilter {
                kinds: vec![ItemMediaKind::Video],
                ..Default::default()
            });
            let result = catalog.search_closest(&q).unwrap();
            assert_eq!(result.matches.len(), 2);
            assert!(!result.confident);
            assert!(catalog.search(&q).unwrap().is_empty());
        }
    }

    #[test]
    fn t4_runner_up_segment_cannot_rescue_winner() {
        let (_tmp, catalog) = video();
        let frames = Frames::default();
        let result = catalog
            .with_reranker(Box::new(frames.clone()))
            .search_closest(&SearchQuery::new("waterfall"))
            .unwrap();
        assert_eq!(frames.0.lock().unwrap().len(), 2);
        assert_eq!(result.matches[0].segment_index, Some(0));
        assert!(!result.confident);
    }

    #[test]
    fn t5_transcript_duplicate_does_not_consume_a_slot_or_displace_original() {
        let (tmp, catalog) = fixture();
        let db = rusqlite::Connection::open(tmp.path().join("catalog.sqlite")).unwrap();
        db.execute("UPDATE items SET content_hash=(SELECT content_hash FROM items WHERE relative_path='f.txt') WHERE relative_path='transcript.txt'", []).unwrap();
        let q = SearchQuery::new("orchard budget");
        let base = catalog.search(&q).unwrap();
        let ranked = catalog
            .with_reranker(Box::new(FakeReranker))
            .search(&q)
            .unwrap();
        assert_eq!(ranked.last().unwrap().relative_path, "transcript.txt");
        assert_eq!(ranked[..base.len()], base);
    }

    #[test]
    fn t6_stage2_sends_joint_ocr_for_screenshots_and_empty_text_for_photos() {
        let (_tmp, catalog) = visual_fixture(false, true);
        let captured = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        struct CaptureJoint(Arc<Mutex<Vec<(String, String)>>>);
        impl RerankInterpreter for CaptureJoint {
            fn rerank(&self, _: &str, docs: &[String]) -> Result<Vec<f64>, InterpreterError> {
                Ok(vec![0.30; docs.len()])
            }
            fn supports_visual_rerank(&self) -> bool {
                true
            }
            fn rerank_images_with_texts(
                &self,
                _: &str,
                paths: &[std::path::PathBuf],
                texts: &[String],
            ) -> Result<Option<Vec<f64>>, InterpreterError> {
                let mut log = self.0.lock().unwrap();
                for (p, t) in paths.iter().zip(texts) {
                    let name = p.file_name().unwrap().to_string_lossy().into_owned();
                    log.push((name, t.clone()));
                }
                Ok(Some(vec![0.40; paths.len()]))
            }
        }
        let _ = catalog
            .with_reranker(Box::new(CaptureJoint(Arc::clone(&captured))))
            .search(&SearchQuery::new("orchard"))
            .unwrap();
        let entries = captured.lock().unwrap();
        let alpha = entries.iter().find(|(n, _)| n == "alpha.png").unwrap();
        let beta = entries.iter().find(|(n, _)| n == "beta.png").unwrap();
        assert!(
            alpha.1.contains("orchard"),
            "OCR-rich screenshot should carry its OCR passage jointly into Stage 2: {:?}",
            alpha
        );
        assert!(
            beta.1.is_empty(),
            "photo without >=100-char OCR should score image-only in Stage 2: {:?}",
            beta
        );
    }

    #[test]
    fn t7_skip_requires_a_measured_margin_against_the_photo() {
        for measured in [false, true] {
            let (tmp, catalog) = visual_fixture(false, true);
            let db = rusqlite::Connection::open(tmp.path().join("catalog.sqlite")).unwrap();
            // Control lexical order independently of the stored passage length.
            db.execute("UPDATE interpretations_fts SET content='orchard orchard orchard' WHERE relative_path='alpha.png'",[]).unwrap();
            if measured {
                db.execute("UPDATE interpretations SET content=?1 WHERE item_id=(SELECT id FROM items WHERE relative_path='beta.png')",["other words ".repeat(12)]).unwrap();
            }
            let frames = Frames::default();
            let ranked = catalog
                .with_reranker(Box::new(frames.clone()))
                .search(&SearchQuery::new("orchard"))
                .unwrap();
            assert_eq!(ranked[0].relative_path, "alpha.png");
            // When unmeasured, Stage 2 runs for both the screenshot (joint image+OCR) and photo;
            // when measured with a clear Stage-1 margin, Stage 2 is skipped completely.
            assert_eq!(frames.0.lock().unwrap().len(), if measured { 0 } else { 2 });
        }
    }
}

#[test]
fn source_kind_excludes_out_of_scope_transcripts_before_reranking() {
    use everyindex::connector::SourceKind;
    let (tmp, catalog) = fixture();
    let cloud = catalog
        .register_icloud_source(tmp.path(), Some("cloud"))
        .unwrap();
    let db = rusqlite::Connection::open(tmp.path().join("catalog.sqlite")).unwrap();
    db.execute(
        "UPDATE items SET source_id=? WHERE relative_path='transcript.txt'",
        [cloud.id],
    )
    .unwrap();
    let catalog = catalog.with_reranker(Box::new(FakeReranker));
    let query = SearchQuery::new("orchard budget");
    let unfiltered = catalog.search_closest(&query).unwrap();
    assert_eq!(unfiltered.matches[1].relative_path, "transcript.txt");
    let both = query.clone().with_source_kinds([
        SourceKind::IcloudDrive,
        SourceKind::LocalFolder,
        SourceKind::IcloudDrive,
    ]);
    assert_eq!(
        both.source_kinds,
        [SourceKind::IcloudDrive, SourceKind::LocalFolder]
    );
    assert_eq!(catalog.search_closest(&both).unwrap(), unfiltered);
    let local = catalog
        .search_closest(&query.with_source_kinds([SourceKind::LocalFolder]))
        .unwrap();
    assert!(local.confident);
    assert!(local.matches.iter().all(|m| m.source_name == "docs"));
}
