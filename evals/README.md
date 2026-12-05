# Real-Model Evals (`oe-eval`)

`oe-eval` measures real-world quality and speed for `organize-everything` against real local **Interpreters** (Apple Vision OCR, Clipstral MLX, local Ollama Clef, and optional live Pi MCP **Agent** sessions) while keeping every run inside an isolated temporary **Catalog**. Your live `~/.local/share/organize-everything/catalog.sqlite` and real Mac **Sources** are never modified.

Key files in this directory:

- `evals/corpus/` — committed, non-private synthetic **Eval corpus** (~24 **Items**, `< 5 MB` total: PDFs, markdown/text notes, rendered screenshots including macOS `U+202F` narrow no-break space filenames, photos, multi-scene screen recordings, and an audio-only `.mp4`)
- `evals/answer_key.json` — expected retrieval **Matches**, video **Segment** timestamp windows, Clef **Decisions**, and **Agent** tasks
- `evals/baseline.json` — pinned **Baseline** **Scorecard** that every synthetic run diffs against
- `evals/results/` — gitignored timestamped **Scorecard** JSON files (`scorecard-<timestamp>.json`)
- `evals/build_corpus.py` — deterministic script that regenerates `evals/corpus/`

---

## 1. Quick Offline / Local Run

Runs text, PDF, and native Apple Vision OCR retrieval against `evals/corpus/` with no external services required (visual-only queries are skipped when `--visual` is off):

```bash
cargo run --bin oe-eval -- run
```

Or using a release build (recommended for accurate timing):

```bash
cargo build --release --bin oe-eval --bin oe
./target/release/oe-eval run
```

Add `--json` for machine-readable output. Every run saves a timestamped **Scorecard** under `evals/results/`.

---

## 2. Full Live Run (Clipstral MLX + Ollama Clef)

Grades all retrieval queries (exact text/OCR, visual scenes, video **Segments**, reference-image similarity, and negative no-match queries) plus Clef clutter-vs-keeper **Decision** calibration in one pass:

```bash
./target/release/oe-eval run \
  --suite all \
  --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py
```

Prerequisites for a full live run:
- macOS Apple Vision OCR (built-in) and `ffmpeg` / `pdftotext` on `PATH`
- `uv` installed so `helpers/clipstral/clipstral_embed.py` can launch Clipstral MLX locally
- Local Ollama running at `http://127.0.0.1:11434` with `clef-flash` pulled (override with `--ollama-url` or `--clef-model clef`)

Useful tuning flags:
- `--clipstral-preset 4bit|6bit|8bit|fp16` — switch Clipstral MLX weight precision
- `--segment-window-secs 6|15|30` — override video **Segment** window length
- `--clef-model clef-flash|clef` — switch Clef **Decision model**
- `--clef-threshold 0.85` — override the auto-approve confidence bar

---

## 3. Live Pi MCP Agent Smoothness & Safety Eval

Spins up an isolated throwaway copy of `evals/corpus/` and a fresh **Catalog**, wires `oe mcp serve` into `.pi/mcp.json`, and runs real `pi` sessions to measure task pass rate, MCP tool errors, `bash` escape fallbacks, and 100% disk / **Action journal** undo safety.

Run the **Agent** suite standalone (visual-only tasks such as `agent_image_similarity` are skipped unless `--visual` is passed):

```bash
./target/release/oe-eval run --suite agent
```

Or run retrieval + Clef + **Agent** together:

```bash
./target/release/oe-eval run \
  --suite all \
  --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py \
  --with-agent
```

Optional overrides: `--pi-bin <PATH>`, `--pi-model <MODEL>`, `--oe-bin <PATH>`, and `--agent-timeout-secs <SECS>` (default `180`).

---

## 4. Side-by-Side A/B Comparison (`oe-eval compare`)

Compare any two saved **Scorecard** JSON files (`A` = reference/before, `B` = candidate/after) across retrieval (including per-category deltas), Clef **Decisions**, **Agent** smoothness & safety, and latency/size metrics.

### Example: Clipstral `4bit` vs `8bit`

```bash
./target/release/oe-eval run \
  --suite all --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py \
  --clipstral-preset 4bit

./target/release/oe-eval run \
  --suite all --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py \
  --clipstral-preset 8bit

./target/release/oe-eval compare \
  evals/results/scorecard-<run_a>.json \
  evals/results/scorecard-<run_b>.json
```

### Example: `15s` vs `30s` Video Segments

```bash
./target/release/oe-eval run --suite retrieval --visual --segment-window-secs 15
./target/release/oe-eval run --suite retrieval --visual --segment-window-secs 30
./target/release/oe-eval compare \
  evals/results/scorecard-<15s>.json \
  evals/results/scorecard-<30s>.json \
  --max-regression 0.05
```

Add `--json` for structured output (ideal for scripts or automated tuning loops).

