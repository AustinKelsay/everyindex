use everyindex::catalog::Catalog;
use everyindex::interpreter::{
    CLIPSTRAL_EMBEDDING_DIM, InterpreterError, InterpreterSuite, OcrInterpreter,
    PdftotextInterpreter, SpeechInterpreter, TranscriptSpan, VisualEmbeddingInterpreter,
};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use tempfile::TempDir;

struct CountingVisual {
    version: String,
    calls: Arc<AtomicUsize>,
}

impl VisualEmbeddingInterpreter for CountingVisual {
    fn name(&self) -> &str {
        "counting_visual"
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn embed_text(&self, _text: &str) -> Result<Vec<f32>, InterpreterError> {
        let mut v = vec![0.0; CLIPSTRAL_EMBEDDING_DIM];
        v[0] = 1.0;
        Ok(v)
    }

    fn embed_image(&self, _image_path: &Path) -> Result<Vec<f32>, InterpreterError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut v = vec![0.0; CLIPSTRAL_EMBEDDING_DIM];
        v[0] = 1.0;
        Ok(v)
    }

    fn embed_video_frames(&self, _frame_paths: &[PathBuf]) -> Result<Vec<f32>, InterpreterError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let mut v = vec![0.0; CLIPSTRAL_EMBEDDING_DIM];
        v[0] = 1.0;
        Ok(v)
    }
}

struct CountingSpeech {
    version: String,
    calls: Arc<AtomicUsize>,
    spans: Vec<TranscriptSpan>,
}

impl SpeechInterpreter for CountingSpeech {
    fn name(&self) -> &str {
        "counting_speech"
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn transcribe_audio(
        &self,
        _audio_path: &Path,
    ) -> Result<Vec<TranscriptSpan>, InterpreterError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(self.spans.clone())
    }
}

struct CountingEmptyOcr {
    version: String,
    calls: Arc<AtomicUsize>,
}

impl OcrInterpreter for CountingEmptyOcr {
    fn name(&self) -> &str {
        "counting_ocr"
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn extract_text(&self, _image_path: &Path) -> Result<String, InterpreterError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(String::new())
    }
}

fn generate_audio_only_mp4(path: &Path) {
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=2",
            "-c:a",
            "aac",
        ])
        .arg(path)
        .status()
        .expect("ffmpeg must be installed");
    assert!(status.success(), "failed generating audio-only mp4");
}

fn generate_silent_video_mp4(path: &Path) {
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=navy:s=160x120:d=2:r=5",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(path)
        .status()
        .expect("ffmpeg must be installed");
    assert!(status.success(), "failed generating video-only mp4");
}

fn generate_wav(path: &Path) {
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "anullsrc=r=16000:cl=mono",
            "-t",
            "2",
            "-c:a",
            "pcm_s16le",
        ])
        .arg(path)
        .status()
        .expect("ffmpeg must be installed");
    assert!(status.success(), "failed generating silent wav");
}

