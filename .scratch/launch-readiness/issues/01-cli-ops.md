# 01 — Day-Two CLI Ops: `status`, `compact`, `completions`

**Status:** done

## Requirements

1. **`eidx status`**: read-only (`Catalog::open_readonly`) overview with Catalog totals plus a per-Source breakdown: name, kind, root locator, active/stale Items, Segments, Interpretations, Embeddings, Decisions, and last-synced time. `--json` emits a stable object. Missing Catalog reports a helpful hint and does not create a file.
2. **`eidx compact`**: Catalog maintenance under the mutation lock: FTS5 `optimize`, `PRAGMA optimize`, WAL `checkpoint(TRUNCATE)`, and `VACUUM`. Reports bytes before/after. Never touches Source files.
3. **`eidx completions <bash|zsh|fish|elvish|powershell>`**: shell completion scripts via `clap_complete`, printed to stdout, no Catalog needed.
4. README, `docs/architecture.md`, and the CLI tests cover all three.

## Acceptance

- Integration tests in `tests/wave5_cli_ops_e2e.rs` exercise each command through the real binary against a temp Catalog.
- The full "Done means" check list in `AGENTS.md` passes.
