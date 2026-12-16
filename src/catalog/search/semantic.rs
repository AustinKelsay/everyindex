//! sqlite-vec kNN over stored text-chunk embeddings (`--semantic`), max-sim per Item.

use super::{ReadSnapshotGuard, SearchScope};
use crate::catalog::snippet::{format_compact_snippet, truncate_chars};
use crate::catalog::{Catalog, CatalogError, Match, Result};

use crate::connector::ItemMediaKind;
use crate::interpreter::{chunk_text_for_embedding, embedding_to_le_bytes};
use rusqlite::{OptionalExtension, params, params_from_iter};
use std::collections::HashSet;

/// One Item-level dense match: its best chunk's cosine similarity to the query.
pub(super) struct DenseMatch {
    pub item: Match,
    pub cosine: f64,
    /// `chunk_index` of the best-matching chunk (`-1` is the Item head entry).
    pub chunk_index: i64,
}

impl Catalog {
    pub(super) fn active_text_chunk_count(
        &self,
        scope: SearchScope<'_>,
        model: (&str, &str),
    ) -> Result<usize> {
        let mut bound = vec![model.0.to_owned().into(), model.1.to_owned().into()];
        let scope = scope.predicate(&mut bound);
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT COUNT(*)
             FROM text_chunks
             JOIN items ON items.id = text_chunks.item_id
             JOIN sources ON sources.id = items.source_id
             WHERE text_chunks.interpreter_name = ? AND text_chunks.interpreter_version = ?
               AND {scope}",
        ))?;
        let count: i64 = stmt.query_row(params_from_iter(bound), |row| row.get(0))?;
        Ok(count.max(0) as usize)
    }

    /// Returns up to `depth` distinct active Items ranked by their best text-chunk cosine.
    pub(super) fn search_semantic_knn(
        &self,
        normalized_query: &[f32],
        model: (&str, &str),
        scope: SearchScope<'_>,
        depth: usize,
        max_snippet_chars: usize,
    ) -> Result<Vec<DenseMatch>> {
        // Hard limit enforced by sqlite-vec on `vec0` `k = ?` queries.
        const SQLITE_VEC_MAX_K: usize = 4096;

        let _snapshot = ReadSnapshotGuard::begin(&self.conn)?;
        // k is global across the vec0 table, including out-of-scope models.
        let total: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM text_chunks", [], |row| row.get(0))?;
        let total = total.max(0) as usize;
        if total == 0 || depth == 0 {
            return Ok(Vec::new());
        }
        let query_blob = embedding_to_le_bytes(normalized_query);

        let mut bound = vec![
            query_blob.into(),
            0.into(),
            model.0.to_owned().into(),
            model.1.to_owned().into(),
        ];
        let predicate = scope.predicate(&mut bound);
        let knn_sql = format!(
            r#"
            WITH knn AS (
                SELECT rowid, distance
                FROM vec_text_chunks
                WHERE embedding MATCH ?1
                  AND k = ?2
            )
            SELECT knn.distance, items.id, items.locator, items.relative_path,
                   sources.name, items.media_kind, text_chunks.chunk_index
            FROM knn
            JOIN text_chunks ON text_chunks.id = knn.rowid
            JOIN items ON items.id = text_chunks.item_id
            JOIN sources ON sources.id = items.source_id
            WHERE text_chunks.interpreter_name = ? AND text_chunks.interpreter_version = ?
              AND {predicate}
            ORDER BY knn.distance ASC, items.id ASC
        "#
        );

        let max_knn_k = total.min(SQLITE_VEC_MAX_K);
        let mut k = (depth * 12).max(256).min(max_knn_k);
        let mut matches: Vec<DenseMatch>;
        loop {
            matches = Vec::new();
            let mut seen = HashSet::new();
            bound[1] = (k as i64).into();
            let mut stmt = self.conn.prepare_cached(&knn_sql)?;
            let rows = stmt.query_map(params_from_iter(&bound), |row| {
                map_dense_row(row, max_snippet_chars)
            })?;
            for row in rows {
                let dense = row?;
                if seen.insert(dense.item.item_id) {
                    matches.push(dense);
                    if matches.len() >= depth {
                        break;
                    }
                }
            }
            drop(stmt);
            if matches.len() >= depth || k >= max_knn_k {
                break;
            }
            k = k.saturating_mul(4).min(max_knn_k);
        }

        // Past 4,096 chunks the global top-k can be saturated by other Sources or stale
        // Items; fall back to an exact source-scoped scan so recall never silently drops.
        if matches.len() < depth && total > SQLITE_VEC_MAX_K {
            // Exact distance uses the same predicate and bindings except k (?2).
            bound.remove(1);
            let exact_sql = format!(
                r#"
                SELECT vec_distance_L2(vec_text_chunks.embedding, ?1) AS distance,
                       items.id, items.locator, items.relative_path,
                       sources.name, items.media_kind, text_chunks.chunk_index
                FROM text_chunks
                JOIN vec_text_chunks ON vec_text_chunks.rowid = text_chunks.id
                JOIN items ON items.id = text_chunks.item_id
                JOIN sources ON sources.id = items.source_id
                WHERE text_chunks.interpreter_name = ? AND text_chunks.interpreter_version = ?
                  AND {predicate}
                ORDER BY distance ASC, items.id ASC
            "#
            );
            matches = Vec::new();
            let mut seen = HashSet::new();
            let mut stmt = self.conn.prepare_cached(&exact_sql)?;
            let rows = stmt.query_map(params_from_iter(bound), |row| {
                map_dense_row(row, max_snippet_chars)
            })?;
            for row in rows {
                let dense = row?;
                if seen.insert(dense.item.item_id) {
                    matches.push(dense);
                    if matches.len() >= depth {
                        break;
                    }
                }
            }
        }

        for dense in &mut matches {
            if let Some(text) = self.dense_snippet_source(dense.item.item_id, dense.chunk_index)? {
                let fallback = format!("[semantic] {}", dense.item.relative_path);
                dense.item.snippet = format_compact_snippet(&text, &fallback, max_snippet_chars);
            }
        }
        Ok(matches)
    }

    /// Text for a dense Match's snippet: the best-matching chunk, recomputed from the Item's
    /// stored text Interpretations (chunking is deterministic), else the first text-kind
    /// Interpretation. Never an arbitrary Interpretation row such as a `[visual]` marker.
    fn dense_snippet_source(&self, item_id: i64, chunk_index: i64) -> Result<Option<String>> {
        let text = self.load_item_text_for_embedding(item_id)?;
        let chunks = chunk_text_for_embedding(&text);
        let best = usize::try_from(chunk_index.max(0))
            .ok()
            .and_then(|i| chunks.into_iter().nth(i));
        if best.as_deref().is_some_and(|c| !c.trim().is_empty()) {
            return Ok(best);
        }
        let first_text = self
            .conn
            .prepare_cached(
                "SELECT content FROM interpretations
                 WHERE item_id = ?1 AND kind IN ('pdf_text', 'document_text', 'text', 'markdown', 'ocr', 'transcript')
                   AND TRIM(content) <> ''
                 ORDER BY id ASC LIMIT 1",
            )?
            .query_row(params![item_id], |row| row.get::<_, String>(0))
            .optional()?;
        Ok(first_text)
    }
}

fn map_dense_row(
    row: &rusqlite::Row<'_>,
    max_snippet_chars: usize,
) -> rusqlite::Result<DenseMatch> {
    let l2_dist: f64 = row.get(0)?;
    let cosine = (1.0 - (l2_dist * l2_dist) / 2.0).clamp(-1.0, 1.0);
    let media_str: String = row.get(5)?;
    let media_kind = ItemMediaKind::parse(&media_str).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            5,
            rusqlite::types::Type::Text,
            Box::new(CatalogError::UnknownMediaKind(media_str)),
        )
    })?;
    let relative_path: String = row.get(3)?;
    Ok(DenseMatch {
        cosine,
        chunk_index: row.get(6)?,
        item: Match {
            peer: None,
            item_id: row.get(1)?,
            segment_id: None,
            segment_index: None,
            start_ms: None,
            end_ms: None,
            locator: row.get(2)?,
            snippet: truncate_chars(&format!("[semantic] {relative_path}"), max_snippet_chars),
            relative_path,
            source_name: row.get(4)?,
            media_kind,
            interpretation_kind: "semantic".to_string(),
            score: cosine,
        },
    })
}
