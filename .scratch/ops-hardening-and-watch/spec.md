# Spec: Operational Hardening, Background Sync (`watch` / `launchd`), and Release Docs

**Status:** done

## Problem Statement

While the **Catalog**, **Interpreters**, two-stage **Search** & **Peek**, **Approval policy**, **Action journal**, and `oe-eval` harness are verified end to end, three practical operational gaps remain before running `organize-everything` unattended as a daily Mac layer:

1. **Unattended MCP safety:** Over `oe mcp serve`, any connected **Agent** can pass `approved_by_owner: true` to `execute_action_plan`. That is convenient for interactive **Owner** sessions, but unattended or semi-trusted **Agents** need a server-side lock (`--policy-only-execution`) so only **Actions** matched by the **Owner**'s **Approval policy** can run over MCP.
2. **Always-fresh Catalog sync:** Today the **Owner** must run `oe sync` manually whenever new screenshots, PDFs, or recordings arrive, and SQLite `Catalog::open` does not set a `busy_timeout` for concurrent background sync + live MCP reads.
3. **Stale top-level documentation:** `README.md` still reflects the pre-v1 skeleton and does not document the live CLI (`source`, `sync`, `watch`, `launchd`, `search`, `peek`, `triage`, `plan`, `undo`, `mcp`), `oe-eval`, or current verified defaults (`8bit` Clipstral MLX, `15s` **Segments**, Whisper `-mc 0 -sns`, and Clef).

## Solution

Deliver three small, vertical slices on top of `feat/retrieval-quality-v1`:

1. **`--policy-only-execution` on `oe mcp serve` and `oe mcp setup`:** Enforce server-side policy-only execution in `McpServer`, rejecting `approved_by_owner: true` from MCP callers with an explicit error while allowing policy-auto-approved **Action plans** to execute normally and advertising the restriction in `tools/list`.
2. **Background sync (`oe watch` + `oe launchd`) and SQLite concurrency hardening:**
   - Configure SQLite `busy_timeout` (15s) in `Catalog::open` alongside WAL mode so background sync and live MCP queries coexist without `SQLITE_BUSY` errors.
   - Add `oe watch` (interval incremental sync loop across all registered **Sources** or one `--source`, with `--interval-secs`, `--segment-window-secs`, and `--max-runs` for deterministic runs).
   - Add `oe launchd print|install|status|uninstall` to generate, install, inspect, and remove a macOS LaunchAgent plist (`com.organize-everything.sync`) wired with `WatchPaths` for local/iCloud **Sources**, `StartInterval` fallback, XML-escaped arguments forwarding the **Owner**'s interpreter flags (`--catalog`, `--visual`, `--clipstral-helper`, `--whisper-model`, etc.), and `--plist-path` / `--no-load` overrides for hermetic testing.
3. **Updated `README.md`:** Document Quick Start, architecture & verified defaults, background sync, MCP policy-only hardening, `oe-eval`, and the **Privacy boundary** using canonical `GLOSSARY.md` terms.

## Implementation Decisions

- **Strict error on blocked owner override:** Under `--policy-only-execution`, `execute_action_plan` returns a clear tool error whenever `approved_by_owner: true` is supplied, rather than silently downgrading to `false`. The **Owner** can still execute staged plans out of band via `oe plan execute <id> --yes`.
- **Zero new crate dependencies:** `oe watch` reuses the existing incremental `sync_all_sources` / `sync_source` pipeline (which skips unchanged **Items** in milliseconds and supports every **Connector**, including Apple Photos and rclone), and `oe launchd` generates standard Apple XML property lists directly in Rust with strict XML escaping.
- **Hermetic test seams:** `oe watch --max-runs <N> --interval-secs 0` and `oe launchd --plist-path <PATH> --no-load` allow fast, deterministic integration tests in `cargo test` without sleeping or touching `~/Library/LaunchAgents`.
- **Privacy boundary preserved:** No personal file paths, private eval keys, or host-specific paths enter the repo.

## Out of Scope

- Replacing the disposable Python Clipstral helper (ADR 0007).
- Adding a desktop GUI or remote daemon network listener (ADR 0001 / ADR 0006).
- Modifying `oe-eval` scoring rules or Answer keys.

## Testing Decisions

- **MCP policy-only tests (`tests/mcp_server_e2e.rs`):** Verify `approved_by_owner: true` is rejected with `--policy-only-execution` (leaving disk and **Action journal** untouched), verify policy-matched auto-approve plans still execute cleanly, verify `tools/list` reflects the restriction, and verify `oe mcp setup --policy-only-execution` emits the flag.
- **Watch & launchd tests (`tests/watch_and_launchd.rs`):** Verify `oe watch --max-runs 2 --interval-secs 0` indexes newly added **Items** cleanly, verify `oe launchd print` produces XML-escaped `ProgramArguments` + `WatchPaths` + `StartInterval`, and verify `oe launchd install --no-load` / `status` / `uninstall --no-load` lifecycle inside a `TempDir`.
- **Full verification gate:** `cargo clippy --all-targets -- -D warnings`, `cargo test --quiet`, `cargo build --release --bin oe --bin oe-eval`, and live synthetic `oe-eval run --suite all --visual --whisper-model ...`.
