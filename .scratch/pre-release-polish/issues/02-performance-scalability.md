# 02 — Performance & Scalability Optimization

**Status:** ready

## Requirements

1. **Idle sync batching & SQLite durability tuning:** Set `PRAGMA synchronous = NORMAL;`, preload `interpreter_runs` per Source, and batch skipped/stale `UPDATE`s in one transaction using cached statements.
2. **Apple Photos connector caching & `busy_timeout`:** Set 5s `busy_timeout` on `Photos.sqlite`, eliminate duplicate `PRAGMA table_info`, and cache schema + hex derivative directory listings across `materialize()` calls.
3. **Single-materialization `backfill` & `rclone` hash-hint honor:** Materialize each Item at most once per sync pass, record missing `interpreter_runs` markers on legacy matches, and check `scanned.content_hash_hint` before re-downloading changed-mtime `rclone` items.
4. **Video probe/frame efficiency & text/PDF size cap:** Combine 4× `ffprobe` calls into one JSON `MediaProbe`, reuse midpoint sampled frames for segment OCR when both visual and OCR run, and cap plain-text/PDF extracted text size cleanly.
5. **Search & schema query tuning:** Push Decision filters into SQL (no N+1), defer `first_interp` in `search_visual_knn` to post-dedup winners, gate `Catalog::open` DDL via `PRAGMA user_version`, and add composite index `idx_interpretations_item_kind_seg`.
