# 04 — CLI Ergonomics, Packaging & Pre-Release Hygiene

**Status:** ready

## Requirements

1. **Fix onboarding footguns & add missing CLI commands:**
   - Canonicalize `current_exe()` in `resolve_default_helper_script` / `resolve_default_eidx_bin` so `~/.local/bin/eidx` symlink installs find `helpers/clipstral/clipstral_embed.py` from any working directory.
   - Forward active interpreter flags (`--visual`, `--clipstral-*`, `--clef-model`, `--ollama-url`, `--rclone-bin`) in `eidx mcp setup`.
   - Add `eidx --version`, `eidx-eval --version`, `eidx source remove <NAME>`, `eidx doctor`, helpful zero-source `sync` message, and actionable error hints (Full Disk Access, `--visual`, duplicate Source, missing external tools, `--whisper-model` eval hint).
2. **Python helper supply-chain & reproducibility:** Pin verified HuggingFace `revision=<commit_sha>` in `helpers/clipstral/clipstral_embed.py`, unify dependency declarations, commit `helpers/clipstral/uv.lock`, and improve non-Apple-Silicon error reporting.
3. **Release metadata, CI & privacy/brand hygiene:**
   - Add root `LICENSE` (MIT), `Cargo.toml` package metadata (`license`, `repository`, `readme`, `rust-version = "1.85"`, `exclude`), `CONTRIBUTING.md`, `SECURITY.md`, and README copy-paste setup block + fixed hero link.
   - Upgrade `.github/workflows/ci.yml` with `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps`, Linux `cargo check --all-targets`, and Python/JS syntax checks.
   - Scrub personal machine/folder notes from older `.scratch/` files and scrub legacy `oe`/`Plan`/`organize-everything` strings from `evals/build_corpus.py` (regenerating `evals/corpus/` and refreshing `evals/baseline.json` with real local models).
