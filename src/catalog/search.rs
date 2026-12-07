//! Search: FTS5 lexical, sqlite-vec visual, tiered RRF fusion, and Decision filters.
//!
//! `Catalog::search` turns a [`SearchQuery`] into compact
//! [`Match`]es. Text queries run a tiered FTS5 lexical pass (strict AND,
//! then relaxed OR) and, when a visual Interpreter is configured, a Clipstral
//! text-to-image kNN pass over sqlite-vec; the two rankings are merged with
//! reciprocal-rank fusion (RRF). Image queries run visual kNN only. Decision-only
//! queries select Items/Segments by stored Decisions, and Decision filters can
//! further narrow any query. Results are bounded snippets, never full content.

use super::items::{format_segment_locator, parse_item_id_locator};
use super::snippet::{
    format_compact_snippet, format_timestamp_ms, normalize_unicode_spaces, truncate_chars,
};
use super::triage::row_to_stored_decision;
use super::{
    Catalog, CatalogError, DecisionFilter, Match, PeekRequest, Result, SearchQuery, StoredDecision,
};

use crate::connector::ItemMediaKind;
use crate::interpreter::{
    VisualEmbeddingInterpreter, embedding_to_le_bytes, l2_normalize_embedding,
};
use rusqlite::{OptionalExtension, params};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

impl Catalog {
    pub fn search(&self, query: &SearchQuery) -> Result<Vec<Match>> {
        self.search_inner(query, self.visual_interpreter.as_deref())
    }

    pub fn search_with_visual(
        &self,
        query: &SearchQuery,
        visual: &dyn VisualEmbeddingInterpreter,
    ) -> Result<Vec<Match>> {
        self.search_inner(query, Some(visual))
    }

    fn search_inner(
        &self,
        query: &SearchQuery,
        visual: Option<&dyn VisualEmbeddingInterpreter>,
    ) -> Result<Vec<Match>> {
        let limit = query.limit.max(1);
        let max_snippet_chars = query.max_snippet_chars.max(16);
        let has_decision_filters = !query.decision_filters.is_empty();
        let fetch_limit = if has_decision_filters {
            (limit * 8).max(64)
        } else {
            limit
        };

        // 1. Reference-image pure visual similarity search.
        if let Some(ref image_path) = query.image_path {
            let prepared = self
                .prepare_reference_image(image_path, query.restrict_reference_image_to_sources)?;
            let visual = visual.ok_or(CatalogError::VisualInterpreterRequired)?;
            let self_item_id = if query.exclude_self {
                self.resolve_item_id(&prepared.canonical_locator)?
            } else {
                None
            };
            let raw_embedding = visual.embed_image(prepared.embed_path())?;
            drop(prepared);
            let normalized = l2_normalize_embedding(raw_embedding, visual.dimension())?;
            let knn_limit = fetch_limit.saturating_add(usize::from(self_item_id.is_some()));
            let mut hits = self.search_visual_knn(
                &normalized,
                query.source.as_deref(),
                knn_limit,
                max_snippet_chars,
                query.min_visual_similarity,
            )?;
            if let Some(excluded_id) = self_item_id {
                hits.retain(|m| m.item_id != excluded_id);
            }
            hits.truncate(fetch_limit);
            return self.apply_decision_filters_to_matches(hits, &query.decision_filters, limit);
        }

        let trimmed_text = query
            .text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        // 2. Decision-only search without a text or image query.
        let Some(raw_text) = trimmed_text else {
            if has_decision_filters {
                return self.search_by_decisions(
                    &query.decision_filters,
                    query.source.as_deref(),
                    limit,
                    max_snippet_chars,
                );
            }
            return Ok(Vec::new());
        };

        // 3. Check whether we can run hybrid lexical + visual RRF search.
        let has_embeddings = visual.is_some() && self.embedding_count()? > 0;
        if !has_embeddings {
            let hits = self.search_lexical_fts(
                raw_text,
                query.source.as_deref(),
                fetch_limit,
                max_snippet_chars,
                false,
            )?;
            return self.apply_decision_filters_to_matches(hits, &query.decision_filters, limit);
        }

        let visual = visual.expect("checked is_some above");
        let candidate_limit = (fetch_limit * 4).max(64);

        let (exact_lexical_hits, or_fallback_hits) = self.search_lexical_fts_tiered(
            raw_text,
            query.source.as_deref(),
            candidate_limit,
            max_snippet_chars,
        )?;

        let raw_text_emb = visual.embed_text(raw_text)?;
        let normalized_text_emb = l2_normalize_embedding(raw_text_emb, visual.dimension())?;
        let visual_hits = self.search_visual_knn(
            &normalized_text_emb,
            query.source.as_deref(),
            candidate_limit,
            max_snippet_chars,
            query.min_visual_similarity,
        )?;

        let fused = fuse_rrf(
            exact_lexical_hits,
            or_fallback_hits,
            visual_hits,
            fetch_limit,
        );
        self.apply_decision_filters_to_matches(fused, &query.decision_filters, limit)
    }

