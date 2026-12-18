//! Backfill passes that upgrade Interpretations on unchanged Items.
//!
//! When a sync finds an Item whose content has not changed, this module determines
//! which stages (`markdown`, `pdf`, `ocr`, `visual`, `speech`) actually need work using the
//! preloaded [`InterpreterRunCache`], backfills missing `interpreter_runs` markers
//! on legacy Catalogs, materializes the Item at most ONCE, probes/slices video
//! Segments at most ONCE, shares sampled video frames when both visual and video
//! OCR run, and commits all stage updates in a single transaction.

use super::interpretations::{
    ComputedEmbedding, SegmentOcrText, clear_item_interpretation_kind,
    compute_transcripts_for_item, compute_video_segment_ocr, compute_video_visual_and_ocr,
    compute_visual_embeddings_for_item, replace_item_embeddings, replace_item_interpretation,
    replace_item_segment_ocr, replace_item_segments, replace_item_transcripts,
};
use super::sync::{
    InterpreterRunCache, InterpreterStage, effective_stage_version, record_interpreter_run,
};
use super::text_embedding::invalidate_item_text_embedding;
use super::{Catalog, Result, SyncItemError};

use crate::connector::{Connector, ItemMediaKind, MaterializedItem, ScannedItem};
use crate::interpreter::{
    AlignedSegmentTranscript, Interpretation, InterpretationKind, InterpreterSuite,
    MAX_PDF_OCR_PAGES, MediaProbe, VideoSegmentSpec, document, markdown, pdf, plan_segments,
    probe_media,
};
use rusqlite::{OptionalExtension, params};
use std::path::Path;

type LoadedSegments = (Vec<(i64, VideoSegmentSpec)>, Vec<VideoSegmentSpec>);

pub(super) struct BackfillOutcome {
    pub updated: bool,
    pub had_error: bool,
}

enum PdfOcrBackfillAction {
    /// Embedded `pdf_text` is non-empty, so OCR fallback is unnecessary (clear any stale PDF OCR).
    SkipHasPdfText,
    /// OCR fallback ran for a PDF with empty `pdf_text`.
    Computed(String),
}

