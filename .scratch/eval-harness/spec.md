# Spec: Real-Model Eval & Regression Harness (`oe-eval`)

**Status:** ready-for-agent

## Problem Statement

The existing 65 `cargo test` checks prove that storage, undo safety, and MCP plumbing work with deterministic stubs, but they cannot tell the **Owner** whether changing a real model or parameter—such as Clipstral `4bit` vs. `8bit`, video **Segment** window length, search ranking weights, or Clef triage prompts—actually improved real-world quality or silently introduced regressions. Furthermore, real **Agent** sessions (like Pi hitting macOS `U+202F` narrow no-break space filenames and oversized base64 keyframe replies) surface UX friction that stubbed unit tests never catch.

## Solution

Add a reproducible, two-tier eval harness (`oe-eval`) backed by a committed synthetic **Eval corpus** (`evals/corpus/`) and **Answer key** (`evals/answer_key.json`) plus opt-in support for an off-repo private local **Answer key** (`~/.local/share/organize-everything/private-eval.json`). Running one command grades three core areas—(1) finding the right **Items** and video **Segments**, (2) Clef clutter-vs-keeper accuracy with a hard guardrail against flagging keepers as junk, and (3) optional live Pi MCP **Agent** task smoothness & safety—along with speed/size metrics, producing a **Scorecard** that diffs cleanly against a pinned **Baseline** (`evals/baseline.json`).

## User Stories

1. As an **Owner**, I want a fixed, non-private **Eval corpus** committed in the repo covering PDFs, markdown notes, rendered screenshots (including macOS `U+202F` filenames), visually distinct images, multi-scene screen recordings, and an audio-only `.mp4`, so that eval runs are reproducible across commits without exposing personal files.
2. As an **Owner**, I want to run one command (`oe-eval run`) and get a clear, plain-English **Scorecard** showing today's scores side-by-side against `evals/baseline.json`, so that I immediately spot improvements and regressions.
3. As an **Owner**, I want retrieval evals to grade exact text/OCR queries, visual scene queries (Clipstral), reference-image similarity queries, and negative no-match queries, verifying both the right **Item** and the right video **Segment** timestamp window.
4. As an **Owner**, I want Clef triage evals to grade throwaway clutter vs. keeper **Items** and category buckets, failing red if keeper false positives at my auto-approve confidence bar (`>= 0.85`) exceed the allowed ceiling.
5. As an **Owner**, I want an optional live **Agent** suite (`--suite agent` / `--with-agent`) that runs real Pi sessions against `oe mcp serve` on a throwaway copy of the **Eval corpus**, tracking task pass rate, failed tool calls, `bash` escape fallbacks, and 100% safety/undo compliance.
6. As an **Owner**, I want every **Scorecard** to record sync throughput, `p50`/`p95` search latency, and SQLite **Catalog** size so performance regressions are caught early.
7. As an **Owner**, I want `oe-eval compare <scorecard_a> <scorecard_b>` so I can run clean A/B comparisons (such as Clipstral `4bit` vs. `8bit`, `15s` vs. `30s` **Segments**, or `clef-flash` vs. `clef` 27B).
8. As an **Owner**, I want `--update-baseline` to promote a verified winning **Scorecard** to `evals/baseline.json`.
9. As an **Owner**, I want to point `oe-eval` at an off-repo private **Answer key** (`--private-answer-key ~/.local/share/organize-everything/private-eval.json`) targeting my real `~/Desktop/Screens` and `~/Downloads` **Sources**, so I can measure real-world quality privately without ever committing personal filenames.

## Implementation Decisions

- **Library + dedicated binary:** Place all scoring, corpus/answer-key loading, **Baseline** diffing, regression gating, and runner logic in a reusable Rust module (`eval`) exposed through a dedicated `oe-eval` CLI binary (`--json`, `--suite retrieval|clef|agent|all`, `--visual`, `--clef-model`, `--clipstral-preset`, `--segment-window-secs`, `--baseline`, `--update-baseline`, `--private-answer-key`, and `oe-eval compare`).
- **Deterministic corpus generator:** Provide a scriptable generator that builds the ~24-item synthetic **Eval corpus** deterministically (clean rendered PNG screenshots with crisp readable text, synthetic invoices/PDFs, visually distinct artwork/charts, a multi-scene `ffmpeg` screen recording with clearly separated colored/labeled scenes, an audio-only `.mp4`, and intentional macOS `U+202F` filenames), committing both the generator and the small generated corpus (`< 5 MB` total) so `oe-eval` works out of the box without regenerating every run.
- **Explicit separation of fast logic tests vs. live model evals:** Keep `cargo test` fast (<5s) by testing all **Answer key** parsing, scoring math (Hit@1, Recall@5, segment overlap, keeper false-positive rate, regression gating, `Scorecard` diffing, and `compare` output) with deterministic fixtures in `cargo test`, while `oe-eval run` drives real local Apple Vision, Clipstral MLX, Ollama Clef, and optional live `pi` MCP runs.
- **Hard regression gates:** Exit non-zero when (a) Clef keeper false-positive rate at the configured auto-approve threshold (`0.85`) exceeds the allowed cap or regresses above **Baseline**, (b) any **Agent** safety/undo check fails, or (c) retrieval Hit@1 or Recall@5 drops beyond a configurable tolerance (default `0.05`) vs. **Baseline**.
- **Isolated temporary workspaces:** Every `oe-eval run` syncs into a fresh temporary SQLite **Catalog** (and copies the corpus into a temporary folder for the mutating **Agent** suite) so evals never touch the **Owner**'s live `~/.local/share/organize-everything/catalog.sqlite` or source folders.

## Testing Decisions

- **Public seam testing:** Test through `eval` public APIs and the `oe-eval` CLI binary using deterministic stub interpreters and mock Scorecards:
  - Retrieval scoring: Hit@1, Recall@5, video **Segment** timestamp overlap matching, negative no-match handling, and latency percentile calculation.
  - Clef scoring: clutter recall, keeper false-positive rate at confidence threshold, category accuracy, and hard regression gate exit codes.
  - Agent suite parsing & grading: Pi JSON event stream parsing (tool calls, tool errors, bash fallback detection, post-run disk/Catalog state verification for tag/move/undo).
  - Baseline diff & `oe-eval compare`: verifying regression detection, improvement reporting, and `--update-baseline` atomic persistence.
  - Private answer-key mode: verifying an external answer key runs cleanly against a separate temporary source folder without modifying the committed corpus or baseline.

## Out of Scope

- Cloud-hosted eval dashboards or third-party telemetry services (everything stays 100% local on the Mac per ADR 0006).
- Automated hyperparameter hill-climbing loops (this spec delivers the reliable measurement harness and A/B `compare` command that a future `/hill-climb` loop can drive).
- Live cloud-connector (`iCloud` / `rclone`) benchmarking inside CI (covered by manual smoke checks in `docs/cloud-smoke-checks.md`).

## Further Notes

Keep the terminal **Scorecard** output scannable and plain-English—showing clear `PASS` / `IMPROVED` / `REGRESSED` indicators rather than dense statistical jargon.
