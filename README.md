# Everyindex (`eidx`)

**Find it the way you remember it.** Search **13 read-only sources** (Mac folders, cloud drives, Apple apps, and [Executor](docs/executor.md) apps like Google Drive, Gmail, Google Calendar, GitHub, and Linear) on one machine or across trusted Macs and Linux machines on your private Tailscale network.

```bash
eidx search "meetings with Sarah last week"
eidx search "in my reminders about taxes"
```

In **v0.9.0**, Everyindex completes its cross-platform local HTTP model suite and expands pure-Rust document indexing across macOS and Linux: **local HTTP visual embeddings** (`--visual-url`) and **local HTTP speech-to-text** (`--speech-url`) join text embeddings and reranking so Linux and Intel/Apple Silicon Macs can plug in any loopback OpenAI-compatible or `whisper.cpp` server, while pure-Rust Interpreters now read **OpenDocument** (`.odt`, `.ods`, `.odp`) and **saved web pages and archives** (`.html`/`.htm`, `.mhtml`/`.mht`, Safari `.webarchive`) directly in place.

On a Mac, connect Calendar and Reminders through EventKit, Mail through Apple Mail or Thunderbird, and live Contacts through Contacts.framework. On macOS or Linux, use Thunderbird, Maildir, `.mbox`, `.ics`, and `.vcf` stores, plus pure-Rust `.docx`, `.xlsx`, `.pptx`, `.odt`, `.ods`, `.odp`, `.pages`, `.numbers`, `.key`, `.epub`, `.rtf`, `.html`/`.htm`, `.mhtml`/`.mht`, and Safari `.webarchive` Interpreters, scanned-PDF OCR fallback (`tesseract` on Linux, Apple Vision on macOS), and multi-profile discovery across **11 browsers**. Each Source is a separate opt-in.

