//! Video captions (`--captions`, ADR 0016) through Module Interfaces with a stub captioner:
//! keyframes and Photos stills of video Items are described in words, the words are stored as
//! their own `caption` Interpretation, and lexical search, dense text embeddings and the
//! reranker passage all read them. Best-effort and incremental: a failing captioner skips the
//! Item, an idle Sync does not caption again, `--no-scan` backfills from stored Segments, and
//! `clear_captions` removes every trace.

mod common;

use common::{NoopOcr, NoopPdf, create_fixture_photos_library};
use everyindex::catalog::{Catalog, SearchQuery};
use everyindex::interpreter::{
    CaptionInterpreter, InterpreterError, InterpreterSuite, TEXT_EMBEDDING_DIM,
    TextEmbeddingInterpreter, normalize_text_embedding,
};
use rusqlite::Connection;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use tempfile::TempDir;

/// 3 scenes of 2 s each: red, blue, green.
fn generate_three_scene_mp4(dest: &Path) {
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=160x120:r=8:d=2",
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=160x120:r=8:d=2",
            "-f",
            "lavfi",
            "-i",
            "color=c=green:s=160x120:r=8:d=2",
            "-filter_complex",
            "[0:v][1:v][2:v]concat=n=3:v=1:a=0[v]",
            "-map",
            "[v]",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(dest)
        .status()
        .expect("ffmpeg must be installed to generate video fixtures");
    assert!(status.success(), "ffmpeg failed to generate mp4");
}

/// Average colour of an image as `(r, g, b)`, so the stub genuinely looks at the pixels it is given.
fn average_rgb(path: &Path) -> [u8; 3] {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-i"])
        .arg(path)
        .args([
            "-vf",
            "scale=1:1",
            "-frames:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "pipe:1",
        ])
        .output()
        .expect("ffmpeg must be installed");
    assert!(out.status.success() && out.stdout.len() >= 3);
    [out.stdout[0], out.stdout[1], out.stdout[2]]
}

/// Describes an image by its dominant colour: red -> a balloon, blue -> a sailboat, green -> a meadow.
struct ColorCaptioner {
    version: String,
    calls: Arc<AtomicUsize>,
    fail: Arc<AtomicBool>,
}

impl ColorCaptioner {
    fn new(version: &str) -> (Self, Arc<AtomicUsize>, Arc<AtomicBool>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let fail = Arc::new(AtomicBool::new(false));
        (
            Self {
                version: version.to_string(),
                calls: Arc::clone(&calls),
                fail: Arc::clone(&fail),
            },
            calls,
            fail,
        )
    }
}

impl CaptionInterpreter for ColorCaptioner {
    fn name(&self) -> &str {
        "stub_caption"
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn caption_image(&self, path: &Path) -> Result<String, InterpreterError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.fail.load(Ordering::SeqCst) {
            return Err(InterpreterError::Caption {
                message: "stub captioner offline".to_string(),
            });
        }
        let [r, g, b] = average_rgb(path);
        let text = if r > g && r > b {
            "A bright red balloon floating above a quiet harbour"
        } else if b > r && b > g {
            "A small blue sailboat crossing open water"
        } else {
            "A green meadow with tall grass and wildflowers"
        };
        Ok(text.to_string())
    }
}

/// Words in one group embed onto one axis, so a paraphrase shares a direction with the caption.
const CONCEPTS: &[&[&str]] = &[&["balloon", "airship", "floating"], &["sailboat", "yacht"]];

struct ConceptEmbedder;

fn embed_words(text: &str) -> Vec<f32> {
    let mut v = vec![0.0f32; TEXT_EMBEDDING_DIM];
    for word in text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
    {
        match CONCEPTS.iter().position(|group| group.contains(&word)) {
            // A concept word counts five times, so a caption that names the concept clears the
            // Caption cosine floor (0.70).
            Some(axis) => v[axis] += 5.0,
            None => {
                let h = word
                    .bytes()
                    .fold(7usize, |acc, b| acc.wrapping_mul(31) + usize::from(b));
                v[CONCEPTS.len() + h % (TEXT_EMBEDDING_DIM - CONCEPTS.len())] += 1.0;
            }
        }
    }
    if v.iter().all(|x| *x == 0.0) {
        v[TEXT_EMBEDDING_DIM - 1] = 1.0;
    }
    normalize_text_embedding(v, TEXT_EMBEDDING_DIM).unwrap()
}

