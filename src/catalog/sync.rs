//! Source sync: walk a Connector, diff against the Catalog, and run Interpreters.
//!
//! `Catalog::sync_source` scans every Item in a Source through its Connector and
//! diffs it against the Catalog by size, mtime, and content hash. New or changed
//! Items run the applicable Interpreters (plain text, PDF text, OCR,
//! speech-to-text, Clipstral visual embeddings, video Segment slicing); evicted
//! cloud-only Items are cataloged by metadata only and never downloaded; Items no
//! longer present are marked `stale`. Unchanged Items go to the passes in
//! [`super::backfill`]. The per-stage `interpreter_runs` ledger lives here so idle
//! syncs stay idempotent: an Item is re-interpreted only when its content or an
//! Interpreter's name/version changes.

use super::interpretations::{
    clear_item_embeddings, clear_item_level_interpretations, compute_transcripts_for_item,
    compute_video_segment_ocr, compute_visual_embeddings_for_item, replace_item_embeddings,
    replace_item_interpretation, replace_item_segment_ocr, replace_item_segments,
    replace_item_transcripts,
};
use super::{Catalog, CatalogError, Result, SyncItemError, SyncReport, now_epoch_ms};

use crate::connector::{ItemMediaKind, ItemStatus, LocalFolderConnector, Source};
use crate::interpreter::{Interpretation, InterpretationKind, InterpreterSuite};
use rusqlite::{Connection, params};
use std::collections::{HashMap, HashSet};

impl Catalog {
    pub fn sync_all_sources(&mut self, interpreters: &InterpreterSuite) -> Result<Vec<SyncReport>> {
        let sources = self.list_sources()?;
        let mut reports = Vec::with_capacity(sources.len());
        for source in sources {
            reports.push(self.sync_source_record(&source, interpreters)?);
        }
        Ok(reports)
    }

    pub fn sync_source(
        &mut self,
        source_name: &str,
        interpreters: &InterpreterSuite,
    ) -> Result<SyncReport> {
        let source = self
            .find_source_by_name(source_name)?
            .ok_or_else(|| CatalogError::SourceNotFound(source_name.to_string()))?;
        self.sync_source_record(&source, interpreters)
    }

