//! The opt-in `caption` stage (`--captions`, ADR 0016): a local vision model describes each
//! video Item in words, stored as one item-level `caption` Interpretation.
//!
//! Scope is video Items only: the still of a Photos video, or one keyframe per stored Segment of
//! a folder video. It follows ADR 0002 and ADR 0009: only a still or video already on disk is
//! used, an iCloud-only or evicted Item is skipped (never downloaded), and an `rclone` Source is
//! skipped (reading it would fetch a temporary copy). Frames live in an auto-cleaned temporary
//! directory. Because the words land in `interpretations`, lexical search, dense text embeddings
//! and the reranker passage all read them with no search-time model call. The completion marker
//! lives in `interpreter_runs` under stage `caption`; an Item that fails is skipped and retried
//! on the next Sync, and a failure never fails Sync.

use super::interpretations::replace_item_interpretation;
use super::sync::{InterpreterStage, record_interpreter_run};
use super::text_embedding::invalidate_item_text_embedding;
use super::{CaptionReport, Catalog, CatalogError, Result, SyncItemError, now_epoch_ms};

use crate::connector::{ConnectorError, Source, SourceKind, is_still_image_path};
use crate::interpreter::{
    CAPTION_IMAGE_MAX_DIM, CaptionInterpreter, Interpretation, InterpretationKind,
    InterpreterError, InterpreterSuite, extract_keyframe_jpeg, probe_duration_ms,
    probe_has_video_stream, render_bounded_image_jpeg,
};
use rusqlite::params;
use std::path::Path;

struct PendingItem {
    id: i64,
    locator: String,
    relative_path: String,
}

/// What captioning one Item produced.
enum Captioned {
    /// One caption per keyframe, in time order.
    Words(Vec<String>),
    /// The file has no picture to describe (a video container with only sound).
    NoPicture,
}

