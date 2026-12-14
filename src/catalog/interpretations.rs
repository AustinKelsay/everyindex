//! Interpretation persistence: Segments, text, OCR, transcripts, and embeddings.
//!
//! Pure functions that compute Interpretations for one Item (video Segment OCR,
//! speech transcripts aligned to Segments, Clipstral visual embeddings) and the
//! transaction-scoped writers that replace an Item's stored Segments,
//! Interpretations, FTS5 rows, and sqlite-vec embeddings. Sync and backfill both
//! funnel through these writers so every Interpretation is stored the same way.

use crate::connector::ItemMediaKind;
use crate::interpreter::{
    AlignedSegmentTranscript, Interpretation, InterpretationKind, InterpreterError,
    MAX_KEYFRAME_MAX_DIM, MAX_SEGMENT_SAMPLE_FRAMES, MediaProbe, OcrInterpreter, SpeechInterpreter,
    VideoSegmentSpec, VisualEmbeddingInterpreter, align_transcript_to_segments,
    embedding_to_le_bytes, extract_audio_wav, extract_keyframe_jpeg, l2_normalize_embedding,
    probe_has_audio_stream, probe_has_video_stream, sample_segment_frames,
};
use rusqlite::params;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Maximum evenly spaced frames OCR'd per video Segment (odd count so the center selection
/// `len / 2` always includes the exact `video-ocr-v2` midpoint frame alongside early and late
/// interior frames).
const MAX_SEGMENT_OCR_FRAMES: usize = 3;

pub(super) fn replace_item_segments(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
    segments: &[VideoSegmentSpec],
) -> rusqlite::Result<Vec<(i64, VideoSegmentSpec)>> {
    tx.execute(
        "DELETE FROM interpretations_fts
         WHERE rowid IN (SELECT id FROM interpretations WHERE item_id = ?1 AND segment_id IS NOT NULL)",
        params![item_id],
    )?;
    tx.execute(
        "DELETE FROM interpretations WHERE item_id = ?1 AND segment_id IS NOT NULL",
        params![item_id],
    )?;
    tx.execute(
        "DELETE FROM vec_embeddings
         WHERE rowid IN (SELECT id FROM embeddings WHERE item_id = ?1 AND segment_id IS NOT NULL)",
        params![item_id],
    )?;
    tx.execute(
        "DELETE FROM embeddings WHERE item_id = ?1 AND segment_id IS NOT NULL",
        params![item_id],
    )?;
    tx.execute("DELETE FROM segments WHERE item_id = ?1", params![item_id])?;

    let mut inserted = Vec::with_capacity(segments.len());
    for seg in segments {
        tx.execute(
            "INSERT INTO segments (item_id, segment_index, start_ms, end_ms)
             VALUES (?1, ?2, ?3, ?4)",
            params![item_id, seg.segment_index as i64, seg.start_ms, seg.end_ms],
        )?;
        inserted.push((tx.last_insert_rowid(), *seg));
    }
    Ok(inserted)
}

pub(super) fn clear_item_level_interpretations(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM interpretations_fts
         WHERE rowid IN (
             SELECT id FROM interpretations
             WHERE item_id = ?1 AND segment_id IS NULL
         )",
        params![item_id],
    )?;
    tx.execute(
        "DELETE FROM interpretations
         WHERE item_id = ?1 AND segment_id IS NULL",
        params![item_id],
    )?;
    Ok(())
}

pub(super) fn clear_item_interpretation_kind(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
    kind: InterpretationKind,
) -> rusqlite::Result<()> {
    let kind_str = kind.as_str();
    tx.execute(
        "DELETE FROM interpretations_fts
         WHERE rowid IN (
             SELECT id FROM interpretations
             WHERE item_id = ?1 AND kind = ?2 AND segment_id IS NULL
         )",
        params![item_id, kind_str],
    )?;
    tx.execute(
        "DELETE FROM interpretations
         WHERE item_id = ?1 AND kind = ?2 AND segment_id IS NULL",
        params![item_id, kind_str],
    )?;

    Ok(())
}

