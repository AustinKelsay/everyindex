# Everyindex: a strictly read-only multimodal index

**Status:** Accepted. Supersedes ADR 0005.

We rename Organize Everything (`oe`, crate `organize-everything`) to **Everyindex** (`eidx`, crate `everyindex`) and delete the whole mutation layer: **Action**, **Action plan**, `ApprovalPolicy` (the **Approval policy**), the **Action journal**, the `plan` / `undo` CLI commands, the `propose_action_plan` / `execute_action_plan` / `action_status` / `undo_action` MCP tools, and `Connector::move_within`. Everyindex now does one thing: build and query a local, private, read-only multimodal index across every **Source** and modality. It never moves, renames, copies, tags, exports, or deletes a source **Item**. File mutation belongs to the tools **Agents** already have (shell, Finder, `rclone`, the Photos app) or to a separate dedicated tool.

## Considered Options

- **Keep approval-gated reversible Actions (ADR 0005):** Rejected. The Action layer was the most complex and riskiest part of the system: preflight conflict detection, cross-**Source** transfers, journal reversal, policy-only execution, and per-**Connector** mutation rules. It duplicated what `mv`, `rclone move`, and Finder already do, and it widened the trust surface every **Agent** connection had to reason about. The index is the scarce primitive; moving a file once you know where it is is not.
- **Keep Actions behind a feature flag:** Rejected. A dormant write path still shapes the **Connector** trait, the **Catalog** schema, the MCP tool list, and the eval safety gates. Removing it outright makes "read-only" a property the code guarantees, not a configuration.
- **Keep the `oe` / `organize-everything` name:** Rejected. "Organize" promises mutation the tool no longer performs. "Everyindex" names the actual product: one index over everything.

## Consequences

- The **Connector** trait is read-only: `kind`, `scan`, `materialize`, `inspect`, `exists`. No `Connector` can mutate its **Source**, so Apple Photos and evicted iCloud placeholders need no special refusal logic for writes.
- The MCP server exposes exactly three tools: `search` and `peek` (`readOnlyHint: true`) and `triage` (`readOnlyHint: false`, `destructiveHint: false`, `idempotentHint: true`). `triage` does not persist **Decisions** unless the caller passes `persist: true`. Even then it writes only to the **Catalog**, never to a **Source**.
- A new **Catalog** holds no Action, journal, or tag tables (`action_plans`, `action_plan_items`, `action_journal`, `item_tags`). An older Catalog that still has them opens and syncs normally; the legacy tables are left untouched and ignored. The advisory `<catalog>.mutation.lock` now serializes only **Sync** writes.
- The live **Agent** eval suite's safety gate becomes a read-only invariant: every corpus file must stay byte-identical, and the **Agent** may call only `search`, `peek`, and `triage`.
- Everything is renamed: binaries `eidx` / `eidx-eval`, environment variables `EIDX_*`, default data directory `~/.local/share/everyindex` (Catalog `catalog.sqlite`), LaunchAgent label `com.everyindex.sync`, MCP server name `everyindex`, and the synthetic **Answer key** `everyindex-synthetic-v1`.
- An existing `~/.local/share/organize-everything/catalog.sqlite` is not migrated automatically. Point `--catalog` / `EIDX_CATALOG` at it, or re-sync into the new default path. A LaunchAgent installed under the old `com.organize-everything.sync` label keeps running the old binary until it is removed, for example with `eidx launchd uninstall --label com.organize-everything.sync`.
