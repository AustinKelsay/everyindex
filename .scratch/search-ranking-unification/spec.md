# Search & Ranking Unification (`Plan → Retrieve → Rank`)

**Status:** ready

## Goal

Simplify, unify, and harden Everyindex's search and ranking stack (`src/catalog/search/` + `helpers/rerank/` + `helpers/clipstral/`) after 9 incremental hill climbs, while establishing a clean **before-vs-after baseline and regression eval suite** so every change is measured objectively for quality, speed, memory, and correctness.

## Why Now

An architectural audit of `v0.2.8` uncovered four concrete bugs and several scattered layers created by hill-climb accretion:

1. **Video Segments silently skip visual reranking** (`src/catalog/search/rerank.rs:308–344`): timestamped display locators (`clip.mov#15000-30000`) are passed directly into `materialize_preview_for_source`, failing file lookup before midpoint frame extraction ever runs.
2. **Topical date boost breaks limit stability** (`src/catalog/search/mod.rs:239–273`): `soft_time_boost` partitions results *after* `--limit` truncation, duplicate demotion, and confidence calibration.
3. **Filtered-out items can still certify confidence** (`src/catalog/search/mod.rs:378–399`): `exact_n`, `visual_top`, and `dense_confident` are computed *before* `--kind`, `--place`, and `--decision` filters run; lexical-only paths bypass calibration; and per-Item max VL score can certify a different Segment.
4. **4B deep reranker loads eagerly and hides its routing in Python** (`helpers/rerank/rerank.py:75–131`): loading `Qwen3-Reranker-0.6B` immediately loads the 2.2 GB 4B model into RAM even for easy queries, blends scores opaquely inside Python, and drops `0.6B` scores if `4B` errors.

## Target Architecture (Zero New Models)

Collapse the scattered search flow into three explicit stages over one internal `Candidate` representation (`Match` stays at the public boundary):

1. **Plan:** Strip request phrasing once; extract explicit and natural-language dates, places, kinds, and filters into one `QueryPlan` with explicit retrieval vs. rerank text variants.
2. **Retrieve:** Run FTS5 exact/relaxed/transcript, Clipstral visual kNN, and Ollama dense text kNN; merge per-signal evidence onto one `Candidate` pool keyed by `(item_id, segment_id)` while preserving canonical Item locators, content hashes, and media facts.
3. **Rank & Finalize (once):** Rust owns all scheduling, escalation, blending, date preference, duplicate demotion, and post-filter confidence rules; Python helpers remain thin, stateless-policy inference workers returning raw per-model scores.

## Measurement & Baseline Contract

Every implementation ticket compares against a frozen **`v0.2.8` before-baseline** captured in Ticket `01`:

- **Private hill-climb gates (all 6):** `main` (`n=393`) and `extra` (`n=120`) × `lexical`, `semantic`, `rerank`, compared via `evals/hillclimb/run_eval.py --compare` (`hit@1`, `R@5`, `R@10`, `MRR@20`, `neg_fp`, `p50`/`p95` ms, per-query `win/loss/tie`).
- **New synthetic invariant suite:** 7 targeted integration tests covering the bugs above that the 6 hill-climb gates cannot detect on their own (limit stability, filtered confidence, timestamped video materialization, per-segment VL scores, duplicate preservation, 4B failure fallback, and `None` vs. `0.0` text score).
- **Operational diagnostics:** cold startup time, warm `p50`/`p95`, peak unified memory, model invocation counts, skipped visual candidates, strict-search hit@1, and positive abstentions.

## Ticket Sequence

1. [01-eval-baseline-and-regression-suite.md](./issues/01-eval-baseline-and-regression-suite.md) — Freeze `v0.2.8` before-baseline + add the 7 invariant tests and diagnostic metrics.
2. [02-fix-video-segment-visual-rerank.md](./issues/02-fix-video-segment-visual-rerank.md) — Fix timestamped video Segment materialization and per-Segment VL evidence.
3. [03-unify-plan-retrieve-rank-pipeline.md](./issues/03-unify-plan-retrieve-rank-pipeline.md) — Introduce `QueryPlan` + internal `Candidate`, fix limit-stable `soft_time_boost`, post-filter confidence, hidden transcript retrieval, and double duplicate demotion.
4. [04-centralize-rerank-policy-and-lazy-load-4b.md](./issues/04-centralize-rerank-policy-and-lazy-load-4b.md) — Move 4B escalation & blending into Rust, lazy-load 4B with safe 0.6B fallback, fix `None` vs. `0.0` Stage-2 skip, deduplicate passage/filter passes, and tighten helper/semantic boundaries.
5. [05-benchmark-unified-multimodal-reranker.md](./issues/05-benchmark-unified-multimodal-reranker.md) — Benchmark cached `Qwen3-VL-Reranker-2B` as a single unified reranker vs. the 3-model ensemble (zero downloads).
6. [06-evaluate-clef2-listwise-visual-tiebreak.md](./issues/06-evaluate-clef2-listwise-visual-tiebreak.md) — Optional future eval of Clef 2 listwise visual tie-breaking once Ollama ships `clef-2`.
