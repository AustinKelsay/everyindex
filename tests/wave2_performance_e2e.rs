//! Focused end-to-end tests proving Wave 2 performance and scalability invariants.

use everyindex::catalog::{Catalog, DecisionFilter, SearchQuery};
use everyindex::connector::SourceKind;
use everyindex::interpreter::{
    CLIPSTRAL_EMBEDDING_DIM, DecisionInput, DecisionInterpreter, DecisionQuestion, DecisionResult,
    InterpreterError, InterpreterSuite, OcrInterpreter, PdfInterpreter, SpeechInterpreter,
    TranscriptSpan, VisualEmbeddingInterpreter, probe_media,
};
use rusqlite::Connection;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::TempDir;

fn create_test_mp4(path: &Path) {
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=green:s=160x120:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
        ])
        .arg(path)
        .status()
        .expect("ffmpeg must be available");
    assert!(status.success());
}

struct VersionedOcr {
    ver: &'static str,
    text: &'static str,
}
impl OcrInterpreter for VersionedOcr {
    fn name(&self) -> &str {
        "stub_ocr"
    }
    fn version(&self) -> &str {
        self.ver
    }
    fn extract_text(&self, _path: &Path) -> Result<String, InterpreterError> {
        Ok(self.text.to_string())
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

struct FixedVisual {
    vec: Vec<f32>,
}
impl FixedVisual {
    fn from_pair(x: f32, y: f32) -> Self {
        let mut v = vec![0.0f32; CLIPSTRAL_EMBEDDING_DIM];
        v[0] = x;
        v[1] = y;
        Self { vec: v }
    }
}
impl VisualEmbeddingInterpreter for FixedVisual {
    fn name(&self) -> &str {
        "fixed_visual"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn embed_text(&self, _text: &str) -> Result<Vec<f32>, InterpreterError> {
        Ok(self.vec.clone())
    }
    fn embed_image(&self, _path: &Path) -> Result<Vec<f32>, InterpreterError> {
        Ok(self.vec.clone())
    }
    fn embed_video_frames(&self, _frames: &[PathBuf]) -> Result<Vec<f32>, InterpreterError> {
        Ok(self.vec.clone())
    }
}

struct PathBasedVisual;
impl VisualEmbeddingInterpreter for PathBasedVisual {
    fn name(&self) -> &str {
        "path_visual"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn embed_text(&self, _text: &str) -> Result<Vec<f32>, InterpreterError> {
        let mut v = vec![0.0f32; CLIPSTRAL_EMBEDDING_DIM];
        v[0] = 1.0;
        Ok(v)
    }
    fn embed_image(&self, path: &Path) -> Result<Vec<f32>, InterpreterError> {
        let mut v = vec![0.0f32; CLIPSTRAL_EMBEDDING_DIM];
        if path.to_string_lossy().contains("/big/") {
            v[0] = 0.99;
            v[1] = 0.14;
        } else {
            // Lower cosine similarity (~0.707) than `big`, so top-64 global kNN is 100% `big`.
            v[0] = 0.707;
            v[1] = 0.707;
        }
        Ok(v)
    }
    fn embed_video_frames(&self, _frames: &[PathBuf]) -> Result<Vec<f32>, InterpreterError> {
        let mut v = vec![0.0f32; CLIPSTRAL_EMBEDDING_DIM];
        v[0] = 1.0;
        Ok(v)
    }
}

struct StubSpeech;
impl SpeechInterpreter for StubSpeech {
    fn name(&self) -> &str {
        "stub_speech"
    }
    fn version(&self) -> &str {
        "1"
    }
    fn transcribe_audio(
        &self,
        _audio_path: &Path,
    ) -> Result<Vec<TranscriptSpan>, InterpreterError> {
        Ok(vec![TranscriptSpan {
            start_ms: 0,
            end_ms: 1500,
            text: "single download speech transcript".to_string(),
        }])
    }
}

struct FixedOutcomeDecision {
    outcome: &'static str,
    confidence: f64,
}
impl DecisionInterpreter for FixedOutcomeDecision {
    fn model_id(&self) -> &str {
        "stub-clef"
    }
    fn evaluate(
        &self,
        _input: &DecisionInput,
        questions: &[DecisionQuestion],
    ) -> Result<Vec<DecisionResult>, InterpreterError> {
        let other = if self.outcome == "yes" { "no" } else { "yes" };
        let other_prob = (1.0 - self.confidence).max(0.0);
        Ok(questions
            .iter()
            .map(|q| DecisionResult {
                model_id: "stub-clef".to_string(),
                question_key: q.key.clone(),
                schema_version: q.schema_version.clone(),
                decision_type: "noul".to_string(),
                outcome: self.outcome.to_string(),
                score: None,
                confidence: self.confidence,
                probabilities: BTreeMap::from([
                    (self.outcome.to_string(), self.confidence),
                    (other.to_string(), other_prob),
                ]),
            })
            .collect())
    }
}

#[cfg(unix)]
#[test]
fn rclone_honors_hash_hint_on_mtime_bump_and_backfills_all_stages_in_single_download() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    let remote_dir = tmp.path().join("remote_files");
    std::fs::create_dir_all(&remote_dir).unwrap();

    // Generate a 2-second test video WITH audio so OCR + visual + speech all apply.
    let video_path = remote_dir.join("demo.mp4");
    let status = std::process::Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=green:s=160x120:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-shortest",
        ])
        .arg(&video_path)
        .status()
        .expect("ffmpeg must be available");
    assert!(status.success());

    let probe = probe_media(&video_path).unwrap();
    assert!(probe.has_video && probe.has_audio && probe.duration_ms >= 1500);

    let modtime_file = tmp.path().join("modtime.txt");
    std::fs::write(&modtime_file, "2026-04-12T10:00:00Z").unwrap();
    let copyto_log = tmp.path().join("copyto_count.log");
    let fake_rclone = tmp.path().join("fake_rclone.py");
    std::fs::write(
        &fake_rclone,
        format!(
            concat!(
                "#!/usr/bin/env python3\n",
                "import hashlib, json, os, shutil, sys\n",
                "remote_dir = {remote:?}\n",
                "modtime_file = {modtime:?}\n",
                "copyto_log = {log:?}\n",
                "sub = sys.argv[1]\n",
                "if sub == 'lsjson':\n",
                "    fp = os.path.join(remote_dir, 'demo.mp4')\n",
                "    h = hashlib.sha256(open(fp, 'rb').read()).hexdigest()\n",
                "    mt = open(modtime_file).read().strip()\n",
                "    print(json.dumps([{{'Path':'demo.mp4','Name':'demo.mp4','Size':os.path.getsize(fp),'MimeType':'video/mp4','ModTime':mt,'IsDir':False,'Hashes':{{'sha256':h}}}}]))\n",
                "elif sub == 'copyto':\n",
                "    dst = sys.argv[-1]\n",
                "    with open(copyto_log, 'a') as f: f.write('1\\n')\n",
                "    shutil.copy2(os.path.join(remote_dir, 'demo.mp4'), dst)\n",
                "else:\n",
                "    sys.exit(2)\n"
            ),
            remote = remote_dir.to_string_lossy(),
            modtime = modtime_file.to_string_lossy(),
            log = copyto_log.to_string_lossy(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&fake_rclone, std::fs::Permissions::from_mode(0o755)).unwrap();

    let count_downloads = || -> usize {
        std::fs::read_to_string(&copyto_log)
            .map(|s| s.lines().count())
            .unwrap_or(0)
    };

    let mut catalog = Catalog::open(tmp.path().join("catalog.sqlite"))
        .unwrap()
        .with_rclone_bin(&fake_rclone);
    catalog
        .register_source(SourceKind::Rclone, "gdrive:clips", Some("cloud"))
        .unwrap();

    // 1. Initial sync (OCR v1 only) -> exactly 1 download.
    let suite_v1 = InterpreterSuite::new(
        Box::new(VersionedOcr {
            ver: "1",
            text: "ocr v1 text",
        }),
        Box::new(EmptyPdf),
    );
    let r1 = catalog.sync_source("cloud", &suite_v1).unwrap();
    assert_eq!(r1.indexed, 1);
    assert_eq!(count_downloads(), 1);

    // 2. Remote ModTime changes with identical sha256 hash hint -> ZERO downloads!
    std::fs::write(&modtime_file, "2026-04-12T12:34:56Z").unwrap();
    let r2 = catalog.sync_source("cloud", &suite_v1).unwrap();
    assert_eq!(r2.skipped, 1);
    assert_eq!(r2.updated, 0);
    assert_eq!(
        count_downloads(),
        1,
        "matching rclone content_hash_hint must skip re-downloading on mtime-only bumps"
    );

    // 3. Upgrade OCR (v2) + enable Visual + enable Speech simultaneously -> AT MOST ONE download!
    let suite_v2 = InterpreterSuite::new(
        Box::new(VersionedOcr {
            ver: "2",
            text: "ocr v2 refreshed marker",
        }),
        Box::new(EmptyPdf),
    )
    .with_visual(Box::new(FixedVisual::from_pair(1.0, 0.0)))
    .with_speech(Box::new(StubSpeech));
    let r3 = catalog.sync_source("cloud", &suite_v2).unwrap();
    assert_eq!(r3.updated, 1);
    assert!(r3.errors.is_empty(), "unexpected errors: {:?}", r3.errors);
    assert_eq!(
        count_downloads(),
        2,
        "all 3 backfill stages (OCR v2 + visual + speech) must share ONE single materialization"
    );

    // Verify all 3 backfilled interpretations/embeddings landed cleanly.
    assert_eq!(
        catalog
            .search(&SearchQuery::new("ocr v2 refreshed marker"))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        catalog
            .search(&SearchQuery::new("single download speech transcript"))
            .unwrap()
            .len(),
        1
    );

    // 4. Subsequent idle sync performs ZERO downloads and reports updated=0.
    let r4 = catalog.sync_source("cloud", &suite_v2).unwrap();
    assert_eq!(r4.updated, 0);
    assert_eq!(r4.skipped, 1);
    assert_eq!(count_downloads(), 2);
}

#[test]
fn schema_pragmas_index_legacy_marker_backfill_small_source_knn_and_sql_decision_search() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("catalog.sqlite");
    let big_dir = tmp.path().join("big");
    let small_dir = tmp.path().join("small");
    std::fs::create_dir_all(&big_dir).unwrap();
    std::fs::create_dir_all(&small_dir).unwrap();

    // Populate 75 images in `big` (exceeding initial k=64) and 2 images in `small`.
    for i in 0..75 {
        std::fs::write(big_dir.join(format!("b_{i:03}.png")), format!("big-{i}")).unwrap();
    }
    std::fs::write(small_dir.join("s_1.png"), b"small-1").unwrap();
    std::fs::write(small_dir.join("s_2.png"), b"small-2").unwrap();

    let mut catalog = Catalog::open(&db_path).unwrap();
    catalog
        .register_local_source(&big_dir, Some("big"))
        .unwrap();
    catalog
        .register_local_source(&small_dir, Some("small"))
        .unwrap();

    let suite = InterpreterSuite::new(
        Box::new(VersionedOcr { ver: "1", text: "" }),
        Box::new(EmptyPdf),
    )
    .with_visual(Box::new(PathBasedVisual));
    catalog.sync_source("big", &suite).unwrap();
    catalog.sync_source("small", &suite).unwrap();
    catalog.set_visual_interpreter(Some(Box::new(PathBasedVisual)));

    // 1. Iterative kNN widening finds both items in `small` even when top-64 global kNN is 100% `big`.
    let small_matches = catalog
        .search(
            &SearchQuery::new("visual lookup")
                .with_source("small")
                .with_limit(5),
        )
        .unwrap();
    assert_eq!(
        small_matches.len(),
        2,
        "small-source visual search must widen k past 64 to recall both small items: {small_matches:?}"
    );
    assert!(small_matches.iter().all(|m| m.source_name == "small"));

    // 2. SQL window-CTE Decision search respects latest Decision only (newest overrides older).
    let s1_loc = std::fs::canonicalize(small_dir.join("s_1.png"))
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let s2_loc = std::fs::canonicalize(small_dir.join("s_2.png"))
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let q = DecisionQuestion::noul("is_clutter", "Is this clutter?");
    // Give s_1 a 'yes' Decision (older), then overwrite with a newer 'no' Decision (different schema_version=2).
    let q_v1 = q.clone().with_schema_version("1");
    let q_v2 = q.clone().with_schema_version("2");
    catalog
        .evaluate_item_decisions(
            &s1_loc,
            None,
            std::slice::from_ref(&q_v1),
            &FixedOutcomeDecision {
                outcome: "yes",
                confidence: 0.95,
            },
        )
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    catalog
        .evaluate_item_decisions(
            &s1_loc,
            None,
            &[q_v2],
            &FixedOutcomeDecision {
                outcome: "no",
                confidence: 0.92,
            },
        )
        .unwrap();
    catalog
        .evaluate_item_decisions(
            &s2_loc,
            None,
            &[q_v1],
            &FixedOutcomeDecision {
                outcome: "yes",
                confidence: 0.90,
            },
        )
        .unwrap();

    let clutter_matches = catalog
        .search(
            &SearchQuery::by_decision(
                DecisionFilter::new("is_clutter")
                    .with_outcome("yes")
                    .with_min_confidence(0.85),
            )
            .with_source("small"),
        )
        .unwrap();
    assert_eq!(
        clutter_matches.len(),
        1,
        "only s_2 whose latest Decision is 'yes' should match: {clutter_matches:?}"
    );
    assert_eq!(clutter_matches[0].relative_path, "s_2.png");
    drop(catalog);

    // 3. Verify user_version == CURRENT_SCHEMA_VERSION, composite index exists, and deleting `interpreter_runs`
    //    gets cleanly backfilled on the next idle sync.
    let raw = Connection::open(&db_path).unwrap();
    let uv: i64 = raw
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    assert_eq!(uv, everyindex::catalog::CURRENT_SCHEMA_VERSION);
    let has_idx: bool = raw
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='index' AND name='idx_interpretations_item_kind_seg')",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(has_idx);
    raw.execute("DELETE FROM interpreter_runs", []).unwrap();
    drop(raw);

    let mut reopened = Catalog::open(&db_path).unwrap();
    let idle = reopened.sync_source("small", &suite).unwrap();
    assert_eq!(idle.skipped, 2);
    drop(reopened);

    let raw2 = Connection::open(&db_path).unwrap();
    let restored_runs: i64 = raw2
        .query_row(
            "SELECT COUNT(*) FROM interpreter_runs WHERE stage = 'visual'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        restored_runs >= 2,
        "idle sync must backfill missing legacy interpreter_runs markers, got {restored_runs}"
    );
}

struct FailingVisual {
    embed_text_calls: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl VisualEmbeddingInterpreter for FailingVisual {
    fn name(&self) -> &str {
        "failing_visual"
    }

    fn version(&self) -> &str {
        "1"
    }

    fn embed_image(&self, _path: &Path) -> Result<Vec<f32>, InterpreterError> {
        Err(InterpreterError::VisualEmbedding {
            message: "simulated visual failure".to_string(),
        })
    }

    fn embed_video_frames(&self, _frame_paths: &[PathBuf]) -> Result<Vec<f32>, InterpreterError> {
        Err(InterpreterError::VisualEmbedding {
            message: "simulated video visual failure".to_string(),
        })
    }

    fn embed_text(&self, _text: &str) -> Result<Vec<f32>, InterpreterError> {
        self.embed_text_calls
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(vec![1.0; CLIPSTRAL_EMBEDDING_DIM])
    }
}

#[test]
fn changed_mtime_without_hash_hint_materializes_once_and_video_backfill_isolates_stage_errors() {
    let tmp = TempDir::new().unwrap();
    let remote_root = tmp.path().join("remote");
    std::fs::create_dir_all(&remote_root).unwrap();
    let clip_path = remote_root.join("clip.mp4");
    create_test_mp4(&clip_path);

    let log_path = tmp.path().join("rclone_calls.log");
    let fake_rclone = tmp.path().join("fake-rclone");
    let script = format!(
        r#"#!/usr/bin/env python3
import json, os, shutil, sys, time
from pathlib import Path

ROOT = Path({root:?})
LOG = Path({log:?})
args = sys.argv[1:]
cmd = args[0] if args else ""

if cmd == "lsjson":
    entries = []
    for p in sorted(ROOT.rglob("*")):
        if not p.is_file():
            continue
        st = p.stat()
        mtime = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(st.st_mtime))
        # Deliberately omit Hashes (like Google Drive without SHA-256).
        entries.append({{
            "Path": p.relative_to(ROOT).as_posix(),
            "Name": p.name,
            "Size": st.st_size,
            "MimeType": "video/mp4",
            "ModTime": mtime,
            "IsDir": False,
        }})
    print(json.dumps(entries))
    sys.exit(0)

if cmd == "copyto":
    src = args[1]
    dst = Path(args[2])
    rel = src.split(":", 1)[1].lstrip("/")
    with open(LOG, "a") as f:
        f.write(f"copyto {{rel}}\n")
    dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(ROOT / rel, dst)
    sys.exit(0)

sys.exit(2)
"#,
        root = remote_root.to_string_lossy(),
        log = log_path.to_string_lossy(),
    );
    std::fs::write(&fake_rclone, script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake_rclone, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let count_downloads = || -> usize {
        std::fs::read_to_string(&log_path)
            .unwrap_or_default()
            .lines()
            .filter(|l| l.starts_with("copyto "))
            .count()
    };

    let db_path = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&db_path)
        .unwrap()
        .with_rclone_bin(fake_rclone.to_string_lossy().into_owned());
    catalog
        .register_rclone_source("gdrive:", Some("gdrive"))
        .unwrap();

