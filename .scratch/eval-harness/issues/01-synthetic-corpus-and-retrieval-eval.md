# 01: Synthetic Eval corpus, Retrieval eval suite, and Baseline diff runner

**What to build:** Create a deterministic generator and committed ~24-item non-private **Eval corpus** (`evals/corpus/`) + **Answer key** (`evals/answer_key.json`) covering PDFs, markdown docs, rendered screenshots (including macOS `U+202F` filenames), visually distinct images, a multi-scene `ffmpeg` screen recording, and an audio-only `.mp4`. Build the `oe-eval` Rust module and binary (`oe-eval run --suite retrieval`) that syncs into a fresh temporary **Catalog**, runs exact-text/OCR, visual (when `--visual`), reference-image, and negative no-match queries, computes Hit@1, Recall@5 (with video **Segment** overlap checks), no-match false-positive rate, and `p50`/`p95` search latency + **Catalog** size, saves a timestamped **Scorecard**, supports `--private-answer-key <PATH>`, and diffs cleanly against `evals/baseline.json` (plus `--update-baseline`).

**Blocked by:** None (can start immediately).

**Status:** ready-for-agent

- [ ] Deterministic generator creates a compact (`< 5 MB`), committed non-private **Eval corpus** under `evals/corpus/` including macOS `U+202F` screenshot filenames, multi-scene video, PDFs, and an audio-only `.mp4`
- [ ] `evals/answer_key.json` defines ~20+ retrieval queries across exact OCR/text, visual scene, reference-image similarity, and negative no-match cases with expected **Items** and video **Segment** windows
- [ ] `oe-eval run --suite retrieval` runs in an isolated temporary **Catalog**, records Hit@1, Recall@5, segment match accuracy, no-match false positives, sync time, `p50`/`p95` latency, and **Catalog** bytes, and writes a JSON **Scorecard**
- [ ] Diffs against `evals/baseline.json` with clear `PASS`/`IMPROVED`/`REGRESSED` terminal output, non-zero exit on regression beyond tolerance, and `--update-baseline` support
- [ ] Supports `--private-answer-key <PATH>` for off-repo real-folder evals without touching committed files
- [ ] Fast `cargo test` unit/integration tests cover scoring math, segment overlap, negative queries, baseline regression gating, and CLI `--json` output