impl TextEmbeddingInterpreter for ConceptEmbedder {
    fn name(&self) -> &str {
        "fake_text_embed"
    }

    fn version(&self) -> &str {
        "1"
    }

    fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, InterpreterError> {
        Ok(texts.iter().map(|t| embed_words(t)).collect())
    }

    fn embed_query(&self, query: &str) -> Result<Vec<f32>, InterpreterError> {
        Ok(embed_words(query))
    }
}

fn base_suite() -> InterpreterSuite {
    InterpreterSuite::new(Box::new(NoopOcr), Box::new(NoopPdf)).with_video_segment_window_ms(2000)
}

fn raw_count(catalog_path: &Path, sql: &str) -> i64 {
    let conn = Connection::open(catalog_path).unwrap();
    conn.query_row(sql, [], |row| row.get(0)).unwrap()
}

fn caption_rows(catalog_path: &Path) -> i64 {
    raw_count(
        catalog_path,
        "SELECT COUNT(*) FROM interpretations WHERE kind = 'caption'",
    )
}

struct Fixture {
    _tmp: TempDir,
    root: std::path::PathBuf,
    catalog_path: std::path::PathBuf,
}

/// One 3-scene video plus a text note (which must never be captioned).
fn video_fixture() -> Fixture {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("Clips");
    std::fs::create_dir_all(&root).unwrap();
    generate_three_scene_mp4(&root.join("clip.mp4"));
    std::fs::write(root.join("note.txt"), "grocery list: eggs and flour").unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    Fixture {
        _tmp: tmp,
        root,
        catalog_path,
    }
}

