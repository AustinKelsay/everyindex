//! Source sync: walk a Connector, diff against the Catalog, and run Interpreters.
//!
//! `Catalog::sync_source` scans every Item in a Source through its Connector and
//! diffs it against the Catalog by size, mtime, and content hash. New or changed
//! Items run the applicable Interpreters (plain text, Markdown metadata, PDF text, OCR,
//! speech-to-text, Clipstral visual embeddings, video Segment slicing); evicted
//! cloud-only Items are cataloged by metadata only and never downloaded; Items no
//! longer present are marked `stale`. Unchanged Items go to the passes in
//! [`super::backfill`]. The per-stage `interpreter_runs` ledger is preloaded once
//! per Source and idle/stale metadata updates commit in a single batched transaction.

use super::interpretations::{
    ComputedEmbedding, SegmentOcrText, clear_item_embeddings, clear_item_level_interpretations,
    compute_transcripts_for_item, compute_video_segment_ocr, compute_video_visual_and_ocr,
    compute_visual_embeddings_for_item, replace_item_embeddings, replace_item_interpretation,
    replace_item_segment_ocr, replace_item_segments, replace_item_transcripts,
};
use super::text_embedding::{clear_item_text_chunks, invalidate_item_text_embedding};
use super::{Catalog, CatalogError, Result, SyncItemError, SyncReport, SyncWarning, now_epoch_ms};

use crate::connector::{
    IcloudDriveConnector, ItemMediaKind, ItemStatus, LocalFolderConnector, ScannedItem, Source,
    SourceKind,
};
use crate::interpreter::{
    AlignedSegmentTranscript, Interpretation, InterpretationKind, InterpreterSuite,
    MAX_PDF_OCR_PAGES, VideoSegmentSpec, document, markdown, pdf, plan_segments, probe_media,
};
use rusqlite::params;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Keep the stale Item identity for existing references. All derived content,
/// including the virtual tables without foreign keys, must go together.
pub(super) fn clear_tree_item_content(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
) -> rusqlite::Result<()> {
    invalidate_item_text_embedding(tx, item_id)?;
    replace_item_segments(tx, item_id, &[])?;
    clear_item_level_interpretations(tx, item_id)?;
    clear_item_embeddings(tx, item_id)?;
    clear_item_interpreter_runs(tx, item_id)?;
    tx.execute("DELETE FROM media_facts WHERE item_id = ?", [item_id])?;
    tx.execute("DELETE FROM decisions WHERE item_id = ?", [item_id])?;
    Ok(())
}

impl Catalog {
    pub fn sync_all_sources(&mut self, interpreters: &InterpreterSuite) -> Result<Vec<SyncReport>> {
        self.sync_all_sources_with_handler(interpreters, |_, err| Err(err.into()))
    }

    /// Sync in registration order. Returning Ok from the handler lets other Sources
    /// proceed after a connector failure. Catalog and interpreter failures always abort.
    pub fn sync_all_sources_with_handler(
        &mut self,
        interpreters: &InterpreterSuite,
        mut on_connector_error: impl FnMut(&str, crate::connector::ConnectorError) -> Result<()>,
    ) -> Result<Vec<SyncReport>> {
        let sources = self.list_sources()?;
        let mut reports = Vec::with_capacity(sources.len());
        for source in sources {
            match self.sync_source_record(&source, interpreters) {
                Ok(report) => reports.push(report),
                Err(CatalogError::SourceNotFound(_)) => continue,
                Err(CatalogError::Connector(err)) => on_connector_error(&source.name, err)?,
                Err(err) => return Err(err),
            }
        }
        Ok(reports)
    }

    pub fn sync_source(
        &mut self,
        source_name: &str,
        interpreters: &InterpreterSuite,
    ) -> Result<SyncReport> {
        let _mutation_guard = self.acquire_mutation_lock()?;
        let source = self
            .find_source_by_name(source_name)?
            .ok_or_else(|| CatalogError::SourceNotFound(source_name.to_string()))?;
        self.sync_source_locked(&source, interpreters)
    }

    fn sync_source_record(
        &mut self,
        source: &Source,
        interpreters: &InterpreterSuite,
    ) -> Result<SyncReport> {
        let _mutation_guard = self.acquire_mutation_lock()?;
        let current = self
            .find_source_by_id(source.id)?
            .filter(|s| {
                s.name == source.name
                    && s.kind == source.kind
                    && s.root_locator == source.root_locator
            })
            .ok_or_else(|| CatalogError::SourceNotFound(source.name.clone()))?;
        self.sync_source_locked(&current, interpreters)
    }

