# Opt-in local semantic text search over stored Interpretations

`--semantic` adds dense text retrieval to `search`. A new Interpreter Seam, `TextEmbeddingInterpreter`, has one production Adapter: a local Ollama embedding model (`qwen3-embedding:0.6b`, 1,024-d, reusing `--ollama-url`). A fifth backfillable `interpreter_runs` stage, `text_embedding`, embeds the Item's already-stored `pdf_text`, `text`, `ocr`, and `transcript` Interpretations in ~1,200-character chunks (200 overlap, at most 60 per Item) plus one head entry (readable filename + first 600 characters). It never materializes an Item, so enabling `--semantic` on an existing **Catalog** backfills without re-running OCR, PDF extraction, or speech, and an idle Sync does nothing. Vectors live in their own tables (`text_chunks` + `vec_text_chunks`), separate from Clipstral's `vec_embeddings` space, and are removed with their Item or Source and replaced when its text changes.

At query time, an Item's dense score is its best chunk's cosine. Fusion is gated: the lexical + visual ranking is fused with the top 20 dense Items by a second RRF stage (k = 10, dense weight 1.5) only when the best dense cosine is at least 0.55; below that the dense ranking is ignored. Each dense match must also clear 0.55 itself, and dense-only image Items (screenshots, photos) are never inserted into the ranking: dense can re-rank image Items the lexical + visual stage already returned, while document Items may still be inserted. When a visual Interpreter was consulted and there is no exact lexical match, no confident dense match, and no visual match at or above 0.21 cosine, `search` returns no Matches instead of the previous always-20 fuzzy tail. If the embedder fails at query time for any reason (unreachable, HTTP error, malformed response, wrong dimension, zero-norm vector, timeout), search degrades to lexical + visual instead of failing.

## Evidence

Private snapshot (6,582 Items), 393 known-item queries, dev/test split (Ledger: `evals/hillclimb/ledgers/2026-12-07-semantic-search.md`; method: ADR 0013). The keep rule was applied on dev only; the test split was then run once per config and not used for tuning.

- Offline: doc recall@10 0.385 -> 0.954 dense-only. Plain RRF diluted the gain; the gate kept most of it.
- Final config, held-out test split: all-positive recall@10 0.746 -> 0.956 and MRR@20 0.588 -> 0.720; doc recall@10 0.385 -> 0.969; negatives returning results 1.00 -> 0.17 (dev 1.00 -> 0.08). From the earlier f614538 config: av 0.625 -> 1.000, vague-paraphrase 0.350 -> 0.850.
- Cost, stated plainly: on the held-out test split, screenshot recall@10 is 0.944 against a 0.981 baseline and photo is 0.944 against 0.963, so image buckets are still below baseline out of sample (the dev keep rule did not generalize there). The earlier config was worse (0.907 for both); the final config recovers part of that. Query latency p50 +23 ms (one Ollama call).
- Post-hoc ablation: the no-match cutoff costs at most 2 photo queries and 0 screenshot queries; the image-ordering cost comes from dense fusion displacing visual matches, not from the cutoff.
- Backfill: 7,730 chunks in 2 min, +34.5 MB.

## Considered Options

- **Clipstral text tower for text-to-text:** much weaker on documents and had no usable no-match floor. Rejected.
- **Plain RRF of dense + lexical + visual:** diluted the document gain (doc hit@1 0.369 vs 0.723 dense-only). Rejected for the gate.
- **A cloud embedding API:** violates ADR 0006. Rejected.
- **Always-on:** rejected because of the screenshot and photo recall cost above and an Ollama prerequisite.
- **Mixing text chunks into `vec_embeddings`:** rejected; the spaces are unrelated and Clipstral kNN would be polluted.

## Consequences

- Opt-in (`--semantic` / `EIDX_SEMANTIC`, `--semantic-model`); default behaviour and the synthetic eval gate are unchanged. `eidx sync --no-scan` runs only the stage from stored text.
- `version()` includes the model and a chunking tag (`TEXT_CHUNKING_VERSION`); bump either and the next Sync re-embeds once (ADR 0003 invariant, now five stages).
- The vector column is fixed at 1,024 dimensions. A different dimension needs a new table and a schema bump (current schema version 3).
- The gate (0.55) and no-match floor (0.21) are calibrated on one embedding model and one visual model; re-measure with `eidx-eval compare` or the hill climb (`evals/hillclimb/README.md`) before swapping either.
- The no-match cutoff is only measured with a visual Interpreter configured, and was tuned on 13 dev negatives; treat it as a conservative default.
- Items matched only semantically show the best-matching chunk as the snippet (recomputed from stored text), falling back to the first text-kind Interpretation (`pdf_text`, `text`, `ocr`, `transcript`).
- Dense-only image Items (screenshots, photos) are never inserted into the ranking: a paraphrase cannot surface a screenshot through its OCR text alone. Image Items appear only when lexical + visual already returned them; documents can be inserted by the dense pass.
- `--min-visual-similarity` filters visual matches before fusion, so it also feeds the no-match decision (the best surviving visual cosine is compared with the 0.21 floor).
- A text-embedding model must produce 1,024-d vectors: a different dimension fails the `text_embedding` stage with an error naming the model and dimensions, and degrades search to lexical + visual.
- Stale Items drop their chunks, vectors, and stage marker in the same transaction that marks them stale.
- Scope additions, and why: `eidx sync --no-scan` backfills an existing Catalog from stored text without rescanning Sources; `EIDX_SEMANTIC` / `EIDX_SEMANTIC_MODEL` let MCP and service launches enable it like the other global flags; `eidx triage` is wired with the text interpreter because it selects candidates through `search` and must rank like `eidx search`.
- Read-only toward Sources (ADR 0011) is unchanged: the stage reads the **Catalog** and writes only the **Catalog**.

