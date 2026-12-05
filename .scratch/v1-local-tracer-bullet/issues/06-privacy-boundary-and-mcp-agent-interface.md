# 06: MCP Agent interface and explicit Privacy boundary

**What to build:** Expose the full **Catalog** (`search`, `peek`, `triage`) and **Action** (`propose_plan`, `execute_plan`, `action_status`, `undo`) surface from the Rust core as a standard MCP server (using MCP `readOnlyHint` / non-destructive write annotations so calling harnesses handle normal approvals) alongside the CLI, with an explicit **Privacy boundary** setup prompt reminding the **Owner** that data stays local unless connected to a non-private cloud LLM.

**Blocked by:** 01: Local folder indexing, OCR, and Search/Peek for text; 05: Action plans, Approval policy, and Action journal undo.

**Status:** done (merged `794fcc5`, code-review fixes `e4f00f1`)

- [x] MCP server exposes `search`, `peek`, `triage`, `propose_action_plan`, `action_status`, and `undo_action` with strict bounded payload sizes matching ADR 0004
- [x] Setup and MCP connection commands print a clear **Privacy boundary** warning encouraging local or privacy-preserving cloud providers and explaining what leaves the machine if a non-private cloud LLM is attached
- [x] Unapproved **Action plans** proposed over MCP remain staged until approved under the **Owner**'s **Approval policy**
- [x] End-to-end integration test drives a full `search` -> `peek` -> `propose` -> approve -> `undo` cycle over the MCP protocol against a fixture **Source**
