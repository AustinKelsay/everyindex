# Conservative local search reranking

Use Qwen3-Reranker-0.6B (Apache-2.0), MLX 4-bit, as a local search-time
**Reranker** after existing retrieval, fusion, filtering, and exact-duplicate
handling. It shipped opt-in in v0.2.4 and is on by default since the 2026-12-09
amendment below (`--no-rerank` or `EIDX_RERANK=0` turns it off; MCP `rerank: true|false`
overrides per request). Keep the original confidence decision and Match scores. Failure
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

## 2026-12-09 (later): On by default

The three preconditions above are met, so reranking is on by default, mirroring how
semantic search became the default (ADR 0012). `--rerank` defaults to true; `--no-rerank`,
`--rerank=false`, and `EIDX_RERANK=0` turn it off, `eidx mcp setup` and the LaunchAgent
forward `--no-rerank` only when it is off, and the MCP `rerank` parameter still overrides
each request.

- **No first-search download.** Search never fetches weights. The Rust client checks the
  Hugging Face cache for the pinned revision (or `EIDX_RERANK_MODEL_PATH`) and the helper
  script before spawning anything, and the helper loads weights with `local_files_only`.
  A missing model skips reranking silently, and reranking starts working as soon as the
  cache is filled, even in a running MCP server. `eidx sync` fetches a missing model after
  indexing (one stderr note; a failed download is a note, not a Sync error), so the
  LaunchAgent does the 335 MB download in the background. `eidx fetch-rerank-model` does it
  on demand, and `eidx doctor` reports `rerank_model` as cached or missing with that command.
- **No retry storm.** Anything but macOS on Apple Silicon never spawns the helper. A helper
  that fails before its first successful model request (launch failure, MLX import error,
  startup timeout) is disabled for the rest of that process. After a successful start,
  timeouts and crashes keep the lazy respawn on the next call.
- **Screenshots.** Images are no longer all excluded from the top-five slots: an image
  with at least 100 characters of stored OCR text takes part like a text slot, and images
  with less (photos) keep their position. Three variants ran on dev only: none (v0.2.4),
  source-kind screenshots (any non-Apple-Photos image), and OCR >= 100 characters
  (every dev photo target has at most 59 OCR characters, every screenshot target at least
  79). OCR >= 100 won on dev (screenshot hit@1 0.643 -> 0.679, photos identical, documents and
  audio/video up) and is the simplest. Metrics are in the
  [ledger](../../evals/hillclimb/ledgers/2026-12-09-rerank-default.md).
- **Held-out gate**, run once: `rerank` CHECK PASS against the committed Baseline before it was
  regenerated (see the ledger). Only the `rerank` Baseline entry changed; `lexical` and `semantic` are
  byte-identical and now run with `--no-rerank`.

## 2026-12-15 to 2026-12-20: Unified multimodal 2B-VL reranker & cross-platform HTTP reranking

- The three-model MLX stack (`0.6B` text + `4B` deep + `2B-VL` visual) was consolidated into a single unified multimodal reranker (`Qwen3-VL-Reranker-2B-mlx-4bit`, `1.8 GB`) handling text, screenshots, photos, and video keyframes over a warm Unix socket (`helpers/warm_socket.py`).
- `src/catalog/search/rerank.rs` now returns `RerankEvidence` calibrating search confidence (rescuing low-confidence candidates clearing the cross-encoder floor and vetoing high-lexical false positives below the veto floor).
- On Linux and macOS, optional loopback HTTP text reranking (`--rerank-url` / `EIDX_RERANK_URL` / `config.toml`, ADR 0027) provides cross-platform reranking without MLX.

Real-use evidence beyond the one private corpus is still thin: gains on the held-out split
are documents (+0.077 hit@1), one screenshot query and one audio/video query, with no
photo or confidence change. Paired warm latency is roughly +50-60 ms p50 and +90-105 ms p95
per search now that image slots reach the model.

### Review corrections (2026-12-09, default-on)

- A slow cold first load that exceeds the 120-second first-request deadline is a startup
  failure: reranking is disabled for the rest of that process (restart the MCP server to
  retry). While the first reranked search loads the model it holds the worker lock, so
  concurrent searches in that process wait for it.
- "Cached" means complete: `config.json`, `tokenizer.json`, `tokenizer_config.json`, and every
  weight shard. `eidx fetch-rerank-model` completes a partial snapshot instead of reporting it
  cached.
- The Sync prefetch has a 10-minute deadline (`RERANK_FETCH_TIMEOUT`); a timeout or failure is a
  `note:` carrying the last stderr lines, never a Sync error. The explicit command has no deadline.
- `eidx launchd install/print` forwards `HF_HOME`, `HF_HUB_CACHE` and `EIDX_RERANK_MODEL_PATH`
  when set, so the LaunchAgent downloads into the cache search checks.
- Agent evals (`eidx-eval`) write `--no-rerank` into the MCP server config, so they never start
  the helper.
