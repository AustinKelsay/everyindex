# ADR 0030 — Cross-platform HTTP visual embeddings

- **Status:** Accepted
- **Date:** 2026-12-19

## Decision

Allow the Owner to select a local loopback HTTP multimodal visual embedding Interpreter (`--visual-url` / `EIDX_VISUAL_URL`, optional `--visual-model` / `EIDX_VISUAL_MODEL`) on any platform (Linux, Intel Mac, Apple Silicon). Everyindex reuses the existing `local_http::Endpoint`, `ureq`, `serde_json`, and bounded image rendering (`render_bounded_image_jpeg` + pure-Rust JPEG/PNG dimension checks) with zero new Cargo dependencies, no Catalog schema changes (**v8**), and no Tailnet peer protocol changes.

```sh
export EIDX_VISUAL_URL=http://127.0.0.1:8082
export EIDX_VISUAL_MODEL=local-vision-embed
eidx doctor
eidx sync
eidx search "red barn at sunset"
eidx search --image ./reference.jpg
```

1. **Precedence and config propagation.**
   - `--visual-url` / `EIDX_VISUAL_URL` automatically enables visual embeddings and takes precedence over `--clipstral-cmd` / `EIDX_CLIPSTRAL_CMD`, then `--visual` / `--clipstral-helper` (the Apple Silicon MLX helper).
   - Setting `--visual-url` suppresses Clipstral MLX helper downloads and `doctor` `clipstral_helper` missing-helper warnings on Linux/Intel hosts.
   - Generated MCP (`eidx mcp setup`), `launchd`, and `systemd` Sync configurations forward `--visual-url` (and `--visual-model` when set) and omit Clipstral MLX flags when `--visual-url` is active.
   - Raycast strips `EIDX_VISUAL_URL` and `EIDX_VISUAL_MODEL` whenever visual search is disabled in preferences (matching `EIDX_CLIPSTRAL_*`, `EIDX_SEMANTIC_URL`, and `EIDX_RERANK_URL`).

2. **Privacy boundary and transport hardening.**
   - `--visual-url` is validated through `local_model_url`: HTTP(S) only, loopback-pinned (`127.0.0.1`, `[::1]`, or `localhost`) without DNS, proxies or redirects disabled, credentials and fragments rejected.
   - Validated before opening the Catalog on every command except `eidx doctor`, which reports bad or unreachable configurations in redacted checks without echoing URLs, model IDs, or response bodies.
   - Never transmits raw filesystem paths over HTTP; images and video frames are encoded as bounded `data:image/jpeg;base64,...` or `data:image/png;base64,...` data URLs (at most `1024px` on the longest edge and `4 MiB` raw per image; up to `16` evenly sampled frames and `16 MiB` total encoded data-URL payload per video Segment).
   - `eidx doctor` runs one synthetic text + 1x1 PNG `image_url` probe POST with a 2-second deadline and verifies two finite, nonzero 1,024-dimensional embeddings.

3. **OpenAI-compatible multimodal wire contract (`/v1/embeddings`).**
   - A bare origin or root path selects `/v1/embeddings`; non-root paths are used verbatim (matching ADR 0027).
   - When `--visual-model` is set (non-empty after trimming), `"model"` is included in the JSON request body; when unset, `"model"` is omitted so single-model local servers work without extra flags.
   - **Text query (`embed_text`):** `{"input": ["<query>"]}` (5 s timeout, 1 MiB response cap).
   - **Single image (`embed_image` / `embed_query_image`):** `{"input": [{"type": "image_url", "image_url": {"url": "data:image/...;base64,..."}}]}` (120 s timeout during Sync, 10 s during reference-image Search, 1 MiB response cap).
   - **Video Segment frames (`embed_video_frames`):** one batched request containing up to 16 `image_url` objects (120 s timeout, 4 MiB response cap). Each returned frame embedding is validated and L2-normalized, then mean-pooled in `f64` and L2-normalized into one 1,024-dimensional unit vector.
   - **Response validation:** `{"data": [{"index": 0, "embedding": [...]}]}` must contain a complete `0..N` index permutation; every vector must be finite, nonzero, and 1,024-dimensional (`CLIPSTRAL_EMBEDDING_DIM`). Invalid or failed responses never retry under an alternate format and never mutate existing stored vectors.

4. **Visual embedding space isolation.**
   - `HttpVisualEmbeddingInterpreter` uses interpreter identity `name = "http_visual"` and `version = "v1:<model>"` (or `"v1:default"` when `--visual-model` is omitted), distinct from `"clipstral_mlx"`.
   - Local visual kNN search (`search_visual_knn` and `active_embedding_count`, including local retrieval when Tailnet peers are enabled) filters `http_visual` searches strictly by `('http_visual', version)` (matching both image embeddings and `+video-frames-v2` video Segment embeddings) and excludes `http_visual` rows from `clipstral_mlx` searches, preventing mixed-space cosine comparisons across backends or `--visual-model` changes while keeping Clipstral weight-preset compatibility intact. Changing `--visual-model` triggers automatic backfill on the next `eidx sync`.
   - Federated Tailnet peer search retains wire-compatible `QueryVectors` with no protocol change.

## Considered Options

- **Pass filesystem paths over HTTP:** Rejected. Raw paths leak host layout, fail across containers/namespaces, and diverge from standard OpenAI multimodal `/v1/embeddings` servers.
- **Retry alternate JSON schemas on HTTP 400/422:** Rejected for the same reason as ADR 0027 — never replay private images or queries twice to a server.
- **Expose custom vector dimensions per server:** Rejected for now because `sqlite-vec` `vec_embeddings` uses a fixed 1,024-dimension schema (`CLIPSTRAL_EMBEDDING_DIM`), avoiding a Catalog schema migration.

## Consequences

- Linux and Intel Mac installations gain full multimodal photo and video-frame search alongside OCR (ADR 0025), `systemd` Sync (ADR 0026), HTTP text embeddings and reranking (ADR 0027), and OpenDocument extraction (ADR 0029).
- Owners must serve a 1,024-dimensional multimodal text+image embedding model on loopback and supply a distinct `--visual-model` ID whenever swapping model weights behind an alias.
