# Issue 01: Filter compatible Apple Photos derivatives and cache bucket scans

**Status:** done (shipped `2017177`, review fixes `232ad61`)

- **Scope:** `src/connector/apple_photos.rs`, `tests/external_connectors_e2e.rs`
- **Acceptance:**
  - `resources/renders/*.plist`, `*.THM`, `*.ithmb`, and image-only derivatives for `Video` Items are never returned by `ApplePhotosConnector::resolve_local_media_path`.
  - Valid image derivatives (`*.jpeg`, `*.png`, `*.heic`, etc.) and video originals/derivatives (`*.mov`, `*.mp4`, etc.) still resolve deterministically (lexicographical order, with `originals/` taking precedence).
  - Duplicate preview directories are deduplicated and per-bucket sorted directory listings are cached for `O(1)` lookup during `scan()` while validating materialization at selection time, maintaining exact parity with `materialize()`/`inspect()`.
  - `cargo clippy --all-targets -- -D warnings` and `cargo test --quiet` pass with new unit and end-to-end regression tests.
