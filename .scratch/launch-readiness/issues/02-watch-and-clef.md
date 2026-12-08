# 02 — Event-Driven `watch` and Clef Triage Hill-Climb

**Status:** ready

## Requirements

1. **Event-driven `eidx watch`**: for local-folder and iCloud Drive Sources, subscribe to filesystem events (`notify`, FSEvents backend on macOS) and run an incremental Sync for only the affected Source after a debounce window (default 2 s). Keep a periodic interval pass as the fallback for Apple Photos, `rclone`, and missed events (`--interval-secs`, default 300 when events are on). `--poll` keeps the old fixed-interval behaviour. `--max-runs` still bounds the loop for tests. No idle wakeups beyond the fallback interval.
2. **Clef triage quality**: improve the Decision input context (for example richer file metadata such as size, age, image dimensions, and the Interpretation kinds present) and measure it with `eidx-eval compare` against `evals/baseline.json` on real local models. Keep changes that measurably raise clutter recall or category accuracy with no rise in keeper false positives. Version the change per `AGENTS.md` (Decision `schema_version`). Do not edit Answer key questions or expectations.

## Acceptance

- Tests cover debounce coalescing, per-Source targeting, and the interval fallback with a fake clock or short real windows.
- A before/after Clef Scorecard diff is recorded in the PR; `evals/baseline.json` is refreshed only on a real-model run.