#[test]
fn sync_without_a_captioner_adds_no_captions() {
    let fx = video_fixture();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("clips"))
        .unwrap();
    catalog.sync_source("clips", &base_suite()).unwrap();
    assert_eq!(caption_rows(&fx.catalog_path), 0);
    assert!(
        catalog
            .search(&SearchQuery::new("balloon").with_limit(5))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn sync_captions_video_keyframes_once_and_search_finds_them_by_meaning_not_by_word_rank() {
    let fx = video_fixture();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("clips"))
        .unwrap();
    let (captioner, calls, _) = ColorCaptioner::new("v1");
    let suite = base_suite()
        .with_caption(Box::new(captioner))
        .with_text_embedding(Box::new(ConceptEmbedder));
    catalog.set_text_interpreter(Some(Box::new(ConceptEmbedder)));

    let report = catalog.sync_source("clips", &suite).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    // Three 2 s Segments -> three keyframe captions, stored as ONE item-level `caption` row.
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(caption_rows(&fx.catalog_path), 1);
    assert_eq!(
        raw_count(
            &fx.catalog_path,
            "SELECT COUNT(*) FROM interpretations i JOIN items t ON t.id = i.item_id
             WHERE i.kind = 'caption' AND t.media_kind <> 'video'"
        ),
        0,
        "only video Items are captioned"
    );
    // The words are not in the lexical search table (they would shift BM25 scores)...
    assert_eq!(
        raw_count(
            &fx.catalog_path,
            "SELECT COUNT(*) FROM interpretations_fts WHERE interpretations_fts MATCH 'balloon'"
        ),
        0
    );
    // ...and the caption has its own dense chunk, apart from the Item's other text.
    assert!(
        raw_count(
            &fx.catalog_path,
            "SELECT COUNT(*) FROM text_chunks WHERE chunk_index >= 1000000"
        ) >= 1
    );

    // A query whose meaning matches the caption finds the video, on the dense path only.
    let found = catalog
        .search(&SearchQuery::new("balloon").with_limit(5))
        .unwrap();
    assert_eq!(found.len(), 1);
    assert!(found[0].locator.ends_with("clip.mp4"));
    // A weaker match (one of three scenes) stays under the Caption cosine floor: no result.
    assert!(
        catalog
            .search(&SearchQuery::new("sailboat").with_limit(5))
            .unwrap()
            .is_empty()
    );

    // An idle Sync does not call the captioner again.
    let idle = catalog.sync_source("clips", &suite).unwrap();
    assert_eq!(idle.indexed + idle.updated, 0);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn lexical_search_never_ranks_caption_words() {
    let fx = video_fixture();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("clips"))
        .unwrap();
    let (captioner, _, _) = ColorCaptioner::new("v1");
    catalog
        .sync_source("clips", &base_suite().with_caption(Box::new(captioner)))
        .unwrap();
    assert_eq!(caption_rows(&fx.catalog_path), 1);
    // No embedder: only the lexical path runs, and it skips machine-written captions.
    assert!(
        catalog
            .search(&SearchQuery::new("balloon").with_limit(5))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_failing_captioner_skips_the_item_without_failing_sync_and_retries_next_time() {
    let fx = video_fixture();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("clips"))
        .unwrap();
    let (captioner, calls, fail) = ColorCaptioner::new("v1");
    let suite = base_suite().with_caption(Box::new(captioner));

    fail.store(true, Ordering::SeqCst);
    let report = catalog
        .sync_source("clips", &suite)
        .expect("a captioning failure must not fail Sync");
    assert_eq!(report.indexed, 2, "both Items are still indexed");
    assert!(!report.errors.is_empty());
    assert_eq!(caption_rows(&fx.catalog_path), 0);
    assert_eq!(
        raw_count(
            &fx.catalog_path,
            "SELECT COUNT(*) FROM interpreter_runs WHERE stage = 'caption'"
        ),
        0,
        "a failed Item has no completion marker"
    );
    // The note is still searchable lexically.
    assert_eq!(
        catalog
            .search(&SearchQuery::new("flour").with_limit(3))
            .unwrap()
            .len(),
        1
    );

    fail.store(false, Ordering::SeqCst);
    let before = calls.load(Ordering::SeqCst);
    let retry = catalog.sync_source("clips", &suite).unwrap();
    assert!(retry.errors.is_empty());
    assert!(calls.load(Ordering::SeqCst) > before);
    assert_eq!(caption_rows(&fx.catalog_path), 1);
}

#[test]
fn no_scan_backfill_captions_stored_items_and_semantic_embeddings_pick_up_the_words() {
    let fx = video_fixture();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("clips"))
        .unwrap();
    // Index first with semantic on and no captions: a picture-only video has no text to embed.
    let semantic_only = base_suite().with_text_embedding(Box::new(ConceptEmbedder));
    catalog.sync_source("clips", &semantic_only).unwrap();
    assert_eq!(caption_rows(&fx.catalog_path), 0);
    let paraphrase = SearchQuery::new("airship").with_limit(5);
    assert!(
        catalog.search(&paraphrase).unwrap().is_empty(),
        "no words yet"
    );

    // Backfill captions from the stored Segments (no rescan), then embed the new text.
    let (captioner, calls, _) = ColorCaptioner::new("v1");
    let suite = base_suite()
        .with_caption(Box::new(captioner))
        .with_text_embedding(Box::new(ConceptEmbedder));
    let max_item_before = raw_count(&fx.catalog_path, "SELECT MAX(id) FROM items");
    let reports = catalog.backfill_captions(None, &suite).unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].captioned_items, 1);
    assert_eq!(reports[0].keyframes, 3);
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(
        raw_count(&fx.catalog_path, "SELECT MAX(id) FROM items"),
        max_item_before
    );
    catalog.backfill_text_embeddings(None, &suite).unwrap();
    catalog.set_text_interpreter(Some(Box::new(ConceptEmbedder)));

    // "airship" shares no word with the caption, but its concept group does.
    let found = catalog.search(&paraphrase).unwrap();
    assert_eq!(found.len(), 1);
    assert!(found[0].locator.ends_with("clip.mp4"));
}

