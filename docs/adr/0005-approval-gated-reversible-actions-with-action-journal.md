# Approval-gated reversible Actions with an Action journal

Every mutating **Action** (rename, tag, move, archive, or cross-**Source** transfer) must be staged as an **Action plan**, evaluated against the **Owner**'s configurable **Approval policy**, and recorded before-and-after in an append-only local **Action journal** that supports quick undo. Permanent deletion is out of bounds for **Agents**; cleanup defaults to reversible move or archive operations.

## Considered Options

- **Direct filesystem/connector write tools exposed to Agents:** Rejected because one misunderstood prompt could silently scramble or destroy personal documents, photos, or recordings across local and cloud **Sources**.

## Consequences

- **Approval policy** can start strictly confirm-all and later allow opt-in auto-approval for low-risk rules (for example, archiving Desktop screenshots when a **Decision model** scores clutter above a configured confidence threshold), while still recording every change in the **Action journal** for quick undo.
