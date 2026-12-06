# Organize Everything (`oe`)

**Local, private, agent-first eyes and reversible hands across your Mac, iCloud, Apple Photos, and Google Drive.**

[![Walkthrough Video Poster](marketing/out/poster.png)](./guide/index.html)

> **Explore visually:** [Interactive Visual Guide (`guide/index.html`)](./guide/index.html) · [Widescreen PDF Guide (`guide/organize-everything-guide.pdf`)](./guide/organize-everything-guide.pdf) · [Markdown Guide (`guide/GUIDE.md`)](./guide/GUIDE.md) · [Video Contact Sheet](./marketing/out/video-contact-sheet.png) · [Chapters (`chapters.json`)](./marketing/out/chapters.json)

Instead of copying files into another vault, `organize-everything` keeps a lightweight single-file SQLite **Catalog** (`FTS5` + `sqlite-vec`) of *where* your **Items** live and *what's inside* them. **Agents** get two-stage **Search** & **Peek** eyes plus approval-gated, reversible **Action** hands (permanent deletion is forbidden).

---

## How It Works

| Layer | Responsibility | Shipped Implementations |
| --- | --- | --- |
| **Connectors** | Index **Items** in place across local and cloud **Sources** without hoarding copies | Local Mac folders, macOS iCloud Drive (`SF_DATALESS`-aware), Apple Photos (read-only `Photos.sqlite` + media-filtered derivatives, export-only), `rclone` remotes (Google Drive) |
| **Interpreters** | Extract searchable meaning locally on Apple Silicon; cached per stage in `interpreter_runs` | **Apple Vision OCR**, **`pdftotext`**, **Clipstral MLX** (`8bit` default, `15s` video **Segments**, macOS `sips`/`ffmpeg` fallback for `.HEIC` & oversized PNGs), **Whisper** (`whisper-cli -mc 0 -sns`), **Clef** (`clef-flash` 9B default; `clef` 27B via `--clef-model clef`, `<= 1024px` JPEG render) |
| **Search & Peek** | Two-stage bounded retrieval so **Agents** never flood context | Tiered hybrid RRF (**exact lexical > visual >= 0.18 > lexical OR fallback**), reference-image similarity (`exclude_self` by default), **Decision** filters, and bounded `peek` excerpts, keyframes, and transcripts |
| **Actions & Safety** | Stage, gate, journal, and reverse mutations | **Action plans** (`move`, `rename`, `archive`, `export`, `tag` — never delete), TOML **Approval policy** (`confirm-all` default + `--policy-only-execution`), append-only **Action journal**, one-command `oe undo` (refuses unsafe conflicts such as missing files, occupied targets, modified exports, or `cloud_only` Items) |

---

## Quick Start

### Prerequisites (macOS Apple Silicon)

- Rust toolchain (`cargo`), `ffmpeg` + `ffprobe`, `poppler` (`pdftotext`), and `uv` (for the Clipstral MLX helper)
- Optional local models: Whisper GGML model (`whisper-cli`, e.g. `ggml-large-v3-turbo-q5_0.bin`) and Ollama with `clef-flash` / `clef` for **Decision** triage

### Build & Install

```bash
cargo build --release --bin oe --bin oe-eval

# Optional: symlink onto PATH
ln -sf "$PWD/target/release/oe" ~/.local/bin/oe
ln -sf "$PWD/target/release/oe-eval" ~/.local/bin/oe-eval
```

### 1. Register Sources & Sync Incrementally

```bash
# Index local folders in place (never copied)
oe source add ~/Desktop/Screens --name screens
oe source add ~/Downloads --name downloads

# Optional macOS & cloud Sources (ADR 0009)
oe source add --kind icloud-drive --name icloud-docs
oe source add --kind apple-photos --name photos
# oe source add --kind rclone --name gdrive gdrive:

# Run OCR + PDF + Clipstral 8bit + Whisper across all Sources
oe --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py \
  --whisper-model ~/.local/share/organize-everything/models/ggml-large-v3-turbo-q5_0.bin \
  sync
```

Subsequent idle sync passes skip unchanged **Items** and already-probed empty stages via `interpreter_runs`, completing in milliseconds with `updated=0, errors=0`.

### 2. Two-Stage Search & Peek

```bash
# Compact Matches across text, OCR, visual embeddings, and transcripts
oe --visual search "quarterly invoice"
oe --visual search --image ~/Desktop/Screens/sample.png

# Inspect one Segment or Item without dumping the whole file
oe peek "/abs/path/to/recording.mov#15000-30000" --keyframe --transcript
```

### 3. Calibrated Clef Triage, Reversible Plans & Undo

```bash
# Score screenshots with a local Decision model (clef-flash default, or clef 27B)
oe --clef-model clef triage --source screens --all \
  --question is_throwaway_clutter --kind noul --expect yes --min-confidence 0.85 \
  --instructions "Is this temporary throwaway clutter safe to archive?"

# Stage a reversible archive plan, review it, execute, and undo if needed
oe plan propose --archive ~/Desktop/Screens/sample.png --dest ~/Desktop/Screens/_ClutterArchive
oe plan list
oe plan show <PLAN_ID>
oe plan execute <PLAN_ID> --yes
oe undo --plan <PLAN_ID>
```

---

## Always-On Background Sync (`watch` & macOS `launchd`)