pub(super) fn replace_item_interpretation(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
    relative_path: &str,
    interpretation: Option<&Interpretation>,
    now_ms: i64,
) -> rusqlite::Result<()> {
    let Some(interp) = interpretation else {
        return Ok(());
    };
    let kind_str = interp.kind.as_str();
    clear_item_interpretation_kind(tx, item_id, interp.kind)?;
    tx.execute(
        "INSERT INTO interpretations (
             item_id, segment_id, interpreter_name, interpreter_version,
             kind, content, created_at_ms
         ) VALUES (?1, NULL, ?2, ?3, ?4, ?5, ?6)",
        params![
            item_id,
            interp.interpreter_name,
            interp.interpreter_version,
            kind_str,
            interp.content,
            now_ms
        ],
    )?;
    let interpretation_id = tx.last_insert_rowid();
    tx.execute(
        "INSERT INTO interpretations_fts (rowid, content, relative_path)
         VALUES (?1, ?2, ?3)",
        params![interpretation_id, interp.content, relative_path],
    )?;

    Ok(())
}

pub(super) struct SegmentOcrText {
    segment_index: usize,
    text: String,
}

fn extract_midpoint_ocr(
    path: &Path,
    mid_ms: i64,
    segment_index: usize,
    ocr: &dyn OcrInterpreter,
) -> std::result::Result<Option<String>, InterpreterError> {
    let temp_dir = tempfile::Builder::new()
        .prefix("eidx-video-ocr-")
        .tempdir()?;
    let extracted = extract_keyframe_jpeg(path, mid_ms, MAX_KEYFRAME_MAX_DIM)?;
    let frame_path = temp_dir.path().join(format!("segment_{segment_index}.jpg"));
    std::fs::write(&frame_path, &extracted.bytes)?;
    let raw_text = ocr.extract_text(&frame_path)?;
    drop(temp_dir);
    let trimmed = raw_text.trim();
    if trimmed.is_empty() {
        Ok(None)
    } else {
        Ok(Some(trimmed.to_string()))
    }
}

/// Clamps a Segment's `[start_ms, end_ms]` to the known video stream window `[v_start, v_end]`.
/// Returns `None` for leading or trailing audio-only Segments outside the active video track.
fn clamp_segment_to_video_window(
    seg: &VideoSegmentSpec,
    video_window_ms: Option<(i64, i64)>,
) -> Option<(i64, i64)> {
    let Some((v_start, v_end)) = video_window_ms else {
        return Some((seg.start_ms, seg.end_ms));
    };
    if v_end <= v_start || seg.end_ms <= v_start || seg.start_ms >= v_end {
        return None;
    }
    let start_ms = seg.start_ms.max(v_start);
    let end_ms = seg.end_ms.min(v_end).max(start_ms + 1);
    Some((start_ms, end_ms))
}

fn select_ocr_frame_indices(frame_count: usize, max_frames: usize) -> Vec<usize> {
    if frame_count == 0 || max_frames == 0 {
        return Vec::new();
    }
    if frame_count <= max_frames {
        return (0..frame_count).collect();
    }
    let mut indices = Vec::with_capacity(max_frames);
    for k in 0..max_frames {
        let idx = ((2 * k + 1) * frame_count) / (2 * max_frames);
        let idx = idx.min(frame_count - 1);
        if indices.last().copied() != Some(idx) {
            indices.push(idx);
        }
    }
    indices
}

/// Merges OCR output from multiple frames of one Segment in chronological order while
/// deduplicating repeated lines (such as static menu bars or window chrome).
fn merge_frame_ocr_texts(frame_texts: &[String]) -> Option<String> {
    let mut seen: HashSet<String> = HashSet::new();
    let mut kept: Vec<String> = Vec::new();
    for raw in frame_texts {
        for line in raw.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let key = trimmed
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
            if seen.insert(key) {
                kept.push(trimmed.to_string());
            }
        }
    }
    if kept.is_empty() {
        None
    } else {
        Some(kept.join("\n"))
    }
}

