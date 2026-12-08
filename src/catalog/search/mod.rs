//! Search: FTS5 lexical, sqlite-vec visual, tiered RRF fusion, and Decision filters.
//!
//! `Catalog::search` turns a [`SearchQuery`] into compact
//! [`Match`]es. Text queries run a tiered FTS5 lexical pass (strict AND,
//! then relaxed OR) and, when a visual Interpreter is configured, a Clipstral
//! text-to-image kNN pass over sqlite-vec; the two rankings are merged with
//! reciprocal-rank fusion (RRF). Image queries run visual kNN only. Decision-only
//! queries select Items/Segments by stored Decisions, and Decision filters can
//! further narrow any query. Results are bounded snippets, never full content.

mod decisions;
mod lexical;
mod reference_image;
mod visual;

use super::snippet::{format_compact_snippet, truncate_chars};
use super::{Catalog, CatalogError, Match, PeekRequest, Result, SearchQuery};

use crate::connector::ItemMediaKind;
use crate::interpreter::{VisualEmbeddingInterpreter, l2_normalize_embedding};
use rusqlite::params;
use std::collections::HashMap;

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

        // 3. Check whether we can run hybrid lexical + visual RRF search for the requested Source.
        let active_in_scope = if visual.is_some() {
            self.active_embedding_count_for_source(query.source.as_deref())?
        } else {
            0
        };
        if active_in_scope == 0 {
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
