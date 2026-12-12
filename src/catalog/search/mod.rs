//! Search: FTS5 lexical, sqlite-vec visual, tiered RRF fusion, and Decision filters.
//!
//! `Catalog::search` turns a [`SearchQuery`] into compact
//! [`Match`]es. Text queries run a tiered FTS5 lexical pass (strict AND,
//! then relaxed OR) and, when a visual Interpreter is configured, a Clipstral
//! text-to-image kNN pass over sqlite-vec; the two rankings are merged with
//! reciprocal-rank fusion (RRF). Image queries run visual kNN only. Decision-only
//! queries select Items/Segments by stored Decisions, and Decision filters can
//! further narrow any query; media filters (kind, sound, format, size) do the same over
//! stored media facts, or list Items by them alone. Results are bounded snippets, never
//! full content.

mod decisions;
mod lexical;
mod media;
mod reference_image;
mod rerank;
mod semantic;
pub(crate) mod time_place;
mod visual;

use super::snippet::{format_compact_snippet, truncate_chars};
use super::{Catalog, CatalogError, Match, PeekRequest, Result, SearchOutcome, SearchQuery};

use crate::connector::ItemMediaKind;
use crate::interpreter::{
    TEXT_EMBEDDING_DIM, TextEmbeddingInterpreter, VisualEmbeddingInterpreter,
    l2_normalize_embedding, normalize_text_embedding,
};
use rusqlite::types::Value;
use rusqlite::{params, params_from_iter};
use semantic::DenseMatch;
use std::collections::HashMap;

/// How many candidates each text signal (FTS5 lexical, visual kNN, transcript OR) contributes
/// to fusion, whatever `limit` is asked for. It is a constant on purpose: rank fusion scores an
/// Item by its position in each list, so a list whose depth followed `limit` let a deeper search
/// reorder the top (an Item just past a shorter list's end gained a score), and the top `k` of a
/// `limit = K` search differed from a `limit = k` search. It only grows when `limit` itself
/// exceeds it, so the result list can still fill. Chosen on the dev split of the private hill
/// climb (`evals/hillclimb/ledgers/2026-12-10-limit-stable-ranks.md`); 80 is the depth every
/// `limit = 20` search already used, so the baselines hold.
const CANDIDATE_DEPTH: usize = 80;
/// Candidate depth when media or Decision filters apply. Filters discard candidates after
/// fusion, so they need more headroom. Fixed for the same reason as [`CANDIDATE_DEPTH`]; 640 is
/// what a filtered `limit = 20` search always fetched.
const FILTERED_CANDIDATE_DEPTH: usize = 640;
/// Over-fetch for filtered reference-image and Decision-only searches (a quarter of
/// [`FILTERED_CANDIDATE_DEPTH`], their old ratio). Fixed, so `limit` cannot change which Items
/// survive the filters.
const FILTERED_FETCH_DEPTH: usize = 160;

/// Embeds a query for the semantic (dense) pass. Any failure (backend down, 5xx, malformed
/// JSON, wrong dimension, zero-norm vector, timeout) yields `None`, and search degrades to
/// lexical + visual instead of failing. Runs alongside the visual query embedding, so a visual
/// error is only reported once this call returns (at most the text backend's timeout).
fn embed_semantic_query(text: &dyn TextEmbeddingInterpreter, query: &str) -> Option<Vec<f32>> {
    if text.dimension() == TEXT_EMBEDDING_DIM {
        text.embed_query(query)
            .and_then(|raw| normalize_text_embedding(raw, TEXT_EMBEDDING_DIM))
            .ok()
    } else {
        None
    }
}

impl Catalog {
    /// Strict search: returns no Matches when nothing clears a confidence floor.
    pub fn search(&self, query: &SearchQuery) -> Result<Vec<Match>> {
        Ok(self
            .search_inner(query, self.visual_interpreter.as_deref())?
            .strict())
    }

    /// Like [`Catalog::search`], but when no signal is confident it still returns the closest
    /// candidates, marked `confident: false`, instead of nothing. Broad requests ("nature
    /// photos") often score like a query with no answer, so the CLI and MCP show the closest
    /// results with that flag rather than an empty list.
    pub fn search_closest(&self, query: &SearchQuery) -> Result<SearchOutcome> {
        self.search_inner(query, self.visual_interpreter.as_deref())
    }

