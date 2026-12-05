use organize_everything::catalog::{Catalog, PeekRequest, PeekView, SearchQuery};
use organize_everything::connector::{ItemMediaKind, LocalFolderConnector};
use organize_everything::interpreter::{
    InterpreterError, InterpreterSuite, OcrInterpreter, PdftotextInterpreter, SpeechInterpreter,
    TranscriptSpan, VideoSegmentSpec, align_transcript_to_segments,
};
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

/// Generates a real audio WAV file of `duration_secs` with a 440Hz sine tone using ffmpeg.
fn generate_sine_wav(dest: &Path, duration_secs: u32) {
    let input = format!("sine=frequency=440:sample_rate=16000:duration={duration_secs}");
    let status = Command::new("ffmpeg")
        .args(["-y", "-v", "error", "-f", "lavfi", "-i", &input, "-ac", "1"])
        .arg(dest)
        .status()
        .expect("ffmpeg must be installed to generate audio fixtures");
    assert!(status.success(), "ffmpeg failed to generate wav fixture");
}

/// Generates a real AAC-in-M4A audio file of `duration_secs` using ffmpeg.
fn generate_sine_m4a(dest: &Path, duration_secs: u32) {
    let input = format!("sine=frequency=440:sample_rate=16000:duration={duration_secs}");
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            &input,
            "-ac",
            "1",
            "-c:a",
            "aac",
        ])
        .arg(dest)
        .status()
        .expect("ffmpeg must be installed to generate m4a fixtures");
    assert!(status.success(), "ffmpeg failed to generate m4a fixture");
}

#[test]
fn audio_discovery_and_bounded_segment_slicing_persists_timestamps_in_place() {
    // 1. LocalFolderConnector classifies all required audio extensions as ItemMediaKind::Audio.
    for ext in ["wav", "mp3", "m4a", "aac", "flac", "ogg", "WAV", "M4A", "MP3"] {
        let p = format!("recording.{ext}");
        assert_eq!(
            LocalFolderConnector::classify_extension(Path::new(&p)),
            Some(ItemMediaKind::Audio),
            "expected .{ext} to be classified as Audio"
        );
    }

    let tmp = TempDir::new().unwrap();
    let catalog_dir = tmp.path().join("catalog");
    let catalog_path = catalog_dir.join("catalog.sqlite");
    let source_dir = tmp.path().join("VoiceMemos");
    std::fs::create_dir_all(&source_dir).unwrap();

    let long_wav = source_dir.join("standup_long.wav");
    generate_sine_wav(&long_wav, 65);

    let short_m4a = source_dir.join("quick_note.m4a");
    generate_sine_m4a(&short_m4a, 6);

    let suite = InterpreterSuite::new(Box::new(EmptyOcr), Box::new(PdftotextInterpreter::new()));
    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("memos"))
        .unwrap();

    let report = catalog.sync_source("memos", &suite).unwrap();
    assert_eq!(report.indexed, 2);
    assert!(
        report.errors.is_empty(),
        "unexpected sync errors: {:?}",
        report.errors
    );

    // ADR 0002: zero copied audio files inside the catalog directory.
    let catalog_files: Vec<String> = std::fs::read_dir(&catalog_dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        catalog_files.iter().all(|f| f.starts_with("catalog.sqlite")),
        "catalog dir should contain only sqlite files, found: {catalog_files:?}"
    );

    // 65s audio at default 30s window -> 3 bounded Segments (each <= 60s).
    let long_locator = std::fs::canonicalize(&long_wav)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let long_segments = catalog.list_segments(&long_locator).unwrap();
    assert_eq!(
        long_segments.len(),
        3,
        "65s audio at 30s window -> 3 segments: {long_segments:?}"
    );
    assert_eq!(long_segments[0].segment_index, 0);
    assert_eq!(long_segments[0].start_ms, 0);
    assert_eq!(long_segments[0].end_ms, 30_000);
    assert_eq!(long_segments[1].segment_index, 1);
    assert_eq!(long_segments[1].start_ms, 30_000);
    assert_eq!(long_segments[1].end_ms, 60_000);
    assert_eq!(long_segments[2].segment_index, 2);
    assert_eq!(long_segments[2].start_ms, 60_000);
    assert!(
        long_segments[2].end_ms >= 64_000 && long_segments[2].end_ms <= 66_000,
        "expected ~65s end_ms, got {}",
        long_segments[2].end_ms
    );

    // 6s m4a -> 1 bounded Segment [0, ~6000].
    let short_locator = std::fs::canonicalize(&short_m4a)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let short_segments = catalog.list_segments(&short_locator).unwrap();
    assert_eq!(short_segments.len(), 1);
    assert_eq!(short_segments[0].segment_index, 0);
    assert_eq!(short_segments[0].start_ms, 0);
    assert!(short_segments[0].end_ms >= 5_500 && short_segments[0].end_ms <= 6_500);
}

