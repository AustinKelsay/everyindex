//! Backfill passes that upgrade Interpretations on unchanged Items.
//!
//! When a sync finds an Item whose content has not changed, these passes fill in
//! Interpretations that were missing or produced by an older Interpreter version:
//! upgraded PDF text, upgraded OCR (including per-Segment video OCR), missing
//! Segment transcripts, and missing Clipstral visual embeddings. Each pass consults
//! the `interpreter_runs` ledger from [`super::sync`] so idle syncs do no work.

use super::interpretations::{
    compute_transcripts_for_item, compute_video_segment_ocr, compute_visual_embeddings_for_item,
    replace_item_embeddings, replace_item_interpretation, replace_item_segment_ocr,
    replace_item_segments, replace_item_transcripts,
};
use super::sync::{
    InterpreterStage, has_any_interpreter_run, has_current_interpreter_run, record_interpreter_run,
};
use super::{Catalog, Result, SyncItemError};

use crate::connector::{Connector, ItemMediaKind, ScannedItem};
use crate::interpreter::{
    Interpretation, InterpretationKind, InterpreterSuite, VideoSegmentSpec, probe_has_audio_stream,
};
use rusqlite::params;

impl Catalog {
    /// Runs selective interpreter backfills (PDF, OCR, visual embeddings, and speech transcripts)
    /// for an already-indexed, unchanged active Item without re-running unrelated Interpreters.
    pub(super) fn backfill_unchanged_active_item(
        &mut self,
        item_id: i64,
        scanned: &ScannedItem,
        connector: &dyn Connector,
        interpreters: &InterpreterSuite,
        now_ms: i64,
        errors: &mut Vec<SyncItemError>,
    ) -> Result<Option<bool>> {
        if scanned.cloud_only {
            return Ok(Some(false));
        }
        let pdf_res = self.backfill_upgraded_pdf_interpretation(
            item_id,
            scanned,
            connector,
            interpreters,
            now_ms,
            errors,
        )?;
        let ocr_res = self.backfill_upgraded_ocr_interpretation(
            item_id,
            scanned,
            connector,
            interpreters,
            now_ms,
            errors,
        )?;
        let visual_res = self.backfill_missing_visual_embeddings(
            item_id,
            scanned,
            connector,
            interpreters,
            now_ms,
            errors,
        )?;
        let speech_res = self.backfill_missing_transcripts(
            item_id,
            scanned,
            connector,
            interpreters,
            now_ms,
            errors,
        )?;
        match (pdf_res, ocr_res, visual_res, speech_res) {
            (None, _, _, _) | (_, None, _, _) | (_, _, None, _) | (_, _, _, None) => Ok(None),
            (Some(p), Some(o), Some(v), Some(s)) => Ok(Some(p || o || v || s)),
        }
    }

    /// Selectively re-runs only the PDF Interpreter when its `(name, version)` differs from what's stored.
    fn backfill_upgraded_pdf_interpretation(
        &mut self,
        item_id: i64,
        scanned: &ScannedItem,
        connector: &dyn Connector,
        interpreters: &InterpreterSuite,
        now_ms: i64,
        errors: &mut Vec<SyncItemError>,
    ) -> Result<Option<bool>> {
        if scanned.media_kind != ItemMediaKind::Pdf {
            return Ok(Some(false));
        }
        let pdf = interpreters.pdf();
        if has_current_interpreter_run(
            &self.conn,
            item_id,
            InterpreterStage::Pdf,
            pdf.name(),
            pdf.version(),
        )? {
            return Ok(Some(false));
        }
        let existing_match: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM interpretations
             WHERE item_id = ?1
               AND segment_id IS NULL
               AND kind = 'pdf_text'
               AND interpreter_name = ?2
               AND interpreter_version = ?3",
            params![item_id, pdf.name(), pdf.version()],
            |row| row.get(0),
        )?;
        if existing_match > 0 {
            return Ok(Some(false));
        }