    pub fn search_with_visual(
        &self,
        query: &SearchQuery,
        visual: &dyn VisualEmbeddingInterpreter,
    ) -> Result<Vec<Match>> {
        Ok(self.search_inner(query, Some(visual))?.strict())
    }

    fn search_inner(
        &self,
        query: &SearchQuery,
        visual: Option<&dyn VisualEmbeddingInterpreter>,
    ) -> Result<SearchOutcome> {
        let limit = query.limit.max(1);
        let max_snippet_chars = query.max_snippet_chars.max(16);
        let has_decision_filters = !query.decision_filters.is_empty();
        let has_media_filter = !query.media_filter.is_empty();
        let filtered = has_decision_filters || has_media_filter;
        let fetch_limit = if filtered {
            limit.max(FILTERED_FETCH_DEPTH)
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
            return confident(self.apply_item_filters(hits, query, limit));
        }

        let trimmed_text = query
            .text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        // 2. Decision-only search without a text or image query.
        let Some(raw_text) = trimmed_text else {
            if has_decision_filters {
                let hits = self.search_by_decisions(
                    &query.decision_filters,
                    query.source.as_deref(),
                    fetch_limit,
                    max_snippet_chars,
                )?;
                return confident(self.apply_item_filters(hits, query, limit));
            }
            if has_media_filter {
                return confident(self.search_by_media(
                    &query.media_filter,
                    query.source.as_deref(),
                    limit,
                    max_snippet_chars,
                ));
            }
            return confident(Ok(Vec::new()));
        };
        let stripped = strip_request_phrasing(raw_text);
        let raw_text = if stripped.is_empty() {
            raw_text
        } else {
            stripped
        };

        // 2b. Natural-language time & Catalog-grounded place extraction when the caller did not
        // already supply explicit `--after`/`--before`/`--place` filters.
        let now_secs = super::now_epoch_ms() / 1000;
        let has_explicit_time = query.media_filter.created_after_ns.is_some()
            || query.media_filter.created_before_ns.is_some();
        let has_explicit_place = query
            .media_filter
            .place
            .as_deref()
            .is_some_and(|p| !p.trim().is_empty());
        let nl = if !has_explicit_time || !has_explicit_place {
            time_place::extract_nl_time_place(raw_text, now_secs, |cand| {
                !has_explicit_place
                    && self
                        .has_matching_place(cand, query.source.as_deref())
                        .unwrap_or(false)
            })
        } else {
            time_place::NlConstraints::default()
        };
        let mut effective_query = query.clone();
        let mut nl_applied_time = false;
        let mut nl_applied_place = false;
        let mut soft_time_boost: Option<(Option<i64>, Option<i64>)> = None;
        if !has_explicit_time && !nl.time_range.is_empty() {
            nl_applied_time = true;
            if nl.pure_metadata_query {
                effective_query.media_filter.created_after_ns = nl.time_range.after_ns;
                effective_query.media_filter.created_before_ns = nl.time_range.before_ns;
            } else {
                // Topical queries ("tax return from 2024", "beach photo from March 2025"):
                // never hard-exclude documents whose content mentions the date; instead promote
                // candidates with a matching stored `captured_at_ns`.
                soft_time_boost = Some((nl.time_range.after_ns, nl.time_range.before_ns));
            }
        }
        if !has_explicit_place && let Some(ref place) = nl.place {
            effective_query.media_filter.place = Some(place.clone());
            nl_applied_place = true;
        }
        if (nl_applied_time || nl_applied_place) && nl.pure_metadata_query {
            if effective_query.media_filter.kinds.is_empty() && !nl.inferred_kinds.is_empty() {
                effective_query.media_filter.kinds = nl.inferred_kinds.clone();
            }
            if has_decision_filters {
                let hits = self.search_by_decisions(
                    &effective_query.decision_filters,
                    effective_query.source.as_deref(),
                    limit.max(FILTERED_FETCH_DEPTH),
                    max_snippet_chars,
                )?;
                return confident(self.apply_item_filters(hits, &effective_query, limit));
            }
            return confident(self.search_by_media(
                &effective_query.media_filter,
                effective_query.source.as_deref(),
                limit,
                max_snippet_chars,
            ));
        }

        // Only strip grounded place phrases from topical queries up front so FTS/dense retrieval
        // keeps year/month tokens for document text; fall back to `residual_query` if strict
        // lexical-only AND finds 0 matches due to a preposition like `"from"`.
        let effective_text = if nl_applied_place && !nl.residual_query.trim().is_empty() {
            nl.residual_query.as_str()
        } else {
            raw_text
        };

        let mut outcome = self.search_text_pipeline(
            effective_text,
            &effective_query,
            visual,
            limit,
            max_snippet_chars,
        )?;
        if outcome.matches.is_empty()
            && nl_applied_time
            && !nl.residual_query.trim().is_empty()
            && nl.residual_query != effective_text
        {
            outcome = self.search_text_pipeline(
                nl.residual_query.as_str(),
                &effective_query,
                visual,
                limit,
                max_snippet_chars,
            )?;
        }
        if let Some((after_ns, before_ns)) = soft_time_boost
            && outcome.matches.len() > 1
        {
            let ids: Vec<i64> = outcome.matches.iter().map(|m| m.item_id).collect();
            let in_window = self.item_ids_captured_in_range(&ids, after_ns, before_ns)?;
            if !in_window.is_empty() && in_window.len() < outcome.matches.len() {
                let (mut matching, rest): (Vec<Match>, Vec<Match>) = outcome
                    .matches
                    .into_iter()
                    .partition(|m| in_window.contains(&m.item_id));
                matching.extend(rest);
                outcome.matches = matching;
            }
        }
        Ok(outcome)
    }

