# Everyindex Evaluation Report

This report summarizes observed `eidx-eval` results on the committed synthetic **Eval corpus** (`evals/corpus/`, 25 Items, SHA-256 fingerprint `81430a5bd3c1f369dabe57a632fc43aa4c736095c9aacd20fd2053043eb35bde`) and **Answer key** (`evals/answer_key.json`, `everyindex-synthetic-v1`). Raw timestamped run artifacts live in gitignored `evals/results/`.

## 1. CI Offline Retrieval Gate (`--suite retrieval --no-baseline`)

Runs automatically in `.github/workflows/ci.yml` on every push and pull request with zero external model downloads or network calls (exercising pure-Rust document parsing, `pdftotext`, native Apple Vision OCR, video multi-frame OCR, and FTS5 lexical search + negative rejection):

| Metric | Observed | Requirement |
| --- | --- | --- |
| Corpus Sync | 25 indexed, 0 errors | `sync_errors == 0` |
| Evaluated Queries | 17 / 23 (14 `exact_text`, 3 `negative`; 6 model-dependent queries skipped offline) | `>= 17` |
| `exact_text` Hit@1 | **1.000** (14 / 14) | `== 1.0` |
| `exact_text` Recall@5 | **1.000** (14 / 14) | `== 1.0` |
| `exact_text` MRR | **1.000** | `>= 0.95` |
| Negative False Positives | **0 / 3** (`0.0%`) | `== 0` |
| Hard Safety Gates | **0 failures** (`hard_gate_blocked=false`, `safety_failed=false`) | `0 failures` |

## 2. Full Local Multimodal Retrieval Run (`--visual` + `--whisper-model`)

Executed locally on Apple Silicon against the exact same checkout using cached Clipstral MLX (`notnotsamuel/mistral-multimodal-embed-1B-MLX`) and local Whisper (`ggml-large-v3-turbo-q5_0.bin`), covering all 23 / 23 queries in `evals/answer_key.json`:

| Category | Evaluated | Hit@1 | Recall@5 | MRR | Notes |
| --- | --- | --- | --- | --- | --- |
| `exact_text` | 14 / 14 | 1.000 | 1.000 | 1.000 | PDF, Markdown, plain text, macOS `U+202F` screenshots, video slide OCR |
| `visual` | 4 / 4 | 1.000 | 1.000 | 1.000 | Text-free scene queries + crimson video alert segment |
| `image_similarity` | 1 / 1 | 1.000 | 1.000 | 1.000 | `non_self_hit_at_1 = 1.000` |
| `speech_transcript` | 1 / 1 | 1.000 | 1.000 | 1.000 | Audio-only `.mp4` Whisper transcript localization |
| `negative` | 3 / 3 | — | — | — | `0 / 3` false positives (`0.0%`) |
| **Overall** | **23 / 23** | **1.000** | **1.000** | **1.000** | `segment_match_accuracy = 1.000`, `segment_temporal_iou = 0.812`, p50 `4.17 ms`, p95 `34.25 ms` |

## 3. Additional Suites & Scope Notes

- **Hill-climb harness tests:** `python3 -I -m unittest discover -s evals/hillclimb -p 'test_*.py'` passes cleanly offline in CI.
- **Suites not executed in this run:** `--suite clef` (requires local Ollama serving `clef-flash` / `clef`) and `--suite agent` (requires live `pi` CLI session) were not run because Ollama is not running in this environment. Their historical full-stack baseline remains pinned in `evals/baseline.json`.
- **Reproduce locally:**
  ```bash
  # Offline CI retrieval gate (no model downloads)
  cargo run --release --features eval --bin eidx-eval -- run --suite retrieval --no-baseline

  # Full local retrieval (Clipstral MLX + Whisper)
  ./target/release/eidx-eval run --suite retrieval --visual \
    --clipstral-helper helpers/clipstral/clipstral_embed.py \
    --whisper-model ~/.cache/eidx-guide/whisper/ggml-large-v3-turbo-q5_0.bin \
    --no-baseline
  ```
