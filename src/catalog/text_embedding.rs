//! The opt-in `text_embedding` stage: dense vectors over an Item's STORED Interpretations.
//!
//! Unlike the other stages this one never touches a Connector or materializes an Item: it
//! reads the `pdf_text` / `text` / `ocr` / `transcript` Interpretations already in the
//! Catalog, chunks them ([`chunk_text_for_embedding`]), embeds the chunks plus an Item head
//! entry with a [`TextEmbeddingInterpreter`], and stores the vectors in `text_chunks` +
//! `vec_text_chunks` (a space separate from Clipstral's `vec_embeddings`, ADR 0012).
//! Enabling `--semantic` on an existing Catalog therefore backfills without re-running OCR,
//! PDF extraction, or speech, and an idle Sync does nothing. The completion marker lives in
//! `interpreter_runs` under stage `text_embedding`.

use super::sync::{InterpreterStage, record_interpreter_run};
use super::{Catalog, CatalogError, Result, SyncItemError, TextEmbeddingReport, now_epoch_ms};

use crate::interpreter::{
    CAPTION_CHUNK_BASE, InterpreterError, InterpreterSuite, TEXT_EMBEDDING_DIM,
    TextEmbeddingInterpreter, chunk_text_for_embedding, embedding_to_le_bytes, head_entry_text,
};
use rusqlite::params;

/// Removes an Item's text chunks (and their vectors) inside `tx`.
pub(super) fn clear_item_text_chunks(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM vec_text_chunks
         WHERE rowid IN (SELECT id FROM text_chunks WHERE item_id = ?1)",
        params![item_id],
    )?;
    tx.execute(
        "DELETE FROM text_chunks WHERE item_id = ?1",
        params![item_id],
    )?;
    Ok(())
}

/// Drops an Item's chunks and its `text_embedding` completion marker so the next Sync
/// re-embeds it (its stored text changed).
pub(super) fn invalidate_item_text_embedding(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
) -> rusqlite::Result<()> {
    clear_item_text_chunks(tx, item_id)?;
    tx.execute(
        "DELETE FROM interpreter_runs WHERE item_id = ?1 AND stage = 'text_embedding'",
        params![item_id],
    )?;
    Ok(())
}

impl Catalog {
    /// Number of stored text chunks (including Item head entries) across the Catalog.
    pub fn text_chunk_count(&self) -> Result<usize> {
        let n: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM text_chunks", [], |row| row.get(0))?;
        Ok(n.max(0) as usize)
    }

