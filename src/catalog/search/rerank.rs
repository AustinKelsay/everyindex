//! Two-stage local reranking powered by one unified multimodal model (`Qwen3-VL-Reranker-2B-mlx-4bit`):
//! - Stage 1: top-ten distinct-item text slots (batched text-only pass), with three content-only
//!   transcript OR candidates.
//! - Stage 2: multimodal visual pass over visual (`Image | Video`) slots in the top five — joint
//!   `(image + OCR)` for screenshots, joint `(midpoint frame + transcript/OCR)` for unskipped video
//!   Segments, and image-only (`384 px`) for photos — combining `max(text_prob, vl_prob)`.
use super::{Candidate, Catalog, Pool, Result};
use crate::connector::{
    AppleMailConnector, AppleMessagesConnector, AppleNotesConnector, Connector, ItemMediaKind,
    MaterializedItem, SourceKind, is_still_image_path,
};
use crate::interpreter::{RerankInterpreter, extract_keyframe_jpeg, render_bounded_image_jpeg};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use tempfile::TempDir;

/// An image takes part in text reranking when its stored OCR text is at least this long. On the dev
/// split of the private hill climb, every photo target had at most 59 OCR characters and every
/// screenshot target at least 79, so 100 keeps photos out and nearly every screenshot in.
pub(super) const IMAGE_RERANK_MIN_OCR_CHARS: usize = 100;
/// Leading distinct Items from the fused ranking eligible for text reranking (chosen on the
/// private hill-climb dev split; non-rerankable photos stay pinned in place, and repeated
/// Segments of one Item share a single slot budget so long multi-segment videos cannot starve
/// later documents).
pub(super) const RERANK_CANDIDATE_ITEMS: usize = 10;
/// Weight on the unified `2B-VL` text relevance probability vs the fused base-rank prior.
/// Calibrated for `Qwen3-VL-Reranker-2B`'s native probability spread (`0.02..0.55`).
const RERANK_MODEL_WEIGHT: f64 = 0.90;
const RERANK_PRIOR_WEIGHT: f64 = 1.0 - RERANK_MODEL_WEIGHT;

/// Leading ranked slots inspected for Stage 2 multimodal reranking (bounds latency to at most five
/// images while covering ~90%+ top-5 photo recall).
const VISUAL_RERANK_CANDIDATE_SLOTS: usize = 5;
/// Maximum edge in pixels passed to the local visual reranker (384px beat 256px by +7.1% hit@1
/// on dev photos for +14ms/image).
const VISUAL_RERANK_MAX_DIM: u32 = 384;
/// Weight on `max(text_prob, vl_prob)` vs the Stage-1 rank prior for visual slots.
const VISUAL_RERANK_MODEL_WEIGHT: f64 = 0.70;
const VISUAL_RERANK_PRIOR_WEIGHT: f64 = 1.0 - VISUAL_RERANK_MODEL_WEIGHT;
/// When Stage 1 already crowned a non-visual document at slot 0 with high `2B-VL` confidence and a
/// clear margin over slot 1, skip Stage 2 on trailing slots (documents never move in Stage 2).
/// Likewise, when a text-reranked visual Item at slot 0 already clears `VISUAL_SKIP_VISUAL_TOP_PROB`
/// with a `VISUAL_SKIP_VISUAL_MARGIN` lead, skip Stage 2 on trailing slots.
const VISUAL_SKIP_DOC_TOP_PROB: f64 = 0.35;
const VISUAL_SKIP_DOC_MARGIN: f64 = 0.15;
const VISUAL_SKIP_VISUAL_TOP_PROB: f64 = 0.45;
const VISUAL_SKIP_VISUAL_MARGIN: f64 = 0.20;
/// Video slots whose Stage-1 transcript score already clears this native `2B-VL` floor keep their
/// text probability without decoding a video frame; OCR-rich screenshots in the top five still run
/// joint `(image + OCR)` in Stage 2 (`+3.6%` dev / `+3.7%` test hit@1).
const VISUAL_SKIP_VIDEO_TEXT_PROB_FLOOR: f64 = 0.30;

/// Post-rerank cross-encoder confidence evidence returned alongside reranked Matches so
/// `Catalog::search_inner` can rescue real matches that pre-rerank floors missed and veto
/// weak visual-only false positives rejected by the cross-encoder.
#[derive(Debug, Default, Clone, Copy)]
pub(super) struct RerankEvidence {
    pub top_text_prob: Option<f64>,
    pub top_visual_prob: Option<f64>,
    pub max_text_prob: Option<f64>,
    pub max_visual_prob: Option<f64>,
}

#[derive(Default)]
pub(super) struct Scores {
    text: Option<f64>,
    pub visual: Option<f64>,
}

impl Scores {
    pub(super) fn text(&self) -> Option<f64> {
        self.text
    }
}

