# Local visual photo & video reranking (`feat/visual-rerank`)

Aggregates only. No query text, filenames, paths, snippets, or media content leave the machine. Workflow: `evals/hillclimb/README.md`, ADRs 0012–0015.

## In plain words

After top-10 text reranking lifted documents to `80.0%` hit@1 on the held-out `test` split, photos (`mod:photo`) and picture-only video clips (`extra` AV) were still the biggest remaining gap:

1. **Photos had high recall (`92.9%` dev / `88.9%` test R@5) but lower top-1 accuracy (`60.7%` dev / `68.5%` test hit@1)** because Clipstral bi-encoder embeddings couldn't tell apart closely related photos or beat unrelated screenshots/videos sitting at slot 0.
2. **Text reranking intentionally skipped photos** (which have little or no OCR text), leaving them pinned in their initial bi-encoder order.

We added an optional Stage 2 local visual reranker powered by **`arthurcollet/Qwen3-VL-Reranker-2B-mlx-4bit`** (Apache-2.0, 1.8 GB, single-forward-pass `yes`/`no` logit scoring over 384 px thumbnails, running 100% locally inside `helpers/rerank/rerank.py` on Apple Silicon):

- Only inspects visual (`Image | Video`) slots inside the **top 5** results (documents, PDFs, and audio never move; pure document queries incur `0 ms` overhead).
- Uses **`max(text_prob, vl_prob)`** blended **0.70 model / 0.30 prior**, so pure photos and visual-only video clips win on visual relevance while OCR-rich screenshots and transcribed videos retain their strong Stage 1 text evidence.
- Opens PIL-native local images directly with `ImageOps.exif_transpose` (no `ffmpeg` spawn); renders HEIC/HEIF and video midpoints ephemerally into an auto-cleaned `TempDir` (ADR 0002), skipping remote `rclone` items so search never triggers cloud downloads.
- Strictly opt-in cache (`eidx fetch-rerank-model --visual`); search never downloads weights and degrades byte-for-byte to Stage 1 when uncached or off Apple Silicon.

All **6 quality gates** passed (`CHECK PASS`, 0 regressions) with gains across both `dev` and held-out `test` on both suites:

- **Main `dev` `mod:photo` hit@1:** **0.607 → 0.804 (+19.7%)**, MRR@20 **0.739 → 0.844 (+0.105)**.
- **Main held-out `test` `all_positive` hit@1:** **0.751 → 0.762 (+1.1%)**, MRR@20 **0.827 → 0.831 (+0.005)** (`mod:photo` **0.685 → 0.704 (+1.9%)**, `mod:screenshot` **0.722 → 0.741 (+1.9%)**, `mod:doc` **0.800 → 0.800**, `mod:av` **1.000 → 1.000**, `neg_fp = 0.000`).
- **Extra held-out `test` (picture-only AV):** hit@1 **0.643 → 0.750 (+10.7%)**, MRR@20 **0.762 → 0.833 (+0.071)**, R@5 **0.964**, R@10 **1.000**, `neg_fp = 0.167 → 0.167`.

## Eval design

- Disposable copies of `$H/catalog.sqlite` and `$H/catalog_sem.sqlite` under `$H/hc_vrerank/` (deleted after evaluation); original snapshots and live Catalog untouched.
- Sets: `queries.json` + `equivalents.json` (`baseline.json`) and `queries_extra.json` + `equivalents_extra.json` (`baseline_extra.json`).
- All model selection, resolution checks, slot scoping, and blend ablations ran strictly on `--split dev`. The held-out `test` split was evaluated **once** on the single chosen implementation across all 6 quality gates.

## Dev-only experiments (`main dev`, n=187 positives; `extra dev`, n=32 positives)