#[test]
fn new_caption_model_version_replaces_captions_and_re_embeds() {
    let fx = video_fixture();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("clips"))
        .unwrap();
    let (v1, _, _) = ColorCaptioner::new("v1");
    catalog
        .sync_source("clips", &base_suite().with_caption(Box::new(v1)))
        .unwrap();
    let (v2, calls_v2, _) = ColorCaptioner::new("v2");
    let suite_v2 = base_suite().with_caption(Box::new(v2));
    catalog.sync_source("clips", &suite_v2).unwrap();
    assert_eq!(calls_v2.load(Ordering::SeqCst), 3);
    assert_eq!(caption_rows(&fx.catalog_path), 1, "no duplicate captions");
    assert_eq!(
        raw_count(
            &fx.catalog_path,
            "SELECT COUNT(*) FROM interpretations_fts WHERE interpretations_fts MATCH 'balloon'"
        ),
        0,
        "captions never enter the lexical search table"
    );
}

#[test]
fn clear_captions_removes_text_fts_markers_and_dense_chunks() {
    let fx = video_fixture();
    let mut catalog = Catalog::open(&fx.catalog_path).unwrap();
    catalog
        .register_local_source(&fx.root, Some("clips"))
        .unwrap();
    let (captioner, _, _) = ColorCaptioner::new("v1");
    let suite = base_suite()
        .with_caption(Box::new(captioner))
        .with_text_embedding(Box::new(ConceptEmbedder));
    catalog.set_text_interpreter(Some(Box::new(ConceptEmbedder)));
    catalog.sync_source("clips", &suite).unwrap();
    assert_eq!(caption_rows(&fx.catalog_path), 1);
    assert_eq!(
        catalog
            .search(&SearchQuery::new("balloon").with_limit(5))
            .unwrap()
            .len(),
        1
    );
    let chunks_with_captions = catalog.text_chunk_count().unwrap();
    assert!(chunks_with_captions > 0);

    let removed = catalog.clear_captions().unwrap();
    assert_eq!(removed, 1);
    assert_eq!(caption_rows(&fx.catalog_path), 0);
    assert_eq!(
        raw_count(
            &fx.catalog_path,
            "SELECT COUNT(*) FROM interpreter_runs WHERE stage = 'caption'"
        ),
        0
    );
    assert!(
        catalog
            .search(&SearchQuery::new("balloon").with_limit(5))
            .unwrap()
            .is_empty()
    );
    // The video's dense chunks were dropped with its caption text, and the next semantic
    // pass embeds the (now text-free) Item again instead of keeping stale vectors.
    assert!(catalog.text_chunk_count().unwrap() < chunks_with_captions);
    assert_eq!(
        raw_count(
            &fx.catalog_path,
            "SELECT COUNT(*) FROM interpreter_runs WHERE stage = 'text_embedding'
             AND item_id IN (SELECT id FROM items WHERE media_kind = 'video')"
        ),
        0
    );
}

#[test]
fn photos_video_with_only_a_local_still_is_captioned_from_the_still() {
    let tmp = TempDir::new().unwrap();
    let library = tmp.path().join("Test.photoslibrary");
    create_fixture_photos_library(&library);
    // The fixture's video asset (kyoto_sunset_clip.mov) has no local original; give it a poster.
    let masters = library
        .join("resources")
        .join("derivatives")
        .join("masters")
        .join("C");
    std::fs::create_dir_all(&masters).unwrap();
    let poster = masters.join("C3D4E5F6-A7B8-4901-CDEF-223344556677_1_105_c.png");
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=64x64:d=1",
            "-frames:v",
            "1",
        ])
        .arg(&poster)
        .status()
        .unwrap();
    assert!(status.success());

    let catalog_path = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_apple_photos_source(&library, Some("photos"))
        .unwrap();
    let (captioner, calls, _) = ColorCaptioner::new("v1");
    let suite = base_suite()
        .with_caption(Box::new(captioner))
        .with_text_embedding(Box::new(ConceptEmbedder));
    catalog.set_text_interpreter(Some(Box::new(ConceptEmbedder)));
    let report = catalog.sync_source("photos", &suite).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    // Exactly one video has a local still; the other Photos Items are images or cloud-only.
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        raw_count(
            &catalog_path,
            "SELECT COUNT(*) FROM interpretations i JOIN items t ON t.id = i.item_id
             WHERE i.kind = 'caption' AND t.media_kind = 'video'"
        ),
        1
    );
    let found = catalog
        .search(&SearchQuery::new("sailboat").with_limit(5))
        .unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].media_kind,
        everyindex::connector::ItemMediaKind::Video
    );
}