fn ocr_sampled_frames(
    frame_paths: &[PathBuf],
    ocr: &dyn OcrInterpreter,
) -> std::result::Result<Option<String>, InterpreterError> {
    let indices = select_ocr_frame_indices(frame_paths.len(), MAX_SEGMENT_OCR_FRAMES);
    let mut frame_texts = Vec::with_capacity(indices.len());
    for idx in indices {
        if let Some(frame_path) = frame_paths.get(idx) {
            let raw_text = ocr.extract_text(frame_path)?;
            if !raw_text.trim().is_empty() {
                frame_texts.push(raw_text);
            }
        }
    }
    Ok(merge_frame_ocr_texts(&frame_texts))
}

pub(super) fn compute_video_segment_ocr(
    path: &Path,
    media_kind: ItemMediaKind,
    segments: &[VideoSegmentSpec],
    ocr: &dyn OcrInterpreter,
    media_probe: Option<&MediaProbe>,
) -> std::result::Result<Vec<SegmentOcrText>, InterpreterError> {
    if !ocr.available() || media_kind != ItemMediaKind::Video || segments.is_empty() {
        return Ok(Vec::new());
    }
    let has_video = match media_probe {
        Some(probe) => probe.has_video,
        None => probe_has_video_stream(path)?,
    };
    if !has_video {
        return Ok(Vec::new());
    }
    let video_window_ms = media_probe.and_then(|p| p.video_window_ms);
    let mut results = Vec::new();
    for seg in segments {
        let Some((win_start, win_end)) = clamp_segment_to_video_window(seg, video_window_ms) else {
            continue;
        };
        let merged =
            match sample_segment_frames(path, win_start, win_end, MAX_SEGMENT_SAMPLE_FRAMES) {
                Ok(sampled) => {
                    let text = ocr_sampled_frames(&sampled.frame_paths, ocr)?;
                    drop(sampled);
                    text
                }
                Err(_) => {
                    let mid_ms = win_start + (win_end - win_start) / 2;
                    extract_midpoint_ocr(path, mid_ms, seg.segment_index, ocr)?
                }
            };
        if let Some(text) = merged {
            results.push(SegmentOcrText {
                segment_index: seg.segment_index,
                text,
            });
        }
    }
    Ok(results)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn replace_item_segment_ocr(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
    relative_path: &str,
    interpreter_name: &str,
    interpreter_version: &str,
    inserted_segments: &[(i64, VideoSegmentSpec)],
    computed_ocr: &[SegmentOcrText],
    now_ms: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM interpretations_fts
         WHERE rowid IN (
             SELECT id FROM interpretations
             WHERE item_id = ?1 AND kind = 'ocr' AND segment_id IS NOT NULL
         )",
        params![item_id],
    )?;
    tx.execute(
        "DELETE FROM interpretations
         WHERE item_id = ?1 AND kind = 'ocr' AND segment_id IS NOT NULL",
        params![item_id],
    )?;

    let segment_id_by_index: HashMap<usize, i64> = inserted_segments
        .iter()
        .map(|(seg_id, spec)| (spec.segment_index, *seg_id))
        .collect();

    for entry in computed_ocr {
        let Some(&segment_id) = segment_id_by_index.get(&entry.segment_index) else {
            continue;
        };
        if entry.text.trim().is_empty() {
            continue;
        }
        tx.execute(
            "INSERT INTO interpretations (
                 item_id, segment_id, interpreter_name, interpreter_version,
                 kind, content, created_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                item_id,
                segment_id,
                interpreter_name,
                interpreter_version,
                InterpretationKind::Ocr.as_str(),
                entry.text,
                now_ms
            ],
        )?;
        let interpretation_id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO interpretations_fts (rowid, content, relative_path)
             VALUES (?1, ?2, ?3)",
            params![interpretation_id, entry.text, relative_path],
        )?;
    }

    Ok(())
}

