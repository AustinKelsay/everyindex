# Conservative opt-in local search reranking

Use Qwen3-Reranker-0.6B (Apache-2.0), MLX 4-bit, as an opt-in local search-time
**Reranker** after existing retrieval, fusion, filtering, and exact-duplicate
handling. The default stays off (`--rerank`, `EIDX_RERANK=1`, or MCP `rerank: true`
enables it). Keep the original confidence decision and Match scores. Failure
returns the original Matches exactly.

Only non-image text-bearing slots within the first five fused Matches participate.
Add at most the top three unique Items from content-only transcript OR retrieval,
scoped and filtered like the original query. Retain every image position within
the first five; skip the model when no text slot qualifies. Select a query-sensitive
240-word passage from stored text/PDF/OCR/transcript Interpretations, in windows
with 160-word stride. Ignore passages shorter than 20 characters. Score candidates
with `0.75*p(yes) + 0.25/(1+rank/10)`; new transcript candidates use rank `20+OR_rank`.
Stable sorting retains ties. Original tail Matches retain their relative order;
displaced text candidates can fill remaining result capacity.

## Considered Options

- Rerank all text-bearing top-ten slots or use a weaker rank prior: phase-1 dev
  experiments improved document retrieval but hurt photos.
- Gate on a non-image leader: avoids image movement but misses useful transcript
  promotions beneath an image leader.
- Conservative top-five slots with a rank prior: selected on dev before test;
  preserved photo and screenshot metrics while improving documents and AV.
- Native Rust model serving: defer until the MLX implementation can be replaced
  without changing the narrow `RerankInterpreter` Seam.

## Consequences

- Extends ADR 0007's disposable Python boundary to a second helper, separate from
  Clipstral. It receives only bounded query/passages over a persistent locked NDJSON
  pipe, uses at most eight passages per model batch and 512 input tokens, and never
  accesses Sources. Sync and its LaunchAgent need no reranking flags.
- Model weights are downloaded to the Hugging Face cache on first use, pinned to
  a revision; a local directory override avoids repeat downloads. They are never
  committed or packaged. Python dependencies are locked. Inference is local and
  helper diagnostics never echo private inputs (ADR 0006).
- A 120-second wall-clock transaction deadline bounds startup/download/inference;
  protocol or transport failures discard the worker so future calls can restart.
  All preparation and model failures silently retain the un-reranked results.
- Relevance probabilities do not calibrate confidence or no-match detection.
  Small AV buckets and quantized batch-dependent numerical variation remain
  limitations. The private dev reproduction and one final test gate are recorded
  in the climb Ledger (ADR 0013); no test-driven tuning is allowed.

## Amendments / Current State

The production Interface preserves Segment Matches, including repeated Items. The
phase-1 offline ranking experiment deduplicated by Item before taking five slots.
This explains a small dev AV tail-MRR difference; the top-five image-position and
confidence invariants take precedence over changing the existing Segment contract.

### Review corrections (2026-12-09)

Reranking receives the complete filtered, duplicate-demoted fused window, regardless
of the requested result limit. Reapply exact-duplicate pushdown after reranking,
then truncate once. Each `(item_id, segment_id)` candidate gets its own fused rank
prior; repeated Segments share only the Item's model probability.

The phase-1 `experiment.py` used `ranks.get(iid, 20 + or_rank)`: an OR candidate
already present in the fused tail keeps that fused rank, and only a new candidate
gets `20+OR_rank`. Production retains that measured rule. This corrects the more
broadly worded "new transcript candidates" description above without changing the
measured algorithm. The transcript cutoff counts the top three eligible unique
Items after Source, media, Decision and passage eligibility checks.

The original single 120-second deadline is superseded: each worker's first model
request gets 120 seconds for startup/download/model loading; a ping does not consume
that allowance. Subsequent requests get 3 seconds. Thirty warm eight-passage
synthetic batches measured 63.0 ms p50, 66.0 ms p95 and 66.3 ms maximum; cached cold
startup measured 1,555.0 ms. The warm deadline leaves substantial scheduling margin.
Timeout, transport, protocol and invalid-score failures discard the worker under
the transaction lock, silently preserve the original search, and respawn only on
the next call. Cleanup can add up to 300 ms. Each replacement worker receives its
own first-request loading allowance. Disabled CLI search performs no reranker
path resolution, filesystem probes or adapter construction.

## 2026-12-09: Stays opt-in for v0.2.4

The Owner left the default to the maintainer. Reranking stays opt-in. Before it can become the default:

- The first search must not block on the one-time 335 MB model download (up to the 120-second first-request allowance). Fetch the model during install or `eidx doctor`, or skip reranking until the model is cached.
- A machine that can't run the helper (no Apple Silicon or MLX) must stop retrying after the first failure, for example by caching the failure per process, rather than respawning the helper on every search.
- The gain should hold up in real use, not only on the one private corpus behind the gate (+0.017 hit@1, +0.046 for documents, no losses).
