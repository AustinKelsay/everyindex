# Two-stage Search and Peek agent contract

Agent retrieval is strictly split into two calls: `search` returns a compact ranked list of **Matches** (locator, **Source**, timestamp if a **Segment**, relevance score, and brief label), and `peek` inspects one or a few chosen **Matches** with bounded detail (a single keyframe, short OCR/transcript excerpt, or **Decisions**). Returning raw files or full extracted text inside search results would flood an **Agent**'s context window and degrade reasoning.

## Considered Options

- **Single-call RAG dump returning full text/images per hit:** Rejected because multimodal hits (high-res images, video frames, long PDFs) rapidly exhaust agent context budgets when 10–50 candidates match.

## Amendments / Current State

- Since ADR 0011 the MCP server exposes exactly three tools: `search`, `peek`, and `triage`. The former `propose_action_plan`, `execute_action_plan`, `action_status`, and `undo_action` tools are gone.
- MCP bounds (`src/mcp/mod.rs`), hard-clamped at the server with a `clamped` flag in the response:
  - `search`: `limit` `1..=50` **Matches** (default `10`); `max_snippet_chars` `1..=400` (default `180`). The **Catalog** then floors the effective snippet budget at `16` chars.
  - `peek`: `max_chars` `1..=4 000` (default `1 000`) applied **per Interpretation** excerpt or transcript slice; `keyframe_max_dim` `64..=1 024` px (default `512`).
  - `triage`: `limit` `1..=100` Catalog candidates (default `50`); `top_k` is clamped to `1..=100` and `messages` are truncated to the first `100`.
- **Peek** views are `metadata`, `excerpts`, `ocr`, `keyframe`, `transcript`, and `decisions`.
