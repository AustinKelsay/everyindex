# Query log, Mark, Setup dry-run, and HTML Guide

The opt-in **Query log** (`--query-log` / `EIDX_QUERY_LOG=1`) records local searches, **Peeks**, and `eidx mark` relevance choices into `query_log.jsonl` (mode `0600`) with query text and IDs only (never snippets, paths, or file contents), while `eidx setup --dry-run --json` reports local readiness with zero writes and `guide/index.html` renders the interactive visual guide cleanly in Ardia.

## Sub-features

- `query-log-opt-in-and-privacy` creates `query_log.jsonl` beside the Catalog with mode `0600` only when enabled, numbers CLI search output with a `mark` hint, and excludes snippets, contents, and file paths.
- `query-log-mark-and-clear` records `eidx mark 1` and `eidx mark none` events against the latest logged search, then deletes the log cleanly via `eidx query-log clear`.
- `setup-dry-run-readonly` reports unchecked Source choices and service readiness via `eidx setup --dry-run --json` without prompting, running Tailscale, or creating a Catalog.
- `html-guide-ardia-render` loads `guide/index.html` in headless Ardia (`CHROME_BIN=/Users/plebdev/.local/bin/ardia-automation`) with zero runtime exceptions and zero broken images.

## How to get to it (user POV)

- Run `eidx --query-log search "<query>"`, `eidx --query-log mark <n|none>`, and `eidx query-log clear` in a terminal.
- Run `eidx setup --dry-run --json` (or `eidx setup --dry-run`) in a terminal.
- Open `guide/index.html` in Ardia.

## Driving it with verify-eidx.sh

Preconditions:

- Baseline run is initialized and `.agents/skills/verify-everyindex/scripts/verify-eidx.sh doctor --run-dir "$RUN_DIR"` reports `ok: true`.
- No `$RUN_DIR/query_log.jsonl` exists yet.

- **Confirm default-off Query log.** Run a baseline search without `--query-log` via `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/query-log-and-setup/search-unlogged.json" -- search "canary postmortem" --source corpus`. Exit code `0`, output lines are unnumbered, and `$RUN_DIR/query_log.jsonl` does not exist.
- **Run opted-in search and `mark`.** Run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/query-log-and-setup/search-logged.json" -- --query-log search "canary postmortem" --source corpus` and `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/query-log-and-setup/mark-1.json" -- --query-log mark 1`. Search stdout starts with `1. [`, stderr prints the `eidx mark` hint, and `mark 1` exits `0`.
- **Inspect `query_log.jsonl` permissions and privacy boundary.** Verify file mode is `0600` and copy the JSONL lines into `$EVIDENCE_DIR/query-log-and-setup/query-log-snapshot.jsonl` before clearing: confirm every line is valid JSON containing only event metadata, query/filters, and numeric IDs — zero occurrences of `$RUN_DIR`, `q4_canary_postmortem.pdf`, or excerpt text.
- **Clear the Query log.** Run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/query-log-and-setup/query-log-clear.json" -- query-log clear --json`. Exit code `0`, stdout JSON shows `deleted: true` with `bytes > 0`, and `$RUN_DIR/query_log.jsonl` is removed.
- **Run `eidx setup --dry-run --json` against a fresh absent Catalog path.** Point `--catalog "$RUN_DIR/dry-run-absent.sqlite"` and run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/query-log-and-setup/setup-dry-run.json" -- --catalog "$RUN_DIR/dry-run-absent.sqlite" setup --dry-run --json`. Exit code `0`, JSON reports `dry_run: true`, `catalog_exists: false`, every choice has `selected: false`, and `$RUN_DIR/dry-run-absent.sqlite` still does not exist afterward.
- **Verify `guide/index.html` in headless Ardia.** Run `CHROME_BIN=/Users/plebdev/.local/bin/ardia-automation node .agents/skills/verify-everyindex/scripts/browser-guide-check.mjs --out-dir "$EVIDENCE_DIR/query-log-and-setup/guide"`. Exit code `0`, `guide-report.json` reports `ok: true`, `runtimeErrors: []`, `brokenImages: []`, and `guide.png` exists.

## Gotchas

- `eidx mark` requires `--query-log` (or `EIDX_QUERY_LOG=1`) on the `mark` invocation itself as well as on the preceding `search`; without it, `eidx mark` exits non-zero explaining the query log is off.
- `eidx setup` without `--dry-run` requires an interactive TTY and refuses non-TTY stdin with an error pointing scripts to `eidx setup --dry-run --json`.
- Always pass `CHROME_BIN=/Users/plebdev/.local/bin/ardia-automation` for `browser-guide-check.mjs`. The script explicitly refuses any `Google Chrome` binary path.
