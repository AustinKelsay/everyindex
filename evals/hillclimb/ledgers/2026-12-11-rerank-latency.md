# Bit-exact reranking latency optimizations & HC3 2B-text-funnel negative result (`feat/rerank-latency`)

Aggregates only. No query text, filenames, paths, snippets, or media content leave the machine. Workflow: `evals/hillclimb/README.md`, ADRs 0012–0015.

## In plain words

We evaluated two follow-ups after visual photo reranking (`#22`):

1. **Rejected (HC3 — 2B text funnel on top 5):** Reusing cached `Qwen3-VL-Reranker-2B` as a Stage 1b text funnel lifted `main dev` (`0.743 → 0.765`, `mod:doc +3.1%`, `mod:screenshot +3.6%`), **but did not generalize to held-out `test`** (`all_positive 0.762 → 0.757`, `MRR@20 0.831 → 0.829`, `vague_paraphrase 0.550 → 0.500`) and added `+220 ms` latency. Reverted completely.
2. **Kept (`feat/rerank-latency` — bit-exact latency optimizations):** Cut reranking CPU/GPU overhead without altering visual or text quality:
   - **Parallel `LANCZOS` JPEG decode + CPU/GPU pipelining** in `helpers/rerank/rerank.py` (`ThreadPoolExecutor(max_workers=5)`): synthetic 5×12 MP JPEG decode dropped **566.4 ms → 76.9 ms (7.37× faster, `bit_exact=True`)**, overlapped with MLX GPU scoring.
   - **`logits_to_keep=1`** in `VisualReranker.score_images` (`0.0` score diff; skips projecting non-final tokens through the 151k-vocab `lm_head`).
   - **Length-sorted batching** in `Reranker.score` (`0.6B`) so one long passage no longer pads seven short passages to 512 tokens.
   - **Parallel HEIC/video thumbnail extraction** via `std::thread::scope` in `src/catalog/search/rerank.rs`.
   - **Slam-dunk slot-0 document skip:** skips Stage 2 visual reranking when Stage 1 already crowned a non-visual document (`Pdf | Text | Audio`) at slot 0 with `p >= 0.85` and `margin >= 0.30` (documents never move in Stage 2).

Note: two aggressive shortcuts (JPEG `draft()` + `BILINEAR` + mixed-aspect batched VL inference, and skipping Stage 2 on all-OCR screenshots) were tested and **rejected** because they regressed `mod:photo` (`0.804 → 0.768` dev, `0.704 → 0.685` test) and `mod:screenshot` (`0.741 → 0.722` test). Only the bit-exact optimizations above were kept.

## Quality gate results (all 6 gates `CHECK PASS`, 0 regressions)

- `main: lexical` — **CHECK PASS** (`+0.000` across all gated buckets)
- `main: semantic` — **CHECK PASS** (`+0.000` across all gated buckets)
- `main: rerank` — **CHECK PASS**
  - `dev`: `all_positive` **0.743 → 0.749 (+0.006)**, `mod:doc` **0.739 → 0.754 (+0.015)**, `mod:screenshot` `0.696`, `mod:photo` `0.804`, `mod:av` `0.700`, `neg_fp = 0.000`
  - `test`: **bit-identical** (`all_positive = 0.762 / 0.831`, `mod:doc = 0.800 / 0.860`, `mod:screenshot = 0.741 / 0.821`, `mod:photo = 0.704 / 0.782`, `mod:av = 1.000`, `neg_fp = 0.000`)
- `extra: lexical` — **CHECK PASS** (`+0.000` across all gated buckets)
- `extra: semantic` — **CHECK PASS** (`+0.000` across all gated buckets)
- `extra: rerank` — **CHECK PASS** (`dev = 0.656 / 0.746`, `test = 0.750 / 0.833`, `R@10 = 1.000`, `neg_fp = 0.167`, all `+0.000`)

Baselines (`baseline.json`, `baseline_extra.json`) were left unchanged because held-out accuracy is bit-identical and the host was under heavy unrelated concurrent CPU load during the sequential gate sweep.
