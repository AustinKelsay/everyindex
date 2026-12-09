# Rust core with a disposable Python helper for Clipstral

We build the core engine—CLI, MCP server, SQLite **Catalog**, **Connectors**, Ollama **Decision model** client, and **Action journal**—in Rust, and isolate Python (`uv` + `mlx-vlm`) to a tiny disposable helper invoked solely for Clipstral image and video **Segment** embeddings. Clef runs locally through the **Owner**'s existing Ollama server (`/v1/systemone`), and OCR uses native macOS Apple Vision without requiring Python.

## Considered Options

- **Pure Rust from day one:** Rejected right now because Clipstral (`Mistral-Multimodal-Embed-1B`) uses a new 24-layer ViT + 4-layer 3D-RoPE video architecture that currently has ready-to-run Apple Silicon support only in Python (`mlx-vlm` / `transformers`); hand-porting it to `candle` or `mlx-rs` would block dogfooding.
- **Pure Python (`uv`):** Rejected because the **Owner** prefers a compiled, Distill-style Rust core for fast CLI/MCP startup and long-term durability while keeping the Python footprint minimal and replaceable.

## Consequences

- The Clipstral boundary must stay a narrow JSON/stdin-stdout or local-socket embedding contract so the Python helper can be deleted cleanly once Ollama or Rust (`candle` / `mlx-rs`) adds native Clipstral support.

## Amendments / Current State

- Python is confined to disposable local helpers: Clipstral (`helpers/clipstral/`, `uv` + `mlx-vlm`, default preset `8bit`) and the opt-in search Reranker (`helpers/rerank/`, `uv` + `mlx-lm`; [ADR 0014](0014-conservative-local-search-reranker.md)). The latter extends the original Clipstral-only boundary without adding Python to the Rust core or Sync.
- Other local **Interpreters** shell out to native binaries: Poppler `pdftotext`, `ffmpeg`/`ffprobe`, and `whisper-cli` (whisper.cpp).
- Apple Vision OCR is compiled Objective-C (`native/apple_vision_ocr.m` via `build.rs`).
- The Rust crate is now `everyindex` (binaries `eidx` and `eidx-eval`). ADR 0011 removed the **Action journal** from the Rust core.