        let existing_any_pdf: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM interpretations
             WHERE item_id = ?1 AND segment_id IS NULL AND kind = 'pdf_text'",
            params![item_id],
            |row| row.get(0),
        )?;

        let materialized = match connector.materialize(&scanned.locator) {
            Ok(m) => m,
            Err(err) => {
                errors.push(SyncItemError {
                    locator: scanned.locator.clone(),
                    message: err.to_string(),
                });
                return Ok(None);
            }
        };
        let content = match pdf.extract_text(materialized.path()) {
            Ok(text) => text,
            Err(err) => {
                errors.push(SyncItemError {
                    locator: scanned.locator.clone(),
                    message: err.to_string(),
                });
                return Ok(None);
            }
        };
        drop(materialized);

        let is_empty = content.trim().is_empty();
        let interp = Interpretation {
            interpreter_name: pdf.name().to_string(),
            interpreter_version: pdf.version().to_string(),
            kind: InterpretationKind::PdfText,
            content,
        };
        let tx = self.conn.transaction()?;
        record_interpreter_run(
            &tx,
            item_id,
            InterpreterStage::Pdf,
            pdf.name(),
            pdf.version(),
            now_ms,
        )?;
        if is_empty && existing_any_pdf == 0 {
            tx.commit()?;
            return Ok(Some(false));
        }
        replace_item_interpretation(&tx, item_id, &scanned.relative_path, Some(&interp), now_ms)?;
        tx.execute(
            "UPDATE items SET last_seen_at_ms = ?1, indexed_at_ms = ?1 WHERE id = ?2",
            params![now_ms, item_id],
        )?;
        tx.commit()?;
        Ok(Some(true))
    }

    /// Selectively re-runs only the OCR Interpreter (on Images and Video Segment keyframes)
    /// when its `(name, version)` differs from what's stored.
    fn backfill_upgraded_ocr_interpretation(
        &mut self,
        item_id: i64,
        scanned: &ScannedItem,
        connector: &dyn Connector,
        interpreters: &InterpreterSuite,
        now_ms: i64,
        errors: &mut Vec<SyncItemError>,
    ) -> Result<Option<bool>> {
        let ocr = interpreters.ocr();
        match scanned.media_kind {
            ItemMediaKind::Image => {
                if has_current_interpreter_run(
                    &self.conn,
                    item_id,
                    InterpreterStage::Ocr,
                    ocr.name(),
                    ocr.version(),
                )? {
                    return Ok(Some(false));
                }
                let existing_match: i64 = self.conn.query_row(
                    "SELECT COUNT(*) FROM interpretations
                     WHERE item_id = ?1
                       AND segment_id IS NULL
                       AND kind = 'ocr'
                       AND interpreter_name = ?2
                       AND interpreter_version = ?3",
                    params![item_id, ocr.name(), ocr.version()],
                    |row| row.get(0),
                )?;
                if existing_match > 0 {
                    return Ok(Some(false));
                }

                let any_ocr: i64 = self.conn.query_row(
                    "SELECT COUNT(*) FROM interpretations
                     WHERE item_id = ?1 AND segment_id IS NULL AND kind = 'ocr'",
                    params![item_id],
                    |row| row.get(0),
                )?;
                let has_any_ocr_run =
                    has_any_interpreter_run(&self.conn, item_id, InterpreterStage::Ocr)?;
                // For legacy Catalogs (no `interpreter_runs` marker yet), if an Apple Photos image
                // had empty OCR and fell back to a connector summary, avoid re-running OCR unless
                // an older OCR interpretation existed. When an older `interpreter_runs` marker
                // exists, always re-run the upgraded OCR interpreter.
                if scanned.metadata_note.is_some() && any_ocr == 0 && !has_any_ocr_run {
                    return Ok(Some(false));
                }

                let materialized = match connector.materialize(&scanned.locator) {
                    Ok(m) => m,
                    Err(err) => {
                        errors.push(SyncItemError {
                            locator: scanned.locator.clone(),
                            message: err.to_string(),
                        });
                        return Ok(None);
                    }
                };
                let content = match ocr.extract_text(materialized.path()) {
                    Ok(text) => text,
                    Err(err) => {
                        errors.push(SyncItemError {
                            locator: scanned.locator.clone(),
                            message: err.to_string(),
                        });
                        return Ok(None);
                    }
                };
                drop(materialized);

                let is_empty = content.trim().is_empty();
                let interp = Interpretation {
                    interpreter_name: ocr.name().to_string(),
                    interpreter_version: ocr.version().to_string(),
                    kind: InterpretationKind::Ocr,
                    content,
                };
                let tx = self.conn.transaction()?;
                record_interpreter_run(
                    &tx,
                    item_id,
                    InterpreterStage::Ocr,
                    ocr.name(),
                    ocr.version(),
                    now_ms,
                )?;
                if is_empty && any_ocr == 0 {
                    tx.commit()?;
                    return Ok(Some(false));
                }
                replace_item_interpretation(
                    &tx,
                    item_id,
                    &scanned.relative_path,
                    Some(&interp),
                    now_ms,
                )?;
                tx.execute(
                    "UPDATE items SET last_seen_at_ms = ?1, indexed_at_ms = ?1 WHERE id = ?2",
                    params![now_ms, item_id],
                )?;
                tx.commit()?;
                Ok(Some(true))
            }
            ItemMediaKind::Video => {
                if has_current_interpreter_run(
                    &self.conn,
                    item_id,
                    InterpreterStage::Ocr,
                    ocr.name(),
                    ocr.version(),
                )? {
                    return Ok(Some(false));
                }
                let existing_match: i64 = self.conn.query_row(
                    "SELECT COUNT(*) FROM interpretations
                     WHERE item_id = ?1
                       AND segment_id IS NOT NULL
                       AND kind = 'ocr'
                       AND interpreter_name = ?2
                       AND interpreter_version = ?3",
                    params![item_id, ocr.name(), ocr.version()],
                    |row| row.get(0),
                )?;
                if existing_match > 0 {
                    return Ok(Some(false));
                }

                let existing_any_ocr: i64 = self.conn.query_row(
                    "SELECT COUNT(*) FROM interpretations
                     WHERE item_id = ?1
                       AND segment_id IS NOT NULL
                       AND kind = 'ocr'",
                    params![item_id],
                    |row| row.get(0),
                )?;

                let materialized = match connector.materialize(&scanned.locator) {
                    Ok(m) => m,
                    Err(err) => {
                        errors.push(SyncItemError {
                            locator: scanned.locator.clone(),
                            message: err.to_string(),
                        });
                        return Ok(None);
                    }
                };
                let local_path = materialized.path();

                let (inserted_segments, segment_specs) = {
                    let mut stmt = self.conn.prepare(
                        "SELECT id, segment_index, start_ms, end_ms
                         FROM segments
                         WHERE item_id = ?1
                         ORDER BY segment_index ASC, start_ms ASC",
                    )?;
                    let rows: Vec<(i64, VideoSegmentSpec)> = stmt
                        .query_map(params![item_id], |row| {
                            Ok((
                                row.get::<_, i64>(0)?,
                                VideoSegmentSpec {
                                    segment_index: row.get::<_, i64>(1)? as usize,
                                    start_ms: row.get(2)?,
                                    end_ms: row.get(3)?,
                                },
                            ))
                        })?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    drop(stmt);

                    if rows.is_empty() {
                        let specs = match interpreters.slice_video(local_path) {
                            Ok(s) => s,
                            Err(err) => {
                                errors.push(SyncItemError {
                                    locator: scanned.locator.clone(),
                                    message: err.to_string(),
                                });
                                return Ok(None);
                            }
                        };
                        let tx = self.conn.transaction()?;
                        let inserted = replace_item_segments(&tx, item_id, &specs)?;
                        tx.commit()?;
                        (inserted, specs)
                    } else {
                        let specs = rows.iter().map(|(_, spec)| *spec).collect();
                        (rows, specs)
                    }
                };

                let computed_ocr = match compute_video_segment_ocr(
                    local_path,
                    scanned.media_kind,
                    &segment_specs,
                    ocr,
                ) {
                    Ok(entries) => entries,
                    Err(err) => {
                        errors.push(SyncItemError {
                            locator: scanned.locator.clone(),
                            message: err.to_string(),
                        });
                        return Ok(None);
                    }
                };
                drop(materialized);

                if computed_ocr.is_empty() && existing_any_ocr == 0 {
                    let tx = self.conn.transaction()?;
                    record_interpreter_run(
                        &tx,
                        item_id,
                        InterpreterStage::Ocr,
                        ocr.name(),
                        ocr.version(),
                        now_ms,
                    )?;
                    tx.commit()?;
                    return Ok(Some(false));
                }

                let tx = self.conn.transaction()?;
                replace_item_segment_ocr(
                    &tx,
                    item_id,
                    &scanned.relative_path,
                    ocr.name(),
                    ocr.version(),
                    &inserted_segments,
                    &computed_ocr,
                    now_ms,
                )?;
                record_interpreter_run(
                    &tx,
                    item_id,
                    InterpreterStage::Ocr,
                    ocr.name(),
                    ocr.version(),
                    now_ms,
                )?;
                tx.execute(
                    "UPDATE items SET last_seen_at_ms = ?1, indexed_at_ms = ?1 WHERE id = ?2",
                    params![now_ms, item_id],
                )?;
                tx.commit()?;
                Ok(Some(true))
            }
            ItemMediaKind::Text | ItemMediaKind::Pdf | ItemMediaKind::Audio => Ok(Some(false)),
        }
    }

    /// Backfills speech transcripts for an already-indexed active Audio or Video item
    /// if a SpeechInterpreter is active and transcripts for its `(name, version)` are absent.
    /// Returns `Ok(None)` if an error occurred and was recorded in `errors`.
    fn backfill_missing_transcripts(
        &mut self,
        item_id: i64,
        scanned: &ScannedItem,
        connector: &dyn Connector,
        interpreters: &InterpreterSuite,
        now_ms: i64,
        errors: &mut Vec<SyncItemError>,
    ) -> Result<Option<bool>> {
        let Some(speech) = interpreters.speech() else {
            return Ok(Some(false));
        };
        if !matches!(
            scanned.media_kind,
            ItemMediaKind::Video | ItemMediaKind::Audio
        ) {
            return Ok(Some(false));
        }

        if has_current_interpreter_run(
            &self.conn,
            item_id,
            InterpreterStage::Speech,
            speech.name(),
            speech.version(),
        )? {
            return Ok(Some(false));
        }
        let existing_count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM interpretations
             WHERE item_id = ?1
               AND kind = 'transcript'
               AND interpreter_name = ?2
               AND interpreter_version = ?3",
            params![item_id, speech.name(), speech.version()],
            |row| row.get(0),
        )?;
        if existing_count > 0 {
            return Ok(Some(false));
        }

        let existing_any_transcripts: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM interpretations
             WHERE item_id = ?1 AND kind = 'transcript'",
            params![item_id],
            |row| row.get(0),
        )?;

        let materialized = match connector.materialize(&scanned.locator) {
            Ok(m) => m,
            Err(err) => {
                errors.push(SyncItemError {
                    locator: scanned.locator.clone(),
                    message: err.to_string(),
                });
                return Ok(None);
            }
        };
        let local_path = materialized.path();

        let has_audio = match probe_has_audio_stream(local_path) {
            Ok(flag) => flag,
            Err(err) => {
                errors.push(SyncItemError {
                    locator: scanned.locator.clone(),
                    message: err.to_string(),
                });
                return Ok(None);
            }
        };
        if !has_audio {
            drop(materialized);
            let tx = self.conn.transaction()?;
            record_interpreter_run(
                &tx,
                item_id,
                InterpreterStage::Speech,
                speech.name(),
                speech.version(),
                now_ms,
            )?;
            if existing_any_transcripts == 0 {
                tx.commit()?;
                return Ok(Some(false));
            }
            replace_item_transcripts(
                &tx,
                item_id,
                &scanned.relative_path,
                speech.name(),
                speech.version(),
                &[],
                &[],
                now_ms,
            )?;
            tx.execute(
                "UPDATE items SET last_seen_at_ms = ?1, indexed_at_ms = ?1 WHERE id = ?2",
                params![now_ms, item_id],
            )?;
            tx.commit()?;
            return Ok(Some(true));
        }

        let (inserted_segments, segment_specs) = {
            let mut stmt = self.conn.prepare(
                "SELECT id, segment_index, start_ms, end_ms
                 FROM segments
                 WHERE item_id = ?1
                 ORDER BY segment_index ASC, start_ms ASC",
            )?;
            let rows: Vec<(i64, VideoSegmentSpec)> = stmt
                .query_map(params![item_id], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        VideoSegmentSpec {
                            segment_index: row.get::<_, i64>(1)? as usize,
                            start_ms: row.get(2)?,
                            end_ms: row.get(3)?,
                        },
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            drop(stmt);

            if rows.is_empty() {
                let specs = match interpreters.slice_video(local_path) {
                    Ok(s) => s,
                    Err(err) => {
                        errors.push(SyncItemError {
                            locator: scanned.locator.clone(),
                            message: err.to_string(),
                        });
                        return Ok(None);
                    }
                };
                let tx = self.conn.transaction()?;
                let inserted = replace_item_segments(&tx, item_id, &specs)?;
                tx.commit()?;
                (inserted, specs)
            } else {
                let specs = rows.iter().map(|(_, spec)| *spec).collect();
                (rows, specs)
            }
        };

        let computed_transcripts = match compute_transcripts_for_item(
            local_path,
            scanned.media_kind,
            &segment_specs,
            Some(speech),
        ) {
            Ok(transcripts) => transcripts,
            Err(err) => {
                errors.push(SyncItemError {
                    locator: scanned.locator.clone(),
                    message: err.to_string(),
                });
                return Ok(None);
            }
        };
        drop(materialized);

        if computed_transcripts.is_empty() && existing_any_transcripts == 0 {
            let tx = self.conn.transaction()?;
            record_interpreter_run(
                &tx,
                item_id,
                InterpreterStage::Speech,
                speech.name(),
                speech.version(),
                now_ms,
            )?;
            tx.commit()?;
            return Ok(Some(false));
        }

        let tx = self.conn.transaction()?;
        replace_item_transcripts(
            &tx,
            item_id,
            &scanned.relative_path,
            speech.name(),
            speech.version(),
            &inserted_segments,
            &computed_transcripts,
            now_ms,
        )?;
        record_interpreter_run(
            &tx,
            item_id,
            InterpreterStage::Speech,
            speech.name(),
            speech.version(),
            now_ms,
        )?;
        tx.execute(
            "UPDATE items SET last_seen_at_ms = ?1, indexed_at_ms = ?1 WHERE id = ?2",
            params![now_ms, item_id],
        )?;
        tx.commit()?;
        Ok(Some(true))
    }

    /// Backfills visual embeddings for an already-indexed active Image or Video item
    /// if a VisualEmbeddingInterpreter is active and embeddings for its `(name, version)` are absent.
    /// Returns `Ok(None)` if an error occurred and was recorded in `errors`.
    fn backfill_missing_visual_embeddings(
        &mut self,
        item_id: i64,
        scanned: &ScannedItem,
        connector: &dyn Connector,
        interpreters: &InterpreterSuite,
        now_ms: i64,
        errors: &mut Vec<SyncItemError>,
    ) -> Result<Option<bool>> {
        let Some(visual) = interpreters.visual() else {
            return Ok(Some(false));
        };
        if !matches!(
            scanned.media_kind,
            ItemMediaKind::Image | ItemMediaKind::Video
        ) {
            return Ok(Some(false));
        }

        if has_current_interpreter_run(
            &self.conn,
            item_id,
            InterpreterStage::Visual,
            visual.name(),
            visual.version(),
        )? {
            return Ok(Some(false));
        }
        let existing_count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM embeddings
             WHERE item_id = ?1 AND interpreter_name = ?2 AND interpreter_version = ?3",
            params![item_id, visual.name(), visual.version()],
            |row| row.get(0),
        )?;
        if existing_count > 0 {
            return Ok(Some(false));
        }

        let existing_any_embeddings: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM embeddings WHERE item_id = ?1",
            params![item_id],
            |row| row.get(0),
        )?;

        let materialized = match connector.materialize(&scanned.locator) {
            Ok(m) => m,
            Err(err) => {
                errors.push(SyncItemError {
                    locator: scanned.locator.clone(),
                    message: err.to_string(),
                });
                return Ok(None);
            }
        };
        let local_path = materialized.path();

        let (inserted_segments, video_specs) = if scanned.media_kind == ItemMediaKind::Video {
            let mut stmt = self.conn.prepare(
                "SELECT id, segment_index, start_ms, end_ms
                 FROM segments
                 WHERE item_id = ?1
                 ORDER BY segment_index ASC, start_ms ASC",
            )?;
            let rows: Vec<(i64, VideoSegmentSpec)> = stmt
                .query_map(params![item_id], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        VideoSegmentSpec {
                            segment_index: row.get::<_, i64>(1)? as usize,
                            start_ms: row.get(2)?,
                            end_ms: row.get(3)?,
                        },
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            drop(stmt);

            if rows.is_empty() {
                let specs = match interpreters.slice_video(local_path) {
                    Ok(s) => s,
                    Err(err) => {
                        errors.push(SyncItemError {
                            locator: scanned.locator.clone(),
                            message: err.to_string(),
                        });
                        return Ok(None);
                    }
                };
                let tx = self.conn.transaction()?;
                let inserted = replace_item_segments(&tx, item_id, &specs)?;
                tx.commit()?;
                (inserted, specs)
            } else {
                let specs = rows.iter().map(|(_, spec)| *spec).collect();
                (rows, specs)
            }
        } else {
            (Vec::new(), Vec::new())
        };

        let computed = match compute_visual_embeddings_for_item(
            local_path,
            scanned.media_kind,
            &video_specs,
            Some(visual),
        ) {
            Ok(embs) => embs,
            Err(err) => {
                errors.push(SyncItemError {
                    locator: scanned.locator.clone(),
                    message: err.to_string(),
                });
                return Ok(None);
            }
        };
        drop(materialized);

        if computed.is_empty() && existing_any_embeddings == 0 {
            let tx = self.conn.transaction()?;
            record_interpreter_run(
                &tx,
                item_id,
                InterpreterStage::Visual,
                visual.name(),
                visual.version(),
                now_ms,
            )?;
            tx.commit()?;
            return Ok(Some(false));
        }

        let tx = self.conn.transaction()?;
        replace_item_embeddings(
            &tx,
            item_id,
            visual.name(),
            visual.version(),
            &inserted_segments,
            &computed,
            now_ms,
        )?;
        record_interpreter_run(
            &tx,
            item_id,
            InterpreterStage::Visual,
            visual.name(),
            visual.version(),
            now_ms,
        )?;
        tx.execute(
            "UPDATE items SET last_seen_at_ms = ?1, indexed_at_ms = ?1 WHERE id = ?2",
            params![now_ms, item_id],
        )?;
        tx.commit()?;
        Ok(Some(true))
    }
}
