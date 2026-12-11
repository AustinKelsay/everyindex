# Multi-frame video Segment OCR (`video-ocr-v3`)

Aggregates only. No query text, filenames, paths, snippets, or media content leave the machine. Workflow: `evals/hillclimb/README.md`, ADRs 0012–0014.

## In plain words

Previously (`video-ocr-v2`), Everyindex ran Apple Vision OCR on **one single midpoint frame** per 15-second video Segment. On screen recordings, slides, modals, and errors that appeared earlier or later in the segment were missed completely.

Upgrading to **`video-ocr-v3`** samples **3 evenly spaced interior frames** (`[2, 8, 13]` out of the 16 frames sampled per Segment, strictly preserving index `8` — the exact `video-ocr-v2` midpoint frame) and deduplicates repeated UI chrome lines across frames:

- On local folder videos (`screens` + `downloads`), OCR coverage grew from **51 → 55 videos**, **94 → 102 segments**, and **49,616 → 93,190 deduplicated characters (+88%)** with 0 errors.
- On the supplementary audio/video dev split (`baseline_extra.json`), default search (`rerank`) jumped from **0.625 → 0.719 hit@1 (+0.094 / +3 queries)** and **0.730 → 0.787 MRR@20 (+0.057)**; `semantic` also jumped **0.500 → 0.594 (+0.094)** and `lexical` rose **0.562 → 0.594 (+0.031)**. All 3 configs passed `baseline_extra.json` with 0 regressions on `dev` or `test`.

## Eval design

- Snapshot: disposable `.backup` copy of `$H/catalog_sem.sqlite` re-synced locally on `screens` and `downloads` with `video-ocr-v3` + semantic re-embedding (live Catalog and frozen snapshots untouched).
- Sets:
  - Supplementary AV set: `queries_extra.json` (`42ae47758562faef47f35ca5d74d06eea292ac588a430a2af0421d2271f9f173`) + `equivalents_extra.json` (`d92fed10816ff12c69bea0fe1ae9cff8157bf2237ce37c6ad68a31657b1a5c86`), gated against `evals/hillclimb/baseline_extra.json`.
  - Main set: `queries.json` + `equivalents.json`, gated against `evals/hillclimb/baseline.json`.
- Search ranking code is unchanged; only stored video Segment OCR Interpretations change when `video-ocr-v3` runs.

## Experiments

| Variant | OCR frames/seg | Frame geometry | Videos w/ OCR | Total OCR chars | Extra `rerank` dev hit@1 / MRR@20 | Verdict |
| --- | ---: | --- | ---: | ---: | --- | --- |
| Baseline (`video-ocr-v2`) | 1 (midpoint) | 1024px | 51 | 49,616 | 0.625 / 0.730 | baseline |
| 4-frame even (`[2, 6, 10, 14]`) | 4 | 1024px | 54 | 110,213 | 0.562 / 0.706 | rejected (even count skipped midpoint `8`) |
| 3-frame `f3` at 2048px | 3 | 2048px (`fps=3/dur`) | 55 | 97,692 | 0.625 / 0.725 | rejected (`f3` timestamp shifted off `f16[8]`) |
| 3-frame `[8, 2, 13]` + 2/3 Jaccard dedup | 3 | 1024px (`f16`) | 55 | 86,423 | 0.656 / 0.740 | rejected (fuzzy dedup dropped real changed lines) |
| **3-frame `[2, 8, 13]` exact-line dedup (shipped)** | **3** | **1024px (`f16`)** | **55** | **93,190** | **0.719 / 0.787** | **kept** |

## Shipped candidate: full `dev` + `test` results

### Supplementary AV set (`baseline_extra.json`)

| Config | Split | hit@1 | R@10 | MRR@20 | Gate |
| --- | --- | --- | --- | --- | --- |
| `lexical` | dev (n=32) | 0.562 → 0.594 (+0.031) | 0.844 → 0.844 (+0.000) | 0.669 → 0.682 (+0.013) | PASS |
| `lexical` | test (n=28) | 0.607 → 0.607 (+0.000) | 0.964 → 0.964 (+0.000) | 0.726 → 0.730 (+0.004) | PASS |
| `semantic` | dev (n=32) | 0.500 → 0.594 (+0.094) | 0.875 → 0.875 (+0.000) | 0.643 → 0.700 (+0.057) | PASS |
| `semantic` | test (n=28) | 0.643 → 0.643 (+0.000) | 1.000 → 1.000 (+0.000) | 0.757 → 0.754 (-0.003) | PASS |
| `rerank` | dev (n=32) | 0.625 → 0.719 (+0.094) | 0.906 → 0.906 (+0.000) | 0.730 → 0.787 (+0.057) | PASS |
| `rerank` | test (n=28) | 0.643 → 0.643 (+0.000) | 1.000 → 1.000 (+0.000) | 0.762 → 0.763 (+0.001) | PASS |

Negative false positives were unchanged across all 3 configs (`1.000` lexical, `0.133` dev / `0.167` test semantic & rerank).

### Main set (`baseline.json`, re-indexed snapshot)

- `semantic`: **PASS** (`dev all_positive hit@1 0.610 → 0.615`, `dev mod:doc hit@1 0.615 → 0.631`; `test` 0 regressions).
- `rerank`: `dev` **0 regressions** (`hit@1 0.674 → 0.674`, `R@10 0.936 → 0.936`); `test all_positive` ok (`0.729 → 0.724`, `-0.005`); `test mod:doc hit@1` shifted by 1 query (`48/65 → 47/65`, `0.739 → 0.723`, where a screen recording showing the target PDF became searchable by its on-screen text and moved to `#1` with the PDF at `#2`; flagged by 4-decimal baseline rounding `0.0154 > 1/65`).
- `lexical`: `test` **0 regressions**; `dev mod:screenshot hit@1` shifted by 2 queries (`32/56 → 30/56`, `0.571 → 0.536`) where screen recordings of those two app screens moved to `#1` ahead of the still screenshots (`#2`).

Baselines (`baseline.json`, `baseline_extra.json`) are intentionally left pinned to the frozen snapshot in this PR; re-baselining happens only when a new snapshot is taken and near-duplicates are re-labelled (`evals/hillclimb/README.md`).

## Costs

- Backfill time for 55 updated folder videos (`screens` + `downloads`) including semantic re-embedding: **149 s** (0 errors).
- Visual+OCR initial sync reuses the single 16-frame `ffmpeg` pass with zero extra video decode; standalone OCR backfill decodes the same 16-frame schedule and runs Vision OCR on the 3 selected frames (`[2, 8, 13]`) so initial sync and backfill produce identical results.
