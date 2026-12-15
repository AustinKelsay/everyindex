# Everyindex verification map

This directory is the maintained source for verifying the Owner-facing and Agent-facing behavior of Everyindex (`eidx`). Read this index before driving the app, then follow the matching feature file as the recipe.

## Baseline preconditions

- Build `target/debug/eidx` from the repository root (`cargo build --bin eidx`).
- Initialize an isolated run directory and separate evidence directory with `.agents/skills/verify-everyindex/scripts/verify-eidx.sh init --run-dir "$RUN_DIR" --evidence-dir "$EVIDENCE_DIR"`.
- Seed the baseline Catalog with the disposable copy of `evals/corpus/` (25 synthetic Items across `docs/`, `screenshots/`, `photos/`, and `media/`) plus synthetic `.vcf` and `.ics` fixtures under `$RUN_DIR/exports/`.
- Run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh doctor --run-dir "$RUN_DIR"` and require `ok: true`, `isolated_catalog: true`, `sources >= 1`, and `active_items >= 25`.
- Never drive `~/.local/share/everyindex/catalog.sqlite` or live macOS app stores during routine verification.

## Driving conventions

- Start every recipe from the initialized baseline state unless its preconditions state otherwise.
- Treat every command as literal. Keep quoted queries, flags, and JSON payloads unchanged.
- Run CLI actions through `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record <path> -- <eidx-args...>`.
- Run MCP actions through `.agents/skills/verify-everyindex/scripts/verify-eidx.sh mcp --run-dir "$RUN_DIR" --record <path>`.
- Run HTML guide checks through `CHROME_BIN=/Users/plebdev/.local/bin/ardia-automation node .agents/skills/verify-everyindex/scripts/browser-guide-check.mjs --out-dir <path>`.
- Always verify source immutability (`check-readonly`) after mutating Catalog operations, and run `cleanup` after every iteration without touching `$EVIDENCE_DIR`.

## Proof and skip reporting

- Capture both the user action and the resulting state, not only the final output.
- CLI proof includes the invoked `argv`, `exit_code`, `stdout`, and `stderr` recorded to `$EVIDENCE_DIR`.
- MCP proof includes the newline-delimited JSON-RPC 2.0 requests, parsed responses, clean-stdout framing check, and stderr Privacy boundary notice.
- Catalog mutation proof (`source add`, `sync`, `compact`, `source remove`) includes a follow-up `eidx status --json` read and a `check-readonly` SHA-256 verification.
- Browser proof for `guide/index.html` includes an Ardia PNG screenshot and DOM/runtime-error report JSON.
- Report an unreachable path (for example, missing Ollama model or unavailable live macOS permission) with the attempted command and the unmet precondition.
- Do not report a skipped entry point as verified through a different path.

## Feature entry contract

Each feature file starts with an H1 title and one paragraph describing the user-visible behavior. It then uses exactly four H2 sections in this order.

1. `Sub-features` lists short IDs with one line for each behavior.
2. `How to get to it (user POV)` lists every user entry point.
3. `Driving it with verify-eidx.sh` starts with `Preconditions:` and uses labeled bullets that pair each user action with an exact command and observable result.
4. `Gotchas` lists traps that can waste or invalidate a verification run.

Keep implementation details out of the map. Name only user paths, stable flags/handles, required state, commands, and observable proof.

## Features

- [Source registration, Sync, and Catalog status](./source-sync-status.md) covers adding local and export Sources, incremental Sync idempotency, `status`, `compact`, `source remove`, and ADR 0011 immutability.
- [Search and Peek](./search-and-peek.md) covers two-stage retrieval across text, PDF, Markdown, and OCR Items, media filters, empty results, bounded `peek` excerpts with pagination, and keyframe extraction.
- [MCP read-only Agent interface](./mcp-agent-interface.md) covers `eidx mcp setup`, `eidx mcp serve` Privacy boundary framing, `tools/list` surface checks, and bounded `search` and `peek` tool calls.
- [Federated Tailnet peer search and Peek](./federated-peer-search.md) covers `eidx peer serve` on loopback, `peer add`/`list`/`status`, unauthorized token rejection, federated `search --json`, `--peer`/`--local-only` scoping, and remote `peer://` Peek.
- [Query log, Mark, Setup dry-run, and HTML Guide](./query-log-and-setup.md) covers opt-in `query_log.jsonl` privacy bounds and `eidx mark`, non-destructive `eidx setup --dry-run --json`, and headless Ardia verification of `guide/index.html`.
