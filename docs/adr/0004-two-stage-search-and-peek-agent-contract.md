# Two-stage Search and Peek agent contract

Agent retrieval is strictly split into two calls: `search` returns a compact ranked list of **Matches** (locator, **Source**, timestamp if a **Segment**, relevance score, and brief label), and `peek` inspects one or a few chosen **Matches** with bounded detail (a single keyframe, short OCR/transcript excerpt, or **Decisions**). Returning raw files or full extracted text inside search results would flood an **Agent**'s context window and degrade reasoning.

## Considered Options

- **Single-call RAG dump returning full text/images per hit:** Rejected because multimodal hits (high-res images, video frames, long PDFs) rapidly exhaust agent context budgets when 10–50 candidates match.

## Amendments / Current State

- MCP retrieval and list bounds: `search` limit `1..=50` **Matches**, with `max_snippet_chars` clamped at the MCP boundary to `1..=400` (the **Catalog** enforces an effective minimum snippet budget of `16` chars); `peek` `max_chars` `1..=4 000` (default `1 000`) applied **per Interpretation excerpt or transcript slice**, and `keyframe_max_dim` `64..=1 024` px (default `512`); `triage` limit `1..=100`; `action_status` `limit` `1..=100` (default `25`), applied both when listing plans/journal rows and to top-level `journal_entries` for a single plan. By contrast, `propose_action_plan` and `action_status.plan` return full `actions` arrays, `execute_action_plan` returns full `journal_entries`, and `undo_action` returns full `restored` arrays without retrieval caps.
- **Peek** views are `metadata`, `excerpts`, `ocr`, `keyframe`, `transcript`, and `decisions`.
