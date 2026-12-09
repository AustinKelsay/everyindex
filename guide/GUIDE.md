# Everyindex, Visually

**Index every file, photo, screenshot, and recording in place. Find anything by words, visuals, speech, or Clef Decisions. Strictly read-only.**

Open the interactive version at [`index.html`](index.html) or the widescreen PDF, which ships as a [GitHub release asset](https://github.com/AustinKelsay/everyindex/releases/latest/download/everyindex-guide.pdf).

> For Mac users and the AI Agents they trust to read their files. Every plate is real `eidx` output, captured on 2026-12-09 against the synthetic `evals/corpus/` in a throwaway Catalog.

## Walkthrough video

[![Walkthrough video poster](../marketing/out/poster.png)](../marketing/out/poster.png)

The walkthrough MP4 (`marketing/out/everyindex-explainer.mp4`, about 24 MB) is kept out of git and generated locally: run `bun marketing/render.ts` from the repo root, then open [`index.html`](index.html) to play it with chapter buttons. Without rendering, browse the tracked [video contact sheet](../marketing/out/video-contact-sheet.png) or the [poster](../marketing/out/poster.png).

| Time | Chapter |
| --- | --- |
| 0:00 | Everyindex |
| 0:05 | Three ideas |
| 0:13 | Index without copying |
| 0:21 | Search, then Peek |
| 0:31 | Calibrated Clef triage |
| 0:37 | Always on, strictly read-only |
| 0:46 | Three read-only MCP tools |
| 0:53 | Index in place. Find anything. |

---

## Part 1: Connect & Index in Place

Point `eidx` at folders you already use. It reads them in place and keeps a small local **Catalog** of what is inside. Your files are never copied, moved, or modified.

### 1. Register Sources, then sync

![eidx source add registers 4 Sources in place, a first sync indexes 25 Items, and an idle sync skips all 25 in 24 ms with 0 files copied and 0 files modified.](annotated/01-sources-and-sync.png)

`eidx source add` registers a folder as a **Source**. Your files stay exactly where they are. The Catalog records where each **Item** lives and what it contains.

`eidx sync` runs local **Interpreters** on new or changed Items. Run it again and every unchanged Item is skipped in milliseconds.

- **First pass:** 25 Items across 4 Sources in 7.7 s
- **Idle pass:** 25 skipped, updated=0, in 24 ms
- **Your files:** 0 copied, 0 modified. One Catalog file of 8.6 MB.

> **More Sources:** iCloud Drive, Apple Photos (including local previews and video stills for iCloud-only items, with zero downloads), and rclone remotes work the same way with `--kind icloud-drive`, `--kind apple-photos`, or `--kind rclone`.

```bash
eidx source add ~/Desktop/Screens --name screens
eidx --visual \
  --whisper-model ~/.local/share/everyindex/models/ggml-large-v3-turbo-q5_0.bin \
  sync
```

### 2. Check health, then read the totals

![eidx doctor checks local tools and Catalog health, and eidx status shows 4 Sources with per-Source Items, Segments, Interpretations, Embeddings, Decisions, and last sync, all read-only.](annotated/07-doctor-and-status.png)

`eidx doctor` checks local tools, permissions, the helper lockfile, and Catalog health without creating a Catalog. A missing optional tool is a warning with a hint.

`eidx status` prints Catalog totals, a per-Source table, and each Source root. It only reads.

- **Doctor:** 2 optional warnings here (rclone and an Apple Photos library), every required tool OK
- **Status:** 4 Sources, 25 active Items, 0 stale

> **Per Source:** ITEMS, STALE, INDEXED, SEGMENTS, INTERPRETATIONS, EMBEDDINGS, DECISIONS, and LAST SYNC.

```bash
eidx doctor
eidx status
```

### Interpreters at a glance

| Interpreter | Reads | Gives your Agent |
| --- | --- | --- |
| **Apple Vision OCR** | Screenshots, photos, video keyframes | Exact words inside images |
| **pdftotext** | PDFs | Page text |
| **Semantic text** (`qwen3-embedding:0.6b`) | Stored text, OCR, PDFs, transcripts | Meaning-based text search, on by default via Ollama |
| **Clipstral MLX** | Images and 15 s video Segments | Visual meaning, so a scene query finds a picture with no words |
| **Whisper** (`whisper-cli`) | Speech in audio and video | Timestamped transcripts |
| **Media facts** (`ffprobe` / Photos DB) | Images, video, audio | Dimensions, duration, sound, and format filters |
| **Clef** via Ollama | Items you choose to triage | Calibrated Decisions (Part 2) |

Every Interpreter runs on this Mac. Indexing never uploads, copies, or modifies an Item.

---

## Part 2: Hybrid Search, Bounded Peek & Clef Triage

Your Agent looks in two steps. **Search** returns small **Matches**. **Peek** opens one Match with a bounded view. **Triage** adds calibrated Decisions you can filter by.

### 3. Search words, visuals, and speech at once

![eidx search fuses OCR, PDF text, Clipstral visual similarity, video Segments, and a Whisper transcript into compact Matches, and --image finds look-alike pictures.](annotated/02-hybrid-search.png)

`eidx search` fuses exact words, semantic meaning, and `--visual` Clipstral hits, reranks the top text Matches locally, and puts exact duplicate files last.

Video hits return **Segments** (`#15000-30000`). Narrow or list Items with `--kind`, `--has-audio`, `--format`, and `--min-width`.

- **Visual:** Clipstral finds the lighthouse art with no matching words
- **Speech:** A Whisper transcript Match with its exact range
- **Look-alike:** `--image` ranks ocean_lighthouse_art.png closest at 0.7210

> **Bounded by design:** Snippets cap at 180 characters and `--limit` defaults to 10.

```bash
eidx --visual search "canary 503" --limit 4
eidx --visual search --image ~/Pictures/Art/sunset_mountain_landscape.png --limit 2
```

### 4. Peek at one Match, not the whole file

![eidx peek opens one video Segment with a bounded OCR excerpt and a single 512 px keyframe, plus a bounded transcript window.](annotated/03-bounded-peek.png)

Pass any Match locator to `eidx peek` to see stored media facts (dimensions, duration, sound, format) and bounded text excerpts. Add `--keyframe` for one JPEG frame or `--transcript` for a transcript window.

Every view is bounded. Excerpts cap at 1000 characters by default and page with `--offset`. Keyframes default to 512 px.

- **This Segment:** 109 OCR characters and one 17 KB frame
- **Over MCP:** Keyframes arrive as native image blocks your Agent can see

```bash
eidx peek ~/"Movies/Recordings/Screen Recording 2026-11-18 at 4.22.56 PM.mov#15000-30000" --keyframe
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
| `eidx search --kind video --has-audio` | Items filtered by kind, sound, format, or minimum dimensions (standalone or with a query) |
| `eidx search --decision key=outcome` | Matches filtered by a stored Decision |
| `eidx peek <locator> --keyframe` | One bounded JPEG frame |
| `eidx peek <locator> --transcript` | One bounded transcript window |
| `eidx triage --source screens --all --question is_clutter --kind noul --instructions "Is this throwaway clutter?" --expect yes --min-confidence 0.85` | Calibrated yes or no Decisions at the 0.85 eval bar (also `choice` and `score`) |

Matches stay small on purpose. Your Agent peeks only at what it needs.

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
- **Version:** `eidx --version` prints `0.2.6`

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

1. **Find a moment** (search + peek): "Find the screen recording where the canary deploy failed. Peek that Segment with a keyframe and tell me the incident number."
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
