# Exact-duplicate pushdown in search (branch `feat/demote-exact-duplicates`)

Aggregates only. Workflow: `evals/hillclimb/README.md`. Private data: `~/.local/share/everyindex/hillclimb/`.

## Problem

Top search results were cluttered by exact copies of the same file saved in multiple places, as well as visually similar shots. Offline testing on the `dev` split and the 20 broad set queries showed:

- The Catalog contains **525 active Items** across **237 exact `content_hash` duplicate groups** (up to 8 identical copies of the same image).
- Pushing visual look-alikes (`cos >= 0.98`) to the back failed the `dev` gate (`screenshot R@10 -0.071` semantic) because distinct screenshots of the same app got pushed past rank 10.
- Pushing **exact `content_hash` duplicates** behind distinct results removed ~72% of all top-10 duplicates with zero false positives and zero thresholds.

## Change

In `src/catalog/search/mod.rs`:

- Text searches (lexical, lexical + visual, lexical + visual + semantic) fetch up to `candidate_limit`, apply media and Decision filters, then run a single pass (`demote_exact_duplicate_files`) before truncating to `limit`.
- Any later Item sharing a non-empty `content_hash` with an earlier *different* `item_id` moves behind distinct results while preserving relative order in both halves.
- Multiple Segments of the same `item_id` stay in place, and nothing is dropped when `limit` has room.

## Results (re-synced snapshot, release build)

### Broad set queries (`set_eval.py`, 20 queries, `SET_VARIANT=exact_dedup`)

| config | exact dups @10 / @20 / @50 | unique relevant @10 / @20 / @50 | raw relevant @10 / @20 / @50 |
| --- | --- | --- | --- |
| semantic (before) | 14 / 25 / 50 | 85 / 153 / 331 | 92 / 161 / 348 |
| semantic (after) | **0 / 0 / 0** | **90 / 165 / 352** (+5 / +12 / +21) | 90 / 165 / 352 |
| lexical (before) | 15 / 24 / 50 | 82 / 153 / 326 | 89 / 161 / 344 |
| lexical (after) | **0 / 0 / 0** | **89 / 165 / 347** (+7 / +12 / +21) | 89 / 165 / 347 |

### Known-item eval (`run_eval.py`, 393 queries, all splits)

`run_eval.py` was updated so exact byte-identical copies (`content_hash`) count as hits across all modalities whenever `--equivalents` is enabled (matching photos/screenshots; `--no-equivalents` still scores target-only).

| config | split | `hit@1` | `R@10` | `MRR@20` | gate |
| --- | --- | --- | --- | --- | --- |
| semantic | dev (n=187) | `0.604 -> 0.610` (+0.005) | `0.914 -> 0.914` | `0.715 -> 0.720` (+0.004) | **PASS** |
| semantic | test (n=181) | `0.680 -> 0.691` (+0.011) | `0.961 -> 0.961` | `0.775 -> 0.782` (+0.007) | **PASS** |
| lexical | dev (n=187) | `0.433 -> 0.444` (+0.011) | `0.711 -> 0.722` (+0.011) | `0.533 -> 0.542` (+0.009) | **PASS** |
| lexical | test (n=181) | `0.558 -> 0.569` (+0.011) | `0.740 -> 0.740` | `0.620 -> 0.627` (+0.007) | **PASS** |

- Every modality in both configs moved up or stayed flat (zero regressions).
- `evals/hillclimb/baseline.json` was regenerated from these runs.
