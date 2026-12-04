# 01: Runtime stack and local model hosting boundary

Type: grilling
Status: resolved
Blocked by: 02, 05

## Question

Given the local MLX/Clef benchmark results (ticket `02`) and **Catalog** storage evaluation (ticket `05`), what primary language and process architecture should `organize-everything` use?

Key options to weigh:
- **Pure Python (`uv`)** for CLI, MCP server, **Catalog**, and native MLX/Clef hosting (fastest path to prototype; one process).
- **Rust core + local Python MLX/Clef sidecar** (mirrors Distill's Rust daemon discipline and fast native CLI/MCP, while keeping Apple Silicon MLX models in Python).
- **TypeScript (`bun`/`node`) MCP/CLI + Python MLX/Clef sidecar** (fast MCP ergonomics, two runtimes to maintain).

Deliverable: Pick one stack, record an ADR in `docs/adr/`, and unblock v1 ticket `01`.

## Answer

Selected **Option B: Rust core + tiny disposable Python helper strictly for Clipstral** (recorded in ADR 0007).

- **Rust core:** CLI, MCP server, SQLite + FTS5 + `sqlite-vec` **Catalog**, **Connectors**, Ollama `/v1/systemone` client for Clef, **Action plans**, **Approval policy**, and **Action journal** undo.
- **Disposable Python helper:** A minimal local `uv`/`mlx-vlm` helper invoked strictly for Clipstral image/video **Segment** embeddings (`notnotsamuel/mistral-multimodal-embed-1B-MLX`), designed to be deleted once Ollama or Rust (`candle`/`mlx-rs`) ships native Clipstral support.
- **Local OCR:** Built-in macOS Apple Vision (callable natively from Rust/Swift without needing Python).