    fn apply_decision_filters_to_matches(
        &self,
        matches: Vec<Match>,
        filters: &[DecisionFilter],
        limit: usize,
    ) -> Result<Vec<Match>> {
        if filters.is_empty() {
            return Ok(matches.into_iter().take(limit).collect());
        }
        let mut filtered = Vec::new();
        for m in matches {
            if self
                .match_satisfies_decision_filters(m.item_id, m.segment_id, filters)?
                .is_some()
            {
                filtered.push(m);
                if filtered.len() >= limit {
                    break;
                }
            }
        }
        Ok(filtered)
    }

    fn match_satisfies_decision_filters(
        &self,
        item_id: i64,
        segment_id: Option<i64>,
        filters: &[DecisionFilter],
    ) -> Result<Option<Vec<StoredDecision>>> {
        let mut matched = Vec::with_capacity(filters.len());
        for filter in filters {
            let Some(decision) = self.latest_decision_for_filter(item_id, segment_id, filter)?
            else {
                return Ok(None);
            };
            if !filter.matches(&decision) {
                return Ok(None);
            }
            matched.push(decision);
        }
        Ok(Some(matched))
    }

    fn latest_decision_for_filter(
        &self,
        item_id: i64,
        segment_id: Option<i64>,
        filter: &DecisionFilter,
    ) -> Result<Option<StoredDecision>> {
        // Prefer segment-specific decision when segment_id is Some, falling back to item-level.
        self.conn
            .query_row(
                "SELECT
                     id, item_id, segment_id, model_name, question_key, schema_version,
                     decision_type, answer, score, confidence, probabilities_json, created_at_ms
                 FROM decisions
                 WHERE item_id = ?1
                   AND question_key = ?2
                   AND (?3 IS NULL OR segment_id = ?3 OR segment_id IS NULL)
                   AND (?3 IS NOT NULL OR segment_id IS NULL)
                   AND (?4 IS NULL OR schema_version = ?4)
                   AND (?5 IS NULL OR model_name = ?5)
                 ORDER BY
                   CASE WHEN segment_id IS NOT NULL THEN 0 ELSE 1 END ASC,
                   created_at_ms DESC,
                   id DESC
                 LIMIT 1",
                params![
                    item_id,
                    filter.question_key,
                    segment_id,
                    filter.schema_version,
                    filter.model_id
                ],
                row_to_stored_decision,
            )
            .optional()
            .map_err(CatalogError::from)
    }

