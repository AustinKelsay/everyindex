# Two-stage Search and Peek agent contract

Agent retrieval is strictly split into two calls: `search` returns a compact ranked list of **Matches** (locator, **Source**, timestamp if a **Segment**, relevance score, and brief label), and `peek` inspects one or a few chosen **Matches** with bounded detail (a single keyframe, short OCR/transcript excerpt, or **Decisions**). Returning raw files or full extracted text inside search results would flood an **Agent**'s context window and degrade reasoning.

## Considered Options

- **Single-call RAG dump returning full text/images per hit:** Rejected because multimodal hits (high-res images, video frames, long PDFs) rapidly exhaust agent context budgets when 10–50 candidates match.

## Amendments / Current State

- The MCP server caps every reply: `search` ≤ 50 **Matches**, snippets ≤ 400 chars, `peek` ≤ 4 000 chars, keyframes 64–1 024 px.
- **Peek** views are `metadata`, `excerpts`, `ocr`, `keyframe`, `transcript`, and `decisions`.
