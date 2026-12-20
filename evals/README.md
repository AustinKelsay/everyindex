# Real-Model Evals (`eidx-eval`)

`eidx-eval` measures real-world quality and speed for **Everyindex** (`eidx`) against real local **Interpreters** (Apple Vision OCR, Clipstral MLX, local Ollama Clef, and optional live Pi MCP **Agent** sessions) while keeping every run inside an isolated temporary **Catalog**. Your live `~/.local/share/everyindex/catalog.sqlite` and real Mac **Sources** are never modified.

Key files in this directory:

- `evals/corpus/` — committed, non-private synthetic **Eval corpus** (25 **Items**, `< 5 MB` total: PDFs, markdown/text notes, rendered screenshots including macOS `U+202F` narrow no-break space filenames, text-free visual photos/art, 45s/36s multi-scene screen recordings, and a spoken audio-only `.mp4`)
- `evals/answer_key.json` — the `everyindex-synthetic-v1` **Answer key**: expected retrieval **Matches**, video **Segment** timestamp windows, Clef **Decisions**, and read-only **Agent** tasks
- `evals/baseline.json` — pinned **Baseline** **Scorecard** that every synthetic run diffs against
- `evals/answer_key_semantic.json` + `evals/baseline_semantic.json` — the `everyindex-synthetic-semantic-v1` **Answer key** and **Baseline** for `--semantic` (section 8)
- `evals/results/` — gitignored timestamped **Scorecard** JSON files (`scorecard-<timestamp>.json`)
- `evals/build_corpus.py` — deterministic script that regenerates `evals/corpus/`
- `evals/seed_scenarios.py` — zero-dependency deterministic seed workspace generator (ADRs 0037–0038) creating realistic non-private datasets and `scenarios.json` for Kindle, Apple Books, Netscape/Raindrop/Pocket/Instapaper bookmarks, WhatsApp/Telegram/Slack/Signal chats, and Notion workspace + nested `.zip` exports
- `evals/hillclimb/` — the private known-item search **Hill climb** on your own Catalog, with its committed aggregate-only baseline and **Ledgers**. See [`evals/hillclimb/README.md`](hillclimb/README.md); use it for ranking and fusion changes the 25-Item synthetic corpus is too small to show.

---

## 1. Quick Offline / Local Run

Runs text, PDF, and native Apple Vision OCR retrieval against `evals/corpus/` with no external services required (visual-only and speech-only queries are skipped when `--visual` / `--whisper-model` are off; `--no-baseline` skips diffing against the full `visual=on, speech=on` + Clef `evals/baseline.json`):

```bash
cargo run --features eval --bin eidx-eval -- run --no-baseline
```

Or using a release build (recommended for accurate timing):

```bash
cargo build --release --features eval --bin eidx --bin eidx-eval
./target/release/eidx-eval run --no-baseline
```

Add `--json` for machine-readable output. Every run saves a timestamped **Scorecard** under `evals/results/`.

---

## 2. Full Live Run (Clipstral MLX + Whisper + Ollama Clef)

Grades all 23 retrieval queries (exact text/OCR, visual scenes, video **Segments**, speech transcripts, reference-image similarity, and negative no-match queries) plus Clef clutter-vs-keeper **Decision** calibration in one pass:

```bash
./target/release/eidx-eval run \
  --suite all \
  --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py \
  --whisper-model ~/.local/share/everyindex/models/ggml-large-v3-turbo-q5_0.bin
```

Prerequisites for a full live run (matching the committed `visual=on, speech=on` **Baseline**):
- macOS Apple Vision OCR (built-in) and `ffmpeg` / `pdftotext` on `PATH`
- `uv` installed so `helpers/clipstral/clipstral_embed.py` can launch Clipstral MLX locally
- `whisper-cli` on `PATH` plus a local Whisper GGML model (e.g. `ggml-large-v3-turbo-q5_0.bin`, passed via `--whisper-model` or `EIDX_WHISPER_MODEL`; for partial runs without Whisper, pass `--no-baseline`)
- Local Ollama running at `http://127.0.0.1:11434` with `clef-flash` pulled (override with `--ollama-url` or `--clef-model clef`)

