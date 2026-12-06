use organize_everything::catalog::{Catalog, PeekRequest, PeekView, SearchQuery};
use organize_everything::connector::{ItemMediaKind, LocalFolderConnector};
use organize_everything::interpreter::{
    CLIPSTRAL_EMBEDDING_DIM, InterpreterError, InterpreterSuite, OcrInterpreter,
    PdftotextInterpreter, VisualEmbeddingInterpreter,
};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tempfile::TempDir;

struct EmptyOcr;

impl OcrInterpreter for EmptyOcr {
    fn name(&self) -> &str {
        "empty_ocr"
    }

    fn version(&self) -> &str {
        "test-1"
    }

    fn extract_text(&self, _path: &Path) -> Result<String, InterpreterError> {
        Ok(String::new())
    }
}

/// Generates a real tiny 3-scene MP4 (6s total: 0-2s red, 2-4s blue, 4-6s green) using ffmpeg.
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
            "-movflags",
            "+faststart",
        ])
        .arg(dest)
        .status()
        .expect("ffmpeg must be installed to generate video fixtures");
    assert!(
        status.success(),
        "ffmpeg failed to generate multi-scene mp4"
    );
}

/// Generates a real tiny 65-second MP4 (64x64 @ 1fps) to verify default 30s / <=60s Clipstral slicing.
fn generate_long_mp4(dest: &Path, duration_secs: u32) {
    let input = format!("color=c=navy:s=64x64:r=1:d={duration_secs}");
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            &input,
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ])
        .arg(dest)
        .status()
        .expect("ffmpeg must be installed to generate video fixtures");
    assert!(status.success(), "ffmpeg failed to generate long mp4");
}

#[test]
fn video_discovery_and_bounded_segment_slicing_persists_timestamps_in_place() {
    // 1. LocalFolderConnector discovers all required video extensions as ItemMediaKind::Video.
    for ext in ["mov", "mp4", "m4v", "mkv", "webm", "MP4", "MOV"] {
        let p = format!("clip.{ext}");
        assert_eq!(
            LocalFolderConnector::classify_extension(Path::new(&p)),
            Some(ItemMediaKind::Video),
            "expected .{ext} to be classified as Video"
        );
    }

    let tmp = TempDir::new().unwrap();
    let catalog_dir = tmp.path().join("catalog");
    let catalog_path = catalog_dir.join("catalog.sqlite");
    let source_dir = tmp.path().join("Recordings");
    std::fs::create_dir_all(&source_dir).unwrap();

    let long_video = source_dir.join("screen_recording.mp4");
    generate_long_mp4(&long_video, 65);

    let short_video = source_dir.join("scenes.mp4");
    generate_three_scene_mp4(&short_video);

    let suite = InterpreterSuite::new(Box::new(EmptyOcr), Box::new(PdftotextInterpreter::new()));
    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("recordings"))
        .unwrap();

    let report = catalog.sync_source("recordings", &suite).unwrap();
    assert_eq!(report.indexed, 2);
    assert!(
        report.errors.is_empty(),
        "unexpected errors: {:?}",
        report.errors
    );

    // ADR 0002: no copied videos or extracted frames left in the catalog directory.
    let catalog_files: Vec<String> = std::fs::read_dir(&catalog_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        catalog_files
            .iter()
            .all(|f| f.starts_with("catalog.sqlite")),
        "catalog dir should contain only sqlite files, found: {catalog_files:?}"
    );

    // Default 15s window slices a 65s video into 5 bounded Segments (each <= 60s Clipstral envelope).
    let long_locator = std::fs::canonicalize(&long_video)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let long_segments = catalog.list_segments(&long_locator).unwrap();
    assert_eq!(
        long_segments.len(),
        5,
        "65s video at 15s window -> 5 segments: {long_segments:?}"
    );
    assert_eq!(long_segments[0].segment_index, 0);
    assert_eq!(long_segments[0].start_ms, 0);
    assert_eq!(long_segments[0].end_ms, 15_000);
    assert_eq!(long_segments[1].segment_index, 1);
    assert_eq!(long_segments[1].start_ms, 15_000);
    assert_eq!(long_segments[1].end_ms, 30_000);
    assert_eq!(long_segments[4].segment_index, 4);
    assert_eq!(long_segments[4].start_ms, 60_000);
    assert!(
        long_segments[4].end_ms >= 64_000 && long_segments[4].end_ms <= 66_000,
        "final segment end_ms should match ~65s duration, got {}",
        long_segments[4].end_ms
    );
    for seg in &long_segments {
        assert!(
            seg.end_ms - seg.start_ms <= 60_000,
            "every segment must stay within Clipstral <=60s window"
        );
    }

    // Short 6s video stays a single bounded Segment [0, ~6000].
    let short_locator = std::fs::canonicalize(&short_video)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let short_segments = catalog.list_segments(&short_locator).unwrap();
    assert_eq!(short_segments.len(), 1);
    assert_eq!(short_segments[0].segment_index, 0);
    assert_eq!(short_segments[0].start_ms, 0);
    assert!(short_segments[0].end_ms >= 5_500 && short_segments[0].end_ms <= 6_500);
}

