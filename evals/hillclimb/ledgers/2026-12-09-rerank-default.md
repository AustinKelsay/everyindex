# Reranking on by default (branch `search/rerank-default`)

Aggregates only. Follows `2026-12-09-rerank.md`; implementation commits `f8f2b40` (default, no-download, no retry storm) and `017693e` (OCR-rich images). The Baseline's recorded `git_sha` is `017693e`, the HEAD during the gate runs.

## Goal

Meet the three ADR 0014 preconditions for making the local Reranker the default: no first-search download, no retry storm on machines that cannot run it, and a gain that holds up. Also test whether reranking OCR-rich images (screenshots) helps, on dev only, before the one held-out gate.

## Eval design

- Same fixed snapshot lineage, queries and equivalents fingerprint as the committed Baseline. Disposable SQLite backups of the semantic and lexical snapshots; no live Catalog or Source writes. Dev: 200 queries (187 positives, 13 negatives). Test: 193 (181 positives, 12 negatives). Only local models saw private content; the agent saw aggregates.
- Release build; real model (`mlx-community/Qwen3-Reranker-0.6B-4bit` at the pinned revision) fetched once with the new `eidx fetch-rerank-model`, then reused from the Hugging Face cache.
- Screenshot variants were chosen on **dev only**. The held-out split was evaluated once, for the winner (the three gate runs below). A harness bug (a local variable in `run_eval.py` named `check` shadowed the `check()` function) crashed the in-process gate after the rerank run had written its result file; the same result file was then gated with `--check-result`. No second held-out run.
- A temporary env var selected the variant during the dev runs; only the winning constant was committed.

## Screenshot variants (dev)

Which images may take part in the fused top-five rerank. Each cell is hit@1 / R@10 / MRR@20; n in brackets.

OCR length facts behind the threshold (stored OCR characters, dev targets): photo targets (n=56) median 0, max 59; screenshot targets (n=56) min 79, 10th percentile 156, median 433. Library images with at least 100 OCR characters: 1,155 of 5,278 Apple Photos images, 265 of 317 local-folder images.

| Bucket | none (v0.2.4) | (b) non-Photos Source images | (a) OCR >= 100 chars, experiment | (a) OCR >= 100, committed run |
| --- | --- | --- | --- | --- |
| all_positive [187] | 0.6364 / 0.9251 / 0.7427 | 0.6417 / 0.9305 / 0.7498 | 0.6738 / 0.9358 / 0.7726 | 0.6684 / 0.9358 / 0.7691 |
| doc [65] | 0.6769 / 0.9231 / 0.7575 | 0.6615 / 0.9231 / 0.7511 | 0.7231 / 0.9231 / 0.7891 | 0.7077 / 0.9231 / 0.7788 |
| screenshot [56] | 0.6429 / 0.9643 / 0.7600 | 0.6786 / 0.9643 / 0.7853 | 0.6786 / 0.9643 / 0.7823 | 0.6786 / 0.9643 / 0.7823 |
| photo [56] | 0.6071 / 0.9286 / 0.7390 | 0.6071 / 0.9286 / 0.7390 | 0.6071 / 0.9286 / 0.7390 | 0.6071 / 0.9286 / 0.7390 |
| av [10] | 0.5000 / 0.7000 / 0.5700 | 0.5000 / 0.8000 / 0.6033 | 0.7000 / 0.9000 / 0.8000 | 0.7000 / 0.9000 / 0.8000 |

neg_fp is 0.0769 in every column (13 negatives). Semantic without reranking on the same dev run: all 0.6096 / 0.9144 / 0.7196, screenshot 0.6429 / 0.9643 / 0.7600.

Per-query vs "none" (positives): (a) 9 wins / 1 loss / 177 ties; (b) 5 wins / 2 losses / 180 ties. The committed-code re-run differs from the experiment run on one document query (quantised scores vary slightly with batch composition); screenshot, photo and audio/video cells are identical.

Verdict: **(a) OCR >= 100 characters wins.** It raises dev screenshot hit@1 by +0.036, leaves photos exactly unchanged, and is simpler than (b), which needs a Source-kind lookup and lost a document query. N = 100 sits above the photo OCR maximum (59) and below the screenshot 10th percentile with margin. Documents and audio/video also rose, because OCR-rich images in the top five no longer pin their positions against text slots. Keep rule satisfied: dev MRR@20 up, no modality R@10 down, neg_fp unchanged.

## Gates (all splits, once)

