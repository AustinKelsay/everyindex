# Two-stage Search and Peek agent contract

Agent retrieval is strictly split into two calls: `search` returns a compact ranked list of **Matches** (locator, **Source**, timestamp if a **Segment**, relevance score, and brief label), and `peek` inspects one or a few chosen **Matches** with bounded detail (a single keyframe, short OCR/transcript excerpt, or **Decisions**). Returning raw files or full extracted text inside search results would flood an **Agent**'s context window and degrade reasoning.

## Considered Options

- **Single-call RAG dump returning full text/images per hit:** Rejected because multimodal hits (high-res images, video frames, long PDFs) rapidly exhaust agent context budgets when 10–50 candidates match.

## Amendments / Current State

- MCP retrieval and list bounds: `search` limit `1..=50` **Matches** and per-**Match** snippet `1..=400` chars; `peek` `max_chars` `1..=4 000` (default `1 000`) applied **per Interpretation excerpt or transcript slice**, and `keyframe_max_dim` `64..=1 024` px (default `512`); `triage` and `action_status` list limits `1..=100`. **Action plan** responses (`propose_action_plan`, `execute_action_plan`, `undo_action`, single-plan `action_status`) return their full action and journal arrays without retrieval caps.
- **Peek** views are `metadata`, `excerpts`, `ocr`, `keyframe`, `transcript`, and `decisions`.