/// Generates a real 6s MP4 with video + 3-tone audio track (0-2s 440Hz, 2-4s 880Hz, 4-6s 1320Hz).
fn generate_three_tone_video_mp4(dest: &Path) {
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=navy:s=160x120:r=8:d=6",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=16000:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=880:sample_rate=16000:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=1320:sample_rate=16000:duration=2",
            "-filter_complex",
            "[1:a][2:a][3:a]concat=n=3:v=0:a=1[a]",
            "-map",
            "0:v",
            "-map",
            "[a]",
            "-pix_fmt",
            "yuv420p",
            "-c:a",
            "aac",
            "-movflags",
            "+faststart",
        ])
        .arg(dest)
        .status()
        .expect("ffmpeg must be installed to generate video+audio fixture");
    assert!(
        status.success(),
        "ffmpeg failed to generate 3-tone video fixture"
    );
}

/// Decodes a 16-bit mono PCM WAV file into `(sample_rate, samples)` to verify real audio extraction.
fn read_pcm16_wav(path: &Path) -> (u32, Vec<i16>) {
    let bytes = std::fs::read(path).expect("extracted wav must exist");
    assert!(
        bytes.len() > 44 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE",
        "expected valid RIFF/WAVE file at {}",
        path.display()
    );
    let sample_rate = u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]);
    // Locate the "data" subchunk (handles any extra metadata chunks ffmpeg emits).
    let mut pos = 12usize;
    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        pos += 8;
        if chunk_id == b"data" {
            let end = (pos + chunk_size).min(bytes.len());
            let mut samples = Vec::with_capacity((end - pos) / 2);
            for &pair in bytes[pos..end].as_chunks::<2>().0 {
                samples.push(i16::from_le_bytes(pair));
            }
            return (sample_rate, samples);
        }
        pos = pos.saturating_add(chunk_size + (chunk_size % 2));
    }
    panic!("no data chunk found in WAV {}", path.display());
}

/// Estimates dominant frequency in Hz via positive-going zero-crossings.
fn estimate_freq_hz(samples: &[i16], sample_rate: u32) -> f64 {
    if samples.len() < 2 {
        return 0.0;
    }
    let crossings = samples
        .windows(2)
        .filter(|w| w[0] <= 0 && w[1] > 0)
        .count();
    (crossings as f64) * (sample_rate as f64) / (samples.len() as f64)
}

#[derive(Clone)]
struct StubToneSpeechInterpreter {
    calls: Arc<AtomicUsize>,
    observed_dirs: Arc<Mutex<Vec<PathBuf>>>,
}

