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
    MAX_KEYFRAME_MAX_DIM, MAX_SEGMENT_SAMPLE_FRAMES, OcrInterpreter, SpeechInterpreter,
    VideoSegmentSpec, VisualEmbeddingInterpreter, align_transcript_to_segments,
    embedding_to_le_bytes, extract_audio_wav, extract_keyframe_jpeg, l2_normalize_embedding,
    probe_has_audio_stream, probe_has_video_stream, sample_segment_frames,
};
use rusqlite::params;
use std::collections::HashMap;
use std::path::Path;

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

pub(super) fn compute_video_segment_ocr(
    path: &Path,
    media_kind: ItemMediaKind,
    segments: &[VideoSegmentSpec],
    ocr: &dyn OcrInterpreter,
) -> std::result::Result<Vec<SegmentOcrText>, InterpreterError> {
    if media_kind != ItemMediaKind::Video || segments.is_empty() {
        return Ok(Vec::new());
    }
    if !probe_has_video_stream(path)? {
        return Ok(Vec::new());
    }
    let temp_dir = tempfile::Builder::new()
        .prefix("eidx-video-ocr-")
        .tempdir()?;
    let mut results = Vec::new();
    for seg in segments {
        let mid_ms = seg.start_ms + (seg.end_ms - seg.start_ms) / 2;
        let extracted = extract_keyframe_jpeg(path, mid_ms, MAX_KEYFRAME_MAX_DIM)?;
        let frame_path = temp_dir
            .path()
            .join(format!("segment_{}.jpg", seg.segment_index));
        std::fs::write(&frame_path, &extracted.bytes)?;
        let raw_text = ocr.extract_text(&frame_path)?;
        let _ = std::fs::remove_file(&frame_path);
        let trimmed = raw_text.trim();
        if !trimmed.is_empty() {
            results.push(SegmentOcrText {
                segment_index: seg.segment_index,
                text: trimmed.to_string(),
            });
        }
    }
    drop(temp_dir);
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
) -> std::result::Result<Vec<AlignedSegmentTranscript>, InterpreterError> {
    let Some(speech) = speech else {
        return Ok(Vec::new());
    };
    if !matches!(media_kind, ItemMediaKind::Video | ItemMediaKind::Audio) || segments.is_empty() {
        return Ok(Vec::new());
    }
    if !probe_has_audio_stream(path)? {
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

pub(super) fn compute_visual_embeddings_for_item(
    path: &Path,
    media_kind: ItemMediaKind,
    video_segments: &[VideoSegmentSpec],
    visual: Option<&dyn VisualEmbeddingInterpreter>,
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
            if !probe_has_video_stream(path)? {
                return Ok(Vec::new());
            }
            let mut results = Vec::with_capacity(video_segments.len());
            for seg in video_segments {
                let sampled = sample_segment_frames(
                    path,
                    seg.start_ms,
                    seg.end_ms,
                    MAX_SEGMENT_SAMPLE_FRAMES,
                )?;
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