    fn search_text_pipeline(
        &self,
        raw_text: &str,
        query: &SearchQuery,
        visual: Option<&dyn VisualEmbeddingInterpreter>,
        limit: usize,
        max_snippet_chars: usize,
    ) -> Result<SearchOutcome> {
        let filtered = !query.decision_filters.is_empty() || !query.media_filter.is_empty();
        // 3. Check whether we can run hybrid lexical + visual (+ semantic) search for the Source.
        let active_in_scope = if visual.is_some() {
            self.active_embedding_count_for_source(query.source.as_deref())?
        } else {
            0
        };
        let semantic_in_scope = match self.text_interpreter.as_deref() {
            Some(_) => self.active_text_chunk_count_for_source(query.source.as_deref())? > 0,
            None => false,
        };
        let candidate_limit = limit.max(if filtered {
            FILTERED_CANDIDATE_DEPTH
        } else {
            CANDIDATE_DEPTH
        });
        if active_in_scope == 0 && !semantic_in_scope {
            let hits = self.search_lexical_fts(
                raw_text,
                query.source.as_deref(),
                candidate_limit,
                max_snippet_chars,
                false,
            )?;
            return confident(self.finalize_text_matches(hits, query, limit));
        }

        let (exact_lexical_hits, or_fallback_hits) = self.search_lexical_fts_tiered(
            raw_text,
            query.source.as_deref(),
            candidate_limit,
            max_snippet_chars,
        )?;

        let text_interpreter = self
            .text_interpreter
            .as_deref()
            .filter(|_| semantic_in_scope);
        let visual = visual.filter(|_| active_in_scope > 0);

        // Only the independent interpreter calls run concurrently; SQLite stays on this thread.
        let (visual_embedding, query_embedding) = match (visual, text_interpreter) {
            (Some(visual), Some(text)) => std::thread::scope(|scope| {
                let semantic = scope.spawn(|| embed_semantic_query(text, raw_text));
                let visual_embedding = visual.embed_text(raw_text);
                let query_embedding = match semantic.join() {
                    Ok(embedding) => embedding,
                    // A visual error wins, as it did when the calls ran one after the other.
                    Err(_) if visual_embedding.is_err() => None,
                    Err(panic) => std::panic::resume_unwind(panic),
                };
                (Some(visual_embedding), query_embedding)
            }),
            (Some(visual), None) => (Some(visual.embed_text(raw_text)), None),
            (None, Some(text)) => (None, embed_semantic_query(text, raw_text)),
            (None, None) => (None, None),
        };
        let visual_hits = match (visual, visual_embedding) {
            (Some(visual), Some(embedding)) => {
                let normalized = l2_normalize_embedding(embedding?, visual.dimension())?;
                self.search_visual_knn(
                    &normalized,
                    query.source.as_deref(),
                    candidate_limit,
                    max_snippet_chars,
                    query.min_visual_similarity,
                )?
            }
            _ => Vec::new(),
        };

        if text_interpreter.is_none() {
            let fused = fuse_rrf(
                exact_lexical_hits,
                or_fallback_hits,
                visual_hits,
                candidate_limit,
            );
            return confident(self.finalize_text_matches(fused, query, limit));
        }

        // Semantic failures degrade to lexical + visual instead of failing the search.
        let (dense_matches, dense_available) = match query_embedding {
            Some(normalized_query_emb) => {
                let matches = self.search_semantic_knn(
                    &normalized_query_emb,
                    query.source.as_deref(),
                    SEMANTIC_DENSE_DEPTH,
                    max_snippet_chars,
                )?;
                (matches, true)
            }
            None => (Vec::new(), false),
        };
        let exact_n = exact_lexical_hits.len();
        let visual_consulted = active_in_scope > 0;
        let visual_top = visual_hits.first().map(|m| m.score).unwrap_or(0.0);
        let base = fuse_rrf(
            exact_lexical_hits,
            or_fallback_hits,
            visual_hits,
            candidate_limit,
        );
        let dense_confident = dense_matches
            .first()
            .is_some_and(|h| h.cosine >= SEMANTIC_CONFIDENT_COSINE);
        let no_confident_match = visual_consulted
            && dense_available
            && exact_n == 0
            && !dense_confident
            && visual_top < NO_MATCH_VISUAL_COSINE;
        let fused = fuse_dense(base, dense_matches, candidate_limit);
        let (matches, evidence) = self.finalize_text_matches_with_evidence(fused, query, limit)?;
        let confident =
            calibrate_confidence(!no_confident_match, exact_n, dense_confident, evidence);
        Ok(SearchOutcome { matches, confident })
    }

