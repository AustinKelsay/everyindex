//! Two-stage local reranking:
//! - Stage 1: top-ten distinct-item text slots, with three content-only transcript OR candidates.
//! - Stage 2: optional visual reranking (`Qwen3-VL-Reranker-2B-mlx-4bit`) over visual
//!   (`Image | Video`) slots in the top five, combining `max(text_prob, vl_prob)` so photos
//!   improve without disturbing OCR-rich screenshots, transcripts, or documents.
use super::{Candidate, Catalog, Pool, Result};
use crate::connector::{ItemMediaKind, MaterializedItem, SourceKind, is_still_image_path};
use crate::interpreter::{RerankInterpreter, extract_keyframe_jpeg, render_bounded_image_jpeg};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// An image takes part in text reranking when its stored OCR text is at least this long. On the dev
/// split of the private hill climb, every photo target had at most 59 OCR characters and every
/// screenshot target at least 79, so 100 keeps photos out and nearly every screenshot in.
pub(super) const IMAGE_RERANK_MIN_OCR_CHARS: i64 = 100;
/// Leading distinct Items from the fused ranking eligible for text reranking (chosen on the
/// private hill-climb dev split; non-rerankable photos stay pinned in place, and repeated
/// Segments of one Item share a single slot budget so long multi-segment videos cannot starve
/// later documents).
pub(super) const RERANK_CANDIDATE_ITEMS: usize = 10;
/// Weight on the text cross-encoder relevance probability vs the fused base-rank prior.
const RERANK_MODEL_WEIGHT: f64 = 0.80;
const RERANK_PRIOR_WEIGHT: f64 = 1.0 - RERANK_MODEL_WEIGHT;

// The optional second text pass sees only close or ambiguous leaders.
const DEEP_MIN_TOP: f64 = 0.05;
const DEEP_MAX_TOP: f64 = 0.70;
const DEEP_MAX_MARGIN: f64 = 0.15;
const DEEP_TOPK: usize = 8;
const DEEP_BLEND: f64 = 0.50;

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

#[derive(Default)]
pub(super) struct Scores {
    text_small: Option<f64>,
    text_deep: Option<f64>,
    pub visual: Option<f64>,
}

impl Scores {
    pub(super) fn text(&self) -> Option<f64> {
        self.text_small.map(|small| {
            self.text_deep
                .map_or(small, |deep| (1.0 - DEEP_BLEND) * small + DEEP_BLEND * deep)
        })
    }
}

fn valid(scores: &[f64], expected: usize) -> bool {
    scores.len() == expected
        && scores
            .iter()
            .all(|p| p.is_finite() && (0.0..=1.0).contains(p))
}

fn skip_visual(current: &[Candidate]) -> bool {
    let mut distinct = current.iter().filter(|c| !c.duplicate);
    let Some(top) = distinct.next() else {
        return true;
    };
    let Some(prob) = top.rerank.text() else {
        return false;
    };
    let second = distinct
        .find(|c| c.hit.item_id != top.hit.item_id)
        .and_then(|c| c.rerank.text());
    if matches!(
        top.hit.media_kind,
        ItemMediaKind::Image | ItemMediaKind::Video
    ) {
        // An unscored photo can still displace a screenshot. No measured
        // runner-up means there is no margin to justify skipping Stage 2.
        prob >= VISUAL_SKIP_VISUAL_TOP_PROB
            && second.is_some_and(|p| prob - p >= VISUAL_SKIP_VISUAL_MARGIN)
    } else {
        // A document is pinned in Stage 2, even against an unscored photo.
        prob >= VISUAL_SKIP_DOC_TOP_PROB
            && second.is_none_or(|p| prob - p >= VISUAL_SKIP_DOC_MARGIN)
    }
}

impl Catalog {
    pub(super) fn rerank_pool(
        &self,
        pool: &mut Pool,
        text: &str,
        reranker: &dyn RerankInterpreter,
    ) {
        if !text_stage(pool, text, reranker) {
            pool.candidates.truncate(pool.base_len);
        }
        if reranker.supports_visual_rerank() && !skip_visual(&pool.candidates) {
            // Visual preparation never invalidates a completed text pass.
            let _ = self.visual_rerank_stage(&mut pool.candidates, text, reranker);
        }
    }

