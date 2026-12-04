# 01: Runtime stack and local model hosting boundary

Type: grilling
Status: open
Blocked by: 02, 05

## Question

Given the local MLX/Clef benchmark results (ticket `02`) and **Catalog** storage evaluation (ticket `05`), what primary language and process architecture should `organize-everything` use?

Key options to weigh:
- **Pure Python (`uv`)** for CLI, MCP server, **Catalog**, and native MLX/Clef hosting (fastest path to prototype; one process).
- **Rust core + local Python MLX/Clef sidecar** (mirrors Distill's Rust daemon discipline and fast native CLI/MCP, while keeping Apple Silicon MLX models in Python).
- **TypeScript (`bun`/`node`) MCP/CLI + Python MLX/Clef sidecar** (fast MCP ergonomics, two runtimes to maintain).

Deliverable: Pick one stack, record an ADR in `docs/adr/`, and unblock v1 ticket `01`.