struct MapOcr {
    entries: HashMap<String, String>,
}

impl MapOcr {
    fn new(pairs: &[(&str, &str)]) -> Self {
        Self {
            entries: pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        }
    }
}

impl OcrInterpreter for MapOcr {
    fn name(&self) -> &str {
        "map_ocr"
    }

    fn version(&self) -> &str {
        "test-1"
    }

    fn extract_text(&self, path: &Path) -> Result<String, InterpreterError> {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        Ok(self.entries.get(name).cloned().unwrap_or_default())
    }
}

/// Generates a real 64x64 solid-color PNG using ffmpeg.
fn generate_color_png(dest: &Path, color: &str) {
    let input = format!("color=c={color}:s=64x64:d=0.1");
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            &input,
            "-frames:v",
            "1",
        ])
        .arg(dest)
        .status()
        .expect("ffmpeg must be installed");
    assert!(status.success(), "ffmpeg failed to generate {color} png");
}

/// Reads the 1x1 average RGB color of an image file via ffmpeg so the stub visual interpreter
/// genuinely inspects the real frames extracted from ffmpeg-generated videos and PNGs.
fn average_rgb(path: &Path) -> [f32; 3] {
    let output = Command::new("ffmpeg")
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
            "-",
        ])
        .output()
        .expect("ffmpeg must be installed");
    assert!(
        output.status.success() && output.stdout.len() >= 3,
        "failed to probe RGB for {}: {}",
        path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    [
        output.stdout[0] as f32 / 255.0,
        output.stdout[1] as f32 / 255.0,
        output.stdout[2] as f32 / 255.0,
    ]
}

fn color_axis_vector(rgb: [f32; 3]) -> Vec<f32> {
    let mut vec = vec![0.0f32; CLIPSTRAL_EMBEDDING_DIM];
    // Map dominant RGB channel cleanly onto orthogonal unit axes so unrelated colors have ~0 cosine.
    if rgb[0] >= rgb[1] && rgb[0] >= rgb[2] {
        vec[0] = 1.0;
    } else if rgb[1] >= rgb[0] && rgb[1] >= rgb[2] {
        vec[1] = 1.0;
    } else {
        vec[2] = 1.0;
    }
    vec
}

#[derive(Clone)]
struct StubColorVisualInterpreter {
    image_calls: Arc<AtomicUsize>,
    video_calls: Arc<AtomicUsize>,
    observed_frame_counts: Arc<Mutex<Vec<usize>>>,
    observed_frame_dirs: Arc<Mutex<Vec<PathBuf>>>,
}

