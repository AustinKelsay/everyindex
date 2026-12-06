# Spec: Eliminate Idle Incremental-Sync Churn & Add GitHub Actions CI

**Status:** done

## Problem Statement

1. **Idle background-sync churn:** Live macOS `launchd` logs revealed that audio-only `.mp4` **Items** (classified as `video` by extension with no video stream) trigger `updated += 1` on *every* incremental `oe sync --visual` pass because `backfill_missing_visual_embeddings` finds zero `embeddings` rows, re-probes the file, runs an empty write transaction, and still marks the **Item** updated. Similarly, silent audio/video **Items** (zero speech spans) and textless videos (zero OCR rows) re-materialize and re-invoke **Interpreters** on every pass because empty results leave no version marker.
2. **Missing CI workflow:** The repository has no `.github/workflows/ci.yml` to automatically run `cargo clippy --all-targets -- -D warnings`, `cargo test --quiet`, and `cargo build --release --bin oe --bin oe-eval` on push and pull requests.

## Solution

1. **Per-stage `interpreter_runs` table in SQLite **Catalog** (`src/catalog/schema.rs`, `src/catalog/mod.rs`):**
   - Record `(item_id, stage, interpreter_name, interpreter_version, updated_at_ms)` (`PRIMARY KEY (item_id, stage)`) whenever a `pdf`, `ocr`, `visual`, or `speech` **Interpreter** completes cleanly on an **Item**—including when its valid output is empty (audio-only `.mp4`, silent video/audio, textless video/image).
   - Check `interpreter_runs` before materializing or invoking **Interpreters** during `backfill_unchanged_active_item` (retaining existing `interpretations`/`embeddings` fallback checks so pre-existing **Catalogs** keep skipping already-populated **Items** without redundant work).
   - Clear `interpreter_runs` for an **Item** whenever its content hash changes or it transitions to `cloud_only`.
   - When backfill completes with empty output and no prior rows were removed, persist the `interpreter_runs` marker and return `updated = false` so idle sync reports `updated=0, skipped=N`.
2. **GitHub Actions CI (`.github/workflows/ci.yml`):**
   - Run `cargo clippy --all-targets -- -D warnings`, `cargo test --quiet`, and `cargo build --release --bin oe --bin oe-eval` on `macos-15` (installing `ffmpeg` and `poppler` via Homebrew so all integration tests exercise real media/PDF seams).

## Out of Scope

- Changing **Interpreter** output formats, search ranking, or `oe-eval` scoring.
- Running live MLX/Ollama models inside GitHub Actions runners.

## Testing Decisions

- Add focused integration tests in `tests/idle_sync_idempotency.rs` proving:
  1. An audio-only `.mp4` synced with `--visual` + `--speech` reports `indexed=1` on pass 1 and **`updated=0, skipped=1`** on pass 2 (with zero re-invocations of the visual or speech **Interpreters**).
  2. A silent `.mp4` (video-only, no audio stream) and a speech-empty `.wav` (speech **Interpreter** returning 0 spans) report `updated=0, skipped=N` on pass 2 with zero re-invocations.
  3. Upgrading an **Interpreter** version (e.g. `4bit` → `8bit` or speech `v1` → `v2`) invalidates the cached `interpreter_runs` marker and re-runs once, then skips cleanly on the following pass.
  4. Modifying file content clears `interpreter_runs` and re-indexes cleanly.
