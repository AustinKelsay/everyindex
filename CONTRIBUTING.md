# Contributing to Everyindex

Thanks for helping improve **Everyindex** (`eidx` / `eidx-eval`).

## Architecture & Invariants

Before opening a pull request, read:
- [GLOSSARY.md](./GLOSSARY.md) — canonical domain vocabulary (`Catalog`, `Source`, `Item`, `Segment`, `Interpretation`, `Match`, `Peek`, `Decision`, `Privacy boundary`).
- [docs/architecture.md](./docs/architecture.md) — module boundaries, seams, and invariants.
- [docs/adr/README.md](./docs/adr/README.md) — architectural decision records.

Non-negotiable invariants:
1. **Strictly read-only toward every Source (ADR 0011):** Never add code, CLI subcommands, or MCP tools that move, rename, copy, tag, export, or delete Source files. The local SQLite **Catalog** is the only thing Everyindex writes, plus the Owner's opt-in **Query log** beside it (ADR 0015).
2. **Index in place (ADR 0002):** Never copy source files into a managed vault; cloud materializations are temporary and immediately dropped.
3. **Synthetic data only in git (ADR 0010):** Never commit host paths (`/Users/...`), personal filenames, real screenshots, or private Answer keys/Scorecards.

## Local Development Checks

```bash
# Format, feature-gated build check, Clippy, Rustdoc, and tests
cargo fmt --all -- --check
cargo check --bin eidx --no-default-features
cargo clippy --all-targets --all-features -- -D warnings
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --all-features --lib
cargo test --all-features --quiet

# Script syntax checks
python3 -m py_compile helpers/clipstral/clipstral_embed.py evals/build_corpus.py evals/hillclimb/*.py
python3 -I -m unittest discover -s evals/hillclimb -p 'test_*.py'
node --check guide/build.mjs
node --check guide/src/capture.mjs
```

## Pull Requests

- Branch off `main` for every change.
- Add or update integration tests under `tests/` exercising public Module Interfaces or CLI/MCP entry points.
- If you change an **Interpreter**'s extraction behavior, bump its `version()` so incremental Sync backfills unchanged **Items** once, and A/B test with `eidx-eval compare`.
