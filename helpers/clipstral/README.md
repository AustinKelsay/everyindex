# Disposable Clipstral MLX Helper (ADR 0007)

This directory isolates local Apple Silicon MLX inference for Clipstral
(`notnotsamuel/mistral-multimodal-embed-1B-MLX`) behind a narrow NDJSON stdin/stdout
protocol so the Rust core stays decoupled and this entire folder can be removed once
native Rust or Ollama Clipstral support is available.

## Quick self-check (no weight download)

```bash
python3 helpers/clipstral/clipstral_embed.py --self-check
uv run --project helpers/clipstral helpers/clipstral/clipstral_embed.py --self-check
```

Search runs text and reference-image queries with `EIDX_CLIPSTRAL_CACHE_ONLY=1`
and offline settings for uv and Hugging Face. Use `--cache-only` for the same
weight resolution when running the helper directly. Sync can populate the cache.

## Protocol (NDJSON over stdin/stdout or warm Unix socket)

Run directly over stdin/stdout, or pass `--socket <PATH>` (managed by `helpers/warm_socket.py` and `eidx helper status|stop`) for low-latency warm queries (~18 ms warm after first search).

- `{"op": "ping"}` -> `{"ok": true, "model": "...", "dim": 1024}`
- `{"op": "embed_text", "text": "..."}` -> `{"ok": true, "embedding": [1024 floats]}`
- `{"op": "embed_image", "path": "/abs/path/to/img.png"}` -> `{"ok": true, "embedding": [1024 floats]}`
- `{"op": "embed_video_frames", "frames": ["/tmp/f01.jpg", ...]}` -> `{"ok": true, "embedding": [1024 floats]}`