impl StubToneSpeechInterpreter {
    fn new() -> Self {
        Self {
            calls: Arc::new(AtomicUsize::new(0)),
            observed_dirs: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl SpeechInterpreter for StubToneSpeechInterpreter {
    fn name(&self) -> &str {
        "stub_tone_speech"
    }

    fn version(&self) -> &str {
        "test-1"
    }

    fn transcribe_audio(&self, audio_path: &Path) -> Result<Vec<TranscriptSpan>, InterpreterError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if let Some(parent) = audio_path.parent() {
            self.observed_dirs
                .lock()
                .unwrap()
                .push(parent.to_path_buf());
        }

        let (sample_rate, samples) = read_pcm16_wav(audio_path);
        assert_eq!(sample_rate, 16_000, "expected 16kHz extracted PCM WAV");

        let chunk_samples = (sample_rate as usize) * 2;
        let mut spans = Vec::new();
        for (idx, chunk) in samples.chunks(chunk_samples).enumerate() {
            if chunk.len() < (sample_rate as usize) / 2 {
                continue;
            }
            let freq = estimate_freq_hz(chunk, sample_rate);
            let start_ms = (idx as i64) * 2_000 + 150;
            let end_ms = ((idx + 1) as i64) * 2_000 - 150;
            if (freq - 440.0).abs() < 100.0 {
                spans.push(TranscriptSpan {
                    start_ms,
                    end_ms: start_ms + 700,
                    text: "Welcome to the quarterly".to_string(),
                });
                spans.push(TranscriptSpan {
                    start_ms: start_ms + 750,
                    end_ms,
                    text: "architecture review session".to_string(),
                });
            } else if (freq - 880.0).abs() < 120.0 {
                spans.push(TranscriptSpan {
                    start_ms,
                    end_ms,
                    text: "The canary deployment stalled on database migrations".to_string(),
                });
            } else if (freq - 1320.0).abs() < 150.0 {
                spans.push(TranscriptSpan {
                    start_ms,
                    end_ms,
                    text: "Action item rollback the shard router before Friday".to_string(),
                });
            }
        }
        Ok(spans)
    }
}

#[test]
fn video_with_audio_track_transcribes_aligns_to_segments_and_matches_exact_timestamp_locator() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("Recordings");
    std::fs::create_dir_all(&source_dir).unwrap();

    let video_path = source_dir.join("architecture_sync.mp4");
    generate_three_tone_video_mp4(&video_path);

    let speech = StubToneSpeechInterpreter::new();
    let suite = InterpreterSuite::new(Box::new(EmptyOcr), Box::new(PdftotextInterpreter::new()))
        .with_speech(Box::new(speech.clone()))
        .with_video_segment_window_ms(2_000);

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("recordings"))
        .unwrap();

    let report = catalog.sync_source("recordings", &suite).unwrap();
    assert_eq!(report.indexed, 1);
    assert!(
        report.errors.is_empty(),
        "unexpected sync errors: {:?}",
        report.errors
    );
    assert_eq!(speech.calls.load(Ordering::SeqCst), 1);

    // ADR 0002: temporary WAV extraction directory must be cleaned up immediately after transcription.
    let dirs = speech.observed_dirs.lock().unwrap().clone();
    assert_eq!(dirs.len(), 1);
    assert!(
        !dirs[0].exists(),
        "temporary audio extraction dir must be cleaned up: {}",
        dirs[0].display()
    );

    // Search spoken words from segment 1 (2000-4000ms).
    let canary_hits = catalog
        .search(&SearchQuery::new("canary deployment stalled"))
        .unwrap();
    assert_eq!(
        canary_hits.len(),
        1,
        "expected exact segment match, got: {canary_hits:?}"
    );
    let hit = &canary_hits[0];
    assert_eq!(hit.media_kind, ItemMediaKind::Video);
    assert_eq!(hit.interpretation_kind, "transcript");
    assert_eq!(hit.segment_index, Some(1));
    assert_eq!(hit.start_ms, Some(2_000));
    assert_eq!(hit.end_ms, Some(4_000));
    assert!(hit.segment_id.is_some());
    assert!(
        hit.locator.ends_with("#2000-4000"),
        "expected #2000-4000 locator, got {}",
        hit.locator
    );
    assert!(
        hit.snippet.to_ascii_lowercase().contains("canary"),
        "expected transcript snippet, got {}",
        hit.snippet
    );

    // Search spoken words spanning two joined TranscriptSpans inside segment 0 (0-2000ms).
    let arch_hits = catalog
        .search(&SearchQuery::new("quarterly architecture review"))
        .unwrap();
    assert_eq!(arch_hits.len(), 1, "got: {arch_hits:?}");
    assert_eq!(arch_hits[0].segment_index, Some(0));
    assert_eq!(arch_hits[0].start_ms, Some(0));
    assert_eq!(arch_hits[0].end_ms, Some(2_000));
    assert!(arch_hits[0].locator.ends_with("#0-2000"));