pub(super) struct ComputedEmbedding {
    segment_index: Option<usize>,
    embedding: Vec<f32>,
}

pub(super) fn compute_transcripts_for_item(
    path: &Path,
    media_kind: ItemMediaKind,
    segments: &[VideoSegmentSpec],
    speech: Option<&dyn SpeechInterpreter>,
    media_probe: Option<&MediaProbe>,
) -> std::result::Result<Vec<AlignedSegmentTranscript>, InterpreterError> {
    let Some(speech) = speech else {
        return Ok(Vec::new());
    };
    if !matches!(media_kind, ItemMediaKind::Video | ItemMediaKind::Audio) || segments.is_empty() {
        return Ok(Vec::new());
    }
    let has_audio = match media_probe {
        Some(probe) => probe.has_audio,
        None => probe_has_audio_stream(path)?,
    };
    if !has_audio {
        return Ok(Vec::new());
    }

    let extracted = extract_audio_wav(path)?;
    let spans = speech.transcribe_audio(&extracted.wav_path)?;
    drop(extracted);
    Ok(align_transcript_to_segments(&spans, segments))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn replace_item_transcripts(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
    relative_path: &str,
    interpreter_name: &str,
    interpreter_version: &str,
    inserted_segments: &[(i64, VideoSegmentSpec)],
    computed_transcripts: &[AlignedSegmentTranscript],
    now_ms: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM interpretations_fts
         WHERE rowid IN (
             SELECT id FROM interpretations WHERE item_id = ?1 AND kind = 'transcript'
         )",
        params![item_id],
    )?;
    tx.execute(
        "DELETE FROM interpretations WHERE item_id = ?1 AND kind = 'transcript'",
        params![item_id],
    )?;

    let segment_id_by_index: HashMap<usize, i64> = inserted_segments
        .iter()
        .map(|(seg_id, spec)| (spec.segment_index, *seg_id))
        .collect();

    for transcript in computed_transcripts {
        let Some(&segment_id) = segment_id_by_index.get(&transcript.segment_index) else {
            continue;
        };
        if transcript.text.trim().is_empty() {
            continue;
        }
        tx.execute(
            "INSERT INTO interpretations (
                 item_id, segment_id, interpreter_name, interpreter_version,
                 kind, content, created_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                item_id,
                segment_id,
                interpreter_name,
                interpreter_version,
                InterpretationKind::Transcript.as_str(),
                transcript.text,
                now_ms
            ],
        )?;
        let interpretation_id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO interpretations_fts (rowid, content, relative_path)
             VALUES (?1, ?2, ?3)",
            params![interpretation_id, transcript.text, relative_path],
        )?;
    }

    Ok(())
}

/// Per-stage results from a shared-frame video visual + midpoint OCR pass.
/// Isolates Interpreter failures so a visual failure does not discard OCR results (and vice versa).
pub(super) struct VideoVisualAndOcrOutcome {
    pub embeddings: std::result::Result<Vec<ComputedEmbedding>, InterpreterError>,
    pub ocr_entries: std::result::Result<Vec<SegmentOcrText>, InterpreterError>,
}