    fn search_by_decisions(
        &self,
        filters: &[DecisionFilter],
        source: Option<&str>,
        limit: usize,
        max_snippet_chars: usize,
    ) -> Result<Vec<Match>> {
        if filters.is_empty() {
            return Ok(Vec::new());
        }
        let anchor_key = &filters[0].question_key;
        let sql = r#"
            SELECT DISTINCT
                decisions.item_id,
                decisions.segment_id,
                segments.segment_index,
                segments.start_ms,
                segments.end_ms,
                items.locator,
                items.relative_path,
                sources.name,
                items.media_kind
            FROM decisions
            JOIN items ON items.id = decisions.item_id
            JOIN sources ON sources.id = items.source_id
            LEFT JOIN segments ON segments.id = decisions.segment_id
            WHERE decisions.question_key = ?1
              AND items.status = 'active'
              AND (?2 IS NULL OR sources.name = ?2)
            ORDER BY decisions.item_id ASC, COALESCE(decisions.segment_id, -1) ASC
        "#;

        let mut stmt = self.conn.prepare(sql)?;
        let candidate_rows: Vec<DecisionCandidateRow> = stmt
            .query_map(params![anchor_key, source], |row| {
                let media_str: String = row.get(8)?;
                let media_kind = ItemMediaKind::parse(&media_str).ok_or_else(|| {
                    rusqlite::Error::FromSqlConversionFailure(
                        8,
                        rusqlite::types::Type::Text,
                        Box::new(CatalogError::UnknownMediaKind(media_str)),
                    )
                })?;
                Ok(DecisionCandidateRow {
                    item_id: row.get(0)?,
                    segment_id: row.get(1)?,
                    segment_index: row.get::<_, Option<i64>>(2)?.map(|v| v as usize),
                    start_ms: row.get(3)?,
                    end_ms: row.get(4)?,
                    item_locator: row.get(5)?,
                    relative_path: row.get(6)?,
                    source_name: row.get(7)?,
                    media_kind,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);

        let mut matches = Vec::new();
        for row in candidate_rows {
            let DecisionCandidateRow {
                item_id,
                segment_id,
                segment_index,
                start_ms,
                end_ms,
                item_locator,
                relative_path,
                source_name,
                media_kind,
            } = row;
            let Some(matched_decisions) =
                self.match_satisfies_decision_filters(item_id, segment_id, filters)?
            else {
                continue;
            };

            let avg_conf = matched_decisions.iter().map(|d| d.confidence).sum::<f64>()
                / (matched_decisions.len() as f64);

            let summary = matched_decisions
                .iter()
                .map(|d| format!("{}={} ({:.2})", d.question_key, d.outcome, d.confidence))
                .collect::<Vec<_>>()
                .join(", ");
            let raw_snippet = format!("{summary} — {relative_path}");
            let snippet = truncate_chars(&raw_snippet, max_snippet_chars);

            let locator = match (start_ms, end_ms) {
                (Some(s), Some(e)) => format_segment_locator(&item_locator, s, e),
                _ => item_locator,
            };

            matches.push(Match {
                item_id,
                segment_id,
                segment_index,
                start_ms,
                end_ms,
                locator,
                relative_path,
                source_name,
                media_kind,
                interpretation_kind: "decision".to_string(),
                score: avg_conf,
                snippet,
            });
        }

        matches.sort_by(|a, b| {
            b.score
                .total_cmp(&a.score)
                .then_with(|| a.item_id.cmp(&b.item_id))
                .then_with(|| a.segment_id.cmp(&b.segment_id))
        });
        matches.truncate(limit);
        Ok(matches)
    }

    fn embedding_count(&self) -> Result<usize> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM embeddings", [], |row| row.get(0))?;
        Ok(count.max(0) as usize)
    }

    fn search_lexical_fts_tiered(
        &self,
        raw_text: &str,
        source: Option<&str>,
        limit: usize,
        max_snippet_chars: usize,
    ) -> Result<(Vec<Match>, Vec<Match>)> {
        let Some(and_expr) = build_fts_query(raw_text, false) else {
            return Ok((Vec::new(), Vec::new()));
        };
        let exact_matches = self.run_fts_query(&and_expr, source, limit, max_snippet_chars)?;
        let mut or_only = Vec::new();

        if exact_matches.len() < limit
            && let Some(or_expr) = build_fts_query(raw_text, true)
            && or_expr != and_expr
        {
            let mut seen: HashSet<(i64, Option<i64>)> = exact_matches
                .iter()
                .map(|m| (m.item_id, m.segment_id))
                .collect();
            let or_matches = self.run_fts_query(&or_expr, source, limit, max_snippet_chars)?;
            for m in or_matches {
                if seen.insert((m.item_id, m.segment_id)) {
                    or_only.push(m);
                    if exact_matches.len() + or_only.len() >= limit {
                        break;
                    }
                }
            }
        }

        Ok((exact_matches, or_only))
    }

    fn search_lexical_fts(
        &self,
        raw_text: &str,
        source: Option<&str>,
        limit: usize,
        max_snippet_chars: usize,
        allow_or_fallback: bool,
    ) -> Result<Vec<Match>> {
        if allow_or_fallback {
            let (mut exact, or_only) =
                self.search_lexical_fts_tiered(raw_text, source, limit, max_snippet_chars)?;
            exact.extend(or_only);
            return Ok(exact);
        }
        let Some(and_expr) = build_fts_query(raw_text, false) else {
            return Ok(Vec::new());
        };
        self.run_fts_query(&and_expr, source, limit, max_snippet_chars)
    }

    fn run_fts_query(
        &self,
        fts_expr: &str,
        source: Option<&str>,
        limit: usize,
        max_snippet_chars: usize,
    ) -> Result<Vec<Match>> {
        let sql = r#"
            SELECT
                items.id,
                interpretations.segment_id,
                segments.segment_index,
                segments.start_ms,
                segments.end_ms,
                items.locator,
                items.relative_path,
                sources.name,
                items.media_kind,
                interpretations.kind,
                bm25(interpretations_fts) AS rank,
                snippet(interpretations_fts, 0, '', '', '...', 24) AS raw_snippet
            FROM interpretations_fts
            JOIN interpretations ON interpretations.id = interpretations_fts.rowid
            JOIN items ON items.id = interpretations.item_id
            JOIN sources ON sources.id = items.source_id
            LEFT JOIN segments ON segments.id = interpretations.segment_id
            WHERE interpretations_fts MATCH ?1
              AND items.status = 'active'
              AND (?2 IS NULL OR sources.name = ?2)
            ORDER BY rank ASC, items.id ASC, COALESCE(interpretations.segment_id, -1) ASC
            LIMIT ?3
        "#;

        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params![fts_expr, source, limit as i64], |row| {
            let media_str: String = row.get(8)?;
            let media_kind = ItemMediaKind::parse(&media_str).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    8,
                    rusqlite::types::Type::Text,
                    Box::new(CatalogError::UnknownMediaKind(media_str)),
                )
            })?;
            let segment_id: Option<i64> = row.get(1)?;
            let segment_index = row.get::<_, Option<i64>>(2)?.map(|v| v as usize);
            let start_ms: Option<i64> = row.get(3)?;
            let end_ms: Option<i64> = row.get(4)?;
            let item_locator: String = row.get(5)?;
            let locator = match (start_ms, end_ms) {
                (Some(s), Some(e)) => format_segment_locator(&item_locator, s, e),
                _ => item_locator,
            };
            let raw_rank: f64 = row.get(10)?;
            let raw_snippet: String = row.get(11)?;
            let relative_path: String = row.get(6)?;
            let snippet = format_compact_snippet(&raw_snippet, &relative_path, max_snippet_chars);

            Ok(Match {
                item_id: row.get(0)?,
                segment_id,
                segment_index,
                start_ms,
                end_ms,
                locator,
                relative_path,
                source_name: row.get(7)?,
                media_kind,
                interpretation_kind: row.get(9)?,
                score: (-raw_rank).max(1e-6),
                snippet,
            })
        })?;

        let mut matches = Vec::new();
        for row in rows {
            matches.push(row?);
        }
        Ok(matches)
    }

    fn search_visual_knn(
        &self,
        normalized_query: &[f32],
        source: Option<&str>,
        limit: usize,
        max_snippet_chars: usize,
        min_visual_similarity: f32,
    ) -> Result<Vec<Match>> {
        let total = self.embedding_count()?;
        if total == 0 {
            return Ok(Vec::new());
        }
        let k = (limit * 10).max(64).min(total) as i64;
        let query_blob = embedding_to_le_bytes(normalized_query);

        let sql = r#"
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
                items.media_kind,
                (
                    SELECT content FROM interpretations
                    WHERE item_id = items.id
                    ORDER BY id ASC
                    LIMIT 1
                ) AS first_interp
            FROM knn
            JOIN embeddings ON embeddings.id = knn.rowid
            JOIN items ON items.id = embeddings.item_id
            JOIN sources ON sources.id = items.source_id
            LEFT JOIN segments ON segments.id = embeddings.segment_id
            WHERE items.status = 'active'
              AND (?3 IS NULL OR sources.name = ?3)
            ORDER BY knn.distance ASC, embeddings.item_id ASC, COALESCE(embeddings.segment_id, -1) ASC
        "#;

        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params![query_blob, k, source], |row| {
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
            let first_interp: Option<String> = row.get(10)?;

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

            let snippet = match first_interp.as_deref() {
                Some(text) if !text.trim().is_empty() && segment_id.is_none() => {
                    format_compact_snippet(text, &fallback_snippet, max_snippet_chars)
                }
                _ => truncate_chars(&fallback_snippet, max_snippet_chars),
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
                    snippet,
                },
            ))
        })?;

        let mut matches = Vec::new();
        let mut seen = HashSet::new();
        let floor = f64::from(min_visual_similarity);
        for row in rows {
            let (cosine_sim, m) = row?;
            if cosine_sim < floor {
                continue;
            }
            if seen.insert((m.item_id, m.segment_id)) {
                matches.push(m);
                if matches.len() >= limit {
                    break;
                }
            }
        }
        Ok(matches)
    }

    pub fn list_active_matches(
        &self,
        source: Option<&str>,
        limit: usize,
        max_snippet_chars: usize,
    ) -> Result<Vec<Match>> {
        let limit = limit.max(1);
        let max_snippet_chars = max_snippet_chars.max(16);
        let mut stmt = self.conn.prepare(
            "SELECT
                 items.id,
                 items.locator,
                 items.relative_path,
                 sources.name,
                 items.media_kind,
                 (
                     SELECT kind FROM interpretations
                     WHERE item_id = items.id
                     ORDER BY id ASC
                     LIMIT 1
                 ) AS first_kind,
                 (
                     SELECT content FROM interpretations
                     WHERE item_id = items.id
                     ORDER BY id ASC
                     LIMIT 1
                 ) AS first_content
             FROM items
             JOIN sources ON sources.id = items.source_id
             WHERE items.status = 'active'
               AND (?1 IS NULL OR sources.name = ?1)
             ORDER BY items.id ASC
             LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![source, limit as i64], |row| {
            let media_str: String = row.get(4)?;
            let media_kind = ItemMediaKind::parse(&media_str).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    4,
                    rusqlite::types::Type::Text,
                    Box::new(CatalogError::UnknownMediaKind(media_str)),
                )
            })?;
            let relative_path: String = row.get(2)?;
            let first_kind: Option<String> = row.get(5)?;
            let first_content: Option<String> = row.get(6)?;
            let snippet = match first_content.as_deref() {
                Some(text) if !text.trim().is_empty() => {
                    format_compact_snippet(text, &relative_path, max_snippet_chars)
                }
                _ => truncate_chars(&relative_path, max_snippet_chars),
            };
            Ok(Match {
                item_id: row.get(0)?,
                segment_id: None,
                segment_index: None,
                start_ms: None,
                end_ms: None,
                locator: row.get(1)?,
                relative_path,
                source_name: row.get(3)?,
                media_kind,
                interpretation_kind: first_kind.unwrap_or_else(|| "item".to_string()),
                score: 1.0,
                snippet,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    pub fn match_for_locator(&self, locator: &str, max_snippet_chars: usize) -> Result<Match> {
        let peeked = self.peek(&PeekRequest::new(locator).with_max_chars(max_snippet_chars))?;
        let snippet = peeked
            .excerpts
            .first()
            .map(|e| format_compact_snippet(&e.text, &peeked.relative_path, max_snippet_chars))
            .unwrap_or_else(|| truncate_chars(&peeked.relative_path, max_snippet_chars));
        let (segment_id, segment_index, start_ms, end_ms, resolved_locator) = match &peeked.segment
        {
            Some(seg) => (
                Some(seg.id),
                Some(seg.segment_index),
                Some(seg.start_ms),
                Some(seg.end_ms),
                seg.timestamp_locator.clone(),
            ),
            None => (None, None, None, None, peeked.locator.clone()),
        };
        Ok(Match {
            item_id: peeked.item_id,
            segment_id,
            segment_index,
            start_ms,
            end_ms,
            locator: resolved_locator,
            relative_path: peeked.relative_path,
            source_name: peeked.source_name,
            media_kind: peeked.media_kind,
            interpretation_kind: peeked
                .excerpts
                .first()
                .map(|e| e.kind.clone())
                .unwrap_or_else(|| "item".to_string()),
            score: 1.0,
            snippet,
        })
    }

    fn find_containing_registered_source_root(
        &self,
        canonical_path: &Path,
    ) -> Result<Option<PathBuf>> {
        for source in self.list_sources()? {
            if matches!(
                source.kind,
                crate::connector::SourceKind::LocalFolder
                    | crate::connector::SourceKind::IcloudDrive
            ) {
                // Anchor strictly to the stored canonical `root_locator` (never re-canonicalize it,
                // so a later symlink swap of the root or any ancestor cannot redirect authorization).
                let stored_root = Path::new(&source.root_locator);
                if stored_root.is_absolute() && canonical_path.starts_with(stored_root) {
                    return Ok(Some(stored_root.to_path_buf()));
                }
            }
        }
        Ok(None)
    }

    fn prepare_reference_image(
        &self,
        raw_path: &Path,
        restrict_to_sources: bool,
    ) -> Result<PreparedReferenceImage> {
        let raw_str = raw_path.to_string_lossy();
        let candidate = if let Some(item_id) = parse_item_id_locator(&raw_str) {
            if let Some(rec) = self.lookup_item_by_id(item_id)? {
                PathBuf::from(rec.locator)
            } else {
                return Err(CatalogError::ItemNotFound(format!("item:{item_id}")));
            }
        } else if raw_path.is_file() {
            raw_path.to_path_buf()
        } else if let Some(item_id) = self.find_unique_item_id_by_normalized_whitespace(&raw_str)?
            && let Some(rec) = self.lookup_item_by_id(item_id)?
            && Path::new(&rec.locator).is_file()
        {
            PathBuf::from(rec.locator)
        } else if !restrict_to_sources
            && let (Some(parent), Some(file_name)) = (raw_path.parent(), raw_path.file_name())
            && parent.is_dir()
        {
            let target_norm = normalize_unicode_spaces(&file_name.to_string_lossy());
            let mut match_path: Option<PathBuf> = None;
            if let Ok(entries) = std::fs::read_dir(parent) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if normalize_unicode_spaces(&name) == target_norm {
                        if match_path.is_some() {
                            match_path = None;
                            break;
                        }
                        match_path = Some(entry.path());
                    }
                }
            }
            match_path.unwrap_or_else(|| raw_path.to_path_buf())
        } else {
            raw_path.to_path_buf()
        };

        if restrict_to_sources {
            // Authorize via descriptor-rooted `openat` traversal (`O_DIRECTORY | O_NOFOLLOW` on
            // every intermediate component + `O_NOFOLLOW` on the leaf) from the registered Source
            // root, then copy the verified descriptor into a mode-0700 TempDir / mode-0600 file.
            let canonical = std::fs::canonicalize(&candidate).map_err(|_| {
                CatalogError::UnauthorizedReferenceImage(raw_str.as_ref().to_string())
            })?;
            let Some(canonical_root) = self.find_containing_registered_source_root(&canonical)?
            else {
                return Err(CatalogError::UnauthorizedReferenceImage(
                    raw_str.as_ref().to_string(),
                ));
            };
            let rel_path = canonical.strip_prefix(&canonical_root).map_err(|_| {
                CatalogError::UnauthorizedReferenceImage(raw_str.as_ref().to_string())
            })?;

            let mut open_file =
                open_file_confined_to_root(&canonical_root, rel_path).map_err(|_| {
                    CatalogError::UnauthorizedReferenceImage(raw_str.as_ref().to_string())
                })?;
            let fd_meta = open_file.metadata().map_err(|_| {
                CatalogError::UnauthorizedReferenceImage(raw_str.as_ref().to_string())
            })?;
            if !fd_meta.is_file() {
                return Err(CatalogError::UnauthorizedReferenceImage(
                    raw_str.as_ref().to_string(),
                ));
            }

            let mut dir_builder = tempfile::Builder::new();
            dir_builder.prefix("eidx-mcp-ref-img-");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                dir_builder.permissions(std::fs::Permissions::from_mode(0o700));
            }
            let temp_dir = dir_builder.tempdir()?;
            let ext = canonical
                .extension()
                .and_then(|e| e.to_str())
                .filter(|e| !e.is_empty() && e.bytes().all(|b| b.is_ascii_alphanumeric()))
                .unwrap_or("img");
            let temp_copy = temp_dir.path().join(format!("ref.{ext}"));
            let mut out_opts = std::fs::OpenOptions::new();
            out_opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                out_opts.mode(0o600);
            }
            let mut out = out_opts.open(&temp_copy)?;
            std::io::copy(&mut open_file, &mut out)?;

            return Ok(PreparedReferenceImage {
                canonical_locator: canonical.to_string_lossy().into_owned(),
                embed_path: temp_copy,
                _temp_guard: Some(temp_dir),
            });
        }

        Ok(PreparedReferenceImage {
            canonical_locator: candidate.to_string_lossy().into_owned(),
            embed_path: candidate,
            _temp_guard: None,
        })
    }
}