    fn sync_source_record(
        &mut self,
        source: &Source,
        interpreters: &InterpreterSuite,
    ) -> Result<SyncReport> {
        let _mutation_guard = self.acquire_mutation_lock()?;
        let connector = self.connector_for_source(source)?;
        let scanned_items = connector.scan()?;
        let existing_items = self.load_existing_items(source.id)?;

        let mut report = SyncReport {
            source_name: source.name.clone(),
            indexed: 0,
            updated: 0,
            skipped: 0,
            marked_stale: 0,
            errors: Vec::new(),
        };

        let now = now_epoch_ms();
        let mut seen_locators = HashSet::with_capacity(scanned_items.len());

        for scanned in scanned_items {
            seen_locators.insert(scanned.locator.clone());

            // Evicted / cloud-only items are cataloged by metadata only — NEVER materialized or downloaded.
            if scanned.cloud_only {
                let content_hash = scanned.content_hash_hint.clone().unwrap_or_else(|| {
                    LocalFolderConnector::hash_str(&format!(
                        "cloud-only:{}:{}:{}",
                        scanned.locator, scanned.size_bytes, scanned.modified_ns
                    ))
                });
                let summary_interp = Interpretation {
                    interpreter_name: "connector_locator_summary".to_string(),
                    interpreter_version: "1".to_string(),
                    kind: InterpretationKind::LocatorSummary,
                    content: scanned.metadata_note.clone().unwrap_or_else(|| {
                        format!(
                            "cloud_only placeholder (not downloaded locally): {}",
                            scanned.relative_path
                        )
                    }),
                };

                if let Some(existing) = existing_items.get(&scanned.locator) {
                    if existing.status == ItemStatus::Active
                        && existing.size_bytes == scanned.size_bytes
                        && existing.modified_ns == scanned.modified_ns
                        && existing.content_hash == content_hash
                    {
                        self.conn.execute(
                            "UPDATE items SET last_seen_at_ms = ?1 WHERE id = ?2",
                            params![now, existing.id],
                        )?;
                        report.skipped += 1;
                        continue;
                    }

                    let tx = self.conn.transaction()?;
                    tx.execute(
                        "UPDATE items
                         SET relative_path = ?1,
                             media_kind = ?2,
                             size_bytes = ?3,
                             modified_ns = ?4,
                             content_hash = ?5,
                             status = 'active',
                             last_seen_at_ms = ?6,
                             indexed_at_ms = ?6
                         WHERE id = ?7",
                        params![
                            scanned.relative_path,
                            scanned.media_kind.as_str(),
                            scanned.size_bytes as i64,
                            scanned.modified_ns,
                            content_hash,
                            now,
                            existing.id
                        ],
                    )?;
                    clear_item_level_interpretations(&tx, existing.id)?;
                    replace_item_interpretation(
                        &tx,
                        existing.id,
                        &scanned.relative_path,
                        Some(&summary_interp),
                        now,
                    )?;
                    clear_item_embeddings(&tx, existing.id)?;
                    clear_item_interpreter_runs(&tx, existing.id)?;
                    tx.commit()?;
                    report.updated += 1;
                } else {
                    let tx = self.conn.transaction()?;
                    tx.execute(
                        "INSERT INTO items (
                             source_id, locator, relative_path, media_kind,
                             size_bytes, modified_ns, content_hash, status,
                             first_seen_at_ms, last_seen_at_ms, indexed_at_ms
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'active', ?8, ?8, ?8)",
                        params![
                            source.id,
                            scanned.locator,
                            scanned.relative_path,
                            scanned.media_kind.as_str(),
                            scanned.size_bytes as i64,
                            scanned.modified_ns,
                            content_hash,
                            now
                        ],
                    )?;
                    let item_id = tx.last_insert_rowid();
                    replace_item_interpretation(
                        &tx,
                        item_id,
                        &scanned.relative_path,
                        Some(&summary_interp),
                        now,
                    )?;
                    tx.commit()?;
                    report.indexed += 1;
                }
                continue;
            }

            if let Some(existing) = existing_items.get(&scanned.locator) {
                if existing.status == ItemStatus::Active
                    && existing.size_bytes == scanned.size_bytes
                    && existing.modified_ns == scanned.modified_ns
                {
                    if let Some(updated) = self.backfill_unchanged_active_item(
                        existing.id,
                        &scanned,
                        connector.as_ref(),
                        interpreters,
                        now,
                        &mut report.errors,
                    )? {
                        if updated {
                            report.updated += 1;
                        } else {
                            self.conn.execute(
                                "UPDATE items SET last_seen_at_ms = ?1 WHERE id = ?2",
                                params![now, existing.id],
                            )?;
                            report.skipped += 1;
                        }
                    }
                    continue;
                }

                let materialized = match connector.materialize(&scanned.locator) {
                    Ok(m) => m,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };
                let local_path = materialized.path();

                let content_hash = match LocalFolderConnector::hash_file(local_path) {
                    Ok(h) => h,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };

                if existing.status == ItemStatus::Active && existing.content_hash == content_hash {
                    drop(materialized);
                    self.conn.execute(
                        "UPDATE items
                         SET size_bytes = ?1, modified_ns = ?2, last_seen_at_ms = ?3
                         WHERE id = ?4",
                        params![
                            scanned.size_bytes as i64,
                            scanned.modified_ns,
                            now,
                            existing.id
                        ],
                    )?;
                    if let Some(updated) = self.backfill_unchanged_active_item(
                        existing.id,
                        &scanned,
                        connector.as_ref(),
                        interpreters,
                        now,
                        &mut report.errors,
                    )? {
                        if updated {
                            report.updated += 1;
                        } else {
                            report.skipped += 1;
                        }
                    }
                    continue;
                }

                let mut interpretation =
                    match interpreters.interpret(local_path, scanned.media_kind) {
                        Ok(interp) => interp,
                        Err(err) => {
                            report.errors.push(SyncItemError {
                                locator: scanned.locator,
                                message: err.to_string(),
                            });
                            continue;
                        }
                    };
                if interpretation
                    .as_ref()
                    .is_none_or(|i| i.content.trim().is_empty())
                    && let Some(ref note) = scanned.metadata_note
                {
                    interpretation = Some(Interpretation {
                        interpreter_name: "connector_locator_summary".to_string(),
                        interpreter_version: "1".to_string(),
                        kind: InterpretationKind::LocatorSummary,
                        content: note.clone(),
                    });
                }

                let media_segments = if matches!(
                    scanned.media_kind,
                    ItemMediaKind::Video | ItemMediaKind::Audio
                ) {
                    match interpreters.slice_video(local_path) {
                        Ok(segs) => segs,
                        Err(err) => {
                            report.errors.push(SyncItemError {
                                locator: scanned.locator,
                                message: err.to_string(),
                            });
                            continue;
                        }
                    }
                } else {
                    Vec::new()
                };

                let computed_embeddings = match compute_visual_embeddings_for_item(
                    local_path,
                    scanned.media_kind,
                    &media_segments,
                    interpreters.visual(),
                ) {
                    Ok(embs) => embs,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };

                let computed_transcripts = match compute_transcripts_for_item(
                    local_path,
                    scanned.media_kind,
                    &media_segments,
                    interpreters.speech(),
                ) {
                    Ok(transcripts) => transcripts,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };

                let computed_video_ocr = match compute_video_segment_ocr(
                    local_path,
                    scanned.media_kind,
                    &media_segments,
                    interpreters.ocr(),
                ) {
                    Ok(ocr_entries) => ocr_entries,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };

                // Release any temporary cloud copy immediately after Interpreters finish (ADR 0002).
                drop(materialized);

                let tx = self.conn.transaction()?;
                tx.execute(
                    "UPDATE items
                     SET relative_path = ?1,
                         media_kind = ?2,
                         size_bytes = ?3,
                         modified_ns = ?4,
                         content_hash = ?5,
                         status = 'active',
                         last_seen_at_ms = ?6,
                         indexed_at_ms = ?6
                     WHERE id = ?7",
                    params![
                        scanned.relative_path,
                        scanned.media_kind.as_str(),
                        scanned.size_bytes as i64,
                        scanned.modified_ns,
                        content_hash,
                        now,
                        existing.id
                    ],
                )?;
                clear_item_level_interpretations(&tx, existing.id)?;
                replace_item_interpretation(
                    &tx,
                    existing.id,
                    &scanned.relative_path,
                    interpretation.as_ref(),
                    now,
                )?;
                let inserted_segments = if matches!(
                    scanned.media_kind,
                    ItemMediaKind::Video | ItemMediaKind::Audio
                ) {
                    replace_item_segments(&tx, existing.id, &media_segments)?
                } else {
                    Vec::new()
                };
                if scanned.media_kind == ItemMediaKind::Video {
                    replace_item_segment_ocr(
                        &tx,
                        existing.id,
                        &scanned.relative_path,
                        interpreters.ocr().name(),
                        interpreters.ocr().version(),
                        &inserted_segments,
                        &computed_video_ocr,
                        now,
                    )?;
                }
                if let Some(speech) = interpreters.speech() {
                    replace_item_transcripts(
                        &tx,
                        existing.id,
                        &scanned.relative_path,
                        speech.name(),
                        speech.version(),
                        &inserted_segments,
                        &computed_transcripts,
                        now,
                    )?;
                }
                if let Some(visual) = interpreters.visual() {
                    replace_item_embeddings(
                        &tx,
                        existing.id,
                        visual.name(),
                        visual.version(),
                        &inserted_segments,
                        &computed_embeddings,
                        now,
                    )?;
                } else {
                    clear_item_embeddings(&tx, existing.id)?;
                }
                clear_item_interpreter_runs(&tx, existing.id)?;
                record_completed_interpreter_runs(
                    &tx,
                    existing.id,
                    scanned.media_kind,
                    interpreters,
                    now,
                )?;
                tx.commit()?;
                report.updated += 1;
            } else {
                let materialized = match connector.materialize(&scanned.locator) {
                    Ok(m) => m,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };
                let local_path = materialized.path();

                let content_hash = match LocalFolderConnector::hash_file(local_path) {
                    Ok(h) => h,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };

                let mut interpretation =
                    match interpreters.interpret(local_path, scanned.media_kind) {
                        Ok(interp) => interp,
                        Err(err) => {
                            report.errors.push(SyncItemError {
                                locator: scanned.locator,
                                message: err.to_string(),
                            });
                            continue;
                        }
                    };
                if interpretation
                    .as_ref()
                    .is_none_or(|i| i.content.trim().is_empty())
                    && let Some(ref note) = scanned.metadata_note
                {
                    interpretation = Some(Interpretation {
                        interpreter_name: "connector_locator_summary".to_string(),
                        interpreter_version: "1".to_string(),
                        kind: InterpretationKind::LocatorSummary,
                        content: note.clone(),
                    });
                }

                let media_segments = if matches!(
                    scanned.media_kind,
                    ItemMediaKind::Video | ItemMediaKind::Audio
                ) {
                    match interpreters.slice_video(local_path) {
                        Ok(segs) => segs,
                        Err(err) => {
                            report.errors.push(SyncItemError {
                                locator: scanned.locator,
                                message: err.to_string(),
                            });
                            continue;
                        }
                    }
                } else {
                    Vec::new()
                };

                let computed_embeddings = match compute_visual_embeddings_for_item(
                    local_path,
                    scanned.media_kind,
                    &media_segments,
                    interpreters.visual(),
                ) {
                    Ok(embs) => embs,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };

                let computed_transcripts = match compute_transcripts_for_item(
                    local_path,
                    scanned.media_kind,
                    &media_segments,
                    interpreters.speech(),
                ) {
                    Ok(transcripts) => transcripts,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };

                let computed_video_ocr = match compute_video_segment_ocr(
                    local_path,
                    scanned.media_kind,
                    &media_segments,
                    interpreters.ocr(),
                ) {
                    Ok(ocr_entries) => ocr_entries,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };

                // Release any temporary cloud copy immediately after Interpreters finish (ADR 0002).
                drop(materialized);

                let tx = self.conn.transaction()?;
                tx.execute(
                    "INSERT INTO items (
                         source_id, locator, relative_path, media_kind,
                         size_bytes, modified_ns, content_hash, status,
                         first_seen_at_ms, last_seen_at_ms, indexed_at_ms
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'active', ?8, ?8, ?8)",
                    params![
                        source.id,
                        scanned.locator,
                        scanned.relative_path,
                        scanned.media_kind.as_str(),
                        scanned.size_bytes as i64,
                        scanned.modified_ns,
                        content_hash,
                        now
                    ],
                )?;
                let item_id = tx.last_insert_rowid();
                replace_item_interpretation(
                    &tx,
                    item_id,
                    &scanned.relative_path,
                    interpretation.as_ref(),
                    now,
                )?;
                let inserted_segments = if matches!(
                    scanned.media_kind,
                    ItemMediaKind::Video | ItemMediaKind::Audio
                ) {
                    replace_item_segments(&tx, item_id, &media_segments)?
                } else {
                    Vec::new()
                };
                if scanned.media_kind == ItemMediaKind::Video {
                    replace_item_segment_ocr(
                        &tx,
                        item_id,
                        &scanned.relative_path,
                        interpreters.ocr().name(),
                        interpreters.ocr().version(),
                        &inserted_segments,
                        &computed_video_ocr,
                        now,
                    )?;
                }
                if let Some(speech) = interpreters.speech() {
                    replace_item_transcripts(
                        &tx,
                        item_id,
                        &scanned.relative_path,
                        speech.name(),
                        speech.version(),
                        &inserted_segments,
                        &computed_transcripts,
                        now,
                    )?;
                }
                if let Some(visual) = interpreters.visual() {
                    replace_item_embeddings(
                        &tx,
                        item_id,
                        visual.name(),
                        visual.version(),
                        &inserted_segments,
                        &computed_embeddings,
                        now,
                    )?;
                }
                record_completed_interpreter_runs(
                    &tx,
                    item_id,
                    scanned.media_kind,
                    interpreters,
                    now,
                )?;
                tx.commit()?;
                report.indexed += 1;
            }
        }

        for (locator, existing) in &existing_items {
            if existing.status == ItemStatus::Active && !seen_locators.contains(locator) {
                self.conn.execute(
                    "UPDATE items SET status = 'stale' WHERE id = ?1",
                    params![existing.id],
                )?;
                report.marked_stale += 1;
            }
        }

        self.conn.execute(
            "UPDATE sources SET last_synced_at_ms = ?1 WHERE id = ?2",
            params![now, source.id],
        )?;

        Ok(report)
    }

    fn load_existing_items(&self, source_id: i64) -> Result<HashMap<String, ExistingItem>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, locator, size_bytes, modified_ns, content_hash, status
             FROM items
             WHERE source_id = ?1",
        )?;
        let rows = stmt.query_map(params![source_id], |row| {
            let status_str: String = row.get(5)?;
            let status = ItemStatus::parse(&status_str).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    5,
                    rusqlite::types::Type::Text,
                    Box::new(CatalogError::UnknownItemStatus(status_str)),
                )
            })?;
            Ok((
                row.get::<_, String>(1)?,
                ExistingItem {
                    id: row.get(0)?,
                    size_bytes: row.get::<_, i64>(2)? as u64,
                    modified_ns: row.get(3)?,
                    content_hash: row.get(4)?,
                    status,
                },
            ))
        })?;

        let mut map = HashMap::new();
        for row in rows {
            let (locator, item) = row?;
            map.insert(locator, item);
        }
        Ok(map)
    }
}

