//! Fixed-depth signal retrieval, gated two-step fusion and rerank admission.
use super::semantic::DenseMatch;
use super::*;
use std::collections::HashSet;

use super::rerank::{IMAGE_RERANK_MIN_OCR_CHARS, RERANK_CANDIDATE_ITEMS};

/// Document indices are per Item, but each participating Segment keeps its prior.
#[derive(Default)]
pub(super) struct TextBatch {
    pub documents: Vec<String>,
    pub indices: HashMap<ItemKey, usize>,
    pub slots: Vec<usize>,
    pub competitors: Vec<(usize, usize)>, // candidate index, one-based prior rank
}

impl QueryVectors {
    // Prefix the Interpreter name with its byte length. Both the name and the
    // version (e.g. an Ollama model tag plus chunking recipe) can contain ':'.
    fn semantic_scope(&self) -> Option<(&str, &str)> {
        if self.semantic_embedding.as_ref()?.len() != TEXT_EMBEDDING_DIM {
            return None;
        }
        let (length, model) = self.semantic_model.as_deref()?.split_once(':')?;
        model.split_at_checked(length.parse().ok()?)
    }

    pub(super) fn visual_scope(&self) -> Option<(&str, &str)> {
        let (length, model) = self.visual_model.as_deref()?.split_once(':')?;
        model.split_at_checked(length.parse().ok()?)
    }

    pub(super) fn embed(
        raw_text: &str,
        visual: Option<&dyn VisualEmbeddingInterpreter>,
        text_interpreter: Option<&dyn TextEmbeddingInterpreter>,
    ) -> Result<Self> {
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
        let visual_embedding = match (visual, visual_embedding) {
            (Some(v), Some(raw)) => Some(l2_normalize_embedding(raw?, v.dimension())?),
            _ => None,
        };
        Ok(Self {
            visual_model: visual_embedding
                .as_ref()
                .and(visual)
                .map(|m| format!("{}:{}{}", m.name().len(), m.name(), m.version())),
            visual_embedding,
            semantic_model: query_embedding
                .as_ref()
                .and(text_interpreter)
                .map(|m| format!("{}:{}{}", m.name().len(), m.name(), m.version())),
            semantic_embedding: query_embedding,
            ..Default::default()
        })
    }
}

