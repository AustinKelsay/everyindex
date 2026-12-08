# Semantic-by-default hill climb (branch `hillclimb/semantic-default`)

Aggregates only. Workflow: `evals/hillclimb/README.md`. Private data: `~/.local/share/everyindex/hillclimb/` (`climb3/` for this climb).

## Goal

Make `--semantic` safe to turn on by default. Across all private queries it already beats lexical on documents, audio/video and negatives. What blocks the default is screenshots and photos, where it costs a little. This climb also tests item-type-aware fusion: when the dense top hit is a confident document, image Items shouldn't outrank it on topic alone.

- **Objective:** private dev `MRR@20` (semantic config), and closing the screenshot and photo gap to lexical.
- **Constraints:** the keep rule (no modality `R@10` drop beyond 0.02, audio/video at most one query; `neg_fp` does not rise), and no loss on the synthetic `semantic` key (`evals/answer_key_semantic.json`).
- **Held out:** the private `test` split, run once per finalist.
- **Commands:** `climb3/sweep.sh NAME "ENV=.."` runs private dev (semantic config) and the committed synthetic semantic key. Knobs are `EIDX_X_*` environment variables on an uncommitted build of `fuse_dense`. `EIDX_X_DUMP` writes per-query dense ids and cosines, used for the diagnosis below.

## Starting point: semantic vs lexical (v0.2.1 code, MRR@20)

| split | all | doc | screenshot | photo | av | neg_fp |
| --- | --- | --- | --- | --- | --- | --- |
| dev | 0.512 → 0.694 | 0.261 → 0.710 | 0.594 → 0.649 | 0.774 → 0.774 | 0.209 → 0.400 | 1.000 → 0.077 |
| test | 0.588 → 0.730 | 0.342 → 0.777 | 0.700 → 0.634 | 0.782 → 0.767 | 0.510 → 0.750 | 1.000 → 0.167 |
| all | 0.549 → 0.712 | 0.302 → 0.743 | 0.646 → 0.642 | 0.778 → 0.770 | 0.343 → 0.556 | 1.000 → 0.120 |

By rank on all positives, semantic wins 118 queries, loses 40, and ties 210. The cost is screenshots on test (−0.066 MRR, −0.074 Hit@1) and photos (−0.008 MRR overall, `R@10` −0.018 = 2 queries, both emptied by the no-match cutoff).

## Diagnosis (private dev, counts only)

On dev, semantic ranks the correct Item worse than lexical on 17 positives:
- **Screenshots (14):** other images moved above the target on 13 of them; 6 lost Hit@1.
- **Documents:** 2.
- **Photos:** 1 (the no-match cutoff emptied the results).

The dense dump shows why the screenshots lose. Their dense cosines sit within 0.00–0.01 of each other: screenshots of the same app share most of their OCR text. With RRF k=10 and weight 1.5, a dense rank step of one is worth more than a base rank step, so meaningless cosine order overrode the lexical + visual order.

## Experiments (private dev, deltas vs `x00` = shipped v0.2.1)

Synthetic `semantic` was 3/12 Hit@1 and 4/12 Recall@5 for every config measured (x00, t02, t04, d02, c02). The controls stayed at 100% with 0 false positives.

