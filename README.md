# Organize Everything (`oe`)

A local, private, agent-first **Catalog** and **Action** layer for everything outside coding sessions: documents, PDFs, photos, screenshots, audio clips, and screen recordings spread across your Mac, iCloud, and Google.

Instead of copying your files into another app, `organize-everything` keeps a lightweight single-file SQLite **Catalog** (`FTS5` + `sqlite-vec`) of *where* your **Items** live and *what's inside* them—giving **Agents** two-stage **Search** & **Peek** eyes and approval-gated, reversible **Action** hands.

## High-Level Model

- **Connectors** — Unified read/write boundary over **Sources**: local Mac folders, macOS iCloud Drive, Apple Photos libraries, and `rclone` remotes (Google Drive / Google Photos) indexed in place.
- **Interpreters** — Specialized local models running on-host:
  - **Apple Vision OCR** & **`pdftotext`** for exact words on screenshots, `.HEIC` photos, and PDFs
  - **Clipstral MLX** (`notnotsamuel/mistral-multimodal-embed-1B-MLX`, default **`8bit`**) for semantic visual search, reference-image similarity (`exclude_self` by default), and bounded **`15s` video Segments** (with macOS `sips`/`ffmpeg` fallback for `.HEIC`/`.HEIF` and oversized PNGs)
  - **Whisper (`whisper-cli`)** for timestamped local speech-to-text aligned to **Segments**, invoked with `-mc 0 -sns` to suppress silence hallucination loops
  - **Decision models (Clef via Ollama `/v1/systemone`)** for calibrated `yes/no` (`noul`), `choice`, and `score` triage (`clef-flash` 9B default; `clef` 27B supported via `--clef-model clef`) with bounded `<= 1024px` JPEG rendering (including macOS `sips` transcoding for `.HEIC`)
- **Search & Peek** — Tiered hybrid RRF (**exact lexical > visual >= 0.18 > lexical OR fallback**) returns compact **Matches** first, then targeted **Peek** inspection (bounded excerpts, JPEG keyframes delivered as native MCP image blocks, paginated transcripts, stored **Decisions**).
- **Actions & Safety** — Every change goes through a staged **Action plan**, evaluated against the **Owner**'s **Approval policy** (confirm-all by default; permanent deletion forbidden), with every execution recorded in an append-only **Action journal** for one-command `oe undo`.

## Quick Start

```bash
# Build release binaries (`oe` and `oe-eval`)
cargo build --release --bin oe --bin oe-eval

# 1. Register Sources (indexed in place, never copied)
./target/release/oe source add ~/Desktop/Screens --name screens
./target/release/oe source add ~/Downloads --name downloads
# Optional external Sources (ADR 0009):
# ./target/release/oe source add --kind icloud-drive --name icloud
# ./target/release/oe source add --kind apple-photos --name photos

# 2. Incremental sync (OCR + PDF + Clipstral 8bit + optional Whisper)
./target/release/oe --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py \
  --whisper-model ~/.local/share/organize-everything/models/ggml-large-v3-turbo-q5_0.bin \
  sync

# 3. Search & Peek
./target/release/oe --visual search "quarterly invoice"
./target/release/oe --visual search --image ~/Desktop/Screens/sample.png
./target/release/oe peek "/abs/path/to/recording.mov#0-15000" --keyframe --transcript

# 4. Calibrated Clef triage & reversible Action plans
./target/release/oe --clef-model clef triage --source screens --all \
  --question is_clutter --kind noul --expect yes --min-confidence 0.85 \
  --instructions "Is this temporary throwaway clutter safe to archive?"
./target/release/oe plan propose --archive ~/Desktop/Screens/sample.png --dest ~/Desktop/Screens/_ClutterArchive
./target/release/oe plan list
./target/release/oe plan execute <PLAN_ID> --yes
./target/release/oe undo --plan <PLAN_ID>
```

## Background Sync (`watch` & macOS `launchd`)

Keep your local **Catalog** automatically fresh as new screenshots, PDFs, or recordings arrive:

```bash
# Run an interactive background polling loop (works across all Sources, keeping Clipstral warm)
./target/release/oe --visual --clipstral-helper helpers/clipstral/clipstral_embed.py \
  watch --interval-secs 60

# Or install a macOS LaunchAgent (WatchPaths + StartInterval fallback + Homebrew PATH)
./target/release/oe --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py \
  --whisper-model ~/.local/share/organize-everything/models/ggml-large-v3-turbo-q5_0.bin \
  launchd install --interval-secs 300

./target/release/oe launchd status
./target/release/oe launchd uninstall
```

## MCP Server & Policy-Only Execution

Expose the **Catalog** and **Action** layer to any MCP **Agent** (such as Pi or Claude):

```bash
# Print the Privacy boundary warning and copy-paste MCP Agent JSON
./target/release/oe mcp setup --policy ~/.config/oe/policy.toml --policy-only-execution

# Start the stdio MCP server
./target/release/oe --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py \
  mcp serve --policy ~/.config/oe/policy.toml --policy-only-execution
```

Pass `--policy-only-execution` (or `OE_MCP_POLICY_ONLY_EXECUTION=true`) for unattended **Agents**: the server rejects `execute_action_plan` calls with `approved_by_owner: true`, so only **Actions** satisfied by the **Owner**'s server-side **Approval policy** can execute over MCP.

## Real-Model Eval Harness (`oe-eval`)

Measure retrieval accuracy, **Segment** localization, Clef clutter/keeper calibration, and live Pi MCP **Agent** safety against the committed synthetic **Eval corpus** (`evals/corpus/`) or an off-repo private **Answer key**:

```bash
# Run retrieval + Clef against evals/baseline.json
./target/release/oe-eval run --suite all --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py \
  --whisper-model ~/.local/share/organize-everything/models/ggml-large-v3-turbo-q5_0.bin

# Compare two Scorecards A/B (e.g. Clipstral 4bit vs 8bit, clef-flash vs clef)
./target/release/oe-eval compare scorecard_a.json scorecard_b.json
```

See [evals/README.md](./evals/README.md) for full options including `--private-answer-key` and `--with-agent`.

## Repo Guide

- [`GLOSSARY.md`](./GLOSSARY.md) — Canonical domain vocabulary
- [`docs/adr/`](./docs/adr/) — Architectural Decision Records (ADRs 0001–0010)
- [`docs/agents/`](./docs/agents/) — Issue tracker, triage labels, and domain doc rules
- [`evals/README.md`](./evals/README.md) — Synthetic and private eval harness guide
- [`.scratch/`](./.scratch/) — Feature specs and vertical-slice implementation tickets

## Privacy Boundary

The **Catalog** and all local **Interpreters** run strictly on your Mac—source **Items** are indexed in place and never uploaded during indexing. Connecting a non-private cloud LLM as an **Agent** sends the data returned by MCP tools (`search`, `peek`, `triage`, and **Action plans**) off-host to that provider, so prefer local models or a privacy-preserving provider.