    // Search spoken words from segment 2 (4000-6000ms).
    let shard_hits = catalog
        .search(&SearchQuery::new("shard router Friday"))
        .unwrap();
    assert_eq!(shard_hits.len(), 1, "got: {shard_hits:?}");
    assert_eq!(shard_hits[0].segment_index, Some(2));
    assert_eq!(shard_hits[0].start_ms, Some(4_000));
    assert!(
        shard_hits[0].end_ms.unwrap() >= 5_800 && shard_hits[0].end_ms.unwrap() <= 6_200,
        "got end_ms {:?}",
        shard_hits[0].end_ms
    );
}

/// Generates a silent 4-second screen-recording MP4 with NO audio stream.
fn generate_silent_mp4(dest: &Path) {
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=c=gray:s=160x120:r=8:d=4",
            "-an",
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ])
        .arg(dest)
        .status()
        .expect("ffmpeg must be installed");
    assert!(status.success(), "ffmpeg failed to generate silent mp4");
}

#[derive(Clone)]
struct EmptyOrNoiseSpeechInterpreter {
    calls: Arc<AtomicUsize>,
}

impl EmptyOrNoiseSpeechInterpreter {
    fn new() -> Self {
        Self {
            calls: Arc::new(AtomicUsize::new(0)),
        }
    }
}

impl SpeechInterpreter for EmptyOrNoiseSpeechInterpreter {
    fn name(&self) -> &str {
        "stub_empty_speech"
    }

    fn version(&self) -> &str {
        "test-1"
    }

    fn transcribe_audio(&self, _audio_path: &Path) -> Result<Vec<TranscriptSpan>, InterpreterError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Ok(vec![
            TranscriptSpan {
                start_ms: 0,
                end_ms: 1_500,
                text: "   ".to_string(),
            },
            TranscriptSpan {
                start_ms: 1_500,
                end_ms: 3_500,
                text: "[BLANK_AUDIO]".to_string(),
            },
        ])
    }
}

#[test]
fn silent_screen_recording_and_empty_speech_complete_cleanly_with_zero_transcript_rows() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("ScreenCaptures");
    std::fs::create_dir_all(&source_dir).unwrap();

    // Case A: video with NO audio stream at all.
    let silent_video = source_dir.join("silent_screen_recording.mp4");
    generate_silent_mp4(&silent_video);

    let speech = EmptyOrNoiseSpeechInterpreter::new();
    let suite = InterpreterSuite::new(Box::new(EmptyOcr), Box::new(PdftotextInterpreter::new()))
        .with_speech(Box::new(speech.clone()))
        .with_video_segment_window_ms(2_000);

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("captures"))
        .unwrap();

    let report = catalog.sync_source("captures", &suite).unwrap();
    assert_eq!(report.indexed, 1);
    assert!(
        report.errors.is_empty(),
        "silent video must not error: {:?}",
        report.errors
    );
    // No audio stream -> SpeechInterpreter should not even be invoked.
    assert_eq!(speech.calls.load(Ordering::SeqCst), 0);

    let silent_locator = std::fs::canonicalize(&silent_video)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let segments = catalog.list_segments(&silent_locator).unwrap();
    assert_eq!(segments.len(), 2, "silent video still slices into segments");

    let peek = catalog
        .peek(&PeekRequest::new(&silent_locator).with_segment_id(segments[0].id))
        .unwrap();
    assert!(
        peek.excerpts.is_empty(),
        "silent video should have zero transcript excerpts, got: {:?}",
        peek.excerpts
    );

    // Case B: video WITH an audio track, but SpeechInterpreter emits only whitespace / [BLANK_AUDIO].
    let noise_video = source_dir.join("room_tone_only.mp4");
    generate_three_tone_video_mp4(&noise_video);

    let report2 = catalog.sync_source("captures", &suite).unwrap();
    assert_eq!(report2.indexed, 1);
    assert!(
        report2.errors.is_empty(),
        "empty speech must not error: {:?}",
        report2.errors
    );
    assert_eq!(speech.calls.load(Ordering::SeqCst), 1);

    let noise_locator = std::fs::canonicalize(&noise_video)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let noise_segments = catalog.list_segments(&noise_locator).unwrap();
    for seg in &noise_segments {
        let peek = catalog
            .peek(&PeekRequest::new(&noise_locator).with_segment_id(seg.id))
            .unwrap();
        assert!(
            peek.excerpts.is_empty(),
            "placeholder/blank speech should produce zero transcript rows, got: {:?}",
            peek.excerpts
        );
    }
    assert!(
        catalog
            .search(&SearchQuery::new("BLANK_AUDIO"))
            .unwrap()
            .is_empty(),
        "non-speech placeholders must never be searchable"
    );
    assert!(
        catalog
            .search(&SearchQuery::new("room_tone_only"))
            .unwrap()
            .is_empty(),
        "videos with zero transcript rows should not produce bogus FTS rows"
    );
}