| id | change | MRR all | doc | screenshot | photo | av | R@10 | neg_fp | verdict |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| x00 | shipped | 0.694 | 0.710 | 0.649 | 0.774 | 0.400 | — | 0.077 | baseline |
| t01 | dense ties: rank = items with cosine > own + 0.005 | +0.003 | −0.003 | +0.007 | ±0 | +0.033 | ±0 | ±0 | weak |
| t02 | tie width 0.01 | +0.014 | ±0 | +0.039 | ±0 | +0.033 | ±0 | ±0 | keep |
| t05 | tie width 0.015 | +0.008 | −0.005 | +0.025 | ±0 | +0.033 | ss +0.018 | ±0 | keep |
| t03 | tie width 0.02 | +0.013 | +0.017 | +0.018 | ±0 | +0.033 | doc −0.015 | ±0 | keep |
| t04 | tie width 0.03 | +0.019 | +0.018 | +0.035 | ±0 | +0.033 | ±0 | ±0 | **finalist** |
| t06 | tie width 0.04 | +0.021 | +0.033 | +0.026 | ±0 | +0.033 | doc +0.015 | ±0 | keep |
| t07 | tie width 0.05 | +0.019 | +0.033 | +0.019 | ±0 | +0.033 | doc +0.015 | ±0 | keep |
| w01 | image dense weight 1.0 (docs stay 1.5) | +0.002 | +0.010 | +0.005 | −0.009 | ±0 | ±0 | ±0 | drop |
| w02 | image dense weight 0.5 | −0.009 | +0.028 | −0.054 | −0.009 | ±0 | ±0 | ±0 | drop |
| w03 | image dense weight 0 | −0.041 | +0.028 | −0.160 | −0.009 | ±0 | ss −0.036 | ±0 | drop |
| n01 | images need cosine ≥ 0.65 for a dense boost | −0.014 | +0.028 | −0.080 | ±0 | ±0 | ss −0.036 | ±0 | drop |
| n02 | images need cosine ≥ 0.70 | −0.028 | +0.028 | −0.124 | ±0 | ±0 | ss −0.036 | ±0 | drop |
| d01 | type-aware guard: dense top is a document with cosine ≥ 0.55 → images get no dense boost | +0.006 | +0.028 | −0.012 | ±0 | ±0 | ±0 | ±0 | weak |
| d02 | guard at 0.65 | +0.008 | +0.028 | −0.005 | ±0 | ±0 | ±0 | ±0 | weak |
| d03 | guard at 0.70 | +0.007 | +0.020 | +0.001 | ±0 | ±0 | ±0 | ±0 | weak |
| c01 | tie 0.01 + guard 0.65 | +0.019 | +0.028 | +0.024 | ±0 | +0.033 | ±0 | ±0 | keep |
| c02 | tie 0.03 + guard 0.65 | +0.027 | +0.058 | +0.018 | ±0 | +0.033 | doc +0.015 | ±0 | keep |
| c03 | tie 0.03 + guard 0.70 | +0.029 | +0.050 | +0.032 | ±0 | +0.033 | doc +0.015 | ±0 | **finalist** |

Screenshots need the dense boost. Weakening it (w, n rows) hurts them, which is the opposite of what the "images cost" story suggested. What hurts is the noisy order among near-equal cosines. The type-aware guard helps documents and costs screenshots a little on its own.

## Held-out results (private test, each finalist run once)

| config | MRR all | doc | screenshot | photo | av | R@10 | neg_fp | wins / losses vs x00 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| x00 shipped | 0.730 | 0.777 | 0.634 | 0.767 | 0.750 | — | 0.167 | — |
| t04 tie 0.03 | 0.729 (−0.001) | 0.768 (−0.009) | 0.655 (+0.021) | 0.767 | 0.667 (−0.083, one query) | ±0 | ±0 | 19 / 14 |
| c03 tie 0.03 + guard 0.70 | 0.730 (+0.000) | 0.784 (+0.007) | 0.639 (+0.005) | 0.767 | 0.667 (−0.083, one query) | ±0 | ±0 | 20 / 14 |

On test, both finalists still trail lexical on screenshots: −0.045 MRR (t04) and −0.061 (c03).

## Decision

- **Ship nothing.** The dev gains (+0.019 to +0.029 MRR) did not hold on test: overall MRR is flat for both finalists. t04's screenshot gain (+0.021) is about one query's worth, and it is offset by documents and one audio/video query. A fusion change that moves the private gate this little isn't worth its complexity.
- **Reject image down-weighting and per-image cosine floors.** They hurt screenshots on dev.
- **Type-aware guard: not proven.** It helps documents on dev (+0.020 to +0.028), but alone it does not beat x00 overall, and combined with ties (c03) test is flat. The synthetic `semantic` key didn't move either.
- **The screenshot gap is mostly noise between splits.** Semantic minus lexical screenshot MRR is +0.056 on dev and −0.066 on test (n = 56 and 54), and −0.004 across all 110. No fusion change found here moves test the way it moves dev. Whether `--semantic` should be on by default is therefore a product call: it is roughly neutral on screenshots and photos and much better everywhere else. It needs Ollama and a 0.6B model, and it falls back to lexical + visual when the backend is down.
- **Leads for a later climb:**
  - Photo `R@10` loses 2 queries to the no-match cutoff (visual cosine < 0.21 with no confident dense match).
  - Screenshot near-duplicates could be grouped as one result rather than re-ranked.
  - Human-written queries (in progress) would give a second, less model-shaped judge of the screenshot gap.