impl StubColorVisualInterpreter {
    fn new() -> Self {
        Self {
            image_calls: Arc::new(AtomicUsize::new(0)),
            video_calls: Arc::new(AtomicUsize::new(0)),
            observed_frame_counts: Arc::new(Mutex::new(Vec::new())),
            observed_frame_dirs: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl VisualEmbeddingInterpreter for StubColorVisualInterpreter {
    fn name(&self) -> &str {
        "stub_clipstral_color"
    }

    fn version(&self) -> &str {
        "test-1"
    }

    fn embed_text(&self, text: &str) -> Result<Vec<f32>, InterpreterError> {
        let lower = text.to_ascii_lowercase();
        let mut vec = vec![0.0f32; CLIPSTRAL_EMBEDDING_DIM];
        if lower.contains("red") || lower.contains("crimson") {
            vec[0] = 1.0;
        }
        if lower.contains("green") || lower.contains("emerald") {
            vec[1] = 1.0;
        }
        if lower.contains("blue") || lower.contains("azure") {
            vec[2] = 1.0;
        }
        if vec[0] == 0.0 && vec[1] == 0.0 && vec[2] == 0.0 {
            // Unrelated concept axis so orthogonal queries yield 0 similarity with color media.
            vec[3] = 1.0;
        }
        Ok(vec)
    }

    fn embed_image(&self, path: &Path) -> Result<Vec<f32>, InterpreterError> {
        self.image_calls.fetch_add(1, Ordering::SeqCst);
        Ok(color_axis_vector(average_rgb(path)))
    }

    fn embed_video_frames(&self, frame_paths: &[PathBuf]) -> Result<Vec<f32>, InterpreterError> {
        self.video_calls.fetch_add(1, Ordering::SeqCst);
        self.observed_frame_counts
            .lock()
            .unwrap()
            .push(frame_paths.len());
        if let Some(first) = frame_paths.first()
            && let Some(parent) = first.parent()
        {
            self.observed_frame_dirs
                .lock()
                .unwrap()
                .push(parent.to_path_buf());
        }
        let mut sum = [0.0f32; 3];
        for p in frame_paths {
            let rgb = average_rgb(p);
            sum[0] += rgb[0];
            sum[1] += rgb[1];
            sum[2] += rgb[2];
        }
        let n = frame_paths.len().max(1) as f32;
        Ok(color_axis_vector([sum[0] / n, sum[1] / n, sum[2] / n]))
    }
}

#[test]
fn hybrid_rrf_visual_video_segment_search_and_reference_image_similarity() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Media");
    std::fs::create_dir_all(&source_dir).unwrap();

    // Multi-scene video: 0-2s red, 2-4s blue, 4-6s green.
    let video_path = source_dir.join("demo_recording.mp4");
    generate_three_scene_mp4(&video_path);

    // Visually distinct PNGs.
    let red_img = source_dir.join("red_alert.png");
    let blue_img = source_dir.join("blue_canary.png");
    generate_color_png(&red_img, "red");
    generate_color_png(&blue_img, "blue");

    // Text doc with lexical match only ("canary").
    let note_path = source_dir.join("canary_notes.md");
    std::fs::write(
        &note_path,
        "Incident log: canary deployment paused for review.",
    )
    .unwrap();

    // Reference query image outside the indexed source (solid green).
    let ref_green_img = tmp.path().join("query_green.png");
    generate_color_png(&ref_green_img, "green");

    let ocr = MapOcr::new(&[
        ("red_alert.png", "System status nominal"),
        ("blue_canary.png", "Dashboard showing failed canary cluster"),
    ]);
    let visual = StubColorVisualInterpreter::new();

    // Slice the 6s video into 2s bounded Segments so each color scene aligns cleanly to one Segment.
    let suite = InterpreterSuite::new(Box::new(ocr), Box::new(PdftotextInterpreter::new()))
        .with_visual(Box::new(visual.clone()))
        .with_video_segment_window_ms(2_000);

    let mut catalog = Catalog::open(&catalog_path)
        .unwrap()
        .with_visual_interpreter(Box::new(visual.clone()));
    catalog
        .register_local_source(&source_dir, Some("media"))
        .unwrap();

    let report = catalog.sync_source("media", &suite).unwrap();
    assert_eq!(report.indexed, 4);
    assert!(
        report.errors.is_empty(),
        "unexpected sync errors: {:?}",
        report.errors
    );

    // 2 images + 3 video segments embedded.
    assert_eq!(visual.image_calls.load(Ordering::SeqCst), 2);
    assert_eq!(visual.video_calls.load(Ordering::SeqCst), 3);

    // Each segment sampled 1..=16 frames, and every temporary frame directory was cleaned up (ADR 0002).
    let counts = visual.observed_frame_counts.lock().unwrap().clone();
    assert_eq!(counts.len(), 3);
    for c in &counts {
        assert!(
            (1..=16).contains(c),
            "expected 1..=16 sampled frames, got {c}"
        );
    }
    for dir in visual.observed_frame_dirs.lock().unwrap().iter() {
        assert!(
            !dir.exists(),
            "temporary frame directory must be cleaned up after embedding: {}",
            dir.display()
        );
    }

    // Re-sync unchanged files skips without redundant visual embedding calls.
    let resync = catalog.sync_source("media", &suite).unwrap();
    assert_eq!(resync.skipped, 4);
    assert_eq!(visual.image_calls.load(Ordering::SeqCst), 2);
    assert_eq!(visual.video_calls.load(Ordering::SeqCst), 3);

    // 1. Natural-language visual query retrieves matching image AND exact video Segment (0-2000ms).
    let red_matches = catalog.search(&SearchQuery::new("crimson")).unwrap();
    assert_eq!(
        red_matches.len(),
        2,
        "expected red image + red video segment, got: {red_matches:?}"
    );
    let red_seg = red_matches
        .iter()
        .find(|m| m.media_kind == ItemMediaKind::Video)
        .expect("expected red video segment match");
    assert_eq!(red_seg.segment_index, Some(0));
    assert_eq!(red_seg.start_ms, Some(0));
    assert_eq!(red_seg.end_ms, Some(2_000));
    assert!(
        red_seg.locator.ends_with("#0-2000"),
        "got locator {}",
        red_seg.locator
    );

    // 2. Hybrid RRF: "blue canary" matches blue_canary.png on BOTH lexical (OCR) + visual (blue),
    //    canary_notes.md on lexical only, and demo_recording.mp4#2000-4000 on visual only.
    //    RRF must rank the dual-signal hybrid match #1!
    let hybrid = catalog.search(&SearchQuery::new("blue canary")).unwrap();
    assert_eq!(
        hybrid.len(),
        3,
        "expected 3 hybrid/lexical/visual matches, got: {hybrid:?}"
    );
    assert_eq!(hybrid[0].relative_path, "blue_canary.png");
    assert_eq!(hybrid[0].interpretation_kind, "hybrid");
    assert!(
        hybrid.iter().any(|m| m.relative_path == "canary_notes.md"),
        "expected lexical-only markdown hit in unified search"
    );
    let blue_seg = hybrid
        .iter()
        .find(|m| m.media_kind == ItemMediaKind::Video)
        .expect("expected blue video segment hit in unified search");
    assert_eq!(blue_seg.segment_index, Some(1));
    assert_eq!(blue_seg.start_ms, Some(2_000));
    assert_eq!(blue_seg.end_ms, Some(4_000));

    // 3. Reference-image search with a green PNG finds the green video Segment (4000-6000ms).
    let green_matches = catalog
        .search(&SearchQuery::from_image(&ref_green_img))
        .unwrap();
    assert_eq!(
        green_matches.len(),
        1,
        "expected only green video segment to match green reference image, got: {green_matches:?}"
    );
    assert_eq!(green_matches[0].media_kind, ItemMediaKind::Video);
    assert_eq!(green_matches[0].segment_index, Some(2));
    assert_eq!(green_matches[0].start_ms, Some(4_000));
    assert_eq!(green_matches[0].end_ms, Some(6_000));
    assert!(green_matches[0].locator.ends_with("#4000-6000"));
    assert!(green_matches[0].score > 0.9);

    // 4. Removing the video and syncing marks it stale and excludes its Segments from visual search.
    std::fs::remove_file(&video_path).unwrap();
    let stale_report = catalog.sync_source("media", &suite).unwrap();
    assert_eq!(stale_report.marked_stale, 1);
    assert!(
        catalog
            .search(&SearchQuery::from_image(&ref_green_img))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn peek_on_video_segment_returns_bounded_representative_keyframe_and_timestamp_locator() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Clips");
    std::fs::create_dir_all(&source_dir).unwrap();

    // Generate a 6s 3-scene video (0-2s red, 2-4s blue, 4-6s green) at 320x240 so downscaling is exercised.
    let video_path = source_dir.join("walkthrough.mp4");
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=red:s=320x240:r=8:d=2",
            "-f",
            "lavfi",
            "-i",
            "color=c=blue:s=320x240:r=8:d=2",
            "-f",
            "lavfi",
            "-i",
            "color=c=green:s=320x240:r=8:d=2",
            "-filter_complex",
            "[0:v][1:v][2:v]concat=n=3:v=1:a=0[v]",
            "-map",
            "[v]",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ])
        .arg(&video_path)
        .status()
        .unwrap();
    assert!(status.success());

    let visual = StubColorVisualInterpreter::new();
    let suite = InterpreterSuite::new(Box::new(EmptyOcr), Box::new(PdftotextInterpreter::new()))
        .with_visual(Box::new(visual.clone()))
        .with_video_segment_window_ms(2_000);

    let mut catalog = Catalog::open(&catalog_path)
        .unwrap()
        .with_visual_interpreter(Box::new(visual));
    catalog
        .register_local_source(&source_dir, Some("clips"))
        .unwrap();
    catalog.sync_source("clips", &suite).unwrap();

    // Search for the blue scene (segment 1: 2000-4000ms) -> get Match locator.
    let matches = catalog.search(&SearchQuery::new("blue")).unwrap();
    assert_eq!(matches.len(), 1);
    let m = &matches[0];
    let seg_id = m.segment_id.expect("expected segment_id on video match");
    assert!(m.locator.ends_with("#2000-4000"));

    // 1. Peek using locator#start_ms-end_ms with PeekView::Keyframe and max_dim=160.
    let peek_by_locator = catalog
        .peek(
            &PeekRequest::new(&m.locator)
                .with_view(PeekView::Keyframe)
                .with_keyframe_max_dim(160),
        )
        .unwrap();
    assert_eq!(peek_by_locator.media_kind, ItemMediaKind::Video);
    let seg = peek_by_locator
        .segment
        .as_ref()
        .expect("expected PeekSegment metadata");
    assert_eq!(seg.id, seg_id);
    assert_eq!(seg.segment_index, 1);
    assert_eq!(seg.start_ms, 2_000);
    assert_eq!(seg.end_ms, 4_000);
    assert_eq!(seg.timestamp_locator, m.locator);

    let kf = peek_by_locator
        .keyframe
        .as_ref()
        .expect("expected bounded keyframe");
    assert_eq!(kf.timestamp_ms, 3_000, "midpoint of [2000, 4000] is 3000ms");
    assert_eq!(kf.mime_type, "image/jpeg");
    assert!(
        kf.width > 0 && kf.width <= 160,
        "width {} exceeded bound 160",
        kf.width
    );
    assert!(
        kf.height > 0 && kf.height <= 160,
        "height {} exceeded bound 160",
        kf.height
    );
    assert!(kf.byte_len > 100, "keyframe JPEG should be non-trivial");
    assert!(
        kf.byte_len < peek_by_locator.size_bytes as usize || kf.byte_len < 64 * 1024,
        "keyframe must be a bounded preview, not the raw video"
    );
    assert!(
        kf.data_base64.starts_with("/9j/"),
        "JPEG base64 must start with SOI marker /9j/ (0xFF 0xD8 0xFF)"
    );

    // 2. Peek using raw item locator + explicit segment_id also resolves the exact Segment.
    let raw_locator = std::fs::canonicalize(&video_path)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let peek_by_seg_id = catalog
        .peek(
            &PeekRequest::new(&raw_locator)
                .with_segment_id(seg_id)
                .with_keyframe(),
        )
        .unwrap();
    assert_eq!(peek_by_seg_id.segment.as_ref().unwrap().id, seg_id);
    assert!(peek_by_seg_id.keyframe.is_some());

    // 3. Peek WITHOUT requesting PeekView::Keyframe returns segment metadata without image bytes.
    let metadata_only = catalog.peek(&PeekRequest::new(&m.locator)).unwrap();
    assert_eq!(metadata_only.segment.as_ref().unwrap().id, seg_id);
    assert!(metadata_only.keyframe.is_none());
}

struct ColorScreenOcr {
    version: String,
    blue_text: String,
    green_text: String,
    calls: Arc<AtomicUsize>,
}

impl OcrInterpreter for ColorScreenOcr {
    fn name(&self) -> &str {
        "color_screen_ocr"
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn extract_text(&self, path: &Path) -> Result<String, InterpreterError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let rgb = average_rgb(path);
        if rgb[0] >= rgb[1] && rgb[0] >= rgb[2] {
            // Red segment has no on-screen text -> empty string must be gracefully ignored.
            Ok(String::new())
        } else if rgb[2] >= rgb[0] && rgb[2] >= rgb[1] {
            Ok(self.blue_text.clone())
        } else {
            Ok(self.green_text.clone())
        }
    }
}

struct StaticSpeechStub {
    calls: Arc<AtomicUsize>,
}

impl organize_everything::interpreter::SpeechInterpreter for StaticSpeechStub {
    fn name(&self) -> &str {
        "stub_speech"
    }

