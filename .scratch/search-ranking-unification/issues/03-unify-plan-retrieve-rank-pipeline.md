# 03 — Unify Search Pipeline (`Plan → Retrieve → Rank`) & Fix Limit-Stable Dates + Post-Filter Confidence

**Status:** ready
**Blocked by:** 01, 02

## Why

Across the hill climbs, `src/catalog/search/mod.rs` and `src/catalog/search/rerank.rs` grew into multiple overlapping passes that discard evidence between stages:
- `soft_time_boost` (`mod.rs:239–273`) runs *after* `limit` truncation (`mod.rs:433`), breaking limit stability (`--limit 1` vs `--limit 5`), undoing duplicate demotion, and changing slot 0 after confidence calibration.
- Confidence inputs (`exact_n`, `visual_top`, `dense_confident` at `mod.rs:378–399`) are measured *before* `--kind` / `--place` / `--decision` filters run, so a filtered-out match can mark weak surviving results `confident = true`.
- Retrieval and reranking reconstruct different query strings (`mod.rs:162–257` vs. `rerank.rs:77–87`).
- Transcript OR discovery is hidden inside `rerank.rs:130–159` instead of `Retrieve`.
- Exact duplicate demotion runs twice (`mod.rs:422` and `mod.rs:429`).

## Requirements

1. **Stage 1 — `QueryPlan`:** Normalize request phrasing once and extract explicit + natural-language time/place constraints and hard filters into one struct carrying both retrieval text (with fallback residual) and rerank text.
2. **Stage 2 — `Retrieve` into one internal `Candidate` pool:**
   - Introduce internal `Candidate` (`key: (item_id, segment_id)`, canonical item facts, `RetrievalEvidence`, `RerankEvidence`, duplicate group, capture-time match flag). Keep `Match` as the public output type only.
   - Move transcript OR candidate discovery out of `rerank.rs` into `Retrieve` (preserving its exact admission policy so it does not perturb lexical/semantic baselines).
   - Keep the existing two-step fusion math (`fuse_rrf` + gated `fuse_dense`) cleanly encapsulated inside one retrieval fusion policy (structural parity first; flat fusion experiments stay separate).
   - Apply hard item/media/decision filters to the candidate pool and load `content_hash` once.
3. **Stage 3 — `Rank` & single finalization:**
   - Run reranking over the unified candidate pool without reconstructing `Vec<Match>` between stages.
   - Apply topical `soft_time_boost` inside the fixed candidate pool *before* truncation, duplicate demotion, and final confidence (preserving identical prefixes across all `--limit` values).
   - Enforce exact-duplicate demotion once cleanly (while keeping duplicates out of reranker slot budgets).
   - Compute final `confident` **once**, *after* filtering and final ordering, from surviving eligible evidence only (and ensure dense-only images that `fuse_dense` excludes cannot falsely set `dense_confident`).
4. **Before-vs-after verification against Ticket `01` baseline:**
   - Confirm zero regression across all 6 hill-climb gates (`main` + `extra` × `lexical`, `semantic`, `rerank`) and log the exact comparison table in `evals/hillclimb/ledgers/2026-12-13-search-ranking-unification.md`.

## Acceptance

- Synthetic invariant tests **T2** (limit-stable topical date boost), **T3** (post-filter confidence), and **T5** (single-pass duplicate demotion with transcript OR) pass.
- All 6 hill-climb gates pass (`CHECK PASS`) against the Ticket `01` baseline with before-vs-after numbers logged.
- `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D warnings`, and full Rust test suite pass.
