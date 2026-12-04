# 05: Action plans, Approval policy, and Action journal undo

**What to build:** Give **Agents** safe, reversible hands over local **Items**: propose an **Action plan** (rename, move, archive), evaluate it against the **Owner**'s configurable **Approval policy**, execute approved **Actions** with pre-flight conflict checks, log before/after locators in an append-only **Action journal**, and support quick undo of a single **Action** or an entire **Action plan**.

**Blocked by:** 01: Local folder indexing, OCR, and Search/Peek for text; 04: Clef Decision model triage and filtering (and `.scratch/open-questions/issues/04-approval-ux-and-undo-ergonomics.md`).

**Status:** needs-info

- [ ] Proposing an **Action plan** produces a reviewable preview of every planned rename/move/archive without touching disk
- [ ] Default **Approval policy** requires explicit **Owner** confirmation before execution; configurable rules can opt specific low-risk or high-confidence **Decision**-backed **Actions** into auto-approval
- [ ] Permanent deletion is rejected at the **Action** boundary
- [ ] Pre-flight verification aborts cleanly if a source **Item** moved/changed since indexing or if a destination path already exists
- [ ] Executed **Actions** update the **Catalog** and append to the **Action journal**, and quick `undo` restores original paths while refusing to silently overwrite newly created files
- [ ] Automated safety tests verify every invariant above end-to-end on temporary directories