impl Catalog {
    pub(super) fn retrieve(
        &self,
        plan: &QueryPlan,
        raw_text: &str,
        source: Embeddings<'_>,
        context: bool,
    ) -> Result<Pool> {
        let query = &plan.query;
        let scope = query.scope();
        let limit = query.limit.max(1);
        let max_snippet_chars = query.max_snippet_chars.max(16);
        let filtered = !query.decision_filters.is_empty() || !query.media_filter.is_empty();
        let (visual, visual_model, model) = match source {
            Embeddings::Local(v) => (
                v.is_some(),
                v.map(|m| (m.name(), m.version())),
                self.text_interpreter
                    .as_deref()
                    .map(|m| (m.name(), m.version())),
            ),
            Embeddings::Provided(v) => (
                match &v.visual_embedding {
                    Some(e) => self.compatible_visual(e)?,
                    None => false,
                },
                v.visual_scope(),
                v.semantic_scope(),
            ),
        };
        let active_in_scope = visual && self.active_embedding_count(scope, visual_model)? > 0;
        let semantic_in_scope = match model {
            Some(model) => self.active_text_chunk_count(scope, model)? > 0,
            None => false,
        };
        let candidate_limit = limit.max(if filtered {
            FILTERED_CANDIDATE_DEPTH
        } else {
            CANDIDATE_DEPTH
        });
        if !active_in_scope && !semantic_in_scope {
            let hits = self.search_lexical_fts(
                raw_text,
                scope,
                candidate_limit,
                max_snippet_chars,
                false,
            )?;
            let evidence = hits
                .iter()
                .map(|m| {
                    (
                        (m.item_id, m.segment_id),
                        RetrievalEvidence {
                            exact: true,
                            ..Default::default()
                        },
                    )
                })
                .collect();
            return self.prepare_pool(plan, hits, evidence, false, context);
        }

        let (exact_lexical_hits, or_fallback_hits) =
            self.search_lexical_fts_tiered(raw_text, scope, candidate_limit, max_snippet_chars)?;

        let local;
        let vectors = match source {
            Embeddings::Provided(v) => v,
            Embeddings::Local(visual) => {
                local = QueryVectors::embed(
                    raw_text,
                    visual.filter(|_| active_in_scope),
                    self.text_interpreter
                        .as_deref()
                        .filter(|_| semantic_in_scope),
                )?;
                &local
            }
        };
        let visual_hits = if let Some(embedding) = vectors
            .visual_embedding
            .as_deref()
            .filter(|_| active_in_scope)
        {
            self.search_visual_knn(
                embedding,
                scope,
                visual_model,
                candidate_limit,
                max_snippet_chars,
                query.min_visual_similarity,
            )?
        } else {
            Vec::new()
        };
        let query_embedding = vectors
            .semantic_embedding
            .as_deref()
            .filter(|_| semantic_in_scope);
        let dense_available = query_embedding.is_some();
        let dense = if let (Some(embedding), Some(model)) = (query_embedding, model) {
            self.search_semantic_knn(
                embedding,
                model,
                scope,
                SEMANTIC_DENSE_DEPTH,
                max_snippet_chars,
            )?
        } else {
            Vec::new()
        };
        let (hits, evidence) = fuse(
            exact_lexical_hits,
            or_fallback_hits,
            visual_hits,
            dense,
            candidate_limit,
        );
        self.prepare_pool(
            plan,
            hits,
            evidence,
            active_in_scope && dense_available,
            context,
        )
    }

    fn prepare_pool(
        &self,
        plan: &QueryPlan,
        hits: Vec<Match>,
        mut evidence: HashMap<CandidateKey, RetrievalEvidence>,
        both_embeddings: bool,
        context: bool,
    ) -> Result<Pool> {
        let mut hits = self.apply_item_filters(hits, &plan.query, usize::MAX)?;
        // Strict FTS can return multiple Interpretations for one scope.
        let mut seen = HashSet::new();
        hits.retain(|m| seen.insert((m.item_id, m.segment_id)));
        let base_len = hits.len();
        let mut passages = HashMap::new();
        let enabled = base_len > 0 && context;
        let mut transcript_slots = HashMap::new();
        if enabled {
            // Count the first three eligible transcripts *before* removing
            // overlap with the fused window. An overlap keeps its fused prior.
            for (rank, extra) in self
                .transcript_or_candidates(&plan.rerank_text, &plan.query, &hits, &mut passages)
                .unwrap_or_default()
                .into_iter()
                .enumerate()
            {
                if let Some(i) = hits.iter().position(|m| m.item_id == extra.item_id) {
                    transcript_slots.insert(i, rank);
                } else {
                    transcript_slots.insert(hits.len(), rank);
                    hits.push(extra);
                }
            }
        }
        let mut ids: Vec<_> = hits.iter().map(|m| m.item_id).collect();
        ids.sort_unstable();
        ids.dedup();
        let mut hashes = HashMap::new();
        let mut locators = HashMap::new();
        for chunk in ids.chunks(500) {
            let placeholders = vec!["?"; chunk.len()].join(", ");
            let sql =
                format!("SELECT id, content_hash, locator FROM items WHERE id IN ({placeholders})");
            let mut stmt = self.conn.prepare(&sql)?;
            let mut rows = stmt.query(params_from_iter(chunk))?;
            while let Some(row) = rows.next()? {
                let id: i64 = row.get(0)?;
                hashes.insert(id, row.get(1)?);
                locators.insert(id, row.get::<_, String>(2)?);
            }
        }
        let in_window = match plan.soft_time_boost {
            Some(range) => {
                self.item_ids_captured_in_range(&ids, range.after_ns, range.before_ns)?
            }
            None => HashSet::new(),
        };
        // Choose the same representative that a stable date promotion would
        // put first. A provisional transcript must never displace a base hit,
        // since a failed scorer discards the extra candidates.
        let base = &hits[..base_len];
        let preferred = base.iter().filter(|m| in_window.contains(&m.item_id));
        let remaining = base.iter().filter(|m| !in_window.contains(&m.item_id));
        let duplicates = duplicate_items(
            preferred
                .chain(remaining)
                .chain(&hits[base_len..])
                .map(|m| m.item_id),
            &hashes,
        );
        let candidates = hits
            .into_iter()
            .enumerate()
            .map(|(slot, hit)| {
                let id = hit.item_id;
                Candidate {
                    item_locator: locators.get(&id).cloned().unwrap_or_default(),
                    retrieval: evidence.remove(&(id, hit.segment_id)).unwrap_or_default(),
                    duplicate: duplicates.contains(&id),
                    in_window: in_window.contains(&id),
                    rerank: Default::default(),
                    provisional: slot >= base_len,
                    transcript_rank: transcript_slots.get(&slot).copied(),
                    rerank_text: passages.remove(&id),
                    visual_previewable: false,
                    ocr_chars: None,
                    hit,
                }
            })
            .collect::<Vec<_>>();
        Ok(Pool {
            candidates,
            base_len,
            both_embeddings,
            confident: false,
        })
    }

