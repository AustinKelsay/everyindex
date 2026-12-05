# 04: Scorecard A/B compare CLI, eval docs, and real Apple Silicon Baseline capture

**What to build:** Add `oe-eval compare <scorecard_a.json> <scorecard_b.json>` for instant side-by-side A/B comparison across any two saved **Scorecards** (for example, Clipstral `4bit` vs. `8bit` or `15s` vs. `30s` **Segments**), add concise operator documentation in `evals/README.md` (covering quick run, A/B testing, `--update-baseline`, and creating a private off-repo `~/.local/share/organize-everything/private-eval.json`), and run `oe-eval run --visual` live on this Apple Silicon Mac to capture and commit the real initial `evals/baseline.json`.

**Blocked by:** 01: Synthetic Eval corpus, Retrieval eval suite, and Baseline diff runner; 02: Clef Decision calibration & keeper-safety eval suite; 03: Live Pi MCP Agent smoothness and safety eval suite.

**Status:** ready-for-agent

- [ ] `oe-eval compare <A> <B>` prints a clean, plain-English side-by-side delta table (and supports `--json`) covering retrieval, Clef, agent smoothness, and latency/size metrics
- [ ] `evals/README.md` documents how to run evals, run A/B comparisons, update `evals/baseline.json`, and configure an off-repo private **Answer key**
- [ ] Fast `cargo test` verifies `oe-eval compare` delta calculations and `--json` output
- [ ] Real `evals/baseline.json` is captured on this Apple Silicon against real Apple Vision OCR, real Clipstral MLX, and real Ollama `clef-flash` and committed cleanly
