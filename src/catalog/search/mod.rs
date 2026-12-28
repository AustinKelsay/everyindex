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

mod app;
mod decisions;
mod federation;
mod lexical;
mod media;
mod plan;
mod reference_image;
mod rerank;
mod retrieve;
mod scope;
mod semantic;
pub(crate) mod time_place;
mod visual;

use super::snippet::{format_compact_snippet, truncate_chars};
use super::{Catalog, CatalogError, Match, PeekRequest, Result, SearchOutcome, SearchQuery};

use crate::connector::{ItemMediaKind, ItemStatus};
use crate::interpreter::{
    TEXT_EMBEDDING_DIM, TextEmbeddingInterpreter, VisualEmbeddingInterpreter,
    l2_normalize_embedding, normalize_text_embedding,
};
pub(crate) use media::TimedMatch;
pub(crate) use plan::QueryPlan;
use rusqlite::params_from_iter;
use scope::SearchScope;
use serde::{Deserialize, Serialize};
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

#[derive(Clone, Copy)]
pub(crate) enum Embeddings<'a> {
    Local(Option<&'a dyn VisualEmbeddingInterpreter>),
    Provided(&'a QueryVectors),
}

#[derive(Default)]
pub(crate) struct QueryVectors {
    pub semantic_embedding: Option<Vec<f32>>,
    pub semantic_model: Option<String>,
    pub visual_embedding: Option<Vec<f32>>,
    // Catalog-local visual model identity (length-prefixed `name` + `version`). Never serialized.
    pub visual_model: Option<String>,
    pub visual_only: bool,
    // Catalog-local identity. Never serialized.
    pub exclude: Option<i64>,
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

type CandidateKey = (i64, Option<i64>);

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct RetrievalEvidence {
    exact: bool,
    visual_cosine: Option<f64>,
    dense: bool,
}

type ItemKey = (Option<String>, i64);
pub(crate) type Preview<'a> = dyn Fn(&Match, u32) -> Option<Vec<u8>> + Sync + 'a;

/// Only the display locator carries a Segment suffix. The canonical locator
/// and model scores stay private to this Catalog. v0.3.0 sends just the Match.
#[derive(Serialize, Deserialize)]
pub(crate) struct Candidate {
    #[serde(flatten)]
    pub hit: Match,
    #[serde(skip)]
    item_locator: String,
    #[serde(flatten)]
    retrieval: RetrievalEvidence,
    #[serde(skip)]
    rerank: rerank::Scores,
    #[serde(default)]
    in_window: bool,
    #[serde(default)]
    duplicate: bool,
    #[serde(default)]
    provisional: bool,
    transcript_rank: Option<usize>,
    rerank_text: Option<String>,
    ocr_chars: Option<usize>,
    #[serde(default)]
    visual_previewable: bool,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Pool {
    #[serde(rename = "matches")]
    pub candidates: Vec<Candidate>,
    #[serde(skip)]
    base_len: usize,
    #[serde(default)]
    both_embeddings: bool,
    pub confident: bool,
}

impl Candidate {
    fn item_key(&self) -> ItemKey {
        (self.hit.peer.clone(), self.hit.item_id)
    }

    fn key(&self) -> (ItemKey, Option<i64>) {
        (self.item_key(), self.hit.segment_id)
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
        let plan = self.plan_search(query);
        self.check_people_scope(&plan.query)?;
        let source = Embeddings::Local(visual);
        self.search_plan(&plan, source)
    }

    pub(crate) fn search_plan(
        &self,
        plan: &QueryPlan,
        source: Embeddings<'_>,
    ) -> Result<SearchOutcome> {
        let query = &plan.query;
        let limit = query.limit.max(1);
        let max_snippet_chars = query.max_snippet_chars.max(16);
        let filtered = !query.decision_filters.is_empty() || !query.media_filter.is_empty();
        let fetch_limit = if filtered {
            limit.max(FILTERED_FETCH_DEPTH)
        } else {
            limit
        };

        if query.image_path.is_some() || matches!(source, Embeddings::Provided(v) if v.visual_only)
        {
            let local;
            let vectors = match source {
                Embeddings::Local(visual) => {
                    local = self.embed_reference(query, visual)?;
                    &local
                }
                Embeddings::Provided(v) => v,
            };
            let Some(embedding) = vectors.visual_embedding.as_deref() else {
                return confident(Ok(Vec::new()));
            };
            if matches!(source, Embeddings::Provided(_)) && !self.compatible_visual(embedding)? {
                return confident(Ok(Vec::new()));
            }
            let visual_model = match source {
                Embeddings::Local(visual) => visual.map(|v| (v.name(), v.version())),
                Embeddings::Provided(v) => v.visual_scope(),
            };
            let knn_limit = fetch_limit.saturating_add(usize::from(vectors.exclude.is_some()));
            let mut hits = self.search_visual_knn(
                embedding,
                query.scope(),
                visual_model,
                knn_limit,
                max_snippet_chars,
                query.min_visual_similarity,
            )?;
            if let Some(excluded_id) = vectors.exclude {
                hits.retain(|m| m.item_id != excluded_id);
            }
            hits.truncate(fetch_limit);
            return confident(self.apply_item_filters(hits, query, limit));
        }
        if plan.metadata_only {
            if !query.decision_filters.is_empty() {
                let hits = self.search_by_decisions(
                    &query.decision_filters,
                    query.scope(),
                    fetch_limit,
                    max_snippet_chars,
                )?;
                return confident(self.apply_item_filters(hits, query, limit));
            }
            if plan.chronological() {
                let rows = self.search_by_media(query)?;
                return confident(Ok(rows.into_iter().map(|row| row.hit).collect()));
            }
            return confident(Ok(Vec::new()));
        }
        let enabled = self.reranker.is_some() && query.rerank.unwrap_or(self.rerank_enabled);
        let pool = self.retrieve_text(plan, source, enabled)?;
        Ok(self.rank(pool, plan, &|_, _| None))
    }

    fn embed_reference(
        &self,
        query: &SearchQuery,
        visual: Option<&dyn VisualEmbeddingInterpreter>,
    ) -> Result<QueryVectors> {
        let prepared = self.prepare_reference_image(
            query.image_path.as_ref().expect("reference image"),
            query.restrict_reference_image_to_sources,
        )?;
        let visual = visual.ok_or(CatalogError::VisualInterpreterRequired)?;
        let exclude = if query.exclude_self {
            self.resolve_item_id(&prepared.canonical_locator)?
        } else {
            None
        };
        let raw = visual.embed_query_image(prepared.embed_path())?;
        Ok(QueryVectors {
            visual_embedding: Some(l2_normalize_embedding(raw, visual.dimension())?),
            visual_model: Some(format!(
                "{}:{}{}",
                visual.name().len(),
                visual.name(),
                visual.version()
            )),
            visual_only: true,
            exclude,
            ..Default::default()
        })
    }

    pub(crate) fn federated_vectors(&self, plan: &QueryPlan) -> Result<QueryVectors> {
        if plan.query.image_path.is_some() {
            self.embed_reference(&plan.query, self.visual_interpreter.as_deref())
        } else if plan.metadata_only {
            Ok(QueryVectors::default())
        } else {
            QueryVectors::embed(
                &plan.retrieval_text,
                self.visual_interpreter.as_deref(),
                self.text_interpreter.as_deref(),
            )
        }
    }

    fn retrieve_text(
        &self,
        plan: &QueryPlan,
        source: Embeddings<'_>,
        context: bool,
    ) -> Result<Pool> {
        let mut pool = self.retrieve(plan, &plan.retrieval_text, source, context)?;
        if pool.candidates.is_empty()
            && let Some(fallback) = &plan.fallback_text
        {
            pool = self.retrieve(plan, fallback, source, context)?;
        }
        Ok(pool)
    }

    pub(crate) fn rank(
        &self,
        mut pool: Pool,
        plan: &QueryPlan,
        preview: &Preview<'_>,
    ) -> SearchOutcome {
        if let Some(reranker) = self.reranker.as_deref()
            && plan.query.rerank.unwrap_or(self.rerank_enabled)
        {
            self.rerank_pool(&mut pool, &plan.rerank_text, reranker, preview);
        }
        let mut candidates = pool.candidates;
        // Stable within each group: a topical date is a preference, never
        // a hard exclusion or a reason to put a copy before a distinct Item.
        candidates.sort_by_key(|c| (c.duplicate, !c.in_window));
        let confident = Self::confidence(&candidates, plan, pool.both_embeddings);
        let matches = candidates
            .into_iter()
            .take(plan.query.limit.max(1))
            .map(|c| c.hit)
            .collect();
        SearchOutcome { matches, confident }
    }

    fn confidence(candidates: &[Candidate], plan: &QueryPlan, both_embeddings: bool) -> bool {
        let eligible = || candidates.iter().filter(|c| !c.duplicate);
        let exact_n = eligible().filter(|c| c.retrieval.exact).count();
        let dense = eligible().any(|c| c.retrieval.dense);
        let visual = eligible().any(|c| {
            c.retrieval
                .visual_cosine
                .is_some_and(|v| v >= NO_MATCH_VISUAL_COSINE)
        });
        // Unfiltered single-backend searches historically accept relaxed
        // neighbors, including explicit low visual floors. Hard filters must
        // never let such neighbors inherit confidence from a removed hit.
        let accept_relaxed = !both_embeddings
            && plan.query.media_filter.is_empty()
            && plan.query.decision_filters.is_empty()
            && !candidates.is_empty();
        let base = accept_relaxed || exact_n > 0 || dense || visual;
        let evidence = rerank::RerankEvidence {
            top_text_prob: candidates.first().and_then(|c| c.rerank.text()),
            top_visual_prob: candidates.first().and_then(|c| c.rerank.visual),
            max_text_prob: eligible().filter_map(|c| c.rerank.text()).reduce(f64::max),
            max_visual_prob: eligible().filter_map(|c| c.rerank.visual).reduce(f64::max),
        };
        calibrate_confidence(base, exact_n, dense, evidence)
    }

    pub fn list_active_matches(
        &self,
        source: Option<&str>,
        limit: usize,
        max_snippet_chars: usize,
    ) -> Result<Vec<Match>> {
        let limit = limit.max(1);
        let max_snippet_chars = max_snippet_chars.max(16);
        let mut bound = Vec::new();
        let scope = SearchScope::named(source).predicate(&mut bound);
        bound.push((limit as i64).into());
        let mut stmt = self.conn.prepare(&format!(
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
             WHERE {scope}
             ORDER BY items.id ASC
             LIMIT ?",
        ))?;
        let rows = stmt.query_map(params_from_iter(bound), |row| {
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
                peer: None,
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
        if peeked.status != ItemStatus::Active {
            return Err(CatalogError::ItemNotFound(locator.into()));
        }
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
            peer: None,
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
/// Post-rerank rescue floor: when pre-rerank signals fell just below cutoff, a strong unified
/// `2B-VL` cross-encoder confirmation (text or visual) on the top result restores `confident = true`.
const RERANK_CONFIDENT_RESCUE: f64 = 0.22;
/// Post-rerank visual-only veto: when confidence rested solely on Clipstral visual cosine
/// (`exact_n == 0` and `!dense_confident`) and Stage-2 visual reranking ran but rejected every
/// candidate below `RERANK_VETO_FLOOR` (with no Stage-1 text score >= `RERANK_VETO_FLOOR`),
/// demote to `confident = false`.
const RERANK_VETO_FLOOR: f64 = 0.08;

fn calibrate_confidence(
    base_confident: bool,
    exact_n: usize,
    dense_confident: bool,
    evidence: rerank::RerankEvidence,
) -> bool {
    if !base_confident {
        let rescued_by_text = evidence
            .top_text_prob
            .is_some_and(|p| p >= RERANK_CONFIDENT_RESCUE);
        let rescued_by_visual = evidence
            .top_visual_prob
            .is_some_and(|p| p >= RERANK_CONFIDENT_RESCUE);
        return rescued_by_text || rescued_by_visual;
    }
    if exact_n == 0
        && !dense_confident
        && let Some(max_vl) = evidence.max_visual_prob
        && max_vl < RERANK_VETO_FLOOR
        && evidence.max_text_prob.is_none_or(|p| p < RERANK_VETO_FLOOR)
    {
        return false;
    }
    true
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

/// Compute the representative once for scheduling and final ordering. All
/// Segments of that Item participate, while other copies spend no model slots.
fn duplicate_items(
    ids: impl Iterator<Item = i64>,
    hashes: &HashMap<i64, String>,
) -> std::collections::HashSet<i64> {
    let mut first = HashMap::new();
    ids.filter(|&id| {
        hashes
            .get(&id)
            .is_some_and(|hash| !hash.is_empty() && *first.entry(hash).or_insert(id) != id)
    })
    .collect()
}

#[cfg(test)]
mod exact_duplicate_pushdown_tests {
    use super::*;

    fn reordered(mut hits: Vec<Match>, hashes: &HashMap<i64, String>) -> Vec<Match> {
        let duplicates = duplicate_items(hits.iter().map(|m| m.item_id), hashes);
        hits.sort_by_key(|m| duplicates.contains(&m.item_id));
        hits
    }

    fn seg_match(item_id: i64, segment_id: Option<i64>) -> Match {
        Match {
            peer: None,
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
        let out = reordered(input, &hashes);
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
        let out = reordered(input, &hashes);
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
        let out = reordered(input, &hashes);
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