    /// Runs only the `text_embedding` stage for one Source (or all), from stored
    /// Interpretations, without scanning any Source. Requires a text-embedding Interpreter
    /// on `interpreters`; without one it reports zeros.
    pub fn backfill_text_embeddings(
        &mut self,
        source_name: Option<&str>,
        interpreters: &InterpreterSuite,
    ) -> Result<Vec<TextEmbeddingReport>> {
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
            reports.push(self.run_text_embedding_stage(source.id, &source.name, interpreters)?);
        }
        Ok(reports)
    }

    /// Embeds every active Item of `source_id` whose `text_embedding` marker is missing or
    /// stale for the configured Interpreter. Callers hold the mutation lock.
    pub(super) fn run_text_embedding_stage(
        &mut self,
        source_id: i64,
        source_name: &str,
        interpreters: &InterpreterSuite,
    ) -> Result<TextEmbeddingReport> {
        let mut report = TextEmbeddingReport {
            source_name: source_name.to_string(),
            embedded_items: 0,
            chunks: 0,
            errors: Vec::new(),
        };
        let Some(embedder) = interpreters.text_embedding() else {
            return Ok(report);
        };
        if embedder.dimension() != TEXT_EMBEDDING_DIM {
            // `vec_text_chunks` is a fixed float[1024] table (ADR 0012); fail the stage
            // before any Item is touched instead of erroring on every insert.
            report.errors.push(SyncItemError {
                locator: "text_embedding".to_string(),
                message: format!(
                    "text-embedding model '{} {}' produces {}-dimensional vectors but the Catalog stores {TEXT_EMBEDDING_DIM}; choose a {TEXT_EMBEDDING_DIM}-dimensional model (default qwen3-embedding:0.6b via EIDX_SEMANTIC_MODEL)",
                    embedder.name(),
                    embedder.version(),
                    embedder.dimension(),
                ),
            });
            return Ok(report);
        }

        let pending: Vec<(i64, String, String)> = {
            let mut stmt = self.conn.prepare(
                "SELECT i.id, i.locator, i.relative_path
                 FROM items i
                 LEFT JOIN interpreter_runs r
                        ON r.item_id = i.id AND r.stage = 'text_embedding'
                 WHERE i.source_id = ?1
                   AND i.status = 'active'
                   AND (r.item_id IS NULL
                        OR r.interpreter_name <> ?2
                        OR r.interpreter_version <> ?3)
                 ORDER BY i.id ASC",
            )?;
            stmt.query_map(
                params![source_id, embedder.name(), embedder.version()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };

        for (item_id, locator, relative_path) in pending {
            let text = self.load_item_text_for_embedding(item_id)?;
            let mut entries: Vec<(i64, String)> = Vec::new();
            let chunks = chunk_text_for_embedding(&text);
            if let Some(first) = chunks.first() {
                entries.push((-1, head_entry_text(&relative_path, first)));
                entries.extend(chunks.into_iter().enumerate().map(|(i, c)| (i as i64, c)));
            }
            // A video Caption is embedded apart from the Item's other text (ADR 0016), so a
            // dense match on it can be recognised and weighed on its own.
            let caption = self.load_item_caption_text(item_id)?;
            entries.extend(
                chunk_text_for_embedding(&caption)
                    .into_iter()
                    .enumerate()
                    .map(|(i, c)| (CAPTION_CHUNK_BASE + i as i64, c)),
            );

            let vectors = if entries.is_empty() {
                Vec::new()
            } else {
                let texts: Vec<String> = entries.iter().map(|(_, t)| t.clone()).collect();
                match embed_entries(embedder, &texts) {
                    Ok(vectors) => vectors,
                    Err(err) => {
                        let unavailable =
                            matches!(err, InterpreterError::TextEmbeddingUnavailable { .. });
                        report.errors.push(SyncItemError {
                            locator,
                            message: err.to_string(),
                        });
                        if unavailable {
                            // The backend is down or the model is missing: stop this pass
                            // (remaining Items retry on the next Sync) instead of failing each.
                            break;
                        }
                        continue;
                    }
                }
            };

            let now = now_epoch_ms();
            let tx = self.conn.transaction()?;
            clear_item_text_chunks(&tx, item_id)?;
            for ((chunk_index, _), vector) in entries.iter().zip(&vectors) {
                tx.execute(
                    "INSERT INTO text_chunks (
                         item_id, chunk_index, interpreter_name, interpreter_version, created_at_ms
                     ) VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![
                        item_id,
                        chunk_index,
                        embedder.name(),
                        embedder.version(),
                        now
                    ],
                )?;
                let chunk_id = tx.last_insert_rowid();
                tx.execute(
                    "INSERT INTO vec_text_chunks (rowid, embedding) VALUES (?1, ?2)",
                    params![chunk_id, embedding_to_le_bytes(vector)],
                )?;
            }
            record_interpreter_run(
                &tx,
                item_id,
                InterpreterStage::TextEmbedding,
                embedder.name(),
                embedder.version(),
                now,
            )?;
            tx.commit()?;
            if !vectors.is_empty() {
                report.embedded_items += 1;
                report.chunks += vectors.len();
            }
        }
        Ok(report)
    }

    /// An Item's stored Caption text (empty when it has none).
    pub(super) fn load_item_caption_text(&self, item_id: i64) -> Result<String> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT content FROM interpretations WHERE item_id = ?1 AND kind = 'caption' ORDER BY id",
        )?;
        let parts = stmt
            .query_map(params![item_id], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(parts.join(" "))
    }

    /// Concatenates an Item's stored text Interpretations in Segment order.
    pub(super) fn load_item_text_for_embedding(&self, item_id: i64) -> Result<String> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT x.content
             FROM interpretations x
             LEFT JOIN segments s ON s.id = x.segment_id
             WHERE x.item_id = ?1
               AND x.kind IN ('pdf_text', 'text', 'ocr', 'transcript')
             ORDER BY COALESCE(s.start_ms, 0) ASC, x.id ASC",
        )?;
        let parts = stmt
            .query_map(params![item_id], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(parts.join(" "))
    }
}

fn embed_entries(
    embedder: &dyn TextEmbeddingInterpreter,
    texts: &[String],
) -> std::result::Result<Vec<Vec<f32>>, InterpreterError> {
    let vectors = embedder.embed_documents(texts)?;
    if vectors.len() != texts.len() {
        return Err(InterpreterError::TextEmbedding {
            message: format!(
                "embedder returned {} vectors for {} inputs",
                vectors.len(),
                texts.len()
            ),
        });
    }
    if let Some(bad) = vectors.iter().find(|v| v.len() != embedder.dimension()) {
        return Err(InterpreterError::TextEmbedding {
            message: format!(
                "embedder returned a {}-dimensional vector, expected {}",
                bad.len(),
                embedder.dimension()
            ),
        });
    }
    Ok(vectors)
}
