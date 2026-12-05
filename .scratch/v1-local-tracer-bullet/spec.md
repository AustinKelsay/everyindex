# Spec: Local Multimodal Catalog & Agent Action Interface (v1)

**Status:** done (implemented on branch `feat/v1-local-tracer-bullet` through `e4f00f1`; all 7 tracer-bullet tickets merged, two-axis code review completed and addressed)

## Problem Statement

The **Owner** has thousands of documents, screenshots, photos, video clips, and screen recordings scattered across local Mac folders, iCloud, and Google **Sources**. Existing tools either handle only one silo (photo libraries, text-only note apps), duplicate terabytes of files into proprietary vaults, require cloud uploads of private personal media, or lack a safe interface that **Agents** can use to find moments inside media and reorganize clutter.

## Solution

Build `organize-everything` as a local, private, agent-first engine on macOS that keeps an in-place **Catalog** pointing at **Items** in their native **Sources** without hoarding copies. Specialized local **Interpreters**—Clipstral for visual/video **Segments**, local OCR and speech-to-text for exact words, and a local multimodal **Decision model** (Clef) for fast calibrated triage—populate the **Catalog**. **Agents** interact through a clean two-stage `search` and `peek` contract to find exact files or video timestamps without context bloat, and propose **Action plans** gated by a configurable **Approval policy** and backed by an append-only **Action journal** with quick undo.

## User Stories

1. As an **Owner**, I want to register one or more local Mac folders as **Sources**, so that my documents, screenshots, photos, and recordings become searchable without moving or copying them.
2. As an **Owner**, I want the **Catalog** to store only locators, **Segment** timestamps, and **Interpretations** locally, so that indexing does not duplicate my files or fill my SSD.
3. As an **Owner**, I want every local **Interpreter** to run on my Mac, so that private documents, photos, and screen recordings never leave my machine during indexing.
4. As an **Owner**, I want an explicit **Privacy boundary** notice whenever I configure or connect an **Agent** caller, so that I am clearly warned if I am about to connect a non-private cloud LLM.
5. As an **Agent**, I want to search across indexed **Items** by exact words inside documents, PDFs, and screenshots, so that I can find receipts, notes, or UI screens even when filenames are meaningless.
6. As an **Agent**, I want to search across indexed images and video **Segments** by visual description using Clipstral, so that I can locate scenes like "the screen recording where the dashboard shows a failed canary" without manual tags.
7. As an **Agent**, I want to search using a reference image or frame, so that I can find visually similar photos, duplicate screenshots, or related video **Segments**.
8. As an **Agent**, I want long screen recordings and videos automatically split into bounded **Segments**, so that search resolves to the exact timestamp window rather than only a 45-minute video file.
9. As an **Agent**, I want spoken words inside videos and screen recordings transcribed locally, so that I can find moments by what was said aloud as well as what was visible on screen.
10. As an **Agent**, I want `search` to return a compact list of **Matches** (locator, **Source**, timestamp, score, brief summary/tags), so that my context window is never flooded with raw files or full-resolution images.
11. As an **Agent**, I want a `peek` tool to inspect one or a few specific **Matches**—returning a bounded OCR excerpt, transcript snippet, single video keyframe, or **Decisions**—so that I can verify relevance before reading a full **Item**.
12. As an **Owner**, I want a local **Decision model** (Clef) to evaluate **Items** and **Segments** against typed questions (`yes/no`, `choice`, `score`), so that clutter detection, categorization, and message-list triage run fast with calibrated probabilities and zero malformed JSON.
13. As an **Agent**, I want to filter `search` results by stored **Decisions** and confidence thresholds (for example, "screenshots scored as throwaway debug clutter >= 0.85"), so that cleanup plans are accurate and explainable.
14. As an **Agent**, I want to invoke an optional summarizer only on **Items** or message threads selected by a **Decision model** or explicit request, so that heavy generative LLMs are not wasted on noise.
15. As an **Agent**, I want to propose an **Action plan** to rename, tag, archive, or move **Items** (within a **Source** or between **Sources**), so that I can organize messy folders like Desktop and Downloads safely.
16. As an **Owner**, I want a configurable **Approval policy** that defaults to asking before executing any **Action plan** while letting me opt into auto-approval for specific low-risk rules or high-confidence **Decisions**, so that I stay in control while reducing repetitive clicks.
17. As an **Owner**, I want every executed **Action** recorded in an append-only **Action journal** with a fast undo command/shortcut, so that any mistaken move or rename can be reversed cleanly.
18. As an **Owner**, I want permanent deletion disallowed for **Agents**, so that cleanup always uses reversible move or archive operations.
19. As an **Owner**, I want the **Catalog** to detect files that moved, changed, or vanished outside the tool before running an **Action plan** or during incremental sync, so that stale entries never cause broken moves.
20. As an **Owner**, I want to connect external cloud **Sources** (iCloud Drive/Photos and Google Drive/Photos) behind the same **Connector** interface, so that **Agents** can search across my Mac and clouds in one query and optionally pull cloud **Items** onto my Mac.

