use organize_everything::catalog::Catalog;
use organize_everything::interpreter::{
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

    fn transcribe_audio(&self, _audio_path: &Path) -> Result<Vec<TranscriptSpan>, InterpreterError> {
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
    assert_eq!(rep3.updated, 1, "only silent_clip.mp4 had visual vectors replaced");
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