Keep the local **Catalog** automatically fresh as new screenshots, PDFs, or recordings land:

```bash
# Foreground polling loop (keeps Clipstral warm across ticks)
oe --visual --clipstral-helper helpers/clipstral/clipstral_embed.py \
  watch --interval-secs 60

# Or install a macOS LaunchAgent (WatchPaths + StartInterval + Homebrew PATH)
oe --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py \
  --whisper-model ~/.local/share/organize-everything/models/ggml-large-v3-turbo-q5_0.bin \
  launchd install --interval-secs 300

oe launchd status
oe launchd uninstall
```

---

## MCP Server & Policy-Only Execution

Expose `search`, `peek`, `triage`, `propose_action_plan`, `execute_action_plan`, `action_status`, and `undo_action` over stdio MCP to any **Agent** (Pi, Claude, Codex, etc.):

```bash
# Print the Privacy boundary notice and copy-paste MCP client JSON
oe mcp setup --policy ~/.config/oe/policy.toml --policy-only-execution

# Start the stdio MCP server
oe --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py \
  --whisper-model ~/.local/share/organize-everything/models/ggml-large-v3-turbo-q5_0.bin \
  --clef-model clef \
  mcp serve --policy ~/.config/oe/policy.toml --policy-only-execution
```

With `--policy-only-execution` (or `OE_MCP_POLICY_ONLY_EXECUTION=true`), the server rejects MCP calls attempting to bypass the **Approval policy** with `approved_by_owner: true`. Only **Actions** matching the **Owner**'s server-side TOML rules can auto-execute over MCP; everything else remains staged for explicit `oe plan execute <PLAN_ID> --yes`.

<details>
<summary>Example <code>~/.config/oe/policy.toml</code></summary>

```toml
mode = "auto_rules"

[[auto_approve_rules]]
name = "auto-tag-any-source"
action_kind = "tag"

[[auto_approve_rules]]
name = "auto-archive-clef-27b-throwaway-screens"
action_kind = "archive"
source_name = "screens"
destination_prefix = "/Users/you/Desktop/Screens/_ClutterArchive"
[auto_approve_rules.decision]
question_key = "is_throwaway_clutter"
expected_outcome = "yes"
min_confidence = 0.90
model_id = "clef"
```

</details>

---

## Real-Model Eval Harness (`oe-eval`)

Grade real local retrieval, **Segment** localization, Clef clutter/keeper calibration, and live Pi MCP **Agent** task smoothness against the committed synthetic **Eval corpus** (`evals/corpus/`) or an off-repo private **Answer key**:

```bash
# Run retrieval + Clef against evals/baseline.json
oe-eval run --suite all --visual \
  --clipstral-helper helpers/clipstral/clipstral_embed.py \
  --whisper-model ~/.local/share/organize-everything/models/ggml-large-v3-turbo-q5_0.bin

# Compare two Scorecards A/B (e.g. Clipstral 4bit vs 8bit, clef-flash vs clef)
oe-eval compare scorecard_a.json scorecard_b.json
```

See [evals/README.md](./evals/README.md) for full options including `--private-answer-key` and `--with-agent`.

---

## Visual Walkthrough & Media

| Artifact | Path | Rebuild Command |
| --- | --- | --- |
| Interactive HTML Visual Guide | [guide/index.html](./guide/index.html) | `node guide/build.mjs` (`--capture` to re-run `oe`) |
| 16:9 Widescreen PDF Guide | [guide/organize-everything-guide.pdf](./guide/organize-everything-guide.pdf) | `node guide/build.mjs` |
| Markdown Guide Companion | [guide/GUIDE.md](./guide/GUIDE.md) | `node guide/build.mjs` |
| 60s 1080p Walkthrough Video (BT.709, `-16 LUFS`, 8 chapters; generated locally) | `marketing/out/organize-everything-explainer.mp4` | `bun marketing/render.ts` |
| Video Poster & Contact Sheet | [poster.png](./marketing/out/poster.png) · [video-contact-sheet.png](./marketing/out/video-contact-sheet.png) | `bun marketing/render.ts` |

---

## Repository Guide

- [`AGENTS.md`](./AGENTS.md) — Agent entry point, context pointers, invariants, and workflow
- [`GLOSSARY.md`](./GLOSSARY.md) — Canonical domain vocabulary (single context)
- [`docs/architecture.md`](./docs/architecture.md) — Deep-module map (Modules, Interfaces, Seams, Adapters, and test surfaces)
- [`docs/adr/README.md`](./docs/adr/README.md) — Index of Architectural Decision Records (ADRs 0001–0010)
- [`docs/agents/`](./docs/agents/) — Local markdown issue tracker, triage labels, and domain doc conventions
- [`docs/cloud-smoke-checks.md`](./docs/cloud-smoke-checks.md) — Manual smoke-check checklist for live cloud **Connectors**
- [`evals/README.md`](./evals/README.md) — Synthetic and private **Eval corpus** workflow
- [`.scratch/`](./.scratch/) — Feature specs, wayfinder maps, and vertical-slice tickets

## Privacy Boundary

The **Catalog** and all local **Interpreters** run strictly on your Mac. Source **Items** are indexed in place and never uploaded during indexing. Connecting a non-private cloud LLM as an **Agent** sends the data returned by MCP tools (`search`, `peek`, `triage`, and **Action plans**) off-host to that provider, so prefer local models or a privacy-preserving provider.
