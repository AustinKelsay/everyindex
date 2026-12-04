# 05: Action plans, Approval policy, and Action journal undo

**What to build:** Give **Agents** safe, reversible hands over local **Items**: propose a previewable **Action plan** (rename, move, archive—never permanent delete), apply optional **Approval policy** config rules while relying on standard MCP/CLI harness approval UX (no custom out-of-band approval daemon), execute approved **Actions** with pre-flight conflict checks, log before/after locators in the SQLite **Action journal**, and support one-step `oe undo`.

**Blocked by:** 01: Local folder indexing, OCR, and Search/Peek for text; 04: Clef Decision model triage and filtering.

**Status:** ready-for-agent

- [ ] Proposing an **Action plan** produces a reviewable preview of every planned rename/move/archive without touching disk
- [ ] Default **Approval policy** requires explicit **Owner** confirmation before execution; configurable rules can opt specific low-risk or high-confidence **Decision**-backed **Actions** into auto-approval
- [ ] Permanent deletion is rejected at the **Action** boundary
- [ ] Pre-flight verification aborts cleanly if a source **Item** moved/changed since indexing or if a destination path already exists
- [ ] Executed **Actions** update the **Catalog** and append to the **Action journal**, and quick `undo` restores original paths while refusing to silently overwrite newly created files
- [ ] Automated safety tests verify every invariant above end-to-end on temporary directories
