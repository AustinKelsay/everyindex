# 01: Cache per-stage `interpreter_runs` markers to eliminate idle incremental-sync churn

**What to build:** Add an additive `interpreter_runs(item_id, stage, interpreter_name, interpreter_version, updated_at_ms)` table in `src/catalog/schema.rs` and wire it through `Catalog` sync/backfill in `src/catalog/mod.rs` so audio-only `.mp4`, silent audio/video, and textless media **Items** are never re-probed, re-transcribed, or counted as `updated` on idle incremental sync passes—while version upgrades and content changes still re-run cleanly.

**Blocked by:** None.

**Status:** done

- [x] `interpreter_runs` table created in `SCHEMA_SQL` with `ON DELETE CASCADE` and primary key `(item_id, stage)`
- [x] Initial index, content update, and backfill paths record completed `(item_id, stage, name, version)` markers; content changes and `cloud_only` transitions clear stale markers
- [x] Backfill skips in O(1) when `interpreter_runs` already matches `(name, version)` and returns `updated = false` when an empty backfill clears zero prior rows
- [x] Focused TDD tests in `tests/idle_sync_idempotency.rs` prove audio-only `.mp4`, silent media, zero-span speech, version upgrades, and content edits behave cleanly with zero idle re-invocations
