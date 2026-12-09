# Audio/video transcript recall

Aggregates only. Workflow: `evals/hillclimb/README.md` and ADR 0013. The fixed Answer key has SHA-256 `53e614c0d5915bd986feedbed242fba542bb019a85a0eeef3bf0e9f0729544bf`. Dev has 200 queries: 187 positives (65 document, 56 screenshot, 56 photo, 10 audio/video) and 13 negatives. Near-duplicates count as hits under the existing labels. All six candidate runs used dev only, serially; no other heavy work ran alongside them. Selection was frozen before the phase-2 all-split gate.

## Problem and diagnosis

Five of ten semantic dev audio/video targets missed the top 20. All five had transcript coverage but no visual vectors and no strict-AND FTS hit. Content-only OR retrieved them at ranks 1–9, but fusion demoted them to row ranks 41–64: OR weight 0.5 competed with visual weight 1.0. Their best dense cosines were 0.469–0.527, below the 0.55 confidence gate. A transcript-OR-weight counterfactual recovered all five at ranks 1–15; this was a dev-only simulation, not the final gate. No transcription, chunking, embedding, or snapshot change is part of this fix.

## Dev experiments

Cells are **hit@1 / R@10 / MRR@20**; negative cells are **neg_fp**. Baseline rows are the committed aggregate baseline before this change. Each experiment ran once in each shipped configuration against its specified fixed snapshot, using the real visual helper and (for semantic) local Ollama. Every dev run had zero search errors.

- **a:** OR weight 1.0 for any matched transcript Interpretation; other OR hits stay at 0.5.
- **b:** OR weight 1.0 globally.
- **c:** OR weight 1.0 for a matched transcript only when its `(item_id, segment_id)` has no visual hit among the fusion candidates; all other OR hits stay at 0.5.

| Variant | Config | Overall | Doc | Screenshot | Photo | AV | Negative |
| --- | --- | --- | --- | --- | --- | --- | --- |
| baseline | lexical | 0.4439 / 0.7219 / 0.5417 | 0.2308 / 0.4462 / 0.2773 | 0.5714 / 0.9286 / 0.7123 | 0.6071 / 0.9286 / 0.7390 | 0.2000 / 0.2000 / 0.2000 | fp 1.0000 |
| baseline | semantic | 0.6096 / 0.9144 / 0.7196 | 0.6154 / 0.9231 / 0.7096 | 0.6429 / 0.9643 / 0.7600 | 0.6071 / 0.9286 / 0.7390 | 0.4000 / 0.5000 / 0.4500 | fp 0.0769 |
| a | lexical | 0.4385 / 0.7487 / 0.5460 | 0.2308 / 0.4308 / 0.2718 | 0.5357 / 0.9286 / 0.6883 | 0.6071 / 0.9286 / 0.7344 | 0.3000 / 0.8000 / 0.4767 | fp 1.0000 |
| a | semantic | 0.6150 / 0.9305 / 0.7296 | 0.6154 / 0.9231 / 0.7104 | 0.6429 / 0.9643 / 0.7629 | 0.6071 / 0.9286 / 0.7344 | 0.5000 / 0.8000 / 0.6400 | fp 0.0769 |
| b | lexical | 0.3636 / 0.8877 / 0.5356 | 0.2615 / 0.8000 / 0.4064 | 0.5893 / 0.9821 / 0.7195 | 0.2679 / 0.9107 / 0.5209 | 0.3000 / 0.8000 / 0.4286 | fp 1.0000 |
| b | semantic | 0.5187 / 0.9358 / 0.6731 | 0.6308 / 0.9538 / 0.7333 | 0.6250 / 0.9643 / 0.7601 | 0.2857 / 0.9107 / 0.5268 | 0.5000 / 0.8000 / 0.6136 | fp 0.0769 |
| c | lexical | 0.4492 / 0.7487 / 0.5526 | 0.2308 / 0.4308 / 0.2718 | 0.5714 / 0.9286 / 0.7094 | 0.6071 / 0.9286 / 0.7344 | 0.3000 / 0.8000 / 0.4817 | fp 1.0000 |
| c | semantic | 0.6150 / 0.9305 / 0.7287 | 0.6154 / 0.9231 / 0.7104 | 0.6429 / 0.9643 / 0.7600 | 0.6071 / 0.9286 / 0.7344 | 0.5000 / 0.8000 / 0.6400 | fp 0.0769 |

## Dev selection

Choose **c**, with named constant `TRANSCRIPT_ONLY_OR_WEIGHT = 1.0`. Both overall hit@1 and MRR improve in both shipped configurations. Audio/video MRR and R@10 improve, negative false positives are unchanged, and the largest per-modality R@10 loss is one lexical document query (0.0154, below 0.02).

Variant a loses two lexical screenshot top-1 results to videos with visual vectors, offsetting its one audio/video top-1 gain. Variant c retains the existing partial-match discount when that exact Item/Segment already has a visual vote, restoring those two screenshot results. Variant b is not within noise of a: it sharply lowers photo hit@1 and MRR in both configurations, so the generic rule is rejected. Three variants were evaluated; no further tuning is permitted against test.

The implementation checks visual candidates, not stored vector coverage: a transcript with no visual vote for this query gets equal OR weight even if some vector exists elsewhere on its Item. The strict-AND weight, visual weight, dense gate, and no-match policy remain at their existing values.

## Public-interface regressions