    /// Applies media and Decision filters, pushes exact byte-identical duplicate files behind
    /// distinct results, and truncates to `limit`.
    fn finalize_text_matches(
        &self,
        hits: Vec<Match>,
        query: &SearchQuery,
        limit: usize,
    ) -> Result<Vec<Match>> {
        Ok(self
            .finalize_text_matches_with_evidence(hits, query, limit)?
            .0)
    }

    fn finalize_text_matches_with_evidence(
        &self,
        hits: Vec<Match>,
        query: &SearchQuery,
        limit: usize,
    ) -> Result<(Vec<Match>, rerank::RerankEvidence)> {
        let filtered = self.apply_item_filters(hits, query, usize::MAX)?;
        let mut reordered = self.demote_exact_duplicate_files(filtered)?;
        let mut evidence = rerank::RerankEvidence::default();
        if query.rerank.unwrap_or(self.rerank_enabled) && self.reranker.is_some() {
            // All preparation/model errors degrade to the exact original order and scores.
            if let Ok((reranked, ev)) = self.rerank_matches(&reordered, query) {
                evidence = ev;
                if let Some(reranked) = reranked {
                    reordered = self.demote_exact_duplicate_files(reranked)?;
                }
            }
        }
        reordered.truncate(limit);
        Ok((reordered, evidence))
    }

    /// Pushes later Items that share a non-empty `content_hash` with an earlier Item behind
    /// distinct results while preserving relative order in both halves. Multiple Segments of the
    /// same Item stay in place. Nothing is dropped before `limit` truncation.
    fn demote_exact_duplicate_files(&self, matches: Vec<Match>) -> Result<Vec<Match>> {
        if matches.len() <= 1 {
            return Ok(matches);
        }
        let mut unique_ids: Vec<i64> = matches.iter().map(|m| m.item_id).collect();
        unique_ids.sort_unstable();
        unique_ids.dedup();
        let hashes = self.load_item_content_hashes(&unique_ids)?;
        Ok(reorder_exact_duplicate_files(matches, &hashes))
    }

