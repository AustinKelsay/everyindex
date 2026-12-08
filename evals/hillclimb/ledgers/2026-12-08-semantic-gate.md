# Semantic gate hill climb (branch `hillclimb/semantic-gate`)

Aggregates only. Workflow: `evals/hillclimb/README.md`. Private data: `~/.local/share/everyindex/hillclimb/` (`climb2/` for this climb).

## Goal

The synthetic `--semantic` eval (`evals/README.md`, section 8) finds 1 of 6 short paraphrases at Hit@1. The aim: recover more of them without hurting the private known-item set.

- **Objective:** synthetic `semantic` Hit@1 and MRR.
- **Constraints:** private `dev` split (semantic config) keeps the keep rule: no modality R@10 drop beyond 0.02 (av: one query), `neg_fp` does not rise. Private dev MRR may stay flat only if the change targets the synthetic gap.
- **Held out:** six new paraphrases (one more per corpus document), written and checked for word overlap before any measurement and kept out of the repo until the end; plus the private `test` split.
- **Commands:** `climb2/sweep.sh NAME "ENV=.."` runs private dev (semantic) plus the committed synthetic semantic key; knobs are `EIDX_X_*` environment variables on an uncommitted build.

## Diagnosis (default config, private dev, counts only)

Dense top-1 cosine by outcome. Bins are `<0.35 | 0.35–0.40 | 0.40–0.45 | 0.45–0.50 | 0.50–0.55 | 0.55–0.60 | 0.60–0.65 | ≥0.65`:

| bucket | dense outcome | n | top-1 cosine bins |
| --- | --- | --- | --- |
| doc | top-1 correct | 41 | 0 0 0 1 1 3 5 31 |
| doc | in top 5 | 14 | 0 0 0 0 0 0 1 13 |
| doc | miss | 10 | 0 0 0 0 0 0 1 9 |
| screenshot | top-1 correct | 24 | 0 0 0 0 0 2 4 18 |
| photo | miss | 53 | 0 1 6 23 17 5 1 0 |
| av | top-1 correct | 3 | 0 0 0 0 2 0 0 1 |
| negative | — | 13 | 1 3 5 2 2 0 0 0 |

On the private set, correct documents sit almost entirely above the 0.55 gate, while photos and negatives fill 0.40–0.55, so the absolute gate is well placed there. In the synthetic corpus the six paraphrases score 0.46–0.61 (head entry plus chunks). The two near the gate (0.52, 0.54) stand clear of the runner-up by 0.15–0.18, but private photos and negatives in 0.40–0.55 rarely do (largest gap 0.08–0.12, one negative).

## Experiments

Private dev deltas are against `g00` (shipped config, identical to `baseline.json` dev). Synthetic is the committed `semantic` category (n=6).