/// Computes both visual Segment embeddings AND midpoint-frame Segment OCR in a single
/// `ffmpeg` pass per Segment (reusing the sampled midpoint frame for OCR instead of decoding
/// the video twice) while isolating per-stage Interpreter failures.
pub(super) fn compute_video_visual_and_ocr(
    path: &Path,
    segments: &[VideoSegmentSpec],
    visual: &dyn VisualEmbeddingInterpreter,
    ocr: &dyn OcrInterpreter,
    media_probe: Option<&MediaProbe>,
) -> std::result::Result<VideoVisualAndOcrOutcome, InterpreterError> {
    if segments.is_empty() {
        return Ok(VideoVisualAndOcrOutcome {
            embeddings: Ok(Vec::new()),
            ocr_entries: Ok(Vec::new()),
        });
    }
    let has_video = match media_probe {
        Some(probe) => probe.has_video,
        None => probe_has_video_stream(path)?,
    };
    if !has_video {
        return Ok(VideoVisualAndOcrOutcome {
            embeddings: Ok(Vec::new()),
            ocr_entries: Ok(Vec::new()),
        });
    }

    let video_window_ms = media_probe.and_then(|p| p.video_window_ms);
    let mut embeddings: std::result::Result<Vec<ComputedEmbedding>, InterpreterError> =
        Ok(Vec::with_capacity(segments.len()));
    let mut ocr_entries: std::result::Result<Vec<SegmentOcrText>, InterpreterError> =
        Ok(Vec::new());
    for seg in segments {
        if embeddings.is_err() && ocr_entries.is_err() {
            break;
        }
        let Some((win_start, win_end)) = clamp_segment_to_video_window(seg, video_window_ms) else {
            continue;
        };
        match sample_segment_frames(path, win_start, win_end, MAX_SEGMENT_SAMPLE_FRAMES) {
            Ok(sampled) => {
                if let Ok(ref mut embs) = embeddings {
                    match visual
                        .embed_video_frames(&sampled.frame_paths)
                        .and_then(|raw| l2_normalize_embedding(raw, visual.dimension()))
                    {
                        Ok(normalized) => embs.push(ComputedEmbedding {
                            segment_index: Some(seg.segment_index),
                            embedding: normalized,
                        }),
                        Err(err) => embeddings = Err(err),
                    }
                }

                if let Ok(ref mut entries) = ocr_entries {
                    match ocr_sampled_frames(&sampled.frame_paths, ocr) {
                        Ok(Some(text)) => entries.push(SegmentOcrText {
                            segment_index: seg.segment_index,
                            text,
                        }),
                        Ok(None) => {}
                        Err(err) => ocr_entries = Err(err),
                    }
                }
                drop(sampled);
            }
            Err(sample_err) => {
                if embeddings.is_ok() {
                    embeddings = Err(sample_err);
                }
                // Retain standalone midpoint keyframe extraction as OCR fallback so a multi-frame
                // sampling failure does not block independent video OCR backfill.
                if let Ok(ref mut entries) = ocr_entries {
                    let mid_ms = win_start + (win_end - win_start) / 2;
                    match extract_midpoint_ocr(path, mid_ms, seg.segment_index, ocr) {
                        Ok(Some(text)) => entries.push(SegmentOcrText {
                            segment_index: seg.segment_index,
                            text,
                        }),
                        Ok(None) => {}
                        Err(ocr_err) => ocr_entries = Err(ocr_err),
                    }
                }
            }
        }
    }
    Ok(VideoVisualAndOcrOutcome {
        embeddings,
        ocr_entries,
    })
}

pub(super) fn compute_visual_embeddings_for_item(
    path: &Path,
    media_kind: ItemMediaKind,
    video_segments: &[VideoSegmentSpec],
    visual: Option<&dyn VisualEmbeddingInterpreter>,
    media_probe: Option<&MediaProbe>,
) -> std::result::Result<Vec<ComputedEmbedding>, InterpreterError> {
    let Some(visual) = visual else {
        return Ok(Vec::new());
    };

    match media_kind {
        ItemMediaKind::Image => {
            let raw = visual.embed_image(path)?;
            let normalized = l2_normalize_embedding(raw, visual.dimension())?;
            Ok(vec![ComputedEmbedding {
                segment_index: None,
                embedding: normalized,
            }])
        }
        ItemMediaKind::Video => {
            let has_video = match media_probe {
                Some(probe) => probe.has_video,
                None => probe_has_video_stream(path)?,
            };
            if !has_video {
                return Ok(Vec::new());
            }
            let video_window_ms = media_probe.and_then(|p| p.video_window_ms);
            let mut results = Vec::with_capacity(video_segments.len());
            for seg in video_segments {
                let Some((win_start, win_end)) =
                    clamp_segment_to_video_window(seg, video_window_ms)
                else {
                    continue;
                };
                let sampled =
                    sample_segment_frames(path, win_start, win_end, MAX_SEGMENT_SAMPLE_FRAMES)?;
                let raw = visual.embed_video_frames(&sampled.frame_paths)?;
                drop(sampled);
                let normalized = l2_normalize_embedding(raw, visual.dimension())?;
                results.push(ComputedEmbedding {
                    segment_index: Some(seg.segment_index),
                    embedding: normalized,
                });
            }
            Ok(results)
        }
        ItemMediaKind::Text | ItemMediaKind::Pdf | ItemMediaKind::Audio => Ok(Vec::new()),
    }
}