    fn visual_rerank_stage(
        &self,
        current: &mut [Candidate],
        text: &str,
        reranker: &dyn RerankInterpreter,
    ) -> Result<()> {
        let visual_candidates: Vec<_> = current
            .iter()
            .enumerate()
            .filter(|(_, c)| !c.duplicate)
            .take(VISUAL_RERANK_CANDIDATE_SLOTS)
            .enumerate()
            .filter(|(_, (_, c))| {
                matches!(
                    c.hit.media_kind,
                    ItemMediaKind::Image | ItemMediaKind::Video
                )
            })
            .collect();
        if visual_candidates.len() < 2 {
            return Ok(());
        }

        // Resolve local paths and timestamps on this thread (SQLite), skipping visual slots that
        // already cleared `VISUAL_SKIP_TEXT_PROB_FLOOR` in Stage 1, then transcode any remaining
        // HEIC or video slots concurrently so multi-HEIC/video queries do not serialize `sips`/`ffmpeg`.
        enum VisualPrep {
            Direct {
                path: PathBuf,
                _guard: MaterializedItem,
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
        let mut participating = Vec::new();
        let mut prepared = Vec::with_capacity(visual_candidates.len());
        let mut needs_temp_dir = false;
        for (rank, (slot, candidate)) in visual_candidates {
            let m = &candidate.hit;
            if let Some(tp) = candidate.rerank.text()
                && tp >= VISUAL_SKIP_TEXT_PROB_FLOOR
            {
                participating.push((slot, rank, tp));
                continue;
            }
            let Some(source) = self.load_source_for_item(m.item_id)? else {
                continue;
            };
            if source.kind == SourceKind::Rclone {
                continue;
            }
            let Ok(materialized) =
                self.materialize_preview_for_source(&source, &candidate.item_locator)
            else {
                continue;
            };
            let path = materialized.path().to_path_buf();
            let still = m.media_kind == ItemMediaKind::Image || is_still_image_path(&path);
            let job = if still && is_pil_native_image_path(&path) {
                VisualPrep::Direct {
                    path,
                    _guard: materialized,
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
            prepared.push((slot, rank, job));
        }
        // If no visual slot needs 2B-VL (or fewer than 2 total visual slots participate), keep Stage 1.
        if prepared.is_empty() || (participating.len() + prepared.len()) < 2 {
            return Ok(());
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
        let mut image_paths = Vec::with_capacity(prepared.len());
        // Keep all materialization guards alive through inference.
        for ((slot, rank, _), resolved) in prepared.iter().zip(resolved_paths) {
            if let Some(img_path) = resolved {
                vl_slots.push((*slot, *rank));
                image_paths.push(img_path);
            }
        }
        if vl_slots.is_empty() || participating.len() + vl_slots.len() < 2 {
            return Ok(());
        }
        let Ok(Some(probs)) = reranker.rerank_images(text, &image_paths) else {
            return Ok(());
        };
        if !valid(&probs, vl_slots.len()) {
            return Ok(());
        }
        for ((slot, rank), prob) in vl_slots.into_iter().zip(probs) {
            let scores = &mut current[slot].rerank;
            scores.visual = Some(prob);
            participating.push((slot, rank, scores.text().map_or(prob, |p| p.max(prob))));
        }
        let mut slots: Vec<_> = participating.iter().map(|&(slot, _, _)| slot).collect();
        slots.sort_unstable();
        let score = |rank: usize, prob: f64| {
            VISUAL_RERANK_MODEL_WEIGHT * prob
                + VISUAL_RERANK_PRIOR_WEIGHT / (1.0 + (rank + 1) as f64 / 10.0)
        };
        participating.sort_by(|a, b| {
            score(b.1, b.2)
                .total_cmp(&score(a.1, a.2))
                .then_with(|| a.0.cmp(&b.0))
        });
        // At most five slots. Track where each original candidate moved.
        for (i, &slot) in slots.iter().enumerate() {
            let from = participating[i].0;
            current.swap(slot, from);
            if let Some(moved) = participating[i + 1..].iter_mut().find(|m| m.0 == slot) {
                moved.0 = from;
            }
        }
        Ok(())
    }
}

fn deep_scores(
    reranker: &dyn RerankInterpreter,
    text: &str,
    documents: &[String],
    small: &[f64],
) -> Vec<Option<f64>> {
    let mut scores = vec![None; small.len()];
    let mut ranked: Vec<_> = (0..small.len()).collect();
    ranked.sort_by(|&a, &b| small[b].total_cmp(&small[a]));
    let [first, second, ..] = ranked.as_slice() else {
        return scores;
    };
    let top = small[*first];
    if top < DEEP_MIN_TOP || (top >= DEEP_MAX_TOP && top - small[*second] >= DEEP_MAX_MARGIN) {
        return scores;
    }
    ranked.truncate(DEEP_TOPK);
    let subset: Vec<_> = ranked.iter().map(|&i| documents[i].clone()).collect();
    if let Ok(Some(deep)) = reranker.rerank_deep(text, &subset)
        && valid(&deep, ranked.len())
    {
        for (i, p) in ranked.into_iter().zip(deep) {
            scores[i] = Some(p);
        }
    }
    scores
}

fn text_stage(pool: &mut Pool, text: &str, reranker: &dyn RerankInterpreter) -> bool {
    let Some(mut batch) = pool.text.take() else {
        return false;
    };
    let Ok(small) = reranker.rerank(text, &batch.documents) else {
        return false;
    };
    if !valid(&small, batch.documents.len()) {
        return false;
    }
    let deep = deep_scores(reranker, text, &batch.documents, &small);
    for c in &mut pool.candidates {
        if let Some(&index) = batch.indices.get(&c.hit.item_id) {
            c.rerank.text_small = Some(small[index]);
            c.rerank.text_deep = deep[index];
        }
    }
    let score = |&(slot, rank): &(usize, usize)| {
        RERANK_MODEL_WEIGHT
            * pool.candidates[slot]
                .rerank
                .text()
                .expect("scored competitor")
            + RERANK_PRIOR_WEIGHT / (1.0 + rank as f64 / 10.0)
    };
    batch
        .competitors
        .sort_by(|a, b| score(b).total_cmp(&score(a)));
    // Pin non-text slots. An admitted transcript can win a text slot, in
    // which case its former position disappears and the displaced hit trails.
    let assigned: HashSet<_> = batch
        .competitors
        .iter()
        .take(batch.slots.len())
        .map(|&(i, _)| pool.candidates[i].key())
        .collect();
    let mut order = Vec::new();
    let mut slots = batch.slots.into_iter().peekable();
    let mut ranked = batch.competitors.into_iter().map(|(i, _)| i);
    for (i, c) in pool.candidates[..pool.base_len].iter().enumerate() {
        if slots.next_if_eq(&i).is_some() {
            order.push(ranked.next().expect("one competitor per slot"));
        } else if !assigned.contains(&c.key()) {
            order.push(i);
        }
    }
    order.extend(ranked);
    // Copies discovered through transcript OR are included on success but
    // never receive a score or take a slot from a distinct Item.
    order.extend((pool.base_len..pool.candidates.len()).filter(|&i| pool.candidates[i].duplicate));
    let mut old: Vec<_> = pool.candidates.drain(..).map(Some).collect();
    pool.candidates
        .extend(order.into_iter().filter_map(|i| old[i].take()));
    true
}

/// Image formats Pillow opens directly without spawning `ffmpeg`/`sips` for transcoding.
fn is_pil_native_image_path(path: &Path) -> bool {
    const PIL_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp", "bmp", "gif", "tif", "tiff"];
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| PIL_EXTS.iter().any(|c| ext.eq_ignore_ascii_case(c)))
}

#[cfg(test)]
mod tests {
    use super::{Scores, deep_scores};
    use crate::interpreter::{InterpreterError, RerankInterpreter};

    struct Deep;
    impl RerankInterpreter for Deep {
        fn rerank(&self, _: &str, _: &[String]) -> Result<Vec<f64>, InterpreterError> {
            unreachable!()
        }

        fn rerank_deep(
            &self,
            _: &str,
            documents: &[String],
        ) -> Result<Option<Vec<f64>>, InterpreterError> {
            assert_eq!(documents, ["9", "8", "7", "6", "5", "4", "3", "2"]);
            Ok(Some(vec![0.1; 8]))
        }
    }

    #[test]
    fn deep_pass_only_scores_the_leading_eight_and_blends_in_input_order() {
        let documents: Vec<_> = (0..10).map(|i| i.to_string()).collect();
        let small: Vec<_> = (0..10).map(|i| i as f64 / 10.0).collect();
        let deep = deep_scores(&Deep, "test", &documents, &small);
        assert_eq!(&deep[..2], &[None, None]);
        assert_eq!(&deep[2..], &[Some(0.1); 8]);
        let scores = Scores {
            text_small: Some(small[9]),
            text_deep: deep[9],
            visual: None,
        };
        assert_eq!(scores.text(), Some(0.5));
        for easy in [&[0.7, 0.4][..], &[0.049, 0.048], &[0.5]] {
            assert_eq!(
                deep_scores(&Deep, "test", &documents[..easy.len()], easy),
                vec![None; easy.len()]
            );
        }
    }
}