    fn version(&self) -> &str {
        "1"
    }

    fn transcribe_audio(
        &self,
        _audio_path: &Path,
    ) -> Result<Vec<organize_everything::interpreter::TranscriptSpan>, InterpreterError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(vec![organize_everything::interpreter::TranscriptSpan {
            start_ms: 2_200,
            end_ms: 3_600,
            text: "spoken explanation during blue screen".to_string(),
        }])
    }
}

#[test]
fn video_keyframe_ocr_indexes_segment_coordinates_ignores_empty_and_preserves_transcripts() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Recordings");
    std::fs::create_dir_all(&source_dir).unwrap();

    // 6-second 3-scene video WITH an audio track (0-2s red, 2-4s blue, 4-6s green).
    let video_path = source_dir.join("screen_demo.mp4");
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
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:duration=6",
            "-filter_complex",
            "[0:v][1:v][2:v]concat=n=3:v=1:a=0[v]",
            "-map",
            "[v]",
            "-map",
            "3:a",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-movflags",
            "+faststart",
        ])
        .arg(&video_path)
        .status()
        .unwrap();
    assert!(
        status.success(),
        "ffmpeg failed to generate video with audio"
    );

    let ocr_v1_calls = Arc::new(AtomicUsize::new(0));
    let speech_calls = Arc::new(AtomicUsize::new(0));
    let suite_v1 = InterpreterSuite::new(
        Box::new(ColorScreenOcr {
            version: "1".to_string(),
            blue_text: "TERMINAL_ERROR_9091 deployment aborted".to_string(),
            green_text: "DEPLOYMENT_HEALTHY_200".to_string(),
            calls: Arc::clone(&ocr_v1_calls),
        }),
        Box::new(PdftotextInterpreter::new()),
    )
    .with_speech(Box::new(StaticSpeechStub {
        calls: Arc::clone(&speech_calls),
    }))
    .with_video_segment_window_ms(2_000);

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("recordings"))
        .unwrap();
    let report = catalog.sync_source("recordings", &suite_v1).unwrap();
    assert_eq!(report.indexed, 1);
    assert!(report.errors.is_empty(), "errors: {:?}", report.errors);
    assert_eq!(
        ocr_v1_calls.load(Ordering::SeqCst),
        3,
        "expected 1 OCR call per segment"
    );
    assert_eq!(speech_calls.load(Ordering::SeqCst), 1);

    // 1. On-screen OCR text resolves to exact (item_id, start_ms, end_ms) Segment coordinates!
    let err_matches = catalog
        .search(&SearchQuery::new("TERMINAL_ERROR_9091"))
        .unwrap();
    assert_eq!(err_matches.len(), 1, "matches: {err_matches:?}");
    assert_eq!(err_matches[0].media_kind, ItemMediaKind::Video);
    assert_eq!(err_matches[0].interpretation_kind, "ocr");
    assert_eq!(err_matches[0].segment_index, Some(1));
    assert_eq!(err_matches[0].start_ms, Some(2_000));
    assert_eq!(err_matches[0].end_ms, Some(4_000));
    assert!(err_matches[0].locator.ends_with("#2000-4000"));

    let ok_matches = catalog
        .search(&SearchQuery::new("DEPLOYMENT_HEALTHY_200"))
        .unwrap();
    assert_eq!(ok_matches.len(), 1);
    assert_eq!(ok_matches[0].segment_index, Some(2));
    assert_eq!(ok_matches[0].start_ms, Some(4_000));
    assert_eq!(ok_matches[0].end_ms, Some(6_000));

    // 2. Empty OCR on segment 0 (red) produces zero OCR rows (gracefully ignored).
    let raw_locator = std::fs::canonicalize(&video_path)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let seg0_ocr_peek = catalog
        .peek(&PeekRequest::metadata_only(format!("{raw_locator}#0-2000")).with_ocr())
        .unwrap();
    assert!(
        seg0_ocr_peek.excerpts.is_empty(),
        "empty OCR segment should have zero OCR excerpts: {:?}",
        seg0_ocr_peek.excerpts
    );

    // 3. Spoken transcript on segment 1 coexists cleanly with segment OCR!
    let speech_hits = catalog
        .search(&SearchQuery::new("spoken explanation"))
        .unwrap();
    assert_eq!(speech_hits.len(), 1);
    assert_eq!(speech_hits[0].interpretation_kind, "transcript");
    assert_eq!(speech_hits[0].segment_index, Some(1));

    // 4. Upgrading ONLY OCR to v2 selectively backfills video segment OCR WITHOUT re-running speech
    //    and WITHOUT wiping existing segment transcript rows!
    let ocr_v2_calls = Arc::new(AtomicUsize::new(0));
    let suite_v2 = InterpreterSuite::new(
        Box::new(ColorScreenOcr {
            version: "2".to_string(),
            blue_text: "TERMINAL_ERROR_9092_UPGRADED".to_string(),
            green_text: "DEPLOYMENT_HEALTHY_200_V2".to_string(),
            calls: Arc::clone(&ocr_v2_calls),
        }),
        Box::new(PdftotextInterpreter::new()),
    )
    .with_speech(Box::new(StaticSpeechStub {
        calls: Arc::clone(&speech_calls),
    }))
    .with_video_segment_window_ms(2_000);

    let r2 = catalog.sync_source("recordings", &suite_v2).unwrap();
    assert_eq!(
        r2.updated, 1,
        "upgraded OCR should selectively update video: {r2:?}"
    );
    assert_eq!(ocr_v2_calls.load(Ordering::SeqCst), 3);
    assert_eq!(
        speech_calls.load(Ordering::SeqCst),
        1,
        "speech interpreter must NOT be re-run when only OCR version upgraded"
    );

    // New OCR text is searchable, old OCR text is gone, AND transcript is still intact!
    assert!(
        catalog
            .search(&SearchQuery::new("TERMINAL_ERROR_9091"))
            .unwrap()
            .is_empty()
    );
    let upgraded_hits = catalog
        .search(&SearchQuery::new("TERMINAL_ERROR_9092_UPGRADED"))
        .unwrap();
    assert_eq!(upgraded_hits.len(), 1);
    assert_eq!(upgraded_hits[0].segment_index, Some(1));

    let seg1_peek = catalog
        .peek(
            &PeekRequest::metadata_only(format!("{raw_locator}#2000-4000"))
                .with_ocr()
                .with_transcript(),
        )
        .unwrap();
    assert_eq!(seg1_peek.excerpts.len(), 1);
    assert_eq!(seg1_peek.excerpts[0].kind, "ocr");
    assert!(
        seg1_peek.excerpts[0]
            .text
            .contains("TERMINAL_ERROR_9092_UPGRADED")
    );
    assert!(
        seg1_peek
            .transcript
            .as_ref()
            .is_some_and(|t| t.text.contains("spoken explanation")),
        "existing segment transcript must survive OCR upgrade: {seg1_peek:?}"
    );
}

