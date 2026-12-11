//! Conservative top-ten distinct-item text slots, with three content-only transcript OR candidates.
use super::super::{Catalog, Match, Result, SearchQuery};
use crate::connector::ItemMediaKind;
use rusqlite::params;
use std::collections::{HashMap, HashSet};

/// An image takes part in reranking when its stored OCR text is at least this long. On the dev
/// split of the private hill climb, every photo target had at most 59 OCR characters and every
/// screenshot target at least 79, so 100 keeps photos out and nearly every screenshot in.
const IMAGE_RERANK_MIN_OCR_CHARS: i64 = 100;
/// Leading distinct Items from the fused ranking eligible for text reranking (chosen on the
/// private hill-climb dev split; non-rerankable photos stay pinned in place, and repeated
/// Segments of one Item share a single slot budget so long multi-segment videos cannot starve
/// later documents).
const RERANK_CANDIDATE_ITEMS: usize = 10;
/// Weight on the cross-encoder relevance probability vs the fused base-rank prior.
const RERANK_MODEL_WEIGHT: f64 = 0.80;
const RERANK_PRIOR_WEIGHT: f64 = 1.0 - RERANK_MODEL_WEIGHT;

impl Catalog {
    pub(super) fn rerank_matches(
        &self,
        base: &[Match],
        query: &SearchQuery,
    ) -> Result<Option<Vec<Match>>> {
        let Some(reranker) = self.reranker.as_deref() else {
            return Ok(None);
        };
        let Some(raw) = query.text.as_deref() else {
            return Ok(None);
        };
        let stripped = super::strip_request_phrasing(raw.trim());
        let text = if stripped.is_empty() {
            raw.trim()
        } else {
            stripped
        };
        let mut candidates = Vec::new();
        let mut documents = Vec::new();
        let mut slots = Vec::new();
        let mut document_indices = HashMap::new();
        let mut distinct_items = HashSet::new();
        for (slot, m) in base.iter().enumerate() {
            if !distinct_items.contains(&m.item_id)
                && distinct_items.len() >= RERANK_CANDIDATE_ITEMS
            {
                break;
            }
            distinct_items.insert(m.item_id);
            if m.media_kind == ItemMediaKind::Image && !self.image_has_rerankable_text(m.item_id)? {
                continue;
            }
            let passage = self.rerank_passage(m.item_id, text)?;
            if passage.trim().chars().count() < 20 {
                continue;
            }
            slots.push(slot);
            let index = *document_indices.entry(m.item_id).or_insert_with(|| {
                documents.push(passage);
                documents.len() - 1
            });
            candidates.push((m.clone(), slot + 1, index));
        }
        if slots.is_empty() {
            return Ok(None);
        }
        for (or_rank, m) in self
            .transcript_or_candidates(text, query)?
            .into_iter()
            .enumerate()
        {
            if document_indices.contains_key(&m.item_id)
                || m.media_kind == ItemMediaKind::Image
                || self
                    .apply_item_filters(vec![m.clone()], query, 1)?
                    .is_empty()
            {
                continue;
            }
            let passage = self.rerank_passage(m.item_id, text)?;
            if passage.trim().chars().count() < 20 {
                continue;
            }
            let rank = base
                .iter()
                .position(|b| b.item_id == m.item_id)
                .map_or(21 + or_rank, |i| i + 1);
            let candidate = base
                .iter()
                .find(|b| b.item_id == m.item_id)
                .cloned()
                .unwrap_or(m);
            document_indices.insert(candidate.item_id, documents.len());
            candidates.push((candidate, rank, documents.len()));
            documents.push(passage);
        }
        let Ok(probabilities) = reranker.rerank(text, &documents) else {
            return Ok(None);
        };
        if probabilities.len() != documents.len()
            || probabilities
                .iter()
                .any(|p| !p.is_finite() || !(0.0..=1.0).contains(p))
        {
            return Ok(None);
        }
        let mut ordered: Vec<_> = candidates
            .into_iter()
            .map(|(m, rank, index)| {
                (
                    m,
                    RERANK_MODEL_WEIGHT * probabilities[index]
                        + RERANK_PRIOR_WEIGHT / (1.0 + rank as f64 / 10.0),
                )
            })
            .collect();
        ordered.sort_by(|a, b| b.1.total_cmp(&a.1));
        // Each Segment has its own fused prior, while sharing its Item's model probability.
        let replacements: Vec<_> = ordered.into_iter().map(|(m, _)| m).collect();
        let assigned: HashSet<_> = replacements
            .iter()
            .take(slots.len())
            .map(|m| (m.item_id, m.segment_id))
            .collect();
        let mut result = Vec::new();
        let mut replacement = replacements.iter().take(slots.len());
        for (i, m) in base.iter().enumerate() {
            if slots.contains(&i) {
                result.push(replacement.next().expect("one candidate per slot").clone());
            } else if !assigned.contains(&(m.item_id, m.segment_id)) {
                result.push(m.clone());
            }
        }
        for m in replacements {
            if !result
                .iter()
                .any(|b| b.item_id == m.item_id && b.segment_id == m.segment_id)
            {
                result.push(m);
            }
        }
        Ok(Some(result))
    }

    /// Screenshots and scanned pages carry real text in their OCR; photos carry little or none.
    /// Only images with at least [`IMAGE_RERANK_MIN_OCR_CHARS`] characters of OCR take part.
    fn image_has_rerankable_text(&self, item_id: i64) -> Result<bool> {
        let chars: i64 = self.conn.query_row(
            "SELECT COALESCE(SUM(LENGTH(content)), 0) FROM interpretations WHERE item_id=?1 AND kind='ocr'",
            [item_id],
            |r| r.get(0),
        )?;
        Ok(chars >= IMAGE_RERANK_MIN_OCR_CHARS)
    }

    fn transcript_or_candidates(&self, text: &str, query: &SearchQuery) -> Result<Vec<Match>> {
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
        let mut stmt = self.conn.prepare("SELECT interpretations.item_id, items.locator FROM interpretations_fts JOIN interpretations ON interpretations.id=interpretations_fts.rowid JOIN items ON items.id=interpretations.item_id JOIN sources ON sources.id=items.source_id WHERE interpretations_fts MATCH ?1 AND interpretations.kind='transcript' AND items.status='active' AND (?2 IS NULL OR sources.name=?2) ORDER BY bm25(interpretations_fts), items.id")?;
        let rows = stmt.query_map(params![expression, query.source], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        })?;
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for row in rows {
            let (id, locator) = row?;
            if seen.insert(id) {
                let candidate = self.match_for_locator(&locator, query.max_snippet_chars)?;
                if candidate.media_kind == ItemMediaKind::Image
                    || self
                        .apply_item_filters(vec![candidate.clone()], query, 1)?
                        .is_empty()
                    || self.rerank_passage(id, text)?.trim().chars().count() < 20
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

    fn rerank_passage(&self, item_id: i64, query: &str) -> Result<String> {
        let mut stmt = self.conn.prepare("SELECT content FROM interpretations WHERE item_id=?1 AND kind IN ('text','pdf_text','ocr','transcript') ORDER BY id")?;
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