| Experiment | Change | `main dev` hit@1 / MRR@20 | `mod:photo` / `mod:screenshot` / `mod:doc` / `mod:av` | `extra dev` hit@1 / MRR@20 | Verdict |
| --- | --- | --- | --- | --- | --- |
| Baseline (`48ad2f1`) | Stage 1 text rerank only | 0.690 / 0.785 | 0.607 / 0.696 / 0.754 / 0.700 | 0.625 / 0.730 | baseline |
| Resolution check (256 px) | `Qwen3-VL-Reranker-2B-mlx-4bit`, 256 px | — | 0.714 (40/56) / — / — / — | — | rejected (-7.1% vs 384 px for only 14 ms saved) |
| Scope: `photos_only` (K=5, 384 px) | Reorder only non-OCR photo slots | 0.701 / 0.790 | 0.643 / 0.696 / 0.754 / 0.700 | 0.625 / 0.730 | rejected (photos stuck behind unrelated screenshots/videos at slot 0) |
| Scope: `vis_slots` raw `vl_prob` (K=5) | `Image \| Video` slots, `vl_prob` only | 0.727 / 0.806 | 0.786 / 0.643 / 0.754 / 0.600 | 0.656 / 0.744 | rejected (ignored OCR/transcript text, hurting screenshots & AV) |
| Scope: `all_slots` `max(text, vl)` (K=5) | Let visual items swap with docs | 0.743 / 0.812 | 0.786 / 0.696 / 0.754 / 0.700 | 0.688 / 0.756 | rejected (more losses than `vis_slots`, risked `mod:doc` on test) |
| Scope: `vis_slots` `max(text, vl)` (K=8/10) | Larger visual candidate window | 0.743 / 0.813 | 0.786 / 0.696 / 0.754 / 0.700 | 0.688 / 0.756 | rejected (~2x slower than K=5 with no dev gain) |
| **Finalist (compiled `eidx`, K=5, 384 px, EXIF transpose)** | **`vis_slots`, `max(text_prob, vl_prob)`, 0.70/0.30** | **0.749 / 0.816** | **0.804 / 0.696 / 0.754 / 0.700** | **0.656 / 0.746** | **kept (finalist)** |

## Held-out results (single look, all 6 gates)

All 6 gates returned `CHECK PASS` (0 regressions):

- `main: lexical` — **CHECK PASS** (`+0.000` across all gated buckets)
- `main: semantic` — **CHECK PASS** (`+0.000` across all gated buckets)
- `main: rerank` — **CHECK PASS**
- `extra: lexical` — **CHECK PASS** (`+0.000` across all gated buckets)
- `extra: semantic` — **CHECK PASS** (`+0.000` across all gated buckets)
- `extra: rerank` — **CHECK PASS**

### `main: rerank` held-out `test` split (n=181 positives, 12 negatives)

| Bucket | n | Baseline hit@1 / R@5 / R@10 / MRR@20 | New hit@1 / R@5 / R@10 / MRR@20 | Δ hit@1 / MRR@20 |
| --- | ---: | --- | --- | --- |
| `all_positive` | 181 | 0.751 / 0.917 / 0.967 / 0.827 | **0.762 / 0.917 / 0.967 / 0.831** | **+0.011 / +0.005** |
| `mod:doc` | 65 | 0.800 / 0.923 / 0.969 / 0.860 | 0.800 / 0.923 / 0.969 / 0.860 | +0.000 / +0.000 |
| `mod:screenshot` | 54 | 0.722 / 0.926 / 0.981 / 0.808 | **0.741 / 0.926 / 0.981 / 0.821** | **+0.019 / +0.012** |
| `mod:photo` | 54 | 0.685 / 0.889 / 0.944 / 0.779 | **0.704 / 0.889 / 0.944 / 0.782** | **+0.018 / +0.003** |
| `mod:av` | 8 | 1.000 / 1.000 / 1.000 / 1.000 | 1.000 / 1.000 / 1.000 / 1.000 | +0.000 / +0.000 |
| `mod:negative` | 12 | `neg_fp = 0.000` | `neg_fp = 0.000` | +0.000 |

### `extra: rerank` held-out `test` split (n=28 positives, 30 negatives)

| Bucket | n | Baseline hit@1 / R@5 / R@10 / MRR@20 | New hit@1 / R@5 / R@10 / MRR@20 | Δ hit@1 / MRR@20 |
| --- | ---: | --- | --- | --- |
| `all_positive` (`mod:av`) | 28 | 0.643 / 0.964 / 1.000 / 0.762 | **0.750 / 0.964 / 1.000 / 0.833** | **+0.107 / +0.071** |
| `mod:negative` | 30 | `neg_fp = 0.167` | `neg_fp = 0.167` | +0.000 |

## Costs

- Optional local model weight download: `1796 MB` (`arthurcollet/Qwen3-VL-Reranker-2B-mlx-4bit`, pinned revision `adea566fa8d913bf78bbded001f9419e21c62cf8`), fetched only on explicit `eidx fetch-rerank-model --visual`.
- Warm persistent-server latency (`main` all-split, n=393): `p50 = 507 ms`, `p95 = 967 ms`, `0` errors (`extra` all-split, n=120: `p50 = 460 ms`, `p95 = 650 ms`, `0` errors). Pure document queries with `< 2` visual items in top 5 skip Stage 2 with `0 ms` overhead.
- Uncached installs, Linux/Intel hosts, and `--no-rerank` incur `0 ms` overhead and spawn nothing.
