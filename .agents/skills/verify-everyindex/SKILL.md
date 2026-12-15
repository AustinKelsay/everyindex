---
name: verify-everyindex
description: "Verify Everyindex (eidx) end-to-end across its CLI, read-only MCP stdio server, loopback Tailnet peer HTTP service, and optional Ardia HTML guide render. Use during implementation and PR checks to drive the real binary against an isolated Catalog and capture durable proof."
---

# Verify Everyindex (`eidx`)

Drive the real `eidx` binary the way an Owner or Agent does, against an isolated disposable **Catalog** and a disposable copy of the committed synthetic **Eval corpus** (`evals/corpus/`). Never drive the Owner's real Catalog (`~/.local/share/everyindex/catalog.sqlite`) or live macOS app stores in routine verification.

Before running a feature journey, read the maintained feature index in [`features/README.md`](./features/README.md) and follow the matching feature file.

## Surfaces & Isolation

- **Primary surface:** `eidx` CLI (`target/debug/eidx` or `target/release/eidx`).
- **Secondary user/Agent surfaces:**
  - Read-only stdio MCP server (`eidx mcp serve`, JSON-RPC 2.0 `2025-03-26`: `search`, `peek`, `triage`, plus `mark` when `--query-log` is on).
  - Read-only Tailnet peer HTTP server (`eidx peer serve` on loopback `127.0.0.1:<ephemeral-port>` with bearer token auth: `/v1/health`, `/v1/status`, `/v1/search`, `/v1/peek`).
  - Interactive HTML Visual Guide (`guide/index.html`) verified via headless Ardia (`CHROME_BIN=/Users/plebdev/.local/bin/ardia-automation`).
  - Optional macOS Raycast extension (`extensions/raycast/`, verified without the Raycast desktop app via `cd extensions/raycast && npm test`).
- **Side-by-side isolation:** Multiple verification runs can execute concurrently because each run isolates:
  - `EIDX_CATALOG=/tmp/eidx-verify-<RUN_ID>/catalog.sqlite` (which also isolates sibling `peers.json`, `peer.token`, and `query_log.jsonl`),
  - `EIDX_HELPER_DIR=/tmp/eidx-verify-<RUN_ID>/helpers` (`0700`) and `EIDX_WARM_HELPER=0`,
  - a disposable copy of `evals/corpus/` plus synthetic `.vcf`/`.ics` exports inside `/tmp/eidx-verify-<RUN_ID>/`,
  - an ephemeral `127.0.0.1` port for `eidx peer serve`, and
  - a separate evidence directory (`/tmp/eidx-verify-evidence-<RUN_ID>`) outside the scratch run directory.
- **Do not run unisolated host-mutating commands** (`eidx launchd install` or `eidx peer service install` without `--plist-path` + `--no-load`, or live macOS `apple-*` Sources without an explicit disposable root).

## Launch

1. Build the `eidx` binary once from the repository root:

   ```bash
   cargo build --bin eidx
   ```

