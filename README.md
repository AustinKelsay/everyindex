# Everyindex (`eidx`)

**One read-only search across nine sources and your trusted Tailscale peers.**

Everyindex v0.3.0 adds Notes, Voice Memos, browser bookmarks and history, Messages, and Mail to Mac folders, Photos, iCloud Drive, and Google Drive. Search your Mac alone or include other Macs and Linux machines on your Tailnet.

[![Walkthrough Video Poster](marketing/out/poster.png)](./guide/GUIDE.md)

> **Explore visually:** [Interactive Visual Guide (`guide/index.html`)](./guide/index.html) · [Widescreen PDF Guide (release asset)](https://github.com/AustinKelsay/everyindex/releases/latest/download/everyindex-guide.pdf) · [Markdown Guide (`guide/GUIDE.md`)](./guide/GUIDE.md) · [Video Contact Sheet](./marketing/out/video-contact-sheet.png) · [Chapters (`chapters.json`)](./marketing/out/chapters.json)

Find a phrase on a slide, a lighthouse you remember, or the note that went with it. Each machine keeps its own SQLite **Catalog** (`FTS5` + `sqlite-vec`) of where **Items** live and what they contain. You and your AI **Agents** can **Search** for compact **Matches**, **Peek** at a short excerpt or frame, and **Triage** with Clef. Everyindex never moves, edits, or deletes a Source file.

---

## How It Works

| Layer | Responsibility | Shipped Implementations |
| --- | --- | --- |
| **Connectors** | Read nine kinds of **Sources** in place | Local folders, iCloud Drive (skips evicted files), Apple Photos (uses local previews), Google Drive via `rclone`, Apple Notes, Apple Voice Memos, browser bookmarks and history (Ardia or Safari), Apple Messages (iMessage and SMS), Apple Mail |
| **Tailnet peers** | [Search across machines](#search-across-your-tailnet) without replicating Catalogs | Opt-in parallel search on Mac and Linux, machine-tagged Matches, bounded Peek via `peer://` |
| **Interpreters** | Extract searchable meaning locally on Apple Silicon; cached per stage in `interpreter_runs` | **Apple Vision OCR**, **`pdftotext`**, **Clipstral MLX** (`8bit` default, `15s` video **Segments**, macOS `sips`/`ffmpeg` fallback for `.HEIC` & oversized PNGs), **Whisper** (`whisper-cli -mc 0 -sns`), **Clef** (`clef-flash` 9B default; `clef` 27B via `--clef-model clef`, `<= 1024px` JPEG render) |
| **Search & Peek** | Two-stage bounded retrieval so **Agents** never flood context | Tiered hybrid RRF (**exact lexical > visual >= 0.18 > lexical OR fallback**) + dense semantic text + unified local MLX multimodal reranking (`Qwen3-VL-Reranker-2B` for text, joint image+OCR screenshots, photos & video frames), offline date/place & media filters, reference-image similarity (`exclude_self` by default), **Decision** filters, and bounded `peek` excerpts, keyframes, and transcripts |
| **Triage** | Typed, calibrated **Decisions** over **Matches** or message lists | Clef `noul` / `choice` / `score` questions with confidence and score thresholds; **Decisions** are stored in the **Catalog** only, never written to a **Source** |

---

## Quick Start

### Install (Apple Silicon macOS or Linux x86_64 and arm64)

The installer selects a checksum-verified tarball for Apple Silicon or glibc Linux and installs `eidx` and shell completions under `~/.local`. Add `~/.local/bin` to your PATH. Apple Vision OCR and the bundled MLX helpers require a Mac.

```bash
curl -fsSL https://raw.githubusercontent.com/AustinKelsay/everyindex/main/install.sh | bash
eidx doctor
```

For media and PDF tools, use `brew install ffmpeg poppler uv` on macOS, `sudo apt install ffmpeg poppler-utils` on Debian or Ubuntu, or `sudo dnf install ffmpeg poppler-utils` on Fedora with FFmpeg available.

On macOS, Homebrew can also install Everyindex and its dependencies together.

```bash
brew tap AustinKelsay/everyindex https://github.com/AustinKelsay/everyindex
brew install eidx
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

### Guided setup

Run `eidx setup` in a terminal to choose Sources, review optional services, and confirm the changes together. All choices start unchecked. Enter `:q` at any prompt to cancel. Rerun setup to keep existing registrations and resume after a failed step.

`eidx setup --dry-run` shows local readiness without prompts, writes, or network checks. Add `--json` for a script-friendly report that omits Source names, roots, and credentials. For scripted changes use `eidx source add`, `eidx sync`, and `eidx peer service install`. `eidx mcp config` prints a snippet and the Privacy boundary notice without editing client files.

On macOS, setup also offers background Sync with launchd. Terminal access to protected stores does not establish Full Disk Access for the installed `eidx` binary. The optional Tailnet peer service uses launchd on macOS and `systemd --user` on Linux. It serves every searchable Source, including Contacts, to trusted peers.

### 1. Register Sources & Sync Incrementally

Choose the Sources you want to search. For protected app data, macOS may require **Full Disk Access** for the terminal or app running `eidx` under System Settings → Privacy & Security. Notes, Voice Memos, Messages, and browser history use private temporary SQLite snapshots to avoid locking live app databases. Mail reads local `.eml` and `.emlx` files directly. Browser search uses saved titles and URLs without loading pages or reading cookies.

```bash
# Index local folders in place (never copied, never modified)
eidx source add ~/Desktop/Screens --name screens
eidx source add ~/Downloads --name downloads

# Optional Mac apps. Comments show --kind aliases.
eidx source add --kind apple-notes --name notes           # notes
eidx source add --kind apple-voice-memos --name memos     # voicememos
eidx source add --kind browser --name web                 # ardia, safari
eidx source add --kind apple-messages --name messages     # messages, imessage
eidx source add --kind apple-mail --name mail             # mail

# Optional libraries and cloud Sources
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

The browser aliases select the same Connector. It looks for the default Ardia profile first, then Safari. Pass the profile directory as the positional root to pick one explicitly.

**Another computer?** Sync its own Sources there, then [register it as a Tailnet peer](#search-across-your-tailnet) with `eidx peer add`. The peer keeps its own Catalog, so you can skip adding its folders on this machine.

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

#### Search within an app

`--source-kind` searches every registered **Source** of that kind. Repeat it to include several kinds. Add `--source` to narrow the search to one registered name. Media, date and Decision filters still apply.

```bash
eidx search "travel receipt" --source-kind mail --source-kind notes
eidx search --source-kind messages --kind image
eidx search --source-kind voicememos --after "last month"
```

The MCP `search` tool accepts the same names in `source_kinds`, such as `["mail", "notes"]`. A peer that rejects this filter contributes no Matches and returns a warning.

#### Find messages and email by person

```bash
eidx search --from Alex
eidx search --source-kind messages --with +15550100123
eidx search "emails from Alex about invoices"
eidx search "messages with Sarah about the cabin last month"
```

`--from` requires an actual sender. Apple Messages returns a whole UTC chat day if the person sent a message that day. Other people on that day may have written the matching words. Use `--from me` for outgoing messages. Each attachment matches its own message’s sender.

`--with` includes senders, To and Cc recipients, and silent chat members. Both filters use handles or display names recorded by the app. A name in the body alone never qualifies. Use the full phone number as stored, including any leading `+`.

Without a topic, results appear newest first. MCP accepts `from` and `with` on `search`. After upgrading, run a normal `eidx sync` on each machine to populate these fields. A peer that rejects a people filter contributes no Matches and returns a warning. The opt-in Query log records the filter values you supply.

#### Use a vCard directory for names and nicknames

On macOS or Linux, explicitly register a `.vcf` export or a directory of exports. Adding Mail or Messages alone never reads Contacts.

```bash
eidx source add --kind contacts people.vcf --name people
eidx sync --source people
eidx search "Sarah" --source-kind contacts
eidx search "cabin" --source-kind messages --with Sarah
```

The directory makes names, nicknames, organizations, email addresses and phone numbers searchable. Notes and photos stay out of the Catalog. **Serving this Catalog lets trusted Tailnet peers search the directory** (ADR 0016).

Each machine resolves `--from` and `--with` against its own directory. If several contacts match Sarah, the search includes handles from all of them. Only the original filter goes to peers and the opt-in Query log. After replacing the export, run `eidx sync --source people` to refresh the names without reindexing Mail or Messages. Use `eidx source remove people` to remove the directory and its name associations from the Catalog.

#### Semantic (dense text) search, on by default

Semantic search embeds the text already stored for each **Item** (PDF text, plain text, OCR, transcripts) with a local Ollama model and fuses dense matches into `search`. On the private eval it lifts document recall@10 from 0.40 to 0.95. When nothing clears a confidence floor, `search` still shows the closest **Matches** but marks them as not confident (a stderr note in the CLI, `"confident": false` over MCP), so a likely no-match is flagged while broad requests like "find all beach photos" still return results. On the private eval, confident answers to queries with no real match fall from 1.00 (lexical only) to 0.00. Request phrasing such as "find me all" is ignored, and screenshots and photos stay about even with lexical search. Embedding runs locally (ADR 0012).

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

### 2. Two-Stage Search & Peek

On macOS, [import the optional Raycast extension](./extensions/raycast/README.md) to search a synced Catalog, filter by Source kind, and inspect a Match without opening the Item. Typeahead stays local by default and never writes to the Query log. Visual search and Tailnet peers are separate opt-ins.

```bash
# Compact Matches across text, OCR, visual embeddings, and transcripts
eidx --visual search "quarterly invoice"
eidx --visual search --image ~/Desktop/Screens/sample.png

# Inspect one Segment or Item without dumping the whole file
eidx peek "/abs/path/to/recording.mov#15000-30000" --keyframe --transcript
```

#### Unified local multimodal reranking, on by default

`search` runs a local two-stage MLX reranking pass on Apple Silicon powered by **one unified model** — **`Qwen3-VL-Reranker-2B`** (4-bit MLX, **1.8 GB**, Apache-2.0, fetched via `eidx fetch-rerank-model` or automatically on `eidx sync`):

- **Stage 1 (batched text pass):** Scores the top **10 distinct Items** plus up to three transcript candidates directly through the Qwen3-VL language backbone (batches of 8, zero vision-tower overhead). Text, PDF, transcript, and OCR-rich screenshot slots reorder (`0.90/0.10` blend with fused rank prior; multi-segment videos count once so they cannot crowd out documents).
- **Stage 2 (joint multimodal & visual pass):** Scores visual (`Image` / `Video`) slots inside the top 5 using `max(text_prob, vl_prob)` (`0.70/0.30` blend with rank prior):
  - **Screenshots** (OCR >= 100 chars): joint **`(image + OCR)`** scoring so both visual layout and screen text contribute together.
  - **Video Segments:** joint **`(midpoint frame + transcript/OCR)`** scoring when Stage-1 text is uncertain (`< 0.30`).
  - **Photos:** image-only (`384 px`) scoring. Apple Photos local JPEG previews are read in place without copying, remote `rclone` items are never downloaded, and confident text winners skip Stage 2 automatically.
- **Unified confidence calibration:** Because Stage 1 and Stage 2 share one model and one native probability scale, a single rescue floor (`0.22`) rescues real matches that fell just below pre-rerank cutoffs and a single veto floor (`0.08`) vetoes weak visual-only false positives.

On the private held-out eval, unified `2B-VL` lifts held-out `hit@1` to **0.790** (`R@5 = 0.923`, `R@10 = 0.967`, `MRR@20 = 0.853`; documents `0.815`, screenshots `0.778`, photos `0.759`, audio/video `0.893` on `extra`, `neg_fp = 0.000` on `main`) while replacing the earlier three-model stack (`-2.51 GB` disk/RAM). Any helper failure silently returns the original Matches.

Both stages share the same **1.8 GB `Qwen3-VL-Reranker-2B`** on Apple Silicon with `uv`. Run `eidx fetch-rerank-model` to cache it up front, or let Sync fetch it in the background. Check `rerank_model` in `eidx doctor`. **Search never downloads weights.** It skips reranking if the model is missing.

Use `--no-rerank` or `EIDX_RERANK=0` to turn it off. Point `EIDX_RERANK_MODEL_PATH` at an existing local model directory, or override the helper with `--rerank-helper <PATH>` or `EIDX_RERANK_HELPER`. See [helper setup and caching](helpers/rerank/README.md).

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

Each local-only `search` and local `peek` (CLI and MCP), and each `mark`, appends one JSON line to `query_log.jsonl` beside the Catalog (mode 0600): your query text, filters, flags, and result **ids**. It never holds snippets, OCR, transcripts, file contents, or paths, and nothing leaves your Mac (ADR 0015). `evals/hillclimb/from_query_log.py` turns it into real known-item queries, preferring your marks over peeks; see `evals/hillclimb/README.md`.

With the log on, local-only `eidx search` numbers its results and hints at `eidx mark`: run `eidx mark 3` if the third Match was the right one, or `eidx mark none` if nothing was. The mark records the number and the Match's ids, never your query text or paths. An MCP server started with the log on also lists a `mark` tool, so an Agent can record the same thing when you tell it a result was right or wrong; without the log the tool is not listed.

### 3. Calibrated Clef Triage

```bash
# Score screenshots with a local Decision model (clef-flash default, or clef 27B)
eidx --clef-model clef triage --source screens --all \
  --question is_throwaway_clutter --kind noul --expect yes --min-confidence 0.85 \
  --instructions "Is this temporary throwaway clutter?"

# Later, filter search by the stored Decision
eidx search --decision is_throwaway_clutter=yes --min-confidence 0.85 --source screens
```

### 4. Filter by Media Facts, Dates & Offline Places

Every Sync records each Item's width, height, duration, whether it has sound, format, capture date, GPS coordinates, and offline place names (read locally in pure Rust from Apple Photos reverse-geocoded places & moment titles, JPEG/TIFF EXIF, and `ffprobe` video tags — zero cloud geocoding). Filter any search by them, use natural-language date/place phrasing directly in your query, or list Items by them alone (newest first):

```bash
eidx search --kind video --has-audio=false              # videos without sound
eidx search "conference talk" --kind video --has-audio  # narrow a query
eidx search --kind image --min-width 400 --min-height 400 --format jpeg,png,gif

# Explicit or natural-language dates and offline places
eidx --visual search "coastal lighthouse" --after 2025-03-01 --place "Oregon Coast"
eidx --visual search --after "March 2025" --before "April 2025" --kind image
eidx --visual search "photos from last month"
```

A fact Everyindex could not check is unknown and matches no filter (when capture date is unavailable, `--after`/`--before` falls back to file modification time). For example, the sound of an Apple Photos video whose original is only in iCloud is unknown, because Everyindex never downloads it. MCP `search` takes the same filters (`kinds`, `has_audio`, `formats`, `min_width`, `min_height`, `after`, `before`, `place`), and `peek` shows the stored facts under `media`.

`eidx triage` stores its **Decisions** in the **Catalog** (pass `--no-persist` to skip). It reports what to look at; it never touches the files themselves.

---

## Search across your Tailnet

Text, filter and reference-image searches run locally and on enabled Mac and Linux peers in parallel over Tailscale. Your machine embeds the query once. Each peer searches its own Catalog with SQLite and sqlite-vec, skipping missing or incompatible embeddings. Serving searches requires neither MLX nor Ollama. Remote Matches carry the peer name. If a machine is asleep, you get a warning and the other results. Each machine keeps its own Catalog. No cloud index or file replication is required.

After a local Sync, connect Tailscale and install the peer on the machine you want to search. The command prints the path to a new private token file. Transfer its contents securely to the laptop, set `DESK_TOKEN` there, and replace the example IP with the desk machine’s Tailscale address.

```bash
# On the desk machine, after a local Sync
eidx peer service install --name desk --generate-token
eidx peer service status

# On the laptop
eidx peer add desk http://100.90.80.70:7742 --token-env DESK_TOKEN
eidx peer list
eidx peer status --json
eidx search "workshop" --json
eidx search "workshop" --peer desk
eidx --visual search "red bicycle"
eidx --visual search --image ./sample.jpg --peer desk
# Paste a locator returned by search, keeping both slashes before an absolute path
eidx peek 'peer://desk//demo/workshop.mov#0-15000' --keyframe --transcript
eidx search "workshop" --local-only
eidx peer remove desk
```

The service starts at login via macOS launchd or Linux systemd (user unit). For a headless Linux box that should serve before login, enable lingering with `loginctl enable-linger "$USER"` if permitted. Use `eidx peer service print` to preview, `install --no-load` to write only, or `eidx peer service uninstall` to stop and remove it. Uninstall leaves the Catalog and token intact.

The default `peer.token` sits beside the Catalog (mode 0600). Reinstall without `--generate-token` to reuse it, use `--token-file <PATH>` for a different file, or rotate with `--generate-token --force` and update callers. Only an explicit loopback bind permits a service with `--no-auth`. For foreground use, run `eidx peer serve --token-file <PATH>`. `eidx doctor` checks local app permissions, Tailscale, enabled peer count and the default service file. `eidx peer status` probes peers.

Use `--peer desk` to search only that machine or `--local-only` to skip peers. Pass the exact `peer://<name>/<locator>` from a Match to Peek, including any `#start-end` suffix. Only that peer returns the bounded excerpt, keyframe, or transcript.

Federated CLI JSON contains `matches`, `confident` and, when needed, `peer_warnings`. Local-only searches keep their original JSON array. MCP accepts `local_only` and `peer` on `search` and the same locators on `peek`. MCP `image_path` and `image_item_id` refer to local images. Triage stays local. Older v0.3.0 peers can answer lexical searches. They return a warning for reference-image requests. Set `EIDX_LOCAL_ONLY=1` to keep retrieval local or `EIDX_PEER_TIMEOUT_MS` to change the 2,500 ms request timeout.

When the local reranker is available, it ranks results across machines together, even for `--peer`. Use `--no-rerank`, `EIDX_RERANK=0` or MCP `rerank: false` to skip this pass. Use `--no-semantic` to disable semantic query embeddings.

**Privacy boundary.** Registered peers receive text, filters and optional semantic or visual query embeddings. A reference image’s bytes and path stay on the caller. Reranking can bring back up to 2,000 characters of evidence per Match and fetch 384 px JPEG previews for up to five visual slots. It skips rclone previews. Authorized callers can search the entire served Catalog and page through excerpts. Restrict Tailnet access. HTTP relies on the Tailnet for encryption. The server detects its address with `tailscale ip -4` or accepts `--bind <ip>:7742`. Prefer `--token-file` or environment variables to command-line secrets. Client `--token` stores a secret in `peers.json` (mode 0600) beside the Catalog. See [ADR 0016](docs/adr/0016-federated-tailnet-peer-search.md) for limits and trust assumptions.

## Always-On Background Sync (`watch` & macOS `launchd`)

Keep the local **Catalog** automatically fresh as new screenshots, PDFs, or recordings land:

```bash
# Foreground, event-driven: FSEvents syncs only the changed Source ~2 s after a change,
# with a full fallback pass every 5 min (covers Mac apps, Apple Photos and rclone). Clipstral stays warm.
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
- [`docs/adr/README.md`](./docs/adr/README.md) — Index of Architectural Decision Records (ADRs 0001–0016)
- [`docs/agents/`](./docs/agents/) — Local markdown issue tracker, triage labels, and domain doc conventions
- [`docs/cloud-smoke-checks.md`](./docs/cloud-smoke-checks.md) — Manual smoke-check checklist for live cloud **Connectors**
- [`evals/README.md`](./evals/README.md) — Synthetic and private **Eval corpus** workflow
- [`evals/hillclimb/README.md`](./evals/hillclimb/README.md) — Search-quality **Hill climb** on your own Catalog: query generation, **Ledgers**, and the aggregate-only baseline gate
- [`.scratch/`](./.scratch/) — Feature specs, wayfinder maps, and vertical-slice tickets

## Privacy Boundary

Each machine keeps its **Catalog** and **Interpreters** local. If you enable [Tailnet peers](#search-across-your-tailnet), they receive text, filters and optional query embeddings and can return Matches, bounded passages and previews. Source **Items** are indexed in place, never modified, and never uploaded during indexing. Connecting a non-private cloud LLM as an **Agent** sends the data returned by MCP tools (`search` **Matches**, `peek` excerpts, keyframes, transcripts, and **Decisions**, and `triage` **Matches** and **Decisions**) off-host to that provider, so prefer local models or a privacy-preserving provider.

The opt-in **Query log** (`--query-log` or `EIDX_QUERY_LOG=1`, ADR 0015) is separate from the optional peer registry. It is off by default, local-only, created with mode 0600 beside the Catalog, and holds only your query text, filters, and result ids (no snippets, contents, or paths). It never leaves your Mac and no MCP tool can read it back (`mark` only appends ids). `eidx doctor` shows whether it is on and its size, and `eidx query-log clear` deletes it.
