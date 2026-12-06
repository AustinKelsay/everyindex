# 02: Background sync (`oe watch`), macOS `oe launchd` manager, and SQLite `busy_timeout`

**What to build:** Set SQLite `busy_timeout` (15s) in `Catalog::open` for safe concurrent sync + MCP reads. Add `oe watch` (periodic incremental sync loop supporting `--source`, `--interval-secs`, `--segment-window-secs`, and `--max-runs` for deterministic execution) and `oe launchd print|install|status|uninstall` to generate and manage a macOS LaunchAgent (`com.organize-everything.sync`) with `WatchPaths` for local/iCloud **Sources**, `StartInterval` fallback, properly XML-escaped `ProgramArguments` forwarding active **Interpreter** flags, and `--plist-path` / `--no-load` for hermetic testing.

**Blocked by:** None.

**Status:** done

- [x] `Catalog::open` configures `busy_timeout(Duration::from_secs(15))` alongside WAL mode
- [x] `oe watch` runs incremental sync across all registered **Sources** (or `--source`), prints per-tick summaries (or JSON lines with `--json`), respects `--interval-secs` and `--max-runs`, and exits cleanly on completion or error
- [x] `oe launchd print` emits a valid XML LaunchAgent plist containing `Label`, XML-escaped `ProgramArguments` forwarding `--catalog` and active **Interpreter** flags (`--visual`, `--clipstral-helper`, `--clipstral-cmd`, `--clipstral-model`, `--clipstral-preset`, `--whisper-model`, `--whisper-bin`, `--speech-cmd`, `--segment-window-secs`), `WatchPaths` for local/iCloud **Sources**, `StartInterval`, and log paths
- [x] `oe launchd install|status|uninstall` supports `--plist-path` and `--no-load` so hermetic tests verify write/inspect/remove without modifying `~/Library/LaunchAgents`
- [x] Focused integration tests in `tests/watch_and_launchd.rs` verify `oe watch` multi-tick indexing and `oe launchd` XML escaping + lifecycle
