# Everyindex (`eidx`)

**Local, private, read-only multimodal index across your Mac, iCloud, Apple Photos, and Google Drive—giving you and your AI agents two-stage Search, Peek, and Clef triage without copying or modifying a single file.**

[![Walkthrough Video Poster](marketing/out/poster.png)](./guide/GUIDE.md)

> **Explore visually:** [Interactive Visual Guide (`guide/index.html`)](./guide/index.html) · [Widescreen PDF Guide (release asset)](https://github.com/AustinKelsay/everyindex/releases/latest/download/everyindex-guide.pdf) · [Markdown Guide (`guide/GUIDE.md`)](./guide/GUIDE.md) · [Video Contact Sheet](./marketing/out/video-contact-sheet.png) · [Chapters (`chapters.json`)](./marketing/out/chapters.json)

Instead of copying files into another vault, Everyindex keeps a lightweight single-file SQLite **Catalog** (`FTS5` + `sqlite-vec`) of *where* your **Items** live and *what's inside* them. **Agents** get bounded, two-stage **Search** & **Peek** plus calibrated Clef **Decision** triage. Everyindex is strictly read-only: it never moves, renames, copies, tags, exports, or deletes a file. When an Agent needs to change a file, it uses its own shell or `rclone` tools.

---

## How It Works

| Layer | Responsibility | Shipped Implementations |
| --- | --- | --- |
| **Connectors** | Read **Items** in place across local and cloud **Sources**, never changing or hoarding them | Local Mac folders, macOS iCloud Drive (`SF_DATALESS`-aware; evicted placeholders are never downloaded), Apple Photos (read-only `Photos.sqlite` + media-filtered derivatives; iCloud-only videos are analysed from their local still), `rclone` remotes (Google Drive) |
| **Interpreters** | Extract searchable meaning locally on Apple Silicon; cached per stage in `interpreter_runs` | **Apple Vision OCR**, **`pdftotext`**, **Clipstral MLX** (`8bit` default, `15s` video **Segments**, macOS `sips`/`ffmpeg` fallback for `.HEIC` & oversized PNGs), **Whisper** (`whisper-cli -mc 0 -sns`), **Clef** (`clef-flash` 9B default; `clef` 27B via `--clef-model clef`, `<= 1024px` JPEG render) |
| **Search & Peek** | Two-stage bounded retrieval so **Agents** never flood context | Tiered hybrid RRF (**exact lexical > visual >= 0.18 > lexical OR fallback**), reference-image similarity (`exclude_self` by default), **Decision** filters, and bounded `peek` excerpts, keyframes, and transcripts |
| **Triage** | Typed, calibrated **Decisions** over **Matches** or message lists | Clef `noul` / `choice` / `score` questions with confidence and score thresholds; **Decisions** are stored in the **Catalog** only, never written to a **Source** |

---

## Quick Start

### Install (macOS Apple Silicon)

Pick one. Each installs `eidx`, the bundled Clipstral and optional reranking helpers, and shell completions.

```bash
# Homebrew (also installs ffmpeg, poppler, and uv)
brew tap AustinKelsay/everyindex https://github.com/AustinKelsay/everyindex
brew install eidx

# Or the prebuilt release tarball into ~/.local (checksum-verified, no GitHub login needed)
curl -fsSL https://raw.githubusercontent.com/AustinKelsay/everyindex/main/install.sh | bash
brew install ffmpeg poppler uv

eidx doctor
```

### Build from Source (macOS Apple Silicon)

```bash
# 1. Install local media, PDF, and Python helper tools
brew install ffmpeg poppler uv

# 2. Build release binaries (`eidx` leans fast without `eval`; add `--features eval` for `eidx-eval`)
cargo build --release --features eval --bin eidx --bin eidx-eval

# 3. Symlink onto PATH (optional — Clipstral helper resolves automatically through symlinks)
mkdir -p ~/.local/bin
ln -sf "$PWD/target/release/eidx" ~/.local/bin/eidx
ln -sf "$PWD/target/release/eidx-eval" ~/.local/bin/eidx-eval

# 4. Verify local tools, permissions, helper lockfile, and optional Ollama/Whisper models
eidx doctor
```

Optional local models:
- **Speech transcription:** `brew install whisper-cpp` + download a Whisper GGML model (e.g. `ggml-large-v3-turbo-q5_0.bin`) and pass `--whisper-model`.
- **Semantic search (on by default):** Ollama with `ollama pull qwen3-embedding:0.6b` (see below). Without it, search stays lexical + visual.
- **Decision triage:** Ollama with `ollama pull clef-flash` (9B default) or `ollama pull clef` (27B).

The default **Catalog** lives at `~/.local/share/everyindex/catalog.sqlite`. Override it with `--catalog <PATH>` or `EIDX_CATALOG`.

### 1. Register Sources & Sync Incrementally

```bash
# Index local folders in place (never copied, never modified)
eidx source add ~/Desktop/Screens --name screens
eidx source add ~/Downloads --name downloads

# Optional macOS & cloud Sources (ADR 0009)
eidx source add --kind icloud-drive --name icloud-docs
eidx source add --kind apple-photos --name photos
# eidx source add --kind rclone --name gdrive gdrive:
eidx source list
# Remove a Source from the Catalog later without touching files on disk:
# eidx source remove downloads

# Run OCR + PDF + Clipstral 8bit + Whisper across all Sources
eidx --visual \
  --whisper-model ~/.local/share/everyindex/models/ggml-large-v3-turbo-q5_0.bin \
  sync
```

Check what is indexed and keep the Catalog lean:

```bash
# Catalog totals plus a per-Source table (Items, Segments, Embeddings, Decisions, last Sync)
eidx status

# Reclaim space after `source remove` or months of Sync (FTS5 optimize + VACUUM + WAL truncate)
eidx compact

# Shell completions (bash, zsh, fish, elvish, powershell)
eidx completions zsh > ~/.zfunc/_eidx
```

`--visual` launches the bundled `helpers/clipstral/clipstral_embed.py` helper; point `--clipstral-helper` (or `EIDX_CLIPSTRAL_HELPER`) elsewhere if needed. Subsequent idle sync passes skip unchanged **Items** and already-probed empty stages via `interpreter_runs`, completing in milliseconds with `updated=0, errors=0`.

#### Semantic (dense text) search, on by default

Semantic search embeds the text already stored for each **Item** (PDF text, plain text, OCR, transcripts) with a local Ollama model and fuses dense matches into `search`. On the private eval it lifts document recall@10 from 0.40 to 0.95. When nothing clears a confidence floor, `search` still shows the closest **Matches** but marks them as not confident (a stderr note in the CLI, `"confident": false` over MCP), so a likely no-match is flagged while broad requests like "find all beach photos" still return results. On the private eval, confident answers to queries with no real match fall from 1.00 (lexical only) to 0.00. Request phrasing such as "find me all" is ignored, and screenshots and photos stay about even with lexical search. Nothing leaves your Mac (ADR 0012).

```bash
ollama pull qwen3-embedding:0.6b
# Sync embeds stored text for every Item; the first run backfills, later runs only embed new or changed Items
eidx sync
# Backfill from stored text only, without rescanning any Source
eidx sync --no-scan
eidx search "that letter about the overdue bill"
```

Without Ollama or the model, `sync` prints one note and skips the step, and `search` stays lexical + visual. `eidx doctor` shows whether it is ready. Turn it off with `--no-semantic` (or `EIDX_SEMANTIC=0`). Passing `--semantic` explicitly makes an unavailable model a reported Sync error instead of a note.

`--semantic-model` (or `EIDX_SEMANTIC_MODEL`) swaps the Ollama embedding model (1,024-dimensional output required) and `--ollama-url` points at a non-default Ollama host. Changing the model re-embeds once on the next Sync.

#### Video captions (opt-in)

Many videos have no speech and no on-screen text, so there is nothing to search by words. `--captions` has a local vision model describe each video in a sentence or two, and the words are matched by meaning (semantic search above a similarity floor) and read by the reranker. They are never ranked by keyword, because that pushed videos above the photo you were looking for. It is off by default: in the measurements, the gain on the tuning set did not hold on the held-out set and photo search got slightly worse (ADR 0016). It covers video **Items** only (the still of an Apple Photos video, or one keyframe per **Segment** of a folder video), and only stills and videos already on your Mac: nothing is downloaded from iCloud, and `rclone` Sources are skipped.

```bash
ollama pull qwen3-vl:2b-instruct       # or: eidx fetch-caption-model (one time, about 1.9 GB)
eidx --captions sync                   # captions new videos; later syncs only do new or changed ones
eidx --captions sync --no-scan         # caption videos already in the Catalog, without rescanning
eidx clear-captions                    # remove every caption (embeddings catch up on the next sync)
```

If the model is not in Ollama, `sync` prints one note and skips captions; a video that fails is skipped and retried next time. Search never calls the model and never downloads one. `--caption-model` (or `EIDX_CAPTION_MODEL`) swaps the Ollama vision model; `eidx doctor` shows whether captions are on and ready.

### 2. Two-Stage Search & Peek

```bash
# Compact Matches across text, OCR, visual embeddings, and transcripts
eidx --visual search "quarterly invoice"
eidx --visual search --image ~/Desktop/Screens/sample.png

# Inspect one Segment or Item without dumping the whole file
eidx peek "/abs/path/to/recording.mov#15000-30000" --keyframe --transcript
```

#### Local reranking, on by default

`search` runs a local Qwen3-Reranker-0.6B (MLX 4-bit) pass over the top five Matches, with up to three
transcript candidates added. Text, PDF, transcript and OCR-rich screenshot
slots can reorder (an image needs at least 100 characters of stored OCR text; photos keep their
position), and search confidence is unchanged. On the private eval it lifts held-out hit@1 from 0.691 to 0.729 (documents 0.662 to 0.738). It adds about
50 ms to a search. Any helper failure silently returns the original Matches.

It needs Apple Silicon and `uv`. The model is a one-time **335 MB** download of Apache-2.0
weights into the Hugging Face cache, and **search never downloads it**: `eidx sync`
(so the LaunchAgent) fetches it in the background after indexing when it is missing, and until it
is cached, search simply skips reranking. To fetch it yourself, run `eidx fetch-rerank-model`;
`eidx doctor` shows whether it is cached. Turn reranking off with `--no-rerank` (or
`EIDX_RERANK=0`), which also stops Sync from downloading it. `EIDX_RERANK_MODEL_PATH`
reuses an existing local model directory, and `--rerank-helper <PATH>` / `EIDX_RERANK_HELPER`
overrides the helper. See [helper setup and caching](helpers/rerank/README.md).
MCP search accepts `"rerank": true` or `false` per request, overriding the server's setting;
`eidx mcp setup` carries `--no-rerank` only when you turned it off. If the helper fails before
its first successful model request, reranking stays off for the rest of that process, so restart
the MCP server to retry. This includes a slow cold first load that hits the 120-second startup
deadline. The first reranked search in a process also loads the model while holding the worker lock,
so it (and any concurrent search) can take a few seconds.
The Sync download has a 10-minute deadline, and a failure shows up as one `note:` line with the
helper's last stderr lines in the LaunchAgent log. The LaunchAgent copies `HF_HOME`,
`HF_HUB_CACHE` and `EIDX_RERANK_MODEL_PATH` from the shell that ran `eidx launchd install`, so it
downloads into the cache your searches check; reinstall it after changing them. A partial download
counts as missing until `eidx fetch-rerank-model` (or the next Sync) completes it.

#### Opt-in query log

Off by default. To build future evals from your real searches, turn on a local log:

```bash
export EIDX_QUERY_LOG=1          # or pass --query-log; `eidx mcp setup --query-log` forwards it to the MCP server
eidx doctor                      # shows whether it is on and its size
eidx query-log clear             # deletes it
```

Each `search` and `peek` (CLI and MCP), and each `mark`, appends one JSON line to `query_log.jsonl` beside the Catalog (mode 0600): your query text, filters, flags, and result **ids**. It never holds snippets, OCR, transcripts, file contents, or paths, and nothing leaves your Mac (ADR 0015). `evals/hillclimb/from_query_log.py` turns it into real known-item queries, preferring your marks over peeks; see `evals/hillclimb/README.md`.

With the log on, `eidx search` numbers its results and hints at `eidx mark`: run `eidx mark 3` if the third Match was the right one, or `eidx mark none` if nothing was. The mark records the number and the Match's ids, never your query text or paths. An MCP server started with the log on also lists a `mark` tool, so an Agent can record the same thing when you tell it a result was right or wrong; without the log the tool is not listed.

### 3. Calibrated Clef Triage

```bash
# Score screenshots with a local Decision model (clef-flash default, or clef 27B)
eidx --clef-model clef triage --source screens --all \
  --question is_throwaway_clutter --kind noul --expect yes --min-confidence 0.85 \
  --instructions "Is this temporary throwaway clutter?"

# Later, filter search by the stored Decision
eidx search --decision is_throwaway_clutter=yes --min-confidence 0.85 --source screens
```

### 4. Filter by Media Facts

Every Sync records each Item's width, height, duration, whether it has sound, and its format. Filter any search by them, or list Items by them alone (newest first):

```bash
eidx search --kind video --has-audio=false              # videos without sound
eidx search "conference talk" --kind video --has-audio  # narrow a query
eidx search --kind image --min-width 400 --min-height 400 --format jpeg,png,gif
```

A fact Everyindex could not check is unknown and matches no filter. For example, the sound of an Apple Photos video whose original is only in iCloud is unknown, because Everyindex never downloads it. MCP `search` takes the same filters (`kinds`, `has_audio`, `formats`, `min_width`, `min_height`), and `peek` shows the stored facts under `media`.

`eidx triage` stores its **Decisions** in the **Catalog** (pass `--no-persist` to skip). It reports what to look at; it never touches the files themselves.

---

## Always-On Background Sync (`watch` & macOS `launchd`)

Keep the local **Catalog** automatically fresh as new screenshots, PDFs, or recordings land:

```bash
# Foreground, event-driven: FSEvents syncs only the changed Source ~2 s after a change,
# with a full fallback pass every 5 min (covers Apple Photos and rclone). Clipstral stays warm.
eidx --visual watch

# Or the old fixed-interval loop
eidx --visual watch --poll --interval-secs 60

# Or install a macOS LaunchAgent (WatchPaths + StartInterval + Homebrew PATH)
eidx --visual \
  --whisper-model ~/.local/share/everyindex/models/ggml-large-v3-turbo-q5_0.bin \
  launchd install --interval-secs 300

eidx launchd status
eidx launchd uninstall
```

The LaunchAgent label is `com.everyindex.sync` (plist at `~/Library/LaunchAgents/com.everyindex.sync.plist`); use `eidx launchd print` to preview it without installing.

---

## Read-Only MCP Server

Expose exactly three tools over stdio MCP to any **Agent** (Pi, Claude, Codex, etc.), plus a fourth, `mark`, only when the opt-in query log is on:

| Tool | Purpose | Bounds (hard-clamped at the server) |
| --- | --- | --- |
| `search` | Compact **Matches** by text, reference image, or **Decision** filter | `limit` 1–50 (default 10); `max_snippet_chars` 1–400 (default 180) |
| `peek` | Bounded detail for one **Match**: excerpts, OCR, keyframe, transcript, **Decisions** | `max_chars` 1–4000 per **Interpretation** (default 1000); `keyframe_max_dim` 64–1024 px (default 512) |
| `triage` | Clef **Decision** over **Matches** or a list of messages | `limit` 1–100 (default 50); persists **Decisions** only with `persist: true` |
| `mark` | Only with the query log on (`eidx --query-log mcp serve`): record which result of the latest `search` was right | `{"rank": n}` (1-based) or `{"none": true}`; appends ids to the log, never touches the **Catalog** |

```bash
# Print the Privacy boundary notice and copy-paste MCP client JSON
eidx mcp setup

# Start the stdio MCP server
eidx --visual --clef-model clef mcp serve
```

No MCP tool can move, rename, copy, or delete a file. `search` and `peek` are annotated `readOnlyHint: true`; `triage` can only write **Decisions** into the **Catalog**, and `mark` only appends ids to the query log.

---

## Real-Model Eval Harness (`eidx-eval`)

Grade real local retrieval, **Segment** localization, Clef clutter/keeper calibration, and live Pi MCP **Agent** task smoothness against the committed synthetic **Eval corpus** (`evals/corpus/`, **Answer key** `everyindex-synthetic-v1`) or an off-repo private **Answer key**. **Agent** tasks must leave every corpus file byte-identical and call only `search`, `peek`, and `triage`.

```bash
# Run retrieval + Clef against evals/baseline.json
eidx-eval run --suite all --visual \
  --whisper-model ~/.local/share/everyindex/models/ggml-large-v3-turbo-q5_0.bin

# Compare two Scorecards A/B (e.g. Clipstral 4bit vs 8bit, clef-flash vs clef)
eidx-eval compare scorecard_a.json scorecard_b.json
```

See [evals/README.md](./evals/README.md) for full options including `--private-answer-key` and `--with-agent`.

---

## Visual Walkthrough & Media

| Artifact | Path | Rebuild Command |
| --- | --- | --- |
| Interactive HTML Visual Guide | [guide/index.html](./guide/index.html) | `node guide/build.mjs` (`--capture` to re-run `eidx`) |
| 16:9 Widescreen PDF Guide (GitHub release asset, not committed) | [everyindex-guide.pdf](https://github.com/AustinKelsay/everyindex/releases/latest/download/everyindex-guide.pdf) | `node guide/build.mjs` |
| Markdown Guide Companion | [guide/GUIDE.md](./guide/GUIDE.md) | `node guide/build.mjs` |
| 1080p Walkthrough Video (generated locally, not committed) | `marketing/out/everyindex-explainer.mp4` | `bun marketing/render.ts` |
| Video Poster, Contact Sheet & Chapters | [poster.png](./marketing/out/poster.png) · [video-contact-sheet.png](./marketing/out/video-contact-sheet.png) · [chapters.json](./marketing/out/chapters.json) | `bun marketing/render.ts` |

---

## Repository Guide

- [`AGENTS.md`](./AGENTS.md) — Agent entry point, context pointers, invariants, and workflow
- [`GLOSSARY.md`](./GLOSSARY.md) — Canonical domain vocabulary (single context)
- [`docs/architecture.md`](./docs/architecture.md) — Deep-module map (Modules, Interfaces, Seams, Adapters, and test surfaces)
- [`docs/adr/README.md`](./docs/adr/README.md) — Index of Architectural Decision Records (ADRs 0001–0011)
- [`docs/agents/`](./docs/agents/) — Local markdown issue tracker, triage labels, and domain doc conventions
- [`docs/cloud-smoke-checks.md`](./docs/cloud-smoke-checks.md) — Manual smoke-check checklist for live cloud **Connectors**
- [`evals/README.md`](./evals/README.md) — Synthetic and private **Eval corpus** workflow
- [`evals/hillclimb/README.md`](./evals/hillclimb/README.md) — Search-quality **Hill climb** on your own Catalog: query generation, **Ledgers**, and the aggregate-only baseline gate
- [`.scratch/`](./.scratch/) — Feature specs, wayfinder maps, and vertical-slice tickets

## Privacy Boundary

The **Catalog** and all local **Interpreters** run strictly on your Mac. Source **Items** are indexed in place, never modified, and never uploaded during indexing. Connecting a non-private cloud LLM as an **Agent** sends the data returned by MCP tools (`search` **Matches**, `peek` excerpts, keyframes, transcripts, and **Decisions**, and `triage` **Matches** and **Decisions**) off-host to that provider, so prefer local models or a privacy-preserving provider.

The opt-in **Query log** (`--query-log` or `EIDX_QUERY_LOG=1`, ADR 0015) is the one other file Everyindex writes. It is off by default, local-only, created with mode 0600 beside the Catalog, and holds only your query text, filters, and result ids (no snippets, contents, or paths). It never leaves your Mac and no MCP tool can read it back (`mark` only appends ids). `eidx doctor` shows whether it is on and its size, and `eidx query-log clear` deletes it.
