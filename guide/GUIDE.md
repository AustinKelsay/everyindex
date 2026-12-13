# Everyindex, Visually

**Find a slide in a recording, a photo by its scene, or a phrase in a voice note. Everyindex searches in place and leaves your files untouched.**

Open the interactive version at [`index.html`](index.html) or the widescreen PDF, which ships as a [GitHub release asset](https://github.com/AustinKelsay/everyindex/releases/latest/download/everyindex-guide.pdf).

> For Mac users and the AI Agents they trust to read their files. The plates show real `eidx` output from throwaway Catalogs built on 2026-12-10 and 2026-12-11 with the synthetic `evals/corpus/`.

## Walkthrough video

[![Walkthrough video poster](../marketing/out/poster.png)](../marketing/out/poster.png)

The walkthrough MP4 (`marketing/out/everyindex-explainer.mp4`, about 22 MB) is kept out of git and generated locally: run `bun marketing/render.ts` from the repo root, then open [`index.html`](index.html) to play it with chapter buttons. Without rendering, browse the tracked [video contact sheet](../marketing/out/video-contact-sheet.png) or the [poster](../marketing/out/poster.png).

| Time | Chapter |
| --- | --- |
| 0:00 | Everyindex |
| 0:05 | How Everyindex works |
| 0:13 | Index without copying |
| 0:21 | Search, then Peek |
| 0:24 | Three frames per Segment |
| 0:33 | Offline dates, places and speed |
| 0:39 | Fast, deep and visual reranking |
| 0:49 | Calibrated Clef triage |
| 0:55 | Always on, strictly read-only |
| 1:04 | Three read-only MCP tools |
| 1:11 | Index in place. Find anything. |

---

## Part 1: Connect & Index in Place

Point `eidx` at folders you already use. It reads them in place and keeps a small local **Catalog** of what is inside. Your files are never copied, moved, or modified.

### 1. Register Sources, then sync

![eidx source add registers 4 Sources in place, a first sync indexes 25 Items, and an idle sync skips all 25 in 25 ms with 0 files copied and 0 files modified.](annotated/01-sources-and-sync.png)

`eidx source add` registers a folder as a **Source**. Your files stay exactly where they are. The Catalog records where each **Item** lives and what it contains.

`eidx sync` runs local **Interpreters** on new or changed Items. After upgrading, sync again to refresh video OCR. Once up to date, unchanged Items are skipped.

- **First pass:** 25 Items across 4 Sources in 7.4 s
- **Idle pass:** 25 skipped, updated=0, in 25 ms
- **Your files:** 0 copied, 0 modified. One Catalog file of 8.6 MB.

> **More Sources:** Use `--kind icloud-drive`, `--kind apple-photos` or `--kind rclone`. `eidx mcp setup` preserves an absolute `--rclone-bin` path even when it points to a symlink.

```bash
eidx source add ~/Desktop/Screens --name screens
eidx --visual \
  --whisper-model ~/.local/share/everyindex/models/ggml-large-v3-turbo-q5_0.bin \
  sync
```

### 2. Check which rerankers are ready

![eidx doctor shows rerank_model and visual_rerank_model with download hints. In the full demo, eidx status shows 4 Sources with per-Source Items, Segments, Interpretations, Embeddings, Decisions, and last sync, all read-only.](annotated/07-doctor-and-status.png)

On Apple Silicon, `eidx doctor` reports three local model caches. Search never downloads weights.

Sync normally fetches the 335 MB text model. Run `eidx fetch-rerank-model --deep --visual` to add the optional 2.2 GB 4B deep text escalator and 1.8 GB visual photo reranker.

- **Fast text:** Look for `rerank_model` followed by `cached`.
- **Optional:** `deep_rerank_model` (4B) and `visual_rerank_model` (2B-VL) can say `not cached` and still be OK.
- **Status:** The full demo Catalog has 4 Sources, 25 active Items and 0 stale Items.

> **Two uses of --visual:** On sync and search, `--visual` enables Clipstral retrieval. On `fetch-rerank-model`, `--deep` adds 4B text tie-breaking and `--visual` adds 2B photo reranking. Use `--no-rerank` to skip all reranking stages.

```bash
eidx doctor
eidx fetch-rerank-model --deep --visual
eidx doctor | grep rerank
eidx status
```

### Interpreters and rerankers at a glance

| Local tool | Reads | Gives your Agent |
| --- | --- | --- |
| **Apple Vision OCR** | Images and up to 3 frames per video Segment | Searchable text with repeated lines removed across frames |
| **pdftotext** | PDFs | Page text |
| **Semantic text** (`qwen3-embedding:0.6b`) | Stored text, OCR, PDFs, transcripts | Meaning-based text search, on by default via Ollama |
| **Clipstral MLX** | Images and 15 s video Segments | Visual meaning, so a scene query finds a picture with no words |
| **Whisper** (`whisper-cli`) | Speech in audio and video | Timestamped transcripts |
| **Media facts** (`ffprobe` / EXIF / Photos) | Images, video, audio | Size, duration, sound, dates (`--after`/`--before`), and offline places (`--place`) |
| **Text reranker** (`Qwen3-0.6B` / `4B`) | Top 10 distinct Items (`--deep` 4B on ties) | 80% text relevance and 20% prior rank |
| **Visual reranker** (`arthurcollet/Qwen3-VL-Reranker-2B-mlx-4bit`) | Local images and video thumbnails in the first 5 results | 70% of the stronger text or visual score and 30% prior rank |
| **Clef** via Ollama | Items you choose to triage | Calibrated Decisions (Part 2) |

All three rerankers run locally on Apple Silicon (Apache-2.0). The optional visual model skips rclone Items to avoid downloads.

---

## Part 2: Hybrid Search, Bounded Peek & Clef Triage

Your Agent looks in two steps. **Search** returns small **Matches**. **Peek** opens one Match with a bounded view. **Triage** adds calibrated Decisions you can filter by.

### 3. How local reranking works

![eidx search fuses OCR, PDF text, Clipstral visual similarity, video Segments, and a Whisper transcript into compact Matches, and --image finds look-alike pictures.](annotated/02-hybrid-search.png)

`eidx search` combines words, meaning and optional Clipstral Matches.

**Stage 1** checks text in the top 10 distinct Items (`0.6B`). The two canary Segments count once, leaving room for the PDF. Optional `--deep` `4B` steps in on vague or tied queries.

**Stage 2** scores local images and videos in the top five when cached. Documents and audio stay put. Post-rerank calibration filters weak false positives.

- **Visual:** Clipstral finds the lighthouse by scene
- **Speech:** Whisper locates the spoken phrase
- **Look-alike:** `--image` ranks ocean_lighthouse_art.png closest at 0.7210

> **Sub-300 ms search:** Stage 2 skips slam-dunk winners. Apple Photos JPEG previews load in place, keeping full reranked search near 235 ms median.

```bash
eidx --visual search "canary 503" --limit 4
eidx --visual search --image ~/Pictures/Art/sunset_mountain_landscape.png --limit 2
```

### 4. Find a slide that appears after the midpoint

![The first Segment contains Ledger 7742 in its multi-frame OCR even though the midpoint keyframe shows the dashboard.](annotated/03-bounded-peek.png)

Search for `ledger 7742`. The first Match starts at zero, but its 7.5 s keyframe shows a dashboard. The ledger appears at 12 s.

With `video-ocr-v3`, Apple Vision reads early, middle and late frames in each default 15 s **Segment**. It keeps each distinct line once. Text between samples can still be missed.

`eidx peek` returns the stored OCR excerpt and, with `--keyframe`, a single JPEG. The excerpt can include words absent from that frame.

- **This Segment:** 213 OCR characters and one 11 KB frame
- **Limits:** Excerpts default to 1000 characters. Page with `--offset`. Keyframes default to 512 px.
- **Speech:** Use `--transcript` for a timestamped window of speech.

```bash
eidx --no-semantic --no-rerank search "ledger 7742" --kind video --limit 2
eidx peek ~/Movies/Recordings/product_demo_clip.mp4#0-15000 --keyframe
```

### 5. Triage with calibrated Clef Decisions

![Clef triage scores every screenshot with a calibrated yes or no Decision, 1 of 12 clear the synthetic 0.80 demo bar, and eidx search --decision filters Matches by that stored Decision.](annotated/04-clef-triage.png)

`eidx triage` asks Clef a typed question: `noul` for yes or no, `choice` for one of your options, `score` for a number.

Each **Decision** stores its outcome, probabilities, and confidence in the Catalog. `eidx search --decision` filters Matches by it. Decisions never change Items.

The 0.80 bar is a synthetic demo threshold. The Clef eval suite grades at 0.85.

- **Clutter:** 1 of 12 screenshots cleared the 0.80 demo bar
- **Keepers:** The tax summary came back no at 0.99 confidence
- **Choice:** The hotel receipt landed in receipt at 0.96 probability

> **Model:** Shown with the 27B `clef` model. The default is `clef-flash` 9B.

```bash
eidx --clef-model clef triage --source screens --all \
  --question is_throwaway_clutter --kind noul \
  --expect yes --min-confidence 0.80 \
  --instructions "Is this temporary throwaway clutter safe to ignore?"
eidx search --decision is_throwaway_clutter=yes --min-confidence 0.80
```

### Search, Peek, and Triage at a glance

| Command | Returns |
| --- | --- |
| `eidx search "words"` | Compact Matches fusing lexical + semantic text (exact duplicate copies pushed to the end) |
| `eidx --visual search "a scene"` | Fuses visual Matches above the 0.18 similarity floor |
| `eidx --visual search --image <file>` | Look-alike Images and video Segments |
| `eidx search --kind image --after 2025-03-01 --place "Oregon Coast"` | Items filtered by kind, sound, format, size, offline dates (`--after`/`--before`), or local places (`--place`) |
| `eidx search --decision key=outcome` | Matches filtered by a stored Decision |
| `eidx peek <locator> --keyframe` | One bounded JPEG frame |
| `eidx peek <locator> --transcript` | One bounded transcript window |
| `eidx triage --source screens --all --question is_clutter --kind noul --instructions "Is this throwaway clutter?" --expect yes --min-confidence 0.85` | Calibrated yes or no Decisions at the 0.85 eval bar (also `choice` and `score`) |

The text model batches passages by length. The visual model computes logits only for the last token (`logits_to_keep=1`). In a synthetic test, parallel LANCZOS decoding of five 12 MP JPEGs took 76.9 ms instead of 566.4 ms (7.37x faster for decoding alone).

---

## Part 3: Always-On Sync, Upkeep & Read-Only MCP

Keep the Catalog fresh without thinking about it, then hand it to your Agent through MCP. Every tool reads. None can change a file.

### 6. Keep the Catalog fresh on its own

![eidx watch listens for filesystem events, a new screenshot lands, one events tick indexes it, and eidx launchd install --no-load writes a real com.everyindex.sync LaunchAgent with WatchPaths and a 300 s fallback.](annotated/05-watch-and-launchd.png)

`eidx watch` listens for filesystem events (FSEvents) and syncs only the changed Source about 2 s later. A 300 s full pass covers Apple Photos and rclone.

Here it runs in the background while a screenshot is copied in. `--max-runs` bounds the loop, `--debounce-ms` tunes the quiet period, and `--poll --interval-secs N` keeps the old timed loop.

`eidx launchd install` writes a LaunchAgent that syncs on `WatchPaths` changes with a 300 s `StartInterval` fallback. `--no-load` only writes the plist. `launchd status` and `uninstall` manage it.

- **Listening:** 4 Source roots, an `initial` tick skips all 25 Items
- **New file:** The `events` tick synced only `screens`: indexed=1
- **LaunchAgent:** `com.everyindex.sync` watches all 4 Source folders

```bash
eidx --visual watch --max-runs 2 &
sleep 3
cp ~/Pictures/Art/qr_code_terminal_demo.png ~/"Desktop/Screens/Screenshot 2026-12-06 at 9.15.02 AM.png"
wait
eidx --visual launchd install --no-load
```

### 7. Remove a Source, compact the Catalog, add completions

![eidx source remove drops one Source from the Catalog and leaves its files on disk, eidx compact reclaims 24.0 KB of Catalog space, and eidx completions prints a zsh completion script.](annotated/08-maintenance.png)

`eidx source remove <NAME>` drops a Source and its Catalog entries. Your files are never touched. Here a throwaway `scratch` Source was added just for this step.

`eidx compact` runs an FTS5 optimize, a VACUUM, and a WAL truncate, then reports the bytes it reclaimed. `eidx completions <shell>` prints a completion script for bash, elvish, fish, powershell, or zsh.

- **Removed:** 14 Items cleared from the Catalog, and the scratch file was still on disk afterward
- **Reclaimed:** 24.0 KB (8.3 MB to 8.3 MB)
- **Version:** `eidx --version` prints `0.2.7`

> **Install completions:** Pipe the script to a file on your shell path, for example `eidx completions zsh > ~/.zfunc/_eidx`.

```bash
eidx source remove scratch
eidx compact
eidx completions zsh | head -n 6
```

### 8. Hand the Catalog to your Agent, read-only

![eidx mcp setup prints the Privacy boundary warning and a client config, and a real tools/list call over stdio shows only search, peek, and triage, with no tool that changes files.](annotated/06-mcp-and-privacy.png)

`eidx mcp setup` prints the **Privacy boundary** warning and a ready MCP client config.

`eidx mcp serve` speaks standard MCP over stdio and lists exactly 3 tools: `search`, `peek`, `triage`. None can move, rename, delete, or write a Source file. `triage` only stores Decisions in the Catalog.

- **Read-only:** `search` and `peek` carry `readOnlyHint: true`
- **Destructive:** `destructiveHint: false` on every tool

> **Privacy boundary:** A cloud model connected as your Agent receives whatever search, peek, and triage return (Matches, excerpts, keyframes, transcripts, and Decisions). Prefer a local or privacy-preserving model.

```bash
eidx mcp setup
eidx mcp serve
```

### Always-on and MCP at a glance

| Piece | What it does |
| --- | --- |
| `eidx watch` | Syncs only the changed Source about 2 s after a filesystem event, with a 300 s full pass. `--poll`, `--debounce-ms`, and `--max-runs` tune it. |
| `eidx launchd install` | A LaunchAgent with WatchPaths and a timed fallback. Also `status` and `uninstall`. |
| `eidx doctor`, `eidx status` | Environment and Catalog health, then totals per Source. Both read-only. |
| `eidx source remove <NAME>` | Drops a Source from the Catalog. Files on disk stay. |
| `eidx compact`, `eidx completions <shell>` | Reclaim Catalog space, or print a shell completion script |
| `eidx mcp setup` | The Privacy boundary warning plus a copy-paste client config |
| `eidx mcp serve` | Three MCP tools over stdio: search, peek, and triage |
| **Source Items** | Indexed in place. Never copied, moved, renamed, or modified. |
| **Privacy boundary** | Indexing stays local. An Agent provider sees only what tools return. |

MCP tools: search, peek, triage. No tool changes a file.

---

## Agent prompts to try

Connect your Agent with `eidx mcp setup`, then try:

1. **Find a moment** (search + peek): "Find the first video Segment that mentions ledger 7742. Peek at its OCR and keyframe. Which slide appears after the midpoint?"
2. **Hear it** (transcript): "Search for the voice note about the reimbursement ledger and quote the transcript with its time range."
3. **Look-alikes** (image search): "Find pictures that look like sunset_mountain_landscape.png and tell me the closest match."
4. **Triage** (noul): "Triage my screens Source with the yes or no question is_throwaway_clutter. List only yes answers at 0.80 confidence or higher."
5. **Filter** (Decision search): "Search for Items where is_throwaway_clutter is yes at 0.80 or higher and tell me what they have in common."
6. **Sort it** (choice): "Ask Clef which bucket Receipt Scan 2026-10-14.png belongs in: receipt, reference, debug, or personal. Do not store the Decision."

---

## What will you find first?

```bash
eidx source add ~/Desktop --name desktop
```

Rebuild this guide with `node guide/build.mjs` (add `--capture` to re-run every `eidx` command).
