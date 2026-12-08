//! sqlite-vec visual kNN search over Clipstral embeddings, read inside one snapshot.

use crate::catalog::items::format_segment_locator;
use crate::catalog::snippet::{format_compact_snippet, format_timestamp_ms, truncate_chars};
use crate::catalog::{Catalog, CatalogError, Match, Result};

use crate::connector::ItemMediaKind;
use crate::interpreter::embedding_to_le_bytes;
use rusqlite::{OptionalExtension, params};
use std::collections::HashSet;

impl Catalog {
    fn embedding_count(&self) -> Result<usize> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT COUNT(*) FROM embeddings")?;
        let count: i64 = stmt.query_row([], |row| row.get(0))?;
        Ok(count.max(0) as usize)
    }

    pub(super) fn active_embedding_count_for_source(&self, source: Option<&str>) -> Result<usize> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT COUNT(*)
             FROM embeddings
             JOIN items ON items.id = embeddings.item_id
             JOIN sources ON sources.id = items.source_id
             WHERE items.status = 'active'
               AND (?1 IS NULL OR sources.name = ?1)",
        )?;
        let count: i64 = stmt.query_row(params![source], |row| row.get(0))?;
        Ok(count.max(0) as usize)
    }

    pub(super) fn search_visual_knn(
        &self,
        normalized_query: &[f32],
        source: Option<&str>,
        limit: usize,
        max_snippet_chars: usize,
        min_visual_similarity: f32,
    ) -> Result<Vec<Match>> {
        // Hard limit enforced by sqlite-vec 0.1.9 on `vec0` `k = ?` queries.
        const SQLITE_VEC_MAX_K: usize = 4096;

        // Pin one consistent WAL read snapshot across count checks, kNN / exact distance scan,
        // and deferred winner snippet enrichment so concurrent Sync never mixes old scores with
        // newly replaced Interpretations.
        let _snapshot = ReadSnapshotGuard::begin(&self.conn)?;

        let active = self.active_embedding_count_for_source(source)?;
        if active == 0 {
            return Ok(Vec::new());
        }
        let total = self.embedding_count()?;
        if total == 0 {
            return Ok(Vec::new());
        }
        let effective_target = limit.min(active);
        let query_blob = embedding_to_le_bytes(normalized_query);
        let floor = f64::from(min_visual_similarity);

        let knn_sql = r#"
            WITH knn AS (
                SELECT rowid, distance
                FROM vec_embeddings
                WHERE embedding MATCH ?1
                  AND k = ?2
            )
            SELECT
                knn.distance,
                embeddings.item_id,
                embeddings.segment_id,
                segments.segment_index,
                segments.start_ms,
                segments.end_ms,
                items.locator,
                items.relative_path,
                sources.name,
                items.media_kind
            FROM knn
            JOIN embeddings ON embeddings.id = knn.rowid
            JOIN items ON items.id = embeddings.item_id
            JOIN sources ON sources.id = items.source_id
            LEFT JOIN segments ON segments.id = embeddings.segment_id
            WHERE items.status = 'active'
              AND (?3 IS NULL OR sources.name = ?3)
            ORDER BY knn.distance ASC, embeddings.item_id ASC, COALESCE(embeddings.segment_id, -1) ASC
        "#;

        let max_knn_k = total.min(SQLITE_VEC_MAX_K);
        let mut k = (limit * 10).max(64).min(max_knn_k);
        let mut matches = Vec::new();
        let mut hit_floor;
        loop {
            matches.clear();
            let mut seen = HashSet::new();
            hit_floor = false;

            let mut stmt = self.conn.prepare_cached(knn_sql)?;
            let rows = stmt.query_map(params![&query_blob, k as i64, source], |row| {
                map_visual_match_row(row, max_snippet_chars)
            })?;

            for row in rows {
                let (cosine_sim, m) = row?;
                if cosine_sim < floor {
                    hit_floor = true;
                    break;
                }
                if seen.insert((m.item_id, m.segment_id)) {
                    matches.push(m);
                    if matches.len() >= limit {
                        break;
                    }
                }
            }
            drop(stmt);

            // Stop once we have enough matches for `limit` (or all active embeddings in scope),
            // hit the similarity floor, or hit `max_knn_k`; otherwise widen `k` up to `max_knn_k`.
            if matches.len() >= effective_target || hit_floor || k >= max_knn_k {
                break;
            }
            k = k.saturating_mul(4).min(max_knn_k);
        }

        // If `total > SQLITE_VEC_MAX_K` and top-4096 global kNN was saturated by other Sources
        // (or stale Items) without reaching `effective_target` or `floor`, run an exact
        // source-scoped `vec_distance_L2` fallback so recall never breaks past 4,096 embeddings.
        if matches.len() < effective_target && !hit_floor && total > SQLITE_VEC_MAX_K {
            let exact_sql = r#"
                SELECT
                    vec_distance_L2(vec_embeddings.embedding, ?1) AS distance,
                    embeddings.item_id,
                    embeddings.segment_id,
                    segments.segment_index,
                    segments.start_ms,
                    segments.end_ms,
                    items.locator,
                    items.relative_path,
                    sources.name,
                    items.media_kind
                FROM embeddings
                JOIN vec_embeddings ON vec_embeddings.rowid = embeddings.id
                JOIN items ON items.id = embeddings.item_id
                JOIN sources ON sources.id = items.source_id
                LEFT JOIN segments ON segments.id = embeddings.segment_id
                WHERE items.status = 'active'
                  AND (?2 IS NULL OR sources.name = ?2)
                ORDER BY distance ASC, embeddings.item_id ASC, COALESCE(embeddings.segment_id, -1) ASC
            "#;
            matches.clear();
            let mut seen = HashSet::new();
            let mut stmt = self.conn.prepare_cached(exact_sql)?;
            let rows = stmt.query_map(params![&query_blob, source], |row| {
                map_visual_match_row(row, max_snippet_chars)
            })?;
            for row in rows {
                let (cosine_sim, m) = row?;
                if cosine_sim < floor {
                    break;
                }
                if seen.insert((m.item_id, m.segment_id)) {
                    matches.push(m);
                    if matches.len() >= limit {
                        break;
                    }
                }
            }
        }

        // Enrich ONLY the final <= `limit` item-level winners with their first text excerpt
        // inside the same read snapshot, avoiding correlated subqueries over discarded candidates.
        let mut interp_stmt = self.conn.prepare_cached(
            "SELECT content FROM interpretations WHERE item_id = ?1 ORDER BY id ASC LIMIT 1",
        )?;
        for m in &mut matches {
            if m.segment_id.is_none()
                && let Some(text) = interp_stmt
                    .query_row(params![m.item_id], |row| row.get::<_, String>(0))
                    .optional()?
                && !text.trim().is_empty()
            {
                let fallback = format!("[visual] {}", m.relative_path);
                m.snippet = format_compact_snippet(&text, &fallback, max_snippet_chars);
            }
        }

        Ok(matches)
    }
}