    pub(super) fn candidate_passage(&self, c: &Candidate, text: &str) -> Result<String> {
        if c.hit.media_kind == ItemMediaKind::Image {
            let chars = if c.hit.peer.is_some() {
                c.ocr_chars.unwrap_or_default()
            } else {
                self.ocr_chars(c.hit.item_id)?
            };
            if chars < IMAGE_RERANK_MIN_OCR_CHARS {
                return Ok(String::new());
            }
        }
        if let Some(passage) = &c.rerank_text {
            return Ok(passage.clone());
        }
        if c.hit.peer.is_some() {
            return Ok(c.hit.snippet.clone());
        }
        self.rerank_passage(c.hit.item_id, text)
    }

    pub(super) fn text_batch(&self, pool: &Pool, text: &str) -> Result<Option<TextBatch>> {
        let candidates = &pool.candidates;
        let base_len = pool.base_len;
        let mut batch = TextBatch::default();
        let mut distinct = HashSet::new();
        for (rank, (slot, c)) in candidates[..base_len]
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.duplicate)
            .enumerate()
        {
            let id = c.item_key();
            if distinct.len() >= RERANK_CANDIDATE_ITEMS && !distinct.contains(&id) {
                break;
            }
            if distinct.insert(id.clone()) {
                let passage = self.candidate_passage(c, text)?;
                if passage.trim().chars().count() >= 20 {
                    batch.indices.insert(id.clone(), batch.documents.len());
                    batch.documents.push(passage);
                }
            }
            if batch.indices.contains_key(&id) {
                batch.slots.push(slot);
                batch.competitors.push((slot, rank + 1));
            }
        }
        if batch.slots.is_empty() {
            return Ok(None);
        }
        let mut transcripts: Vec<_> = candidates
            .iter()
            .enumerate()
            .filter_map(|(slot, c)| Some((slot, c.transcript_rank?)))
            .collect();
        transcripts.sort_by_key(|&(_, rank)| rank);
        for (index, (slot, _)) in transcripts.into_iter().take(3).enumerate() {
            let c = &candidates[slot];
            let id = c.item_key();
            if c.duplicate || batch.indices.contains_key(&id) {
                continue;
            }
            let rank = if c.provisional {
                21 + index
            } else {
                candidates[..=slot].iter().filter(|c| !c.duplicate).count()
            };
            batch.indices.insert(id, batch.documents.len());
            batch.documents.push(self.candidate_passage(c, text)?);
            batch.competitors.push((slot, rank));
        }
        Ok(Some(batch))
    }

    pub(super) fn cached_passage<'a>(
        &self,
        passages: &'a mut HashMap<i64, String>,
        id: i64,
        text: &str,
    ) -> Result<&'a str> {
        use std::collections::hash_map::Entry;
        Ok(match passages.entry(id) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => entry.insert(self.rerank_passage(id, text)?),
        })
    }

    /// Screenshots and scanned pages carry real text in their OCR; photos carry little or none.
    /// Only images with at least [`IMAGE_RERANK_MIN_OCR_CHARS`] characters of OCR take part.
    pub(super) fn ocr_chars(&self, item_id: i64) -> Result<usize> {
        let chars: i64 = self.conn.query_row(
            "SELECT COALESCE(SUM(LENGTH(content)), 0) FROM interpretations WHERE item_id=?1 AND kind='ocr'",
            [item_id],
            |r| r.get(0),
        )?;
        Ok(chars as usize)
    }

    fn transcript_or_candidates(
        &self,
        text: &str,
        query: &SearchQuery,
        base: &[Match],
        passages: &mut HashMap<i64, String>,
    ) -> Result<Vec<Match>> {
        let tokens: Vec<_> = text
            .split_whitespace()
            .map(|w| w.replace('"', ""))
            .filter(|w| w.chars().any(char::is_alphanumeric))
            .map(|w| format!("\"{w}\""))
            .collect();
        if tokens.is_empty() {
            return Ok(Vec::new());
        }
        let expression = format!("content : ({})", tokens.join(" OR "));
        let mut bound = vec![expression.into()];
        let scope = query.scope().predicate(&mut bound);
        let mut stmt = self.conn.prepare(&format!(
            "SELECT interpretations.item_id, items.locator
             FROM interpretations_fts
             JOIN interpretations ON interpretations.id = interpretations_fts.rowid
             JOIN items ON items.id = interpretations.item_id
             JOIN sources ON sources.id = items.source_id
             WHERE interpretations_fts MATCH ? AND interpretations.kind = 'transcript'
               AND {scope}
             ORDER BY bm25(interpretations_fts), items.id"
        ))?;
        let rows = stmt.query_map(params_from_iter(bound), |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for row in rows {
            let (id, locator) = row?;
            if seen.insert(id) {
                // A surviving Item-level hit already passed both filters.
                // A Segment alone does not prove its Item's Decisions pass.
                let candidate = if let Some(m) = base
                    .iter()
                    .find(|m| m.item_id == id && m.segment_id.is_none())
                {
                    m.clone()
                } else {
                    let m = self.match_for_locator(&locator, query.max_snippet_chars)?;
                    let Some(m) = self.apply_item_filters(vec![m], query, 1)?.pop() else {
                        continue;
                    };
                    m
                };
                if candidate.media_kind == ItemMediaKind::Image
                    || self
                        .cached_passage(passages, id, text)?
                        .trim()
                        .chars()
                        .count()
                        < 20
                {
                    continue;
                }
                out.push(candidate);
                if out.len() == 3 {
                    break;
                }
            }
        }
        Ok(out)
    }

    pub(super) fn rerank_passage(&self, item_id: i64, query: &str) -> Result<String> {
        let mut stmt = self.conn.prepare("SELECT content FROM interpretations WHERE item_id=?1 AND kind IN ('text','document_text','markdown','pdf_text','ocr','transcript') ORDER BY id")?;
        let rows = stmt.query_map([item_id], |r| r.get::<_, String>(0))?;
        let query_words = words(query);
        let mut best = String::new();
        let mut best_score = -1.0;
        for row in rows {
            let content = row?;
            let tokens: Vec<_> = content.split_whitespace().collect();
            for start in (0..tokens.len()).step_by(160) {
                let passage = tokens[start..tokens.len().min(start + 240)].join(" ");
                let passage_words = words(&passage);
                let score: f64 = query_words
                    .intersection(&passage_words)
                    .filter(|t| t.chars().count() > 2)
                    .map(|t| (t.chars().count() as f64).sqrt())
                    .sum();
                if score > best_score {
                    best_score = score;
                    best = passage;
                }
            }
        }
        Ok(best)
    }
}