    fn sync_source_locked(
        &mut self,
        source: &Source,
        interpreters: &InterpreterSuite,
    ) -> Result<SyncReport> {
        if source.kind == SourceKind::IcloudDrive {
            self.reconcile_legacy_icloud_placeholder_locators(source.id)?;
        }
        let connector = self.connector_for_source(source)?;
        let (scanned_items, scan_errors) = connector.scan_with_errors()?;
        let people = connector.participants()?;
        let (message_ids, legacy_hashes) = if source.kind == SourceKind::AppleMail {
            (connector.message_ids()?, connector.legacy_content_hashes()?)
        } else {
            (HashMap::new(), HashMap::new())
        };
        let (executor_refs, executor_facts) = if source.kind == SourceKind::Executor {
            (connector.executor_refs()?, connector.executor_facts()?)
        } else {
            (HashMap::new(), HashMap::new())
        };
        let existing_items = self.load_existing_items(source.id)?;
        let mut runs_cache = self.load_interpreter_runs_for_source(source.id)?;
        let items_with_segments = self.load_item_ids_with_segments(source.id)?;

        let mut errored_prefixes: Vec<String> = Vec::with_capacity(scan_errors.len());
        for err in &scan_errors {
            let trimmed = err.locator.trim_end_matches('/').to_string();
            errored_prefixes.push(trimmed.clone());
            if source.kind == SourceKind::IcloudDrive
                && let Some(logical) =
                    IcloudDriveConnector::logical_path_for_placeholder(Path::new(&trimmed))
            {
                errored_prefixes.push(logical.to_string_lossy().into_owned());
            }
        }
        let mut report = SyncReport {
            source_name: source.name.clone(),
            indexed: 0,
            updated: 0,
            skipped: 0,
            marked_stale: 0,
            warnings: Vec::new(),
            errors: scan_errors
                .into_iter()
                .map(|e| SyncItemError {
                    locator: e.locator,
                    message: e.message,
                })
                .collect(),
        };

        let now = now_epoch_ms();
        let mut seen_locators = HashSet::with_capacity(scanned_items.len());
        let mut skipped_ids: Vec<i64> = Vec::new();
        let mut metadata_only_updates: Vec<(i64, u64, i64)> = Vec::new();

        for mut scanned in scanned_items {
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
                    let unchanged_cloud_legacy = existing.status == ItemStatus::Active
                        && legacy_hashes.get(&scanned.locator).map(String::as_str)
                            == Some(existing.content_hash.as_str());
                    if (existing.status == ItemStatus::Active
                        && existing.size_bytes == scanned.size_bytes
                        && existing.modified_ns == scanned.modified_ns
                        && existing.content_hash == content_hash)
                        || unchanged_cloud_legacy
                    {
                        if items_with_segments.contains(&existing.id) {
                            let tx = self.conn.transaction()?;
                            replace_item_segments(&tx, existing.id, &[])?;
                            tx.execute(
                                "UPDATE items SET last_seen_at_ms = ?1 WHERE id = ?2",
                                params![now, existing.id],
                            )?;
                            tx.commit()?;
                            report.updated += 1;
                        } else {
                            skipped_ids.push(existing.id);
                            report.skipped += 1;
                        }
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
                    replace_item_segments(&tx, existing.id, &[])?;
                    replace_item_interpretation(
                        &tx,
                        existing.id,
                        &scanned.relative_path,
                        Some(&summary_interp),
                        now,
                    )?;
                    clear_item_embeddings(&tx, existing.id)?;
                    clear_item_text_chunks(&tx, existing.id)?;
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

            let existing = existing_items.get(&scanned.locator);
            let mut metadata_changed = false;
            let native_media = matches!(
                source.kind,
                SourceKind::AppleMessages
                    | SourceKind::AppleMail
                    | SourceKind::AppleVoiceMemos
                    | SourceKind::AppleNotes
            ) && (scanned.media_kind != ItemMediaKind::Text
                || document::eligible(&scanned));
            // Executor documents have independent names and bytes. A rename can
            // leave both the content hash and the modification time unchanged.
            // Deferred-detail items leave `relative_path` empty when the list
            // row carries only an ID, so keep their saved display title intact.
            let executor_document = source.kind == SourceKind::Executor
                && scanned.content_hash_hint.is_none()
                && !scanned.relative_path.is_empty();
            if let Some(existing) = existing
                && existing.status == ItemStatus::Active
                && (native_media || executor_document)
            {
                metadata_changed = self.refresh_native_metadata(existing.id, &scanned, now)?;
            }
            // Interpreters see a still preview as an Image; the Item row keeps `scanned`.
            let mut interp_scanned = scanned.for_interpretation();
            if let Some(existing) = existing {
                let unchanged_stat = existing.status == ItemStatus::Active
                    && existing.size_bytes == scanned.size_bytes
                    && existing.modified_ns == scanned.modified_ns;
                let unchanged_by_hash_hint = existing.status == ItemStatus::Active
                    && existing.size_bytes == scanned.size_bytes
                    && scanned.content_hash_hint.as_deref() == Some(existing.content_hash.as_str());
                let unchanged_by_legacy_hint = existing.status == ItemStatus::Active
                    && legacy_hashes.get(&scanned.locator).map(String::as_str)
                        == Some(existing.content_hash.as_str());

                if unchanged_by_hash_hint
                    || unchanged_by_legacy_hint
                    || (unchanged_stat && scanned.content_hash_hint.is_none())
                {
                    if !unchanged_stat && !unchanged_by_legacy_hint {
                        metadata_only_updates.push((
                            existing.id,
                            scanned.size_bytes,
                            scanned.modified_ns,
                        ));
                    }
                    let outcome = self.backfill_unchanged_active_item(
                        existing.id,
                        &interp_scanned,
                        None,
                        connector.as_ref(),
                        interpreters,
                        &mut runs_cache,
                        now,
                        &mut report.errors,
                    )?;
                    if outcome.updated || metadata_changed {
                        report.updated += 1;
                    } else if !outcome.had_error {
                        if unchanged_stat || unchanged_by_legacy_hint {
                            skipped_ids.push(existing.id);
                        }
                        report.skipped += 1;
                    }
                    continue;
                }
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
            if let Some(name) = materialized.relative_path() {
                scanned.relative_path = name.to_owned();
                interp_scanned.relative_path = name.to_owned();
            }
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

            if let Some(existing) = existing
                && existing.status == ItemStatus::Active
                && existing.content_hash == content_hash
            {
                metadata_only_updates.push((existing.id, scanned.size_bytes, scanned.modified_ns));
                // Hand the already-materialized copy into backfill so we materialize at most once.
                let outcome = self.backfill_unchanged_active_item(
                    existing.id,
                    &interp_scanned,
                    Some(materialized),
                    connector.as_ref(),
                    interpreters,
                    &mut runs_cache,
                    now,
                    &mut report.errors,
                )?;
                if outcome.updated || metadata_changed {
                    report.updated += 1;
                } else if !outcome.had_error {
                    report.skipped += 1;
                }
                continue;
            }

            let Some(outputs) = compute_item_outputs(
                local_path,
                &interp_scanned,
                native_media,
                interpreters,
                &mut report.errors,
            ) else {
                continue;
            };
            // Release any temporary cloud copy immediately after Interpreters finish (ADR 0002).
            drop(materialized);

            let tx = self.conn.transaction()?;
            if let Some(existing) = existing {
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
                persist_item_outputs(
                    &tx,
                    existing.id,
                    &interp_scanned,
                    &outputs,
                    interpreters,
                    now,
                    true,
                )?;
                tx.commit()?;
                report.updated += 1;
            } else {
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
                persist_item_outputs(
                    &tx,
                    item_id,
                    &interp_scanned,
                    &outputs,
                    interpreters,
                    now,
                    false,
                )?;
                tx.commit()?;
                report.indexed += 1;
            }
        }

        let mut stale_ids: Vec<i64> = Vec::new();
        let uncertain = connector.uncertain_absence();
        let mut retained_items = 0;
        for (locator, existing) in &existing_items {
            if existing.status == ItemStatus::Active && !seen_locators.contains(locator) {
                let shielded_by_scan_error = errored_prefixes.iter().any(|prefix| {
                    locator == prefix
                        || locator
                            .strip_prefix(prefix.as_str())
                            .is_some_and(|rest| rest.starts_with('/'))
                });
                if shielded_by_scan_error {
                    continue;
                }
                if uncertain.is_some() {
                    retained_items += 1;
                    continue;
                }
                stale_ids.push(existing.id);
                report.marked_stale += 1;
            }
        }

        if let Some(reason) = uncertain.filter(|_| retained_items > 0) {
            report.warnings.push(SyncWarning {
                retained_items,
                message: reason.into(),
            });
        }

        // Batch all idle/metadata/stale/legacy-marker updates + source timestamp in ONE transaction.
        let tx = self.conn.transaction()?;
        let mut participants_changed = false;
        let mut mail_metadata_changed = false;
        if !metadata_only_updates.is_empty() {
            let mut stmt = tx.prepare_cached(
                "UPDATE items SET size_bytes = ?1, modified_ns = ?2, last_seen_at_ms = ?3 WHERE id = ?4",
            )?;
            for (item_id, size_bytes, modified_ns) in &metadata_only_updates {
                stmt.execute(params![*size_bytes as i64, *modified_ns, now, *item_id])?;
            }
        }
        if !stale_ids.is_empty() {
            let mut stmt = tx.prepare_cached("UPDATE items SET status = 'stale' WHERE id = ?1")?;
            for &item_id in &stale_ids {
                stmt.execute(params![item_id])?;
            }
            drop(stmt);
            // Stale Items drop out of search, so their dense chunks and vectors (and the
            // stage marker, so a reactivated Item re-embeds) go with them.
            for &item_id in &stale_ids {
                tx.execute("DELETE FROM item_participants WHERE item_id = ?", [item_id])?;
                if source.kind.supports_excludes() {
                    clear_tree_item_content(&tx, item_id)?;
                    continue;
                }
                invalidate_item_text_embedding(&tx, item_id)?;
                if matches!(source.kind, SourceKind::Calendar | SourceKind::Reminders) {
                    // A stale Peek must not reveal the old location or reminder date.
                    tx.execute("DELETE FROM media_facts WHERE item_id=?", [item_id])?;
                }
                // Notes can be locked and messages can be retracted.
                // Keep the stale locator, but never return the old body or Message-ID from Peek.
                if matches!(
                    source.kind,
                    SourceKind::Executor
                        | SourceKind::AppleNotes
                        | SourceKind::AppleMessages
                        | SourceKind::AppleMail
                        | SourceKind::Contacts
                        | SourceKind::Calendar
                        | SourceKind::Reminders
                ) {
                    if source.kind == SourceKind::AppleMail {
                        tx.execute("DELETE FROM mail_metadata WHERE item_id = ?1", [item_id])?;
                    }
                    replace_item_segments(&tx, item_id, &[])?;
                    clear_item_level_interpretations(&tx, item_id)?;
                    clear_item_embeddings(&tx, item_id)?;
                    clear_item_interpreter_runs(&tx, item_id)?;
                }
            }
        }
        if matches!(
            source.kind,
            SourceKind::AppleMail
                | SourceKind::AppleMessages
                | SourceKind::Contacts
                | SourceKind::Calendar
        ) {
            participants_changed = refresh_participants(&tx, source.id, people)?;
        }
        if source.kind == SourceKind::AppleMail {
            mail_metadata_changed = refresh_mail_metadata(&tx, source.id, message_ids)?;
        }
        if source.kind == SourceKind::Executor {
            refresh_executor_refs(&tx, source.id, &stale_ids, executor_refs)?;
            refresh_executor_facts(&tx, source.id, &stale_ids, executor_facts)?;
        }
        let had_pending_markers = !runs_cache.pending_markers.is_empty();
        if had_pending_markers {
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO interpreter_runs (
                     item_id, stage, interpreter_name, interpreter_version, updated_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for (item_id, stage, name, version) in runs_cache.pending_markers.drain(..) {
                stmt.execute(params![item_id, stage.as_str(), name, version, now])?;
            }
        }
        let genuinely_idle_mail = source.kind == SourceKind::AppleMail
            && source.last_synced_at_ms.is_some()
            && report.indexed == 0
            && report.updated == 0
            && metadata_only_updates.is_empty()
            && stale_ids.is_empty()
            && !had_pending_markers
            && !participants_changed
            && !mail_metadata_changed;
        if !genuinely_idle_mail {
            if !skipped_ids.is_empty() {
                let mut stmt =
                    tx.prepare_cached("UPDATE items SET last_seen_at_ms = ?1 WHERE id = ?2")?;
                for item_id in skipped_ids {
                    stmt.execute(params![now, item_id])?;
                }
            }
            tx.execute(
                "UPDATE sources SET last_synced_at_ms = ?1 WHERE id = ?2",
                params![now, source.id],
            )?;
        }
        tx.commit()?;

        // Opt-in `--semantic` stage: embeds stored text only, so it needs no Connector.
        let embedded = self.run_text_embedding_stage(source.id, &source.name, interpreters)?;
        report.errors.extend(embedded.errors);
        // Width, height, duration, sound and format for search filters.
        report
            .errors
            .extend(self.run_media_facts_stage(source, connector.as_ref())?);

        Ok(report)
    }

    // A memo label or an attachment's parent can change without touching the
    // audio/image. Preserve transcripts and OCR while refreshing searchable metadata.
    fn refresh_native_metadata(&mut self, id: i64, item: &ScannedItem, now: i64) -> Result<bool> {
        let unchanged: bool = self
            .conn
            .prepare_cached(
                "SELECT relative_path=?2 AND (?3 IS NULL OR EXISTS (
                SELECT 1 FROM interpretations WHERE item_id=?1 AND segment_id IS NULL
                AND kind='locator_summary' AND content=?3)) FROM items WHERE id=?1",
            )?
            .query_row(params![id, item.relative_path, item.metadata_note], |r| {
                r.get(0)
            })?;
        if unchanged {
            return Ok(false);
        }
        let tx = self.conn.transaction()?;
        tx.execute(
            "UPDATE items SET relative_path=?2,indexed_at_ms=?3,last_seen_at_ms=?3 WHERE id=?1",
            params![id, item.relative_path, now],
        )?;
        tx.execute(
            "UPDATE interpretations_fts SET relative_path=?2 WHERE rowid IN
            (SELECT id FROM interpretations WHERE item_id=?1)",
            params![id, item.relative_path],
        )?;
        if let Some(note) = &item.metadata_note {
            let summary = Interpretation {
                interpreter_name: "connector_locator_summary".into(),
                interpreter_version: "1".into(),
                kind: InterpretationKind::LocatorSummary,
                content: note.clone(),
            };
            replace_item_interpretation(&tx, id, &item.relative_path, Some(&summary), now)?;
        }
        invalidate_item_text_embedding(&tx, id)?;
        tx.execute("DELETE FROM media_facts WHERE item_id=?1", [id])?;
        tx.commit()?;
        Ok(true)
    }

    /// Reconciles legacy iCloud Drive `.name.icloud` placeholder locators onto their stable
    /// logical file locators inside one transaction, preserving `item_id` and stored Decisions.
    fn reconcile_legacy_icloud_placeholder_locators(&mut self, source_id: i64) -> Result<()> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, locator FROM items WHERE source_id = ?1")?;
        let rows: Vec<(i64, String)> = stmt
            .query_map(params![source_id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);

        let mut legacy_pairs: Vec<(i64, String)> = Vec::new();
        for (id, locator) in &rows {
            if let Some(logical_path) =
                IcloudDriveConnector::logical_path_for_placeholder(Path::new(locator))
            {
                let logical_locator = logical_path.to_string_lossy().into_owned();
                if logical_locator != *locator {
                    legacy_pairs.push((*id, logical_locator));
                }
            }
        }
        if legacy_pairs.is_empty() {
            return Ok(());
        }

        let tx = self.conn.transaction()?;
        for (legacy_id, logical_locator) in legacy_pairs {
            let existing_logical: Option<(i64, i64)> =
                rusqlite::OptionalExtension::optional(tx.query_row(
                    "SELECT id, source_id FROM items WHERE locator = ?1",
                    params![logical_locator],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                ))?;
            if let Some((target_id, target_source_id)) = existing_logical {
                if target_source_id != source_id {
                    // Never cross Source ownership boundaries when reconciling locators.
                    continue;
                }
                if target_id != legacy_id {
                    // Deterministically merge Decisions from the legacy placeholder Item onto
                    // the logical Item: keep non-conflicting rows, and on key conflict keep the
                    // newest row by `(created_at_ms, id)`.
                    let legacy_decisions: Vec<(i64, Option<i64>, String, String, String, i64)> = {
                        let mut dstmt = tx.prepare(
                            "SELECT id, segment_id, question_key, schema_version, model_name, created_at_ms
                             FROM decisions
                             WHERE item_id = ?1",
                        )?;
                        let mapped = dstmt.query_map(params![legacy_id], |row| {
                            Ok((
                                row.get(0)?,
                                row.get(1)?,
                                row.get(2)?,
                                row.get(3)?,
                                row.get(4)?,
                                row.get(5)?,
                            ))
                        })?;
                        mapped.collect::<rusqlite::Result<Vec<_>>>()?
                    };
                    for (dec_id, seg_id, q_key, schema_ver, model_name, created_at_ms) in
                        legacy_decisions
                    {
                        let existing_target_dec: Option<(i64, i64)> =
                            rusqlite::OptionalExtension::optional(tx.query_row(
                                "SELECT id, created_at_ms
                                 FROM decisions
                                 WHERE item_id = ?1
                                   AND COALESCE(segment_id, -1) = COALESCE(?2, -1)
                                   AND question_key = ?3
                                   AND schema_version = ?4
                                   AND model_name = ?5",
                                params![target_id, seg_id, q_key, schema_ver, model_name],
                                |row| Ok((row.get(0)?, row.get(1)?)),
                            ))?;
                        match existing_target_dec {
                            None => {
                                tx.execute(
                                    "UPDATE decisions SET item_id = ?1 WHERE id = ?2",
                                    params![target_id, dec_id],
                                )?;
                            }
                            Some((target_dec_id, target_created_at_ms)) => {
                                if (created_at_ms, dec_id) > (target_created_at_ms, target_dec_id) {
                                    tx.execute(
                                        "DELETE FROM decisions WHERE id = ?1",
                                        params![target_dec_id],
                                    )?;
                                    tx.execute(
                                        "UPDATE decisions SET item_id = ?1 WHERE id = ?2",
                                        params![target_id, dec_id],
                                    )?;
                                } else {
                                    tx.execute(
                                        "DELETE FROM decisions WHERE id = ?1",
                                        params![dec_id],
                                    )?;
                                }
                            }
                        }
                    }
                    clear_item_level_interpretations(&tx, legacy_id)?;
                    replace_item_segments(&tx, legacy_id, &[])?;
                    clear_item_embeddings(&tx, legacy_id)?;
                    clear_item_text_chunks(&tx, legacy_id)?;
                    clear_item_interpreter_runs(&tx, legacy_id)?;
                    tx.execute("DELETE FROM items WHERE id = ?1", params![legacy_id])?;
                }
            } else {
                tx.execute(
                    "UPDATE items SET locator = ?1 WHERE id = ?2",
                    params![logical_locator, legacy_id],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn load_existing_items(&self, source_id: i64) -> Result<HashMap<String, ExistingItem>> {
        let mut stmt = self.conn.prepare_cached(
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

    fn load_interpreter_runs_for_source(&self, source_id: i64) -> Result<InterpreterRunCache> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT r.item_id, r.stage, r.interpreter_name, r.interpreter_version
             FROM interpreter_runs r
             JOIN items i ON i.id = r.item_id
             WHERE i.source_id = ?1",
        )?;
        let rows = stmt.query_map(params![source_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
            ))
        })?;
        let mut runs = HashMap::new();
        for row in rows {
            let (item_id, stage_str, name, version) = row?;
            if let Some(stage) = InterpreterStage::parse(&stage_str) {
                runs.insert((item_id, stage), (name, version));
            }
        }
        Ok(InterpreterRunCache {
            runs,
            pending_markers: Vec::new(),
        })
    }

    fn load_item_ids_with_segments(&self, source_id: i64) -> Result<HashSet<i64>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT DISTINCT s.item_id
             FROM segments s
             JOIN items i ON i.id = s.item_id
             WHERE i.source_id = ?1",
        )?;
        let rows = stmt.query_map(params![source_id], |row| row.get::<_, i64>(0))?;
        let mut set = HashSet::new();
        for row in rows {
            set.insert(row?);
        }
        Ok(set)
    }
}

struct ComputedItemOutputs {
    interpretations: Vec<Interpretation>,
    pdf_ocr_completed: bool,
    media_segments: Vec<VideoSegmentSpec>,
    computed_embeddings: Vec<ComputedEmbedding>,
    computed_transcripts: Vec<AlignedSegmentTranscript>,
    computed_video_ocr: Vec<SegmentOcrText>,
}

fn compute_item_outputs(
    local_path: &Path,
    scanned: &ScannedItem,
    native_media: bool,
    interpreters: &InterpreterSuite,
    errors: &mut Vec<SyncItemError>,
) -> Option<ComputedItemOutputs> {
    let interpretation = match interpreters.interpret_with_document_format(
        local_path,
        scanned.media_kind,
        scanned.document_format,
    ) {
        Ok(interp) => interp,
        Err(err) => {
            errors.push(SyncItemError {
                locator: scanned.locator.clone(),
                message: err.to_string(),
            });
            return None;
        }
    };
    let mut interpretations: Vec<_> = interpretation.into_iter().collect();
    let mut pdf_ocr_completed = false;
    if scanned.media_kind == ItemMediaKind::Pdf
        && let Some(renderer) = interpreters.pdf_renderer()
        && interpreters.pdf_ocr_available()
    {
        if interpretations.first().is_some_and(|i| {
            i.kind == InterpretationKind::PdfText && pdf::needs_ocr_fallback(&i.content)
        }) {
            match pdf::extract_pdf_ocr_text(
                local_path,
                renderer,
                interpreters.ocr(),
                MAX_PDF_OCR_PAGES,
            ) {
                Ok(ocr_text) => {
                    if !ocr_text.trim().is_empty() {
                        let ocr = interpreters.ocr();
                        let ocr_version = effective_stage_version(
                            ItemMediaKind::Pdf,
                            InterpreterStage::Ocr,
                            ocr.version(),
                        );
                        interpretations.retain(|i| i.kind != InterpretationKind::PdfText);
                        interpretations.push(Interpretation {
                            interpreter_name: ocr.name().to_string(),
                            interpreter_version: ocr_version,
                            kind: InterpretationKind::Ocr,
                            content: ocr_text,
                        });
                    }
                    pdf_ocr_completed = true;
                }
                Err(err) => {
                    errors.push(SyncItemError {
                        locator: scanned.locator.clone(),
                        message: err.to_string(),
                    });
                    return None;
                }
            }
        } else {
            // Digital PDF with embedded text already satisfies the OCR fallback stage.
            pdf_ocr_completed = true;
        }
    }
    if markdown::eligible(scanned)
        && let Some(text) = interpretations.first()
        && let Some(metadata) = markdown::extract(&text.content)
    {
        interpretations.push(metadata);
    }
    // Native media metadata can change independently of OCR or PDF text.
    // Store both on the first Sync so the next idle Sync is a true no-op.
    if let Some(note) = &scanned.metadata_note {
        interpretations.retain(|i| !i.content.trim().is_empty());
        if native_media || interpretations.is_empty() {
            interpretations.push(Interpretation {
                interpreter_name: "connector_locator_summary".into(),
                interpreter_version: "1".into(),
                kind: InterpretationKind::LocatorSummary,
                content: note.clone(),
            });
        }
    }

    // Probe Video/Audio container ONCE and share duration + stream flags across all stages.
    let (media_probe, media_segments) = if matches!(
        scanned.media_kind,
        ItemMediaKind::Video | ItemMediaKind::Audio
    ) {
        match probe_media(local_path) {
            Ok(probe) => {
                let segs = plan_segments(probe.duration_ms, interpreters.video_segment_window_ms());
                (Some(probe), segs)
            }
            Err(err) => {
                errors.push(SyncItemError {
                    locator: scanned.locator.clone(),
                    message: err.to_string(),
                });
                return None;
            }
        }
    } else {
        (None, Vec::new())
    };

    let (computed_embeddings, computed_video_ocr) = if scanned.media_kind == ItemMediaKind::Video
        && interpreters.ocr().available()
        && let Some(visual) = interpreters.visual()
    {
        match compute_video_visual_and_ocr(
            local_path,
            &media_segments,
            visual,
            interpreters.ocr(),
            media_probe.as_ref(),
        ) {
            Ok(outcome) => {
                let embs = match outcome.embeddings {
                    Ok(embs) => embs,
                    Err(err) => {
                        errors.push(SyncItemError {
                            locator: scanned.locator.clone(),
                            message: err.to_string(),
                        });
                        return None;
                    }
                };
                let ocr_entries = match outcome.ocr_entries {
                    Ok(entries) => entries,
                    Err(err) => {
                        errors.push(SyncItemError {
                            locator: scanned.locator.clone(),
                            message: err.to_string(),
                        });
                        return None;
                    }
                };
                (embs, ocr_entries)
            }
            Err(err) => {
                errors.push(SyncItemError {
                    locator: scanned.locator.clone(),
                    message: err.to_string(),
                });
                return None;
            }
        }
    } else {
        let embs = match compute_visual_embeddings_for_item(
            local_path,
            scanned.media_kind,
            &media_segments,
            interpreters.visual(),
            media_probe.as_ref(),
        ) {
            Ok(embs) => embs,
            Err(err) => {
                errors.push(SyncItemError {
                    locator: scanned.locator.clone(),
                    message: err.to_string(),
                });
                return None;
            }
        };
        let ocr_entries = match compute_video_segment_ocr(
            local_path,
            scanned.media_kind,
            &media_segments,
            interpreters.ocr(),
            media_probe.as_ref(),
        ) {
            Ok(entries) => entries,
            Err(err) => {
                errors.push(SyncItemError {
                    locator: scanned.locator.clone(),
                    message: err.to_string(),
                });
                return None;
            }
        };
        (embs, ocr_entries)
    };

    let computed_transcripts = match compute_transcripts_for_item(
        local_path,
        scanned.media_kind,
        &media_segments,
        interpreters.speech(),
        media_probe.as_ref(),
    ) {
        Ok(transcripts) => transcripts,
        Err(err) => {
            errors.push(SyncItemError {
                locator: scanned.locator.clone(),
                message: err.to_string(),
            });
            return None;
        }
    };

    Some(ComputedItemOutputs {
        interpretations,
        pdf_ocr_completed,
        media_segments,
        computed_embeddings,
        computed_transcripts,
        computed_video_ocr,
    })
}

fn persist_item_outputs(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
    scanned: &ScannedItem,
    outputs: &ComputedItemOutputs,
    interpreters: &InterpreterSuite,
    now: i64,
    is_update: bool,
) -> rusqlite::Result<()> {
    if is_update {
        // Same-length rendered edits may also change the capture timestamp.
        tx.execute("DELETE FROM media_facts WHERE item_id=?1", [item_id])?;
        clear_item_level_interpretations(tx, item_id)?;
    }
    for interpretation in &outputs.interpretations {
        replace_item_interpretation(
            tx,
            item_id,
            &scanned.relative_path,
            Some(interpretation),
            now,
        )?;
    }
    let inserted_segments = if matches!(
        scanned.media_kind,
        ItemMediaKind::Video | ItemMediaKind::Audio
    ) {
        replace_item_segments(tx, item_id, &outputs.media_segments)?
    } else if is_update {
        replace_item_segments(tx, item_id, &[])?
    } else {
        Vec::new()
    };
    if scanned.media_kind == ItemMediaKind::Video {
        let ocr_version = effective_stage_version(
            scanned.media_kind,
            InterpreterStage::Ocr,
            interpreters.ocr().version(),
        );
        replace_item_segment_ocr(
            tx,
            item_id,
            &scanned.relative_path,
            interpreters.ocr().name(),
            &ocr_version,
            &inserted_segments,
            &outputs.computed_video_ocr,
            now,
        )?;
    }
    if let Some(speech) = interpreters.speech() {
        replace_item_transcripts(
            tx,
            item_id,
            &scanned.relative_path,
            speech.name(),
            speech.version(),
            &inserted_segments,
            &outputs.computed_transcripts,
            now,
        )?;
    }
    if let Some(visual) = interpreters.visual() {
        let visual_version = effective_stage_version(
            scanned.media_kind,
            InterpreterStage::Visual,
            visual.version(),
        );
        replace_item_embeddings(
            tx,
            item_id,
            visual.name(),
            &visual_version,
            &inserted_segments,
            &outputs.computed_embeddings,
            now,
        )?;
    } else if is_update {
        clear_item_embeddings(tx, item_id)?;
    }
    if is_update {
        clear_item_text_chunks(tx, item_id)?;
        clear_item_interpreter_runs(tx, item_id)?;
    }
    let has_document_text = outputs
        .interpretations
        .iter()
        .any(|i| i.kind == InterpretationKind::DocumentText);
    record_completed_interpreter_runs(
        tx,
        item_id,
        scanned,
        has_document_text,
        outputs.pdf_ocr_completed,
        interpreters,
        now,
    )?;
    Ok(())
}

struct ExistingItem {
    id: i64,
    size_bytes: u64,
    modified_ns: i64,
    content_hash: String,
    status: ItemStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum InterpreterStage {
    Document,
    Markdown,
    Pdf,
    Ocr,
    Visual,
    Speech,
    TextEmbedding,
}

impl InterpreterStage {
    fn as_str(self) -> &'static str {
        match self {
            InterpreterStage::Document => "document",
            InterpreterStage::Markdown => "markdown",
            InterpreterStage::Pdf => "pdf",
            InterpreterStage::Ocr => "ocr",
            InterpreterStage::Visual => "visual",
            InterpreterStage::Speech => "speech",
            InterpreterStage::TextEmbedding => "text_embedding",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "document" => Some(InterpreterStage::Document),
            "markdown" => Some(InterpreterStage::Markdown),
            "pdf" => Some(InterpreterStage::Pdf),
            "ocr" => Some(InterpreterStage::Ocr),
            "visual" => Some(InterpreterStage::Visual),
            "speech" => Some(InterpreterStage::Speech),
            "text_embedding" => Some(InterpreterStage::TextEmbedding),
            _ => None,
        }
    }
}

/// Preloaded in-memory view of `interpreter_runs` for one Source, plus queued legacy marker
/// backfills committed in the final batched sync transaction.
pub(super) struct InterpreterRunCache {
    runs: HashMap<(i64, InterpreterStage), (String, String)>,
    pending_markers: Vec<(i64, InterpreterStage, String, String)>,
}

impl InterpreterRunCache {
    pub(super) fn has_current(
        &self,
        item_id: i64,
        stage: InterpreterStage,
        name: &str,
        version: &str,
    ) -> bool {
        self.runs
            .get(&(item_id, stage))
            .is_some_and(|(n, v)| n == name && v == version)
    }

