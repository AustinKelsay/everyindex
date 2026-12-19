//! sqlite-vec visual kNN search over Clipstral embeddings, read inside one snapshot.

use super::{ReadSnapshotGuard, SearchScope};
use crate::catalog::items::format_segment_locator;
use crate::catalog::snippet::{format_compact_snippet, format_timestamp_ms, truncate_chars};
use crate::catalog::{Catalog, CatalogError, Match, Result};

use crate::connector::ItemMediaKind;
use crate::interpreter::embedding_to_le_bytes;
use rusqlite::{OptionalExtension, params, params_from_iter};
use std::collections::HashSet;

const HTTP_VISUAL_INTERPRETER_NAME: &str = "http_visual";

#[derive(Clone, Copy)]
pub(super) enum VisualModelFilter<'a> {
    /// Wire-compatible remote peer query with no visual model metadata.
    Any,
    /// Strict `(interpreter_name, interpreter_version)` match (including `+video-frames-v2`),
    /// used for `http_visual` so switching `--visual-model` or backends never mixes vector spaces.
    Exact { name: &'a str, version: &'a str },
    /// Non-`http_visual` local interpreter (such as `clipstral_mlx` across presets): never mix
    /// with `http_visual` embeddings while keeping Clipstral preset compatibility intact.
    ExcludeHttpVisual,
}

impl<'a> VisualModelFilter<'a> {
    pub(super) fn from_model(model: Option<(&'a str, &'a str)>) -> Self {
        match model {
            Some((name, version)) if name == HTTP_VISUAL_INTERPRETER_NAME => {
                Self::Exact { name, version }
            }
            Some(_) => Self::ExcludeHttpVisual,
            None => Self::Any,
        }
    }

    fn append_predicate(self, predicate: &mut String, bound: &mut Vec<rusqlite::types::Value>) {
        match self {
            Self::Any => {}
            Self::Exact { name, version } => {
                predicate.push_str(
                    " AND embeddings.interpreter_name = ? AND embeddings.interpreter_version IN (?, ?)",
                );
                bound.push(name.to_owned().into());
                bound.push(version.to_owned().into());
                bound.push(
                    format!(
                        "{version}+{}",
                        crate::catalog::sync::VIDEO_VISUAL_PIPELINE_TAG
                    )
                    .into(),
                );
            }
            Self::ExcludeHttpVisual => {
                predicate.push_str(" AND embeddings.interpreter_name <> ?");
                bound.push(HTTP_VISUAL_INTERPRETER_NAME.to_owned().into());
            }
        }
    }
}

impl Catalog {
    // vec0 has one fixed dimension per table. An empty table cannot answer a query.
    pub(super) fn compatible_visual(&self, vector: &[f32]) -> Result<bool> {
        let dim = self
            .conn
            .query_row(
                "SELECT vec_length(embedding) FROM vec_embeddings LIMIT 1",
                [],
                |row| row.get::<_, i64>(0),
            )
            .optional()?;
        Ok(dim == Some(vector.len() as i64))
    }

    fn embedding_count(&self) -> Result<usize> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT COUNT(*) FROM embeddings")?;
        let count: i64 = stmt.query_row([], |row| row.get(0))?;
        Ok(count.max(0) as usize)
    }

    pub(super) fn active_embedding_count(
        &self,
        scope: SearchScope<'_>,
        model: Option<(&str, &str)>,
    ) -> Result<usize> {
        let mut bound = Vec::new();
        let mut predicate = scope.predicate(&mut bound);
        VisualModelFilter::from_model(model).append_predicate(&mut predicate, &mut bound);
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT COUNT(*)
             FROM embeddings
             JOIN items ON items.id = embeddings.item_id
             JOIN sources ON sources.id = items.source_id
             WHERE {predicate}",
        ))?;
        let count: i64 = stmt.query_row(params_from_iter(bound), |row| row.get(0))?;
        Ok(count.max(0) as usize)
    }

    pub(super) fn search_visual_knn(
        &self,
        normalized_query: &[f32],
        scope: SearchScope<'_>,
        model: Option<(&str, &str)>,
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

        let active = self.active_embedding_count(scope, model)?;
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

        let mut bound = vec![query_blob.into(), 0.into()];
        let mut predicate = scope.predicate(&mut bound);
        VisualModelFilter::from_model(model).append_predicate(&mut predicate, &mut bound);
        let knn_sql = format!(
            r#"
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
            WHERE {predicate}
            ORDER BY knn.distance ASC, embeddings.item_id ASC, COALESCE(embeddings.segment_id, -1) ASC
        "#
        );

        let max_knn_k = total.min(SQLITE_VEC_MAX_K);
        let mut k = (limit * 10).max(64).min(max_knn_k);
        let mut matches = Vec::new();
        let mut hit_floor;
        loop {
            matches.clear();
            let mut seen = HashSet::new();
            hit_floor = false;

            bound[1] = (k as i64).into();
            let mut stmt = self.conn.prepare_cached(&knn_sql)?;
            let rows = stmt.query_map(params_from_iter(&bound), |row| {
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
            // Exact distance uses the same predicate and bindings except k (?2).
            bound.remove(1);
            let exact_sql = format!(
                r#"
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
                WHERE {predicate}
                ORDER BY distance ASC, embeddings.item_id ASC, COALESCE(embeddings.segment_id, -1) ASC
            "#
            );
            matches.clear();
            let mut seen = HashSet::new();
            let mut stmt = self.conn.prepare_cached(&exact_sql)?;
            let rows = stmt.query_map(params_from_iter(bound), |row| {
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
            peer: None,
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
