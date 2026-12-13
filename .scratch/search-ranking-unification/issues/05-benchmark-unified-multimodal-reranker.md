# 05 — Benchmark Unified Multimodal Reranker (`Qwen3-VL-Reranker-2B`) vs. 3-Model Stack

**Status:** done
**Blocked by:** 04

> **Completed:** Shipped unified single-model `Qwen3-VL-Reranker-2B-mlx-4bit` (`1.80 GB`, replacing `0.6B + 4B + 2B-VL`, `-2.51 GB`) with batched language-backbone text scoring and joint `(image + OCR/transcript)` Stage-2 scoring. Held-out `test` hit@1 jumped to `0.790` (`+2.2%`) on `main` and `0.893` (`+10.7%`) on `extra` (`CHECK PASS` on all gates). Ledger: `evals/hillclimb/ledgers/2026-12-13-unified-multimodal-reranker.md`.

## Why

Once Tickets `01`–`04` establish a clean, unified Rust candidate/evidence pipeline, we can answer the highest-leverage model consolidation question with **zero new model downloads**:

Can the already-cached **`Qwen3-VL-Reranker-2B-mlx-4bit`** (`1.80 GB`, Apache-2.0) replace all three reranker models (`Qwen3-Reranker-0.6B` + `Qwen3-Reranker-4B` + `Qwen3-VL-Reranker-2B`, totaling `4.30 GB`) by scoring text-only documents, joint image+OCR screenshots, photos, and video frames through a single model?

## Requirements

1. **Dev-only benchmark (`--split dev` on `main` + `extra`, strictly `$fenced`):**
   - Extend a throwaway experiment adapter to score:
     - Documents & audio transcripts as text-only inputs in `Qwen3-VL-Reranker-2B`.
     - Screenshots as joint `(image + OCR)` vs. text-only vs. image-only.
     - Video Segments as joint `(midpoint frame + OCR/transcript)`.
     - Photos as image-only (384 px).
   - Compare directly against the post-Ticket-04 3-model baseline on `dev`:
     - `hit@1`, `R@5`, `R@10`, `MRR@20` per modality (`doc`, `screenshot`, `photo`, `av`) and style
     - `neg_fp`, `strict_hit@1`, `pos_abstentions`
     - Warm `p50`/`p95` latency (especially `mod:doc`!), cold start, and disk savings (`-2.51 GB`).
2. **Clear ship-or-drop gate:**
   - **Ship** only if unified `2B-VL` passes the hill-climb keep rule on `dev`, passes all 6 gates on a single held-out `test` run (`CHECK PASS`), and stays within an acceptable warm latency budget (e.g., `mod:doc` p50 does not blow past sub-300 ms usability).
   - **Drop** cleanly if text-only latency or doc/screenshot accuracy regresses; revert experimental code and record the exact aggregate-only table in a ledger so the finding is preserved permanently.

## Acceptance

- Clean dev comparison table (unified `2B-VL` vs. 3-model ensemble) recorded in `evals/hillclimb/ledgers/2026-12-13-unified-multimodal-reranker.md`.
- Zero new model downloads required; strictly zero private data in git.
- Either a shipped, 6-gate-verified unified reranker PR OR a clean negative-result ledger with zero regressions on `main`.