[Warm local MLX searches](#warm-local-helpers) measured **17.8 ms** for visual search and **34.0 ms** with reranking on Apple Silicon. To find other machines, run [`eidx peer discover`](#search-across-your-tailnet) or choose them in `eidx setup`.

[![Everyindex v0.9.0 product walkthrough. Open the 7-guide portal and video chapters.](guides/video/out/poster.png)](https://github.com/AustinKelsay/everyindex/releases/download/v0.9.1/everyindex-explainer.mp4)

[Watch the film (MP4)](https://github.com/AustinKelsay/everyindex/releases/download/v0.9.1/everyindex-explainer.mp4) · [Download the guides (PDF)](https://github.com/AustinKelsay/everyindex/releases/download/v0.9.1/everyindex-guides.pdf) · [7-Guide Portal (`guides/index.html`)](./guides/index.html) · [Guides Markdown](./guides/README.md) · [Product walkthrough & chapters](./guides/README.md#walkthrough-video) · [Contact sheet](./guides/video/out/contact-sheet.png) · [Eval Report](./evals/report.md)

## Quick Start

### Install on macOS or Linux

Prebuilt releases support **macOS on Apple Silicon** and **glibc Linux on x86_64 or arm64**. The installer verifies the checksum and installs `eidx` and shell completions under `~/.local`. On Linux, install `tesseract-ocr` for local image, slide, attachment, and scanned-PDF OCR (macOS uses built-in Apple Vision OCR and optional Apple Silicon MLX helpers).

```bash
curl -fsSL https://raw.githubusercontent.com/AustinKelsay/everyindex/main/install.sh | bash
export PATH="$HOME/.local/bin:$PATH"
```

For media, PDF, and Linux OCR tools, use `brew install ffmpeg poppler uv` on macOS, `sudo apt install ffmpeg poppler-utils tesseract-ocr` on Debian or Ubuntu, or `sudo dnf install ffmpeg poppler-utils tesseract` on Fedora with FFmpeg available.

On macOS, Homebrew can also install Everyindex and its dependencies together.

```bash
brew tap AustinKelsay/everyindex https://github.com/AustinKelsay/everyindex
brew install eidx
```

### Guided setup

```bash
eidx setup --dry-run --json
eidx setup
eidx status
```

Choose your Sources and select Sync in the wizard, then try a phrase from a file or message. All choices start unchecked. Review the plan before confirming. Enter `:q` at any prompt to cancel. Rerun setup to keep existing registrations and resume after a failed step.

`eidx setup --dry-run` shows local readiness without prompts, writes, or network checks. Neither dry-run format runs Tailscale or includes machine names, addresses, peer registrations, Source names, roots, or credentials. Add `--json` for a script-friendly report. For scripted changes use `eidx source add`, `eidx sync`, and `eidx peer service install`. `eidx mcp config` prints a snippet and the Privacy boundary notice without editing client files.

Setup also offers background Sync (`launchd` on macOS and `systemd --user` on Linux). On macOS, terminal access to protected stores does not establish Full Disk Access for the installed `eidx` binary. The optional Tailnet peer service uses `launchd` on macOS and `systemd --user` on Linux. It serves every searchable Source, including Contacts, Calendar and Reminders, to trusted peers.

**Upgrading an existing Catalog?** The first writable open upgrades to **schema v9**. It clears cached content for stale folder Items and removes recognized session storage from ordinary file results. Source files and the Tailnet peer protocol stay unchanged. Update every Sync process that writes this Catalog. Run `eidx source protect --check PATH` for a read-only inspection before upgrade.

If upgrading from v0.8.0, existing tree Sources also index newly supported `.odt`, `.ods`, `.odp`, `.html`/`.htm`, `.mhtml`/`.mht`, and `.webarchive` files on the next `eidx sync`. Check local tools and HTTP model endpoints with `eidx doctor`.

### Quick search in Raycast

On macOS, [import the optional extension](./extensions/raycast/README.md) and run **Search Everyindex**. Type a phrase or inline filters (`from:Sarah`, `with:Alex`, `after:"last week"`, `before:2025-04-01`, `format:docx`, `kind:pdf`), narrow by Source kind, and press **Return** to inspect a short excerpt or transcript. **⌘C** copies the complete locator, **⌘⇧U** copies verified Browser or Mail URLs, and **⌘⇧T** copies Segment timestamps.

Active Mail message Peeks with verified Catalog v7 `message_id` provenance expose **Open in Mail** (`message://%3C...%3E`) even on truncated previews, complete Browser Peeks verify URLs against the locator digest, and local macOS app actions open Calendar, Reminders, Notes, Messages, and Photos. All deep links are suppressed for remote peer Matches. **Semantic Search**, **Warm MLX Reranking**, **Visual Search**, and **Tailnet Peers** are separate opt-in preferences; query logging stays off (`EIDX_QUERY_LOG=0`). In a [synthetic Raycast test](./extensions/raycast/test/e2e.test.mjs) on a Mac, the median warm local search took **~10 ms** over ten CLI runs, excluding typing delay.

## How It Works

Each machine keeps a SQLite **Catalog** (FTS5 and sqlite-vec) of where **Items** live and what they contain. Everyindex never moves, edits or deletes a Source file.

| Layer | What it does |
| --- | --- |
| **12 read-only Sources** | Local folders, iCloud Drive, Apple Photos, Apple Notes, Apple Voice Memos, Browser (Ardia, Safari, Arc, Dia, Chrome, Brave, Edge, Vivaldi, Chromium, Firefox, and Zen across macOS and Linux), Apple Messages (iMessage and SMS), Mail (Apple Mail `.eml`/`.emlx`, Thunderbird profiles, Maildir / Maildir++, and streaming `.mbox` exports across macOS and Linux), Contacts (live macOS or `.vcf`), Apple Calendar (live macOS or `.ics` events), Apple Reminders (live macOS or `.ics` tasks) and `rclone` remotes such as Google Drive. |
| **[Markdown and Obsidian](#markdown-and-obsidian-vaults)** | Sync extracts titles, aliases, tags, headings and wiki-links from Markdown in indexed folders. A vault needs no separate Connector. |
| **Interpreters** | Built-in Rust Interpreters read `.docx`, `.xlsx`, `.pptx`, `.odt`, `.ods`, `.odp`, `.pages`, `.numbers`, `.key`, `.epub`, `.rtf`, `.html`/`.htm`, `.mhtml`/`.mht`, and Safari `.webarchive` documents. Apple Vision (macOS) and bounded Tesseract CLI (Linux, or opt-in on macOS via `--tesseract-bin`) OCR screenshots, photos, video slides, attachments, and scanned PDFs (`pdftoppm` fallback when `pdftotext` returns empty text). Whisper or local HTTP speech servers transcribe speech and Clipstral MLX or local HTTP visual servers embed images and video Segments. Sync caches completed work. |
| **[Tailnet peers](#search-across-your-tailnet)** | A persistent service on macOS or Linux answers queries against its own Catalog. Remote Matches identify the machine. |
| **Search and Peek** | Search combines text, semantic and visual Matches. Use local HTTP text reranking on any platform or the 1.8 GB multimodal model on Apple Silicon. Peek returns a bounded excerpt, transcript or keyframe. |
| **Triage** | Clef (via Ollama) or any local HTTP chat/System One server (`--triage-url`) answers yes/no, choice or score questions. Decisions stay in the Catalog. |

## Build from Source (macOS Apple Silicon)

```bash
# 1. Install local media, PDF, and Python helper tools
brew install ffmpeg poppler uv

# 2. Build release binaries (`eidx` leans fast without `eval`; add `--features eval` for `eidx-eval`)
cargo build --release --features eval --bin eidx --bin eidx-eval

# 3. Symlink onto PATH (optional, Clipstral helper resolves automatically through symlinks)
mkdir -p ~/.local/bin
ln -sf "$PWD/target/release/eidx" ~/.local/bin/eidx
ln -sf "$PWD/target/release/eidx-eval" ~/.local/bin/eidx-eval

# 4. Verify local tools, permissions, helper lockfile, and optional Ollama/Whisper models
eidx doctor
```

Optional local models:
- **Speech transcription:** `brew install whisper-cpp` + download a Whisper GGML model (e.g. `ggml-large-v3-turbo-q5_0.bin`) and pass `--whisper-model`, or use a [local HTTP speech server](#local-http-models-on-linux-and-macos) (`--speech-url`).
- **Semantic search (on by default):** Ollama with `ollama pull qwen3-embedding:0.6b` or a [local HTTP embedding server](#local-http-models-on-linux-and-macos). Without a model, search stays lexical + visual.
- **Decision triage:** Ollama with `ollama pull clef-flash` (9B default) or `ollama pull clef` (27B), or a [local HTTP triage server](#local-http-models-on-linux-and-macos) (`--triage-url`).

The default **Catalog** lives at `~/.local/share/everyindex/catalog.sqlite`. Override it with `--catalog <PATH>` or `EIDX_CATALOG`.

## Using Everyindex

### 1. Register Sources & Sync Incrementally

Choose the Sources you want to search. For protected app data, macOS may require **Full Disk Access** for the terminal or app running `eidx` under System Settings → Privacy & Security. Notes, Voice Memos, Messages, and browser history use private temporary SQLite snapshots to avoid locking live app databases. Mail reads Apple Mail `.eml`/`.emlx`, Maildir / Maildir++, Thunderbird profiles, and `.mbox` files directly in place (skipping Thunderbird expunged messages and Maildir `tmp/`). Browser search uses saved titles and URLs without loading pages or reading cookies.

```bash
# Index local folders in place (never copied, never modified)
eidx source add ~/Desktop/Screens --name screens
eidx source add ~/Downloads --name downloads
# Exclude noisy folders or globs per Source (local, icloud-drive, rclone);
# `node_modules`, `__pycache__`, `CACHEDIR.TAG` caches (e.g. Cargo `target/`), and `.eidxignore` files are honored automatically
eidx source add ~/Projects --name projects --exclude 'dist/' --exclude '*.log'
eidx source exclude projects --add 'tmp/**' --remove '*.log'
# Check and then protect a private export across local and iCloud Sources.
# Adding protection drops matching Catalog entries and leaves the files intact.
eidx source protect --check ~/Exports/Sessions
eidx source protect --add ~/Exports/Sessions

# Optional app Sources. Comments show --kind aliases.
eidx source add --kind apple-notes --name notes           # notes
eidx source add --kind apple-voice-memos --name memos     # voicememos
eidx source add --kind browser --name web                 # ardia, safari, arc, dia, chrome, brave, edge, vivaldi, chromium, firefox, zen
eidx source add --kind apple-messages --name messages     # messages, imessage
eidx source add --kind apple-mail --name mail             # mail, thunderbird, mbox, maildir

# Cross-platform Mail, Contacts, Calendar, and Reminders on macOS or Linux.
eidx source add --kind thunderbird                        # auto-discovers default Thunderbird profile
eidx source add --kind mbox ~/Exports/Takeout.mbox --name takeout
eidx source add --kind maildir ~/Maildir --name maildir
eidx source add --kind contacts ~/Documents/people.vcf --name people
eidx source add --kind calendar ~/Documents/events.ics --name schedule
eidx source add --kind reminders ~/Documents/tasks.ics --name tasks

# For live access on macOS, replace the corresponding export command above.
# eidx source add --kind contacts --name people
# eidx source add --kind apple-calendar --name schedule
# eidx source add --kind apple-reminders --name tasks

# Optional libraries and cloud Sources
eidx source add --kind icloud-drive --name icloud-docs
eidx source add --kind apple-photos --name photos
# eidx source add --kind rclone --name gdrive gdrive:
eidx source list
# Remove a Source from the Catalog later without touching files on disk:
# eidx source remove downloads

# Basic Sync on macOS or Linux
eidx sync

# Optional visual and speech indexing on Apple Silicon
eidx --visual \
  --whisper-model ~/.local/share/everyindex/models/ggml-large-v3-turbo-q5_0.bin \
  sync
```

iCloud Drive skips evicted files and Apple Photos uses local previews. `--kind browser` selects the first detected local profile (Ardia, then Safari, then other installed browsers), while browser-specific aliases such as `--kind chrome`, `--kind firefox`, `--kind zen`, `--kind arc`, or `--kind safari` target that browser's default profile directly. Pass a profile directory as the positional root to pick any secondary profile explicitly.

**Another computer?** Sync its own Sources there, then [register it as a Tailnet peer](#search-across-your-tailnet) with `eidx setup` or `eidx peer discover` followed by `eidx peer add`. The peer keeps its own Catalog, so you can skip adding its folders on this machine.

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

#### Markdown and Obsidian vaults

Register a vault as a folder. If a Source already includes it, just run Sync. Everyindex reads locally available `.md` and `.markdown` files automatically. It indexes flat YAML frontmatter titles, aliases and tags, plus headings, inline tags and `[[wiki-links]]`. It never follows links or embeds.

```bash
eidx source add ~/Documents/Vault --name vault
eidx sync --source vault
eidx search "Pine Hideaway" --source vault
eidx search "Red Bridge" --source vault
eidx peek ~/Documents/Vault/trip.md
```

In the [guide example](./guide/annotated/13-markdown.png), both searches find `trip.md`. “Pine Hideaway” is an alias and `[[Red Bridge]]` appears in the directions. Peek shows the original text first, followed by the extracted fields. Unsupported frontmatter leaves the plain text searchable.

#### Search within an app

Use an app name in the query to narrow the search. “Recent emails” lists the newest first across enabled machines. “Recent emails about the cabin” ranks by topic.

```bash
eidx search "in my emails about the cabin"
eidx search "voice memo from yesterday"
eidx search "recent emails"
```

`--source-kind` searches every registered **Source** of that kind. Repeat it to include several kinds. Add `--source` to narrow the search to one registered name. Media, date and Decision filters still apply.

```bash
eidx search "travel receipt" --source-kind mail --source-kind notes
eidx search --source-kind messages --kind image
eidx search --source-kind voicememos --after "last month"
```

The MCP `search` tool accepts the same names in `source_kinds`, such as `["mail", "notes"]`. A peer that rejects this filter contributes no Matches and returns a warning.

#### Optionally include agent sessions

If you also use [Distill](docs/distill.md), search your files and archived conversations together. Distill handles the session search, masking and access checks. The integration stores no transcript in the Catalog. New passage links survive later messages in the conversation. Both projects work independently.

Local and iCloud folders skip recognized session storage. Before enabling sessions, [check custom paths and exported copies](docs/distill.md#keep-transcripts-out-of-ordinary-file-results) in every Catalog. A regular document can contain a copied transcript.

```sh
# For the Owner in a private terminal
eidx --distill-provider local search --local-only "sqlite"
eidx --distill-provider local search --source-kind distill "sqlite"
eidx --distill-provider local peek '<complete distill://v1/… locator>'
```

Use `--no-distill` for file-only retrieval. For an Agent, bind its actual provider and model to the MCP server. Keep raw logs and the archive outside ordinary folder Sync. The [session search guide](docs/distill.md) covers exclusions, reader setup and removal.

#### Find messages and email by person

```bash
eidx search --from Alex
eidx search --source-kind messages --with +15550100123
eidx search "emails from Alex about invoices"
eidx search "messages with Sarah about the cabin last month"
```

`--from` requires an actual sender. Apple Messages returns a whole UTC chat day if the person sent a message that day. Other people on that day may have written the matching words. Use `--from me` for outgoing messages. Each attachment matches its own message’s sender.

`--with` includes senders, To and Cc recipients, and silent chat members. Both filters use handles or display names recorded by the app. A name in the body alone never qualifies. Use the full phone number as stored, including any leading `+`.

Without a topic, results appear newest first. MCP accepts `from` and `with` on `search`. A peer that rejects a people filter contributes no Matches and returns a warning. The opt-in Query log records the filter values you supply.

#### Search Calendar events

Choose **Calendar (.ics file or directory)** in Setup on macOS or Linux, or **Apple Calendar (live macOS)** on a Mac. Both start unchecked. The CLI accepts `calendar`, `apple-calendar`, `apple_calendar` and `ics`.

```bash
# Register an export, or use a directory containing .ics files
eidx source add --kind calendar ~/Documents/events.ics --name schedule
# Alternatively, omit the path on macOS for live access
# eidx source add --kind apple-calendar --name schedule

eidx sync --source schedule
eidx search "meetings with Sarah last week"
eidx search "in my calendar about dentist"
eidx search "recent meetings"
eidx search --source-kind calendar --from Alex --place Portland
```

For live access, check `eidx doctor` or `eidx setup --dry-run`. Both check permission without reading events. Sync needs **Full Access** under **System Settings → Privacy & Security → Calendars** for the calling app. Write Only cannot read events. The CLI never prompts. If the app is absent or restricted, use an export. A launchd job can have different permissions.

Live Sync covers the past five years and next two years, including recurring occurrences. Exports include each explicit event and recurrence exception. Everyindex skips cancelled events and leaves recurrence rules unexpanded in exports. Refresh the export and run Sync again to pick up changes. See [ADR 0018](docs/adr/0018-calendar-eventkit-ics.md) for time zone and recurrence details.

Dates use event start time. Listings show the latest starts first, including future events. Use `--from` for the organizer, `--with` for organizers or attendees, and `--place` for the location. An optional Contacts Source resolves names and nicknames on each machine. Raycast offers **Calendar** in the Source dropdown.

**Serving this Catalog lets trusted Tailnet peers search event details**, including titles, times, locations, notes, URLs and participants. A failed live Sync leaves previously indexed events searchable. Run `eidx source remove schedule` to clear those entries without changing the original calendar.

#### Search Reminders

Choose **Reminders (.ics file or directory)** on macOS or Linux, or **Apple Reminders (live macOS)** on a Mac. Both start unchecked. Calendar and Reminders are separate opt-ins. The CLI accepts `reminders`, `apple-reminders`, `apple_reminders` and `vtodo`. Raycast offers **Reminders** in its Source dropdown.

```sh
# Choose one registration for tasks
eidx source add --kind reminders ~/Documents/tasks.ics --name tasks
# eidx source add --kind apple-reminders --name tasks
eidx sync --source tasks
eidx search "in my reminders about taxes"
eidx search "my reminders from yesterday"
eidx search "latest reminders"
eidx search --source-kind reminders --after 2026-01-01 --before 2027-01-01
```

For live Sync, the calling app needs **Full Access** under **System Settings → Privacy & Security → Reminders**. `eidx doctor` and `eidx setup --dry-run` check status without prompting or reading tasks. A launchd job can have different permissions. If access is unavailable, use an export containing `VTODO` entries. Use a separate root for Calendar events.

Search uses the due date, falling back to completion time. Listings show the latest dates first, including future due dates. Exports skip cancelled tasks and alarms. Refresh the export and run Sync again to pick up changes. See [ADR 0019](docs/adr/0019-reminders-eventkit-vtodo.md) for date and identity rules.

**Serving this Catalog lets trusted Tailnet peers search reminder titles, lists, categories, status, priorities, dates, notes and URLs.** Failed live Syncs leave previously indexed reminders searchable. Run `eidx source remove tasks` to clear them from the Catalog without changing any reminders.

#### Find Mail, Messages and Calendar events by contact name or nickname

Adding Mail, Messages or Calendar alone never reads Contacts. Choose a directory in `eidx setup` or register one explicitly. Both choices start unchecked.

- For **live macOS Contacts**, run `eidx source add --kind contacts --name people` without a path. The alias `--kind apple-contacts` works too. Each Sync reads the contacts macOS makes available to the calling app.
- For a **vCard export on macOS or Linux**, run `eidx source add --kind contacts people.vcf --name people` with a file or a directory of exports. Replace the export when it changes. Linux requires a path.

Run `eidx doctor` or `eidx setup --dry-run` to check live access without reading any contacts. For `authorized` or `limited` access, Sync indexes the permitted cards. Otherwise, check **System Settings → Privacy & Security → Contacts** for the app running `eidx`. The CLI never requests permission. If the app is absent or restricted, use an export. Contacts permission is separate from Full Disk Access and can differ for a background launchd job.

```bash
eidx sync --source people
eidx search "Sarah" --source-kind contacts
eidx search "cabin" --source-kind messages --with Sarah
```

The directory makes names, nicknames, organizations, email addresses and phone numbers searchable. Notes and photos stay out of the Catalog. **Serving this Catalog lets trusted Tailnet peers search the directory** (ADR 0016).

Each machine resolves `--from` and `--with` against its own directory. If several contacts match Sarah, the search includes handles from all of them. Only the original filter goes to peers and the opt-in Query log. After a rename or deletion, run `eidx sync --source people` to refresh names without reindexing Mail, Messages or Calendar. A failed Sync leaves the previous directory searchable. Use `eidx source remove people` to remove the directory and its name associations from the Catalog.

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

#### Local HTTP models on Linux and macOS

You can use any of these servers independently. Start trusted on-host servers, then set the URLs and the model names they serve. Embedding models must return 1,024 numbers per input.

```sh
export EIDX_SEMANTIC_URL=http://127.0.0.1:8080/v1/embeddings
export EIDX_SEMANTIC_MODEL=Qwen/Qwen3-Embedding-0.6B
export EIDX_RERANK_URL=http://127.0.0.1:8081/v1/rerank
export EIDX_RERANK_MODEL=local-reranker
export EIDX_VISUAL_URL=http://127.0.0.1:8082/v1/embeddings
export EIDX_VISUAL_MODEL=local-vision-embed
export EIDX_SPEECH_URL=http://127.0.0.1:8083/v1/audio/transcriptions
export EIDX_SPEECH_MODEL=whisper-1
export EIDX_TRIAGE_URL=http://127.0.0.1:8084/v1/chat/completions
export EIDX_TRIAGE_MODEL=qwen2.5-vl-7b
eidx doctor
eidx sync
eidx search "that letter about the overdue bill"
```

`--semantic-url` selects OpenAI-compatible text embeddings, `--rerank-url` selects text-only reranking (skipping MLX downloads), `--visual-url` selects multimodal visual embeddings for photos and video frames (skipping the Apple Silicon MLX helper), `--speech-url` selects OpenAI-compatible speech-to-text transcription (e.g. `whisper.cpp` `whisper-server` at `/inference` or `faster-whisper-server` at `/v1/audio/transcriptions`; bounded to 64 MiB WAV payloads, ~34 minutes at 16 kHz mono), and `--triage-url` selects OpenAI-compatible JSON-mode chat completions (or loopback `/v1/systemone`) for `eidx triage` and MCP triage (skipping Ollama Clef checks). Bare origins use the paths above. For Hugging Face TEI, use `/rerank` to send `texts` and omit `--rerank-model` if the server already knows the model; other rerank paths send `documents`. All five URLs require HTTP(S) on `localhost`, `127.0.0.1` or `[::1]`. The servers receive private text, bounded images, and WAV audio, so keep inference and logs local. See [ADR 0027](docs/adr/0027-cross-platform-http-rerank-and-embeddings.md), [ADR 0030](docs/adr/0030-cross-platform-http-visual-embeddings.md), [ADR 0032](docs/adr/0032-cross-platform-http-speech-transcription.md), and [ADR 0033](docs/adr/0033-cross-platform-http-triage-decisions.md) for response formats and timeouts.

### Authenticated oMLX on the same Mac

Use the model IDs served by your local oMLX instance. Text embeddings must have 1,024 dimensions. For example, with Qwen3 Embedding and a chat model that can answer in JSON, run the following commands.

```sh
eidx config set semantic_model Qwen3-Embedding-0.6B-8bit
eidx config set semantic_url 'http://127.0.0.1:8000/v1/embeddings?auth=omlx'
eidx config set triage_model gemma-4-E4B-it-MLX-8bit
eidx config set triage_url 'http://127.0.0.1:8000/v1/chat/completions?auth=omlx'
eidx doctor
```

The exact query `?auth=omlx` opts in to local authentication. Everyindex strips it before sending the request. It reads the bearer key from `~/.omlx/settings.json` at request time. The configured oMLX host must be `127.0.0.1`, the port must match, and the route must be the standard embeddings or chat completions route. The client skips the request if the settings are missing or incompatible. Keep keys out of URLs, CLI arguments and the Everyindex configuration.

When changing embedding models, use a distinct model ID. The next normal Sync can then identify which vectors need refreshing. A cold model can take longer than the two-second Doctor probe. Repeat the check after a local request has loaded the model.

### 2. Two-Stage Search & Peek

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
deadline. The first search after the helper starts loads the weights, so it and any concurrent
search can take a few seconds.
The Sync download has a 10-minute deadline, and a failure shows up as one `note:` line with the
helper's last stderr lines in the LaunchAgent log. The LaunchAgent copies `HF_HOME`,
`HF_HUB_CACHE` and `EIDX_RERANK_MODEL_PATH` from the shell that ran `eidx launchd install`, so it
downloads into the cache your searches check; reinstall it after changing them. A partial download
counts as missing until `eidx fetch-rerank-model` (or the next Sync) completes it.

#### Warm local helpers

On Apple Silicon, the bundled Clipstral and Qwen3-VL-Reranker helpers start on demand.
Reusing a loaded model over an owner-only Unix socket made warm searches **34× to 46× faster**
than starting a fresh helper per search in the v0.5.0 benchmarks. Visual search took **17.8 ms**
and reranked search took **34.0 ms**. The first search still needs to load the model.

CLI, Raycast and MCP searches can reuse the same loaded model. Each helper
handles one request at a time and releases its memory after **five idle minutes**.
Sync can download Clipstral weights, so it uses a separate process from offline
search. Different models and presets also use separate processes.

```sh
eidx helper status          # show kind, PID, model, idle timeout and readiness
eidx helper status --json
eidx helper stop            # stop all warm helpers in the current runtime directory
```

These commands work without a Catalog and never start a model. Set
`EIDX_WARM_HELPER=0` to use a direct subprocess for each CLI invocation. Custom
NDJSON commands (`EIDX_CLIPSTRAL_CMD` and `EIDX_RERANK_CMD`) use direct pipes
by default. Set `EIDX_WARM_HELPER=1` or provide `EIDX_HELPER_DIR` to opt them
into the socket protocol. A custom command must support `--socket PATH`.
The helpers also accept `--idle-timeout SECONDS` in socket mode.

Sockets are private to your account. They live in `$XDG_RUNTIME_DIR/eidx` when
that path is short enough, otherwise in `/tmp/eidx-<uid>`. For a separate set
of helpers, set `EIDX_HELPER_DIR` to a short absolute path. The directory must
be owned by you, have mode `0700`, and be a real directory. If missing, it is
created on first use. If warm startup is unavailable, searches can still use pipes.

#### Opt-in query log

Off by default. To build future evals from your real searches, turn on a local log:

```bash
export EIDX_QUERY_LOG=1          # or pass --query-log; `eidx mcp setup --query-log` forwards it to the MCP server
eidx doctor                      # shows whether it is on and its size
# eidx query-log clear           # delete the log when finished
```

Each local-only `search` and local `peek` (CLI and MCP), and each `mark`, appends one JSON line to `query_log.jsonl` beside the Catalog (mode 0600): your query text, filters, flags, and result **ids**. It never holds snippets, OCR, transcripts, file contents, or paths, and stays on the machine that recorded it (ADR 0015).

[Replay real searches in the hill climb](./evals/hillclimb/README.md#8-real-queries-from-the-query-log) with `evals/hillclimb/from_query_log.py` and `run_eval.py`. Replay preserves Source names and kinds, sender and participant filters, media and date bounds, and Decisions. Marks take precedence over inferred targets from Peek. Evaluation runs locally with peer access and logging disabled. Keep query files and Scorecards outside the repository.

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

Query local and remote Catalogs in parallel over Tailscale. Semantic text, visual and reference-image searches use compatible embeddings. Requests without a topic, such as `recent emails`, merge by date. For ranked queries, a caller with a local Reranker can rerank local and remote Matches together.

Your machine embeds the query once. Each peer searches its own Catalog with SQLite and sqlite-vec, skipping missing or incompatible embeddings. Serving searches requires neither MLX nor Ollama. Remote Matches carry the peer name. If a machine is asleep, you get a warning and the other results.

After a local Sync, connect Tailscale and install the peer on the machine you want to search. The command prints the path to a new private token file. Transfer its contents securely to the laptop and set a dedicated environment variable there, such as `DESK_TOKEN`.

**To connect interactively**, run `eidx setup` on the laptop and choose to connect to other Tailnet machines. Serving the laptop’s own Catalog is a separate choice. Select each online machine by number or enter `m` for a manual URL, including when the Tailscale CLI is unavailable. Supply only the environment variable **name**. Press Enter to finish picking machines and review the exact additions to `peers.json` before confirming. Existing peers, including disabled ones, are kept.

**To connect from the CLI**, run `eidx peer discover --online-only` on the laptop. Use the printed `peer add` command for the machine you trust. You can keep the suggested variable name (for example, `EIDX_PEER_DESK_TOKEN`) or choose your own. The following example uses the desk machine’s Tailscale IP.

```bash
# On the desk machine, after a local Sync
eidx peer service print --name desk
eidx peer service install --name desk --generate-token
eidx peer service status

# On the laptop
eidx peer discover --online-only
eidx peer add desk http://100.90.80.70:7742 --token-env DESK_TOKEN
eidx peer list
eidx peer status --json
eidx search "recent emails"
eidx search "messages with Sarah about the cabin last month"
eidx search "workshop" --json
eidx search "workshop" --peer desk
eidx --visual search "red bicycle"
eidx --visual search --image ./sample.jpg --peer desk
# Paste a locator returned by search, keeping both slashes before an absolute path
eidx peek 'peer://desk//demo/workshop.mov#0-15000' --keyframe --transcript
eidx search "workshop" --local-only
# To disconnect later: eidx peer remove desk
```

`eidx peer discover` reads local `tailscale status --json` and `peers.json` without contacting peers or opening a Catalog. Its output includes private machine names and addresses. Use `--json` for structured results, `--online-only` to hide offline machines, and `--port 8000` to change the suggested port from 7742. Suggestions prefer MagicDNS when available, then Tailscale IPv4 or bracketed IPv6. Set `EIDX_TAILSCALE_BIN` to select a specific local executable.

**Only `eidx peer discover --check` contacts discovered machines.** It requests `GET /v1/health` on the suggested port for each online machine, including unregistered ones. An enabled registration’s explicit token or token variable is used only for its exact origin. Other probes are anonymous. An `unauthorized` response can mean a healthy service requires a token. Confirm access after registration with `eidx peer status`. Discovery never registers a machine or sends a search.

The service starts at login via macOS `launchd` or Linux `systemd --user`. It serves the existing Catalog. Use Sync or Watch separately to keep it fresh. For a headless Linux box that should serve before login, enable lingering with `loginctl enable-linger "$USER"` if permitted. Use `eidx peer service print` to preview, `install --no-load` to write only, or `eidx peer service uninstall` to stop and remove it. Uninstall leaves the Catalog and token intact.

The default `peer.token` sits beside the Catalog (mode 0600). Reinstall without `--generate-token` to reuse it, use `--token-file <PATH>` for a different file, or rotate with `--generate-token --force` and update callers. Only an explicit loopback bind permits a service with `--no-auth`. For foreground use, run `eidx peer serve --token-file <PATH>`. `eidx doctor` checks local app permissions, Tailscale, enabled peer count and the default service file. `eidx peer status` probes peers.

Use `--peer desk` to search only that machine or `--local-only` to skip peers. Pass the exact `peer://<name>/<locator>` from a Match to Peek, including any `#start-end` suffix. Only that peer returns the bounded excerpt, keyframe, or transcript.

Federated CLI JSON contains `matches`, `confident` and, when needed, `peer_warnings`. Local-only searches keep their original JSON array. MCP accepts `local_only` and `peer` on `search` and the same locators on `peek`. MCP `image_path` and `image_item_id` refer to local images. Triage stays local. Older v0.3.0 peers can answer lexical searches. They return a warning for reference-image requests. Set `EIDX_LOCAL_ONLY=1` to keep retrieval local or `EIDX_PEER_TIMEOUT_MS` to change the 2,500 ms request timeout.

When the local reranker is available, it ranks results across machines together, even for `--peer`. Use `--no-rerank`, `EIDX_RERANK=0` or MCP `rerank: false` to skip this pass. Use `--no-semantic` to disable semantic query embeddings.

**Privacy boundary.** Registered peers receive text, filters and optional semantic or visual query embeddings. A reference image’s bytes and path stay on the caller. Reranking can bring back up to 2,000 characters of evidence per Match and fetch 384 px JPEG previews for up to five visual slots. It skips rclone previews. Authorized callers can search the entire served Catalog and page through excerpts. Restrict Tailnet access. HTTP relies on the Tailnet for encryption. The server detects its address with `tailscale ip -4` or accepts `--bind <ip>:7742`. Prefer `--token-file` or environment variables to command-line secrets. Client `--token` stores a secret in `peers.json` (mode 0600) beside the Catalog. See [ADR 0016](docs/adr/0016-federated-tailnet-peer-search.md) for limits and trust assumptions.

## Always-On Background Sync (`watch`, macOS `launchd` & Linux `systemd`)

Keep the local **Catalog** automatically fresh as new screenshots, PDFs, or recordings land:

```bash
# Foreground, event-driven: FSEvents/inotify syncs only the changed Source ~2 s after a change,
# with a full fallback pass every 5 min (covers Mac apps, Apple Photos and rclone). Clipstral starts on demand.
eidx --visual watch

# Or the old fixed-interval loop
eidx --visual watch --poll --interval-secs 60

# macOS: install a LaunchAgent (WatchPaths + StartInterval + Homebrew PATH)
eidx --visual \
  --whisper-model ~/.local/share/everyindex/models/ggml-large-v3-turbo-q5_0.bin \
  launchd install --interval-secs 300
eidx launchd status
eidx launchd uninstall

# Linux: install a systemd --user oneshot service + monotonic timer (`everyindex-sync.{service,timer}`)
eidx systemd install --interval-secs 300
eidx systemd status
eidx systemd uninstall
```

On macOS, the LaunchAgent label is `com.everyindex.sync` (`~/Library/LaunchAgents/com.everyindex.sync.plist`; preview with `eidx launchd print`). On Linux, `eidx systemd` writes `~/.config/systemd/user/everyindex-sync.{service,timer}` (`Nice=10`, `IOSchedulingClass=idle`, non-overlapping `OnUnitInactiveSec`; preview with `eidx systemd print`). Both share the exact same Interpreter and local HTTP model flag forwarding.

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

### Reading Highlights & Saved Bookmarks (Apple Books, Kindle, Netscape HTML, Raindrop, Pocket, Instapaper — ADR 0037)

Index book highlights, reading notes, and portable bookmark exports read-only on macOS and Linux (with Raycast **Open URL in Browser** automatically enabled for complete exported bookmark Peeks):

```bash
eidx source add --kind apple-books                       # macOS default container (or pass <PATH>)
eidx source add --kind kindle     ~/Kindle/My\ Clippings.txt
eidx source add --kind highlights ~/Exports/AllReading
eidx source add --kind bookmarks  ~/Exports/bookmarks.html
eidx source add --kind raindrop   ~/Exports/raindrop.csv
eidx source add --kind pocket     ~/Exports/pocket.csv
eidx source add --kind instapaper ~/Exports/instapaper.csv
eidx sync
```

Need example data to try everything out? Generate a realistic synthetic seed workspace (Kindle, Apple Books, Netscape/Raindrop/Pocket/Instapaper bookmarks, plus WhatsApp/Telegram/Slack/Signal chats):

```bash
python3 evals/seed_scenarios.py --out /tmp/everyindex-seed
```

### Portable Chat Exports (WhatsApp, Telegram, Slack, Signal — ADR 0036)

Index local exported chat histories read-only on both macOS and Linux — with full `--from`, `--with`, `--after`, `--before`, and local attachment indexing:

```bash
eidx source add --kind whatsapp ~/Exports/WhatsApp-Family
eidx source add --kind telegram ~/Exports/TelegramDesktop
eidx source add --kind slack    ~/Exports/SlackWorkspace
eidx source add --kind signal   ~/Exports/signal_export.json
eidx source add --kind chat     ~/Exports/AllChats   # combined folder
eidx sync
eidx search --source-kind messages --from "Sarah" "harbor"
```

### One Local Config File (`eidx config`, ADR 0035)

Instead of repeating local model URLs, model names, or tool paths across terminals, MCP setups, background Sync, and Raycast, save them once in `~/.config/everyindex/config.toml` (or `$XDG_CONFIG_HOME/everyindex/config.toml`, mode `0600`):

```bash
eidx config set semantic_url http://127.0.0.1:8080
eidx config set rerank_url   http://127.0.0.1:8081
eidx config set visual_url   http://127.0.0.1:8082
eidx config set speech_url   http://127.0.0.1:8083
eidx config set triage_url   http://127.0.0.1:8084
eidx config show
```

Precedence is strictly **CLI flag > `EIDX_*` env var > `config.toml` > built-in default**. Pass `--config <PATH>` (or `EIDX_CONFIG`) to use another file, or `--no-config` (`EIDX_NO_CONFIG=1`) to ignore it. Every URL in `config.toml` is loopback-only, and shell-command hooks and peer tokens stay out of the config file.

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

## Visual Guides & Walkthrough Video

Browse the searchable **[7-Guide Portal](./guides/index.html)** ([Markdown index](./guides/README.md)) and the [55-second film](./guides/index.html#video). Without the local MP4, you can step through all seven chapters as an illustrated tour.

| Artifact | Path | Rebuild Command |
| --- | --- | --- |
| Searchable 7-Guide Portal + 7 Modular Guides | [guides/index.html](./guides/index.html) · [guides/README.md](./guides/README.md) | `node guides/build.mjs` (`--capture` to re-run `eidx`) |
| 16:9 Widescreen Guides PDF (gitignored) | `guides/everyindex-guides.pdf` | `node guides/build.mjs` |
| 1080p Walkthrough Video (gitignored) | `guides/video/out/everyindex-explainer.mp4` | `node guides/video/render.mjs` |
| Video Production Handoff, Poster, Contact Sheet & Chapters | [production.md](./guides/video/production.md) · [poster.png](./guides/video/out/poster.png) · [contact-sheet.png](./guides/video/out/contact-sheet.png) · [chapters.json](./guides/video/out/chapters.json) | `node guides/video/render.mjs` |
| Project Sandwich Contracts | [guides/manifest.json](./guides/manifest.json) · [evals/scorecard.json](./evals/scorecard.json) · [evals/report.md](./evals/report.md) | `node scripts/validate_sandwich.mjs` |

---

## Repository Guide

- [`AGENTS.md`](./AGENTS.md) — Agent entry point, context pointers, invariants, and workflow
- [`GLOSSARY.md`](./GLOSSARY.md) — Canonical domain vocabulary (single context)
- [`docs/architecture.md`](./docs/architecture.md) — Deep-module map (Modules, Interfaces, Seams, Adapters, and test surfaces)
- [`docs/adr/README.md`](./docs/adr/README.md) — Index of Architectural Decision Records (ADRs 0001–0037)
- [`docs/agents/`](./docs/agents/) — Local markdown issue tracker, triage labels, and domain doc conventions
- [`docs/cloud-smoke-checks.md`](./docs/cloud-smoke-checks.md) — Manual smoke-check checklist for live cloud **Connectors**
- [`evals/README.md`](./evals/README.md) — Synthetic and private **Eval corpus** workflow
- [`evals/hillclimb/README.md`](./evals/hillclimb/README.md) — Search-quality **Hill climb** on your own Catalog: query generation, **Ledgers**, and the aggregate-only baseline gate
- [`.scratch/`](./.scratch/) — Feature specs, wayfinder maps, and vertical-slice tickets

## Privacy Boundary

Each machine keeps its **Catalog** and **Interpreters** local. If you enable [Tailnet peers](#search-across-your-tailnet), they receive text, filters and optional query embeddings and can return Matches, bounded passages and previews. Source **Items** are indexed in place, never modified, and never uploaded during indexing. Connecting a non-private cloud LLM as an **Agent** sends the data returned by MCP tools (`search` **Matches**, `peek` excerpts, keyframes, transcripts, and **Decisions**, and `triage` **Matches** and **Decisions**) off-host to that provider, so prefer local models or a privacy-preserving provider.

The opt-in **Query log** (`--query-log` or `EIDX_QUERY_LOG=1`, ADR 0015) is separate from the optional peer registry. It is off by default, local-only, created with mode 0600 beside the Catalog, and holds only your query text, filters, and result ids (no snippets, contents, or paths). It stays on the machine that recorded it and no MCP tool can read it back (`mark` only appends ids). `eidx doctor` shows whether it is on and its size, and `eidx query-log clear` deletes it.