    pub(super) fn has_any(&self, item_id: i64, stage: InterpreterStage) -> bool {
        self.runs.contains_key(&(item_id, stage))
    }

    pub(super) fn set_recorded(
        &mut self,
        item_id: i64,
        stage: InterpreterStage,
        name: &str,
        version: &str,
    ) {
        self.runs
            .insert((item_id, stage), (name.to_string(), version.to_string()));
    }

    pub(super) fn queue_marker(
        &mut self,
        item_id: i64,
        stage: InterpreterStage,
        name: &str,
        version: &str,
    ) {
        self.runs
            .insert((item_id, stage), (name.to_string(), version.to_string()));
        self.pending_markers
            .push((item_id, stage, name.to_string(), version.to_string()));
    }
}

pub(super) fn record_interpreter_run(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
    stage: InterpreterStage,
    interpreter_name: &str,
    interpreter_version: &str,
    now_ms: i64,
) -> rusqlite::Result<()> {
    tx.prepare_cached(
        "INSERT OR REPLACE INTO interpreter_runs (
             item_id, stage, interpreter_name, interpreter_version, updated_at_ms
         ) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?
    .execute(params![
        item_id,
        stage.as_str(),
        interpreter_name,
        interpreter_version,
        now_ms
    ])?;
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

/// Media-specific pipeline version tags appended to `interpreter_runs`, `interpretations`, and
/// `embeddings` versions when video frame geometry, video OCR sampling, or scanned-PDF OCR
/// extraction changes (`AGENTS.md` Interpreter versioning invariant), without invalidating
/// unchanged image items.
const VIDEO_OCR_PIPELINE_TAG: &str = "video-ocr-v3";
pub(super) const VIDEO_VISUAL_PIPELINE_TAG: &str = "video-frames-v2";
const PDF_OCR_PIPELINE_TAG: &str = "pdf-ocr-v1";

pub(super) fn effective_stage_version(
    media_kind: ItemMediaKind,
    stage: InterpreterStage,
    base_version: &str,
) -> String {
    match (media_kind, stage) {
        (ItemMediaKind::Video, InterpreterStage::Ocr) => {
            format!("{base_version}+{VIDEO_OCR_PIPELINE_TAG}")
        }
        (ItemMediaKind::Pdf, InterpreterStage::Ocr) => {
            format!("{base_version}+{PDF_OCR_PIPELINE_TAG}")
        }
        (ItemMediaKind::Video, InterpreterStage::Visual) => {
            format!("{base_version}+{VIDEO_VISUAL_PIPELINE_TAG}")
        }
        _ => base_version.to_string(),
    }
}

fn record_completed_interpreter_runs(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
    scanned: &ScannedItem,
    has_document_text: bool,
    pdf_ocr_completed: bool,
    interpreters: &InterpreterSuite,
    now_ms: i64,
) -> rusqlite::Result<()> {
    let media_kind = scanned.media_kind;
    match media_kind {
        ItemMediaKind::Text if has_document_text || document::eligible(scanned) => {
            let doc = interpreters.document();
            record_interpreter_run(
                tx,
                item_id,
                InterpreterStage::Document,
                doc.name(),
                doc.version(),
                now_ms,
            )?;
        }
        ItemMediaKind::Text if markdown::eligible(scanned) => {
            record_interpreter_run(
                tx,
                item_id,
                InterpreterStage::Markdown,
                markdown::NAME,
                markdown::version(),
                now_ms,
            )?;
        }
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
            if pdf_ocr_completed {
                let ocr = interpreters.ocr();
                let ocr_version =
                    effective_stage_version(media_kind, InterpreterStage::Ocr, ocr.version());
                record_interpreter_run(
                    tx,
                    item_id,
                    InterpreterStage::Ocr,
                    ocr.name(),
                    &ocr_version,
                    now_ms,
                )?;
            }
        }
        ItemMediaKind::Image | ItemMediaKind::Video if interpreters.ocr().available() => {
            let ocr = interpreters.ocr();
            let ocr_version =
                effective_stage_version(media_kind, InterpreterStage::Ocr, ocr.version());
            record_interpreter_run(
                tx,
                item_id,
                InterpreterStage::Ocr,
                ocr.name(),
                &ocr_version,
                now_ms,
            )?;
        }
        _ => {}
    }
    if matches!(media_kind, ItemMediaKind::Image | ItemMediaKind::Video)
        && let Some(visual) = interpreters.visual()
    {
        let visual_version =
            effective_stage_version(media_kind, InterpreterStage::Visual, visual.version());
        record_interpreter_run(
            tx,
            item_id,
            InterpreterStage::Visual,
            visual.name(),
            &visual_version,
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

/// Compare structured metadata independently of content fingerprints. This
/// covers unchanged, partial and attachment Items without touching any stage
/// marker or rewriting the name indexes on idle Syncs.
fn refresh_participants(
    tx: &rusqlite::Transaction<'_>,
    source_id: i64,
    mut people: crate::connector::Participants,
) -> Result<bool> {
    use std::collections::{BTreeMap, BTreeSet};
    let mut changed = false;
    let mut items =
        tx.prepare("SELECT id, locator FROM items WHERE source_id=? AND status='active'")?;
    let mut current =
        tx.prepare("SELECT role, handle, display_name FROM item_participants WHERE item_id=?")?;
    let mut stored_words = tx.prepare(
        "SELECT w.word FROM participant_words w JOIN item_participants p ON p.id=w.participant_id
         WHERE p.item_id=? AND p.role='contact_identity' AND p.handle=?",
    )?;
    let mut clear = tx.prepare("DELETE FROM item_participants WHERE item_id=?")?;
    let mut insert = tx.prepare("INSERT INTO item_participants(item_id,role,handle,display_name,name_key) VALUES(?,?,?,?,?)")?;
    let mut word =
        tx.prepare("INSERT OR IGNORE INTO participant_words(participant_id, word) VALUES(?,?)")?;
    let mut rows = items.query([source_id])?;
    while let Some(row) = rows.next()? {
        let id: i64 = row.get(0)?;
        let locator: String = row.get(1)?;
        let mut expected = BTreeMap::new();
        let mut directory_words = BTreeMap::new();
        for p in people.remove(&locator).unwrap_or_default() {
            if p.role == crate::connector::ParticipantRole::ContactIdentity {
                let mut words = BTreeSet::new();
                if let Some(display) = &p.display_name {
                    words.extend(name_words(&crate::connector::name_key(display)));
                }
                for alias in p.aliases {
                    let key = crate::connector::name_key(&alias);
                    words.extend(name_words(&key));
                    words.insert(key);
                }
                directory_words.insert(p.handle.clone(), words);
            }
            let key = (p.role.as_str().to_owned(), p.handle);
            let name = expected.entry(key).or_insert(None);
            if name.is_none() {
                *name = p.display_name;
            }
        }
        let existing = current
            .query_map([id], |r| Ok(((r.get(0)?, r.get(1)?), r.get(2)?)))?
            .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
        if existing == expected {
            // A nickname can change without changing the primary display name.
            let mut unchanged = true;
            for (handle, words) in &directory_words {
                let stored = stored_words
                    .query_map(params![id, handle], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<BTreeSet<_>>>()?;
                if *words != stored {
                    unchanged = false;
                    break;
                }
            }
            if unchanged {
                continue;
            }
        }
        changed = true;
        clear.execute([id])?;
        for ((role, handle), display) in expected {
            let key = display.as_deref().map(crate::connector::name_key);
            let participant = insert.insert(params![id, role, handle, display, key])?;
            let words = directory_words
                .remove(&handle)
                .unwrap_or_else(|| key.as_deref().into_iter().flat_map(name_words).collect());
            for token in words {
                word.execute(params![participant, token])?;
            }
        }
    }
    let inserted_coverage = tx.execute(
        "INSERT OR IGNORE INTO participant_coverage(source_id) VALUES(?)",
        [source_id],
    )?;
    Ok(changed || inserted_coverage > 0)
}

fn name_words(key: &str) -> impl Iterator<Item = String> + '_ {
    key.split(|c: char| !c.is_alphanumeric())
        .filter(move |t| !t.is_empty() && *t != key)
        .map(str::to_owned)
}

/// Synchronizes verified outer-header `Message-ID`s for active Apple Mail message Items
/// independently of content hashes so v6->v7 upgrades backfill unchanged messages without
/// re-running Interpreters or rewriting unchanged rows on idle Syncs.
fn refresh_mail_metadata(
    tx: &rusqlite::Transaction<'_>,
    source_id: i64,
    mut message_ids: HashMap<String, String>,
) -> Result<bool> {
    let mut changed = false;
    let mut active = tx.prepare(
        "SELECT i.id, i.locator, m.message_id
         FROM items i
         LEFT JOIN mail_metadata m ON m.item_id = i.id
         WHERE i.source_id = ?1 AND i.status = 'active'",
    )?;
    let mut upsert = tx.prepare(
        "INSERT INTO mail_metadata(item_id, message_id) VALUES(?1, ?2)
         ON CONFLICT(item_id) DO UPDATE SET message_id = excluded.message_id",
    )?;
    let mut clear = tx.prepare("DELETE FROM mail_metadata WHERE item_id = ?1")?;

    let rows: Vec<(i64, String, Option<String>)> = active
        .query_map([source_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (item_id, locator, existing) in rows {
        let expected = message_ids.remove(&locator).and_then(|raw| {
            crate::connector::is_mail_message_locator(&locator)
                .then(|| crate::connector::parse_rfc5322_message_id(raw.as_bytes()))
                .flatten()
        });
        if existing == expected {
            continue;
        }
        changed = true;
        match expected {
            Some(id) => {
                upsert.execute(params![item_id, id])?;
            }
            None => {
                clear.execute([item_id])?;
            }
        }
    }
    let inserted_coverage = tx.execute(
        "INSERT OR IGNORE INTO mail_metadata_coverage(source_id) VALUES(?1)",
        [source_id],
    )?;
    Ok(changed || inserted_coverage > 0)
}

fn refresh_executor_refs(
    tx: &rusqlite::Transaction<'_>,
    source_id: i64,
    stale_ids: &[i64],
    mut refs: HashMap<String, crate::connector::ExecutorRef>,
) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS executor_refs (
             item_id INTEGER PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE,
             app TEXT NOT NULL,
             external_id TEXT NOT NULL
         )",
    )?;
    for &item_id in stale_ids {
        tx.execute("DELETE FROM executor_refs WHERE item_id = ?1", [item_id])?;
    }
    if refs.is_empty() {
        return Ok(());
    }
    let mut active = tx.prepare(
        "SELECT i.id, i.locator, e.app, e.external_id
         FROM items i
         LEFT JOIN executor_refs e ON e.item_id = i.id
         WHERE i.source_id = ?1 AND i.status = 'active'",
    )?;
    let mut upsert = tx.prepare(
        "INSERT INTO executor_refs(item_id, app, external_id) VALUES(?1, ?2, ?3)
         ON CONFLICT(item_id) DO UPDATE SET app = excluded.app, external_id = excluded.external_id",
    )?;
    let rows: Vec<(i64, String, Option<String>, Option<String>)> = active
        .query_map([source_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })?
        .collect::<rusqlite::Result<_>>()?;
    for (item_id, locator, existing_app, existing_id) in rows {
        if let Some(target) = refs.remove(&locator)
            && (existing_app.as_deref() != Some(target.app.as_str())
                || existing_id.as_deref() != Some(target.id.as_str()))
        {
            upsert.execute(params![item_id, target.app, target.id])?;
        }
    }
    Ok(())
}

fn refresh_executor_facts(
    tx: &rusqlite::Transaction<'_>,
    source_id: i64,
    stale_ids: &[i64],
    mut facts: HashMap<String, Vec<(String, String)>>,
) -> Result<()> {
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS executor_facts (
             item_id INTEGER PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE,
             facts_json TEXT NOT NULL
         )",
    )?;
    for &item_id in stale_ids {
        tx.execute("DELETE FROM executor_facts WHERE item_id = ?1", [item_id])?;
    }
    if facts.is_empty() {
        return Ok(());
    }
    let mut active = tx.prepare(
        "SELECT i.id, i.locator, f.facts_json
         FROM items i
         LEFT JOIN executor_facts f ON f.item_id = i.id
         WHERE i.source_id = ?1 AND i.status = 'active'",
    )?;
    let mut upsert = tx.prepare(
        "INSERT INTO executor_facts(item_id, facts_json) VALUES(?1, ?2)
         ON CONFLICT(item_id) DO UPDATE SET facts_json = excluded.facts_json",
    )?;
    let mut clear = tx.prepare("DELETE FROM executor_facts WHERE item_id = ?1")?;
    let rows: Vec<(i64, String, Option<String>)> = active
        .query_map([source_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (item_id, locator, existing_json) in rows {
        if let Some(pairs) = facts.remove(&locator) {
            if pairs.is_empty() {
                if existing_json.is_some() {
                    clear.execute([item_id])?;
                }
            } else {
                let encoded = serde_json::to_string(&pairs).unwrap_or_else(|_| "[]".into());
                if existing_json.as_deref() != Some(encoded.as_str()) {
                    upsert.execute(params![item_id, encoded])?;
                }
            }
        }
    }
    Ok(())
}