Release build, disposable copies. Gate lines verbatim, in order (rerank vs `rerank` Baseline before regeneration; semantic vs `semantic`; lexical vs `lexical`; the last two run with `--no-rerank`):

```text
CHECK PASS
CHECK PASS
CHECK PASS
```

All three runs: 0 search errors.

Held-out split, same-code deltas vs the semantic (no rerank) run. Cells are hit@1 / R@10 / MRR@20.

| Test bucket | n | Semantic | Rerank | Delta |
| --- | ---: | --- | --- | --- |
| all_positive | 181 | 0.6906 / 0.9613 / 0.7825 | 0.7293 / 0.9669 / 0.8106 | +0.0387 / +0.0055 / +0.0281 |
| doc | 65 | 0.6615 / 0.9692 / 0.7693 | 0.7385 / 0.9692 / 0.8226 | +0.0769 / +0.0000 / +0.0533 |
| screenshot | 54 | 0.7037 / 0.9815 / 0.7883 | 0.7222 / 0.9815 / 0.8000 | +0.0185 / +0.0000 / +0.0117 |
| photo | 54 | 0.6852 / 0.9444 / 0.7788 | 0.6852 / 0.9444 / 0.7788 | +0.0000 / +0.0000 / +0.0000 |
| av | 8 | 0.8750 / 0.8750 / 0.8750 | 1.0000 / 1.0000 / 1.0000 | +0.1250 / +0.1250 / +0.1250 |

Test neg_fp 0.1667 -> 0.1667 (12 negatives). Confidence changed on **0 of 393** queries. Positive rank wins/losses/ties vs semantic: dev **18/2/167**, test **13/2/166**, all **31/4/333** (previous opt-in rerank: 17/0/351). The screenshot and audio/video gains on test are one query each; the document gain is five.

## Costs

Warm paired added latency (per-query rerank minus semantic, nearest-rank percentile), dev split, back-to-back sequential runs, two repeats: **61 / 106 ms** and **48 / 89 ms** p50 / p95 (semantic p50 178-192 ms). The previous opt-in measurement was 34 / 97 ms: the increase is the OCR-rich image slots now reaching the model, which previously skipped most screenshot and photo queries.

The all-split gate runs measured paired added 172 / 381 ms, but they ran while another agent loaded the machine with local-model work (load average 7-9, against 5.9-7 for the back-to-back runs), and the semantic and rerank runs were minutes apart. They are not used. The regenerated `rerank` Baseline entry carries those loaded latencies; the gate ignores latency. Cold startup and the one-time 335 MB download are not in these numbers and never happen inside a search.

## Verification

- On the final tree: `cargo fmt --all -- --check`, `cargo check --bin eidx --no-default-features`, `cargo clippy --all-targets --all-features -- -D warnings`, warning-denied library docs, Python compilation, both guide JavaScript syntax checks and all shell syntax checks: pass. `cargo test --all-features`: **295 passed, 0 failed, 8 ignored** (v0.2.4 baseline 283/0/8).
- Tests that fail before the change (`tests/rerank_default_cli_e2e.rs`: 5 of 5 failed against v0.2.4 sources; `tests/rerank_helper_and_cli.rs` startup, platform and availability tests; `images_with_enough_ocr_text_are_reranked_and_photos_keep_their_position`).
- Direct real-model smoke through the ignored test `real_local_reranker_prefers_a_relevant_document` after `eidx fetch-rerank-model`: pass, with the helper loading from the cache with `local_files_only`.
- Snapshots were only read; the disposable copies were deleted afterwards.

## Decision

Reranking is on by default. Search never downloads the model, a platform or helper that cannot run it costs one failed attempt per process, and the screenshot rule is `OCR >= 100 characters`. Only `rerank` was regenerated with:

```sh
python3 evals/hillclimb/run_eval.py --write-baseline evals/hillclimb/baseline.json --merge --from rerank=RESULT.json
```

Writer output: `kept configs: lexical, semantic`, `wrote evals/hillclimb/baseline.json (rerank)`. The `lexical` and `semantic` config values are byte-identical to `main` (raw JSON substrings compared); all top-level metadata is unchanged.

## Open risks

- One Owner's Catalog; audio/video test has 8 positives, screenshots one query of gain.
- Latency grows to about +50-60 ms warm p50 because image slots now reach the model; the 120-second cold first request still exists but only runs once the model is cached.
- A first request that times out or errors disables reranking for that process (for example a long-lived MCP server started during sleep); restarting the server restores it.
- Rust and Python both pin the model revision; a test compares them.