    // 1. Initial sync (OCR v1 only) -> 1 download.
    let suite_v1 = InterpreterSuite::new(
        Box::new(VersionedOcr {
            ver: "1",
            text: "v1 ocr",
        }),
        Box::new(EmptyPdf),
    );
    let r1 = catalog.sync_source("gdrive", &suite_v1).unwrap();
    assert_eq!(r1.indexed, 1);
    assert_eq!(count_downloads(), 1);

    // 2. Bump mtime WITHOUT changing content (and without a hash hint), while simultaneously
    //    upgrading OCR to v2 AND enabling a failing Visual interpreter.
    //    Must download ONLY ONCE (reusing the materialized file from the hash check for backfill),
    //    AND OCR v2 must still commit despite the visual interpreter failure!
    let status = Command::new("touch")
        .args(["-t", "202606060606"])
        .arg(&clip_path)
        .status()
        .unwrap();
    assert!(status.success());

    let embed_text_calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let suite_v2 = InterpreterSuite::new(
        Box::new(VersionedOcr {
            ver: "2",
            text: "isolated ocr v2 survived visual error",
        }),
        Box::new(EmptyPdf),
    )
    .with_visual(Box::new(FailingVisual {
        embed_text_calls: embed_text_calls.clone(),
    }));

    let r2 = catalog.sync_source("gdrive", &suite_v2).unwrap();
    assert_eq!(
        count_downloads(),
        2,
        "changed-mtime unchanged-hash item needing backfill must be materialized AT MOST ONCE"
    );
    assert_eq!(r2.updated, 1, "OCR v2 must commit despite visual failure");
    assert_eq!(r2.errors.len(), 1, "visual error must be reported");
    assert_eq!(
        catalog
            .search(&SearchQuery::new("isolated ocr v2 survived visual error"))
            .unwrap()
            .len(),
        1
    );