struct PreparedReferenceImage {
    canonical_locator: String,
    embed_path: PathBuf,
    _temp_guard: Option<tempfile::TempDir>,
}

impl PreparedReferenceImage {
    fn embed_path(&self) -> &Path {
        &self.embed_path
    }
}

/// Opens `rel_path` anchored strictly inside `stored_root` by walking EVERY component from
/// `/` through `stored_root` and `rel_path` via POSIX `openat(2)` with `O_NOFOLLOW` (and
/// `O_DIRECTORY` on every directory segment, `O_NONBLOCK` on the leaf), so neither a symlink
/// anywhere in the root's ancestors/descendants nor a FIFO leaf can escape or block.
fn open_file_confined_to_root(
    stored_root: &Path,
    rel_path: &Path,
) -> std::io::Result<std::fs::File> {
    use std::path::Component;

    let mut root_components: Vec<&std::ffi::OsStr> = Vec::new();
    let mut saw_root = false;
    for comp in stored_root.components() {
        match comp {
            Component::RootDir => saw_root = true,
            Component::Normal(name) => root_components.push(name),
            Component::CurDir => {}
            _ => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "registered source root contains invalid path component",
                ));
            }
        }
    }
    if !saw_root {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "registered source root must be absolute",
        ));
    }

    let mut rel_components: Vec<&std::ffi::OsStr> = Vec::new();
    for comp in rel_path.components() {
        match comp {
            Component::Normal(name) => rel_components.push(name),
            Component::CurDir => {}
            _ => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "path component escapes source root",
                ));
            }
        }
    }
    if rel_components.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "reference image path points to source root directory",
        ));
    }

    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        use std::os::unix::ffi::OsStrExt;

        unsafe extern "C" {
            fn open(path: *const std::ffi::c_char, oflag: i32, ...) -> i32;
            fn openat(dirfd: i32, path: *const std::ffi::c_char, oflag: i32, ...) -> i32;
        }

        const O_RDONLY: i32 = 0;
        #[cfg(target_os = "macos")]
        const O_NONBLOCK: i32 = 0x0004;
        #[cfg(target_os = "macos")]
        const O_NOFOLLOW: i32 = 0x0100;
        #[cfg(target_os = "macos")]
        const O_DIRECTORY: i32 = 0x0010_0000;
        #[cfg(target_os = "macos")]
        const O_CLOEXEC: i32 = 0x0100_0000;

        #[cfg(all(target_os = "linux", any(target_arch = "aarch64", target_arch = "arm")))]
        const O_DIRECTORY: i32 = 0o40000;
        #[cfg(all(target_os = "linux", any(target_arch = "aarch64", target_arch = "arm")))]
        const O_NOFOLLOW: i32 = 0o100000;
        #[cfg(all(
            target_os = "linux",
            not(any(target_arch = "aarch64", target_arch = "arm"))
        ))]
        const O_DIRECTORY: i32 = 0o200000;
        #[cfg(all(
            target_os = "linux",
            not(any(target_arch = "aarch64", target_arch = "arm"))
        ))]
        const O_NOFOLLOW: i32 = 0o400000;
        #[cfg(target_os = "linux")]
        const O_NONBLOCK: i32 = 0o4000;
        #[cfg(target_os = "linux")]
        const O_CLOEXEC: i32 = 0o2000000;

        // SAFETY: `"/"` is a static NUL-terminated path string; returned fd is wrapped in `OwnedFd`.
        let fs_root_raw = unsafe { open(c"/".as_ptr(), O_RDONLY | O_DIRECTORY | O_CLOEXEC) };
        if fs_root_raw < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut dir_fd = unsafe { OwnedFd::from_raw_fd(fs_root_raw) };

        let (leaf, rel_parents) = rel_components
            .split_last()
            .expect("non-empty checked above");
        for dir_comp in root_components
            .into_iter()
            .chain(rel_parents.iter().copied())
        {
            let comp_cstr = CString::new(dir_comp.as_bytes()).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL byte in path")
            })?;
            // SAFETY: `dir_fd` is a valid open directory fd and `comp_cstr` is NUL-terminated.
            let next_raw = unsafe {
                openat(
                    dir_fd.as_raw_fd(),
                    comp_cstr.as_ptr(),
                    O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC,
                )
            };
            if next_raw < 0 {
                return Err(std::io::Error::last_os_error());
            }
            dir_fd = unsafe { OwnedFd::from_raw_fd(next_raw) };
        }

        let leaf_cstr = CString::new(leaf.as_bytes()).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL byte in filename")
        })?;
        // SAFETY: `dir_fd` is a valid open directory fd and `leaf_cstr` is NUL-terminated.
        // `O_NONBLOCK` ensures opening a FIFO fails fast on the `is_file()` check instead of blocking.
        let leaf_raw = unsafe {
            openat(
                dir_fd.as_raw_fd(),
                leaf_cstr.as_ptr(),
                O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC,
            )
        };
        if leaf_raw < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `leaf_raw` is a freshly opened, exclusively owned file descriptor.
        Ok(unsafe { std::fs::File::from_raw_fd(leaf_raw) })
    }

    #[cfg(not(unix))]
    {
        let mut path = stored_root.to_path_buf();
        for comp in rel_components {
            path.push(comp);
        }
        std::fs::File::open(path)
    }
}

