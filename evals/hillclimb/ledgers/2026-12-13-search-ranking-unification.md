# Search & Ranking Unification — Tickets 01–04 (`feat/search-ranking-unification`)

Aggregates only. No query text, filenames, paths, snippets, or media content leave the machine. Spec: `.scratch/search-ranking-unification/spec.md`.

## What changed

1. **Ticket 01 (`run_eval.py` + 7 synthetic invariant tests):** Added `strict_hit@1` and `pos_abstentions` aggregate metrics to `evals/hillclimb/run_eval.py` (with unit tests in `evals/hillclimb/test_run_eval.py`) and 7 targeted regression tests (`T1`–`T7` in `tests/rerank_search_e2e.rs`) covering video Segment visual reranking, limit-stable topical date boost, post-filter confidence, per-Segment VL evidence, duplicate demotion with transcript OR, 4B failure isolation, and `None` vs. `0.0` text score in Stage-2 skip logic.
2. **Ticket 02 (video Segment visual reranking):** Stage-2 visual reranking now materializes videos by canonical Item locator (instead of display `<locator>#<start>-<end>`) and tracks visual probabilities per `(item_id, segment_id)`.
3. **Ticket 03 (`Plan → Retrieve → Rank` unification):** Introduced `QueryPlan` (`src/catalog/search/plan.rs`) and internal `Candidate`/`Pool` (`src/catalog/search/retrieve.rs`), moved transcript OR discovery into retrieval, moved topical `soft_time_boost` before truncation and duplicate demotion, enforced duplicate demotion once, and moved final confidence calibration after filtering and ordering.
4. **Ticket 04 (centralized rerank policy & lazy-loaded 4B):** Moved 4B escalation (`0.05/0.70/0.15`, top-8, `0.50` blend) into Rust (`src/catalog/search/rerank.rs`), lazy-loaded `Qwen3-Reranker-4B` in `helpers/rerank/rerank.py` on first actual escalation (with `startup_timeout` on first cold `rerank_deep` load and safe fallback to `0.6B` on error), cached passage selection per `(item_id, query)`, tightened Clipstral search to cache-only, and scoped dense semantic retrieval to the active embedding model/version inside a consistent read snapshot.

## Frozen `v0.2.8` before-vs-after scorecard (all 6 gates `CHECK PASS`)

Both `before` (`e4db54b`, unmodified `v0.2.8`) and `after` (`feat/search-ranking-unification`) ran against identical disposable copies of `$H/catalog.sqlite` and `$H/catalog_sem.sqlite` with `0` errors.

### Exact parity on non-reranked gates (0 rank diffs across all 428 positive queries)

| Gate | Queries | Before → After (`hit@1` / `R@10` / `MRR@20` / `neg_fp`) | Per-query `win / loss / tie` | Verdict |
| --- | ---: | --- | --- | --- |
| `main: lexical` | 393 | `dev 0.444/0.722/0.542/1.000`, `test 0.569/0.740/0.628/1.000` (identical) | `0 / 0 / 368` | **CHECK PASS** |
| `main: semantic` | 393 | `dev 0.610/0.914/0.720/0.000`, `test 0.691/0.961/0.782/0.000` (identical) | `0 / 0 / 368` | **CHECK PASS** |
| `extra: lexical` | 120 | `dev 0.562/0.844/0.669/1.000`, `test 0.607/0.964/0.726/1.000` (identical) | `0 / 0 / 60` | **CHECK PASS** |
| `extra: semantic` | 120 | `dev 0.500/0.875/0.643/0.133`, `test 0.643/1.000/0.757/0.167` (identical) | `0 / 0 / 60` | **CHECK PASS** |

### Full `rerank` gates (`0.6B` + lazy `4B` + `2B-VL`)

| Suite & Split | Bucket | Before (`v0.2.8`) `hit@1 / strict_h1 / R@5 / R@10 / MRR@20` | After `hit@1 / strict_h1 / R@5 / R@10 / MRR@20` | Δ (`hit@1` / `MRR`) | `win / loss / tie` |
| --- | --- | --- | --- | --- | --- |
| `main` `dev` (`n=187`) | `all_positive` | `0.759 / 0.759 / 0.914 / 0.936 / 0.827` (`abst=3`, `neg_fp=0.000`) | `0.754 / 0.754 / 0.914 / 0.936 / 0.824` (`abst=3`, `neg_fp=0.000`) | `-0.005 / -0.004` | `0 / 1 / 186` |
| `main` `test` *(held-out, `n=181`)* | `all_positive` | `0.768 / 0.751 / 0.928 / 0.967 / 0.842` (`abst=3`, `neg_fp=0.000`) | **`0.768 / 0.751 / 0.928 / 0.967 / 0.842`** (`abst=3`, `neg_fp=0.000`) | `+0.000 / +0.000` | `0 / 0 / 181` |
| `extra` `dev` (`n=32`) | `mod:av` | `0.688 / 0.688 / 0.844 / 0.906 / 0.767` (`abst=2`, `neg_fp=0.100`) | **`0.719 / 0.719 / 0.844 / 0.906 / 0.782`** (`abst=2`, `neg_fp=0.100`) | **`+0.031 / +0.015`** | **`1 / 0 / 31`** |
| `extra` `test` *(held-out, `n=28`)* | `mod:av` | `0.750 / 0.643 / 0.964 / 1.000 / 0.836` (`abst=3`, `neg_fp=0.167`) | **`0.786 / 0.679 / 0.964 / 1.000 / 0.860`** (`abst=3`, `neg_fp=0.167`) | **`+0.036 / +0.024`** | **`1 / 0 / 27`** |

### Operational latency & warmup (same host, before vs. after)

| Run | Warmup (Before → After) | Total Wall (Before → After) | `p50` ms (Before → After) | `p95` ms (Before → After) |
| --- | --- | --- | --- | --- |
| `main: rerank` (`n=393`) | `6.5s → 7.3s` | **`460.1s → 310.5s`** | **`1017 ms → 592 ms`** | **`2612 ms → 1655 ms`** |
| `extra: rerank` (`n=120`) | **`7.7s → 3.7s`** | **`135.3s → 94.8s`** | **`704 ms → 516 ms`** | `2003 ms → 2504 ms` *(video decodes now active)* |

Note: `extra` `p95` rose slightly (`2003 → 2504 ms`) as expected because Ticket `02` fixed timestamped video Segments that previously failed materialization and were silently skipped, while `extra` `hit@1` jumped `+3.1%` (`dev`) / `+3.6%` (`test`) and `p50` dropped by `188 ms`.