#[test]
fn audio_only_mp4_syncs_cleanly_without_video_stream_errors() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Downloads");
    std::fs::create_dir_all(&source_dir).unwrap();

    // Generate an audio-only .mp4 container (no video stream, matching Telegram Desktop voice/podcast exports).
    let audio_mp4 = source_dir.join("podcast_audio_only.mp4");
    let status = std::process::Command::new("ffmpeg")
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
        .arg(&audio_mp4)
        .status()
        .unwrap();
    assert!(status.success(), "ffmpeg failed to generate audio-only mp4");

    let suite = InterpreterSuite::native()
        .with_visual(Box::new(StubColorVisualInterpreter::new()))
        .with_video_segment_window_ms(2_000);

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("downloads"))
        .unwrap();
    let report = catalog.sync_source("downloads", &suite).unwrap();
    assert_eq!(report.indexed, 1);
    assert!(
        report.errors.is_empty(),
        "audio-only mp4 should sync cleanly with zero errors, got: {:?}",
        report.errors
    );
}

struct ControlledHybridVisual;

impl VisualEmbeddingInterpreter for ControlledHybridVisual {
    fn name(&self) -> &str {
        "controlled-hybrid-visual"
    }
    fn version(&self) -> &str {
        "v1"
    }
    fn embed_text(&self, text: &str) -> Result<Vec<f32>, InterpreterError> {
        let lower = text.to_lowercase();
        let mut v = vec![0.0_f32; CLIPSTRAL_EMBEDDING_DIM];
        if lower.contains("nonsense") {
            // Low cosine similarity (~0.10) against every indexed image -> below 0.18 default floor.
            v[0] = 0.10;
            v[1] = (1.0_f32 - 0.10_f32 * 0.10_f32).sqrt();
        } else if lower.contains("sunset") {
            // Strong cosine similarity (~0.90) against sunset/dashboard images -> above 0.18 floor.
            v[0] = 0.90;
            v[1] = (1.0_f32 - 0.90_f32 * 0.90_f32).sqrt();
        } else {
            // Moderate visual hit (~0.35) so hybrid RRF tests exact-AND text vs OR+visual.
            v[0] = 0.35;
            v[1] = (1.0_f32 - 0.35_f32 * 0.35_f32).sqrt();
        }
        Ok(v)
    }
    fn embed_image(&self, path: &Path) -> Result<Vec<f32>, InterpreterError> {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        let mut v = vec![0.0_f32; CLIPSTRAL_EMBEDDING_DIM];
        if name.contains("similar_b") {
            v[0] = 0.98;
            v[2] = (1.0_f32 - 0.98_f32 * 0.98_f32).sqrt();
        } else {
            v[0] = 1.0;
        }
        Ok(v)
    }
    fn embed_video_frames(&self, _frames: &[PathBuf]) -> Result<Vec<f32>, InterpreterError> {
        let mut v = vec![0.0_f32; CLIPSTRAL_EMBEDDING_DIM];
        v[0] = 1.0;
        Ok(v)
    }
}