pub(super) fn clear_item_embeddings(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM vec_embeddings
         WHERE rowid IN (SELECT id FROM embeddings WHERE item_id = ?1)",
        params![item_id],
    )?;
    tx.execute(
        "DELETE FROM embeddings WHERE item_id = ?1",
        params![item_id],
    )?;
    Ok(())
}

pub(super) fn replace_item_embeddings(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
    interpreter_name: &str,
    interpreter_version: &str,
    inserted_segments: &[(i64, VideoSegmentSpec)],
    computed_embeddings: &[ComputedEmbedding],
    now_ms: i64,
) -> rusqlite::Result<()> {
    clear_item_embeddings(tx, item_id)?;

    let segment_id_by_index: HashMap<usize, i64> = inserted_segments
        .iter()
        .map(|(seg_id, spec)| (spec.segment_index, *seg_id))
        .collect();

    for computed in computed_embeddings {
        let segment_id = computed
            .segment_index
            .and_then(|idx| segment_id_by_index.get(&idx).copied());
        tx.execute(
            "INSERT INTO embeddings (
                 item_id, segment_id, interpreter_name, interpreter_version, created_at_ms
             ) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                item_id,
                segment_id,
                interpreter_name,
                interpreter_version,
                now_ms
            ],
        )?;
        let embedding_id = tx.last_insert_rowid();
        let blob = embedding_to_le_bytes(&computed.embedding);
        tx.execute(
            "INSERT INTO vec_embeddings (rowid, embedding) VALUES (?1, ?2)",
            params![embedding_id, blob],
        )?;
    }

    Ok(())
}

#[cfg(test)]
mod video_ocr_tests {
    use super::*;

    #[test]
    fn select_ocr_frame_indices_picks_evenly_spaced_interior_frames() {
        assert_eq!(select_ocr_frame_indices(0, 3), Vec::<usize>::new());
        assert_eq!(select_ocr_frame_indices(1, 3), vec![0]);
        assert_eq!(select_ocr_frame_indices(2, 3), vec![0, 1]);
        assert_eq!(select_ocr_frame_indices(3, 3), vec![0, 1, 2]);
        assert_eq!(select_ocr_frame_indices(16, 3), vec![2, 8, 13]);
    }

    #[test]
    fn merge_frame_ocr_texts_deduplicates_chrome_and_keeps_new_lines_in_order() {
        let frames = vec![
            "File  Edit  View\nSlide 1: Alpha Launch\n".to_string(),
            "  file edit view \nSlide 1: Alpha Launch\nError 503 Timeout\n".to_string(),
            "File Edit View\nSlide 2: Omega Summary\n".to_string(),
        ];
        assert_eq!(
            merge_frame_ocr_texts(&frames).as_deref(),
            Some(
                "File  Edit  View\nSlide 1: Alpha Launch\nError 503 Timeout\nSlide 2: Omega Summary"
            )
        );
        assert_eq!(merge_frame_ocr_texts(&["   \n\t ".to_string()]), None);
    }
}
