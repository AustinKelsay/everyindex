# Asking for more results no longer reorders the top ones

Aggregates only. Workflow: `evals/hillclimb/README.md`.

## Summary

A search's top results used to change with the requested `limit`: the same query could put an Item at rank 1 with `limit` 20 and at rank 7 with `limit` 50 (the PR #13 investigation saw this with rerank on, and rank 5 vs 7 under semantic). A caller expects `limit` to cut the list, never to reorder it. It now does exactly that: the top `k` of a `limit = K` search equal a `limit = k` search, for every `k <= K` up to the MCP maximum of 50, in lexical, semantic and rerank configs. Every Baseline holds unchanged, because the chosen depth is the one every `limit = 20` search already used.

## Root cause

Each text signal (FTS5 exact, FTS5 OR, visual kNN, and the final fusion lists) was fetched `max(4 * limit, 64)` deep (`max(32 * limit, 256)` with filters). Reciprocal-rank fusion and the dense stage score an Item by its position in each list, so an Item just past the end of a shallow list gained or lost a contribution as `limit` changed, and that moved the top. The OR list also drops Items already in the exact list, so a deeper exact list changed which Items the OR list held. Nothing else depended on `limit`: the dense pass is already a fixed 20, the reranker only sees the top five of the fused list plus three transcript OR candidates, and exact-duplicate demotion runs on the whole candidate list before truncation. Pure reference-image, Decision-only and media-only searches return a prefix of a deterministic ordering, so they were already stable without filters.

## Fix

`CANDIDATE_DEPTH = 80` per signal; `FILTERED_CANDIDATE_DEPTH = 640` (text) and `FILTERED_FETCH_DEPTH = 160` (reference-image and Decision-only) when media or Decision filters apply. Each is a constant, and a depth only grows when `limit` itself exceeds it, so the list can still fill. The no-match logic (`search_closest`, `confident`, `NO_MATCH_VISUAL_COSINE`) is untouched; the confidence flag never differed across limits, before or after.

## Depth choice (dev split, limit 20)

All positives, n=187. MRR@20 / hit@1 per config; p50 / p95 ms are single noisy runs.

| Depth | lexical | semantic | rerank | rerank p50 / p95 |
| --- | --- | --- | --- | --- |
| 64 | 0.541 / 0.444 | 0.711 / 0.599 | 0.762 / 0.663 | 257 / 418 |
| 80 (old limit-20 depth) | 0.542 / 0.444 | 0.720 / 0.610 | 0.773 / 0.674 | 256 / 432 |
| 100 | 0.542 / 0.444 | 0.717 / 0.604 | 0.767 / 0.668 | 267 / 466 |
| 200 | 0.542 / 0.444 | 0.716 / 0.604 | 0.769 / 0.674 | 286 / 505 |

80 has the best dev MRR@20 and hit@1 in semantic and rerank, ties lexical, and keeps the baselines valid. Deeper lists were slower and not better (200 costs about +30 ms p50 and +70 ms p95 in rerank). 64 is worse. Depth 80 covers the MCP maximum `limit` of 50 with headroom. The test split was not used to choose.

Trade-off: a default `limit` 10 search now fetches 80 instead of 64 candidates per signal (a little more work); a `limit` 50 search fetches 80 instead of 200 (less work). Filtered searches are fixed at what a filtered `limit` 20 always fetched (640 text candidates); a filtered `limit` 50 search now fetches fewer candidates than before, which can return fewer than 50 results when filters discard most of them.

## Limit stability, measured on the real snapshots

Queries whose top-10 differ across `limit` 10, 20 and 50 through `eidx mcp serve` (all three limits compared pairwise; main set n=393, supplementary n=120):

| Config | Set | Before | After |
| --- | --- | --- | --- |
| lexical | main | 147 | 0 |
| lexical | supplementary | 29 | 0 |
| semantic | main | 152 | 0 |
| semantic | supplementary | 32 | 0 |
| rerank | main | 152 | 0 |
| rerank | supplementary | 32 | 0 |

Before, pairwise differing queries on the main set: lexical 56 / 147 / 130 (10v20 / 10v50 / 20v50), semantic 81 / 151 / 127, rerank 82 / 152 / 126.

## Gates (all six `CHECK PASS`, exit 0)

`run_eval.py --split all --check` against `baseline.json` for lexical, semantic and rerank, and against `baseline_extra.json` (supplementary queries and equivalents) for the same three. No baseline, answer key or equivalents file was edited.

## Latency

`limit` 20 search through MCP, one run per binary on one machine, p50 / p95 ms, main set. These are single runs on a busy machine; limit 20 uses depth 80 before and after, so differences are noise.

| Config | Before | After |
| --- | --- | --- |
| lexical | 171 / 345 | 175 / 362 |
| semantic | 174 / 337 | 183 / 361 |
| rerank | 254 / 516 | 247 / 416 |

## Tests

`tests/limit_stable_ranks_e2e.rs` builds a 460-Item synthetic library with stub visual, text-embedding and reranker Adapters and checks every pair of limits (1 to 50) over nine queries in lexical, visual, semantic, semantic plus visual and rerank configs, with and without media filters. Written first: five of its seven tests failed before the fix.