#[test]
fn idle_sync_skips_audio_only_mp4_silent_video_and_zero_span_audio_without_churn() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let media_dir = tmp.path().join("Media");
    std::fs::create_dir_all(&media_dir).unwrap();

    let audio_only_mp4 = media_dir.join("podcast_audio_only.mp4");
    let silent_video = media_dir.join("silent_clip.mp4");
    let silent_wav = media_dir.join("quiet_note.wav");
    generate_audio_only_mp4(&audio_only_mp4);
    generate_silent_video_mp4(&silent_video);
    generate_wav(&silent_wav);

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&media_dir, Some("media"))
        .unwrap();

    let visual_calls = Arc::new(AtomicUsize::new(0));
    let speech_calls = Arc::new(AtomicUsize::new(0));
    let ocr_calls = Arc::new(AtomicUsize::new(0));

    let make_suite = |vis_ver: &str, speech_ver: &str, ocr_ver: &str| {
        InterpreterSuite::new(
            Box::new(CountingEmptyOcr {
                version: ocr_ver.to_string(),
                calls: Arc::clone(&ocr_calls),
            }),
            Box::new(PdftotextInterpreter::new()),
        )
        .with_visual(Box::new(CountingVisual {
            version: vis_ver.to_string(),
            calls: Arc::clone(&visual_calls),
        }))
        .with_speech(Box::new(CountingSpeech {
            version: speech_ver.to_string(),
            calls: Arc::clone(&speech_calls),
            spans: Vec::new(), // Simulates silence / zero spoken words
        }))
    };

    // Pass 1: initial indexing of all 3 items.
    let suite_v1 = make_suite("v1", "s1", "o1");
    let rep1 = catalog.sync_source("media", &suite_v1).unwrap();
    assert_eq!(rep1.indexed, 3);
    assert_eq!(rep1.updated, 0);
    assert_eq!(rep1.errors.len(), 0);
    let vis_after_p1 = visual_calls.load(Ordering::SeqCst);
    let speech_after_p1 = speech_calls.load(Ordering::SeqCst);
    let ocr_after_p1 = ocr_calls.load(Ordering::SeqCst);
    assert_eq!(vis_after_p1, 1, "only silent_clip.mp4 has a video stream");
    assert_eq!(
        speech_after_p1, 2,
        "podcast_audio_only.mp4 and quiet_note.wav have audio streams"
    );

    // Pass 2 (idle): MUST skip all 3 with updated=0 and ZERO interpreter re-invocations!
    let rep2 = catalog.sync_source("media", &suite_v1).unwrap();
    assert_eq!(rep2.indexed, 0);
    assert_eq!(rep2.updated, 0, "idle sync must not report updated churn");
    assert_eq!(rep2.skipped, 3);
    assert_eq!(rep2.errors.len(), 0);
    assert_eq!(visual_calls.load(Ordering::SeqCst), vis_after_p1);
    assert_eq!(speech_calls.load(Ordering::SeqCst), speech_after_p1);
    assert_eq!(ocr_calls.load(Ordering::SeqCst), ocr_after_p1);

    // Pass 3 (Interpreter version upgrade): invalidates cached interpreter_runs markers,
    // re-runs upgraded stages once, and only marks items with non-empty changes as updated.
    let rep3 = catalog
        .sync_source("media", &make_suite("v2", "s2", "o1"))
        .unwrap();
    assert_eq!(
        rep3.updated, 1,
        "only silent_clip.mp4 had visual vectors replaced"
    );
    assert_eq!(rep3.skipped, 2);
    let vis_after_upgrade = visual_calls.load(Ordering::SeqCst);
    let speech_after_upgrade = speech_calls.load(Ordering::SeqCst);
    assert_eq!(
        vis_after_upgrade,
        vis_after_p1 + 1,
        "upgraded visual version must re-embed video item once"
    );
    assert_eq!(
        speech_after_upgrade,
        speech_after_p1 + 2,
        "upgraded speech version must re-transcribe audio items once"
    );

    // Pass 4 (idle after upgrade): back to updated=0, skipped=3, ZERO calls!
    let rep4 = catalog
        .sync_source("media", &make_suite("v2", "s2", "o1"))
        .unwrap();
    assert_eq!(rep4.updated, 0);
    assert_eq!(rep4.skipped, 3);
    assert_eq!(visual_calls.load(Ordering::SeqCst), vis_after_upgrade);
    assert_eq!(speech_calls.load(Ordering::SeqCst), speech_after_upgrade);
}