    // 3. Searching a Source with 0 active embeddings must NOT invoke `visual.embed_text`.
    let text_dir = tmp.path().join("notes");
    std::fs::create_dir_all(&text_dir).unwrap();
    std::fs::write(text_dir.join("note.txt"), "quarterly budget forecast").unwrap();
    catalog
        .register_local_source(&text_dir, Some("notes"))
        .unwrap();
    catalog.sync_source("notes", &suite_v1).unwrap();
    catalog.set_visual_interpreter(Some(Box::new(FailingVisual {
        embed_text_calls: embed_text_calls.clone(),
    })));
    let note_hits = catalog
        .search(&SearchQuery::new("budget forecast").with_source("notes"))
        .unwrap();
    assert_eq!(note_hits.len(), 1);
    assert_eq!(
        embed_text_calls.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "text-only Source with 0 embeddings must skip visual.embed_text"
    );
}

#[test]
fn multi_filter_sql_decision_search_batched_lexical_decision_filter_and_text_byte_cap() {
    let tmp = TempDir::new().unwrap();
    let docs_dir = tmp.path().join("docs");
    std::fs::create_dir_all(&docs_dir).unwrap();
    // Multi-byte UTF-8 file to exercise EIDX_MAX_TEXT_BYTES truncation cleanly in a subprocess.
    let long_utf8 = format!("alpha beta é🚀 {}", "word ".repeat(50));
    std::fs::write(docs_dir.join("a.txt"), &long_utf8).unwrap();
    std::fs::write(docs_dir.join("b.txt"), "alpha beta second doc").unwrap();
    std::fs::write(docs_dir.join("c.txt"), "alpha beta third doc").unwrap();

    // 1. Exercise `EIDX_MAX_TEXT_BYTES` end-to-end via `eidx` CLI (thread-safe env isolation).
    let capped_db = tmp.path().join("capped.sqlite");
    let eidx_bin = env!("CARGO_BIN_EXE_eidx");
    let add_status = Command::new(eidx_bin)
        .env("EIDX_SEMANTIC", "0")
        .env("EIDX_RERANK", "0")
        .args([
            "--catalog",
            capped_db.to_str().unwrap(),
            "source",
            "add",
            docs_dir.to_str().unwrap(),
            "--name",
            "docs",
        ])
        .status()
        .unwrap();
    assert!(add_status.success());
    let sync_status = Command::new(eidx_bin)
        .env("EIDX_SEMANTIC", "0")
        .env("EIDX_RERANK", "0")
        .env("EIDX_MAX_TEXT_BYTES", "16")
        .args(["--catalog", capped_db.to_str().unwrap(), "sync"])
        .status()
        .unwrap();
    assert!(sync_status.success());

    let capped_conn = Connection::open(&capped_db).unwrap();
    let stored_a: String = capped_conn
        .query_row(
            "SELECT i.content
             FROM interpretations i
             JOIN items it ON it.id = i.item_id
             WHERE it.relative_path = 'a.txt'
             LIMIT 1",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        stored_a.len() <= 16,
        "stored text must respect EIDX_MAX_TEXT_BYTES=16, got {} bytes: {stored_a:?}",
        stored_a.len()
    );
    assert!(
        !stored_a.contains('\u{FFFD}'),
        "UTF-8 boundary truncation must not emit trailing replacement chars: {stored_a:?}"
    );
    drop(capped_conn);

    // 2. Multi-filter SQL Decision search (2 filters + SQL LIMIT + avg_conf ordering)
    //    and batched lexical + Decision filter search.
    let catalog = Catalog::open(&capped_db).unwrap();
    let loc_a = std::fs::canonicalize(docs_dir.join("a.txt"))
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let loc_b = std::fs::canonicalize(docs_dir.join("b.txt"))
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let loc_c = std::fs::canonicalize(docs_dir.join("c.txt"))
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let q1 = DecisionQuestion::noul("is_invoice", "Is this an invoice?");
    let q2 = DecisionQuestion::noul("is_urgent", "Is this urgent?");

    // a.txt: invoice=yes (0.80), urgent=yes (0.80) -> avg 0.80
    catalog
        .evaluate_item_decisions(
            &loc_a,
            None,
            std::slice::from_ref(&q1),
            &FixedOutcomeDecision {
                outcome: "yes",
                confidence: 0.80,
            },
        )
        .unwrap();
    catalog
        .evaluate_item_decisions(
            &loc_a,
            None,
            std::slice::from_ref(&q2),
            &FixedOutcomeDecision {
                outcome: "yes",
                confidence: 0.80,
            },
        )
        .unwrap();

    // b.txt: invoice=yes (0.96), urgent=yes (0.94) -> avg 0.95 (must rank first!)
    catalog
        .evaluate_item_decisions(
            &loc_b,
            None,
            std::slice::from_ref(&q1),
            &FixedOutcomeDecision {
                outcome: "yes",
                confidence: 0.96,
            },
        )
        .unwrap();
    catalog
        .evaluate_item_decisions(
            &loc_b,
            None,
            std::slice::from_ref(&q2),
            &FixedOutcomeDecision {
                outcome: "yes",
                confidence: 0.94,
            },
        )
        .unwrap();

    // c.txt: invoice=yes (0.99), urgent=no (0.99) -> must be excluded by filter 2!
    catalog
        .evaluate_item_decisions(
            &loc_c,
            None,
            std::slice::from_ref(&q1),
            &FixedOutcomeDecision {
                outcome: "yes",
                confidence: 0.99,
            },
        )
        .unwrap();
    catalog
        .evaluate_item_decisions(
            &loc_c,
            None,
            std::slice::from_ref(&q2),
            &FixedOutcomeDecision {
                outcome: "no",
                confidence: 0.99,
            },
        )
        .unwrap();

    let multi_all = catalog
        .search(&SearchQuery::from_decisions(vec![
            DecisionFilter::new("is_invoice").with_outcome("yes"),
            DecisionFilter::new("is_urgent").with_outcome("yes"),
        ]))
        .unwrap();
    assert_eq!(multi_all.len(), 2);
    assert_eq!(multi_all[0].relative_path, "b.txt");
    assert_eq!(multi_all[1].relative_path, "a.txt");
    assert!((multi_all[0].score - 0.95).abs() < 1e-6);

    let multi_limited = catalog
        .search(
            &SearchQuery::from_decisions(vec![
                DecisionFilter::new("is_invoice").with_outcome("yes"),
                DecisionFilter::new("is_urgent").with_outcome("yes"),
            ])
            .with_limit(1),
        )
        .unwrap();
    assert_eq!(multi_limited.len(), 1);
    assert_eq!(multi_limited[0].relative_path, "b.txt");

    // Batched lexical + multi-Decision filter search.
    let lexical_filtered = catalog
        .search(
            &SearchQuery::new("alpha beta")
                .with_decision_filter(DecisionFilter::new("is_invoice").with_outcome("yes"))
                .with_decision_filter(DecisionFilter::new("is_urgent").with_outcome("yes")),
        )
        .unwrap();
    assert_eq!(lexical_filtered.len(), 2);
    assert!(
        lexical_filtered
            .iter()
            .all(|m| m.relative_path == "a.txt" || m.relative_path == "b.txt")
    );
}

#[test]
fn visual_search_exceeding_4096_embeddings_falls_back_cleanly_with_full_small_source_recall() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("large_catalog.sqlite");
    let big_dir = tmp.path().join("big");
    let small_dir = tmp.path().join("small");
    std::fs::create_dir_all(&big_dir).unwrap();
    std::fs::create_dir_all(&small_dir).unwrap();
    std::fs::write(small_dir.join("s_1.png"), b"s1").unwrap();
    std::fs::write(small_dir.join("s_2.png"), b"s2").unwrap();