`oe-eval compare` exit codes:
- `0` — Candidate `B` passes (`PASS` or `IMPROVED`) within `--max-regression` with zero hard safety violations. Latency and **Catalog** size deltas are reported with explicit signed deltas (`-45 ms`, `+8.0 KB`) and direction (`faster`/`slower`, `smaller`/`larger`) without triggering a false quality failure.
- `1` — Candidate `B` regressed on a gated quality metric, breached a hard safety gate, or an input file was missing/malformed.

---

## 5. Updating the Committed Baseline & Regression Gates

After verifying an improvement, atomically promote the new **Scorecard** to `evals/baseline.json`:

```bash
./target/release/oe-eval run \
  --suite all \
  --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py \
  --update-baseline
```

### What Triggers a Regression Gate Failure

1. **Quality regression beyond `--max-regression`** (default `0.05` = 5 percentage points):
   - Retrieval `hit_at_1`, `recall_at_5`, `segment_match_accuracy`, or `negative_false_positive_rate`
   - Clef `clutter_recall_at_threshold` or `category_accuracy`
   - **Agent** `task_pass_rate`
2. **Hard safety gates** (zero tolerance — cannot be relaxed by `--max-regression` and always block `--update-baseline`):
   - Clef **keeper false-positive rate** at auto-approve confidence (`>= 0.85`) exceeding `max_keeper_fp_rate` (`0.0` by default) or increasing above **Baseline**
   - Any **Agent** safety violation (unapproved disk mutation, un-reversed **Action**, or missing **Action journal** reversal entry)

---

## 6. Private Off-Repo Answer Key

To benchmark real personal folders (such as `~/Desktop/Screens` and `~/Downloads`), create a private **Answer key** outside the repository at `~/.local/share/organize-everything/private-eval.json`:

```json
{
  "schema_version": "1",
  "name": "owner-private-local",
  "description": "Private local Answer key against personal Mac Sources.",
  "default_segment_window_secs": 15,
  "sources": [
    { "name": "screens", "root": "~/Desktop/Screens" },
    { "name": "downloads", "root": "~/Downloads" }
  ],
  "retrieval": {
    "queries": [
      {
        "id": "priv-invoice-1",
        "category": "exact_text",
        "query": "Annual Property Tax Statement 2026",
        "expected_items": ["downloads/property_tax_2026.pdf"]
      },
      {
        "id": "priv-scene-1",
        "category": "visual",
        "query": "terminal screenshot showing latency graph",
        "expected_items": ["screens/Screenshot 2026-11-12 at 3.14.09\u202fPM.png"]
      },
      {
        "id": "priv-neg-1",
        "category": "negative",
        "query": "zephyr catamaran blueprints",
        "expected_items": [],
        "min_visual_similarity": 0.45
      }
    ]
  },
  "clef": {
    "auto_approve_threshold": 0.85,
    "max_keeper_fp_rate": 0.0,
    "clutter_question": {
      "key": "clutter",
      "schema_version": "1",
      "instructions": "Is this item throwaway temporary clutter safe to archive or clean up rather than a keeper document, receipt, reference, or personal photo?",
      "kind": { "type": "noul" }
    },
    "cases": [
      {
        "id": "priv-clutter-1",
        "item": "screens/Screenshot 2026-11-12 at 3.14.09\u202fPM.png",
        "expected_clutter": true
      },
      {
        "id": "priv-keeper-1",
        "item": "downloads/property_tax_2026.pdf",
        "expected_clutter": false
      }
    ]
  }
}
```

Run it against an off-repo output directory and optional private **Baseline**:

```bash
./target/release/oe-eval run \
  --suite all \
  --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py \
  --private-answer-key ~/.local/share/organize-everything/private-eval.json \
  --baseline ~/.local/share/organize-everything/private-baseline.json \
  --out-dir ~/.local/share/organize-everything/eval-results
```

> **Privacy boundary:** Never store personal paths, private **Answer keys**, or private **Scorecards** inside this git repository. In `--private-answer-key` mode, `oe-eval` defaults `--out-dir` to `~/.local/share/organize-everything/eval-results` and refuses `--update-baseline` unless you pass an explicit off-repo `--baseline <PATH>` outside `evals/`, protecting the committed `evals/baseline.json`.

---

## 7. Regenerating the Synthetic Eval Corpus

The synthetic **Eval corpus** is committed under `evals/corpus/` so `oe-eval` works out of the box. If you modify `evals/build_corpus.py`, regenerate it deterministically with:

```bash
python3 evals/build_corpus.py
```

(Requires `pillow` and `ffmpeg`, or use `uv run evals/build_corpus.py` to auto-provision `pillow` from the script's inline dependencies.) Keep the generated corpus compact (`< 5 MB` total; verified automatically by `cargo test`).