fn preview_connector(kind: SourceKind, root: &str) -> Option<Box<dyn Connector>> {
    match kind {
        SourceKind::AppleNotes => Some(Box::new(AppleNotesConnector::previews(root).ok()?)),
        SourceKind::AppleMessages => Some(Box::new(AppleMessagesConnector::previews(root).ok()?)),
        SourceKind::AppleMail => Some(Box::new(AppleMailConnector::new(root))),
        _ => None,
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
        .find(|c| c.item_key() != top.item_key())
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
        preview: &super::Preview<'_>,
    ) {
        let batch = self.text_batch(pool, text).ok().flatten();
        if !batch.is_some_and(|batch| text_stage(pool, text, reranker, batch)) {
            pool.candidates.truncate(pool.base_len);
        }
        if reranker.supports_visual_rerank() && !skip_visual(&pool.candidates) {
            // Visual preparation never invalidates a completed text pass.
            let _ = self.visual_rerank_stage(&mut pool.candidates, text, reranker, preview);
        }
    }

    fn visual_rerank_stage(
        &self,
        current: &mut [Candidate],
        text: &str,
        reranker: &dyn RerankInterpreter,
        preview: &super::Preview<'_>,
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

        // Resolve local paths, timestamps, and joint OCR/transcript passages on this thread
        // (SQLite), skipping confident video segments that already cleared
        // `VISUAL_SKIP_VIDEO_TEXT_PROB_FLOOR`, then transcode any remaining HEIC or video slots
        // concurrently so multi-HEIC/video queries do not serialize `sips`/`ffmpeg`.
        enum VisualPrep {
            Remote(usize),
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
        let mut previews = std::collections::HashMap::<i64, Option<Box<dyn Connector>>>::new();
        let mut participating = Vec::new();
        let mut prepared = Vec::with_capacity(visual_candidates.len());
        let mut needs_temp_dir = false;
        for (rank, (slot, candidate)) in visual_candidates {
            let m = &candidate.hit;
            if m.media_kind == ItemMediaKind::Video
                && let Some(tp) = candidate.rerank.text()
                && tp >= VISUAL_SKIP_VIDEO_TEXT_PROB_FLOOR
            {
                participating.push((slot, rank, tp));
                continue;
            }
            if m.peer.is_some() {
                if candidate.visual_previewable {
                    needs_temp_dir = true;
                    prepared.push((
                        slot,
                        rank,
                        VisualPrep::Remote(slot),
                        self.candidate_passage(candidate, text)?,
                    ));
                }
                continue;
            }
            let Some(source) = self.load_source_for_item(m.item_id)? else {
                continue;
            };
            if source.kind == SourceKind::Rclone {
                continue;
            }
            // SQLite Sources share one private snapshot. Mail resolves the
            // exact file and MIME part directly, without scanning the mailbox.
            let preview = match source.kind {
                SourceKind::AppleNotes | SourceKind::AppleMessages | SourceKind::AppleMail => {
                    let Some(connector) = previews
                        .entry(source.id)
                        .or_insert_with(|| preview_connector(source.kind, &source.root_locator))
                    else {
                        continue;
                    };
                    connector.materialize_preview(&candidate.item_locator)
                }
                _ => self.materialize_preview_for_source(&source, &candidate.item_locator),
            };
            let Ok(materialized) = preview else {
                continue;
            };
            let path = materialized.path().to_path_buf();
            let still = m.media_kind == ItemMediaKind::Image || is_still_image_path(&path);
            let joint_text = self.candidate_passage(candidate, text)?;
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
            prepared.push((slot, rank, job, joint_text));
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
        let slots = &*current;
        let resolved_paths: Vec<Option<PathBuf>> = std::thread::scope(|scope| {
            let handles: Vec<_> = prepared
                .iter()
                .enumerate()
                .map(|(idx, (_, _, job, _))| {
                    scope.spawn(move || match job {
                        VisualPrep::Remote(slot) => {
                            let out = temp_root?.join(format!("rerank_slot_{idx}.jpg"));
                            let bytes = preview(&slots[*slot].hit, VISUAL_RERANK_MAX_DIM)?;
                            std::fs::write(&out, bytes).ok()?;
                            Some(out)
                        }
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
        let mut joint_texts = Vec::with_capacity(prepared.len());
        // Keep all materialization guards alive through inference.
        for ((slot, rank, _, jtext), resolved) in prepared.iter().zip(resolved_paths) {
            if let Some(img_path) = resolved {
                vl_slots.push((*slot, *rank));
                image_paths.push(img_path);
                joint_texts.push(jtext.clone());
            }
        }
        if vl_slots.is_empty() || participating.len() + vl_slots.len() < 2 {
            return Ok(());
        }
        let Ok(Some(probs)) = reranker.rerank_images_with_texts(text, &image_paths, &joint_texts)
        else {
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

fn text_stage(
    pool: &mut Pool,
    text: &str,
    reranker: &dyn RerankInterpreter,
    mut batch: super::retrieve::TextBatch,
) -> bool {
    let Ok(probs) = reranker.rerank(text, &batch.documents) else {
        return false;
    };
    if !valid(&probs, batch.documents.len()) {
        return false;
    }
    for c in &mut pool.candidates {
        if let Some(&index) = batch.indices.get(&c.item_key()) {
            c.rerank.text = Some(probs[index]);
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
