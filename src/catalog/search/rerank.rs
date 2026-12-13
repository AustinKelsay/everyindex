//! Two-stage local reranking:
//! - Stage 1: top-ten distinct-item text slots, with three content-only transcript OR candidates.
//! - Stage 2: optional visual reranking (`Qwen3-VL-Reranker-2B-mlx-4bit`) over visual
//!   (`Image | Video`) slots in the top five, combining `max(text_prob, vl_prob)` so photos
//!   improve without disturbing OCR-rich screenshots, transcripts, or documents.
use super::super::{Catalog, Match, Result, SearchQuery};
use crate::connector::{ItemMediaKind, MaterializedItem, SourceKind, is_still_image_path};
use crate::interpreter::{RerankInterpreter, extract_keyframe_jpeg, render_bounded_image_jpeg};
use rusqlite::params;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// An image takes part in text reranking when its stored OCR text is at least this long. On the dev
/// split of the private hill climb, every photo target had at most 59 OCR characters and every
/// screenshot target at least 79, so 100 keeps photos out and nearly every screenshot in.
const IMAGE_RERANK_MIN_OCR_CHARS: i64 = 100;
/// Leading distinct Items from the fused ranking eligible for text reranking (chosen on the
/// private hill-climb dev split; non-rerankable photos stay pinned in place, and repeated
/// Segments of one Item share a single slot budget so long multi-segment videos cannot starve
/// later documents).
const RERANK_CANDIDATE_ITEMS: usize = 10;
/// Weight on the text cross-encoder relevance probability vs the fused base-rank prior.
const RERANK_MODEL_WEIGHT: f64 = 0.80;
const RERANK_PRIOR_WEIGHT: f64 = 1.0 - RERANK_MODEL_WEIGHT;

/// Leading ranked slots inspected for Stage 2 visual reranking (chosen on the private hill-climb
/// dev split: bounds latency to at most five images while covering ~90%+ top-5 photo recall).
const VISUAL_RERANK_CANDIDATE_SLOTS: usize = 5;
/// Maximum edge in pixels passed to the local visual reranker (384px beat 256px by +7.1% hit@1
/// on dev photos for +14ms/image).
const VISUAL_RERANK_MAX_DIM: u32 = 384;
/// Weight on `max(text_prob, vl_prob)` vs the Stage-1 rank prior for visual slots.
const VISUAL_RERANK_MODEL_WEIGHT: f64 = 0.70;
const VISUAL_RERANK_PRIOR_WEIGHT: f64 = 1.0 - VISUAL_RERANK_MODEL_WEIGHT;
/// When Stage 1 already crowned a non-visual document at slot 0 with high confidence and a clear
/// margin over slot 1, skip Stage 2 visual reranking on trailing slots (documents never move in
/// Stage 2 anyway). Likewise, when a text-reranked screenshot or transcribed video at slot 0
/// already clears `VISUAL_SKIP_VISUAL_TOP_PROB` with a `VISUAL_SKIP_VISUAL_MARGIN` lead, skip
/// Stage 2 on trailing slots.
const VISUAL_SKIP_DOC_TOP_PROB: f64 = 0.85;
const VISUAL_SKIP_DOC_MARGIN: f64 = 0.30;
const VISUAL_SKIP_VISUAL_TOP_PROB: f64 = 0.95;
const VISUAL_SKIP_VISUAL_MARGIN: f64 = 0.50;
/// Visual slots whose Stage-1 text score already clears this floor keep their text probability
/// without invoking Stage-2 `2B-VL`: Stage 2 combines `max(text_prob, vl_prob)`, and across the
/// dev suite `vl_prob` never exceeded a `text_prob >= 0.75` (0/177 slots), eliminating ~27% of
/// Stage-2 image decodes and GPU passes with zero rank changes.
const VISUAL_SKIP_TEXT_PROB_FLOOR: f64 = 0.75;

/// Post-rerank cross-encoder confidence evidence returned alongside reranked Matches so
/// `Catalog::search_inner` can rescue real matches that pre-rerank floors missed and veto
/// weak visual-only false positives rejected by both cross-encoders.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct RerankEvidence {
    pub top_text_prob: Option<f64>,
    pub top_visual_prob: Option<f64>,
    pub max_text_prob: Option<f64>,
    pub max_visual_prob: Option<f64>,
}

