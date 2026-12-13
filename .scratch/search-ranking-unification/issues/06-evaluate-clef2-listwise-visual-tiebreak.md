# 06 — Optional Future Eval: Clef 2 Listwise Visual Tie-Breaker for Close Photo Ties

**Status:** needs-info
**Blocked by:** 04

## Why

Hill Climb #9 (`evals/hillclimb/ledgers/2026-12-12-photo-search-zero-download.md`) showed that `6/7` top-5 `dev` photo misses are pure photo-vs-photo ranking errors where pointwise `Qwen3-VL-Reranker-2B` saw all 5 photos one at a time and picked a visually similar neighbor.

**Clef 2** (`Cloudflare/clef-2`, released Dec 11, 2026, `Qwen4-35B-A3B` MoE, Apache-2.0) supports **up to 32 images in a single `/v1/systemone` forward pass** — matching the API Everyindex already speaks in `src/interpreter/decision.rs`.

## Prerequisites (Why `needs-info`)

1. Local Ollama publishes an official quantized `clef-2` tag compatible with `/v1/systemone`.
2. Comfortable host disk headroom (~18–20 GB for 4-bit 35B MoE weights).

## Experimental Design (When Unblocked)

1. Trigger **only** on close visual ties (`top1 < 0.70 || top1 - top2 < 0.15`) among top-5 visual candidates.
2. Send the tied images together in one ephemeral `choice` request (`A..E` + `"none"`), keeping search-time choices strictly ephemeral (never persisted as Catalog triage Decisions).
3. Test forward + reversed candidate permutations on `dev` to measure and guard against position bias; fall back to incumbent order on disagreement or timeout.
4. Compare `mod:photo` + `extra` AV accuracy, `neg_fp`, warm latency, and RAM against the Ticket `04` baseline; keep Clef strictly optional (never a mandatory search stage).

## Acceptance

- Only started once prerequisites are met and the Owner opts in.
- Evaluated strictly on `dev` first, then single-look 6-gate verification if a finalist wins.
