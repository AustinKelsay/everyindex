# AGENTS.md

**Everyindex** (`eidx`) is a local, private, read-only, agent-first multimodal index. It is a Rust core (crate `everyindex`) with three entry points: the `eidx` CLI, the `eidx mcp serve` MCP server (tools `search`, `peek`, `triage`, plus `mark` when `--query-log` is enabled), and the `eidx-eval` harness. It gives **Agents** bounded eyes across an **Owner**'s macOS and Linux folders, local apps, exports, and cloud **Sources** without copying, moving, or modifying a single file.

## Context pointers

- **Naming** a domain concept (issue, test, interface, doc): `GLOSSARY.md`. Use its terms and skip its _Avoid_ words.
- **Changing code** in `src/` or `tests/`: `docs/architecture.md` lists each Module with its Interface, Seams, Adapters, invariants, and the tests that cover it.
- **Revisiting a settled trade-off** (storage, Interpreters, Connectors, read-only scope, privacy, evals): read `docs/adr/README.md`, then the ADR. ADR 0011 (read-only Everyindex) supersedes ADR 0005 (Actions). Flag any contradiction explicitly.
- **Filing, triaging, or closing work**: `docs/agents/issue-tracker.md` and `docs/agents/triage-labels.md`. Work lives in `.scratch/<feature>/` (`spec.md` plus `issues/NN-*.md`). Wayfinder maps live in `.scratch/<effort>/map.md`.
- **Editing `GLOSSARY.md` or an ADR**: `docs/agents/domain.md`.
- **Measuring model, ranking, or Clef quality**: `evals/README.md` (`eidx-eval run`, `eidx-eval compare`, **Baseline**).
- **Changing search ranking, fusion, or a text or visual Interpreter**: `evals/hillclimb/README.md` (private known-item **Hill climb**, **Ledgers**, `run_eval.py --check` against `evals/hillclimb/baseline.json`; ADR 0013). Private content goes only to local models; agents see aggregates only.
- **Verifying live iCloud, Apple Photos, or `rclone` Connectors** before a release: `docs/cloud-smoke-checks.md`.
- **Owner-facing usage**: `README.md` for the quick start, `guide/GUIDE.md` for the full guide.
- **Packaging or cutting a release** (`install.sh`, `Formula/eidx.rb`, `scripts/package-release.sh`, `.github/workflows/release.yml`): `RELEASING.md`.
- **Demo video and marketing render**: `marketing/`.

## Invariants

- **Read-only toward every Source** (ADR 0011): no Module, CLI command, or MCP tool moves, renames, copies, tags, exports, or deletes an **Item**. The **Catalog** is the only thing Everyindex writes, plus the Owner's opt-in **Query log** beside it (ADR 0015). File changes belong to the **Agent**'s own tools, not this repo.
- **Index in place** (ADR 0002): the **Catalog** holds locators, **Interpretations**, and **Decisions** only. Cloud bytes are materialized temporarily and dropped.
- **Keep retrieval two-stage and bounded** (ADR 0004): `search` returns compact **Matches**, and `peek` returns capped detail.
- **Keep the Privacy boundary explicit** (ADR 0006). Repo files carry only synthetic data: no host paths, real filenames, or private **Answer keys** (ADR 0010).
- **Version Interpreter changes**: for the seven `interpreter_runs` stages (`document`, `markdown`, `pdf`, `ocr`, `visual`, `speech`, and the opt-in `text_embedding`), bump `version()` so the next Sync re-runs that stage and replaces the stale completion marker once it succeeds; for `DecisionInterpreter`, version via `model_id()` and `schema_version`. A/B changes with `eidx-eval compare`.

## Workflow

- Branch off `main` for every change.
- Build test-first with `/tdd` through Module Interfaces. Integration tests in `tests/` exercise external behaviour and invariants using fake Adapters at the Seams.
- Done means `cargo fmt --all -- --check`, `cargo check --bin eidx --no-default-features`, `cargo clippy --all-targets --all-features -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --lib`, `python3 -m py_compile helpers/warm_socket.py helpers/clipstral/clipstral_embed.py helpers/rerank/rerank.py evals/build_corpus.py evals/seed_scenarios.py evals/hillclimb/*.py`, `python3 -I -m unittest discover -s evals/hillclimb -p 'test_*.py'`, `node --check guide/build.mjs`, `node --check guide/src/capture.mjs`, `ruby -c Formula/eidx.rb`, `for f in install.sh scripts/*.sh; do bash -n "$f"; done`, `cargo test --all-features --quiet`, and `(cd extensions/raycast && npm run typecheck && npm test)` all pass. CI runs the same checks on `macos-15` plus cross-platform tests on `ubuntu-latest`.