2. Initialize a disposable run directory and seed the baseline Catalog from `evals/corpus/` (25 synthetic Items: PDFs, Markdown, plain text, screenshots with OCR text, photos, and videos) plus synthetic `.vcf`/`.ics` fixtures:

   ```bash
   RUN_ID="run-$(date +%Y%m%d-%H%M%S)-$$"
   RUN_DIR="/tmp/eidx-verify-$RUN_ID"
   EVIDENCE_DIR="/tmp/eidx-verify-evidence-$RUN_ID"

   .agents/skills/verify-everyindex/scripts/verify-eidx.sh init \
     --run-dir "$RUN_DIR" \
     --evidence-dir "$EVIDENCE_DIR"
   source "$RUN_DIR/run.env"
   ```

   Sourcing `$RUN_DIR/run.env` normalizes `$RUN_DIR` on macOS (`/tmp` → `/private/tmp`) so paths match the canonical locators stored in the Catalog.

   - **Baseline defaults:** `init` sets `EIDX_SEMANTIC=0`, `EIDX_RERANK=0`, `EIDX_WARM_HELPER=0`, and `EIDX_QUERY_LOG=0` in `$RUN_DIR/run.env` so verification is fast, offline, and deterministic without waiting on local ML model downloads. Pass `--with-semantic` or `--with-rerank` when specifically verifying Ollama embeddings or MLX reranking.
   - **Ready criteria:** `init` registers `corpus` (`$RUN_DIR/corpus`) and completes `eidx sync --source corpus --json`. Ready means `doctor` reports `ok: true`, `catalog_exists: true`, `sources >= 1`, and `active_items >= 25` (not merely that the binary compiled).
   - **Optional loopback peer launch:** For federated peer journeys, start a run-scoped authenticated peer server:

     ```bash
     .agents/skills/verify-everyindex/scripts/verify-eidx.sh peer-start \
       --run-dir "$RUN_DIR" \
       --name verify_peer
     ```

     Ready means `peer-start` has confirmed `GET http://127.0.0.1:<port>/v1/health` with the run's Bearer token returns HTTP 200 with `{"ok": true, ..., "read_only": true}`.

   - **Teardown:** Always run `cleanup` (see [Cleanup](#cleanup)) after every pass or failed attempt.

## Doctor

Run this single read-only check before driving any feature and whenever behavior looks off:

```bash
.agents/skills/verify-everyindex/scripts/verify-eidx.sh doctor \
  --run-dir "$RUN_DIR" \
  --record "$EVIDENCE_DIR/doctor.json"
```

`doctor` verifies without modifying the Catalog:
- `EIDX_BIN` is executable and matches the checkout build (`eidx --version`).
- `EIDX_CATALOG` lives strictly inside `$RUN_DIR` (refuses to drive `~/.local/share/everyindex/catalog.sqlite`).
- `eidx doctor --json` reports `ok: true` and `catalog_exists: true`.
- `eidx status --json` confirms at least 1 Source and 25 active Items.
- If a loopback peer was started for this run, its recorded PID is alive and `GET /v1/health` returns `ok: true` and `read_only: true`.

## Drive

Drive Everyindex through `.agents/skills/verify-everyindex/scripts/verify-eidx.sh` so every invocation stays pinned to `$RUN_DIR`:

- **CLI commands (`source`, `sync`, `search`, `peek`, `status`, `compact`, `setup --dry-run`, `query-log`, `mark`, `peer`):**

  ```bash
  .agents/skills/verify-everyindex/scripts/verify-eidx.sh cli \
    --run-dir "$RUN_DIR" \
    --record "$EVIDENCE_DIR/<feature>/<step>.json" \
    -- search "canary postmortem" --json
  ```

  Prefer `--json` for stable structural assertions alongside at least one human-readable CLI check where formatting matters.

- **MCP stdio server (`eidx mcp serve`):**

  ```bash
  .agents/skills/verify-everyindex/scripts/verify-eidx.sh mcp \
    --run-dir "$RUN_DIR" \
    --record "$EVIDENCE_DIR/mcp/session.json" <<'EOF'
  {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"verify","version":"1.0"}}}
  {"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}
  {"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"search","arguments":{"query":"canary postmortem","limit":5}}}
  EOF
  ```

  Add `--query-log` to verify the opt-in `mark` tool surface. `mcp` asserts every stdout line is valid JSON-RPC 2.0 and stderr carries the Privacy boundary notice.

- **Source immutability check (ADR 0011):**

  ```bash
  .agents/skills/verify-everyindex/scripts/verify-eidx.sh check-readonly \
    --run-dir "$RUN_DIR" \
    --record "$EVIDENCE_DIR/<feature>/readonly.json"
  ```

  Recomputes SHA-256 digests of every file under `$RUN_DIR/corpus` and `$RUN_DIR/exports` against the pre-Sync baseline.

- **HTML visual guide in Ardia (when touching `guide/` or verifying web output):**

  ```bash
  CHROME_BIN=/Users/plebdev/.local/bin/ardia-automation \
    node .agents/skills/verify-everyindex/scripts/browser-guide-check.mjs \
    --out-dir "$EVIDENCE_DIR/guide"
  ```

  Always uses Ardia with a disposable profile via `CHROME_BIN=/Users/plebdev/.local/bin/ardia-automation` (never Google Chrome). Captures `guide.png` and `guide-report.json` (title, headings, broken images, runtime exceptions).

- **Optional Raycast extension harness (without desktop Raycast):**

  ```bash
  (cd extensions/raycast && npm test)
  ```

## Evidence

Store all proof artifacts in `$EVIDENCE_DIR` (outside `$RUN_DIR`), organized by feature directory (e.g., `$EVIDENCE_DIR/search-and-peek/`).

Proof standards:
- Exercise the real `eidx` CLI, stdio MCP server, or loopback peer HTTP listener — never direct SQLite writes or test-only bypasses.
- Capture both the action and the resulting observable state (CLI transcripts with `argv`, `exit_code`, `stdout`, `stderr`; MCP JSON-RPC requests, responses, and stderr Privacy boundary notice; peer HTTP responses; and `check-readonly` SHA-256 receipt proving zero Source files changed).
- Verify side effects alongside visible output:
  - After `source add` + `sync` / `compact` / `source remove`, re-read Catalog totals via `eidx status --json`.
  - After `--query-log` search + `mark`, inspect `query_log.jsonl` permissions (`0600`) and confirm zero snippets, file contents, or paths were written.
  - When verifying `eidx setup --dry-run --json`, assert `catalog_exists` and file mtimes confirm zero writes occurred.
- For browser checks on `guide/index.html`, keep both `guide.png` and `guide-report.json` in `$EVIDENCE_DIR/guide/`.

## Cleanup

Always tear down after every verification run — including failed iterations — so no background `eidx peer serve` process, loopback port, or temporary Catalog is stranded:

```bash
.agents/skills/verify-everyindex/scripts/verify-eidx.sh cleanup --run-dir "$RUN_DIR"
```

Cleanup rules:
- Kills **only** the `PEER_PID` recorded in `$RUN_DIR/peer.env` after verifying it belongs to `eidx` (never kills by process name).
- Stops warm helpers **only** inside `$RUN_DIR/helpers` if any socket exists there.
- Removes `$RUN_DIR` scratch state (`catalog.sqlite`, `corpus/`, `exports/`, `peer.token`, `helpers/`).
- **Never** deletes `$EVIDENCE_DIR`: confirm proof artifacts still exist in `$EVIDENCE_DIR` after cleanup finishes.

## Helpers

Both scripts under `.agents/skills/verify-everyindex/scripts/` are executable:

- [`scripts/verify-eidx.sh`](./scripts/verify-eidx.sh):
  - `init --run-dir <DIR> [--evidence-dir <DIR>] [--bin <PATH>] [--with-semantic] [--with-rerank]`
  - `doctor --run-dir <DIR> [--record <PATH>]`
  - `cli --run-dir <DIR> [--record <PATH>] -- <eidx-args...>`
  - `mcp --run-dir <DIR> [--query-log] [--input <FILE>] [--record <PATH>]`
  - `peer-start --run-dir <DIR> [--name <NAME>]`
  - `peer-stop --run-dir <DIR>`
  - `check-readonly --run-dir <DIR> [--record <PATH>]`
  - `cleanup --run-dir <DIR>`
- [`scripts/browser-guide-check.mjs`](./scripts/browser-guide-check.mjs):
  - `CHROME_BIN=/Users/plebdev/.local/bin/ardia-automation node .agents/skills/verify-everyindex/scripts/browser-guide-check.mjs --out-dir <EVIDENCE_SUBDIR> [--html <PATH>]`
