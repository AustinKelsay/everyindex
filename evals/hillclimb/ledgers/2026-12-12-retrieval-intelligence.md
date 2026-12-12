# Hill Climb #4 — Retrieval intelligence, latency, and confidence calibration (`feat/hc4-retrieval-intelligence`)

Aggregates only. No query text, filenames, paths, snippets, or media content leave the machine. Workflow: `evals/hillclimb/README.md`, ADRs 0012–0015.

## Diagnostic findings (`--split dev`)

- **Candidate recall vs ranking (`main dev`, `rerank`, `n=187` positive):** 72% of misses (`34/47`) were already inside top-10 fused candidates; `7/47` sat in ranks 11–20 and `6/47` outside top 20.
  - `style:vague_paraphrase` (`n=21`): `hit@1=0.667, R@5=0.810, R@10=0.905, MRR@20=0.739` (`5/7` misses in top 10).
  - `style:partial_memory` (`n=47`): `hit@1=0.723, R@5=0.894, R@10=0.915, MRR@20=0.803` (`9/13` misses in top 10).
- **Screenshot understanding (`mod:screenshot`, `n=56`):**
  - `style:visual_description` (`n=12`): `lex 0.750 → sem 0.833 → rerank 1.000`.
  - OCR-word overlap (`>=40%` query words in OCR, `n=41`): `lex 0.659 → sem 0.659 → rerank 0.707` (`R@10=0.976`).
  - Low-OCR-overlap / paraphrase (`<40%` in OCR, `n=15`): `lex 0.333 → sem 0.600 → rerank 0.667` (`R@10=0.933`).
- **Confidence calibration:** Pre-rerank cutoffs marked `12/187` `main dev` positives (`9` of which were `#1` hits) and `3/32` `extra dev` positives (`1` `#1` hit) as `confident: false`, while `4/30` `extra dev` negatives were falsely marked `confident: true`.
- **Natural-language time & place coverage gap:** The pinned snapshot populates `items.modified_ns` (`6,585/6,585`) but has `0` `media_facts` rows and no EXIF capture-date, GPS, or place columns in the Catalog schema. Only `23/187` `main dev` queries carry time cues (`hit@1=0.739`) and `2/187` carry capitalized place cues. Dedicated schema metadata + synthetic boundary/missing-metadata test cases are deferred to a follow-up.
- **Latency bottlenecks:** Clipstral re-parsed its 16 MB `tokenizer.json` from disk on every `embed_text` call (`384.8 ms → 10.1 ms` cached, bit-exact); SQLite FTS5 evaluated `snippet()` across all OR-matched rows before `LIMIT 80` (`OR p95: 293.8 ms → 9.6 ms` without it); Stage-2 `2B-VL` scored `177` visual slots across `main` + `extra` `dev` that had already cleared `text_prob >= 0.75` with `0` cases where `vl_prob > text_prob`.

## Kept changes (single-variable `dev` experiments)

1. **Cached Clipstral tokenizer** (`helpers/clipstral/clipstral_embed.py`): load `tokenizer.json` once per worker (`384.8 ms → 10.1 ms`, `max_abs_diff = 0.00e+00`). `main dev semantic` `p50: 611 ms → 101 ms` (`win=0 loss=0 tie=187`).
2. **Post-LIMIT FTS5 excerpt extraction** (`src/catalog/search/lexical.rs`): rank and `LIMIT` in a CTE first, then build a query-centered excerpt in Rust for the surviving rows. `main dev semantic` `p50: 101 ms → 69 ms`, `p95: 462 ms → 103 ms` (`win=0 loss=0 tie=187`).
3. **Skip Stage-2 `2B-VL` on `text_prob >= 0.75` slots + MLX `async_eval`** (`src/catalog/search/rerank.rs`, `helpers/rerank/rerank.py`): eliminates 27.5% of Stage-2 image passes with zero rank changes (`main dev rerank` `p50: 1344 ms → 506 ms`, `mod:screenshot` `1532 ms → 473 ms`).
4. **Post-rerank confidence calibration** (`src/catalog/search/mod.rs`, `src/catalog/search/rerank.rs`): rescues `confident: true` when top-1 clears `top_text_prob >= 0.50` or `top_visual_prob >= 0.22`, and vetoes visual-only confidence (`exact_n == 0 && !dense_confident`) when Stage-2 ran and `max_visual_prob < 0.08 && max_text_prob < 0.10`.
   - `main dev`: `pos_unconf` `12/187 → 3/187` (`hit@1` lost: `9 → 0`), `neg_fp = 0/13 (0.000)`.
   - `main test` *(held-out)*: `pos_unconf` `6/181 → 3/181` (`hit@1` lost: `5 → 3`), `neg_fp = 0/12 (0.000)`.
   - `extra dev`: `pos_unconf` `3/32 → 2/32` (`hit@1` lost: `1 → 0`), `neg_fp` `4/30 → 3/30 (0.100)`.
   - `extra test` *(held-out)*: `pos_unconf` `4/28 → 3/28`, `neg_fp = 5/30 (0.167)`.

## Discarded `dev` experiments

- **Stage-1 top-16 candidate window (`RERANK_CANDIDATE_ITEMS: 10 → 16`):** Regressed `main dev` `hit@1` (`0.749 → 0.743`) and `MRR@20` (`0.816 → 0.812`) while adding a 3rd MLX batch. Reverted.
- **Offline rerank sweeps (Stage-1 temperature scaling, Stage-2 prior weight, visual tie-breaking on saturated OCR):** All produced more losses than wins on `dev`. Not implemented.

## Quality gate results (all 6 gates `CHECK PASS`, 0 regressions)

Host load averages were `28–43` from unrelated background processes during the final six-gate sweep.

- `main: lexical` (`n=393`, warmup `1.4 s`, `p50 = 30 ms`, `p95 = 39 ms`) — **CHECK PASS** (`+0.000` across all gated buckets)
- `main: semantic` (`n=393`, warmup `0.7 s`, `p50 = 52 ms`, `p95 = 60 ms`) — **CHECK PASS** (`+0.000` across all gated buckets)
- `main: rerank` (`n=393`, warmup `3.2 s`, `p50 = 443 ms`, `p95 = 1258 ms`) — **CHECK PASS**
  - `dev`: `all_positive = 0.749 / 0.816` (`+0.005 / +0.004`), `mod:doc = 0.754 / 0.812`, `mod:screenshot = 0.696`, `mod:photo = 0.804`, `mod:av = 0.700`, `neg_fp = 0.000`
  - `test`: **bit-identical** (`all_positive = 0.762 / 0.831`, `mod:doc = 0.800`, `mod:screenshot = 0.741`, `mod:photo = 0.704`, `mod:av = 1.000`, `neg_fp = 0.000`)
- `extra: lexical` (`n=120`, warmup `1.4 s`, `p50 = 48 ms`, `p95 = 100 ms`) — **CHECK PASS** (`+0.000`)
- `extra: semantic` (`n=120`, `p50` sub-100 ms) — **CHECK PASS** (`+0.000`)
- `extra: rerank` (`n=120`, warmup `5.8 s`, `p50 = 484 ms`, `p95 = 772 ms`) — **CHECK PASS** (`dev = 0.656 / 0.746`, `neg_fp = 0.133 → 0.100`; `test = 0.750 / 0.833`, `R@10 = 1.000`, `neg_fp = 0.167`)
