# Hill Climb #6 — Vague passages & screenshot tie-breaking (negative-result ledger)

Aggregates only. No query text, filenames, paths, snippets, or media content leave the machine. Workflow: `evals/hillclimb/README.md`, ADRs 0013–0014.

**Outcome:** No production ranking code changed. Five single-variable hypotheses were tested on `--split dev`; the single `dev` winner (`win=3 loss=0` across `main` + `extra` `dev`) failed to generalize on held-out `--split test` (`-1` `main test av`, `-1` `extra test av`) and was reverted so `main` stays at its peak held-out quality (`main test = 0.762 / 0.831`, `extra test = 0.750 / 0.833`).

## Diagnostic findings (`--split dev`, aggregates only)

- **Top-10 misses (`main dev`, `n=35/47` misses in top 10):** `15` screenshot (`8` at rank 2), `11` doc (`3` at rank 2), `7` photo (`1` at rank 2), `2` av (`2` at rank 2). `extra dev`: `8/11` av misses in top 10 (`3` at rank 2).
- **Document & screenshot passage length:** `10/11` top-10 `doc` misses and `13/15` top-10 `screenshot` misses are already `<= 240` tokens, so `rerank_passage` already sends their full text to `Qwen3-Reranker-0.6B`.
- **Stopwords in passage selection:** Filtering English stopwords changed the selected 240-word window on `0` top-10 misses across both `main dev` and `extra dev`.
- **Fragmented AV rows:** `2/2` `main dev` av misses and `3/8` `extra dev` av misses had multiple short (`< 160` word) `interpretations` rows evaluated in isolation.

## Single-variable `dev` experiments (all discarded)

| # | Hypothesis | `main dev` (`n=187`) | `extra dev` (`n=32`) | Verdict |
|---|---|---|---|---|
| 1a | Dense-matched chunk fallback when `rerank_passage` word overlap is `0` | `0.749 / 0.816` (`win=0 loss=0`) | `0.656 / 0.746` (`win=0 loss=0`) | **Discard** (nearly all top-10 misses are `<= 240` words) |
| 1 | Join multi-row interpretations before 240-word windowing | `0.749 / 0.816` (`win=2 loss=1`) | `0.688 / 0.761` (`+0.031 / +0.016`, `win=1 loss=0`) | Superseded by #5 |
| 2 | Prepend `File: <relative_path>\n` to Stage-1 rerank passage | `0.743 / 0.812` (`mod:doc -0.015`, `win=2 loss=6`) | `0.656 / 0.743` (`win=0 loss=1`) | **Discard** (non-target paths distracted `0.6B`) |
| 3a | Run `2B-VL` (384 px) tie-break (`0.70*tp + 0.30*vl`) when `>= 2` visual slots saturate (`tp >= 0.75`) | `0.749 / 0.817` (`win=1 loss=0`, `mod:screenshot p50 +193 ms`) | `0.656 / 0.746` (`win=0 loss=0`) | **Discard** (`+193 ms` for `0` hit@1 gain) |
| 4 | Increase `RERANK_MODEL_WEIGHT` `0.80 -> 0.92` | `0.738 / 0.811` (`mod:doc -0.031`, `win=2 loss=3`) | `0.656 / 0.751` (`win=1 loss=0`) | **Discard** (prior stabilizes short/noisy docs) |
| 5 | Join multi-row interpretations + expand Stage-1 window `240 -> 320` words (step `220`) | `0.754 / 0.820` (`mod:av +0.100`, `win=2 loss=0`) | `0.688 / 0.761` (`+0.031 / +0.016`, `win=1 loss=0`) | **Frozen finalist -> tested once on held-out `test`** |

## Held-out evaluation of finalist (#5) — reverted

All 6 `--split all --check` gates exited `CHECK PASS`, but held-out `test` regressed symmetrically to `dev`:

- `main test`: `all_positive hit@1 0.762 -> 0.757 (-0.005)`, `MRR@20 0.831 -> 0.829 (-0.003)`, `mod:av hit@1 1.000 -> 0.875 (-0.125, -1 query)`.
- `extra test`: `mod:av hit@1 0.750 -> 0.714 (-0.036, -1 query)`, `MRR@20 0.833 -> 0.814 (-0.020)`.

Conclusion: remaining `doc` and `screenshot` top-10 misses are capacity-limited by the `0.6B` text reranker on already-complete `<= 240`-word passages, not by passage slicing or prior weights. Reverted cleanly so held-out `test` stays at peak quality; next climb focuses on latency (Hill Climb #7).
