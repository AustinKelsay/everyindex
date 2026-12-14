# Federated search and Peek over a Tailnet

**Status:** Accepted. Extends the opt-in Privacy boundary of ADR 0006 and the two-stage retrieval contract of ADR 0004.

An **Owner** can serve an existing **Catalog** and explicitly register it on another machine. Each machine indexes its own **Sources**. The caller sends text and filters to enabled peers in parallel with local retrieval, merges **Matches** by descending score, and routes a later **Peek** to one machine. No source file, reference image, embedding table, or Catalog is replicated. **Connectors** can still materialize temporary media on the serving machine for an ordinary bounded Peek (ADR 0002).

## Considered Options

- Replicating Catalogs would expose every indexed Interpretation and require coordinating Sync, schema upgrades, and machine-local identifiers.
- Discovering every machine on a Tailnet would disclose queries to machines the Owner had never selected. Explicit registration makes the recipient list inspectable.
- Forwarding MCP would also expose triage and optional logging. A dedicated one-hop HTTP interface keeps those operations local.

## Consequences

- The Owner trusts each registered machine with queries and filters, and each authorized caller with searchable data from the entire served Catalog. Repeated Peeks can page through stored text. Access is machine-wide. Restrict Tailscale access and use separate high-entropy bearer tokens. HTTP relies on Tailnet transport protection. Address validation alone cannot establish network identity.
- The listener accepts loopback and Tailscale addresses by default. The client accepts those addresses and valid MagicDNS names, checks DNS results at connection time, disables proxies and follows no redirects. Non-loopback serving requires a token by default. The separate overrides are `--allow-non-tailnet` for addressing and `--no-auth` for authentication.
- A mode-0600 `peers.json` beside the Catalog holds peer names, origins, enabled flags, optional credentials or environment variable names, and any explicit address override. A lock serializes atomic replacements. Trust and protect this directory like the Catalog itself. No SQLite migration is needed.
- The four routes are `GET /v1/health`, `GET /v1/status`, `POST /v1/search` and `POST /v1/peek`. Each data request opens the local Catalog read-only. Search uses its built-in retrieval and filters without starting model helpers. The server never forwards requests, logs queries, or runs triage. The wire limits follow MCP, including 50 Matches, 400 snippet characters, 4,000 characters per excerpt or transcript, and a 1,024-pixel keyframe.
- `peer://name/` prefixes an opaque locator. Preserve the slash on an absolute path and the full Segment suffix. Item and Segment IDs are scoped to a Catalog. The local Query log and marks cover local searches only, avoiding collisions between machines.
- Scores from different Catalogs can have different distributions. The merge uses raw scores, then local before remote, then peer name, retaining each machine's order on ties. Confidence is true if any responding Catalog is confident. A failed peer yields a warning and leaves the other results available.

## Amendments / Current State

The checksum-verified installer supports Apple Silicon macOS and glibc Linux on x86_64 and aarch64. After Sync, `eidx peer service install --generate-token` runs the same one-hop listener as a per-user LaunchAgent (`com.everyindex.peer`) or systemd unit (`everyindex-peer.service`). It resolves the Tailnet IPv4 at startup unless given an explicit bind. Login starts the service. Linux lingering can start the user manager at boot.

Only the token file path enters service configuration. The default `peer.token` beside the Catalog is generated atomically with mode 0600 and requires `--force` for rotation. A persistent service accepts `--no-auth` only on explicit loopback. `peer service print` previews the configuration, `status` checks the local manager, and `uninstall` retains credentials and the Catalog. Doctor checks local readiness without contacting peers.

### Caller-side embeddings and unified reranking

The caller now embeds a text query or local reference image once, including when targeting a single peer. JSON `POST /v1/search` accepts optional `semantic_embedding`, `semantic_model`, `visual_embedding`, `min_visual_similarity`, `visual_only` and `include_rerank_context`. A reference search sends the normalized visual vector and filters. The image, path and self-exclusion ID stay local. Treat embeddings as sensitive query data. JSON searches have a 256 KiB request budget and each vector must be finite, nonzero and at most 4,096 floats. Responses are bounded to 10 MiB.

Each machine plans dates and places against its Catalog and uses the same lexical retrieval, sqlite-vec search, fusion and filters. Dense search matches the stored Interpreter name and version. The model key encodes the byte length of the name, a colon, the name and the version, so model tags can contain colons. Missing or incompatible vectors skip their lane. Peers run no Python, MLX or Ollama inference. HTTP 400 on an extended text search triggers one v0.3.0 lexical retry without extension fields. A reference search has no lexical fallback.

With reranking enabled and available, each peer may return retrieval evidence, OCR length, preview eligibility and a passage of up to 2,000 characters per Match. The caller interleaves Catalog ranks, then applies the local two-stage model and confidence rules once across machine-scoped Item IDs. Up to five visual slots can use parallel authenticated keyframe-only Peeks at 384 px. Automatic Peeks set `rerank_preview` to use preview-only materialization. They skip rclone and confident video transcripts. A failed preview leaves its slot in place. Internal passages and previews stay out of CLI and MCP search results. Without reranking the original score merge remains in effect. Local-only searches and searches without enabled peers still call `Catalog::search_closest` directly.