    let mut catalog = Catalog::open(&db_path).unwrap();
    catalog
        .register_icloud_source(&big_dir, Some("big"))
        .unwrap();
    catalog
        .register_local_source(&small_dir, Some("small"))
        .unwrap();

    let suite = InterpreterSuite::new(
        Box::new(VersionedOcr { ver: "1", text: "" }),
        Box::new(EmptyPdf),
    )
    .with_visual(Box::new(PathBasedVisual));
    catalog.sync_source("small", &suite).unwrap();
    drop(catalog);

    // Bulk-insert 4,105 embeddings in `big` (exceeding sqlite-vec 0.1.9's hard k=4096 cap)
    // with exact-match vector [1, 0, ...] so global top-4096 kNN is 100% saturated by `big`.
    let mut big_vec = vec![0.0f32; CLIPSTRAL_EMBEDDING_DIM];
    big_vec[0] = 1.0;
    let big_blob: Vec<u8> = big_vec.iter().flat_map(|v| v.to_le_bytes()).collect();

    unsafe {
        rusqlite::ffi::sqlite3_auto_extension(Some(std::mem::transmute::<
            *const (),
            unsafe extern "C" fn(
                *mut rusqlite::ffi::sqlite3,
                *mut *mut std::ffi::c_char,
                *const rusqlite::ffi::sqlite3_api_routines,
            ) -> std::ffi::c_int,
        >(
            sqlite_vec::sqlite3_vec_init as *const ()
        )));
    }
    let mut raw = Connection::open(&db_path).unwrap();
    let big_source_id: i64 = raw
        .query_row("SELECT id FROM sources WHERE name = 'big'", [], |r| {
            r.get(0)
        })
        .unwrap();
    let tx = raw.transaction().unwrap();
    {
        let mut item_stmt = tx
            .prepare(
                "INSERT INTO items (
                     source_id, locator, relative_path, media_kind, size_bytes,
                     modified_ns, content_hash, status, first_seen_at_ms, last_seen_at_ms, indexed_at_ms
                 ) VALUES (?1, ?2, ?3, 'image', 10, 1, 'h', 'active', 1, 1, 1)",
            )
            .unwrap();
        let mut emb_stmt = tx
            .prepare(
                "INSERT INTO embeddings (
                     item_id, segment_id, interpreter_name, interpreter_version, created_at_ms
                 ) VALUES (?1, NULL, 'path_visual', '1', 1)",
            )
            .unwrap();
        let mut vec_stmt = tx
            .prepare("INSERT INTO vec_embeddings (rowid, embedding) VALUES (?1, ?2)")
            .unwrap();
        for i in 0..4105 {
            let loc = format!("/synthetic/big/img_{i:04}.png");
            let rel = format!("img_{i:04}.png");
            item_stmt
                .execute(rusqlite::params![big_source_id, loc, rel])
                .unwrap();
            let item_id = tx.last_insert_rowid();
            emb_stmt.execute(rusqlite::params![item_id]).unwrap();
            let emb_id = tx.last_insert_rowid();
            vec_stmt
                .execute(rusqlite::params![emb_id, &big_blob])
                .unwrap();
        }
    }
    tx.commit().unwrap();
    drop(raw);

    let mut reopened = Catalog::open(&db_path).unwrap();
    reopened.set_visual_interpreter(Some(Box::new(PathBasedVisual)));
    let hits = reopened
        .search(
            &SearchQuery::new("visual lookup")
                .with_source("small")
                .with_limit(5),
        )
        .expect(
            "visual search over >4096 embeddings must never fail with sqlite-vec k limit error",
        );
    assert_eq!(
        hits.len(),
        2,
        "exact source-scoped fallback must recall both small items past k=4096: {hits:?}"
    );
    assert!(hits.iter().all(|m| m.source_name == "small"));
    let reference = big_dir.join("reference.png");
    std::fs::write(&reference, b"query").unwrap();
    for query in [
        SearchQuery::new("visual lookup"),
        SearchQuery::from_image(reference),
    ] {
        let result = reopened
            .search(&query.with_source_kinds([SourceKind::LocalFolder]))
            .unwrap();
        assert_eq!(result.len(), 2);
        assert!(result.iter().all(|m| m.source_name == "small"));
    }
}

