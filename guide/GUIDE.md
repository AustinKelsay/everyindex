# Everyindex, Visually · v0.9.0

**Find last week’s meeting, a reminder about taxes or a slide in a recording. Search 12 read-only sources across Mac and Linux.**

Open the interactive version at [`index.html`](index.html) or the widescreen PDF, which ships as a [GitHub release asset](https://github.com/AustinKelsay/everyindex/releases/latest/download/everyindex-guide.pdf).

> For people using macOS or Linux and their AI Agents. Captured with `eidx 0.9.0` on 2026-12-20. Two temporary Catalogs use the synthetic `evals/corpus/` and sample app data. Discovery uses a simulated Tailnet. Peer searches run on loopback.

## Walkthrough video

[![Walkthrough video poster](../marketing/out/poster.png)](../marketing/out/poster.png)

The 78-second walkthrough MP4 (`marketing/out/everyindex-explainer.mp4`, about 25 MB) is kept out of git and generated locally: run `bun marketing/render.ts` from the repo root, then open [`index.html`](index.html) to play it with chapter buttons. Without rendering, browse the tracked [video contact sheet](../marketing/out/video-contact-sheet.png) or the [poster](../marketing/out/poster.png).

| Time | Chapter |
| --- | --- |
| 0:00 | Where did we meet? |
| 0:05 | Find a meeting with Sarah in Raycast |
| 0:15 | One private search |
| 0:20 | Discover Tailnet peers in one command |
| 0:28 | 12 read-only sources, scanned PDFs and Thunderbird |
| 0:36 | Jump to a slide in a recording |
| 0:45 | Find a photo offline |
| 0:53 | One local model for words and images |
| 0:57 | Warm local MLX search on Apple Silicon |
| 1:02 | Three tools for AI agents |
| 1:08 | Read-only by design |
| 1:12 | Install and run guided setup |

---

## Part 1: Connect & Index in Place

Point `eidx` at folders you already use. It reads them in place and keeps a small local **Catalog** of what is inside. Your files are never copied, moved, or modified.

### 1. Choose what to index

![The dry run lists 12 Source kinds, including live and export choices for Calendar, Reminders and Contacts. The JSON plan starts with all changes disabled.](annotated/11-setup.png)

Install the prebuilt `eidx` for Apple Silicon or glibc Linux (x86_64 or arm64). On a Mac, you can also use `brew install eidx` after adding the Everyindex tap.

Run `eidx setup` in a terminal. Pick Sources, review the plan and confirm. You can quit with `:q` or rerun the wizard to keep your registrations.

- **Preview:** `--dry-run` checks local readiness without writes or network calls. Add `--json` for scripts.
- **12 kinds:** Calendar, Reminders and Contacts each offer a live Mac connection or a portable export.
- **Opt in:** Sync, background services and MCP configuration start unchecked.

```bash
# Prebuilt release for macOS or Linux
curl -fsSL https://raw.githubusercontent.com/AustinKelsay/everyindex/main/install.sh | bash
export PATH="$HOME/.local/bin:$PATH"
eidx setup --dry-run --json
eidx setup
```

### 2. Register Sources, then sync

![eidx source add registers 4 Sources in place, a first sync indexes 25 Items, and an idle sync skips all 25 in 36 ms with 0 files copied and 0 files modified.](annotated/01-sources-and-sync.png)

`eidx source add` registers a folder as a **Source**. Your files stay exactly where they are. The Catalog records where each **Item** lives and what it contains.

`eidx sync` runs local **Interpreters** on new or changed Items. Version 0.6.0 upgrades cleanly to Catalog v7 and backfills verified Mail Message-IDs without re-running Interpreters on unchanged messages. Once up to date, unchanged Items are skipped.

- **First pass:** 25 Items across 4 Sources in 8.1 s
- **Idle pass:** 25 skipped, updated=0, in 36 ms
- **Your files:** 0 copied, 0 modified. One Catalog file of 8.3 MB.

> **More Sources:** Alongside local folders, use `--kind icloud-drive` for iCloud Drive, `--kind apple-photos` for Apple Photos or `--kind rclone` for Google Drive.

```bash
eidx source add ~/Desktop/Screens --name screens
eidx --visual \
  --whisper-model ~/.local/share/everyindex/models/ggml-large-v3-turbo-q5_0.bin \
  sync
```

### 3. Search inside five Mac apps

![Five read-only Mac Connectors and their --kind aliases. The desk Catalog lists one synthetic Source per app. Sync indexes one Item in each with zero errors.](annotated/09-mac-apps.png)

The `desk` Catalog has one synthetic Item per app. Sync and Peek left all five unchanged.

Private SQLite snapshots keep live app databases free of locks from Everyindex. Recordings, bookmarks and Mail files are read in place.

- **Apple Notes:** Unlocked notes with `apple-notes` or `notes`.
- **Voice Memos:** Whisper transcripts with `apple-voice-memos` or `voicememos`.
- **Browser:** 11 browsers on Mac and Linux (Ardia, Safari, Firefox, Zen, Chrome, Arc, Brave, Edge, Vivaldi, Dia, Chromium).
- **Messages:** iMessage and SMS by day with `messages` or `imessage`.
- **Apple Mail:** Local `.eml` and `.emlx` files with verified Catalog v7 `Message-ID`s.

> **Mac permissions:** If macOS blocks access, check System Settings > Privacy & Security > Full Disk Access for the app running `eidx`.

```bash
# Pick the apps to include, then run eidx sync
eidx source add --kind apple-notes --name apple-notes
eidx source add --kind apple-voice-memos --name memos
eidx source add --kind browser --name web
eidx source add --kind apple-messages --name messages
eidx source add --kind apple-mail --name mail
```

### 4. Find a note by its alias

![An alias and a wiki-link both find trip.md. Peek shows the original note and the title, alias, tags, heading and link extracted by Sync.](annotated/13-markdown.png)

You remember “Pine Hideaway”. The file is called `trip.md`. Its frontmatter gives the cabin that alias, and the directions mention `[[Red Bridge]]`. Either phrase finds the note.

Add an Obsidian vault like any other folder. Sync reads local `.md` and `.markdown` files automatically. Peek shows the original text first.

- **Frontmatter:** A flat YAML block supplies the title, aliases and tags.
- **Body:** Headings, inline tags and wiki-links become searchable. Links and embeds are never followed.
- **Fallback:** If metadata cannot be parsed, the plain text stays searchable.

```bash
eidx source add ~/Documents/Vault --name vault
eidx sync --source vault
eidx search "Pine Hideaway" --source vault
eidx search "Red Bridge" --source vault
eidx peek ~/Documents/Vault/trip.md
```

### 5. Office docs, scanned PDFs and cross-platform Mail

![Pure-Rust Interpreters index .docx and .rtf files with zero external tools, and eidx peek surfaces the verified RFC 5322 outer-header message_id for Apple Mail messages.](annotated/19-office-and-mail.png)

Built-in Rust Interpreters read `.docx`, `.xlsx`, `.pptx`, `.odt`, `.ods`, `.odp`, `.epub`, `.rtf`, `.html`/`.htm`, `.mhtml`/`.mht`, and Safari `.webarchive` files directly. Image-only scanned PDFs fall back to bounded `pdftoppm` rendering and local OCR (Apple Vision on macOS, Tesseract on Linux).

Mail indexes Apple Mail, Thunderbird, Maildir, and `.mbox` across macOS and Linux. Catalog v7 stores verified outer `Message-ID` headers in `mail_metadata` for `eidx peek` and MCP.

- **Bounded:** Single-pass ZIP/XML readers, streaming Mbox slices, and 20-page scanned-PDF OCR cap.
- **Linux OCR:** Bounded Tesseract CLI (`--tesseract-bin`, `--tesseract-lang`) across images, slides and scans.
- **Provenance:** Flattened headers prevent `Message-ID` spoofing; Thunderbird expunged mail is skipped.

```bash
eidx source add ~/Documents/Docs --name docs
eidx sync --source docs
eidx search "ferry schedule" --format docx --source docs
eidx search "headlamps" --format rtf --source docs
eidx source add --kind thunderbird
eidx peek 'mail://<root>/msg/tickets.eml' --max-chars 200
```

### 6. Check that your unified reranker is ready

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
| **Local OCR** (Apple Vision / Tesseract) | Images, scanned PDFs, and up to 3 frames per video Segment | Cross-platform text with repeated lines removed |
| **Documents** (pure Rust + `pdftotext`) | PDFs, Office, ODF, `.epub`, `.rtf`, `.html`/`.mhtml`/`.webarchive` | Page, scanned-PDF OCR, Office/ODF, ebook, and web text |
| **Semantic text** (Ollama or `--semantic-url`) | Stored text, OCR, PDFs, transcripts | Meaning-based text search via Ollama or local HTTP |
| **Visual** (Clipstral MLX or `--visual-url`) | Images and 15 s video Segments | Visual meaning, so a scene query finds a picture with no words |
| **Speech** (`whisper-cli` or `--speech-url`) | Speech in audio and video | Timestamped transcripts via CLI or local HTTP |
| **Media facts** (`ffprobe` / EXIF / Photos) | Images, video, audio | Size, duration, sound, dates (`--after`/`--before`), and offline places (`--place`) |
| **Unified multimodal reranker** (`arthurcollet/Qwen3-VL-Reranker-2B-mlx-4bit`) | Top 10 distinct text Items (Stage 1) + top 5 images/video frames (Stage 2) | Batched text-only pass (90/10) + joint `(image + OCR/transcript)` screenshots/video & 384 px photos (70/30) |
| **Clef** via Ollama | Items you choose to triage | Calibrated Decisions (Part 2) |

One local Apache-2.0 reranker (`1.8 GB`) runs on Apple Silicon and skips remote rclone Items to avoid downloads.

---

## Part 2: Hybrid Search, Bounded Peek & Clef Triage

Start with a name, a phrase or a picture. **Search** returns compact **Matches** for you or your Agent. **Peek** shows an excerpt or frame. **Triage** adds Decisions you can filter by.

### 7. Find Sarah’s directions

![Syncing only Sarah Chen’s vCard connects a phone number in Messages and an email address in Mail. The cabin query finds the red bridge.](annotated/12-contacts.png)

Messages recorded a number. Mail recorded an address. Sarah Chen’s vCard connects both to her name and nickname, Sal.

On a Mac, omit the path to sync live Contacts through `Contacts.framework`. A `.vcf` file or folder works on macOS and Linux. Each machine resolves names at search time. Sync only `people` after changing a contact.

- **--with:** Includes senders, recipients and chat members, even silent ones.
- **--from:** Requires a sender. Messages returns the whole UTC chat day, including other people’s words.
- **By app:** Repeat `--source-kind` to include multiple kinds. Use `--source` to select a named Source.

> **Privacy:** Contacts is a separate opt-in. Trusted peers can search any directory you add.

```bash
# Live alternative on macOS: eidx source add --kind contacts --name people
eidx source add --kind contacts ~/Documents/people.vcf --name people
eidx sync --source people
eidx search "messages with Sarah about the cabin last month"
eidx search cabin --source-kind messages --with Sarah
eidx search --source-kind mail --from Sal
```

### 8. Where did we meet last week?

![An attendee email connects Sarah to Cabin plans at Red Bridge Café. A separate VTODO export returns File quarterly taxes.](annotated/16-calendar-reminders.png)

The invitation lists an email address. Contacts connects it to Sarah. “Meetings with Sarah last week” finds Red Bridge Café, even though her name never appears in the event.

Choose Apple Calendar and Apple Reminders separately in `eidx setup`. Live Sync uses EventKit on macOS and needs Full Access for each app. On Mac or Linux, use separate `.ics` exports.

- **Calendar:** Use `VEVENT` entries. Filter by organizer with `--from`, by any participant with `--with` or by location with `--place`.
- **Reminders:** Use `VTODO` entries. “In my reminders about taxes” finds the task. Date filters use its due date, then completion time.

> **Read-only:** Sync leaves the originals intact. Serving the Catalog makes events and tasks searchable by trusted peers.

```bash
# Omit each path on a Mac to use live data
eidx source add --kind calendar ~/Documents/events.ics --name events
eidx source add --kind reminders ~/Documents/tasks.ics --name tasks
eidx sync --source events
eidx sync --source tasks
eidx search "meetings with Sarah last week"
eidx search --source-kind calendar --place "Red Bridge"
eidx search "in my reminders about taxes"
```

### 9. Search from Raycast

![Illustrated Raycast search using a real remote Match from desk. Return inspects an excerpt. Command-C copies the peer locator and Command-Shift-U copies verified URLs.](annotated/14-quick-search.png)

On a Mac with Node.js 22.22.2 or newer, run `npm ci` and `npm run dev` in `extensions/raycast`. Run **Search Everyindex**, type a phrase or inline filters like `from:Sarah`, `after:"last week"`, or `format:docx`, and optionally pick a Source kind.

Press **Return** to inspect a bounded excerpt. Active Mail Peeks with verified `message_id` provenance expose **Open in Mail** and **Copy URL** (`message://...`), complete Browser Peeks verify URLs against the locator digest, and video/audio Segments offer **Copy Timestamp**.

- **Deep links:** Open in Mail, Open URL in Browser, Copy URL (Command-Shift-U) and local macOS app actions require an explicit action.
- **Opt-in MLX:** Enable Semantic Search, Warm MLX Reranking (~34 ms warm) or Visual Search (~18 ms warm) in preferences. Query logging stays off.
- **Tailnet:** Enable Tailnet Peers to include `desk` as shown. Remote peer matches suppress local app deep links.

```bash
# From the checkout with Raycast and Node.js 22.22.2 or newer
cd extensions/raycast
npm ci
npm run dev
```

### 10. How local reranking works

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

### 11. Keep local models ready

![Apple Silicon benchmarks show 17.8 ms for visual search and 34.0 ms for reranked search. Status shows both helpers ready, then none after stop.](annotated/17-warm-helpers.png)

On Apple Silicon, Clipstral and Qwen3-VL-Reranker load on demand. Later searches can reuse each model over a Unix socket accessible only to your account.

In Apple Silicon benchmarks, warm visual search took **17.8 ms** and warm reranked search took **34.0 ms**. Reusing the models was **34× to 46× faster** than starting a fresh helper per search.

- **Inspect:** `eidx helper status` lists loaded models and readiness without starting a helper.
- **Release:** Each helper exits after five idle minutes. Run `eidx helper stop` to free the memory sooner.
- **Opt out:** Set `EIDX_WARM_HELPER=0` to run each command in a fresh process.

```bash
eidx --visual search "red and white striped lighthouse over dark ocean waves" --limit 2
eidx helper status
eidx helper stop
eidx helper status
```

### 12. Find a slide that appears after the midpoint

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

### 13. Discover your Tailnet in one step

![Local discovery shows desk online and studio offline. The online-only view suggests a registration command for desk with a token variable name.](annotated/18-peer-discovery.png)

Run `eidx peer discover` on the laptop. It reads local `tailscale status --json` and your peer list. By default it sends no probes and registers nothing.

In `eidx setup`, choose to connect to other machines. Pick an online host or enter a URL manually. Supply the token variable name and review the plan.

- **Online only:** `--online-only` hides the offline studio machine. An online host may still need the Everyindex service.
- **Probe:** `--check` explicitly contacts online machines, including unregistered ones, to check service health.
- **Connect:** After setting up the host, use the suggested `peer add` command or confirm your choices in setup.

> **Private output:** These machines are fictional. Your results include private names and addresses.

```bash
eidx peer discover
eidx peer discover --online-only
# Optional health probes: eidx peer discover --check
eidx setup
```

### 14. Keep a peer available at login

![The launchd preview shows how the service would start at login and stay running. A chronological Mail query returns the desk peer’s Match.](annotated/15-peer-service.png)

Sync the host and connect Tailscale. Preview the service with `eidx peer service print --name desk`. Macs use launchd and Linux uses `systemd --user`.

Run `eidx peer service install --name desk --generate-token`. Transfer the token securely. Set `DESK_TOKEN` on the laptop and register the host with `eidx peer add`.

- **Host:** `eidx peer service status` checks the service. Run Sync separately to keep results fresh.
- **Caller:** `eidx peer status` checks the connection. “Recent emails” sorts across machines by date.
- **Remove:** `eidx peer service uninstall` stops the service and keeps the token and Catalog.

> **Trust:** Peers can search the whole Catalog, including Contacts. This demo uses authenticated loopback.

```bash
# Host
eidx peer service print --name desk
eidx peer service install --name desk --generate-token
eidx peer service status
# Caller, with DESK_TOKEN set and the example IP replaced
eidx peer add desk http://100.90.80.70:7742 --token-env DESK_TOKEN
eidx peer status
eidx search "recent emails"
```

### 15. Search across your Tailnet

![Search returns two local recording Segments and a remote Apple Note. Peek shows the note about lighthouse tickets. With desk offline the local Match survives alongside a warning.](annotated/10-tailnet.png)

One query finds a local slide and a note on `desk`. Each Mac or Linux peer keeps its own Catalog. No cloud index is needed.

The caller embeds text or a reference image once. Peers search compatible semantic and visual embeddings. The original image stays on the caller, which can rerank the combined Matches on Apple Silicon.

- **Search:** Parallel by default. Use `--peer desk` for one peer or `--local-only` to skip peers.
- **Peek:** Keep the full `peer://<name>/<locator>` and Segment suffix. That peer returns a bounded excerpt, keyframe or transcript.
- **Offline:** A sleeping peer triggers a warning. Other Matches still appear.

> **Privacy boundary:** Tailscale encrypts traffic. Peers see queries, filters and optional embeddings. Reranking can request short passages and JPEG previews.

```bash
eidx --visual search "coastal lighthouse"
eidx --visual search --image ./sample.jpg --peer desk
eidx search "ledger 7742"
eidx search "ledger 7742" --peer desk
eidx search "ledger 7742" --local-only
# Paste the exact locator from a Match
# eidx peek 'peer://desk/<locator>' --max-chars 120
# To disconnect later: eidx peer remove desk
```

### 16. Triage with calibrated Clef Decisions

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

Use `eidx peer list` to see registered machines, `eidx peer status` to check availability and `eidx peer remove desk` to forget a peer. Remote Matches carry the peer name. Reference image bytes and Triage stay local.

---

## Part 3: Always-On Sync, Upkeep & Read-Only MCP

Keep the Catalog fresh without thinking about it, then hand it to your Agent through MCP. Every tool reads. None can change a file.

### 17. Keep the Catalog fresh on its own

![eidx watch listens for filesystem events, a new screenshot lands, one events tick indexes it, and eidx launchd install --no-load writes a real com.everyindex.sync LaunchAgent with WatchPaths and a 300 s fallback.](annotated/05-watch-and-launchd.png)

On macOS, `eidx watch` listens for filesystem events (FSEvents) and syncs only the changed Source about 2 s later. A full pass every 300 s covers app Sources and rclone.

Here it runs in the background while a screenshot is copied in. `--max-runs` bounds the loop, `--debounce-ms` tunes the quiet period, and `--poll --interval-secs N` keeps the old timed loop.

`eidx launchd install` (macOS) writes a LaunchAgent (`WatchPaths` + 300 s fallback); `eidx systemd install` (Linux) writes `everyindex-sync.{service,timer}`. Both support `print`, `--no-load`, `status`, and `uninstall`.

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

### 18. Remove a Source, compact the Catalog, add completions

![eidx source remove drops one Source from the Catalog and leaves its files on disk, eidx compact reclaims 28.0 KB of Catalog space, and eidx completions prints a zsh completion script.](annotated/08-maintenance.png)

`eidx source remove <NAME>` drops a Source and its Catalog entries. Your files are never touched. Here a throwaway `scratch` Source was added just for this step.

`eidx compact` runs an FTS5 optimize, a VACUUM, and a WAL truncate, then reports the bytes it reclaimed. `eidx completions <shell>` prints a completion script for bash, elvish, fish, powershell, or zsh.

- **Removed:** 14 Items cleared from the Catalog, and the scratch file was still on disk afterward
- **Reclaimed:** 28.0 KB (8.3 MB to 8.3 MB)
- **Version:** `eidx --version` prints `0.9.0`

> **Install completions:** Pipe the script to a file on your shell path, for example `eidx completions zsh > ~/.zfunc/_eidx`.

```bash
eidx source remove scratch
eidx compact
eidx completions zsh | head -n 6
```

### 19. Hand the Catalog to your Agent, read-only

![eidx mcp setup prints the Privacy boundary warning and a client config, and a real tools/list call over stdio shows only search, peek, and triage, with no tool that changes files.](annotated/06-mcp-and-privacy.png)

`eidx mcp setup` prints the **Privacy boundary** warning and a ready MCP client config.

`eidx mcp serve` speaks standard MCP over stdio and lists 3 tools by default: `search`, `peek`, `triage`. None can move, rename, delete, or write a Source file. `triage` only stores Decisions in the Catalog.

- **Read-only:** `search` and `peek` carry `readOnlyHint: true`
- **Query log:** Opt in with `--query-log` to add `mark`. Local hill-climb replay preserves people, Source and date filters from `query_log.jsonl`.

> **Privacy boundary:** A cloud model connected as your Agent receives whatever search, peek, and triage return (Matches, excerpts, keyframes, transcripts, and Decisions). Prefer a local or privacy-preserving model.

```bash
eidx mcp setup
eidx mcp serve
```

### Always-on and MCP at a glance

| Piece | What it does |
| --- | --- |
| `eidx watch` | Syncs only the changed Source about 2 s after a filesystem event, with a 300 s full pass. `--poll`, `--debounce-ms`, and `--max-runs` tune it. |
| `eidx launchd` / `eidx systemd` | Background Sync via macOS LaunchAgent or Linux `systemd --user` timer (`print`, `install`, `status`, `uninstall`). |
| `eidx source exclude <NAME>` | Add, remove, or clear per-Source `--exclude` globs (alongside `.eidxignore` and automatic cache skips). |
| `eidx doctor`, `eidx status` | Environment and Catalog health, then totals per Source. Both read-only. |
| `eidx source remove <NAME>` | Drops a Source from the Catalog. Files on disk stay. |
| `eidx compact`, `eidx completions <shell>` | Reclaim Catalog space, or print a shell completion script |
| `eidx mcp setup` | The Privacy boundary warning plus a copy-paste client config |
| `eidx mcp serve` | Search, Peek and Triage by default. The opt-in Query log adds mark. |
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
6. **By name** (Contacts): "Find meetings with Sarah last week. Peek at the invitation and tell me where we met."

---

## What will you find first?

```bash
eidx setup
```

Rebuild this guide with `node guide/build.mjs` (add `--capture` to re-run every `eidx` command).
