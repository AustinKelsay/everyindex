# 03 — Module Structure, Eval Isolation & Test Suite Cleanup

**Status:** ready

## Requirements

1. **Feature-gate `eval`:** Add `[features] eval = []` (with `required-features = ["eval"]` on `eidx-eval` and `eval_*` tests) so `cargo build --bin eidx` skips compiling 7.6k LOC of eval code.
2. **Decompose oversized modules & remove post-Action scars:**
   - Split `src/main.rs`, `src/catalog/mod.rs`, `src/eval/mod.rs`, and `src/eval/agent.rs` into focused submodules.
   - Deepen `Catalog` (`Catalog::triage`, unified `resolve_item_and_segment`, `DecisionFilter::parse_shorthand`) and unify `sync.rs` new vs. update paths.
   - Remove dead post-Action scars (`Connector::inspect`/`exists`/`ItemSnapshot`, unused `CatalogItemRecord` bloat, unused `segments.keyframe_locator`, `auto_approve_threshold` / `is_bash` aliases), and tighten over-exposed `pub` internals in `src/lib.rs`.
3. **Consolidate & harden tests:**
   - Extract `tests/common/mod.rs` (binaries, stub interpreters, timeout-safe mock HTTP server, media/Photos/Scorecard helpers).
   - Move offline-breaking `uv run --with pillow python` tests out of default `cargo test`, replace sleep-based contention test with a channel barrier, split `round1_`–`round6_` mega-tests into behavioral tests.
   - Close coverage gaps: multi-process `eidx sync` + `eidx mcp serve`, corrupt/0-byte/unreadable/symlink-loop files, connector error & eviction lifecycles, populated legacy DB migrations, and MCP JSON-RPC negative matrix.
