# Unified Single-Model Multimodal Reranker (`Qwen3-VL-Reranker-2B`) — Ticket 05

Aggregates only. No query text, filenames, paths, snippets, or media content leave the machine. Spec: `.scratch/search-ranking-unification/issues/05-benchmark-unified-multimodal-reranker.md`.

## Question

Can the already-cached **`Qwen3-VL-Reranker-2B-mlx-4bit`** (`1.80 GB`, Apache-2.0) replace the entire three-model reranker stack (`Qwen3-Reranker-0.6B` + `Qwen3-Reranker-4B` + `Qwen3-VL-Reranker-2B`, `4.30 GB`) — saving **`2.51 GB`** on disk and RAM with **zero new downloads** — by scoring text-only documents/transcripts in batches of 8 via the Qwen3-VL language backbone, photos as 384 px images, and screenshots & video segments jointly as `(image + OCR/transcript)`?

**Verdict: SHIPPED.** Unified single-model `Qwen3-VL-Reranker-2B` with joint `(image + OCR/transcript)` Stage-2 scoring beat the three-model stack on both `dev` and the single held-out `test` run (`CHECK PASS` on all gates), cut `main` latency and warmup time sharply, and removed two entire models (`-2.51 GB`).

## Dev-only ablations (`--split dev`, post-Ticket-04 3-model baseline vs. unified `2B-VL`)

| Variant | Models / Disk | `main dev` (`n=187`) `hit@1 / R@5 / MRR` (`neg_fp`) | `mod:doc` / `screenshot` / `photo` `hit@1` | `main dev` `p50 / p95` (`wall` / `warm`) | `extra dev` (`n=32`) `hit@1 / MRR` (`neg_fp`) |
| --- | --- | --- | --- | --- | --- |
| **3-Model Baseline (`c33a0da`)** | `0.6B + 4B + 2B-VL` (`4.30 GB`) | `0.759 / 0.914 / 0.827` (`0.000`) | `0.769 / 0.714 / 0.804` | `746 / 1858 ms` (`182.8s / 6.6s`) | `0.719 / 0.782` (`0.100`) |
| **A: Raw 1-model drop-in** (`0.80/0.20`, `0.50` rescue) | `2B-VL` (`1.80 GB`) | `0.749 / 0.920 / 0.821` (`0.000`) | `0.769 / 0.696 / 0.804` | `598 / 1240 ms` (`137.6s / 3.0s`) | `0.719 / 0.777` (`0.100`) |
| **A-cal: Asymmetric text logit shift** (`1.5x + 1.9` text only) | `2B-VL` (`1.80 GB`) | `0.759 / 0.920 / 0.825` (`0.000`) | `0.785 / 0.696 / 0.804` | `471 / 1006 ms` (`113.1s / 4.0s`) | `0.688 / 0.757` (`0.133`) *(asymmetric text>img)* |
| **C: Symmetric logit shift** (`1.35x + 1.2` both) | `2B-VL` (`1.80 GB`) | `0.754 / 0.920 / 0.825` (`0.000`) | `0.785 / 0.696 / 0.804` | `472 / 869 ms` (`106.4s / 3.3s`) | `0.719 / 0.774` (`0.233`) *(broke 0.08 veto)* |
| **B1: Native 1-model `2B-VL`** (`0.90/0.10`, `0.22` rescue, `0.08` veto, raw probs) | `2B-VL` (`1.80 GB`) | `0.759 / 0.920 / 0.827` (`0.000`) | `0.785 / 0.714 / 0.804` | `462 / 1131 ms` (`112.2s / 3.6s`) | `0.719 / 0.774` (`0.100`) |
| **B2: Native `2B-VL` + joint `(image + OCR/transcript)` (all top-5)** | `2B-VL` (`1.80 GB`) | **`0.770 / 0.920 / 0.832`** (`0.000`) | **`0.785 / 0.750 / 0.804`** | **`441 / 885 ms`** (`109.1s / 2.9s`) | `0.719 / 0.773` (`0.100`) *(extra p50 633 ms)* |
| **B2b (Shipped): B2 + skip video frame when Stage-1 text `>= 0.30`** | **`2B-VL` (`1.80 GB`)** | **`0.770 / 0.920 / 0.832`** (`0.000`) | **`0.785 / 0.750 / 0.804`** | **`511 / 1187 ms`** (`125.2s / 4.4s`) | **`0.719 / 0.773` (`0.100`)** *(extra p50 540 ms, p95 1100 ms)* |

