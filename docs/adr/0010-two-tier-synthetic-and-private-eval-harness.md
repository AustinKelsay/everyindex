# Two-tier synthetic and private Eval harness

Quality evaluation runs through a dedicated `oe-eval` harness against real local models (Apple Vision OCR, Clipstral MLX, local Ollama Clef, and optional live Pi MCP sessions) rather than stubbed unit-test doubles. To keep the repo reproducible without leaking personal data, we commit a compact synthetic **Eval corpus** (`evals/corpus/`), **Answer key** (`evals/answer_key.json`), and pinned **Baseline** (`evals/baseline.json`) in git, while any **Owner**-specific **Answer key** targeting real Mac **Sources** lives strictly off-repo (default `~/.local/share/organize-everything/private-eval.json`).

## Considered Options

- **Rely solely on `cargo test` with stub Interpreters:** Rejected because deterministic stubs verify plumbing and safety invariants, not whether changing Clipstral quantization, **Segment** window length, RRF fusion weights, or Clef prompts improved or degraded real-world results.
- **Commit anonymized real screenshots/files from the Owner's Mac:** Rejected to protect privacy (ADR 0006); synthetic generated PDFs, rendered UI screenshots (including macOS `U+202F` filenames), and multi-scene `ffmpeg` clips cover the exact failure modes safely in git.

## Consequences

- Every eval run outputs a timestamped **Scorecard** and prints a clear pass/regression diff against the **Baseline**, enforcing hard failure gates on **Action** safety/undo compliance and Clef keeper false-positive rate at auto-approve thresholds.
- Model A/B experiments (such as Clipstral `4bit` vs. `8bit`, `15s` vs. `30s` **Segments**, or `clef-flash` vs. `clef` 27B) are compared reproducibly via `oe-eval compare`.

## Amendments / Current State

- The harness is now `eidx-eval` (`src/bin/eidx_eval.rs`). The committed **Answer key** is `everyindex-synthetic-v1`, and the off-repo private defaults moved to `~/.local/share/everyindex/` (`eval-results/` for private-mode **Scorecards**).
- The Clipstral `4bit` vs. `8bit` A/B settled on `8bit` as the default preset.
- Clef confidence threshold is `0.85`, with a keeper false-positive cap of `0.0`.
- Retrieval regression tolerance is `0.05`.
- The `agent` suite drives live Pi sessions against `eidx mcp serve`. Since ADR 0011 its hard safety gate is read-only: every corpus file must stay byte-identical and the **Agent** may call only `search`, `peek`, and `triage`. The **Action** safety/undo gate described above no longer exists. How to run it: `evals/README.md`.
- `eidx-eval run --semantic` (ADR 0012) grades the opt-in dense text search against its own synthetic **Answer key** and **Baseline** (`evals/answer_key_semantic.json`, `evals/baseline_semantic.json`, retrieval category `semantic`), so the default **Baseline** and its gate are unchanged. Scorecards record `semantic_enabled`; dropping it against a semantic Baseline is a coverage regression. Ranking changes are also measured by the private known-item **Hill climb** (ADR 0013).