struct ExistingItem {
    id: i64,
    size_bytes: u64,
    modified_ns: i64,
    content_hash: String,
    status: ItemStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InterpreterStage {
    Pdf,
    Ocr,
    Visual,
    Speech,
}

impl InterpreterStage {
    fn as_str(self) -> &'static str {
        match self {
            InterpreterStage::Pdf => "pdf",
            InterpreterStage::Ocr => "ocr",
            InterpreterStage::Visual => "visual",
            InterpreterStage::Speech => "speech",
        }
    }
}

pub(super) fn has_current_interpreter_run(
    conn: &Connection,
    item_id: i64,
    stage: InterpreterStage,
    interpreter_name: &str,
    interpreter_version: &str,
) -> rusqlite::Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM interpreter_runs
         WHERE item_id = ?1
           AND stage = ?2
           AND interpreter_name = ?3
           AND interpreter_version = ?4",
        params![
            item_id,
            stage.as_str(),
            interpreter_name,
            interpreter_version
        ],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

pub(super) fn has_any_interpreter_run(
    conn: &Connection,
    item_id: i64,
    stage: InterpreterStage,
) -> rusqlite::Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT COUNT(*) FROM interpreter_runs
         WHERE item_id = ?1 AND stage = ?2",
        params![item_id, stage.as_str()],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

