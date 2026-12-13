# Hill Climb #9 — Zero-download photo search ablations (`feat/hc9-photo-search`)

Aggregates only. No query text, filenames, paths, snippets, or media content leave the machine. Workflow: `evals/hillclimb/README.md`, ADRs 0012–0014.

## Motivation

After Hill Climb #8 (`v0.2.8`), held-out `test` hit@1 stood at `1.000` on `mod:av`, `0.800` on `mod:doc`, `0.778` on `mod:screenshot`, and `0.685` on `mod:photo` (`R@5 = 0.889`, `R@10 = 0.944`), making photos the largest remaining quality gap.

## Blind `dev` failure taxonomy (`mod:photo`, n=56)

Baseline on `main` (`6f06c6e`, disposable snapshot copy):

- `main dev` (`--semantic --rerank`): `all_positive = 0.759 / 0.914 / 0.936 / 0.827`, `mod:photo = 0.804 (45/56) / 0.929 / 0.929 / 0.843`, `neg_fp = 0.000`.
- `extra dev` (`--semantic --rerank`, n=32 AV + 30 negatives): `all_positive = 0.688 / 0.844 / 0.906 / 0.767`, `neg_fp = 0.100`.
- Breakdown of the 11 `mod:photo` `dev` misses (`rank > 1`):
  - **7 of 11** are already in the **top 5** (`rer_rank` 2–5). In **6 of those 7**, all 5 top candidates are pure photos (`2B-VL` already saw the target photo and scored a visually similar photo higher). In 1 of 7, an OCR-rich screenshot outranked the photo (`sem_rank=1 -> rer_rank=3`).
  - **0 of 11** sit in ranks 6–10 (`R@5 == R@10 == 0.929`).
  - **4 of 11** sit beyond rank 10 in pure Clipstral kNN (`clip_rank` 16, 18, 22, 52).
  - By style: `short_keywords=4`, `partial_memory=3`, `question=3`, `visual_description=1` (`visual_description` is already `25/26 = 96.2%` hit@1, `100%` R@5).
  - OCR coverage on the 56 `dev` photo targets: `none=38`, `1..30 chars=12`, `31..99 chars=6`.

## Dev experiments (`--split dev` only; held-out `test` untouched)

### 1. Offline `Qwen3-VL-Reranker-2B-mlx-4bit` ablations (`mod:photo` dev, n=56, direct JPEG/PNG top-5 slots)

| Variant | Setting | hit@1 (`n=56`) | R@5 | MRR@20 | Verdict |
| --- | --- | --- | --- | --- | --- |
| Baseline (`384_current`) | 384 px, current prompt, `w=0.70` | **0.7321 (41/56)** | **0.9286** | **0.8086** | **Baseline (best)** |
| Higher resolution | `512 px`, `w=0.70` | 0.6786 (38/56) | 0.9286 | 0.7848 | Discard (worse, 1.75× slower) |
| Higher resolution | `640 px`, `w=0.70` | 0.7143 (40/56) | 0.9286 | 0.7982 | Discard (worse, 1.5× slower) |
| Model weight sweep | `384_current`, `w=0.50 / 0.60 / 0.80 / 0.85 / 0.95 / 1.00` | 0.6964–0.7321 | 0.9286 | 0.7884–0.8086 | Discard (`w=0.70` optimal) |
| Official HF message layout | `<Query>:` / `\n<Document>:` separate parts, `w=0.70` | 0.7143 (40/56) | 0.9286 | 0.7982 | Discard |
| Multimodal short OCR text | Append up to 300 chars of OCR after image, `w=0.70` | 0.7321 (41/56) | 0.9286 | 0.8057 | Discard |
| `<think>\n\n</think>\n\n` suffix | Append empty think block, `w=0.70` | 0.7143 (40/56) | 0.9286 | 0.7997 | Discard |
| Multi-view TTA (`hflip384`) | Horizontal flip alone / `0.5/0.5` blend | 0.6607 / 0.6964 | 0.9286 | 0.7744 / 0.7893 | Discard |
| Multi-view TTA (`crop75`) | 75% center crop alone / `0.7/0.3` blend / `max` | 0.6964 / 0.7143 / 0.7143 | 0.9286 | 0.7893 / 0.7997 / 0.7997 | Discard |
| Multi-view TTA (`384 + 512`) | `0.5/0.5` resolution blend | 0.6964 (39/56) | 0.9286 | 0.7938 | Discard |

### 2. Pure Clipstral text-query prompt ensembling (`mod:photo` dev, n=56, all 6,281 active visual embeddings)

| Variant | hit@1 (`n=56`) | R@5 | R@10 | R@20 | MRR@20 | Verdict |
| --- | --- | --- | --- | --- | --- | --- |
| Raw query | **0.6786 (38/56)** | **0.9107** | **0.9286** | 0.9643 | 0.7718 | Baseline |
| `"a photo of {q}"` | 0.6607 (37/56) | 0.9107 | 0.9286 | 0.9643 | 0.7615 | Discard |
| `0.7 raw + 0.3 "a photo of {q}"` | 0.6786 (38/56) | 0.9107 | 0.9286 | 0.9821 | 0.7791 | Discard (no hit@1/R@5/R@10 gain; risks screenshot/doc/negative drift) |
| Multi-template avg (3 or 4 prompts) | 0.6607 (37/56) | 0.8929 | 0.9286 | 0.9821 | 0.7628–0.7649 | Discard |

### 3. End-to-end selective Stage-2 visual expansion (`5 -> 10` slots when top-5 max prob < threshold, `extra dev`, n=32 AV + 30 negatives)

| Variant | `extra dev` hit@1 / R@5 / R@10 / MRR@20 | `neg_fp` | `p50` (pos / neg) | `win / loss / tie` | Verdict |
| --- | --- | --- | --- | --- | --- |
| Baseline (`K=5`) | `0.688 / 0.844 / 0.906 / 0.767` | `0.100` | `544 / 545 ms` | baseline | Baseline |
| Selective expand `< 0.50` | `0.688 / 0.875 / 0.906 / 0.768` (`+0.001`) | `0.100` | `754 / 1078 ms` (`+209 / +534 ms`) | `1 / 0 / 31` | Discard (too slow for `+0.001` MRR) |
| Selective expand `< 0.70 / 0.85 / 1.01` | `0.688 / 0.875 / 0.906 / 0.768` (`+0.001`) | `0.100` | `766–856 / 952–1078 ms` | `1 / 0 / 31` | Discard |

## Conclusion & next step

No ranking code shipped; all experimental edits were reverted and the held-out `test` split was not touched.

Just as Hill Climb #6 proved `Qwen3-Reranker-0.6B` had hit its model capacity ceiling before Hill Climb #8 unlocked text gains with optional `Qwen3-Reranker-4B` selective escalation, `Qwen3-VL-Reranker-2B-mlx-4bit` is already at its single-model optimum (`384 px`, current prompt, `0.70/0.30` blend). The clear next lever is testing an optional **larger local visual escalator** (such as `Zeknes/Qwen3-VL-Reranker-8B-MLX-4bit`, `7.4 GB`, Apache-2.0, or `mlx-community/Qwen3-VL-Reranker-2B-8bit`, `2.66 GB`) selectively on uncertain/tied visual queries once the host disk has comfortable headroom (stopped here because only `8.0 GiB` was free on `/System/Volumes/Data`).