#[test]
fn audio_only_mp4_backfill_on_legacy_catalog_reports_zero_updates_and_content_edit_reindexes() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let media_dir = tmp.path().join("Media");
    std::fs::create_dir_all(&media_dir).unwrap();

    let media_item = media_dir.join("voice_only.mp4");
    generate_audio_only_mp4(&media_item);

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&media_dir, Some("media"))
        .unwrap();

    // Index initially WITHOUT visual interpreter (simulates pre-visual Catalog), WITH speech.
    let speech_calls = Arc::new(AtomicUsize::new(0));
    let suite_speech_only = InterpreterSuite::native().with_speech(Box::new(CountingSpeech {
        version: "s1".to_string(),
        calls: Arc::clone(&speech_calls),
        spans: Vec::new(),
    }));
    let rep_init = catalog.sync_source("media", &suite_speech_only).unwrap();
    assert_eq!(rep_init.indexed, 1);
    assert_eq!(speech_calls.load(Ordering::SeqCst), 1);

    // Enable visual interpreter: audio-only mp4 has no video stream -> backfill must record marker
    // and report updated=0, skipped=1 (NOT updated=1 churn!).
    let vis_calls = Arc::new(AtomicUsize::new(0));
    let suite_vis = InterpreterSuite::native().with_visual(Box::new(CountingVisual {
        version: "8bit".to_string(),
        calls: Arc::clone(&vis_calls),
    }));
    let rep_backfill = catalog.sync_source("media", &suite_vis).unwrap();
    assert_eq!(rep_backfill.updated, 0);
    assert_eq!(rep_backfill.skipped, 1);
    assert_eq!(vis_calls.load(Ordering::SeqCst), 0);

    // Second pass with visual enabled: still updated=0, skipped=1.
    let rep_idle = catalog.sync_source("media", &suite_vis).unwrap();
    assert_eq!(rep_idle.updated, 0);
    assert_eq!(rep_idle.skipped, 1);

    // Replace the Item's content and sync WITHOUT speech first, proving content edits clear
    // stale optional-stage `interpreter_runs` markers so re-enabling speech later re-runs it!
    generate_audio_only_mp4(&media_item);
    // Append a real audio-containing replacement with distinct bytes (different tone frequency).
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=880:duration=2",
            "-c:a",
            "aac",
        ])
        .arg(&media_item)
        .status()
        .unwrap();
    assert!(status.success());

    let rep_changed_no_speech = catalog.sync_source("media", &suite_vis).unwrap();
    assert_eq!(rep_changed_no_speech.updated, 1);

    // Re-enabling speech must re-run because the content edit cleared the old speech marker!
    let rep_speech_resync = catalog.sync_source("media", &suite_speech_only).unwrap();
    assert_eq!(rep_speech_resync.errors.len(), 0);
    assert_eq!(
        speech_calls.load(Ordering::SeqCst),
        2,
        "content edit must clear stale speech marker in interpreter_runs"
    );

    // Now replace with a real video stream: visual embeds cleanly and next idle pass skips!
    generate_silent_video_mp4(&media_item);
    let rep_changed = catalog.sync_source("media", &suite_vis).unwrap();
    assert_eq!(rep_changed.updated, 1);
    assert_eq!(vis_calls.load(Ordering::SeqCst), 1);

    // Next pass after content change skips cleanly.
    let rep_final = catalog.sync_source("media", &suite_vis).unwrap();
    assert_eq!(rep_final.updated, 0);
    assert_eq!(rep_final.skipped, 1);
    assert_eq!(vis_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn photos_empty_ocr_upgrades_and_content_edit_clears_stale_ocr_fts() {
    use everyindex::catalog::SearchQuery;
    use everyindex::connector::SourceKind;

    struct ConfigurableOcr {
        version: String,
        text: String,
        calls: Arc<AtomicUsize>,
    }

    impl OcrInterpreter for ConfigurableOcr {
        fn name(&self) -> &str {
            "configurable_ocr"
        }
        fn version(&self) -> &str {
            &self.version
        }
        fn extract_text(&self, _image_path: &Path) -> Result<String, InterpreterError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.text.clone())
        }
    }

    let tmp = TempDir::new().unwrap();
    let lib = tmp.path().join("Fixture.photoslibrary");
    std::fs::create_dir_all(lib.join("database")).unwrap();
    std::fs::create_dir_all(lib.join("originals/A")).unwrap();
    let orig = lib.join("originals/A/A-fixture.png");
    std::fs::write(&orig, b"v1 image bytes").unwrap();

    let photos_db = rusqlite::Connection::open(lib.join("database/Photos.sqlite")).unwrap();
    photos_db
        .execute_batch(
            "CREATE TABLE ZASSET (
                 Z_PK INTEGER PRIMARY KEY,
                 ZUUID TEXT,
                 ZDIRECTORY TEXT,
                 ZFILENAME TEXT,
                 ZKIND INTEGER,
                 ZDATECREATED REAL
             );
             INSERT INTO ZASSET VALUES (1, 'A-fixture', 'A', 'A-fixture.png', 0, 760000000.0);",
        )
        .unwrap();

    let catalog_path = tmp.path().join("catalog.sqlite");
    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_source(
            SourceKind::ApplePhotos,
            &lib.to_string_lossy(),
            Some("photos"),
        )
        .unwrap();

    // 1. Initially textless Photos item gets OCR v1 -> empty -> falls back to locator_summary.
    let calls = Arc::new(AtomicUsize::new(0));
    let suite_v1_empty = InterpreterSuite::new(
        Box::new(ConfigurableOcr {
            version: "v1".to_string(),
            text: String::new(),
            calls: Arc::clone(&calls),
        }),
        Box::new(PdftotextInterpreter::new()),
    );
    let r1 = catalog.sync_source("photos", &suite_v1_empty).unwrap();
    assert_eq!(r1.indexed, 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    // 2. Upgrading OCR to v2 MUST re-run on the previously-textless Photos item (S2).
    let suite_v2_found = InterpreterSuite::new(
        Box::new(ConfigurableOcr {
            version: "v2".to_string(),
            text: "staleocrword".to_string(),
            calls: Arc::clone(&calls),
        }),
        Box::new(PdftotextInterpreter::new()),
    );
    let r2 = catalog.sync_source("photos", &suite_v2_found).unwrap();
    assert_eq!(r2.updated, 1);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert_eq!(
        catalog
            .search(&SearchQuery::new("staleocrword"))
            .unwrap()
            .len(),
        1
    );

    // 3. Content edit producing empty OCR must clear stale OCR + FTS entry (S3).
    std::fs::write(&orig, b"v2 modified image bytes with different size").unwrap();
    let suite_v3_empty = InterpreterSuite::new(
        Box::new(ConfigurableOcr {
            version: "v3".to_string(),
            text: String::new(),
            calls: Arc::clone(&calls),
        }),
        Box::new(PdftotextInterpreter::new()),
    );
    let r3 = catalog.sync_source("photos", &suite_v3_empty).unwrap();
    assert_eq!(r3.updated, 1);
    assert_eq!(
        catalog
            .search(&SearchQuery::new("staleocrword"))
            .unwrap()
            .len(),
        0,
        "stale OCR text must be purged from FTS when content edit yields empty OCR"
    );

    // Next idle pass skips cleanly without re-invoking OCR.
    let calls_before_idle = calls.load(Ordering::SeqCst);
    let r4 = catalog.sync_source("photos", &suite_v3_empty).unwrap();
    assert_eq!(r4.updated, 0);
    assert_eq!(r4.skipped, 1);
    assert_eq!(calls.load(Ordering::SeqCst), calls_before_idle);
}

