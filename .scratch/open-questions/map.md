# Wayfinder Map: Unblock v1 Implementation

## Destination

Resolve the six critical architectural and ergonomic questions required to flip the v1 tracer-bullet tickets in `.scratch/v1-local-tracer-bullet/issues/` from `needs-info` to `ready-for-agent` and start building slice `01`.

## Notes

- Domain language: `GLOSSARY.md`; settled trade-offs: `docs/adr/0001`–`0006`.
- Local hardware target: Apple Silicon Mac (128 GB unified memory, macOS 26.7.3) with `python3`, `uv`, `cargo`, `node`, `bun`, and `ffmpeg` available locally.
- Consult `/grilling` + `/domain-modeling` for `grilling` tickets, `/research` for `research` tickets, and `/prototype` for `prototype` tickets.
- Keep answers crisp and concrete; graduate any newly settled hard-to-reverse decision into `docs/adr/`.

## Decisions so far

<!-- One line per resolved ticket: - [<closed ticket title>](./issues/<file>): <one-line gist> -->
- [06: Initial dogfood Source and v1 success bar](./issues/06-initial-dogfood-dataset-and-success-bar.md): Use `~/Desktop/Screens` + `~/Downloads` as the first test pile; v1 works when an **Agent** can find exact screenshot/PDF text, find a visual moment in a screen recording, and triage clutter with Clef into an undoable **Action plan**.
- [04: Approval policy UX and quick-undo ergonomics](./issues/04-approval-ux-and-undo-ergonomics.md): Use standard MCP tool annotations (`readOnlyHint` vs. write) and let the calling **Agent** harness handle normal approvals—no custom out-of-band lock or menu-bar app—backed by previewable **Action plans**, no permanent delete, and one-step `oe undo` via the **Action journal**.
- [03: Cloud Connector strategy (rclone vs. native APIs) and first external Source](./issues/03-cloud-connector-strategy-rclone-vs-native.md): Use native macOS access for Apple (iCloud Drive / Apple Photos) first, and wrap local `rclone` for Google Drive and other external clouds next.
- [02: Verify Clipstral MLX and Clef open weights locally on Apple Silicon](./issues/02-clipstral-and-clef-local-mlx-benchmark.md): Standardize v1 local **Interpreters** on `mlx-vlm` for Clipstral (`notnotsamuel/mistral-multimodal-embed-1B-MLX`), existing local Ollama (`0.40.19`) for `clef-flash` (swappable to `clef` 27B), and macOS Apple Vision for OCR.
- [05: Local Catalog storage and hybrid vector/lexical engine](./issues/05-catalog-storage-and-vector-engine.md): Use single-file **SQLite + FTS5 + `sqlite-vec`** for hybrid keyword + vector search, **Decisions**, sync state, and the transactional **Action journal**.
- [01: Runtime stack and local model hosting boundary](./issues/01-runtime-stack-and-model-hosting.md): Build the core in **Rust** (CLI, MCP, SQLite **Catalog**, **Connectors**, Ollama Clef client, **Action journal**) with a tiny disposable Python (`mlx-vlm`) helper strictly for Clipstral until native Rust/Ollama support arrives.

## Not yet specified

- ~~**Background sync rhythm**~~: settled by `.scratch/ops-hardening-and-watch/`. Interval polling via `oe watch`, plus a `launchd` LaunchAgent using `WatchPaths` with a `StartInterval` fallback.
- **Web / local Firecrawl capture Connector:** How saved URLs or local web crawls enter the **Catalog** alongside files and media (likely a v1.1 spec after local + first cloud **Connector** work).
- **Optional LLM summarizer routing:** Which local or privacy-preserving LLM handles selective summarization once Clef **Decisions** filter a long message list or document set.
- **Thin human preview UI:** Whether a tiny Spotlight/QuickLook preview surface is needed once the **Agent** interface is running daily.

## Out of scope

- Full desktop GUI workspace (ruled out of v1 by ADR 0001).
- Central managed file vault copying source **Items** (ruled out by ADR 0002).
- Permanent deletion by **Agents** (ruled out by ADR 0005).
- Per-folder ACLs or inline caller redaction in v1 (ruled out by ADR 0006).