impl Catalog {
    /// Number of stored caption Interpretations.
    pub fn caption_count(&self) -> Result<usize> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM interpretations WHERE kind = 'caption'",
            [],
            |row| row.get(0),
        )?;
        Ok(n.max(0) as usize)
    }

    /// Runs only the `caption` stage for one Source (or all), from the Items already in the
    /// Catalog, without scanning any Source (`eidx sync --no-scan`). Without a caption
    /// Interpreter on `interpreters` it reports zeros.
    pub fn backfill_captions(
        &mut self,
        source_name: Option<&str>,
        interpreters: &InterpreterSuite,
    ) -> Result<Vec<CaptionReport>> {
        let _guard = self.acquire_mutation_lock()?;
        let sources = match source_name {
            Some(name) => vec![
                self.find_source_by_name(name)?
                    .ok_or_else(|| CatalogError::SourceNotFound(name.to_string()))?,
            ],
            None => self.list_sources()?,
        };
        let mut reports = Vec::with_capacity(sources.len());
        for source in sources {
            reports.push(self.run_caption_stage(&source, interpreters)?);
        }
        Ok(reports)
    }

    /// Removes every caption: the text, its search rows, the stage markers, and the dense chunks
    /// of the Items that had one (so the next semantic pass embeds them without the captions).
    /// Returns the number of captions removed. Source files are never touched.
    pub fn clear_captions(&mut self) -> Result<usize> {
        let _guard = self.acquire_mutation_lock()?;
        let item_ids: Vec<i64> = {
            let mut stmt = self.conn.prepare(
                "SELECT item_id FROM interpretations WHERE kind = 'caption'
                 UNION SELECT item_id FROM interpreter_runs WHERE stage = 'caption'",
            )?;
            stmt.query_map([], |row| row.get(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM interpretations_fts
             WHERE rowid IN (SELECT id FROM interpretations WHERE kind = 'caption')",
            [],
        )?;
        let removed = tx.execute("DELETE FROM interpretations WHERE kind = 'caption'", [])?;
        tx.execute("DELETE FROM interpreter_runs WHERE stage = 'caption'", [])?;
        for item_id in item_ids {
            invalidate_item_text_embedding(&tx, item_id)?;
        }
        tx.commit()?;
        Ok(removed)
    }

    /// Captions every active video Item of `source` whose `caption` marker is missing or stale
    /// for the configured Interpreter. Callers hold the mutation lock.
    pub(super) fn run_caption_stage(
        &mut self,
        source: &Source,
        interpreters: &InterpreterSuite,
    ) -> Result<CaptionReport> {
        let mut report = CaptionReport {
            source_name: source.name.clone(),
            captioned_items: 0,
            keyframes: 0,
            errors: Vec::new(),
        };
        let Some(captioner) = interpreters.caption() else {
            return Ok(report);
        };
        // Reading an rclone Item fetches a temporary copy, which captions never trigger.
        if source.kind == SourceKind::Rclone {
            return Ok(report);
        }
        let pending: Vec<PendingItem> = {
            let mut stmt = self.conn.prepare(
                "SELECT i.id, i.locator, i.relative_path
                 FROM items i
                 LEFT JOIN interpreter_runs r
                        ON r.item_id = i.id AND r.stage = 'caption'
                 WHERE i.source_id = ?1
                   AND i.status = 'active'
                   AND i.media_kind = 'video'
                   AND (r.item_id IS NULL
                        OR r.interpreter_name <> ?2
                        OR r.interpreter_version <> ?3)
                 ORDER BY i.id ASC",
            )?;
            stmt.query_map(
                params![source.id, captioner.name(), captioner.version()],
                |row| {
                    Ok(PendingItem {
                        id: row.get(0)?,
                        locator: row.get(1)?,
                        relative_path: row.get(2)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        if pending.is_empty() {
            return Ok(report);
        }
        let connector = self.connector_for_source(source)?;

        for item in pending {
            // Evicted, cloud-only or moved Items have nothing local to describe: skip quietly.
            let materialized = match connector.materialize(&item.locator) {
                Ok(m) => m,
                Err(ConnectorError::CloudOnlyItem(_) | ConnectorError::SourceMissing(_)) => {
                    continue;
                }
                Err(err) => {
                    report.errors.push(SyncItemError {
                        locator: item.locator,
                        message: err.to_string(),
                    });
                    continue;
                }
            };
            let segments = self.load_caption_segment_midpoints(item.id)?;
            let outcome = caption_item(captioner, materialized.path(), &segments);
            drop(materialized);
            let words = match outcome {
                Ok(Captioned::Words(words)) => words,
                Ok(Captioned::NoPicture) => Vec::new(),
                Err(err) => {
                    let unavailable = matches!(err, InterpreterError::CaptionUnavailable { .. });
                    report.errors.push(SyncItemError {
                        locator: item.locator,
                        message: err.to_string(),
                    });
                    if unavailable {
                        // The backend is down or the model is missing: stop this pass (the
                        // remaining Items retry on the next Sync) instead of failing each.
                        break;
                    }
                    continue;
                }
            };

            let now = now_epoch_ms();
            let tx = self.conn.transaction()?;
            tx.execute(
                "DELETE FROM interpretations_fts
                 WHERE rowid IN (SELECT id FROM interpretations
                                 WHERE item_id = ?1 AND kind = 'caption')",
                params![item.id],
            )?;
            tx.execute(
                "DELETE FROM interpretations WHERE item_id = ?1 AND kind = 'caption'",
                params![item.id],
            )?;
            if !words.is_empty() {
                replace_item_interpretation(
                    &tx,
                    item.id,
                    &item.relative_path,
                    Some(&Interpretation {
                        interpreter_name: captioner.name().to_string(),
                        interpreter_version: captioner.version().to_string(),
                        kind: InterpretationKind::Caption,
                        content: words.join("\n"),
                    }),
                    now,
                )?;
                // Captions are never ranked lexically (ADR 0016), and an extra row in the search
                // table would still shift BM25 scores of every other result. Keep them out.
                tx.execute(
                    "DELETE FROM interpretations_fts
                     WHERE rowid IN (SELECT id FROM interpretations
                                     WHERE item_id = ?1 AND kind = 'caption')",
                    params![item.id],
                )?;
            }
            // The Item's stored text changed, so its dense chunks must be made again.
            invalidate_item_text_embedding(&tx, item.id)?;
            record_interpreter_run(
                &tx,
                item.id,
                InterpreterStage::Caption,
                captioner.name(),
                captioner.version(),
                now,
            )?;
            tx.commit()?;
            if !words.is_empty() {
                report.captioned_items += 1;
                report.keyframes += words.len();
            }
        }
        Ok(report)
    }

    /// Midpoint (ms) of every stored Segment of an Item, in order. Empty for a Photos still or
    /// an Item that has no Segments.
    fn load_caption_segment_midpoints(&self, item_id: i64) -> Result<Vec<i64>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT start_ms, end_ms FROM segments
             WHERE item_id = ?1 ORDER BY segment_index ASC, start_ms ASC",
        )?;
        let mids = stmt
            .query_map(params![item_id], |row| {
                Ok((row.get::<_, i64>(0)? + row.get::<_, i64>(1)?) / 2)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(mids)
    }
}

/// Captions the local file of one video Item: a still is described as it is; a video gets one
/// keyframe per stored Segment midpoint (or one at its middle when it has no Segments).
fn caption_item(
    captioner: &dyn CaptionInterpreter,
    path: &Path,
    segment_midpoints: &[i64],
) -> std::result::Result<Captioned, InterpreterError> {
    let dir = tempfile::Builder::new().prefix("eidx-caption-").tempdir()?;
    let mut frames = Vec::new();
    if is_still_image_path(path) {
        let still = render_bounded_image_jpeg(path, CAPTION_IMAGE_MAX_DIM)?;
        frames.push(still.bytes);
    } else {
        if !probe_has_video_stream(path)? {
            return Ok(Captioned::NoPicture);
        }
        let midpoints: Vec<i64> = if segment_midpoints.is_empty() {
            vec![probe_duration_ms(path)?.max(0) / 2]
        } else {
            segment_midpoints.to_vec()
        };
        for ts in midpoints {
            frames.push(extract_keyframe_jpeg(path, ts, CAPTION_IMAGE_MAX_DIM)?.bytes);
        }
    }
    let mut words = Vec::with_capacity(frames.len());
    for (i, bytes) in frames.iter().enumerate() {
        let frame_path = dir.path().join(format!("frame_{i}.jpg"));
        std::fs::write(&frame_path, bytes)?;
        words.push(captioner.caption_image(&frame_path)?);
    }
    Ok(Captioned::Words(words))
}