/// Generates a real 6s 3-tone standalone WAV audio file (0-2s 440Hz, 2-4s 880Hz, 4-6s 1320Hz).
fn generate_three_tone_wav(dest: &Path) {
    let status = Command::new("ffmpeg")
        .args([
            "-y",
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=440:sample_rate=16000:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=880:sample_rate=16000:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=frequency=1320:sample_rate=16000:duration=2",
            "-filter_complex",
            "[0:a][1:a][2:a]concat=n=3:v=0:a=1[a]",
            "-map",
            "[a]",
            "-ac",
            "1",
            "-ar",
            "16000",
        ])
        .arg(dest)
        .status()
        .expect("ffmpeg must be installed");
    assert!(status.success(), "ffmpeg failed to generate 3-tone wav");
}

#[test]
fn standalone_audio_file_is_segmented_transcribed_searchable_and_peek_transcript_is_bounded_and_paginated()
{
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("AudioClips");
    std::fs::create_dir_all(&source_dir).unwrap();

    let wav_path = source_dir.join("ops_briefing.wav");
    generate_three_tone_wav(&wav_path);

    let speech = StubToneSpeechInterpreter::new();
    let suite = InterpreterSuite::new(Box::new(EmptyOcr), Box::new(PdftotextInterpreter::new()))
        .with_speech(Box::new(speech.clone()))
        .with_video_segment_window_ms(2_000);

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("audio"))
        .unwrap();

    let report = catalog.sync_source("audio", &suite).unwrap();
    assert_eq!(report.indexed, 1);
    assert!(report.errors.is_empty(), "errors: {:?}", report.errors);

    // Search spoken words in segment 1 (2000-4000ms).
    let hits = catalog
        .search(&SearchQuery::new("database migrations"))
        .unwrap();
    assert_eq!(hits.len(), 1, "got: {hits:?}");
    let m = &hits[0];
    assert_eq!(m.media_kind, ItemMediaKind::Audio);
    assert_eq!(m.interpretation_kind, "transcript");
    assert_eq!(m.segment_index, Some(1));
    assert_eq!(m.start_ms, Some(2_000));
    assert_eq!(m.end_ms, Some(4_000));
    assert!(m.locator.ends_with("#2000-4000"));

    // 1. Peek on matched Segment with PeekView::Transcript and tight max_chars pagination.
    let page1 = catalog
        .peek(
            &PeekRequest::new(&m.locator)
                .with_view(PeekView::Transcript)
                .with_max_chars(24)
                .with_offset(0),
        )
        .unwrap();
    assert_eq!(page1.media_kind, ItemMediaKind::Audio);
    let seg = page1.segment.as_ref().expect("expected PeekSegment");
    assert_eq!(seg.start_ms, 2_000);
    assert_eq!(seg.end_ms, 4_000);
    let tr1 = page1
        .transcript
        .as_ref()
        .expect("expected bounded PeekTranscript");
    assert_eq!(tr1.interpreter_name, "stub_tone_speech");
    assert_eq!(tr1.interpreter_version, "test-1");
    assert_eq!(tr1.start_ms, Some(2_000));
    assert_eq!(tr1.end_ms, Some(4_000));
    assert_eq!(tr1.offset, 0);
    assert_eq!(tr1.text.chars().count(), 24);
    assert!(tr1.truncated, "expected first page to be truncated");
    assert!(tr1.total_chars > 24);

    // Second page resumes cleanly at offset=24.
    let page2 = catalog
        .peek(
            &PeekRequest::new(&m.locator)
                .with_transcript()
                .with_max_chars(100)
                .with_offset(24),
        )
        .unwrap();
    let tr2 = page2.transcript.as_ref().expect("expected page 2 transcript");
    assert_eq!(tr2.offset, 24);
    assert!(!tr2.truncated);
    assert_eq!(
        format!("{}{}", tr1.text, tr2.text),
        "The canary deployment stalled on database migrations"
    );

    // 2. Item-level peek with --transcript on raw audio locator returns a bounded, paginated
    //    transcript window across the item without flooding excerpts.
    let raw_locator = std::fs::canonicalize(&wav_path)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let item_peek = catalog
        .peek(
            &PeekRequest::new(&raw_locator)
                .with_transcript()
                .with_max_chars(40)
                .with_offset(0),
        )
        .unwrap();
    let item_tr = item_peek
        .transcript
        .as_ref()
        .expect("expected item-level bounded transcript");
    assert_eq!(item_tr.start_ms, Some(0));
    assert_eq!(item_tr.end_ms, Some(6_000));
    assert_eq!(item_tr.text.chars().count(), 40);
    assert!(item_tr.truncated);
    assert!(
        item_peek.excerpts.is_empty(),
        "item-level transcript peek should not dump unbounded raw segment excerpts"
    );

    // 3. Peek WITHOUT PeekView::Transcript leaves `transcript: None` (matching `keyframe: None`).
    let default_peek = catalog.peek(&PeekRequest::new(&m.locator)).unwrap();
    assert!(default_peek.transcript.is_none());
    assert_eq!(default_peek.excerpts.len(), 1);
    assert_eq!(default_peek.excerpts[0].kind, "transcript");
}

