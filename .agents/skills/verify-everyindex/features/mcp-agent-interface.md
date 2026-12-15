# MCP read-only Agent interface

The MCP interface lets an **Agent** discover Everyindex configuration via `eidx mcp setup` and query the **Catalog** over stdio JSON-RPC 2.0 (`eidx mcp serve`) using strictly read-only bounded tools (`search`, `peek`, `triage`, plus `mark` only when `--query-log` is enabled) while surfacing the explicit Privacy boundary notice.

## Sub-features

- `mcp-setup-config` prints copy-paste MCP client JSON forwarding explicit global flags (`--catalog`, `--no-semantic`, `--no-rerank`) alongside the Privacy boundary notice.
- `mcp-initialize-privacy` returns protocol version `2025-03-26`, server identity `everyindex`, and the Privacy boundary instructions while writing readiness and Privacy notice to stderr (never stdout).
- `mcp-tools-list-readonly` exposes strictly `search`, `peek`, and `triage` by default (with `readOnlyHint: true` on `search` and `peek`), and omits `mark` unless `--query-log` is active.
- `mcp-search-and-peek` returns compact bounded Matches via `tools/call` `search` and bounded excerpts via `tools/call` `peek` over the returned locator.
- `mcp-query-log-mark` adds the `mark` tool when started with `--query-log` and records a rank choice without mutating the Catalog.

## How to get to it (user POV)

- Run `eidx mcp setup [--json]` (or alias `eidx mcp config`) in a terminal.
- Launch `eidx [--query-log] mcp serve` from an MCP client over stdio.

## Driving it with verify-eidx.sh

Preconditions:

- Baseline run is initialized and `.agents/skills/verify-everyindex/scripts/verify-eidx.sh doctor --run-dir "$RUN_DIR"` reports `ok: true`.

- **Print MCP client setup.** Run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/mcp-agent-interface/mcp-setup.json" -- mcp setup --json`. Exit code `0`; stdout JSON includes `privacy_boundary_notice` and `mcpServers.everyindex.args` pointing to `$RUN_DIR/catalog.sqlite` and ending in `["mcp", "serve"]`.
- **Initialize, list tools, search, and peek over stdio.** Pipe JSON-RPC 2.0 requests into `mcp`:

  ```bash
  .agents/skills/verify-everyindex/scripts/verify-eidx.sh mcp \
    --run-dir "$RUN_DIR" \
    --record "$EVIDENCE_DIR/mcp-agent-interface/mcp-session.json" <<EOF
  {"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26","capabilities":{},"clientInfo":{"name":"verify-everyindex","version":"1.0"}}}
  {"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}
  {"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"search","arguments":{"query":"canary postmortem","source":"corpus","limit":5}}}
  {"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"peek","arguments":{"locator":"$RUN_DIR/corpus/docs/q4_canary_postmortem.pdf","max_chars":200}}}
  EOF
  ```

  Exit code `0`; receipt confirms `clean_stdout_framing: true`, `privacy_notice_on_stderr: true`, response `1` returns `serverInfo.name == "everyindex"` with `Privacy boundary:` in `instructions`, response `2` lists exactly `["search", "peek", "triage"]` (no `mark`, no write/delete/move tools), response `3` returns `q4_canary_postmortem.pdf`, and response `4` returns a bounded excerpt (`<= 200` chars).
- **Verify opt-in `mark` tool surface.** Re-run `mcp` with `--query-log`:

  ```bash
  .agents/skills/verify-everyindex/scripts/verify-eidx.sh mcp \
    --run-dir "$RUN_DIR" \
    --query-log \
    --record "$EVIDENCE_DIR/mcp-agent-interface/mcp-query-log.json" <<'EOF'
  {"jsonrpc":"2.0","id":1,"method":"tools/list","params":{}}
  {"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"search","arguments":{"query":"canary postmortem","source":"corpus","limit":3}}}
  {"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"mark","arguments":{"rank":1}}}
  EOF
  ```

  Exit code `0`; response `1` includes `mark` alongside `search`, `peek`, and `triage`, and response `3` succeeds after the logged `search`.
- **Verify read-only invariant.** Run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh check-readonly --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/mcp-agent-interface/readonly.json"`. Exit code `0` and `"ok": true`.

## Gotchas

- Any stray log written to `stdout` by `eidx mcp serve` breaks MCP clients; `verify-eidx.sh mcp` fails immediately if any stdout line is not a valid JSON-RPC 2.0 object.
- Running `mcp --query-log` creates `$RUN_DIR/query_log.jsonl` beside the Catalog. Clear it with `eidx query-log clear` if a later journey in the same run asserts the query log is absent.
- `triage` over MCP requires a reachable Ollama server hosting `clef-flash` (or `--clef-model`). Check `ollama_clef` in `eidx doctor --json` before testing `triage`; if unavailable, report the unmet precondition instead of skipping silently.
