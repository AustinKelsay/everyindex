# Parallel query embeddings

Aggregates only. Workflow: `evals/hillclimb/README.md`. This is a latency experiment; ranking and fusion are unchanged. The visual and text query interpreters run concurrently when both are in scope. SQLite searches remain on the calling thread, visual errors still fail the search, and text embedding failures still fall back to lexical plus visual.

## Full-set gates

The fixed 393-query set, including both dev and test splits, was run once for lexical and twice for semantic against the committed baseline. Each run printed `CHECK PASS`; all displayed gated ranking metrics matched the baseline. These aggregate checks do not establish byte-identical individual results. The baseline was not regenerated.

Positive-query p50 / p95 in milliseconds (baseline contains split-level values):

| Config | Split | Baseline | Parallel run 1 | Parallel run 2 |
| --- | --- | --- | --- | --- |
| lexical | dev | 194.8 / 466.0 | 184 / 355 | — |
| lexical | test | 195.7 / 483.8 | 184 / 376 | — |
| semantic | dev | 283.6 / 859.6 | 212 / 391 | 300 / 752 |
| semantic | test | 288.4 / 794.1 | 215 / 416 | 336 / 841 |

Full-set positive p50 / p95: lexical 184 / 375 ms; semantic 212 / 403 ms and 318 / 784 ms. The large difference between semantic runs, and the faster lexical run relative to baseline, make the latency effect inconclusive without controlled repeated measurements. The test split was viewed once for lexical and twice for semantic.

## Controlled A/B

To settle the noise, `main` (A) and this branch (B) release binaries ran the semantic config on the dev split, alternating A, B four times on an otherwise idle machine. Round 0 is a warm-up (Clipstral helper and Ollama load) and is excluded.

| Round | A p50 / p95 / mean | B p50 / p95 / mean |
| --- | --- | --- |
| 1 | 225 / 464 / 266 | 192 / 358 / 228 |
| 2 | 211 / 392 / 246 | 189 / 352 / 224 |
| 3 | 207 / 379 / 241 | 187 / 354 / 221 |

B is faster in every round: about −25 ms p50 (−12%), −57 ms p95 (−14%) and −27 ms mean (−11%). Hit@1 was 114/200 in all eight runs. Overlap can hide at most the shorter of the two calls, so the gain is well below the 281→194 ms gap between semantic and lexical.

## Review follow-ups

- If the text embedder panics while the visual embedder returns an error, the visual error is returned (as before) instead of the panic propagating.
- Known trade-off: a visual error is now reported only after the concurrent text call returns, so if the visual helper fails while Ollama hangs, the error arrives after Ollama's timeout instead of at once.
- `visual_and_text_query_embeddings_run_concurrently_and_keep_error_precedence` (tests/semantic_search_e2e.rs) proves the calls overlap (the visual fake answers only once the text call has started) and covers the error precedence and the semantic fallback. It fails on `main`.

## Other checks

`cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test` passed (177 passed, 2 ignored). The eval semantic integration test needed the same `eval` feature gate as the other eval tests for default-feature checks to compile. The quick offline `eidx-eval run --no-baseline` evaluated 17/23 queries, with Hit@1 and R@5 100% and 0/3 negative false positives; p50 / p95 was 0.09 / 0.37 ms. It skips visual and semantic embedding and therefore does not measure this change.
