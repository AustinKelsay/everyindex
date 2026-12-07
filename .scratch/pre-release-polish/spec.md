# Pre-Release Polish & Hardening Spec

**Status:** in-progress

## Goal

Harden, optimize, clean up, and polish Everyindex (`eidx` / `eidx-eval`) across four focused, independently verified waves before moving to new features or a public `v0.1.0` release:

1. **Wave 1 (`01-correctness-safety-privacy.md`):** Subprocess timeouts + process-group cleanup, non-fatal directory scan errors, MCP `image_path` privacy boundary, HEIC `peek --keyframe`, cloud-only video segment cleanup, stable iCloud locators, `triage` error/UPSERT safety, FTS5/MCP/`watch`/`launchd`/eval correctness fixes.
2. **Wave 2 (`02-performance-scalability.md`):** Batched idle-sync DB updates + `synchronous = NORMAL` + preloaded `interpreter_runs`, cached Apple Photos schema/buckets + `busy_timeout`, single-materialization `backfill` + `rclone` hash-hint honor, single `ffprobe` + midpoint frame reuse + text/PDF size cap, SQL Decision filters + deferred `first_interp` + `user_version` DDL gating + composite `interpretations` index.
3. **Wave 3 (`03-structure-and-tests.md`):** Feature-gate `eval` behind `Cargo.toml` feature `eval`, decompose oversized modules (`main.rs`, `catalog/mod.rs`, `eval/mod.rs`, `eval/agent.rs`), remove post-Action scars (`Connector::inspect`/`exists`/`ItemSnapshot`, `auto_approve_threshold`, `is_bash`), consolidate `tests/common/mod.rs`, eliminate flaky/offline test hazards, split `round1_`–`round6_` mega-tests, and close high-priority real-world test coverage gaps.
4. **Wave 4 (`04-cli-ux-packaging-hygiene.md`):** Canonicalize `current_exe()` for symlink Clipstral helper discovery, forward interpreter flags in `eidx mcp setup`, add `eidx --version`, `eidx source remove`, and `eidx doctor`, improve actionable error hints, pin Clipstral HF revision + `uv.lock`, add root `LICENSE` + `Cargo.toml` metadata + `CONTRIBUTING.md` + `SECURITY.md`, upgrade CI (`cargo doc`, Linux `cargo check`, script syntax checks), and scrub legacy `oe`/personal notes from `.scratch/` and `evals/build_corpus.py`.

## Out of Scope

- Adding new Connectors (e.g., Voice Memos, Apple Notes) or new UI launchers.
- Changing Everyindex's strictly read-only Source invariant (ADR 0011).
- Publishing to crates.io or flipping the GitHub repository public.
