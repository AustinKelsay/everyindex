# 04 — Centralize Reranker Policy in Rust, Lazy-Load 4B & Tighten Helper Boundaries

**Status:** ready
**Blocked by:** 03

## Why

Right now reranking policy is split awkwardly between Rust (`src/catalog/search/rerank.rs`) and Python (`helpers/rerank/rerank.py`):
- `rerank.py:75–92` **eagerly loads** the 2.2 GB `Qwen3-Reranker-4B` model into RAM whenever `0.6B` initializes, slowing cold starts and consuming unified memory even when no vague/tied query ever escalates.
- `rerank.py:118–131` silently decides 4B escalation and returns blended scores, so Rust cannot tell whether a score came from `0.6B` alone or `0.6B + 4B`, and a `4B` runtime exception discards the already-successful `0.6B` scores.
- `rerank.rs:217–233` treats a missing text score (`None` on a pure photo) as `0.0` when computing the Stage-2 skip margin, letting a screenshot falsely skip Stage 2 against a strong photo competitor.
- Passage selection (`rerank_passage`) and filter checks are recomputed redundantly per candidate (`rerank.rs:102–157`).
- Helper/index boundaries have minor inconsistencies: `clipstral_embed.py:120–148` falls back to network download on cache miss at search time, and `semantic.rs:53–69` does not constrain dense vector search by stored embedding model/version or a read snapshot.

## Requirements

1. **Move 4B scheduling & blending into Rust:**
   - Expose raw per-model scoring in `helpers/rerank/rerank.py` (e.g. `op: "rerank"` returns raw `0.6B` scores; `op: "rerank_deep"` returns raw `4B` scores, keeping backwards compatibility for `--self-check` and existing tests).
   - Keep `DEEP_MIN_TOP` (`0.05`), `DEEP_MAX_TOP` (`0.70`), `DEEP_MAX_MARGIN` (`0.15`), `DEEP_TOPK` (`8`), and `DEEP_BLEND` (`0.50`) in Rust alongside all other ranking constants, storing `text_small` and `text_deep` separately on `Candidate.rerank`.
2. **Lazy-load `Qwen3-Reranker-4B` with safe fallback:**
   - Do not load `4B` inside `Reranker.__init__`; load it lazily on the first `rerank_deep` request.
   - If `rerank_deep` fails or times out, Rust keeps the already-computed `0.6B` scores intact (never dropping Stage-1 reranking).
3. **Fix Stage-2 skip `None` vs. `0.0` & deduplicate preparation:**
   - Distinguish `Option::None` (unscored photo) from `Some(0.0)` (measured low text score) in Stage-2 skip margin checks so an unscored visual item at slot 1 isn't treated as a `0.0` competitor.
   - Cache `rerank_passage` per `(item_id, query)` within a search call so multi-segment items and transcript candidates never re-scan SQLite or re-tokenize passages.
4. **Tighten helper & semantic boundaries:**
   - Add a cache-only mode for Clipstral during search (keeping downloads explicit during `sync` / fetch, matching `rerank.py`).
   - Filter `semantic.rs` kNN queries by the active embedding model/version and wrap kNN + snippet enrichment in a consistent read snapshot (matching `visual.rs`).
5. **Before-vs-after verification against Ticket `01` baseline:**
   - Compare cold startup, warm `p50`/`p95`, peak memory, model call counts, and all 6 hill-climb gates against the Ticket `01` baseline.

## Acceptance

- Synthetic invariant tests **T6** (4B failure preserves 0.6B scores) and **T7** (`None` vs. `0.0` text score in Stage-2 skip) pass.
- Cold start and easy-query RAM measurably drop when `4B` is cached but no query escalates; all 6 hill-climb gates pass (`CHECK PASS`) with before-vs-after numbers logged in `evals/hillclimb/ledgers/2026-12-13-search-ranking-unification.md`.
- `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D warnings`, Rust tests, and Python helper tests pass.
