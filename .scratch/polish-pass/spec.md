# Spec: Structure and Domain-Documentation Polish Pass

**Status:** done (complete on `polish/matt-structure-readme-guide-video` across docs, Rust deep-module decomposition, README, visual guide, and walkthrough video)

## Problem Statement

After the v1 tracer bullet, the eval harness, ops hardening (`watch`/`launchd`, `--policy-only-execution`), idle-sync idempotency, and Apple Photos derivative filtering, the agent-facing docs had drifted from the shipped code at `232ad61`:

- `AGENTS.md` listed only 2 of 6 `.scratch/` efforts and had no pointer to a module map.
- There was no single map of the deep Modules, Seams, and Adapters in `src/`.
- ADRs `0001`–`0010` were still written as originally decided, with no record of shipped evolution: `8bit` Clipstral, Whisper `-mc 0 -sns`, `interpreter_runs`, policy-only execution, the mutation lock, Apple Photos export-only.
- `GLOSSARY.md` listed unsupported Sources (Google Photos), implied every Connector mutates, and leaked file paths into eval terms.
- Some `.scratch/` tickets had inconsistent or missing `Status:` metadata.

## Solution (docs slice)

Pure documentation hardening. No product features, no code changes.

1. **`AGENTS.md`**: rewritten as a short set of front-loaded context pointers, one per trigger branch, followed by the five load-bearing invariants and the done-gate (`clippy` + `test`). The stale partial layout listing is gone. `CLAUDE.md` stays `@AGENTS.md`.
2. **`docs/architecture.md`** (new): a Module map in `codebase-design` vocabulary. It covers Catalog, Connector, Interpreter, Action, Mcp, Launchd/`watch`, and Eval: each Module's Interface, Seams, production Adapters, safety invariants, and test files. It includes a 4-layer Mermaid diagram and a "where to change what" list.
3. **`docs/adr/README.md`** (new): a 10-row index with status, a one-line decision, and key files.
4. **ADR amendments**: `## Amendments / Current State` sections on 0002–0010 record shipped evolution without rewriting the original decisions.
5. **`GLOSSARY.md`**: adds **Sync** and corrects **Source**, **Connector**, and **Action** against shipped behaviour. Implementation paths are removed from **Eval corpus** and **Baseline**.
6. **`docs/cloud-smoke-checks.md`**: fixes the disposable-Catalog filename mismatch and adds a verify step for Apple Photos derivative filtering.
7. **`.scratch/` hygiene**: adds `**Status:** done` to `apple-photos-derivative-filtering` (spec and issue), strikes the now-settled background-sync question in `open-questions/map.md`, and documents the `Status:` vocabulary in `docs/agents/issue-tracker.md`.

## Sibling slices (other agents, same branch)

`README.md`, `guide/`, `marketing/`, and `src/` / `tests/` structure work are owned by parallel agents. This slice assumes `guide/GUIDE.md` is created by the guide slice; `AGENTS.md` already points to it.

## Out of Scope

- Any change under `src/`, `tests/`, `Cargo.toml`, `.github/`, or `README.md`.
- New ADRs. No new hard-to-reverse decision was made.

## Acceptance

- Every Module, Adapter, flag, default, and cap named in `docs/architecture.md` and the ADR amendments exists at `232ad61`.
- No repo doc contains host-specific paths or personal filenames.
- Every shipped `.scratch/` spec and ticket carries `Status: done` or `Status: resolved`.