| id | change | dev MRR | dev R@10 doc/ss/photo/av | dev neg_fp | synthetic semantic Hit@1 / R@5 | verdict |
| --- | --- | --- | --- | --- | --- | --- |
| g00 | shipped (gate 0.55) | 0.683 | 0.923 / 0.946 / 0.911 / 0.500 | 0.077 | 1/6 / 2/6 | baseline |
| g01 | + margin rescue: top ≥ 0.40 and top − second ≥ 0.12 | +0.000 | ±0 | +0.000 | 2/6 / 3/6 | finalist |
| g02 | margin 0.10 | +0.000 | ±0 | +0.000 | 2/6 / 3/6 | tie |
| g03 | margin 0.08 | +0.000 | ±0 | +0.077 | 2/6 / 3/6 | dropped: negative FP |
| g04 | margin 0.05 | −0.005 | ±0 (photo MRR −0.018) | +0.154 | 2/6 / 3/6 | dropped |
| g05 | floor 0.35, margin 0.12 | +0.000 | ±0 | +0.000 | 2/6 / 3/6 | tie (floor unused) |
| g06 | g01 + band 0.05 | +0.000 | ±0 | +0.000 | 2/6 / 3/6 | tie |
| **g01 held out** | 6 fresh paraphrases | | | | 2/6 vs 2/6 at g00 | **rejected: no held-out gain** |
| i01 | query instruction "Given a vague description of a personal file, retrieve the file it describes" | +0.003 | doc R@10 −0.031 | +0.000 | 2/6 / 3/6 | dropped: doc R@10 |
| i02 | "Given a person's half-remembered description of a document, screenshot, photo, or recording on their computer, retrieve that item" | +0.001 | doc R@10 −0.015 | +0.000 | 1/6 / 2/6 | dropped |
| i03 | "Retrieve the personal document that matches this description" | **+0.011** | ±0 (MRR doc +0.006, ss +0.004, photo +0.024, av +0.017) | +0.000 | 1/6 / 2/6 | keeps dev rule; no synthetic gain |
| m01 | `qwen3-embedding:4b`, MRL-truncated to 1,024 dims (re-embedded copy, 7,730 chunks) | +0.011 | doc −0.015 (MRR −0.028), ss MRR +0.044 | +0.000 | 2/6 / 4/6 | finalist (p50 252 ms vs 218) |
| m02 | m01 + i03 instruction | +0.013 | doc −0.031, ss −0.018 | +0.000 | 2/6 / 4/6 | dropped: doc R@10 |

The margin rescue's only gain was one tuning query (the grocery list); it recovered nothing on the held-out paraphrases, so it is not shipped. The remaining misses have a dense top-1 that is either wrong in a defensible way (the roadmap paraphrase matches a weekly-goals screenshot) or barely ahead of the runner-up (gaps 0.03–0.04). That points at the embedding model, not the gate.

With 4B, correct documents still sit mostly above 0.60 and negatives mostly below 0.50, so the 0.55 gate carries over unchanged. Ollama 0.40 also accepts `"dimensions": 1024` on `/api/embed` for this model, so it could be wired without client-side truncation.

## Held-out results (each finalist run once)

| config | held-out synthetic semantic (n=6) Hit@1 / R@5 | private test MRR@20 | private test Hit@1 | private test R@10 doc / ss / photo / av | test neg_fp |
| --- | --- | --- | --- | --- | --- |
| g00 shipped | 2/6 / 2/6 | 0.720 | 0.591 | 0.969 / 0.944 / 0.944 / 1.000 | 0.167 |
| g01 margin rescue | 2/6 / 2/6 | — | — | — | — |
| **i03 instruction** | 2/6 / 2/6 | **0.730** | **0.613** | 0.969 / **0.963** / 0.944 / 0.875 | 0.167 |
| m01 4B | 2/6 / 2/6 | 0.715 | 0.586 | 0.954 / 0.944 / 0.907 / 1.000 | 0.167 |

The held-out synthetic set was viewed twice: once for g01, once for the finalists i03 and m01. The private test split was viewed once per finalist. On test, i03 loses one audio/video query of eight. That equals the one-query noise allowance, so `run_eval.py --check` still passes.

## Decision

- **Ship i03:** the query instruction becomes "Retrieve the personal document that matches this description". On the committed code, across the full private set, positives win 45, lose 27, and tie 296 by rank. MRR@20 is +0.011 (dev) and +0.010 (test), Hit@1 +0.022 on both, R@10 is unchanged overall, and `neg_fp` is unchanged. Only queries change, so there is no re-embed and no `version()` bump.
- **Reject the margin rescue:** its only gain was one tuning query.
- **Reject 4B:** no held-out synthetic gain, worse on the private test split, 2.5 GB, and a full re-embed.
- **Baselines:**
  - `evals/hillclimb/baseline.json` is regenerated from runs on the committed code. The `semantic` metrics move as above; `lexical` metrics are unchanged apart from latency.
  - `evals/answer_key_semantic.json` gains the six held-out paraphrases (12 `semantic` queries). `evals/baseline_semantic.json` is re-pinned with `--force-baseline` because the Answer key changed: `semantic` Hit@1 3/12, Recall@5 4/12, all controls 100%.