#[test]
fn incremental_sync_backfills_transcripts_when_speech_interpreter_is_added_later() {
    let tmp = TempDir::new().unwrap();
    let catalog_path = tmp.path().join("catalog.sqlite");
    let source_dir = tmp.path().join("MediaBackfill");
    std::fs::create_dir_all(&source_dir).unwrap();

    let wav_path = source_dir.join("memo.wav");
    generate_three_tone_wav(&wav_path);

    let video_path = source_dir.join("demo.mp4");
    generate_three_tone_video_mp4(&video_path);

    let silent_path = source_dir.join("silent.mp4");
    generate_silent_mp4(&silent_path);

    let mut catalog = Catalog::open(&catalog_path).unwrap();
    catalog
        .register_local_source(&source_dir, Some("media"))
        .unwrap();

    // Step 1: Initial sync WITHOUT a SpeechInterpreter -> indexes all 3 items & creates Segments.
    let suite_no_speech =
        InterpreterSuite::new(Box::new(EmptyOcr), Box::new(PdftotextInterpreter::new()))
            .with_video_segment_window_ms(2_000);
    let r1 = catalog.sync_source("media", &suite_no_speech).unwrap();
    assert_eq!(r1.indexed, 3);
    assert!(r1.errors.is_empty());
    assert!(
        catalog
            .search(&SearchQuery::new("canary deployment"))
            .unwrap()
            .is_empty()
    );

    // Capture segment IDs before backfill to verify segments are reused in place (not duplicated).
    let wav_locator = std::fs::canonicalize(&wav_path)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let segs_before = catalog.list_segments(&wav_locator).unwrap();
    assert_eq!(segs_before.len(), 3);

    // Step 2: Re-sync WITH SpeechInterpreter -> backfills transcripts on the 2 audio-bearing items,
    // skips the silent video cleanly without invoking SpeechInterpreter on it.
    let speech = StubToneSpeechInterpreter::new();
    let suite_with_speech =
        InterpreterSuite::new(Box::new(EmptyOcr), Box::new(PdftotextInterpreter::new()))
            .with_speech(Box::new(speech.clone()))
            .with_video_segment_window_ms(2_000);

    let r2 = catalog.sync_source("media", &suite_with_speech).unwrap();
    assert_eq!(r2.indexed, 0);
    assert_eq!(r2.updated, 2, "expected audio + video-with-audio backfilled: {r2:?}");
    assert_eq!(r2.skipped, 1, "expected silent video skipped cleanly: {r2:?}");
    assert!(r2.errors.is_empty(), "errors: {:?}", r2.errors);
    assert_eq!(speech.calls.load(Ordering::SeqCst), 2);

    // Segments must be preserved (same IDs, no duplicates).
    let segs_after = catalog.list_segments(&wav_locator).unwrap();
    assert_eq!(segs_after, segs_before);

    // Both memo.wav and demo.mp4 are now searchable by spoken words with exact Segment locators!
    let hits = catalog
        .search(&SearchQuery::new("canary deployment"))
        .unwrap();
    assert_eq!(hits.len(), 2, "expected both wav and mp4 hits: {hits:?}");

    // Step 3: Re-sync again with the same SpeechInterpreter -> all 3 skipped, 0 additional speech calls.
    let r3 = catalog.sync_source("media", &suite_with_speech).unwrap();
    assert_eq!(r3.updated, 0);
    assert_eq!(r3.skipped, 3);
    assert_eq!(speech.calls.load(Ordering::SeqCst), 2);

    // Step 4: Deleting memo.wav marks it stale and excludes its transcript from search.
    std::fs::remove_file(&wav_path).unwrap();
    let r4 = catalog.sync_source("media", &suite_with_speech).unwrap();
    assert_eq!(r4.marked_stale, 1);
    let hits_after_delete = catalog
        .search(&SearchQuery::new("canary deployment"))
        .unwrap();
    assert_eq!(hits_after_delete.len(), 1);
    assert_eq!(hits_after_delete[0].relative_path, "demo.mp4");
}