struct ReadSnapshotGuard<'a> {
    conn: &'a rusqlite::Connection,
    started_tx: bool,
}

impl<'a> ReadSnapshotGuard<'a> {
    fn begin(conn: &'a rusqlite::Connection) -> rusqlite::Result<Self> {
        if conn.is_autocommit() {
            conn.execute_batch("BEGIN DEFERRED")?;
            Ok(Self {
                conn,
                started_tx: true,
            })
        } else {
            Ok(Self {
                conn,
                started_tx: false,
            })
        }
    }
}

impl Drop for ReadSnapshotGuard<'_> {
    fn drop(&mut self) {
        if self.started_tx {
            let _ = self.conn.execute_batch("ROLLBACK");
        }
    }
}

fn map_visual_match_row(
    row: &rusqlite::Row<'_>,
    max_snippet_chars: usize,
) -> rusqlite::Result<(f64, Match)> {
    let l2_dist: f64 = row.get(0)?;
    let cosine_sim = (1.0 - (l2_dist * l2_dist) / 2.0).clamp(-1.0, 1.0);
    let item_id: i64 = row.get(1)?;
    let segment_id: Option<i64> = row.get(2)?;
    let segment_index = row.get::<_, Option<i64>>(3)?.map(|v| v as usize);
    let start_ms: Option<i64> = row.get(4)?;
    let end_ms: Option<i64> = row.get(5)?;
    let item_locator: String = row.get(6)?;
    let relative_path: String = row.get(7)?;
    let source_name: String = row.get(8)?;
    let media_str: String = row.get(9)?;
    let media_kind = ItemMediaKind::parse(&media_str).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            9,
            rusqlite::types::Type::Text,
            Box::new(CatalogError::UnknownMediaKind(media_str)),
        )
    })?;

    let (locator, fallback_snippet) = match (segment_index, start_ms, end_ms) {
        (Some(idx), Some(s), Some(e)) => (
            format_segment_locator(&item_locator, s, e),
            format!(
                "segment {} ({}-{}) in {}",
                idx,
                format_timestamp_ms(s),
                format_timestamp_ms(e),
                relative_path
            ),
        ),
        _ => (item_locator, format!("[visual] {relative_path}")),
    };

    Ok((
        cosine_sim,
        Match {
            item_id,
            segment_id,
            segment_index,
            start_ms,
            end_ms,
            locator,
            relative_path,
            source_name,
            media_kind,
            interpretation_kind: "visual".to_string(),
            score: cosine_sim,
            snippet: truncate_chars(&fallback_snippet, max_snippet_chars),
        },
    ))
}