fn words(text: &str) -> HashSet<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Preserve both historical rank normalizations. Only scores that actually
/// contributed to an admitted candidate may certify the result.
fn fuse(
    exact: Vec<Match>,
    relaxed: Vec<Match>,
    visual: Vec<Match>,
    dense: Vec<DenseMatch>,
    limit: usize,
) -> (Vec<Match>, HashMap<CandidateKey, RetrievalEvidence>) {
    let mut signals = HashMap::<CandidateKey, RetrievalEvidence>::new();
    for m in &exact {
        signals.entry((m.item_id, m.segment_id)).or_default().exact = true;
    }
    for m in &visual {
        signals
            .entry((m.item_id, m.segment_id))
            .or_default()
            .visual_cosine = Some(m.score);
    }
    let base = fuse_rrf(exact, relaxed, visual, limit);
    let hits = fuse_dense(base, dense, limit, &mut signals);
    (hits, signals)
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

/// Second-stage RRF: the lexical + visual ranking (weight 1) plus the dense Item ranking,
/// which only counts when its top cosine is confident (a gated fusion; ADR 0012). Each dense
/// match must also clear the cosine gate itself, and image Items (screenshots, photos) are only
/// re-ranked when the lexical + visual stage already returned them: dense-only image Items
/// (OCR or caption near-matches) are never inserted, because they displaced the correct
/// visual match. Document Items may still be inserted.
fn fuse_dense(
    base: Vec<Match>,
    dense: Vec<DenseMatch>,
    limit: usize,
    signals: &mut HashMap<CandidateKey, RetrievalEvidence>,
) -> Vec<Match> {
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
                let m = &scored[idx].2;
                signals.entry((m.item_id, m.segment_id)).or_default().dense = true;
                scored[idx].0 += contribution;
                if scored[idx].2.interpretation_kind == "visual" {
                    scored[idx].2.interpretation_kind = "hybrid".to_string();
                }
            }
            None if dm.item.media_kind == ItemMediaKind::Image => {}
            None => {
                signals
                    .entry((dm.item.item_id, dm.item.segment_id))
                    .or_default()
                    .dense = true;
                scored.push((contribution, base_len + rank, dm.item));
            }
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
            peer: None,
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
        let mut signals = HashMap::new();
        let fused = fuse_dense(base, dense_matches, 20, &mut signals);
        assert!(!signals.contains_key(&(10, None)));
        assert!(signals[&(11, None)].dense);
        assert!(!ids(&fused).contains(&10));
        assert!(ids(&fused).contains(&11));
    }

    #[test]
    fn dense_still_reranks_image_items_already_in_the_base_list() {
        let base = vec![item(1, ItemMediaKind::Image), item(2, ItemMediaKind::Image)];
        let dense_matches = vec![dense(2, ItemMediaKind::Image, 0.9)];
        let fused = fuse_dense(base, dense_matches, 20, &mut HashMap::new());
        assert_eq!(ids(&fused), vec![2, 1]);
    }

    #[test]
    fn dense_matches_below_the_cosine_gate_do_not_contribute() {
        let base = vec![item(1, ItemMediaKind::Image), item(2, ItemMediaKind::Image)];
        let dense_matches = vec![
            dense(9, ItemMediaKind::Pdf, 0.9),
            dense(2, ItemMediaKind::Image, 0.4),
        ];
        let fused = fuse_dense(base, dense_matches, 20, &mut HashMap::new());
        assert_eq!(ids(&fused)[0], 9);
        assert_eq!(&ids(&fused)[1..], &[1, 2]);
    }
}