#[test]
fn transcript_alignment_handles_boundary_straddles_ordering_clamping_and_silence_filtering() {
    let segments = vec![
        VideoSegmentSpec {
            segment_index: 0,
            start_ms: 0,
            end_ms: 2_000,
        },
        VideoSegmentSpec {
            segment_index: 1,
            start_ms: 2_000,
            end_ms: 4_000,
        },
        VideoSegmentSpec {
            segment_index: 2,
            start_ms: 4_000,
            end_ms: 6_000,
        },
    ];

    let spans = vec![
        // Out-of-order within segment 0: should be sorted chronologically.
        TranscriptSpan {
            start_ms: 1_000,
            end_ms: 1_500,
            text: "second phrase".to_string(),
        },
        TranscriptSpan {
            start_ms: 100,
            end_ms: 800,
            text: "  first   phrase  ".to_string(),
        },
        // Straddles 2000ms boundary with 300ms in seg 0 and 700ms in seg 1 -> aligns to seg 1.
        TranscriptSpan {
            start_ms: 1_700,
            end_ms: 2_700,
            text: "belongs to segment one".to_string(),
        },
        // Silence/placeholder noise -> dropped cleanly.
        TranscriptSpan {
            start_ms: 2_800,
            end_ms: 3_200,
            text: "[BLANK_AUDIO]".to_string(),
        },
        TranscriptSpan {
            start_ms: 3_300,
            end_ms: 3_500,
            text: "   \n\t  ".to_string(),
        },
        // Slightly past probed duration due to codec padding -> clamped to final segment 2.
        TranscriptSpan {
            start_ms: 6_050,
            end_ms: 6_200,
            text: "closing remark".to_string(),
        },
    ];

    let aligned = align_transcript_to_segments(&spans, &segments);
    assert_eq!(aligned.len(), 3);
    assert_eq!(aligned[0].segment_index, 0);
    assert_eq!(aligned[0].text, "first phrase second phrase");
    assert_eq!(aligned[1].segment_index, 1);
    assert_eq!(aligned[1].text, "belongs to segment one");
    assert_eq!(aligned[2].segment_index, 2);
    assert_eq!(aligned[2].text, "closing remark");
}
