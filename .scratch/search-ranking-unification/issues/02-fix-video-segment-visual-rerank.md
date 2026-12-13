# 02 — Fix Timestamped Video Segment Visual Reranking & Per-Segment VL Evidence

**Status:** ready
**Blocked by:** 01

## Why

Today, video Segments have display locators formatted as `<item_locator>#<start_ms>-<end_ms>` (`src/catalog/items.rs:221–223`). Stage-2 visual reranking (`src/catalog/search/rerank.rs:308–344`) passes that timestamped string directly into `materialize_preview_for_source`:
- `LocalFolderConnector` (`src/connector/local.rs:145–156`) tries to open a literal path ending in `#15000-30000`, fails, and silently skips the video.
- `ApplePhotosConnector` (`src/connector/apple_photos/mod.rs:110–117`) treats `#15000-30000` as part of the asset UUID, fails, and silently skips the video.

In addition, `rerank.rs:428–468` stores `vl_prob_by_item` keyed only by `item_id` (taking the max across Segments), allowing one frame to certify a different Segment at slot 0.

## Requirements

1. **Canonical Item locator separation:** Load or carry the canonical `items.locator` (without `#start-end`) when materializing candidates for Stage-2 visual reranking, while still using `m.start_ms` / `m.end_ms` to compute the Segment midpoint timestamp for `extract_keyframe_jpeg`.
2. **Per-Segment VL evidence:** Track visual reranker probabilities keyed by `(item_id, segment_id)` so `top_visual_prob` reflects the actual winning Segment rather than the max across all Segments of the same video.
3. **Verify before vs. after against Ticket `01` baseline:**
   - Measure both accuracy (`mod:av` on `main` and `extra`, plus overall `all_positive`) and latency (`p50`/`p95` ms, since previously skipped video decodes will now execute!).
   - Verify whether any latency guardrail is needed if video frame extraction adds noticeable time on multi-segment video queries.

## Acceptance

- Synthetic tests **T1** (timestamped local video Segment reaches visual reranker with extracted midpoint frame) and **T4** (per-Segment VL evidence) pass.
- All 6 hill-climb gates pass (`CHECK PASS`) with before-vs-after comparison logged in `evals/hillclimb/ledgers/2026-12-13-search-ranking-unification.md`.
- `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D warnings`, and full Rust test suite pass.