`Catalog::search` is exercised with synthetic audio/video, fake speech/OCR/visual Interpreters, and real Catalog Sync:

- `partial_transcript_match_is_not_crowded_out_by_weak_visual_only_hits` fails with main's weights: `left: "visual"` / `right: "transcript"`; it passes with c.
- `partial_transcript_with_visual_support_keeps_the_partial_match_discount` fails under a: `left: Video` / `right: Image`; it passes with c.

The two expected red runs each reported `test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 6 filtered out; finished in 0.28s` (main weights) and `test result: FAILED. 0 passed; 1 failed; 0 ignored; 0 measured; 7 filtered out; finished in 0.42s` (unguarded transcript boost), respectively. Both regressions then passed together (2 passed, 0 failed).

## Verification and final gate

Before the final gate, `cargo fmt --check`, `cargo check --bin eidx --no-default-features`, `cargo clippy --all-targets --all-features -- -D warnings`, rustdoc with `RUSTDOCFLAGS="-D warnings"` (`cargo doc --no-deps --all-features --lib`), Python compilation for the helpers/eval scripts, both guide JavaScript syntax checks, and all repository shell syntax checks passed. `cargo test --all-features` passed: **261 passed, 0 failed, 7 ignored**, across 31 suite summaries (including doctests). No required stage was killed or skipped; the test suite's seven ignored tests retain their existing ignore annotations.

The lexical all-split gate ran **once** (393 queries, 94.8 seconds, zero search errors) and failed. Failure lines, verbatim:

```text
  dev   mod:doc          R@10    0.446 -> 0.431 (-0.015) REGRESSION
  test  all_positive     hit@1   0.569 -> 0.552 (-0.017) REGRESSION
  test  mod:doc          hit@1   0.323 -> 0.308 (-0.015) REGRESSION
  test  mod:doc          R@10    0.385 -> 0.369 (-0.015) REGRESSION
  test  mod:photo        hit@1   0.685 -> 0.648 (-0.037) REGRESSION
  test  mod:photo        MRR@20  0.776 -> 0.754 (-0.023) REGRESSION
CHECK FAIL: 6 regression(s)
```

Test-split deltas against the pre-change committed baseline follow. Cells are **Δhit@1 / ΔR@10 / ΔMRR@20**; negative is **Δneg_fp**. Test has 181 positives (65 document, 54 screenshot, 54 photo, 8 audio/video) and 12 negatives.

| Config | Overall | Doc | Screenshot | Photo | AV | Negative |
| --- | --- | --- | --- | --- | --- | --- |
| lexical | -0.0166 / +0.0056 / -0.0043 | -0.0154 / -0.0154 / -0.0081 | +0.0000 / +0.0000 / +0.0000 | -0.0371 / -0.0185 / -0.0227 | +0.0000 / +0.3750 / +0.1214 | +0.0000 |

**STOP:** no changes were made in response to test results. The semantic all-split gate was **not run** after the lexical failure. The baseline was **not regenerated** and the candidate was **not committed**, following the instruction to stop on a failed final gate. The checkout remains on `fix/av-transcript-recall` with the implementation, tests, and this aggregate Ledger available for review. There was no push, PR, or merge. The lexical test split was viewed once in phase 2; semantic test was not viewed in phase 2. The dev winner is rejected for shipment by this final gate.

## Semantic gate and outcome

With the variant frozen, the orchestrator ran the semantic all-split gate once, because semantic is the default search mode. It printed `CHECK PASS`. Hit@1 / R@10 / MRR@20, baseline → c:

| Split | Bucket | Baseline | c |
| --- | --- | --- | --- |
| test | all positives (181) | 0.691 / 0.961 / 0.782 | 0.685 / 0.961 / 0.780 |
| test | photo (54) | 0.685 / 0.944 / 0.779 | 0.667 / 0.926 / 0.762 |
| test | av (8) | 0.875 / 0.875 / 0.875 | 0.875 / 1.000 / 0.938 |
| test | doc, screenshot | unchanged within ±0.001 | |

**Not shipped.** The lexical gate failed. On test, both configs lose one photo query at hit@1 to a transcript-only match, and overall hit@1 drops slightly in both (−0.006 semantic, −0.017 lexical). The dev gain rests on 10 audio/video queries. The code change and its two tests were discarded; this ledger records the negative result.

Takeaways for the next climb:
- These audio/video targets are recalled by the content-only OR query (ranks 1–9). They are lost in fusion, not missing from the index.
- A fusion weight can't tell a relevant transcript-only Item from a photo the user meant. A reranker that reads the candidate text (transcript, OCR, document) over the top fusion candidates is a better attack. Climb #2 (reranking) should include the OR-recalled transcript candidates in its pool and report audio/video separately.

## Privacy and cost

No private query, transcript, OCR, Item text, filename, locator, snippet, or image was printed or copied into the repository. Evaluation read the requested fixed catalogs and launched MCP through a temporary wrapper against disposable SQLite backups, because the CLI opens Catalogs with migration support. Fixed snapshots and the live Catalog were not modified. Ollama was already running and was left running. The dev runs took about 45–47 seconds each, excluding release builds.

The first lexical dev evaluation completed with a valid 200-query, zero-error Scorecard, but its shell reporting footer failed with `zsh:2: read-only variable: status`. The Scorecard and aggregate log were read afterwards; that evaluation was not rerun. Subsequent commands used a non-reserved variable.
