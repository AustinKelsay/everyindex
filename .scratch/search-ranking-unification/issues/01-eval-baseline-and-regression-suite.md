# 01 — Freeze `v0.2.8` Baseline & Add Ranking Invariant Eval Suite

**Status:** ready

## Why

Before changing any search or ranking code, we need:
1. A clean, reproducible **`v0.2.8` before-baseline** across all 6 hill-climb gates and latency/memory diagnostics so every subsequent refactor has an exact before-vs-after diff.
2. Targeted **synthetic integration tests** for the invariants that the 6 hill-climb gates cannot catch on their own (`run_eval.py` deduplicates by Item ID, uses a fixed `limit=20`, scores positive ranks independently of `confident`, and allows `1/n` regression per bucket).

## Requirements

1. **Freeze `v0.2.8` before-baseline (local off-repo scorecards under `$H/unification-baseline/`):**
   - Run all 6 configs (`main` + `extra` × `lexical`, `semantic`, `rerank`) on a disposable snapshot copy of `$H/catalog.sqlite` and `$H/catalog_sem.sqlite` using the unmodified `v0.2.8` release binary.
   - Record aggregate-only numbers (`hit@1`, `R@5`, `R@10`, `MRR@20`, `neg_fp`, warm `p50`/`p95`, cold start, errors) in a new ledger `evals/hillclimb/ledgers/2026-12-13-search-ranking-unification.md`.
2. **Add 7 synthetic regression tests** (in `tests/rerank_search_e2e.rs` or a dedicated `tests/search_invariants_e2e.rs`):
   - **T1 (Video Segment visual rerank):** A timestamped local video Segment (`clip.mov#15000-30000`) reaches the visual reranker with a real extracted midpoint frame (initially marked or structured as TDD red → green in Ticket 02).
   - **T2 (Limit-stable topical date boost):** A topical query with a natural-language date returns identical top-k prefixes across `limit` = `1, 5, 10, 20, 50` (green in Ticket 03).
   - **T3 (Post-filter confidence):** An exact lexical hit or dense hit excluded by `--kind`, `--place`, or `--decision` does not mark unrelated surviving results `confident = true` (green in Ticket 03).
   - **T4 (Per-Segment visual evidence):** Two Segments of the same video retain separate VL scores; a high score on Segment B cannot certify Segment A at slot 0 (green in Ticket 02/03).
   - **T5 (Transcript OR + duplicate demotion):** Transcript OR candidate injection preserves exact-duplicate file demotion order in a single pass (green in Ticket 03).
   - **T6 (4B failure isolation):** When the deep `4B` scorer errors or times out, successful `0.6B` scores are preserved rather than discarding Stage-1 reranking (green in Ticket 04).
   - **T7 (`None` vs. `0.0` text score in Stage-2 skip):** An unscored photo (`text_prob = None`) at slot 1 is not treated as a `0.0` measured score that falsely triggers a Stage-2 skip for a screenshot at slot 0 (green in Ticket 04).
3. **Add supplementary eval diagnostics** in `evals/hillclimb/run_eval.py` (aggregate-only, zero private text):
   - Report `strict_hit@1` (queries that are both `rank == 1` and `confident == true`) and `pos_abstentions` (positive queries returning `confident == false`) alongside existing metrics.
   - Ensure existing `run_eval.py` unit tests (`evals/hillclimb/test_*.py`) pass and add unit coverage for the new aggregate fields.

## Acceptance

- Clean `v0.2.8` before-baseline scorecards captured off-repo (`$H/unification-baseline/`) and aggregate table recorded in `evals/hillclimb/ledgers/2026-12-13-search-ranking-unification.md`.
- Synthetic invariant tests and `run_eval.py` aggregate diagnostics pass CI (`cargo test`, `cargo clippy --all-targets --all-features -- -D warnings`, `python3 -m unittest discover -s evals/hillclimb -p 'test_*.py'`).
- Strictly zero private content (queries, paths, filenames, snippets) enters git.
