# 05: Action plans, Approval policy, and Action journal undo

**What to build:** Give **Agents** safe, reversible hands over local **Items**: propose a previewable **Action plan** (rename, move, archive—never permanent delete), apply optional **Approval policy** config rules while relying on standard MCP/CLI harness approval UX (no custom out-of-band approval daemon), execute approved **Actions** with pre-flight conflict checks, log before/after locators in the SQLite **Action journal**, and support one-step `oe undo`.

**Blocked by:** 01: Local folder indexing, OCR, and Search/Peek for text; 04: Clef Decision model triage and filtering.

**Status:** done (merged `e390dc6`, code-review fixes `e4f00f1`)

- [x] Proposing an **Action plan** produces a reviewable preview of every planned rename/move/archive without touching disk
- [x] Default **Approval policy** requires explicit **Owner** confirmation before execution; configurable rules can opt specific low-risk or high-confidence **Decision**-backed **Actions** into auto-approval
- [x] Permanent deletion is rejected at the **Action** boundary
- [x] Pre-flight verification aborts cleanly if a source **Item** moved/changed since indexing or if a destination path already exists
- [x] Executed **Actions** update the **Catalog** and append to the **Action journal**, and quick `undo` restores original paths while refusing to silently overwrite newly created files
- [x] Automated safety tests verify every invariant above end-to-end on temporary directories