Key insight: `Qwen3-VL-Reranker-2B` naturally outputs probabilities on a narrower scale (`~0.02..0.55`) than `Qwen3-Reranker-0.6B` (`~0.00..0.99`). Keeping raw `2B-VL` probabilities untouched while unifying Stage-1 and Stage-2 thresholds to `2B-VL`'s native scale (`RERANK_MODEL_WEIGHT = 0.90`, `RERANK_CONFIDENT_RESCUE = 0.22`, `RERANK_VETO_FLOOR = 0.08`, `VISUAL_SKIP_DOC_TOP_PROB = 0.35 / 0.15`, `VISUAL_SKIP_VISUAL_TOP_PROB = 0.45 / 0.20`, `VISUAL_SKIP_VIDEO_TEXT_PROB_FLOOR = 0.30`) kept `neg_fp` flat and unlocked joint `(image + OCR)` gains (`+3.6%` screenshot `hit@1` on `dev`).

## Single held-out `test` validation (`--split all`, `B2b` locked)

Both suites ran once against `$H/catalog_sem.sqlite` with `0` errors and exited `0` (`CHECK PASS` against `evals/hillclimb/baseline.json` and `evals/hillclimb/baseline_extra.json`):

| Suite & Split | Bucket | Post-Ticket-04 3-Model Stack (`4.30 GB`) | Unified 1-Model `2B-VL` (`1.80 GB`) | Delta |
| --- | --- | --- | --- | --- |
| **`main` `test`** *(held-out, `n=181`)* | `all_positive` | `hit@1 0.768` / `strict 0.751` / `R@5 0.928` / `R@10 0.967` / `MRR 0.842` (`abst=3`, `neg_fp=0.000`) | **`hit@1 0.790` / `strict 0.773` / `R@5 0.923` / `R@10 0.967` / `MRR 0.853`** (`abst=3`, `neg_fp=0.000`) | **`+0.022 hit@1`, `+0.022 strict`, `+0.011 MRR`** |
| **`main` `test`** *(held-out)* | `mod:doc` (`n=65`) | `0.800` *(v0.2.7 baseline)* | **`0.815`** (`MRR 0.871`, `p50 491 ms`) | **`+0.015 hit@1`** |
| **`main` `test`** *(held-out)* | `mod:screenshot` (`n=54`) | `0.741` *(v0.2.7 baseline)* | **`0.778`** (`R@5 0.944`, `MRR 0.854`) | **`+0.037 hit@1`, `+0.033 MRR`** |
| **`main` `test`** *(held-out)* | `mod:photo` (`n=54`) | `0.704` *(v0.2.7 baseline)* | **`0.759`** (`MRR 0.817`, `p50 559 ms`) | **`+0.056 hit@1`, `+0.035 MRR`** |
| **`main` `test`** *(held-out)* | `mod:av` (`n=8`) | `1.000` *(v0.2.7 baseline)* | `0.875` (`R@5 1.000`, `MRR 0.938`) | `-0.125` *(1 query, `CHECK PASS`)* |
| **`extra` `test`** *(held-out, `n=28`)* | `mod:av` | `hit@1 0.786` / `strict 0.679` / `R@5 0.964` / `R@10 1.000` / `MRR 0.860` (`abst=3`, `neg_fp=0.167`) | **`hit@1 0.893` / `strict 0.786` / `R@5 0.964` / `R@10 1.000` / `MRR 0.918`** (`abst=3`, `neg_fp=0.167`) | **`+0.107 hit@1`, `+0.107 strict`, `+0.058 MRR`** |

Full-suite wall time on `main` (`n=393`): **`310.5s → 288.3s`**, warmup **`7.3s → 4.2s`**, `p95` **`1655 ms → 1494 ms`**. Model footprint: **`4.30 GB` (3 models) → `1.80 GB` (1 model)** (`-2.51 GB` saved on disk and memory).
