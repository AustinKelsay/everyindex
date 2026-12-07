# Approval-gated reversible Actions with an Action journal

> **Status: Superseded by ADR 0011** ([Everyindex: a strictly read-only multimodal index](0011-everyindex-read-only-multimodal-index.md)). Everyindex removed Actions, Action plans, the Approval policy, the Action journal, `plan` / `undo`, and every mutating MCP tool. The text below is kept unchanged as historical record of the Organize Everything (`oe`) design and does not describe current behaviour.

Every mutating **Action** (rename, tag, move, archive, or cross-**Source** transfer) must be staged as a previewable **Action plan**, exposed with standard MCP read/write tool annotations so the calling **Agent** harness handles normal **Owner** approvals (alongside optional auto-approve rules in the **Approval policy**), and recorded before-and-after in an append-only local **Action journal** that supports one-step undo. Permanent deletion is out of bounds for **Agents**; cleanup defaults to reversible move or archive operations.

## Considered Options

- **Direct filesystem/connector write tools with no plan or journal:** Rejected because one misunderstood prompt could silently scramble or destroy personal documents, photos, or recordings across local and cloud **Sources**.
- **Custom out-of-band approval daemon or menu-bar popup:** Rejected as too heavy-handed for v1; standard MCP tool annotations (`readOnlyHint: true` on search/peek/propose vs. non-destructive write on execute/undo) let existing **Agent** harnesses handle approvals idiomatically while the **Action journal** guarantees quick undo.

## Consequences

- **Approval policy** can start strictly confirm-all via the calling harness and optionally enable low-risk auto-approve rules (for example, archiving Desktop screenshots when a **Decision model** scores clutter above a configured confidence threshold), while still recording every change in the **Action journal** for quick undo.

## Amendments / Current State

- Shipped **Action** kinds: `move` (within or across **Sources**), `rename`, `archive`, `export`, `tag`. Undo works per plan, per **Action**, or on the last plan.
- MCP annotations:
  - `search`, `peek`, `propose_action_plan`, and `action_status` are `readOnlyHint: true`.
  - `triage`, `execute_action_plan`, and `undo_action` are non-destructive writes.
- `oe mcp serve --policy-only-execution` (also emitted by `oe mcp setup --policy-only-execution`) hardens unattended **Agents**. It rejects `approved_by_owner: true` with an explicit error, so only plans the **Approval policy** auto-approves run over MCP. The **Owner** can still run `oe plan execute <id> --yes`.
- Execute and undo hold a cross-process advisory **Catalog** mutation lock, shared with **Sync** (see ADR 0008).

## Superseded

Status: Superseded by ADR 0011. The Action layer described above was deleted, including `src/action/` and `tests/action_plans_and_undo_e2e.rs`. Everyindex is strictly read-only toward every **Source**; see ADR 0011.