## Implementation Decisions

- **Runtime & Catalog stack (ADRs 0007–0008):** Build the core engine (CLI, MCP server, **Connectors**, **Catalog**, Ollama Clef client, **Action journal**) in Rust backed by a single-file **SQLite + FTS5 + `sqlite-vec`** **Catalog**. Isolate Clipstral (`notnotsamuel/mistral-multimodal-embed-1B-MLX`) behind a narrow, disposable Python (`uv` + `mlx-vlm`) helper; use native macOS Apple Vision for local OCR; call local Ollama (`/v1/systemone`, `clef-flash` default) for Clef **Decisions**.
- **Four-layer separation:** Keep strict boundaries between **Connectors** (source I/O: local folders, native macOS Apple iCloud/Photos first, local `rclone` for Google Drive & other clouds next per ADR 0009), **Interpreters** (local extraction/embedding/decision engines), the **Catalog** (hybrid lexical + vector + **Decision** index using RRF), and **Actions** (plan staging, standard MCP approval annotations + optional **Approval policy** auto rules, execution, and **Action journal** undo).
- **Connector contract:** Every **Connector** exposes uniform operations to list/watch **Items**, resolve native locators, stream temporary bytes or previews for **Interpreters** without hoarding copies, and execute reversible move/rename/copy-and-archive mutations with pre-flight locator checks.
- **Versioned Interpreter pipeline:** Each **Interpreter** declares supported media types, a model/version identifier, and writes typed **Interpretations** independently into the **Catalog** so models (e.g. Clipstral, OCR, speech-to-text, Clef) can be upgraded or re-run selectively without re-indexing other signals.
- **Video segmentation:** Longer videos and screen recordings are sliced into bounded **Segments** (targeting Clipstral's ~1-minute training envelope, e.g. 15–60 second windows with keyframe extraction) so visual embeddings, OCR keyframes, and speech transcripts align on shared `(item_id, start_ms, end_ms)` coordinates.
- **Two-stage retrieval contract:** `search` accepts natural-language queries, optional reference image paths, **Source** filters, and **Decision** filters, returning only compact **Matches**. `peek` accepts a **Match** locator and requested views (`keyframe`, `ocr`, `transcript`, `decisions`, `metadata`) with strict size bounds.
- **Action lifecycle:** Mutating calls always follow `propose` -> **Action plan** -> **Approval policy** check -> `execute` (with pre-flight conflict verification) -> **Action journal** append. `undo` reverses a single **Action** or an entire **Action plan** atomically where possible and reports partial-conflict states explicitly rather than overwriting newer files.
- **Agent surface:** Expose the exact same core operations through both a CLI (for scripting, quick local testing, and quick undo) and an MCP server (for local and trusted private cloud **Agents**), emitting an explicit **Privacy boundary** warning whenever an external caller is configured or connected.

## Testing Decisions

- **Highest-seam behavioral tests:** Test through the public **Connector**, **Catalog**, and **Action** interfaces (and the CLI/MCP entrypoints) rather than mocking internal helper functions.
- **Deterministic fixture corpus:** Maintain a small local fixture directory containing plain text/markdown, a PDF, screenshots with known text, visually distinct images, and a short multi-scene screen recording with speech so every tracer bullet can be verified end-to-end.
- **Fake/stubbed Interpreter seam for fast unit/CI tests:** Allow swapping heavy ML **Interpreters** (Clipstral, Clef, speech-to-text) behind a narrow trait/protocol with deterministic test doubles so search ranking, **Segment** alignment, **Approval policy**, and **Action journal** undo tests run in milliseconds, paired with opt-in local model integration tests on Apple Silicon.
- **Mandatory safety invariants:** Every **Action** test suite must verify (1) unapproved plans never mutate disk, (2) permanent delete is impossible via the **Agent** surface, (3) stale/missing locators abort cleanly without partial corruption, and (4) `undo` restores original paths and refuses to silently clobber a newly created file at the old path.

## Out of Scope

- A full desktop GUI or rich visual browser (explicitly deferred past v1; see ADR 0001).
- Copying, mirroring, or syncing entire cloud libraries into a local managed vault (see ADR 0002).
- Complex multi-user permissions, per-folder ACLs, or inline redaction/fencing layers (see ADR 0006).
- Permanent file deletion by **Agents** (see ADR 0005).
- Always-on generative LLM summarization of every indexed **Item** (see ADR 0003).
- Web crawling / Firecrawl capture **Connector** (strong candidate for a follow-up spec once core local + cloud **Items** work).

## Further Notes

- **Dogfood target:** Validate end-to-end against `~/Desktop/Screens` (~147 items) and `~/Downloads` (~307 items) for exact screenshot/PDF OCR search, visual screen-recording **Segment** retrieval, and Clef clutter triage into an undoable **Action plan**.
- All v1 blocking open questions in `.scratch/open-questions/map.md` are resolved; slice `01` is on the frontier and ready to implement.