pub(super) fn record_interpreter_run(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
    stage: InterpreterStage,
    interpreter_name: &str,
    interpreter_version: &str,
    now_ms: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "INSERT OR REPLACE INTO interpreter_runs (
             item_id, stage, interpreter_name, interpreter_version, updated_at_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            item_id,
            stage.as_str(),
            interpreter_name,
            interpreter_version,
            now_ms
        ],
    )?;
    Ok(())
}

fn clear_item_interpreter_runs(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM interpreter_runs WHERE item_id = ?1",
        params![item_id],
    )?;
    Ok(())
}

fn record_completed_interpreter_runs(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
    media_kind: ItemMediaKind,
    interpreters: &InterpreterSuite,
    now_ms: i64,
) -> rusqlite::Result<()> {
    match media_kind {
        ItemMediaKind::Pdf => {
            let pdf = interpreters.pdf();
            record_interpreter_run(
                tx,
                item_id,
                InterpreterStage::Pdf,
                pdf.name(),
                pdf.version(),
                now_ms,
            )?;
        }
        ItemMediaKind::Image | ItemMediaKind::Video => {
            let ocr = interpreters.ocr();
            record_interpreter_run(
                tx,
                item_id,
                InterpreterStage::Ocr,
                ocr.name(),
                ocr.version(),
                now_ms,
            )?;
        }
        ItemMediaKind::Text | ItemMediaKind::Audio => {}
    }
    if matches!(media_kind, ItemMediaKind::Image | ItemMediaKind::Video)
        && let Some(visual) = interpreters.visual()
    {
        record_interpreter_run(
            tx,
            item_id,
            InterpreterStage::Visual,
            visual.name(),
            visual.version(),
            now_ms,
        )?;
    }
    if matches!(media_kind, ItemMediaKind::Video | ItemMediaKind::Audio)
        && let Some(speech) = interpreters.speech()
    {
        record_interpreter_run(
            tx,
            item_id,
            InterpreterStage::Speech,
            speech.name(),
            speech.version(),
            now_ms,
        )?;
    }
    Ok(())
}
