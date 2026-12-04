# Approval-gated reversible Actions with an Action journal

Every mutating **Action** (rename, tag, move, archive, or cross-**Source** transfer) must be staged as a previewable **Action plan**, exposed with standard MCP read/write tool annotations so the calling **Agent** harness handles normal **Owner** approvals (alongside optional auto-approve rules in the **Approval policy**), and recorded before-and-after in an append-only local **Action journal** that supports one-step undo. Permanent deletion is out of bounds for **Agents**; cleanup defaults to reversible move or archive operations.

## Considered Options

- **Direct filesystem/connector write tools with no plan or journal:** Rejected because one misunderstood prompt could silently scramble or destroy personal documents, photos, or recordings across local and cloud **Sources**.
- **Custom out-of-band approval daemon or menu-bar popup:** Rejected as too heavy-handed for v1; standard MCP tool annotations (`readOnlyHint: true` on search/peek/propose vs. non-destructive write on execute/undo) let existing **Agent** harnesses handle approvals idiomatically while the **Action journal** guarantees quick undo.

## Consequences

- **Approval policy** can start strictly confirm-all via the calling harness and optionally enable low-risk auto-approve rules (for example, archiving Desktop screenshots when a **Decision model** scores clutter above a configured confidence threshold), while still recording every change in the **Action journal** for quick undo.
