# ADR 0027 — Cross-platform HTTP reranking and embeddings

**Accepted on 2026-12-19**

## Decision

Allow the Owner to select two independent on-host HTTP Interpreters on any platform. Everyindex uses the existing `ureq` and `serde_json` dependencies. The Owner runs the servers and provisions the models. Catalog schema v7, the Tailnet protocol, ranking weights and confidence thresholds stay unchanged.

For example, with a local embedding server on port 8080 and a reranker on port 8081, use the model IDs those servers actually serve.

```sh
export EIDX_SEMANTIC_URL=http://127.0.0.1:8080
export EIDX_SEMANTIC_MODEL=Qwen/Qwen3-Embedding-0.6B
export EIDX_RERANK_URL=http://127.0.0.1:8081
export EIDX_RERANK_MODEL=local-reranker
eidx doctor
eidx sync --no-scan
eidx search "greenhouse receipt"
```

Use `eidx sync` for new Sources. On an existing Catalog, `sync --no-scan` embeds stored Interpretations without opening Source files. Use the same settings for Sync and search. CLI flags override the corresponding environment variables. Generated MCP and launchd configurations carry the selected settings.

### Privacy boundary

Both new URLs must use HTTP or HTTPS with `127.0.0.1`, `[::1]` or `localhost`. The transport pins socket addresses to loopback without DNS, disables proxies and redirects, and rejects credentials and fragments. It retains the host for TLS verification. The server receives private input, so use a trusted service that keeps inference on the machine. Everyindex cannot control logging or forwarding inside that process. Keep secrets out of URLs and model names because generated configs contain those values.

Doctor sends one synthetic POST per enabled HTTP Interpreter with a two-second deadline. The response must satisfy the inference contract. Reports omit endpoint URLs, model IDs and response bodies. Setup dry runs make no requests. The existing local Ollama model-list probe for Clef remains independent. The transport policy for the two new URLs does not change the legacy Ollama inference configuration.

### Reranking

`--rerank-url` / `EIDX_RERANK_URL` takes precedence over `EIDX_RERANK_CMD`, then the default Apple Silicon MLX helper. Setting the URL suppresses both Sync prefetch and `fetch-rerank-model`. HTTP scores only text passages, including eligible stored OCR and transcripts. The optional MLX image pass remains specific to the helper. The existing reranking switches still apply.

- A bare origin or root path selects `/v1/rerank`. Non-root routes are used as supplied. The exact `/rerank` route (also with a trailing slash) selects TEI's `{"query":"q","texts":["a","b"]}`. All other routes use `{"query":"q","documents":["a","b"]}`. Set `--rerank-model` / `EIDX_RERANK_MODEL` to add `model`. Leave it unset for servers that infer the model.
- Accept `{"results":[{"index":1,"relevance_score":0.91},{"index":0,"score":0.1}]}` or a bare array of those rows. Require exactly one finite score for every zero-based input index and restore input order.
- Fusion uses probabilities. If any score is outside `[0,1]`, apply sigmoid to **every** score in the batch. Otherwise use all scores unchanged. Raw logits entirely inside that interval are indistinguishable from probabilities. Prefer server-side probability output for consistent calibration.
- A failed request, a malformed response, a response over 1 MiB or a three-second timeout leaves the base Matches intact. The next query can retry. No private passage is replayed to a different backend.

### Semantic search

`--semantic-url` / `EIDX_SEMANTIC_URL` selects OpenAI-compatible embeddings. A root path selects `/v1/embeddings`. Other paths are used as supplied. Without the URL, semantic search still uses Ollama `/api/embed` with `--ollama-url` / `EIDX_OLLAMA_URL`. Both use `--semantic-model` / `EIDX_SEMANTIC_MODEL`, defaulting to `qwen3-embedding:0.6b`. Clef continues to use Ollama.

- POST `{"model":"local","input":["a","b"]}` in batches of up to 16. Each row in `data` must have an input `index` and a numeric `embedding` array. Require a complete permutation, restore order and L2-normalize finite, nonzero 1,024-dimensional vectors. Responses are bounded to 4 MiB per batch. Document batches have 120 seconds and query embeddings have five seconds.
- Only model IDs containing `qwen3-embedding` (case-insensitive) receive the existing Qwen query instruction. Other models receive the plain query. Document inputs never receive an instruction.
- `openai_embed` and version `v1:<model>+<chunking recipe>` distinguish these vectors from `ollama_embed`. The existing Sync transaction replaces an Item's vectors and completion marker together after validation. Search filters by the same identity. A changed model ID triggers backfill. Use a new ID when replacing weights behind an alias. URLs are deployment details and never enter the model identity sent to peers.
- An unavailable backend skips default semantic Sync with a note. Explicit `--semantic` retains the existing error reporting. Search continues with the available lexical and visual signals.

## Considered Options

- Bundling a native model runtime would add build and distribution dependencies to every installation.
- Retrying different request formats on errors could submit private inputs twice. An explicit path convention makes the request predictable.
- Rejecting all raw logits would exclude some local servers. Applying sigmoid per outlier could invert score ordering within a batch.

## Consequences

Linux and Intel Mac installations can run both text stages with compatible servers. The Owner must choose models that fit the existing vector dimension and relevance thresholds. Alternate model quality needs evaluation on the intended workload. The offline tests exercise transport, validation, readiness, Sync, CLI and MCP behavior without downloading weights.