struct TextRerankStage {
    matches: Option<Vec<Match>>,
    item_probs: HashMap<i64, f64>,
    confident_doc_winner: bool,
}

impl Catalog {
    pub(super) fn rerank_matches(
        &self,
        base: &[Match],
        query: &SearchQuery,
    ) -> Result<(Option<Vec<Match>>, RerankEvidence)> {
        let Some(reranker) = self.reranker.as_deref() else {
            return Ok((None, RerankEvidence::default()));
        };
        let Some(raw) = query.text.as_deref() else {
            return Ok((None, RerankEvidence::default()));
        };
        let stripped = super::strip_request_phrasing(raw.trim());
        let text = if stripped.is_empty() {
            raw.trim()
        } else {
            stripped
        };
        let stage1 = self.text_rerank_stage(base, text, query, reranker)?;
        self.visual_rerank_stage(base, stage1, text, reranker)
    }

    fn text_rerank_stage(
        &self,
        base: &[Match],
        text: &str,
        query: &SearchQuery,
        reranker: &dyn RerankInterpreter,
    ) -> Result<TextRerankStage> {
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
            return Ok(TextRerankStage {
                matches: None,
                item_probs: HashMap::new(),
                confident_doc_winner: false,
            });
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
            return Ok(TextRerankStage {
                matches: None,
                item_probs: HashMap::new(),
                confident_doc_winner: false,
            });
        };
        if probabilities.len() != documents.len()
            || probabilities
                .iter()
                .any(|p| !p.is_finite() || !(0.0..=1.0).contains(p))
        {
            return Ok(TextRerankStage {
                matches: None,
                item_probs: HashMap::new(),
                confident_doc_winner: false,
            });
        }
        let item_probs: HashMap<i64, f64> = document_indices
            .into_iter()
            .map(|(item_id, idx)| (item_id, probabilities[idx]))
            .collect();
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
        let confident_doc_winner = result.first().is_some_and(|top| {
            let is_visual = matches!(top.media_kind, ItemMediaKind::Image | ItemMediaKind::Video);
            let (min_top, min_margin) = if is_visual {
                (VISUAL_SKIP_VISUAL_TOP_PROB, VISUAL_SKIP_VISUAL_MARGIN)
            } else {
                (VISUAL_SKIP_DOC_TOP_PROB, VISUAL_SKIP_DOC_MARGIN)
            };
            item_probs.get(&top.item_id).copied().is_some_and(|top_p| {
                let second_p = result
                    .iter()
                    .skip(1)
                    .find(|m| m.item_id != top.item_id)
                    .and_then(|m| item_probs.get(&m.item_id).copied())
                    .unwrap_or(0.0);
                top_p >= min_top && (top_p - second_p) >= min_margin
            })
        });
        Ok(TextRerankStage {
            matches: Some(result),
            item_probs,
            confident_doc_winner,
        })
    }

    fn visual_rerank_stage(
        &self,
        base: &[Match],
        stage1: TextRerankStage,
        text: &str,
        reranker: &dyn RerankInterpreter,
    ) -> Result<(Option<Vec<Match>>, RerankEvidence)> {
        let TextRerankStage {
            matches: stage1_matches,
            item_probs: text_probs,
            confident_doc_winner,
        } = stage1;
        let evidence_without_visual = |matches: Option<&[Match]>| -> RerankEvidence {
            let current = matches.unwrap_or(base);
            let top_id = current.first().map(|m| m.item_id);
            RerankEvidence {
                top_text_prob: top_id.and_then(|id| text_probs.get(&id).copied()),
                top_visual_prob: None,
                max_text_prob: text_probs.values().copied().reduce(f64::max),
                max_visual_prob: None,
            }
        };
        if !reranker.supports_visual_rerank() || confident_doc_winner {
            let ev = evidence_without_visual(stage1_matches.as_deref());
            return Ok((stage1_matches, ev));
        }
        let current = stage1_matches.as_deref().unwrap_or(base);
        let visual_candidates: Vec<(usize, &Match)> = current
            .iter()
            .take(VISUAL_RERANK_CANDIDATE_SLOTS)
            .enumerate()
            .filter(|(_, m)| matches!(m.media_kind, ItemMediaKind::Image | ItemMediaKind::Video))
            .collect();
        if visual_candidates.len() < 2 {
            let ev = evidence_without_visual(stage1_matches.as_deref());
            return Ok((stage1_matches, ev));
        }

        // Resolve local paths and timestamps on this thread (SQLite), skipping visual slots that
        // already cleared `VISUAL_SKIP_TEXT_PROB_FLOOR` in Stage 1, then transcode any remaining
        // HEIC or video slots concurrently so multi-HEIC/video queries do not serialize `sips`/`ffmpeg`.
        enum VisualPrep {
            Direct {
                path: PathBuf,
                guard: MaterializedItem,
            },
            RenderStill {
                path: PathBuf,
                _guard: MaterializedItem,
            },
            ExtractVideo {
                path: PathBuf,
                timestamp_ms: i64,
                _guard: MaterializedItem,
            },
        }
        let mut kept_text_slots: Vec<(usize, Match, f64)> = Vec::new();
        let mut prepared: Vec<(usize, Match, VisualPrep)> =
            Vec::with_capacity(visual_candidates.len());
        let mut needs_temp_dir = false;
        for (slot, m) in visual_candidates {
            if let Some(tp) = text_probs.get(&m.item_id).copied()
                && tp >= VISUAL_SKIP_TEXT_PROB_FLOOR
            {
                kept_text_slots.push((slot, m.clone(), tp));
                continue;
            }
            let Some(source) = self.load_source_for_item(m.item_id)? else {
                continue;
            };
            if source.kind == SourceKind::Rclone {
                continue;
            }
            // A Segment's display locator includes #start-end. Connectors need the Item.
            let Some(locator) = self.lookup_item_locator(m.item_id)? else {
                continue;
            };
            let Ok(materialized) = self.materialize_preview_for_source(&source, &locator) else {
                continue;
            };
            let path = materialized.path().to_path_buf();
            let still = m.media_kind == ItemMediaKind::Image || is_still_image_path(&path);
            let job = if still && is_pil_native_image_path(&path) {
                VisualPrep::Direct {
                    path,
                    guard: materialized,
                }
            } else if still {
                needs_temp_dir = true;
                VisualPrep::RenderStill {
                    path,
                    _guard: materialized,
                }
            } else {
                needs_temp_dir = true;
                let timestamp_ms = match (m.start_ms, m.end_ms) {
                    (Some(start), Some(end)) => start + (end - start) / 2,
                    _ => self
                        .load_first_segment(m.item_id)?
                        .map_or(0, |seg| seg.start_ms + (seg.end_ms - seg.start_ms) / 2),
                };
                VisualPrep::ExtractVideo {
                    path,
                    timestamp_ms,
                    _guard: materialized,
                }
            };
            prepared.push((slot, m.clone(), job));
        }
        // If no visual slot needs 2B-VL (or fewer than 2 total visual slots participate), keep Stage 1.
        if prepared.is_empty() || (kept_text_slots.len() + prepared.len()) < 2 {
            let ev = evidence_without_visual(stage1_matches.as_deref());
            return Ok((stage1_matches, ev));
        }

        let temp_dir = if needs_temp_dir {
            TempDir::new().ok()
        } else {
            None
        };
        let temp_root = temp_dir.as_ref().map(|d| d.path());
        let resolved_paths: Vec<Option<PathBuf>> = std::thread::scope(|scope| {
            let handles: Vec<_> = prepared
                .iter()
                .enumerate()
                .map(|(idx, (_, _, job))| {
                    scope.spawn(move || match job {
                        VisualPrep::Direct { path, .. } => Some(path.clone()),
                        VisualPrep::RenderStill { path, .. } => {
                            let dir = temp_root?;
                            let extracted =
                                render_bounded_image_jpeg(path, VISUAL_RERANK_MAX_DIM).ok()?;
                            let out = dir.join(format!("rerank_slot_{idx}.jpg"));
                            std::fs::write(&out, &extracted.bytes).ok()?;
                            Some(out)
                        }
                        VisualPrep::ExtractVideo {
                            path, timestamp_ms, ..
                        } => {
                            let dir = temp_root?;
                            let extracted =
                                extract_keyframe_jpeg(path, *timestamp_ms, VISUAL_RERANK_MAX_DIM)
                                    .ok()?;
                            let out = dir.join(format!("rerank_slot_{idx}.jpg"));
                            std::fs::write(&out, &extracted.bytes).ok()?;
                            Some(out)
                        }
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|h| h.join().ok().flatten())
                .collect()
        });

        let mut vl_slots = Vec::with_capacity(prepared.len());
        let mut vl_matches = Vec::with_capacity(prepared.len());
        let mut image_paths = Vec::with_capacity(prepared.len());
        let mut materialized_guards: Vec<MaterializedItem> = Vec::new();
        for ((slot, m, job), resolved) in prepared.into_iter().zip(resolved_paths) {
            if let Some(img_path) = resolved {
                if let VisualPrep::Direct { guard, .. } = job {
                    materialized_guards.push(guard);
                }
                vl_slots.push(slot);
                vl_matches.push(m);
                image_paths.push(img_path);
            }
        }
        if vl_slots.is_empty() || (kept_text_slots.len() + vl_slots.len()) < 2 {
            let ev = evidence_without_visual(stage1_matches.as_deref());
            return Ok((stage1_matches, ev));
        }

        let Ok(Some(vl_probs)) = reranker.rerank_images(text, &image_paths) else {
            let ev = evidence_without_visual(stage1_matches.as_deref());
            return Ok((stage1_matches, ev));
        };
        drop(materialized_guards);
        drop(temp_dir);

        if vl_probs.len() != vl_slots.len()
            || vl_probs
                .iter()
                .any(|p| !p.is_finite() || !(0.0..=1.0).contains(p))
        {
            let ev = evidence_without_visual(stage1_matches.as_deref());
            return Ok((stage1_matches, ev));
        }

        let mut frame_scores = HashMap::with_capacity(vl_matches.len());
        let mut participating_slots: Vec<usize> =
            Vec::with_capacity(kept_text_slots.len() + vl_slots.len());
        let mut ordered: Vec<(usize, Match, f64)> =
            Vec::with_capacity(kept_text_slots.len() + vl_slots.len());
        for (slot, m, tp) in kept_text_slots {
            participating_slots.push(slot);
            let score = VISUAL_RERANK_MODEL_WEIGHT * tp
                + VISUAL_RERANK_PRIOR_WEIGHT / (1.0 + (slot + 1) as f64 / 10.0);
            ordered.push((slot, m, score));
        }
        for ((slot, m), vl_prob) in vl_slots.into_iter().zip(vl_matches).zip(vl_probs) {
            frame_scores.insert((m.item_id, m.segment_id), vl_prob);
            participating_slots.push(slot);
            // Keep strong Stage-1 text evidence for screenshots and transcribed videos while
            // letting pure photos (and visual-only clips) win via their visual score.
            let prob = text_probs
                .get(&m.item_id)
                .copied()
                .map_or(vl_prob, |tp| tp.max(vl_prob));
            let score = VISUAL_RERANK_MODEL_WEIGHT * prob
                + VISUAL_RERANK_PRIOR_WEIGHT / (1.0 + (slot + 1) as f64 / 10.0);
            ordered.push((slot, m, score));
        }
        participating_slots.sort_unstable();
        ordered.sort_by(|a, b| b.2.total_cmp(&a.2).then_with(|| a.0.cmp(&b.0)));

        let mut result = current.to_vec();
        for (slot, (_, m, _)) in participating_slots.into_iter().zip(ordered) {
            result[slot] = m;
        }
        let top_id = result.first().map(|m| m.item_id);
        let evidence = RerankEvidence {
            top_text_prob: top_id.and_then(|id| text_probs.get(&id).copied()),
            top_visual_prob: result
                .first()
                .and_then(|m| frame_scores.get(&(m.item_id, m.segment_id)).copied()),
            max_text_prob: text_probs.values().copied().reduce(f64::max),
            max_visual_prob: frame_scores.values().copied().reduce(f64::max),
        };
        Ok((Some(result), evidence))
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

/// Image formats Pillow opens directly without spawning `ffmpeg`/`sips` for transcoding.
fn is_pil_native_image_path(path: &Path) -> bool {
    const PIL_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp", "bmp", "gif", "tif", "tiff"];
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| PIL_EXTS.iter().any(|c| ext.eq_ignore_ascii_case(c)))
}
