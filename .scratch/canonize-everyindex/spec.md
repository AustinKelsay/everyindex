# Spec: Canonize Everyindex as a strictly read-only multimodal index

**Status:** done (on `refactor/canonize-everyindex-readonly`)

## Problem Statement

Organize Everything (`oe`) bundled two products: a local multimodal index (Catalog, Connectors, Interpreters, `search` / `peek` / `triage`) and a mutation layer (Actions, Action plans, `ApprovalPolicy`, the Action journal, `plan` / `undo`, and four mutating MCP tools). The mutation layer was the most complex and riskiest code in the repo. It duplicated what `mv`, `rclone move`, and Finder already do, and it shaped every Connector, the Catalog schema, the MCP surface, and the eval safety gates. The name "Organize Everything" promised that mutation.

## Solution

Rename the project to **Everyindex** (`eidx`) and make it strictly read-only toward every **Source**. Recorded as ADR 0011, which supersedes ADR 0005.

### Code (`src/`, `tests/`, `Cargo.toml`)

- Crate `everyindex`; binaries `eidx` (`src/main.rs`) and `eidx-eval` (`src/bin/eidx_eval.rs`).
- Deleted `src/action/` (`mod.rs`, `policy.rs`) and `tests/action_plans_and_undo_e2e.rs`. Removed the `plan` and `undo` commands and the `--policy` / `--policy-only-execution` flags.
- `trait Connector` is read-only: `kind`, `scan`, `materialize`, `inspect`, `exists` (`move_within` removed). Apple Photos `export` removed.
- The MCP server exposes exactly `search`, `peek`, and `triage` (`propose_action_plan`, `execute_action_plan`, `action_status`, `undo_action` removed). `McpServer::new(catalog)` takes no policy. Bounds: `search` limit `1..=50`, snippet `1..=400` (16-char Catalog floor); `peek` `max_chars` `1..=4000` (default `1000`) per Interpretation, `keyframe_max_dim` `64..=1024` (default `512`); `triage` limit `1..=100`.
- The **Catalog** has no Action or journal tables; `<catalog>.mutation.lock` serializes Sync only.
- Eval **Agent** safety is `AgentSafetyExpectation::ReadOnly`: byte-identical corpus snapshots and only `READ_ONLY_MCP_TOOLS` (`search`, `peek`, `triage`). The synthetic **Answer key** is `everyindex-synthetic-v1`.
- Renames: `EIDX_*` environment variables, `~/.local/share/everyindex/catalog.sqlite`, LaunchAgent label `com.everyindex.sync`, MCP server name `everyindex`.

### Docs (this slice)

1. **ADRs:** new `docs/adr/0011-everyindex-read-only-multimodal-index.md` (Accepted). ADR 0005 marked **Superseded by ADR 0011** at its top and bottom, original text kept as history. `## Amendments / Current State` in ADRs 0001–0004 and 0006–0010 updated so none describes Actions, policy, `oe`, or `organize-everything` as current. ADR 0004 now lists only the three MCP tools and their bounds. `docs/adr/README.md` gains a Status column, row 0011, and marks 0005 Superseded.
2. **`GLOSSARY.md`:** canonizes **Everyindex** (`eidx`); removes **Action**, **Action plan**, **Approval policy**, and **Action journal** (listed once under "Retired terms" pointing at ADR 0011); **Owner**, **Agent**, **Connector**, **Privacy boundary**, **Answer key**, and **Scorecard** no longer reference Actions or mutating Connectors.
3. **`docs/architecture.md`:** six read-only Modules (Catalog, Connector, Interpreter, Mcp, Launchd/`watch`, Eval). Catalog's 10-file layout, the read-only Connector trait, the three MCP tools with verified bounds, updated Mermaid diagram and test lists.
4. **`AGENTS.md`:** Everyindex entry points and a read-only invariant replacing the Action/undo invariant. `CLAUDE.md` stays `@AGENTS.md`.
5. **`docs/cloud-smoke-checks.md`:** `eidx` / `EIDX_CATALOG`; move/export/undo checks replaced by before/after "Source unchanged" checks.
6. **`evals/README.md`:** `eidx-eval`, `everyindex-synthetic-v1`, read-only Agent safety (zero disk mutations, only `search` / `peek` / `triage`), `--eidx-bin` and `EIDX_*` overrides, `~/.local/share/everyindex/` private paths.
7. **`README.md`:** rewritten for Everyindex with the read-only positioning, verified quick start (`source add`, `sync`, `search`, `peek`, `triage`, `watch`, `launchd`, `mcp setup` / `serve`, `eidx-eval run` / `compare`), and an MCP tool/bounds table.
8. **`.gitignore`:** `marketing/out/*` stays ignored except `poster.png`, `video-contact-sheet.png`, and `chapters.json`; the comment names `marketing/out/everyindex-explainer.mp4`.

## Out of scope

- Moving, renaming, tagging, exporting, or deleting files. **Agents** use their own shell / `rclone` tools or a separate tool.
- Migrating an existing `~/.local/share/organize-everything/` Catalog or removing an old `com.organize-everything.sync` LaunchAgent automatically (ADR 0011 documents the manual steps).
- `guide/` and `marketing/` content, owned by sibling slices on the same branch.
