# 01 — Correctness, Safety & Privacy-Boundary Hardening

**Status:** done (merged 3da1999)

## Requirements

1. **Subprocess timeouts & process-group cleanup (`src/subprocess.rs`):**
   - Route `pdftotext`, `ffmpeg`, `ffprobe`, `sips`, `whisper-cli`, custom speech commands, and `rclone` through a shared timeout-enforcing subprocess runner that puts child processes in their own process group on Unix and kills the entire group on timeout.
   - Add per-request timeout + graceful shutdown (close stdin, brief wait, process-group kill) for the Clipstral `uv` NDJSON worker so `uv` never orphans a Python MLX child holding unified memory.
   - Enforce a configurable max materialization file-size guard on `RcloneConnector::materialize` (default 512 MiB) so multi-GB remote files cannot exhaust `/tmp`.
2. **Non-fatal folder walk errors (`LocalFolderConnector`, `IcloudDriveConnector`, `sync.rs`):**
   - Collect per-entry `WalkDir`/metadata errors during `scan_with_errors()` as non-fatal `ScanError` items recorded in `SyncReport.errors` instead of aborting the whole Source sync.
   - Do not mark existing items under an errored directory prefix as `stale`.
3. **MCP `search(image_path=...)` privacy boundary:**
   - Restrict MCP `search` `image_path` to locators already indexed in the Catalog or canonicalizing inside a registered Source root; keep arbitrary local reference image paths working on the Owner CLI.
4. **Media & cloud-eviction correctness:**
   - `peek --keyframe` dispatches `ItemMediaKind::Image` to `render_bounded_image_jpeg` (fixing `.heic`/`.heif` via `sips`) and `ItemMediaKind::Video` to `extract_keyframe_jpeg`; add `"heif"` to `LocalFolderConnector::classify_extension`.
   - Evicting a Video/Audio item to `cloud_only` (or changing away from Video/Audio) clears `segments`, segment `interpretations`, and `interpretations_fts`.
   - `IcloudDriveConnector` uses the logical path as stable `locator` for `.name.icloud` placeholders so eviction/download cycles preserve `item_id` and Decisions while `materialize()` still returns `ConnectorError::CloudOnlyItem`.
   - `Catalog::triage` does not silently swallow image/video materialization errors when no text interpretation exists, caps raw fallback image bytes (10 MiB), and uses atomic SQL `ON CONFLICT ... DO UPDATE ... RETURNING id` inside transactions.
5. **Query, `rclone`, `watch`, `launchd`, MCP & Eval edge cases:**
   - `build_fts_query` strips standalone punctuation tokens (zero alphanumeric chars); `min_visual_similarity` compares `< f64::from(floor)` without adding `+ 1e-4` (so `1.0` matches exact `1.0`).
   - `parse_rfc3339_ns` rejects non-ASCII input before byte-slicing and validates `:` and time bounds.
   - `eidx watch` logs transient sync errors to stderr and continues to the next tick instead of crashing.
   - `launchd` validates `label` against `/` and `..` traversal and retries `launchctl bootstrap` briefly after `bootout`.
   - MCP: align `MIN_MCP_SNIPPET_CHARS = 16`, reject empty `source: ""`, report `clamped` in `triage`, skip `transcript` in `excerpts` whenever `wants_transcript` is true, and only suppress JSON-RPC responses when `id.is_none()`.
   - Eval: fix `resolve_path_for_containment` symlink-before-`..` bug, fix `evaluate_all_hard_gates` Clef FP fallback suppression and unify callers, and route `normalize_locator_key` through `canonicalize_locator_key`.

## Verification

- Focused unit/integration tests proving each bug fix (timeout kill, `EACCES` non-fatal walk, MCP `image_path` rejection outside registered Sources, HEIC/image `peek --keyframe`, cloud-only video segment/FTS cleanup, iCloud eviction/download `item_id` stability, FTS punctuation query, `parse_rfc3339_ns` non-ASCII, `launchd` label traversal, MCP edge cases, eval hard-gate/containment).
- `cargo fmt --all -- --check`, `cargo clippy --all-targets -- -D warnings`, `RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --lib --document-private-items`, and `cargo test --quiet` all green.
