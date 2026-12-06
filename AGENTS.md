# AGENTS.md

`organize-everything` is a local, private, agent-first **Catalog** and **Action** interface. It is a Rust core with three entry points: the `oe` CLI, the `oe mcp serve` MCP server, and the `oe-eval` harness. It gives **Agents** eyes and hands across an **Owner**'s Mac folders and cloud **Sources** without copying files.

## Context pointers

- **Naming** a domain concept (issue, test, interface, doc): `GLOSSARY.md`. Use its terms and skip its _Avoid_ words.
- **Changing code** in `src/` or `tests/`: `docs/architecture.md` lists each Module with its Interface, Seams, Adapters, safety invariants, and the tests that cover it.
- **Revisiting a settled trade-off** (storage, Interpreters, Connectors, approvals, privacy, evals): read `docs/adr/README.md`, then the ADR. Flag any contradiction explicitly.
- **Filing, triaging, or closing work**: `docs/agents/issue-tracker.md` and `docs/agents/triage-labels.md`. Work lives in `.scratch/<feature>/` (`spec.md` plus `issues/NN-*.md`). Wayfinder maps live in `.scratch/<effort>/map.md`.
- **Editing `GLOSSARY.md` or an ADR**: `docs/agents/domain.md`.
- **Measuring model, ranking, or Clef quality**: `evals/README.md` (`oe-eval run`, `oe-eval compare`, **Baseline**).
- **Verifying live iCloud, Apple Photos, or `rclone` Connectors** before a release: `docs/cloud-smoke-checks.md`.
- **Owner-facing usage**: `README.md` for the quick start, `guide/GUIDE.md` for the full guide.
- **Demo video and marketing render**: `marketing/`.

## Invariants

- **Index in place** (ADR 0002): the **Catalog** holds locators and **Interpretations** only. Cloud bytes are materialized temporarily and dropped.
- **Gate every mutation** (ADR 0005): **Action plan**, then **Approval policy**, then **Action journal** with undo. Cleanup is reversible (archive or move); **Agents** have no delete.
- **Keep retrieval two-stage and bounded** (ADR 0004): `search` returns compact **Matches**, and `peek` returns capped detail.
- **Keep the Privacy boundary explicit** (ADR 0006). Repo files carry only synthetic data: no host paths, real filenames, or private **Answer keys** (ADR 0010).
- **Version Interpreter changes**: for the four `interpreter_runs` stages (`pdf`, `ocr`, `visual`, `speech`), bump `version()` so the next Sync re-runs that stage and replaces the stale completion marker once it succeeds; for `DecisionInterpreter`, version via `model_id()` and `schema_version`. A/B changes with `oe-eval compare`.

## Workflow

- Branch off `main` for every change.
- Build test-first with `/tdd` through Module Interfaces. Integration tests in `tests/` exercise external behaviour and safety invariants using fake Adapters at the Seams.
- Done means `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings`, and `cargo test --quiet` all pass. CI runs the same checks on `macos-15`.