#[test]
fn decision_search_preserves_segment_inheritance_under_schema_filter_and_versions_video_pipelines()
{
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("scope_and_versions.sqlite");
    let media_dir = tmp.path().join("media");
    std::fs::create_dir_all(&media_dir).unwrap();
    let clip_path = media_dir.join("clip.mp4");
    create_test_mp4(&clip_path);
    std::fs::write(media_dir.join("still.png"), b"png-bytes").unwrap();

    let mut catalog = Catalog::open(&db_path).unwrap();
    catalog
        .register_local_source(&media_dir, Some("media"))
        .unwrap();

    let suite = InterpreterSuite::new(
        Box::new(VersionedOcr {
            ver: "1",
            text: "video ocr text",
        }),
        Box::new(EmptyPdf),
    )
    .with_visual(Box::new(FixedVisual::from_pair(1.0, 0.0)));
    let r1 = catalog.sync_source("media", &suite).unwrap();
    assert_eq!(r1.indexed, 2);

    // 1. Anchor scope preservation: Item has schema '1' 'yes', Segment has schema '2' 'no'.
    //    Querying schema '1' + outcome 'yes' must retain BOTH the Item and the inheriting Segment!
    let clip_loc = std::fs::canonicalize(&clip_path)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let seg_id: i64 = {
        let raw_seg = Connection::open(&db_path).unwrap();
        raw_seg
            .query_row(
                "SELECT s.id
                 FROM segments s
                 JOIN items it ON it.id = s.item_id
                 WHERE it.relative_path = 'clip.mp4'
                 ORDER BY s.segment_index ASC
                 LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap()
    };
    let q_v1 = DecisionQuestion::noul("interesting", "Is it interesting?").with_schema_version("1");
    let q_v2 = DecisionQuestion::noul("interesting", "Is it interesting?").with_schema_version("2");
    catalog
        .evaluate_item_decisions(
            &clip_loc,
            None,
            &[q_v1],
            &FixedOutcomeDecision {
                outcome: "yes",
                confidence: 0.90,
            },
        )
        .unwrap();
    catalog
        .evaluate_item_decisions(
            &clip_loc,
            Some(seg_id),
            &[q_v2],
            &FixedOutcomeDecision {
                outcome: "no",
                confidence: 0.95,
            },
        )
        .unwrap();

    let hits = catalog
        .search(&SearchQuery::by_decision(
            DecisionFilter::new("interesting")
                .with_schema_version("1")
                .with_outcome("yes"),
        ))
        .unwrap();
    assert_eq!(
        hits.len(),
        2,
        "both item scope and inheriting segment scope must match schema v1 filter: {hits:?}"
    );
    assert!(hits.iter().any(|m| m.segment_id.is_none()));
    assert!(hits.iter().any(|m| m.segment_id.is_some()));
    drop(catalog);

    // 2. Legacy v1 completion markers (without `+video-ocr-v3` / `+video-frames-v2`) must trigger
    //    upgrade backfill on the video item while leaving the unchanged image item skipped.
    let raw = Connection::open(&db_path).unwrap();
    let clip_id: i64 = raw
        .query_row(
            "SELECT id FROM items WHERE relative_path = 'clip.mp4'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let ocr_ver: String = raw
        .query_row(
            "SELECT interpreter_version FROM interpreter_runs WHERE item_id = ?1 AND stage = 'ocr'",
            [clip_id],
            |r| r.get(0),
        )
        .unwrap();
    let vis_ver: String = raw
        .query_row(
            "SELECT interpreter_version FROM interpreter_runs WHERE item_id = ?1 AND stage = 'visual'",
            [clip_id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(ocr_ver.ends_with("+video-ocr-v3"), "got {ocr_ver}");
    assert!(vis_ver.ends_with("+video-frames-v2"), "got {vis_ver}");

    // Downgrade video markers & rows to legacy pre-Wave-2 version `"1"`.
    raw.execute(
        "UPDATE interpreter_runs SET interpreter_version = '1' WHERE item_id = ?1",
        [clip_id],
    )
    .unwrap();
    raw.execute(
        "UPDATE interpretations SET interpreter_version = '1' WHERE item_id = ?1",
        [clip_id],
    )
    .unwrap();
    raw.execute(
        "UPDATE embeddings SET interpreter_version = '1' WHERE item_id = ?1",
        [clip_id],
    )
    .unwrap();
    drop(raw);

    let mut reopened = Catalog::open(&db_path).unwrap();
    let r2 = reopened.sync_source("media", &suite).unwrap();
    assert_eq!(
        r2.updated, 1,
        "only the video with legacy v1 markers should backfill"
    );
    assert_eq!(r2.skipped, 1, "unchanged image must stay skipped");
    drop(reopened);

    let raw2 = Connection::open(&db_path).unwrap();
    let upgraded_ocr_ver: String = raw2
        .query_row(
            "SELECT interpreter_version FROM interpreter_runs WHERE item_id = ?1 AND stage = 'ocr'",
            [clip_id],
            |r| r.get(0),
        )
        .unwrap();
    let upgraded_vis_ver: String = raw2
        .query_row(
            "SELECT interpreter_version FROM interpreter_runs WHERE item_id = ?1 AND stage = 'visual'",
            [clip_id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(upgraded_ocr_ver, "1+video-ocr-v3");
    assert_eq!(upgraded_vis_ver, "1+video-frames-v2");
}

#[test]
fn video_with_longer_audio_track_indexes_cleanly_without_failing_on_audio_only_tail_segments() {
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("longer_audio.sqlite");
    let media_dir = tmp.path().join("media");
    std::fs::create_dir_all(&media_dir).unwrap();

    // Generate a video whose audio track (6s) outlasts its video track (2s) across a 3s window:
    // Segment 0 covers [0..3s] (video ends at 2s) and Segment 1 covers [3..6s] (audio-only tail).
    let clip_path = media_dir.join("longer_audio.mp4");
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=160x120:d=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=6",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
        ])
        .arg(&clip_path)
        .status()
        .expect("ffmpeg must be available");
    assert!(status.success());

    let probe = probe_media(&clip_path).unwrap();
    assert!(probe.has_video && probe.has_audio);
    assert!(
        probe.duration_ms >= 5500,
        "overall duration must preserve full audio length: {probe:?}"
    );
    let (v_start, v_end) = probe
        .video_window_ms
        .expect("video_window_ms must be reported");
    assert_eq!(v_start, 0);
    assert!(
        (1500..=2500).contains(&v_end),
        "video_window_ms end should reflect ~2s video stream, got {v_end}"
    );

    let mut catalog = Catalog::open(&db_path).unwrap();
    catalog
        .register_local_source(&media_dir, Some("media"))
        .unwrap();

    struct TwoSegmentSpeech;
    impl SpeechInterpreter for TwoSegmentSpeech {
        fn name(&self) -> &str {
            "two_seg_speech"
        }
        fn version(&self) -> &str {
            "1"
        }
        fn transcribe_audio(
            &self,
            _wav_path: &Path,
        ) -> Result<Vec<TranscriptSpan>, InterpreterError> {
            Ok(vec![
                TranscriptSpan {
                    start_ms: 500,
                    end_ms: 1500,
                    text: "opening video speech".to_string(),
                },
                TranscriptSpan {
                    start_ms: 4000,
                    end_ms: 5500,
                    text: "trailing audio tail speech".to_string(),
                },
            ])
        }
    }

    let suite = InterpreterSuite::new(
        Box::new(VersionedOcr {
            ver: "1",
            text: "segment zero frame ocr",
        }),
        Box::new(EmptyPdf),
    )
    .with_video_segment_window_ms(3_000)
    .with_visual(Box::new(FixedVisual::from_pair(1.0, 0.0)))
    .with_speech(Box::new(TwoSegmentSpeech));

    let report = catalog.sync_source("media", &suite).unwrap();
    assert_eq!(report.indexed, 1);
    assert!(
        report.errors.is_empty(),
        "audio-only tail segment must not fail video OCR/visual indexing: {:?}",
        report.errors
    );

    // Both segments exist, speech covers the trailing audio-only segment, and OCR/visual
    // succeeded on Segment 0 without failing on Segment 1.
    assert_eq!(
        catalog
            .search(&SearchQuery::new("trailing audio tail speech"))
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        catalog
            .search(&SearchQuery::new("segment zero frame ocr"))
            .unwrap()
            .len(),
        1
    );

    let raw = Connection::open(&db_path).unwrap();
    let seg_count: i64 = raw
        .query_row("SELECT COUNT(*) FROM segments", [], |r| r.get(0))
        .unwrap();
    let emb_count: i64 = raw
        .query_row("SELECT COUNT(*) FROM embeddings", [], |r| r.get(0))
        .unwrap();
    assert!(seg_count >= 2, "expected >=2 segments, got {seg_count}");
    assert_eq!(
        emb_count, 1,
        "only the video-bearing segment should have a visual embedding"
    );
}

#[test]
fn mkv_tags_duration_and_delayed_start_video_stream_index_exact_video_segments() {
    let tmp = TempDir::new().unwrap();

    // 1. MKV with 2s video (`tags.DURATION`) + 6s audio across 3s segments -> indexes cleanly.
    let mkv_dir = tmp.path().join("mkv");
    std::fs::create_dir_all(&mkv_dir).unwrap();
    let mkv_path = mkv_dir.join("clip.mkv");
    assert!(
        Command::new("ffmpeg")
            .args([
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=160x120:d=2:r=25",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=6",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
            ])
            .arg(&mkv_path)
            .status()
            .unwrap()
            .success()
    );
    let mkv_probe = probe_media(&mkv_path).unwrap();
    let (mkv_v_start, mkv_v_end) = mkv_probe
        .video_window_ms
        .expect("MKV tags.DURATION must populate video_window_ms");
    assert_eq!(mkv_v_start, 0);
    assert!((1500..=2500).contains(&mkv_v_end), "got {mkv_v_end}");

    let mkv_db = tmp.path().join("mkv.sqlite");
    let mut mkv_cat = Catalog::open(&mkv_db).unwrap();
    mkv_cat
        .register_local_source(&mkv_dir, Some("mkv"))
        .unwrap();
    let suite_3s = InterpreterSuite::new(
        Box::new(VersionedOcr {
            ver: "1",
            text: "mkv ocr text",
        }),
        Box::new(EmptyPdf),
    )
    .with_video_segment_window_ms(3_000)
    .with_visual(Box::new(FixedVisual::from_pair(1.0, 0.0)));
    let mkv_report = mkv_cat.sync_source("mkv", &suite_3s).unwrap();
    assert_eq!(mkv_report.indexed, 1);
    assert!(mkv_report.errors.is_empty(), "{:?}", mkv_report.errors);
    drop(mkv_cat);

    // 2. Delayed video stream: starts at 1s, lasts 4s (active [1s..5s]) with 5s audio across 2s segments.
    //    All three segments ([0..2s], [2..4s], [4..5s]) overlap [1s..5s] and must get embeddings + OCR!
    let delayed_dir = tmp.path().join("delayed");
    std::fs::create_dir_all(&delayed_dir).unwrap();
    let delayed_path = delayed_dir.join("clip.mp4");
    assert!(
        Command::new("ffmpeg")
            .args([
                "-y",
                "-v",
                "error",
                "-itsoffset",
                "1",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=160x120:d=4:r=25",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=5",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
            ])
            .arg(&delayed_path)
            .status()
            .unwrap()
            .success()
    );
    let delayed_probe = probe_media(&delayed_path).unwrap();
    let (d_start, d_end) = delayed_probe
        .video_window_ms
        .expect("delayed video stream must report video_window_ms");
    assert!((800..=1200).contains(&d_start), "got {d_start}");
    assert!((4800..=5200).contains(&d_end), "got {d_end}");

    let delayed_db = tmp.path().join("delayed.sqlite");
    let mut delayed_cat = Catalog::open(&delayed_db).unwrap();
    delayed_cat
        .register_local_source(&delayed_dir, Some("delayed"))
        .unwrap();
    let suite_2s = InterpreterSuite::new(
        Box::new(VersionedOcr {
            ver: "1",
            text: "delayed video ocr",
        }),
        Box::new(EmptyPdf),
    )
    .with_video_segment_window_ms(2_000)
    .with_visual(Box::new(FixedVisual::from_pair(1.0, 0.0)));
    let delayed_report = delayed_cat.sync_source("delayed", &suite_2s).unwrap();
    assert_eq!(delayed_report.indexed, 1);
    assert!(
        delayed_report.errors.is_empty(),
        "{:?}",
        delayed_report.errors
    );
    drop(delayed_cat);

    let raw = Connection::open(&delayed_db).unwrap();
    let emb_count: i64 = raw
        .query_row("SELECT COUNT(*) FROM embeddings", [], |r| r.get(0))
        .unwrap();
    let ocr_count: i64 = raw
        .query_row(
            "SELECT COUNT(*) FROM interpretations WHERE kind = 'ocr' AND segment_id IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        emb_count, 3,
        "all 3 segments overlapping [1s..5s] must have visual embeddings"
    );
    assert_eq!(
        ocr_count, 3,
        "all 3 segments overlapping [1s..5s] must have segment OCR"
    );

    // 3. Delayed-start MKV (`-itsoffset 2`, 2s video spanning [2s..4s] + 8s audio):
    //    FFmpeg writes `tags.DURATION = 00:00:04.0` (end timestamp, not length), so
    //    `video_window_ms` must be `(2000, 4000)` rather than double-counted `(2000, 6000)`.
    let delayed_mkv_dir = tmp.path().join("delayed_mkv");
    std::fs::create_dir_all(&delayed_mkv_dir).unwrap();
    let delayed_mkv_path = delayed_mkv_dir.join("delayed.mkv");
    assert!(
        Command::new("ffmpeg")
            .args([
                "-y",
                "-v",
                "error",
                "-itsoffset",
                "2",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=160x120:d=2:r=25",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=8",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
            ])
            .arg(&delayed_mkv_path)
            .status()
            .unwrap()
            .success()
    );
    let delayed_mkv_probe = probe_media(&delayed_mkv_path).unwrap();
    let (dm_start, dm_end) = delayed_mkv_probe
        .video_window_ms
        .expect("delayed MKV must report video_window_ms");
    assert!((1800..=2200).contains(&dm_start), "got {dm_start}");
    assert!(
        (3800..=4200).contains(&dm_end),
        "MKV tags.DURATION must not double-count start offset, got {dm_end}"
    );

    let delayed_mkv_db = tmp.path().join("delayed_mkv.sqlite");
    let mut delayed_mkv_cat = Catalog::open(&delayed_mkv_db).unwrap();
    delayed_mkv_cat
        .register_local_source(&delayed_mkv_dir, Some("delayed_mkv"))
        .unwrap();
    let dm_report = delayed_mkv_cat
        .sync_source("delayed_mkv", &suite_2s)
        .unwrap();
    assert_eq!(dm_report.indexed, 1);
    assert!(dm_report.errors.is_empty(), "{:?}", dm_report.errors);
    drop(delayed_mkv_cat);

    let raw_dm = Connection::open(&delayed_mkv_db).unwrap();
    let dm_embs: i64 = raw_dm
        .query_row("SELECT COUNT(*) FROM embeddings", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        dm_embs, 1,
        "only the [2s..4s] video-bearing segment should have an embedding, got {dm_embs}"
    );
}

#[test]
fn multiframe_video_ocr_captures_text_across_the_segment_and_deduplicates() {
    use everyindex::interpreter::PdftotextInterpreter;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct SequentialFrameOcr {
        call_index: Arc<AtomicUsize>,
    }

    impl OcrInterpreter for SequentialFrameOcr {
        fn name(&self) -> &str {
            "seq_ocr"
        }

        fn version(&self) -> &str {
            "1"
        }

        fn extract_text(&self, _path: &Path) -> Result<String, InterpreterError> {
            let n = self.call_index.fetch_add(1, Ordering::SeqCst);
            Ok(match n {
                0 => "Shared Menu Bar\nALPHA_EARLY_SLIDE".to_string(),
                1 => "Shared Menu Bar\nMID_TRANSITION".to_string(),
                _ => "Shared Menu Bar\nLATE_ERROR_509".to_string(),
            })
        }
    }

    let tmp = TempDir::new().unwrap();
    let media_dir = tmp.path().join("media");
    std::fs::create_dir_all(&media_dir).unwrap();
    let clip_path = media_dir.join("slides.mp4");
    assert!(
        Command::new("ffmpeg")
            .args([
                "-y",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=navy:s=320x240:d=8:r=4",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&clip_path)
            .status()
            .unwrap()
            .success()
    );

    let db_path = tmp.path().join("multiframe.sqlite");
    let mut catalog = Catalog::open(&db_path).unwrap();
    catalog
        .register_local_source(&media_dir, Some("media"))
        .unwrap();

    let calls = Arc::new(AtomicUsize::new(0));
    let suite = InterpreterSuite::new(
        Box::new(SequentialFrameOcr {
            call_index: Arc::clone(&calls),
        }),
        Box::new(PdftotextInterpreter),
    );
    let report = catalog.sync_source("media", &suite).unwrap();
    assert_eq!(report.indexed, 1);
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        3,
        "expected 3 evenly spaced OCR frames for an 8s single-segment video"
    );

    // Every frame's unique text must be searchable on the single Segment.
    for token in ["ALPHA_EARLY_SLIDE", "MID_TRANSITION", "LATE_ERROR_509"] {
        let hits = catalog.search(&SearchQuery::new(token)).unwrap();
        assert_eq!(hits.len(), 1, "expected 1 hit for {token}, got {hits:?}");
        assert!(hits[0].segment_id.is_some());
    }

    // Repeated menu bar text across the 4 frames must be deduplicated to a single occurrence.
    let raw = Connection::open(&db_path).unwrap();
    let stored_ocr: String = raw
        .query_row(
            "SELECT content FROM interpretations WHERE kind = 'ocr' AND segment_id IS NOT NULL",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        stored_ocr.matches("Shared Menu Bar").count(),
        1,
        "repeated chrome should be deduplicated, got:\n{stored_ocr}"
    );
}
