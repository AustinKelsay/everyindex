# Issue 01: Filter compatible Apple Photos derivatives and cache bucket scans

- **Status:** done
- **Scope:** `src/connector/apple_photos.rs`, `tests/external_connectors_e2e.rs`
- **Acceptance:**
  - `resources/renders/*.plist`, `*.THM`, `*.ithmb`, and image-only derivatives for `Video` assets are never returned by `ApplePhotosConnector::resolve_local_media_path`.
  - Valid image derivatives (`*.jpeg`, `*.png`, `*.heic`, etc.) and video originals/derivatives (`*.mov`, `*.mp4`, etc.) still resolve deterministically (lexicographical order).
  - Duplicate preview directories are deduplicated and per-bucket `read_dir` listings are cached during `scan()` with identical resolution semantics to `materialize()`/`inspect()`.
  - `cargo clippy --all-targets -- -D warnings` and `cargo test --quiet` pass with new regression tests.