struct FixedOcrForName;

impl organize_everything::interpreter::OcrInterpreter for FixedOcrForName {
    fn name(&self) -> &str {
        "fixed-ocr"
    }
    fn version(&self) -> &str {
        "v1"
    }
    fn extract_text(&self, path: &Path) -> Result<String, InterpreterError> {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_lowercase();
        if name.contains("dashboard") {
            // Matches ONLY one incidental word ("4821") from "Acme Invoice 4821".
            Ok("Weekly Goals 4821".to_string())
        } else {
            Ok(String::new())
        }
    }
}

#[test]
fn hybrid_rrf_visual_floor_and_image_exclude_self_behavior() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Corpus");
    std::fs::create_dir_all(&source_dir).unwrap();

    // Text-only doc matching ALL query terms ("Acme Invoice 4821")
    std::fs::write(
        source_dir.join("acme_invoice.txt"),
        "Acme Invoice 4821 total due $450.00",
    )
    .unwrap();
    // Screenshot matching only ONE stray term ("4821") + visual vector
    let dashboard_png = source_dir.join("dashboard.png");
    let similar_b_png = source_dir.join("similar_b.png");
    std::fs::write(&dashboard_png, b"fake-png-a").unwrap();
    std::fs::write(&similar_b_png, b"fake-png-b").unwrap();

    let suite = InterpreterSuite::new(
        Box::new(FixedOcrForName),
        Box::new(organize_everything::interpreter::PdftotextInterpreter),
    )
    .with_visual(Box::new(ControlledHybridVisual));

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("corpus"))
        .unwrap();
    let report = catalog.sync_source("corpus", &suite).unwrap();
    assert_eq!(report.indexed, 3);
    assert!(report.errors.is_empty());
    catalog.set_visual_interpreter(Some(Box::new(ControlledHybridVisual)));

    // 1. Exact-AND text-only document must outrank loose-OR + visual screenshot in hybrid RRF.
    let exact_hits = catalog
        .search(&SearchQuery::new("Acme Invoice 4821"))
        .unwrap();
    assert!(!exact_hits.is_empty());
    assert_eq!(
        exact_hits[0].relative_path, "acme_invoice.txt",
        "exact-AND text document must rank #1 over loose-OR + visual screenshot: {exact_hits:?}"
    );

    // 2. Default visual similarity floor (0.18) filters low-similarity (0.10) visual noise on negative queries.
    let neg_hits = catalog
        .search(&SearchQuery::new("nonsense unrelated query"))
        .unwrap();
    assert!(
        neg_hits.is_empty(),
        "default visual floor must reject 0.10-similarity filler: {neg_hits:?}"
    );
    // Explicitly lowering floor to 0.0 returns visual neighbors again.
    let relaxed_hits = catalog
        .search(&SearchQuery::new("nonsense unrelated query").with_min_visual_similarity(0.0))
        .unwrap();
    assert!(!relaxed_hits.is_empty());

    // 3. Strong visual query (0.90) still passes default floor cleanly.
    let vis_hits = catalog.search(&SearchQuery::new("orange sunset")).unwrap();
    assert!(!vis_hits.is_empty());

    // 4. Reference-image search excludes self by default, ranking nearest similar item #1.
    let sim_hits = catalog
        .search(&SearchQuery::from_image(&dashboard_png))
        .unwrap();
    assert!(!sim_hits.is_empty());
    assert_eq!(
        sim_hits[0].relative_path, "similar_b.png",
        "from_image must exclude self by default: {sim_hits:?}"
    );
    assert!(
        sim_hits.iter().all(|m| m.relative_path != "dashboard.png"),
        "self item must not appear when exclude_self=true: {sim_hits:?}"
    );

    // Explicitly opting into include_self (exclude_self=false) returns self at rank #1.
    let with_self = catalog
        .search(&SearchQuery::from_image(&dashboard_png).with_exclude_self(false))
        .unwrap();
    assert_eq!(with_self[0].relative_path, "dashboard.png");
}