#[cfg(unix)]
#[test]
fn idle_cli_sync_skips_audio_only_mp4_without_invoking_ffprobe() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let media_dir = tmp.path().join("Media");
    std::fs::create_dir_all(&media_dir).unwrap();
    generate_audio_only_mp4(&media_dir.join("voice_only.mp4"));

    // Minimal NDJSON visual helper script returning a unit vector.
    let helper = tmp.path().join("stub_vis.py");
    std::fs::write(
        &helper,
        "#!/usr/bin/env python3\nimport json, sys\nfor line in sys.stdin:\n    req = json.loads(line)\n    op = req.get('op')\n    if op == 'ping':\n        print(json.dumps({'ok': True, 'model': 'stub'}))\n    else:\n        v = [0.0]*1024; v[0] = 1.0\n        print(json.dumps({'ok': True, 'embedding': v}))\n    sys.stdout.flush()\n",
    )
    .unwrap();
    let mut perms = std::fs::metadata(&helper).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&helper, perms).unwrap();
    let cmd_str = format!("python3 {}", helper.display());

    let eidx = env!("CARGO_BIN_EXE_eidx");
    assert!(
        Command::new(eidx)
            .env("EIDX_SEMANTIC", "0")
            .env("EIDX_RERANK", "0")
            .args([
                "--catalog",
                catalog_path.to_str().unwrap(),
                "source",
                "add",
                media_dir.to_str().unwrap(),
                "--name",
                "media",
            ])
            .status()
            .unwrap()
            .success()
    );

    // Pass 1: real ffprobe on PATH indexes voice_only.mp4 and records visual interpreter_runs marker.
    let p1 = Command::new(eidx)
        .env("EIDX_SEMANTIC", "0")
        .env("EIDX_RERANK", "0")
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--clipstral-cmd",
            &cmd_str,
            "--json",
            "sync",
        ])
        .output()
        .unwrap();
    assert!(
        p1.status.success(),
        "{}",
        String::from_utf8_lossy(&p1.stderr)
    );

    // Pass 2: prepend a poisoned ffprobe that exits 99 if invoked — idle sync must NOT invoke it!
    let poison_dir = tmp.path().join("poison-bin");
    std::fs::create_dir_all(&poison_dir).unwrap();
    let poison_ffprobe = poison_dir.join("ffprobe");
    std::fs::write(
        &poison_ffprobe,
        "#!/bin/sh\necho 'ffprobe invoked unexpectedly' >&2\nexit 99\n",
    )
    .unwrap();
    let mut p_perms = std::fs::metadata(&poison_ffprobe).unwrap().permissions();
    p_perms.set_mode(0o755);
    std::fs::set_permissions(&poison_ffprobe, p_perms).unwrap();

    let orig_path = std::env::var("PATH").unwrap_or_default();
    let p2 = Command::new(eidx)
        .env("EIDX_SEMANTIC", "0")
        .env("EIDX_RERANK", "0")
        .env("PATH", format!("{}:{orig_path}", poison_dir.display()))
        .args([
            "--catalog",
            catalog_path.to_str().unwrap(),
            "--clipstral-cmd",
            &cmd_str,
            "--json",
            "sync",
        ])
        .output()
        .unwrap();
    assert!(
        p2.status.success(),
        "idle sync failed: {}",
        String::from_utf8_lossy(&p2.stderr)
    );
    let rep: serde_json::Value = serde_json::from_slice(&p2.stdout).unwrap();
    assert_eq!(rep[0]["updated"], 0);
    assert_eq!(rep[0]["skipped"], 1);
    assert_eq!(rep[0]["errors"].as_array().unwrap().len(), 0);
}