struct DecisionCandidateRow {
    item_id: i64,
    segment_id: Option<i64>,
    segment_index: Option<usize>,
    start_ms: Option<i64>,
    end_ms: Option<i64>,
    item_locator: String,
    relative_path: String,
    source_name: String,
    media_kind: ItemMediaKind,
}

struct FusedCandidate {
    score: f64,
    has_lexical: bool,
    has_visual: bool,
    item: Match,
}

fn fuse_rrf(
    exact_lexical_hits: Vec<Match>,
    or_fallback_hits: Vec<Match>,
    visual_hits: Vec<Match>,
    limit: usize,
) -> Vec<Match> {
    const RRF_K: f64 = 60.0;
    // Exact all-term lexical hits outrank partial OR-only + visual combinations so text-only
    // documents (PDFs, Markdown, notes) are not displaced by images matching one stray word.
    const EXACT_LEXICAL_WEIGHT: f64 = 2.0;
    const VISUAL_WEIGHT: f64 = 1.0;
    const OR_FALLBACK_WEIGHT: f64 = 0.5;

    let mut fused: HashMap<(i64, Option<i64>), FusedCandidate> = HashMap::new();

    for (rank_zero, m) in exact_lexical_hits.into_iter().enumerate() {
        let contribution = EXACT_LEXICAL_WEIGHT / (RRF_K + (rank_zero as f64) + 1.0);
        let key = (m.item_id, m.segment_id);
        fused
            .entry(key)
            .and_modify(|cand| {
                cand.score += contribution;
                cand.has_lexical = true;
                if cand.item.snippet.starts_with("[visual]") {
                    cand.item.snippet = m.snippet.clone();
                }
            })
            .or_insert(FusedCandidate {
                score: contribution,
                has_lexical: true,
                has_visual: false,
                item: m,
            });
    }

    for (rank_zero, m) in or_fallback_hits.into_iter().enumerate() {
        let contribution = OR_FALLBACK_WEIGHT / (RRF_K + (rank_zero as f64) + 1.0);
        let key = (m.item_id, m.segment_id);
        fused
            .entry(key)
            .and_modify(|cand| {
                cand.score += contribution;
                cand.has_lexical = true;
                if cand.item.snippet.starts_with("[visual]") {
                    cand.item.snippet = m.snippet.clone();
                }
            })
            .or_insert(FusedCandidate {
                score: contribution,
                has_lexical: true,
                has_visual: false,
                item: m,
            });
    }

    for (rank_zero, m) in visual_hits.into_iter().enumerate() {
        let contribution = VISUAL_WEIGHT / (RRF_K + (rank_zero as f64) + 1.0);
        let key = (m.item_id, m.segment_id);
        fused
            .entry(key)
            .and_modify(|cand| {
                cand.score += contribution;
                cand.has_visual = true;
            })
            .or_insert(FusedCandidate {
                score: contribution,
                has_lexical: false,
                has_visual: true,
                item: m,
            });
    }

    let mut ranked: Vec<Match> = fused
        .into_values()
        .map(|mut cand| {
            cand.item.score = cand.score;
            if cand.has_lexical && cand.has_visual {
                cand.item.interpretation_kind = "hybrid".to_string();
            }
            cand.item
        })
        .collect();

    ranked.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.item_id.cmp(&b.item_id))
            .then_with(|| a.segment_id.cmp(&b.segment_id))
    });
    ranked.truncate(limit);
    ranked
}

fn build_fts_query(raw: &str, use_or: bool) -> Option<String> {
    let tokens: Vec<String> = raw
        .split_whitespace()
        .filter_map(|token| {
            let cleaned = token.replace('"', "");
            let trimmed = cleaned.trim();
            if trimmed.is_empty() || !trimmed.chars().any(char::is_alphanumeric) {
                None
            } else {
                Some(format!("\"{trimmed}\""))
            }
        })
        .collect();
    if tokens.is_empty() {
        None
    } else if use_or && tokens.len() > 1 {
        Some(tokens.join(" OR "))
    } else {
        Some(tokens.join(" "))
    }
}
