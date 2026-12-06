# Architecture Decision Records

Every ADR below is **Accepted**. An ADR whose shipped shape evolved has an `## Amendments / Current State` section at its end. The original decision text stays unchanged as history. Module and Seam map: `docs/architecture.md`.

| ADR | Decision | Key files |
| --- | --- | --- |
| [0001](0001-agent-first-local-interface-over-human-gui.md) | Headless **Agent**-first CLI + MCP; no GUI in v1. | `src/main.rs`, `src/mcp/` |
| [0002](0002-index-in-place-catalog-not-file-store.md) ✎ | The **Catalog** stores locators and **Interpretations**, never copies of **Items**. | `src/catalog/`, `src/connector/mod.rs` (`MaterializedItem`) |
| [0003](0003-specialized-local-interpreters-with-decision-models.md) ✎ | Small swappable local **Interpreters** plus a calibrated **Decision model** instead of one LLM. | `src/interpreter/`, `interpreter_runs` in `src/catalog/schema.rs` |
| [0004](0004-two-stage-search-and-peek-agent-contract.md) ✎ | Two-stage `search` (compact **Matches**) then `peek` (bounded detail). | `src/catalog/`, `src/mcp/` |
| [0005](0005-approval-gated-reversible-actions-with-action-journal.md) ✎ | Every mutation goes through an **Action plan**, the **Approval policy**, and the **Action journal** with undo. There is no delete. | `src/action/`, `src/mcp/` (`--policy-only-execution`) |
| [0006](0006-local-by-default-with-explicit-caller-privacy-boundary.md) ✎ | Everything runs locally. The **Privacy boundary** is surfaced at caller connection instead of being enforced through ACLs. | `src/mcp/` (`PRIVACY_BOUNDARY_NOTICE`) |
| [0007](0007-rust-core-with-disposable-python-clipstral-helper.md) ✎ | Rust core. Python is confined to a disposable Clipstral MLX helper. | `helpers/clipstral/`, `native/`, `build.rs` |
| [0008](0008-sqlite-fts5-sqlite-vec-single-file-catalog.md) ✎ | Single-file SQLite + FTS5 + `sqlite-vec` with RRF hybrid ranking. | `src/catalog/schema.rs`, `src/catalog/` |
| [0009](0009-native-macos-apple-and-rclone-external-connectors.md) ✎ | Native macOS **Connectors** for iCloud Drive and Apple Photos. `rclone` for external clouds. | `src/connector/`, `docs/cloud-smoke-checks.md` |
| [0010](0010-two-tier-synthetic-and-private-eval-harness.md) ✎ | `oe-eval` grades real local models against a committed synthetic corpus plus an off-repo private **Answer key**. | `src/eval/`, `src/bin/oe_eval.rs`, `evals/` |

✎ = has an Amendments / Current State section.

## Adding an ADR

Write one only when a decision is hard to reverse, would surprise a future reader, and came from a real trade-off. Take the next free number, follow the existing shape (decision paragraph → `## Considered Options` → `## Consequences`), and add a row here. Record later evolution as an amendment at the end of the ADR; leave the original decision text as written.