impl Catalog {
    /// Runs selective interpreter backfills (PDF, OCR, visual embeddings, and speech transcripts)
    /// for an already-indexed, unchanged active Item with at most one Connector materialization.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn backfill_unchanged_active_item(
        &mut self,
        item_id: i64,
        scanned: &ScannedItem,
        already_materialized: Option<MaterializedItem>,
        connector: &dyn Connector,
        interpreters: &InterpreterSuite,
        runs_cache: &mut InterpreterRunCache,
        now_ms: i64,
        errors: &mut Vec<SyncItemError>,
    ) -> Result<BackfillOutcome> {
        if scanned.cloud_only {
            drop(already_materialized);
            return Ok(BackfillOutcome {
                updated: false,
                had_error: false,
            });
        }

        // Markdown uses the bounded plain text already in the Catalog. In particular,
        // upgrading an unchanged remote note never needs another materialization.
        if markdown::eligible(scanned) {
            drop(already_materialized);
            let current = runs_cache.has_current(
                item_id,
                InterpreterStage::Markdown,
                markdown::NAME,
                markdown::version(),
            );
            return Ok(BackfillOutcome {
                updated: !current
                    && self.backfill_markdown(item_id, &scanned.relative_path, now_ms)?,
                had_error: false,
            });
        }

        // Phase 1: Determine which stages need work (consulting in-memory `runs_cache` first,
        // and queueing missing `interpreter_runs` markers when legacy Catalog rows already match).
        let need_document =
            self.stage_needs_document_backfill(item_id, scanned, interpreters, runs_cache)?;
        let need_pdf = self.stage_needs_pdf_backfill(item_id, scanned, interpreters, runs_cache)?;
        let need_ocr =
            self.stage_needs_ocr_backfill(item_id, scanned, need_pdf, interpreters, runs_cache)?;
        let need_visual =
            self.stage_needs_visual_backfill(item_id, scanned, interpreters, runs_cache)?;
        let need_speech =
            self.stage_needs_speech_backfill(item_id, scanned, interpreters, runs_cache)?;

        if !need_document && !need_pdf && !need_ocr && !need_visual && !need_speech {
            drop(already_materialized);
            return Ok(BackfillOutcome {
                updated: false,
                had_error: false,
            });
        }

        // Phase 2: Reuse an already-materialized copy or materialize AT MOST ONCE across stages.
        let materialized = match already_materialized {
            Some(m) => m,
            None => match connector.materialize(&scanned.locator) {
                Ok(m) => m,
                Err(err) => {
                    errors.push(SyncItemError {
                        locator: scanned.locator.clone(),
                        message: err.to_string(),
                    });
                    return Ok(BackfillOutcome {
                        updated: false,
                        had_error: true,
                    });
                }
            },
        };
        let local_path = materialized.path();

        let mut had_error = false;

        // Phase 3: For Video/Audio, probe media container ONCE and load/slice segments ONCE.
        let needs_media_probe = matches!(
            scanned.media_kind,
            ItemMediaKind::Video | ItemMediaKind::Audio
        ) && (need_ocr || need_visual || need_speech);

        let mut media_probe: Option<MediaProbe> = None;
        let mut loaded_segments: Option<LoadedSegments> = None;
        let mut sliced_new_segments: Option<Vec<VideoSegmentSpec>> = None;

        if needs_media_probe {
            match probe_media(local_path) {
                Ok(probe) => {
                    media_probe = Some(probe);
                    let existing_segs = self.load_item_segments(item_id)?;
                    if existing_segs.is_empty() {
                        // Only slice segments if we have a stream that uses them.
                        let should_slice = (scanned.media_kind == ItemMediaKind::Video
                            && (need_ocr || need_visual)
                            && probe.has_video)
                            || (need_speech && probe.has_audio);
                        if should_slice {
                            let specs = plan_segments(
                                probe.duration_ms,
                                interpreters.video_segment_window_ms(),
                            );
                            sliced_new_segments = Some(specs);
                        }
                    } else {
                        let specs = existing_segs.iter().map(|(_, s)| *s).collect();
                        loaded_segments = Some((existing_segs, specs));
                    }
                }
                Err(err) => {
                    errors.push(SyncItemError {
                        locator: scanned.locator.clone(),
                        message: err.to_string(),
                    });
                    had_error = true;
                }
            }
        }

        let effective_specs: &[VideoSegmentSpec] = if let Some(ref specs) = sliced_new_segments {
            specs.as_slice()
        } else if let Some((_, ref specs)) = loaded_segments {
            specs.as_slice()
        } else {
            &[]
        };

        // Phase 4: Compute outputs for each needed stage while `materialized` is alive.
        let mut document_output: Option<String> = None;
        if need_document
            && let Some(format) =
                document::resolve_format_for_text_item(local_path, scanned.document_format)
        {
            match interpreters.document().extract_text(local_path, format) {
                Ok(text) => document_output = Some(text),
                Err(err) => {
                    errors.push(SyncItemError {
                        locator: scanned.locator.clone(),
                        message: err.to_string(),
                    });
                    had_error = true;
                }
            }
        }

        let mut pdf_output: Option<String> = None;
        if need_pdf {
            match interpreters.pdf().extract_text(local_path) {
                Ok(text) => pdf_output = Some(text),
                Err(err) => {
                    errors.push(SyncItemError {
                        locator: scanned.locator.clone(),
                        message: err.to_string(),
                    });
                    had_error = true;
                }
            }
        }

        let mut image_ocr_output: Option<String> = None;
        let mut pdf_ocr_action: Option<PdfOcrBackfillAction> = None;
        let mut video_ocr_output: Option<Vec<SegmentOcrText>> = None;
        let mut visual_output: Option<Vec<ComputedEmbedding>> = None;
        let mut speech_output: Option<Vec<AlignedSegmentTranscript>> = None;

        if scanned.media_kind == ItemMediaKind::Pdf
            && let Some(renderer) = interpreters.pdf_renderer()
            && interpreters.pdf_ocr_available()
        {
            if need_pdf {
                if let Some(ref text) = pdf_output {
                    if !pdf::needs_ocr_fallback(text) {
                        pdf_ocr_action = Some(PdfOcrBackfillAction::SkipHasPdfText);
                    } else {
                        let ocr = interpreters.ocr();
                        let ocr_version = effective_stage_version(
                            ItemMediaKind::Pdf,
                            InterpreterStage::Ocr,
                            ocr.version(),
                        );
                        let already_ocred = runs_cache.has_current(
                            item_id,
                            InterpreterStage::Ocr,
                            ocr.name(),
                            &ocr_version,
                        ) && !self.item_has_non_empty_pdf_text(item_id)?;
                        if !already_ocred {
                            match pdf::extract_pdf_ocr_text(
                                local_path,
                                renderer,
                                ocr,
                                MAX_PDF_OCR_PAGES,
                            ) {
                                Ok(ocr_text) => {
                                    pdf_ocr_action = Some(PdfOcrBackfillAction::Computed(ocr_text));
                                }
                                Err(err) => {
                                    errors.push(SyncItemError {
                                        locator: scanned.locator.clone(),
                                        message: err.to_string(),
                                    });
                                    had_error = true;
                                }
                            }
                        }
                    }
                }
            } else if need_ocr {
                match pdf::extract_pdf_ocr_text(
                    local_path,
                    renderer,
                    interpreters.ocr(),
                    MAX_PDF_OCR_PAGES,
                ) {
                    Ok(ocr_text) => {
                        pdf_ocr_action = Some(PdfOcrBackfillAction::Computed(ocr_text));
                    }
                    Err(err) => {
                        errors.push(SyncItemError {
                            locator: scanned.locator.clone(),
                            message: err.to_string(),
                        });
                        had_error = true;
                    }
                }
            }
        }

        if need_ocr && scanned.media_kind == ItemMediaKind::Image {
            match interpreters.ocr().extract_text(local_path) {
                Ok(text) => image_ocr_output = Some(text),
                Err(err) => {
                    errors.push(SyncItemError {
                        locator: scanned.locator.clone(),
                        message: err.to_string(),
                    });
                    had_error = true;
                }
            }
        }

        if scanned.media_kind == ItemMediaKind::Video
            && need_visual
            && need_ocr
            && let (Some(visual), Some(probe)) = (interpreters.visual(), media_probe.as_ref())
        {
            match compute_video_visual_and_ocr(
                local_path,
                effective_specs,
                visual,
                interpreters.ocr(),
                Some(probe),
            ) {
                Ok(outcome) => {
                    match outcome.embeddings {
                        Ok(embs) => visual_output = Some(embs),
                        Err(err) => {
                            errors.push(SyncItemError {
                                locator: scanned.locator.clone(),
                                message: err.to_string(),
                            });
                            had_error = true;
                        }
                    }
                    match outcome.ocr_entries {
                        Ok(ocr_entries) => video_ocr_output = Some(ocr_entries),
                        Err(err) => {
                            errors.push(SyncItemError {
                                locator: scanned.locator.clone(),
                                message: err.to_string(),
                            });
                            had_error = true;
                        }
                    }
                }
                Err(err) => {
                    errors.push(SyncItemError {
                        locator: scanned.locator.clone(),
                        message: err.to_string(),
                    });
                    had_error = true;
                }
            }
        } else {
            if need_ocr
                && scanned.media_kind == ItemMediaKind::Video
                && let Some(ref probe) = media_probe
            {
                match compute_video_segment_ocr(
                    local_path,
                    scanned.media_kind,
                    effective_specs,
                    interpreters.ocr(),
                    Some(probe),
                ) {
                    Ok(entries) => video_ocr_output = Some(entries),
                    Err(err) => {
                        errors.push(SyncItemError {
                            locator: scanned.locator.clone(),
                            message: err.to_string(),
                        });
                        had_error = true;
                    }
                }
            }

            if need_visual
                && let Some(visual) = interpreters.visual()
                && (scanned.media_kind == ItemMediaKind::Image || media_probe.is_some())
            {
                match compute_visual_embeddings_for_item(
                    local_path,
                    scanned.media_kind,
                    effective_specs,
                    Some(visual),
                    media_probe.as_ref(),
                ) {
                    Ok(embs) => visual_output = Some(embs),
                    Err(err) => {
                        errors.push(SyncItemError {
                            locator: scanned.locator.clone(),
                            message: err.to_string(),
                        });
                        had_error = true;
                    }
                }
            }
        }

        if need_speech
            && let (Some(speech), Some(probe)) = (interpreters.speech(), media_probe.as_ref())
        {
            if !probe.has_audio {
                speech_output = Some(Vec::new());
            } else {
                match compute_transcripts_for_item(
                    local_path,
                    scanned.media_kind,
                    effective_specs,
                    Some(speech),
                    Some(probe),
                ) {
                    Ok(transcripts) => speech_output = Some(transcripts),
                    Err(err) => {
                        errors.push(SyncItemError {
                            locator: scanned.locator.clone(),
                            message: err.to_string(),
                        });
                        had_error = true;
                    }
                }
            }
        }

        // Release any temporary cloud copy before opening the SQLite write transaction (ADR 0002).
        drop(materialized);

        let any_stage_computed = document_output.is_some()
            || pdf_output.is_some()
            || pdf_ocr_action.is_some()
            || image_ocr_output.is_some()
            || video_ocr_output.is_some()
            || visual_output.is_some()
            || speech_output.is_some();
        if !any_stage_computed {
            return Ok(BackfillOutcome {
                updated: false,
                had_error,
            });
        }

        // Phase 5: Commit all succeeded stages in ONE transaction.
        let existing_doc_state: Option<(Option<String>, i64)> = if document_output.is_some() {
            let prev_doc: Option<String> = self
                .conn
                .prepare_cached(
                    "SELECT content FROM interpretations
                     WHERE item_id = ?1 AND segment_id IS NULL AND kind = 'document_text'
                     ORDER BY id ASC LIMIT 1",
                )?
                .query_row(params![item_id], |row| row.get(0))
                .optional()?;
            let prev_plain = self.count_item_interpretations(item_id, "text", false)?;
            Some((prev_doc, prev_plain))
        } else {
            None
        };
        let existing_any_pdf = if pdf_output.is_some() || pdf_ocr_action.is_some() {
            self.count_item_interpretations(item_id, "pdf_text", false)?
        } else {
            0
        };
        let existing_any_pdf_ocr = if pdf_output.is_some() {
            self.count_item_interpretations(item_id, "ocr", false)?
        } else {
            0
        };
        let existing_pdf_ocr_state: Option<(Option<String>, i64, bool)> =
            if pdf_ocr_action.is_some() {
                let prev_ocr: Option<String> = self
                    .conn
                    .prepare_cached(
                        "SELECT content FROM interpretations
                         WHERE item_id = ?1 AND segment_id IS NULL AND kind = 'ocr'
                         ORDER BY id ASC LIMIT 1",
                    )?
                    .query_row(params![item_id], |row| row.get(0))
                    .optional()?;
                let prev_summary =
                    self.count_item_interpretations(item_id, "locator_summary", false)?;
                let has_non_empty_pdf = self.item_has_non_empty_pdf_text(item_id)?;
                Some((prev_ocr, prev_summary, has_non_empty_pdf))
            } else {
                None
            };
        let existing_any_img_ocr = if image_ocr_output.is_some() {
            self.count_item_interpretations(item_id, "ocr", false)?
        } else {
            0
        };
        let existing_any_vid_ocr = if video_ocr_output.is_some() {
            self.count_item_interpretations(item_id, "ocr", true)?
        } else {
            0
        };
        let existing_any_visual: i64 = if visual_output.is_some() {
            let mut stmt = self
                .conn
                .prepare_cached("SELECT COUNT(*) FROM embeddings WHERE item_id = ?1")?;
            stmt.query_row(params![item_id], |row| row.get(0))?
        } else {
            0
        };
        let existing_any_speech: i64 = if speech_output.is_some() {
            let mut stmt = self.conn.prepare_cached(
                "SELECT COUNT(*) FROM interpretations WHERE item_id = ?1 AND kind = 'transcript'",
            )?;
            stmt.query_row(params![item_id], |row| row.get(0))?
        } else {
            0
        };

        let tx = self.conn.transaction()?;
        let mut any_updated = false;

        let inserted_segments: Vec<(i64, VideoSegmentSpec)> =
            if let Some(ref specs) = sliced_new_segments {
                replace_item_segments(&tx, item_id, specs)?
            } else if let Some((segs, _)) = loaded_segments {
                segs
            } else {
                Vec::new()
            };

        if let Some(content) = document_output {
            let doc = interpreters.document();
            let (prev_doc, prev_plain) = existing_doc_state.unwrap_or((None, 0));
            let non_empty = !content.trim().is_empty();
            let target_content = non_empty.then_some(content.as_str());
            let changed = prev_doc.as_deref() != target_content || prev_plain > 0;
            record_interpreter_run(
                &tx,
                item_id,
                InterpreterStage::Document,
                doc.name(),
                doc.version(),
                now_ms,
            )?;
            runs_cache.set_recorded(
                item_id,
                InterpreterStage::Document,
                doc.name(),
                doc.version(),
            );
            if changed {
                if prev_plain > 0 {
                    clear_item_interpretation_kind(&tx, item_id, InterpretationKind::Text)?;
                }
                if non_empty {
                    let interp = Interpretation {
                        interpreter_name: doc.name().to_string(),
                        interpreter_version: doc.version().to_string(),
                        kind: InterpretationKind::DocumentText,
                        content,
                    };
                    replace_item_interpretation(
                        &tx,
                        item_id,
                        &scanned.relative_path,
                        Some(&interp),
                        now_ms,
                    )?;
                } else {
                    clear_item_interpretation_kind(&tx, item_id, InterpretationKind::DocumentText)?;
                }
                any_updated = true;
            } else if prev_doc.is_some() {
                tx.execute(
                    "UPDATE interpretations SET interpreter_name=?1, interpreter_version=?2
                     WHERE item_id=?3 AND segment_id IS NULL AND kind='document_text'",
                    params![doc.name(), doc.version(), item_id],
                )?;
            }
        }

        let pdf_ocr_has_text = matches!(
            &pdf_ocr_action,
            Some(PdfOcrBackfillAction::Computed(text)) if !text.trim().is_empty()
        );
        if let Some(content) = pdf_output {
            let pdf = interpreters.pdf();
            record_interpreter_run(
                &tx,
                item_id,
                InterpreterStage::Pdf,
                pdf.name(),
                pdf.version(),
                now_ms,
            )?;
            runs_cache.set_recorded(item_id, InterpreterStage::Pdf, pdf.name(), pdf.version());
            if content.trim().is_empty() && pdf_ocr_has_text {
                if existing_any_pdf > 0 {
                    clear_item_interpretation_kind(&tx, item_id, InterpretationKind::PdfText)?;
                    any_updated = true;
                }
            } else if !content.trim().is_empty() || existing_any_pdf > 0 {
                let non_empty_pdf = !pdf::needs_ocr_fallback(&content);
                let interp = Interpretation {
                    interpreter_name: pdf.name().to_string(),
                    interpreter_version: pdf.version().to_string(),
                    kind: InterpretationKind::PdfText,
                    content,
                };
                replace_item_interpretation(
                    &tx,
                    item_id,
                    &scanned.relative_path,
                    Some(&interp),
                    now_ms,
                )?;
                // Always clear any prior scanned-PDF `ocr` fallback once native `pdf_text` exists,
                // even when PDF OCR is unavailable on this host (e.g. Linux or missing Poppler).
                if non_empty_pdf && existing_any_pdf_ocr > 0 {
                    clear_item_interpretation_kind(&tx, item_id, InterpretationKind::Ocr)?;
                }
                any_updated = true;
            }
        }

        if let Some(action) = pdf_ocr_action {
            let ocr = interpreters.ocr();
            let ocr_version =
                effective_stage_version(ItemMediaKind::Pdf, InterpreterStage::Ocr, ocr.version());
            record_interpreter_run(
                &tx,
                item_id,
                InterpreterStage::Ocr,
                ocr.name(),
                &ocr_version,
                now_ms,
            )?;
            runs_cache.set_recorded(item_id, InterpreterStage::Ocr, ocr.name(), &ocr_version);
            let (prev_ocr, prev_summary, had_non_empty_pdf) =
                existing_pdf_ocr_state.unwrap_or((None, 0, false));
            match action {
                PdfOcrBackfillAction::SkipHasPdfText => {
                    if prev_ocr.is_some() {
                        clear_item_interpretation_kind(&tx, item_id, InterpretationKind::Ocr)?;
                        any_updated = true;
                    }
                }
                PdfOcrBackfillAction::Computed(content) => {
                    if !content.trim().is_empty() {
                        if !had_non_empty_pdf && existing_any_pdf > 0 {
                            clear_item_interpretation_kind(
                                &tx,
                                item_id,
                                InterpretationKind::PdfText,
                            )?;
                            any_updated = true;
                        }
                        if prev_ocr.as_deref() != Some(content.as_str()) {
                            let interp = Interpretation {
                                interpreter_name: ocr.name().to_string(),
                                interpreter_version: ocr_version,
                                kind: InterpretationKind::Ocr,
                                content,
                            };
                            replace_item_interpretation(
                                &tx,
                                item_id,
                                &scanned.relative_path,
                                Some(&interp),
                                now_ms,
                            )?;
                            any_updated = true;
                        } else {
                            tx.execute(
                                "UPDATE interpretations SET interpreter_name=?1, interpreter_version=?2
                                 WHERE item_id=?3 AND segment_id IS NULL AND kind='ocr'",
                                params![ocr.name(), ocr_version, item_id],
                            )?;
                        }
                    } else if prev_ocr.is_some() {
                        if existing_any_pdf > 0 || prev_summary > 0 {
                            clear_item_interpretation_kind(&tx, item_id, InterpretationKind::Ocr)?;
                            any_updated = true;
                        } else if prev_ocr.as_deref() == Some("") {
                            tx.execute(
                                "UPDATE interpretations SET interpreter_name=?1, interpreter_version=?2
                                 WHERE item_id=?3 AND segment_id IS NULL AND kind='ocr'",
                                params![ocr.name(), ocr_version, item_id],
                            )?;
                        } else {
                            // Keep an empty row so filename lookup via `interpretations_fts` survives.
                            let interp = Interpretation {
                                interpreter_name: ocr.name().to_string(),
                                interpreter_version: ocr_version,
                                kind: InterpretationKind::Ocr,
                                content: String::new(),
                            };
                            replace_item_interpretation(
                                &tx,
                                item_id,
                                &scanned.relative_path,
                                Some(&interp),
                                now_ms,
                            )?;
                            any_updated = true;
                        }
                    }
                }
            }
        }

        if let Some(content) = image_ocr_output {
            let ocr = interpreters.ocr();
            record_interpreter_run(
                &tx,
                item_id,
                InterpreterStage::Ocr,
                ocr.name(),
                ocr.version(),
                now_ms,
            )?;
            runs_cache.set_recorded(item_id, InterpreterStage::Ocr, ocr.name(), ocr.version());
            if !content.trim().is_empty() || existing_any_img_ocr > 0 {
                let interp = Interpretation {
                    interpreter_name: ocr.name().to_string(),
                    interpreter_version: ocr.version().to_string(),
                    kind: InterpretationKind::Ocr,
                    content,
                };
                replace_item_interpretation(
                    &tx,
                    item_id,
                    &scanned.relative_path,
                    Some(&interp),
                    now_ms,
                )?;
                any_updated = true;
            }
        }

        if let Some(computed_ocr) = video_ocr_output {
            let ocr = interpreters.ocr();
            let ocr_version =
                effective_stage_version(scanned.media_kind, InterpreterStage::Ocr, ocr.version());
            record_interpreter_run(
                &tx,
                item_id,
                InterpreterStage::Ocr,
                ocr.name(),
                &ocr_version,
                now_ms,
            )?;
            runs_cache.set_recorded(item_id, InterpreterStage::Ocr, ocr.name(), &ocr_version);
            if !computed_ocr.is_empty() || existing_any_vid_ocr > 0 {
                replace_item_segment_ocr(
                    &tx,
                    item_id,
                    &scanned.relative_path,
                    ocr.name(),
                    &ocr_version,
                    &inserted_segments,
                    &computed_ocr,
                    now_ms,
                )?;
                any_updated = true;
            }
        }

        if let Some(computed_embeddings) = visual_output
            && let Some(visual) = interpreters.visual()
        {
            let visual_version = effective_stage_version(
                scanned.media_kind,
                InterpreterStage::Visual,
                visual.version(),
            );
            record_interpreter_run(
                &tx,
                item_id,
                InterpreterStage::Visual,
                visual.name(),
                &visual_version,
                now_ms,
            )?;
            runs_cache.set_recorded(
                item_id,
                InterpreterStage::Visual,
                visual.name(),
                &visual_version,
            );
            if !computed_embeddings.is_empty() || existing_any_visual > 0 {
                replace_item_embeddings(
                    &tx,
                    item_id,
                    visual.name(),
                    &visual_version,
                    &inserted_segments,
                    &computed_embeddings,
                    now_ms,
                )?;
                any_updated = true;
            }
        }

        if let Some(computed_transcripts) = speech_output
            && let Some(speech) = interpreters.speech()
        {
            record_interpreter_run(
                &tx,
                item_id,
                InterpreterStage::Speech,
                speech.name(),
                speech.version(),
                now_ms,
            )?;
            runs_cache.set_recorded(
                item_id,
                InterpreterStage::Speech,
                speech.name(),
                speech.version(),
            );
            if !computed_transcripts.is_empty() || existing_any_speech > 0 {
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
                any_updated = true;
            }
        }

        if any_updated {
            // Stored text changed, so any `text_embedding` for this Item is stale.
            invalidate_item_text_embedding(&tx, item_id)?;
            tx.execute(
                "UPDATE items SET last_seen_at_ms = ?1, indexed_at_ms = ?1 WHERE id = ?2",
                params![now_ms, item_id],
            )?;
        }
        tx.commit()?;

        Ok(BackfillOutcome {
            updated: any_updated,
            had_error,
        })
    }

    fn backfill_markdown(&mut self, item_id: i64, relative_path: &str, now: i64) -> Result<bool> {
        let (text, previous): (Option<String>, Option<String>) = self.conn.prepare_cached(
            "SELECT (SELECT content FROM interpretations WHERE item_id=?1 AND segment_id IS NULL AND kind='text'),
                    (SELECT content FROM interpretations WHERE item_id=?1 AND segment_id IS NULL AND kind='markdown')"
        )?.query_row([item_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let metadata = text.as_deref().and_then(markdown::extract);
        let changed = previous.as_deref() != metadata.as_ref().map(|m| m.content.as_str());
        let tx = self.conn.transaction()?;
        if changed {
            if let Some(ref metadata) = metadata {
                replace_item_interpretation(&tx, item_id, relative_path, Some(metadata), now)?;
            } else {
                clear_item_interpretation_kind(&tx, item_id, InterpretationKind::Markdown)?;
            }
            invalidate_item_text_embedding(&tx, item_id)?;
            tx.execute(
                "UPDATE items SET last_seen_at_ms=?1, indexed_at_ms=?1 WHERE id=?2",
                params![now, item_id],
            )?;
        } else if metadata.is_some() {
            tx.execute(
                "UPDATE interpretations SET interpreter_name=?1, interpreter_version=?2
                        WHERE item_id=?3 AND segment_id IS NULL AND kind='markdown'",
                params![markdown::NAME, markdown::version(), item_id],
            )?;
        }
        record_interpreter_run(
            &tx,
            item_id,
            InterpreterStage::Markdown,
            markdown::NAME,
            markdown::version(),
            now,
        )?;
        tx.commit()?;
        Ok(changed)
    }

    fn stage_needs_document_backfill(
        &self,
        item_id: i64,
        scanned: &ScannedItem,
        interpreters: &InterpreterSuite,
        runs_cache: &mut InterpreterRunCache,
    ) -> Result<bool> {
        if scanned.media_kind != ItemMediaKind::Text {
            return Ok(false);
        }
        let doc = interpreters.document();
        if runs_cache.has_current(
            item_id,
            InterpreterStage::Document,
            doc.name(),
            doc.version(),
        ) {
            return Ok(false);
        }
        if !document::eligible(scanned) && !runs_cache.has_any(item_id, InterpreterStage::Document)
        {
            if crate::connector::is_explicit_plain_text_extension(Path::new(&scanned.relative_path))
            {
                return Ok(false);
            }
            let has_doc_row = self.count_item_interpretations(item_id, "document_text", false)?;
            if has_doc_row == 0 {
                let legacy_raw_rtf: Option<String> = self
                    .conn
                    .prepare_cached(
                        "SELECT content FROM interpretations
                         WHERE item_id = ?1 AND segment_id IS NULL AND kind = 'text'
                         ORDER BY id ASC LIMIT 1",
                    )?
                    .query_row(params![item_id], |row| row.get(0))
                    .optional()?;
                let looks_like_rtf = legacy_raw_rtf.as_deref().is_some_and(|c| {
                    document::strip_utf8_bom_and_ws(c.as_bytes()).starts_with(b"{\\rtf")
                });
                if !looks_like_rtf {
                    return Ok(false);
                }
            }
        }
        let existing_match: i64 = self
            .conn
            .prepare_cached(
                "SELECT COUNT(*) FROM interpretations
                 WHERE item_id = ?1
                   AND segment_id IS NULL
                   AND kind = 'document_text'
                   AND interpreter_name = ?2
                   AND interpreter_version = ?3",
            )?
            .query_row(params![item_id, doc.name(), doc.version()], |row| {
                row.get(0)
            })?;
        let stale_plain = self.count_item_interpretations(item_id, "text", false)?;
        if existing_match > 0 && stale_plain == 0 {
            runs_cache.queue_marker(
                item_id,
                InterpreterStage::Document,
                doc.name(),
                doc.version(),
            );
            return Ok(false);
        }
        Ok(true)
    }

    fn stage_needs_pdf_backfill(
        &self,
        item_id: i64,
        scanned: &ScannedItem,
        interpreters: &InterpreterSuite,
        runs_cache: &mut InterpreterRunCache,
    ) -> Result<bool> {
        if scanned.media_kind != ItemMediaKind::Pdf {
            return Ok(false);
        }
        let pdf = interpreters.pdf();
        if runs_cache.has_current(item_id, InterpreterStage::Pdf, pdf.name(), pdf.version()) {
            return Ok(false);
        }
        let existing_match: i64 = self
            .conn
            .prepare_cached(
                "SELECT COUNT(*) FROM interpretations
             WHERE item_id = ?1
               AND segment_id IS NULL
               AND kind = 'pdf_text'
               AND interpreter_name = ?2
               AND interpreter_version = ?3",
            )?
            .query_row(params![item_id, pdf.name(), pdf.version()], |row| {
                row.get(0)
            })?;
        if existing_match > 0 {
            runs_cache.queue_marker(item_id, InterpreterStage::Pdf, pdf.name(), pdf.version());
            return Ok(false);
        }
        Ok(true)
    }

    fn stage_needs_ocr_backfill(
        &self,
        item_id: i64,
        scanned: &ScannedItem,
        need_pdf: bool,
        interpreters: &InterpreterSuite,
        runs_cache: &mut InterpreterRunCache,
    ) -> Result<bool> {
        let ocr = interpreters.ocr();
        if !ocr.available() {
            return Ok(false);
        }
        match scanned.media_kind {
            ItemMediaKind::Image => {
                if runs_cache.has_current(item_id, InterpreterStage::Ocr, ocr.name(), ocr.version())
                {
                    return Ok(false);
                }
                let existing_match: i64 = self
                    .conn
                    .prepare_cached(
                        "SELECT COUNT(*) FROM interpretations
                         WHERE item_id = ?1
                           AND segment_id IS NULL
                           AND kind = 'ocr'
                           AND interpreter_name = ?2
                           AND interpreter_version = ?3",
                    )?
                    .query_row(params![item_id, ocr.name(), ocr.version()], |row| {
                        row.get(0)
                    })?;
                if existing_match > 0 {
                    runs_cache.queue_marker(
                        item_id,
                        InterpreterStage::Ocr,
                        ocr.name(),
                        ocr.version(),
                    );
                    return Ok(false);
                }
                let any_ocr = self.count_item_interpretations(item_id, "ocr", false)?;
                let has_any_ocr_run = runs_cache.has_any(item_id, InterpreterStage::Ocr);
                // Legacy Catalog safeguard: if an Apple Photos image had empty Apple Vision OCR
                // and fell back to a connector summary before `interpreter_runs` existed, record
                // its marker without re-running OCR unless an older OCR run/interpretation existed.
                // Scoped strictly to Apple Photos + Apple Vision so Mail/Messages/Notes attachments
                // synced before Tesseract was installed still backfill cleanly once OCR becomes available.
                if ocr.name() == "apple_vision_ocr"
                    && scanned.locator.starts_with(crate::connector::PHOTOS_SCHEME)
                    && scanned.metadata_note.is_some()
                    && any_ocr == 0
                    && !has_any_ocr_run
                {
                    runs_cache.queue_marker(
                        item_id,
                        InterpreterStage::Ocr,
                        ocr.name(),
                        ocr.version(),
                    );
                    return Ok(false);
                }
                Ok(true)
            }
            ItemMediaKind::Video => {
                let ocr_version = effective_stage_version(
                    scanned.media_kind,
                    InterpreterStage::Ocr,
                    ocr.version(),
                );
                if runs_cache.has_current(item_id, InterpreterStage::Ocr, ocr.name(), &ocr_version)
                {
                    return Ok(false);
                }
                let existing_match: i64 = self
                    .conn
                    .prepare_cached(
                        "SELECT COUNT(*) FROM interpretations
                         WHERE item_id = ?1
                           AND segment_id IS NOT NULL
                           AND kind = 'ocr'
                           AND interpreter_name = ?2
                           AND interpreter_version = ?3",
                    )?
                    .query_row(params![item_id, ocr.name(), &ocr_version], |row| row.get(0))?;
                if existing_match > 0 {
                    runs_cache.queue_marker(
                        item_id,
                        InterpreterStage::Ocr,
                        ocr.name(),
                        &ocr_version,
                    );
                    return Ok(false);
                }
                Ok(true)
            }
            ItemMediaKind::Pdf => {
                if need_pdf {
                    // `need_pdf` already triggers materialization; Phase 4 reconciles OCR against
                    // the freshly extracted `pdf_text` once it completes.
                    return Ok(false);
                }
                let ocr_version = effective_stage_version(
                    scanned.media_kind,
                    InterpreterStage::Ocr,
                    ocr.version(),
                );
                if runs_cache.has_current(item_id, InterpreterStage::Ocr, ocr.name(), &ocr_version)
                {
                    return Ok(false);
                }
                if !interpreters.pdf_ocr_available() {
                    return Ok(false);
                }
                let existing_match: i64 = self
                    .conn
                    .prepare_cached(
                        "SELECT COUNT(*) FROM interpretations
                         WHERE item_id = ?1
                           AND segment_id IS NULL
                           AND kind = 'ocr'
                           AND interpreter_name = ?2
                           AND interpreter_version = ?3",
                    )?
                    .query_row(params![item_id, ocr.name(), &ocr_version], |row| row.get(0))?;
                if existing_match > 0 {
                    runs_cache.queue_marker(
                        item_id,
                        InterpreterStage::Ocr,
                        ocr.name(),
                        &ocr_version,
                    );
                    return Ok(false);
                }
                if self.item_has_non_empty_pdf_text(item_id)? {
                    runs_cache.queue_marker(
                        item_id,
                        InterpreterStage::Ocr,
                        ocr.name(),
                        &ocr_version,
                    );
                    return Ok(false);
                }
                Ok(true)
            }
            ItemMediaKind::Text | ItemMediaKind::Audio => Ok(false),
        }
    }

    fn stage_needs_visual_backfill(
        &self,
        item_id: i64,
        scanned: &ScannedItem,
        interpreters: &InterpreterSuite,
        runs_cache: &mut InterpreterRunCache,
    ) -> Result<bool> {
        let Some(visual) = interpreters.visual() else {
            return Ok(false);
        };
        if !matches!(
            scanned.media_kind,
            ItemMediaKind::Image | ItemMediaKind::Video
        ) {
            return Ok(false);
        }
        let visual_version = effective_stage_version(
            scanned.media_kind,
            InterpreterStage::Visual,
            visual.version(),
        );
        if runs_cache.has_current(
            item_id,
            InterpreterStage::Visual,
            visual.name(),
            &visual_version,
        ) {
            return Ok(false);
        }
        let existing_count: i64 = self
            .conn
            .prepare_cached(
                "SELECT COUNT(*) FROM embeddings
                 WHERE item_id = ?1 AND interpreter_name = ?2 AND interpreter_version = ?3",
            )?
            .query_row(params![item_id, visual.name(), &visual_version], |row| {
                row.get(0)
            })?;
        if existing_count > 0 {
            runs_cache.queue_marker(
                item_id,
                InterpreterStage::Visual,
                visual.name(),
                &visual_version,
            );
            return Ok(false);
        }
        Ok(true)
    }

    fn stage_needs_speech_backfill(
        &self,
        item_id: i64,
        scanned: &ScannedItem,
        interpreters: &InterpreterSuite,
        runs_cache: &mut InterpreterRunCache,
    ) -> Result<bool> {
        let Some(speech) = interpreters.speech() else {
            return Ok(false);
        };
        if !matches!(
            scanned.media_kind,
            ItemMediaKind::Video | ItemMediaKind::Audio
        ) {
            return Ok(false);
        }
        if runs_cache.has_current(
            item_id,
            InterpreterStage::Speech,
            speech.name(),
            speech.version(),
        ) {
            return Ok(false);
        }
        let existing_count: i64 = self
            .conn
            .prepare_cached(
                "SELECT COUNT(*) FROM interpretations
                 WHERE item_id = ?1
                   AND kind = 'transcript'
                   AND interpreter_name = ?2
                   AND interpreter_version = ?3",
            )?
            .query_row(params![item_id, speech.name(), speech.version()], |row| {
                row.get(0)
            })?;
        if existing_count > 0 {
            runs_cache.queue_marker(
                item_id,
                InterpreterStage::Speech,
                speech.name(),
                speech.version(),
            );
            return Ok(false);
        }
        Ok(true)
    }

    fn item_has_non_empty_pdf_text(&self, item_id: i64) -> Result<bool> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT content FROM interpretations
             WHERE item_id = ?1 AND segment_id IS NULL AND kind = 'pdf_text'",
        )?;
        let mut rows = stmt.query(params![item_id])?;
        while let Some(row) = rows.next()? {
            let content: String = row.get(0)?;
            if !pdf::needs_ocr_fallback(&content) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn count_item_interpretations(
        &self,
        item_id: i64,
        kind: &str,
        segment_scoped: bool,
    ) -> Result<i64> {
        let sql = if segment_scoped {
            "SELECT COUNT(*) FROM interpretations WHERE item_id = ?1 AND segment_id IS NOT NULL AND kind = ?2"
        } else {
            "SELECT COUNT(*) FROM interpretations WHERE item_id = ?1 AND segment_id IS NULL AND kind = ?2"
        };
        let count: i64 = self
            .conn
            .prepare_cached(sql)?
            .query_row(params![item_id, kind], |row| row.get(0))?;
        Ok(count)
    }

    fn load_item_segments(&self, item_id: i64) -> Result<Vec<(i64, VideoSegmentSpec)>> {
        let mut stmt = self.conn.prepare_cached(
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
        Ok(rows)
    }
}