    fn load_item_content_hashes(&self, item_ids: &[i64]) -> Result<HashMap<i64, String>> {
        const CHUNK_SIZE: usize = 500;
        let mut hashes = HashMap::with_capacity(item_ids.len());
        for chunk in item_ids.chunks(CHUNK_SIZE) {
            let placeholders = vec!["?"; chunk.len()].join(", ");
            let sql = format!("SELECT id, content_hash FROM items WHERE id IN ({placeholders})");
            let mut stmt = self.conn.prepare(&sql)?;
            let bound: Vec<Value> = chunk.iter().copied().map(Value::Integer).collect();
            let rows = stmt.query_map(params_from_iter(bound.iter()), |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (id, hash) = row?;
                if !hash.is_empty() {
                    hashes.insert(id, hash);
                }
            }
        }
        Ok(hashes)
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

fn reorder_exact_duplicate_files(matches: Vec<Match>, hashes: &HashMap<i64, String>) -> Vec<Match> {
    let mut distinct = Vec::with_capacity(matches.len());
    let mut duplicates = Vec::new();
    let mut seen_hashes: HashMap<&str, i64> = HashMap::new();

    for m in matches {
        let Some(hash) = hashes.get(&m.item_id).map(String::as_str) else {
            distinct.push(m);
            continue;
        };
        if hash.is_empty() {
            distinct.push(m);
            continue;
        }
        match seen_hashes.get(hash) {
            Some(&first_item_id) if first_item_id != m.item_id => duplicates.push(m),
            Some(_) => distinct.push(m),
            None => {
                seen_hashes.insert(hash, m.item_id);
                distinct.push(m);
            }
        }
    }

    distinct.extend(duplicates);
    distinct
}

fn confident(matches: Result<Vec<Match>>) -> Result<SearchOutcome> {
    Ok(SearchOutcome {
        matches: matches?,
        confident: true,
    })
}

impl SearchOutcome {
    /// The strict reading: no Matches unless the outcome is confident.
    fn strict(self) -> Vec<Match> {
        if self.confident {
            self.matches
        } else {
            Vec::new()
        }
    }
}

/// Words that open a request rather than describe what is wanted ("find me all", "list out
/// any", "show me the"). Each group is optional and matched in order.
const REQUEST_VERBS: &[&str] = &[
    "find", "show", "list", "get", "give", "search", "look", "fetch", "pull",
];
const REQUEST_GROUPS: &[&[&str]] = &[
    &["out", "up", "for"],
    &["me", "my"],
    &["all", "any", "every"],
    &["of"],
    &["the", "my"],
];
const REQUEST_KINDS: &[&str] = &["kinds", "kind", "sorts", "sort", "types", "type"];

/// Strips request phrasing from a natural-language search ("find me all beach photos i have"
/// becomes "beach photos"). Leaves any query that does not open with a request verb unchanged.
/// Chosen by the 2026-12-08 broad-query hill climb (`evals/hillclimb/ledgers/`).
pub(crate) fn strip_request_phrasing(text: &str) -> &str {
    let words: Vec<(usize, &str)> = text
        .split_whitespace()
        .map(|w| (w.as_ptr() as usize - text.as_ptr() as usize, w))
        .collect();
    let lower = |i: usize| words.get(i).map(|(_, w)| w.to_lowercase());
    let mut i = 0;
    if lower(i).as_deref() == Some("please") {
        i += 1;
    }
    if matches!(lower(i).as_deref(), Some("can" | "could" | "would"))
        && lower(i + 1).as_deref() == Some("you")
    {
        i += 2;
    }
    if !lower(i).is_some_and(|w| REQUEST_VERBS.contains(&w.as_str())) {
        return text;
    }
    i += 1;
    for group in REQUEST_GROUPS {
        if lower(i).is_some_and(|w| group.contains(&w.as_str())) {
            i += 1;
        }
    }
    if lower(i).is_some_and(|w| REQUEST_KINDS.contains(&w.as_str()))
        && lower(i + 1).as_deref() == Some("of")
    {
        i += 2;
    }
    let Some(&(start, _)) = words.get(i) else {
        return "";
    };
    let rest = &text[start..];
    let lowered = rest.to_lowercase();
    for tail in [" that i have", " which i have", " i have"] {
        if lowered.len() == rest.len() && lowered.ends_with(tail) && lowered.len() > tail.len() {
            return rest[..rest.len() - tail.len()].trim_end();
        }
    }
    rest
}

/// RRF constant for the second (dense) fusion stage; small so the top few ranks dominate.
const SEMANTIC_RRF_K: f64 = 10.0;
/// Dense weight when the best chunk cosine clears [`SEMANTIC_CONFIDENT_COSINE`]; below it the
/// dense ranking is ignored (it was noise for photo and visual-description queries).
const SEMANTIC_CONFIDENT_WEIGHT: f64 = 1.5;
/// Best-chunk cosine at which the dense ranking is trusted. Calibrated on
/// `qwen3-embedding:0.6b` (ADR 0012): document positives sit above it, unmatched queries below.
const SEMANTIC_CONFIDENT_COSINE: f64 = 0.55;
/// How many Items the dense pass contributes to fusion.
const SEMANTIC_DENSE_DEPTH: usize = 20;
/// No-match cutoff: with no exact lexical match, no confident dense match, and no visual match
/// at or above this Clipstral text-to-image cosine, the query has no real match. Raised from
/// 0.21 (Ledger `evals/hillclimb/ledgers/2026-12-09-visual-floor.md`): visual-only scores of
/// 0.21-0.24 were mostly confident false positives on queries with no answer.
const NO_MATCH_VISUAL_COSINE: f64 = 0.24;
/// Post-rerank rescue floors: when pre-rerank signals fell just below cutoff, a strong Stage-1
/// text or Stage-2 visual cross-encoder confirmation on the top result restores `confident = true`.
const RERANK_CONFIDENT_TEXT_RESCUE: f64 = 0.50;
const RERANK_CONFIDENT_VISUAL_RESCUE: f64 = 0.22;
/// Post-rerank visual-only veto: when confidence rested solely on Clipstral visual cosine
/// (`exact_n == 0` and `!dense_confident`) and Stage-2 visual reranking ran but rejected every
/// candidate below `RERANK_VISUAL_VETO_FLOOR` (with no Stage-1 text score >= `RERANK_TEXT_VETO_FLOOR`),
/// demote to `confident = false`.
const RERANK_VISUAL_VETO_FLOOR: f64 = 0.08;
const RERANK_TEXT_VETO_FLOOR: f64 = 0.10;

fn calibrate_confidence(
    base_confident: bool,
    exact_n: usize,
    dense_confident: bool,
    evidence: rerank::RerankEvidence,
) -> bool {
    if !base_confident {
        let rescued_by_text = evidence
            .top_text_prob
            .is_some_and(|p| p >= RERANK_CONFIDENT_TEXT_RESCUE);
        let rescued_by_visual = evidence
            .top_visual_prob
            .is_some_and(|p| p >= RERANK_CONFIDENT_VISUAL_RESCUE);
        return rescued_by_text || rescued_by_visual;
    }
    if exact_n == 0
        && !dense_confident
        && let Some(max_vl) = evidence.max_visual_prob
        && max_vl < RERANK_VISUAL_VETO_FLOOR
        && evidence
            .max_text_prob
            .is_none_or(|p| p < RERANK_TEXT_VETO_FLOOR)
    {
        return false;
    }
    true
}

/// Second-stage RRF: the lexical + visual ranking (weight 1) plus the dense Item ranking,
/// which only counts when its top cosine is confident (a gated fusion; ADR 0012). Each dense
/// match must also clear the cosine gate itself, and image Items (screenshots, photos) are only
/// re-ranked when the lexical + visual stage already returned them: dense-only image Items
/// (OCR or caption near-matches) are never inserted, because they displaced the correct
/// visual match. Document Items may still be inserted.
fn fuse_dense(base: Vec<Match>, dense: Vec<DenseMatch>, limit: usize) -> Vec<Match> {
    let confident = dense
        .first()
        .is_some_and(|h| h.cosine >= SEMANTIC_CONFIDENT_COSINE);
    if !confident {
        let mut base = base;
        base.truncate(limit);
        return base;
    }

    let mut scored: Vec<(f64, usize, Match)> = Vec::with_capacity(base.len() + dense.len());
    let mut first_of_item: HashMap<i64, usize> = HashMap::new();
    for (pos, m) in base.into_iter().enumerate() {
        first_of_item.entry(m.item_id).or_insert(scored.len());
        scored.push((1.0 / (SEMANTIC_RRF_K + pos as f64 + 1.0), pos, m));
    }
    let base_len = scored.len();
    for (rank, dm) in dense.into_iter().enumerate() {
        if dm.cosine < SEMANTIC_CONFIDENT_COSINE {
            continue;
        }
        let contribution = SEMANTIC_CONFIDENT_WEIGHT / (SEMANTIC_RRF_K + rank as f64 + 1.0);
        match first_of_item.get(&dm.item.item_id) {
            Some(&idx) => {
                scored[idx].0 += contribution;
                if scored[idx].2.interpretation_kind == "visual" {
                    scored[idx].2.interpretation_kind = "hybrid".to_string();
                }
            }
            None if dm.item.media_kind == ItemMediaKind::Image => {}
            None => scored.push((contribution, base_len + rank, dm.item)),
        }
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored.truncate(limit);
    scored
        .into_iter()
        .map(|(score, _, mut m)| {
            m.score = score;
            m
        })
        .collect()
}

#[cfg(test)]
mod fuse_dense_tests {
    use super::*;

    fn item(id: i64, media_kind: ItemMediaKind) -> Match {
        Match {
            item_id: id,
            segment_id: None,
            segment_index: None,
            start_ms: None,
            end_ms: None,
            locator: format!("loc-{id}"),
            snippet: String::new(),
            relative_path: format!("p-{id}"),
            source_name: "s".to_string(),
            media_kind,
            interpretation_kind: "visual".to_string(),
            score: 0.0,
        }
    }

    fn dense(id: i64, media_kind: ItemMediaKind, cosine: f64) -> DenseMatch {
        DenseMatch {
            item: item(id, media_kind),
            cosine,
            chunk_index: 0,
        }
    }

    fn ids(matches: &[Match]) -> Vec<i64> {
        matches.iter().map(|m| m.item_id).collect()
    }

    #[test]
    fn dense_only_image_items_are_not_inserted_but_documents_are() {
        let base = vec![item(1, ItemMediaKind::Image), item(2, ItemMediaKind::Image)];
        let dense_matches = vec![
            dense(10, ItemMediaKind::Image, 0.9),
            dense(11, ItemMediaKind::Pdf, 0.8),
        ];
        let fused = fuse_dense(base, dense_matches, 20);
        assert!(!ids(&fused).contains(&10));
        assert!(ids(&fused).contains(&11));
    }

    #[test]
    fn dense_still_reranks_image_items_already_in_the_base_list() {
        let base = vec![item(1, ItemMediaKind::Image), item(2, ItemMediaKind::Image)];
        let dense_matches = vec![dense(2, ItemMediaKind::Image, 0.9)];
        let fused = fuse_dense(base, dense_matches, 20);
        assert_eq!(ids(&fused), vec![2, 1]);
    }

    #[test]
    fn dense_matches_below_the_cosine_gate_do_not_contribute() {
        let base = vec![item(1, ItemMediaKind::Image), item(2, ItemMediaKind::Image)];
        let dense_matches = vec![
            dense(9, ItemMediaKind::Pdf, 0.9),
            dense(2, ItemMediaKind::Image, 0.4),
        ];
        let fused = fuse_dense(base, dense_matches, 20);
        assert_eq!(ids(&fused)[0], 9);
        assert_eq!(&ids(&fused)[1..], &[1, 2]);
    }
}

#[cfg(test)]
mod request_phrasing_tests {
    use super::strip_request_phrasing as strip;

    #[test]
    fn strips_request_openers_and_trailing_ownership() {
        assert_eq!(strip("find all beach photos"), "beach photos");
        assert_eq!(
            strip("Find me all photos with a red bike"),
            "photos with a red bike"
        );
        assert_eq!(
            strip("list out all receipts from march"),
            "receipts from march"
        );
        assert_eq!(
            strip("find me any kinds of files about rent"),
            "files about rent"
        );
        assert_eq!(
            strip("find all of the sunset photos i have"),
            "sunset photos"
        );
        assert_eq!(
            strip("please show me the lease agreement"),
            "lease agreement"
        );
        assert_eq!(
            strip("can you search for slack screenshots"),
            "slack screenshots"
        );
    }

    #[test]
    fn leaves_descriptions_and_bare_requests_alone() {
        assert_eq!(
            strip("photo of my cat on the couch"),
            "photo of my cat on the couch"
        );
        assert_eq!(strip("finding nemo poster"), "finding nemo poster");
        assert_eq!(strip("invoice i have"), "invoice i have");
        assert_eq!(strip("find all"), "");
        assert_eq!(strip("show"), "");
    }
}

#[cfg(test)]
mod exact_duplicate_pushdown_tests {
    use super::*;

    fn seg_match(item_id: i64, segment_id: Option<i64>) -> Match {
        Match {
            item_id,
            segment_id,
            segment_index: segment_id.map(|s| s as usize),
            start_ms: None,
            end_ms: None,
            locator: format!("loc-{item_id}-{segment_id:?}"),
            snippet: String::new(),
            relative_path: format!("p-{item_id}"),
            source_name: "s".to_string(),
            media_kind: ItemMediaKind::Image,
            interpretation_kind: "visual".to_string(),
            score: 1.0,
        }
    }

    #[test]
    fn pushes_duplicate_hashes_behind_distinct_items_in_relative_order() {
        let hashes = HashMap::from([
            (1, "aaa".to_string()),
            (2, "aaa".to_string()),
            (3, "bbb".to_string()),
            (4, "aaa".to_string()),
            (5, "bbb".to_string()),
            (6, "ccc".to_string()),
        ]);
        let input = vec![
            seg_match(1, None),
            seg_match(2, None),
            seg_match(3, None),
            seg_match(4, None),
            seg_match(5, None),
            seg_match(6, None),
        ];
        let out = reorder_exact_duplicate_files(input, &hashes);
        let ids: Vec<i64> = out.iter().map(|m| m.item_id).collect();
        assert_eq!(ids, vec![1, 3, 6, 2, 4, 5]);
    }

    #[test]
    fn keeps_multiple_segments_of_the_same_item_in_place() {
        let hashes = HashMap::from([
            (10, "vidhash".to_string()),
            (20, "vidhash".to_string()),
            (30, "other".to_string()),
        ]);
        let input = vec![
            seg_match(10, Some(1)),
            seg_match(10, Some(2)),
            seg_match(20, Some(1)),
            seg_match(30, None),
        ];
        let out = reorder_exact_duplicate_files(input, &hashes);
        let pairs: Vec<(i64, Option<i64>)> =
            out.iter().map(|m| (m.item_id, m.segment_id)).collect();
        assert_eq!(
            pairs,
            vec![(10, Some(1)), (10, Some(2)), (30, None), (20, Some(1))]
        );
    }

    #[test]
    fn empty_or_missing_hashes_are_never_treated_as_duplicates() {
        let hashes = HashMap::from([(1, String::new()), (2, String::new())]);
        let input = vec![seg_match(1, None), seg_match(2, None), seg_match(3, None)];
        let out = reorder_exact_duplicate_files(input, &hashes);
        let ids: Vec<i64> = out.iter().map(|m| m.item_id).collect();
        assert_eq!(ids, vec![1, 2, 3]);
    }
}

#[cfg(test)]
mod confidence_calibration_tests {
    use super::rerank::RerankEvidence;
    use super::*;

    #[test]
    fn rescues_unconfident_results_confirmed_by_text_or_visual_reranker() {
        let by_text = RerankEvidence {
            top_text_prob: Some(0.65),
            top_visual_prob: None,
            max_text_prob: Some(0.65),
            max_visual_prob: None,
        };
        assert!(calibrate_confidence(false, 0, false, by_text));

        let by_visual = RerankEvidence {
            top_text_prob: None,
            top_visual_prob: Some(0.24),
            max_text_prob: None,
            max_visual_prob: Some(0.24),
        };
        assert!(calibrate_confidence(false, 0, false, by_visual));

        let weak = RerankEvidence {
            top_text_prob: Some(0.10),
            top_visual_prob: Some(0.15),
            max_text_prob: Some(0.10),
            max_visual_prob: Some(0.15),
        };
        assert!(!calibrate_confidence(false, 0, false, weak));
    }

    #[test]
    fn vetoes_visual_only_false_positives_rejected_by_both_rerankers() {
        let rejected = RerankEvidence {
            top_text_prob: Some(0.01),
            top_visual_prob: Some(0.04),
            max_text_prob: Some(0.02),
            max_visual_prob: Some(0.05),
        };
        assert!(!calibrate_confidence(true, 0, false, rejected));
        // Never veto when lexical exact or dense retrieval was confident.
        assert!(calibrate_confidence(true, 1, false, rejected));
        assert!(calibrate_confidence(true, 0, true, rejected));
        // Never veto when Stage-2 visual reranking did not run.
        let no_visual = RerankEvidence {
            top_text_prob: Some(0.01),
            top_visual_prob: None,
            max_text_prob: Some(0.02),
            max_visual_prob: None,
        };
        assert!(calibrate_confidence(true, 0, false, no_visual));
        // Never veto when Stage-2 visual score clears the floor.
        let borderline = RerankEvidence {
            top_text_prob: None,
            top_visual_prob: Some(0.14),
            max_text_prob: None,
            max_visual_prob: Some(0.14),
        };
        assert!(calibrate_confidence(true, 0, false, borderline));
    }
}