## Amendments / Current State

- Shipped in v0.2.0. The final config's metrics on both splits are pinned as the `semantic` config in `evals/hillclimb/baseline.json` (re-measured on v0.2.0, identical to the Ledger), next to the default `lexical` config. Later changes to these constants run `run_eval.py --check` against it (ADR 0013).
- 2026-12-08: the query-side instruction is now "Retrieve the personal document that matches this description" (was the model card's generic search instruction). Private set: MRR@20 +0.011 on dev and +0.010 on test, Hit@1 +0.022 on both; one audio/video query in eight drops on test. Documents are embedded without an instruction, so no re-embed and no `version()` bump. The same climb rejected a relative-margin gate and `qwen3-embedding:4b` (Ledger `evals/hillclimb/ledgers/2026-12-08-semantic-gate.md`); the 0.55 gate and 0.21 floor are unchanged.
- 2026-12-08: **on by default**, so the title's "opt-in" no longer holds.
  - **Why.** Across the full private set, semantic vs lexical MRR@20 is −0.004 on screenshots and −0.008 on photos (2 photo queries lost to the no-match cutoff). Documents gain +0.44, audio/video +0.21, and the no-match false-positive rate falls from 1.00 to 0.12. A follow-up climb found no fusion change that closed the screenshot gap on test (Ledger `evals/hillclimb/ledgers/2026-12-08-semantic-default.md`), so the Owner chose to turn it on as is.
  - **Turning it off.** `--no-semantic`, `--semantic=false`, or `EIDX_SEMANTIC=0`. `mcp setup` and launchd plists pass `--no-semantic` only when it is off.
  - **When the model is unavailable.**
    - By default, Sync probes the model once. If it is unreachable or not pulled, Sync skips the stage with one stderr note instead of a per-Source error.
    - An explicit `--semantic` (or `EIDX_SEMANTIC=1`) keeps the old behaviour: the unavailable model is a reported Sync error.
    - Search on a Catalog with no text chunks never calls the embedder. Search with chunks still degrades to lexical + visual on any embedder failure.
  - **`eidx doctor`.** Gains a `semantic_search` check (off / model available / not pulled / Ollama unreachable).
  - **Evals.**
    - `eidx-eval` stays opt-in (`--semantic`), so the CI-gated `evals/baseline.json` keeps measuring the lexical + visual path.
    - The hill climb's `lexical` config now passes `--no-semantic` explicitly.
- 2026-12-08: **the no-match cutoff flags instead of emptying**, and request phrasing is stripped (Ledger `evals/hillclimb/ledgers/2026-12-08-broad-queries.md`).
  - **Why.** On 20 "find all X" requests the Owner wrote (wording kept private), the cutoff returned nothing for 9 with semantic on. Broad photo categories score like requests with no answer (top Clipstral cosine 0.18–0.20 vs the negatives' median of 0.17 and 95th percentile of 0.21), so no floor separates them.
  - **Search APIs.** `Catalog::search` stays strict (nothing when not confident). The new `Catalog::search_closest` returns `SearchOutcome { matches, confident }`.
  - **CLI and MCP.** CLI `search` shows the closest Matches with a stderr note. MCP `search` returns them with `"confident": false`.
  - **Request phrasing.** `strip_request_phrasing` drops openers like "find me all" and "list out any" plus a trailing "i have" before every pass.
  - **Results.** Relevant Items in the top 50 across the 20 requests rose from 209 to 338, and none returns empty. Private known-item `semantic` metrics rose slightly (test photo +0.019 on hit@1, R@10 and MRR), `lexical` is unchanged, and `neg_fp` is unchanged because it now counts only confident results. Both synthetic Baselines are unchanged.
- 2026-12-09: **the no-match visual floor is 0.24** (was 0.21; Ledger `evals/hillclimb/ledgers/2026-12-09-visual-floor.md`).
  - **Why.** On the supplementary negatives set, 11 of 12 confident dev false positives came from a visual-only top score between 0.21 and 0.24.
  - **Effect.** Only the `confident` flag (and strict `Catalog::search`, including triage by query) changes. CLI and MCP still return the same closest Matches in the same order. Some real visual-only matches in that band are now flagged as not confident; the Ledger counts them.