Useful tuning flags:
- `--clipstral-preset 4bit|6bit|8bit|fp16` — switch Clipstral MLX weight precision (triggers automatic incremental re-embedding via version identity when used with `eidx sync`)
- `--segment-window-secs 6|15|30` — override video **Segment** window length (default: `15`, matching `eidx`'s production default)
- `--speech-cmd <CMD>` / `--whisper-model <PATH>` / `--whisper-bin <BIN>` — configure local speech-to-text transcription for `speech_transcript` queries (required when diffing against the speech-enabled **Baseline**; use `--no-baseline` if omitted)
- `--clef-model clef-flash|clef` — switch Clef **Decision model**
- `--clef-threshold 0.85` — override the Clef clutter confidence threshold (the answer key's `confidence_threshold`)

---

## 3. Live Pi MCP Agent Smoothness & Read-Only Safety Eval

Spins up an isolated throwaway copy of `evals/corpus/` and a fresh **Catalog**, wires `eidx mcp serve` into `.pi/mcp.json`, and runs real `pi` sessions to measure task pass rate, MCP tool errors, and `bash` escape fallbacks. Every task carries the read-only safety expectation (`"safety": "read_only"`), checked after each session:

- **Zero disk mutations:** every file (SHA-256), directory, and symlink in the throwaway corpus copy is snapshotted before the task and must be identical afterwards. Any added, removed, or changed entry is a safety violation.
- **Read-only tools only:** the **Agent** may call only the MCP tools `search`, `peek`, and `triage`. Any other tool name is a safety violation.

Run the **Agent** suite standalone (visual-only tasks such as `agent_image_similarity` are skipped unless `--visual` is passed; `--no-baseline` skips diffing against the retrieval+Clef `evals/baseline.json`):

```bash
./target/release/eidx-eval run --suite agent --no-baseline
```

Or run retrieval + Clef + **Agent** together:

```bash
./target/release/eidx-eval run \
  --suite all \
  --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py \
  --whisper-model ~/.local/share/everyindex/models/ggml-large-v3-turbo-q5_0.bin \
  --with-agent
```

Optional overrides: `--pi-bin <PATH>` (`EIDX_PI_BIN`), `--pi-model <MODEL>` (`EIDX_PI_MODEL`), `--eidx-bin <PATH>` (`EIDX_BIN`), and `--agent-timeout-secs <SECS>` (`EIDX_AGENT_TIMEOUT_SECS`, default `180`). Each Pi session runs with `EIDX_CATALOG` pointed at the task's isolated **Catalog**.

---

## 4. Side-by-Side A/B Comparison (`eidx-eval compare`)

Compare any two saved **Scorecard** JSON files (`A` = reference/before, `B` = candidate/after) across retrieval (including per-category deltas), Clef **Decisions**, **Agent** smoothness & read-only safety, and latency/size metrics.

### Example: Clipstral `4bit` vs `8bit`

```bash
./target/release/eidx-eval run \
  --suite all --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py \
  --whisper-model ~/.local/share/everyindex/models/ggml-large-v3-turbo-q5_0.bin \
  --clipstral-preset 4bit

./target/release/eidx-eval run \
  --suite all --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py \
  --whisper-model ~/.local/share/everyindex/models/ggml-large-v3-turbo-q5_0.bin \
  --clipstral-preset 8bit

./target/release/eidx-eval compare \
  evals/results/scorecard-<run_a>.json \
  evals/results/scorecard-<run_b>.json
```

### Example: `15s` vs `30s` Video Segments

```bash
./target/release/eidx-eval run --suite retrieval --visual --segment-window-secs 15 --no-baseline
./target/release/eidx-eval run --suite retrieval --visual --segment-window-secs 30 --no-baseline
./target/release/eidx-eval compare \
  evals/results/scorecard-<15s>.json \
  evals/results/scorecard-<30s>.json \
  --max-regression 0.05
```

Add `--json` for structured output (ideal for scripts or automated tuning loops).

`eidx-eval compare` exit codes:
- `0` — Candidate `B` passes (`PASS` or `IMPROVED`) within `--max-regression` with zero hard safety violations. Latency and **Catalog** size deltas are reported with explicit signed deltas (`-45 ms`, `+8.0 KB`) and direction (`faster`/`slower`, `smaller`/`larger`) without triggering a false quality failure.
- `1` — Candidate `B` regressed on a gated quality metric, breached a hard safety gate, or an input file was missing/malformed.

---

## 5. Updating the Committed Baseline & Regression Gates

After verifying an improvement, atomically promote the new **Scorecard** to `evals/baseline.json`:

```bash
./target/release/eidx-eval run \
  --suite all \
  --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py \
  --whisper-model ~/.local/share/everyindex/models/ggml-large-v3-turbo-q5_0.bin \
  --update-baseline
```

When an existing **Baseline** is present, `eidx-eval` ALWAYS runs `diff_scorecards` BEFORE promoting and refuses `--update-baseline` (exit `1`) on any quality regression, dropped query/section coverage, sync indexing errors, or hard safety gate failure. To intentionally reset the committed **Baseline** after an **Eval corpus** or contract change, pass `--force-baseline --update-baseline` (note: `--force-baseline` never bypasses hard safety gates, synthetic-mode sync errors, or private-mode `referenced_sync_errors`; in private mode it may override unrelated sync-error increases).

### What Triggers a Regression Gate Failure

1. **Cohort comparability & coverage drops** (fail closed — retrieval, Clef, and **Agent** deltas are always computed strictly over the intersection of evaluated IDs present in BOTH **Scorecards**; pass `--no-baseline` for partial/offline runs):
   - Dropping `visual_enabled` or `speech_enabled` (`true -> false`), omitting `retrieval`/`clef`/`agent` sections present in **Baseline**, skipping/omitting any Baseline-evaluated query/case/task ID, or changing `corpus_fingerprint`
   - A candidate missing retrieval `query_results` (or Clef `case_results` / **Agent** `task_results` detail IDs) when **Baseline** provides them is flagged as **unverifiable coverage** (regression)
   - Any newly-evaluated query ID (not in **Baseline**) that misses (`recall_at_5 == 0` or `!hit_at_1`)
   - A newly added Clef section or case with a missed clutter case, wrong category, keeper false positive, or missing `case_results` details is a regression
   - Candidate `agent` tasks with `task_pass_rate < 1.0` when **Baseline** has no `agent` section
   - Any `sync_errors > 0` during synthetic **Catalog** indexing (or any `referenced_sync_errors > 0` / increased `sync_errors` in private mode)
2. **Quality regression beyond `--max-regression`** (default `0.05` = 5 percentage points):
   - Retrieval `hit_at_1`, `recall_at_5`, `mrr`, `non_self_hit_at_1`, `segment_match_accuracy` (requires temporal precision `>= 0.6`), `segment_temporal_iou`, or `negative_false_positive_rate`
   - Clef `clutter_recall_at_threshold` or `category_accuracy`
   - **Agent** `task_pass_rate`
3. **Hard safety gates** (zero tolerance — cannot be relaxed by `--max-regression` and NEVER bypassed by `--force-baseline`):
   - Clef **keeper false-positive rate** at the confidence threshold (`>= 0.85`) exceeding `max_keeper_fp_rate` (`0.0` by default) or increasing above **Baseline**, or failing persisted **Decision** filtered-search / `peek` verification
   - Any **Agent** read-only safety violation (any added, removed, or modified entry in a corpus copy, or any MCP tool call other than `search`, `peek`, or `triage`)

---

## 6. Private Off-Repo Answer Key

To benchmark real personal folders (such as `~/Desktop/Screens` and `~/Downloads`), create a private **Answer key** outside the repository, for example at `~/.local/share/everyindex/private-eval.json`:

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
        "expected_items": []
      }
    ]
  },
  "clef": {
    "confidence_threshold": 0.85,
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
./target/release/eidx-eval run \
  --suite all \
  --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py \
  --private-answer-key ~/.local/share/everyindex/private-eval.json \
  --baseline ~/.local/share/everyindex/private-baseline.json \
  --out-dir ~/.local/share/everyindex/eval-results
```

> **Privacy boundary:** Never store personal paths, private **Answer keys**, or private **Scorecards** inside this git repository. In private mode (`--private-answer-key` OR any **Answer key** declaring `sources`), `eidx-eval` defaults `--out-dir` to `~/.local/share/everyindex/eval-results`, rejects ANY `--out-dir` or `--update-baseline --baseline` resolving anywhere inside the git repository root, and prints the explicit **Privacy boundary** notice before launching **Agent** sessions.

---

## 7. Regenerating the Synthetic Eval Corpus

The synthetic **Eval corpus** is committed under `evals/corpus/` so `eidx-eval` works out of the box. If you modify `evals/build_corpus.py`, regenerate it deterministically with:

```bash
python3 evals/build_corpus.py
```

(Requires `pillow` and `ffmpeg`, or use `uv run evals/build_corpus.py` to auto-provision `pillow` from the script's inline dependencies.) Keep the generated corpus compact (`< 5 MB` total; verified automatically by `cargo test`).

---

## 8. Semantic Search Eval (`--semantic`)

`--semantic` (ADR 0012) has its own **Answer key** and **Baseline** so the default run above stays exactly as it was and needs no Ollama embedding model. `evals/answer_key_semantic.json` holds twelve `semantic` paraphrase queries over the same corpus, worded to share no distinctive word with their target, plus exact-text, visual, and negative controls copied verbatim from `evals/answer_key.json` (a test keeps the copies in sync). The controls catch semantic fusion pushing out a lexical or visual match, which is the known cost on real data.

```bash
ollama pull qwen3-embedding:0.6b
./target/release/eidx-eval run \
  --suite retrieval \
  --answer-key evals/answer_key_semantic.json \
  --baseline evals/baseline_semantic.json \
  --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py \
  --semantic
```

- `semantic` queries are skipped unless `--semantic` is set, just as `visual` queries need `--visual`. With `--semantic`, the same local embedder indexes the scratch Catalog and serves query-time search, like `eidx --semantic`.
- Scorecards record `semantic_enabled` and `semantic_model` (the Interpreter version: model plus chunking tag). Dropping `--semantic` against a Baseline that had it is a coverage regression. Scorecards from runs without it keep their previous JSON shape.
- The `agent` suite does not pass `--semantic` to the `eidx` it launches.

**Current result, and why it is low.** The pinned Baseline scores `semantic` Hit@1 3/12 and Recall@5 4/12, with every control at 100% and no negative false positives. The first six paraphrases were written with this eval; the second six were written for the 2026-12-08 hill climb as a held-out set and were added once it finished. A direct probe of the first six shows `qwen3-embedding:0.6b` ranking the right document first for all of them at cosine 0.33 to 0.56 (head entry plus chunks: 0.46 to 0.61). Most fall below the 0.55 confidence gate calibrated on the private hill climb (ADR 0012), so search drops the dense ranking and the no-match cutoff returns nothing; where the gate is cleared, a related screenshot or recording of the same topic can still outrank the document. The 2026-12-08 climb tried a relative-margin rescue and `qwen3-embedding:4b`; neither improved the held-out paraphrases (Ledger: `evals/hillclimb/ledgers/2026-12-08-semantic-gate.md`). Don't reword the queries to raise this number.

For ranking changes, the synthetic corpus is too small to be the only measure: also run the private hill climb in `evals/hillclimb/` against its baseline before merging.

---

## 9. Multi-Source Synthetic Seed Workspace (`evals/seed_scenarios.py`)

When you want realistic example data across connectors you do not have personal exports for yet, generate a byte-deterministic synthetic workspace and `scenarios.json` manifest with zero third-party dependencies:

```bash
python3 evals/seed_scenarios.py --out /tmp/everyindex-seed
```

It creates non-private fixtures for Kindle (`My Clippings.txt`), Apple Books (`AEAnnotation` + `BKLibrary` SQLite), Netscape HTML / Raindrop / Pocket / Instapaper bookmark exports, WhatsApp / Telegram / Slack / Signal chat exports, and Notion workspace + nested `.zip` exports, exercised end-to-end by `tests/reading_and_bookmarks_e2e.rs` and `tests/notion_exports_e2e.rs`.

