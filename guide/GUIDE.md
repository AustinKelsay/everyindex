# Everyindex, Visually

**Find a slide in a recording or a note on another Mac. Search nine sources in place and connect trusted machines over Tailscale.**

Open the interactive version at [`index.html`](index.html) or the widescreen PDF, which ships as a [GitHub release asset](https://github.com/AustinKelsay/everyindex/releases/latest/download/everyindex-guide.pdf).

> For Mac owners and their AI Agents. Captured with `eidx 0.3.0` on 2026-12-13. Two temporary Catalogs use the synthetic `evals/corpus/` and sample app data. The peer demo runs on loopback.

## Walkthrough video

[![Walkthrough video poster](../marketing/out/poster.png)](../marketing/out/poster.png)

The walkthrough MP4 (`marketing/out/everyindex-explainer.mp4`, about 23 MB) is kept out of git and generated locally: run `bun marketing/render.ts` from the repo root, then open [`index.html`](index.html) to play it with chapter buttons. Without rendering, browse the tracked [video contact sheet](../marketing/out/video-contact-sheet.png) or the [poster](../marketing/out/poster.png).

| Time | Chapter |
| --- | --- |
| 0:00 | You know you saved it |
| 0:05 | One private search |
| 0:10 | Nine read-only sources |
| 0:16 | Find a slide in a recording |
| 0:25 | Find a photo from memory |
| 0:33 | Search three machines over Tailscale |
| 0:41 | One local model for words and images |
| 0:48 | Three tools for AI agents |
| 0:54 | Read-only by design |
| 0:58 | Install Everyindex |

---

## Part 1: Connect & Index in Place

Point `eidx` at folders you already use. It reads them in place and keeps a small local **Catalog** of what is inside. Your files are never copied, moved, or modified.

### 1. Register Sources, then sync

![eidx source add registers 4 Sources in place, a first sync indexes 25 Items, and an idle sync skips all 25 in 35 ms with 0 files copied and 0 files modified.](annotated/01-sources-and-sync.png)

`eidx source add` registers a folder as a **Source**. Your files stay exactly where they are. The Catalog records where each **Item** lives and what it contains.

`eidx sync` runs local **Interpreters** on new or changed Items. After upgrading, sync again to refresh video OCR. Once up to date, unchanged Items are skipped.

- **First pass:** 25 Items across 4 Sources in 13.7 s
- **Idle pass:** 25 skipped, updated=0, in 35 ms
- **Your files:** 0 copied, 0 modified. One Catalog file of 8.7 MB.

> **More Sources:** Alongside local folders, use `--kind icloud-drive` for iCloud Drive, `--kind apple-photos` for Apple Photos or `--kind rclone` for Google Drive.

```bash
eidx source add ~/Desktop/Screens --name screens
eidx --visual \
  --whisper-model ~/.local/share/everyindex/models/ggml-large-v3-turbo-q5_0.bin \
  sync
```

### 2. Search five more Mac apps

![Five read-only Mac Connectors and their --kind aliases. The desk Catalog lists one synthetic Source per app. Sync indexes one Item in each with zero errors.](annotated/09-mac-apps.png)

The `desk` Catalog has one synthetic Item per app. Sync and Peek left all five unchanged.

Private SQLite snapshots keep live app databases free of locks from Everyindex. Recordings, bookmarks and Mail files are read in place.

- **Apple Notes:** Search unlocked notes with `apple-notes` or `notes`.
- **Voice Memos:** Use `apple-voice-memos` or `voicememos`. Whisper transcribes speech.
- **Browser:** Bookmarks and history. `browser`, `ardia` and `safari` prefer Ardia, then Safari.
- **Messages:** iMessage and SMS by day. Use `apple-messages`, `messages` or `imessage`.
- **Apple Mail:** Use `apple-mail` or `mail` for local `.eml` and `.emlx` files.

> **Mac permissions:** If macOS blocks access, check System Settings > Privacy & Security > Full Disk Access for the app running `eidx`.

```bash
# Pick the apps to include, then run eidx sync
eidx source add --kind apple-notes --name apple-notes
eidx source add --kind apple-voice-memos --name memos
eidx source add --kind browser --name web
eidx source add --kind apple-messages --name messages
eidx source add --kind apple-mail --name mail
```

### 3. Check that your unified reranker is ready

![eidx doctor reports the unified rerank_model cache status. In the full demo, eidx status shows 4 Sources with per-Source Items, Segments, Interpretations, Embeddings, Decisions, and last sync, all read-only.](annotated/07-doctor-and-status.png)

On Apple Silicon, `eidx doctor` checks one unified multimodal reranker (`Qwen3-VL-Reranker-2B`, 1.8 GB). Search never downloads weights.

Sync fetches it automatically the first time, or run `eidx fetch-rerank-model` up front. One model replaces the earlier three-model stack and saves 2.5 GB.

- **Unified model:** Look for `rerank_model` followed by `cached`. It scores text, screenshots, photos, and video frames.
- **Offline-safe:** If missing, search still runs cleanly and skips reranking until cached.
- **Status:** The folder Catalog has 4 Sources, 25 active Items and 0 stale Items.

> **Opting out:** On sync and search, `--visual` enables Clipstral visual retrieval. Use `--no-rerank` or `EIDX_RERANK=0` to skip local reranking altogether.

```bash
eidx doctor
eidx fetch-rerank-model
eidx doctor | grep rerank
eidx status
```

### Interpreters and the local reranker

| Local tool | Reads | Gives your Agent |
| --- | --- | --- |
| **Apple Vision OCR** | Images and up to 3 frames per video Segment | Searchable text with repeated lines removed across frames |
| **pdftotext** | PDFs | Page text |
| **Semantic text** (`qwen3-embedding:0.6b`) | Stored text, OCR, PDFs, transcripts | Meaning-based text search, on by default via Ollama |
| **Clipstral MLX** | Images and 15 s video Segments | Visual meaning, so a scene query finds a picture with no words |
| **Whisper** (`whisper-cli`) | Speech in audio and video | Timestamped transcripts |
| **Media facts** (`ffprobe` / EXIF / Photos) | Images, video, audio | Size, duration, sound, dates (`--after`/`--before`), and offline places (`--place`) |
| **Unified multimodal reranker** (`arthurcollet/Qwen3-VL-Reranker-2B-mlx-4bit`) | Top 10 distinct text Items (Stage 1) + top 5 images/video frames (Stage 2) | Batched text-only pass (90/10) + joint `(image + OCR/transcript)` screenshots/video & 384 px photos (70/30) |
| **Clef** via Ollama | Items you choose to triage | Calibrated Decisions (Part 2) |

One local Apache-2.0 reranker (`1.8 GB`) runs on Apple Silicon and skips remote rclone Items to avoid downloads.

---

## Part 2: Hybrid Search, Bounded Peek & Clef Triage

Your Agent looks in two steps. **Search** returns small **Matches**. **Peek** opens one Match with a bounded view. **Triage** adds calibrated Decisions you can filter by.

### 4. How local reranking works

![eidx search fuses OCR, PDF text, Clipstral visual similarity, video Segments, and a Whisper transcript into compact Matches, and --image finds look-alike pictures.](annotated/02-hybrid-search.png)

`eidx search` runs one `Plan -> Retrieve -> Rank` pipeline over words, meaning and Clipstral Matches.

**Stage 1** scores text in the top 10 distinct Items with `Qwen3-VL-Reranker-2B` (repeated video Segments count once).

**Stage 2** uses the same model on visual top-5 results: joint `(image + OCR)` screenshots, `(frame + transcript)` videos, and `384 px` photos.

- **Visual:** Clipstral finds the lighthouse by scene
- **Speech:** Whisper locates the spoken phrase
- **Look-alike:** `--image` ranks ocean_lighthouse_art.png closest at 0.7210

> **One model, 2.5 GB lighter:** Shared confidence skips Stage 2 on clear winners, and Apple Photos JPEG previews load in place.

```bash
eidx --visual search "canary 503" --limit 4
eidx --visual search --image ~/Pictures/Art/sunset_mountain_landscape.png --limit 2
```

### 5. Find a slide that appears after the midpoint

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

### 6. One search across your Tailnet

![Search returns two local recording Segments and a remote Apple Note. Peek shows the note about lighthouse tickets. With desk offline the local Match survives alongside a warning.](annotated/10-tailnet.png)

One query finds a local slide and a note on `desk`. Each Mac or Linux peer keeps its own Catalog. No cloud index is needed.

Set a strong `EIDX_PEER_TOKEN` on the host and run `eidx peer serve --name desk`. On the laptop, set `DESK_TOKEN` to match. Use `eidx peer add` with the host’s Tailscale address.

- **Search:** Parallel by default. Use `--peer desk` for one peer or `--local-only` to skip peers.
- **Peek:** Keep the full `peer://<name>/<locator>` and Segment suffix. That peer returns a bounded excerpt, keyframe or transcript.
- **Offline:** A sleeping peer triggers a warning. Other Matches still appear.

> **Privacy boundary:** Tailscale encrypts traffic. Peers see queries and filters. Restrict access. Callers can search the whole Catalog and page through excerpts.

```bash
# On the host with EIDX_PEER_TOKEN set
# eidx peer serve --name desk
# On the laptop, set DESK_TOKEN and replace the sample IP
eidx peer add desk http://100.90.80.70:7742 --token-env DESK_TOKEN
eidx peer list
eidx peer status
eidx search "ledger 7742"
eidx search "ledger 7742" --peer desk
eidx search "ledger 7742" --local-only
# Paste the exact locator from a Match
# eidx peek 'peer://desk/<locator>' --max-chars 120
# To disconnect later: eidx peer remove desk
```

### 7. Triage with calibrated Clef Decisions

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

Use `eidx peer list` to see registered machines, `eidx peer status` to check availability and `eidx peer remove desk` to forget a peer. Remote Matches carry the peer name. Reference images and Triage stay local.

---

## Part 3: Always-On Sync, Upkeep & Read-Only MCP

Keep the Catalog fresh without thinking about it, then hand it to your Agent through MCP. Every tool reads. None can change a file.

### 8. Keep the Catalog fresh on its own

![eidx watch listens for filesystem events, a new screenshot lands, one events tick indexes it, and eidx launchd install --no-load writes a real com.everyindex.sync LaunchAgent with WatchPaths and a 300 s fallback.](annotated/05-watch-and-launchd.png)

`eidx watch` listens for filesystem events (FSEvents) and syncs only the changed Source about 2 s later. A full pass every 300 s covers app Sources and rclone.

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

### 9. Remove a Source, compact the Catalog, add completions

![eidx source remove drops one Source from the Catalog and leaves its files on disk, eidx compact reclaims 24.0 KB of Catalog space, and eidx completions prints a zsh completion script.](annotated/08-maintenance.png)

`eidx source remove <NAME>` drops a Source and its Catalog entries. Your files are never touched. Here a throwaway `scratch` Source was added just for this step.

`eidx compact` runs an FTS5 optimize, a VACUUM, and a WAL truncate, then reports the bytes it reclaimed. `eidx completions <shell>` prints a completion script for bash, elvish, fish, powershell, or zsh.

- **Removed:** 14 Items cleared from the Catalog, and the scratch file was still on disk afterward
- **Reclaimed:** 24.0 KB (8.3 MB to 8.3 MB)
- **Version:** `eidx --version` prints `0.3.0`

> **Install completions:** Pipe the script to a file on your shell path, for example `eidx completions zsh > ~/.zfunc/_eidx`.

```bash
eidx source remove scratch
eidx compact
eidx completions zsh | head -n 6
```

### 10. Hand the Catalog to your Agent, read-only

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
| **Privacy boundary** | Indexing stays local. Enabled peers receive text queries and filters. Agent providers see tool results. |

MCP tools: search, peek, triage. No tool changes a file.

---

## Agent prompts to try

Connect your Agent with `eidx mcp setup`, then try:

1. **Find a moment** (search + peek): "Find the first video Segment that mentions ledger 7742. Peek at its OCR and keyframe. Which slide appears after the midpoint?"
2. **Hear it** (transcript): "Search for the voice note about the reimbursement ledger and quote the transcript with its time range."
3. **Look-alikes** (image search): "Find pictures that look like sunset_mountain_landscape.png and tell me the closest match."
4. **Triage** (noul): "Triage my screens Source with the yes or no question is_throwaway_clutter. List only yes answers at 0.80 confidence or higher."
5. **Across machines** (Tailnet): "Search for ledger 7742 here and on my registered peers. Peek at the note on desk and tell me what the ledger paid for."
6. **Sort it** (choice): "Ask Clef which bucket Receipt Scan 2026-10-14.png belongs in: receipt, reference, debug, or personal. Do not store the Decision."

---

## What will you find first?

```bash
eidx source add ~/Desktop --name desktop
```

Rebuild this guide with `node guide/build.mjs` (add `--capture` to re-run every `eidx` command).