#[test]
fn v5_people_backfill_is_readonly_safe_and_reuses_all_completed_stages() {
    use everyindex::catalog::{CatalogError, SearchQuery};
    use everyindex::connector::SourceKind;
    use everyindex::interpreter::TextEmbeddingInterpreter;
    use rusqlite::Connection;
    struct Text(Arc<AtomicUsize>);
    impl TextEmbeddingInterpreter for Text {
        fn name(&self) -> &str {
            "counting-text"
        }
        fn version(&self) -> &str {
            "1"
        }
        fn embed_documents(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, InterpreterError> {
            self.0.fetch_add(texts.len(), Ordering::SeqCst);
            texts.iter().map(|s| self.embed_query(s)).collect()
        }
        fn embed_query(&self, _: &str) -> Result<Vec<f32>, InterpreterError> {
            let mut v = vec![0.; self.dimension()];
            v[0] = 1.;
            Ok(v)
        }
    }
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("catalog.sqlite");
    let mail = tmp.path().join("Mail");
    let media = mail.join("Attachments/1");
    std::fs::create_dir_all(&media).unwrap();
    std::fs::write(
        mail.join("1.eml"),
        "From: Alex Rivera <a@example.test>\nSubject: Crocus\n\nDelivery",
    )
    .unwrap();
    std::fs::write(
        mail.join("2.partial.emlx"),
        "From: Alex Rivera <a@example.test>\nSubject: Stub\n\n",
    )
    .unwrap();
    generate_silent_video_mp4(&media.join("clip.mp4"));
    generate_wav(&media.join("note.wav"));
    let counters: [Arc<AtomicUsize>; 4] = Default::default();
    let [ocr, speech, visual, text] = counters.clone();
    let suite = InterpreterSuite::new(
        Box::new(CountingEmptyOcr {
            calls: ocr,
            version: "1".into(),
        }),
        Box::new(PdftotextInterpreter::new()),
    )
    .with_visual(Box::new(CountingVisual {
        calls: visual,
        version: "1".into(),
    }))
    .with_speech(Box::new(CountingSpeech {
        calls: speech,
        version: "1".into(),
        spans: vec![],
    }))
    .with_text_embedding(Box::new(Text(text)));
    let mut cat = Catalog::open(&path).unwrap();
    cat.register_source(SourceKind::AppleMail, mail.to_str().unwrap(), Some("mail"))
        .unwrap();
    let report = cat.sync_source("mail", &suite).unwrap();
    assert!(report.errors.is_empty(), "{report:?}");
    let counts = || counters.each_ref().map(|n| n.load(Ordering::SeqCst));
    let initial = counts();
    assert!(initial.iter().all(|n| *n > 0), "{initial:?}");
    let stats = cat.stats().unwrap();
    drop(cat);
    // Strip only the additive v6 tables to leave a populated v5 Catalog.
    Connection::open(&path)
        .unwrap()
        .execute_batch(
            "DROP TABLE participant_words; DROP TABLE item_participants;
         DROP TABLE participant_coverage; PRAGMA user_version=5;",
        )
        .unwrap();
    let query = SearchQuery::new("").with_from("Alex");
    let ro = Catalog::open_readonly(&path).unwrap();
    assert_eq!(ro.search(&SearchQuery::new("Delivery")).unwrap().len(), 1);
    assert!(matches!(
        ro.search(&query),
        Err(CatalogError::PeopleSyncRequired)
    ));
    assert_eq!(ro.stats().unwrap().schema_version, 5);
    drop(ro);
    let mut upgraded = Catalog::open(&path).unwrap();
    assert_eq!(
        upgraded.stats().unwrap().schema_version,
        everyindex::catalog::CURRENT_SCHEMA_VERSION
    );
    assert!(matches!(
        upgraded.search(&query),
        Err(CatalogError::PeopleSyncRequired)
    ));
    let report = upgraded.sync_source("mail", &suite).unwrap();
    assert_eq!((report.skipped, report.updated), (4, 0), "{report:?}");
    assert_eq!(upgraded.search(&query).unwrap().len(), 4);
    assert_eq!(upgraded.stats().unwrap().embeddings, stats.embeddings);
    assert_eq!(counts(), initial);
    // Dense and visual queries must apply the same participant predicate.
    upgraded.set_text_interpreter(Some(Box::new(Text(counters[3].clone()))));
    upgraded.set_visual_interpreter(Some(Box::new(CountingVisual {
        version: "1".into(),
        calls: counters[2].clone(),
    })));
    assert!(
        !upgraded
            .search(&SearchQuery::new("unrelated").with_from("Alex"))
            .unwrap()
            .is_empty()
    );
    assert!(
        upgraded
            .search(&SearchQuery::new("unrelated").with_from("Jo"))
            .unwrap()
            .is_empty()
    );
}
