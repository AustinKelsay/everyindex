# 02. Searching Everything (Hybrid, Media & Raycast)

[All 7 Guides](../README.md) · [Interactive HTML](index.html) · Category: **Retrieval** · `eidx 0.9.0`

Everyindex uses a two-stage retrieval contract: `search` fuses lexical, semantic, and visual Matches into compact snippets, and `peek` inspects one bounded excerpt, transcript window, or keyframe without flooding your terminal or Agent context.

## 1. Fuse words, visual scenes, speech, and look-alike images

![eidx search fuses lexical OCR, PDF text, Clipstral visual similarity, video Segments, Whisper transcripts, and --image look-alike retrieval.](../annotated/05-hybrid-search.png)

`eidx search` runs one `Plan -> Retrieve -> Rank` pipeline combining FTS5 lexical text, dense semantic embeddings (Ollama or `--semantic-url`), Clipstral visual embeddings (`--visual`), and unified multimodal reranking (`Qwen3-VL-Reranker-2B` on Apple Silicon).

Stage 1 scores the top 10 distinct text Items (multi-segment videos count once); Stage 2 refines top-5 visual slots using joint `(image + OCR)` for screenshots, `(frame + transcript)` for video Segments, and `384 px` previews for photos.

- **Visual scenes:** Text-free scene descriptions find photos like `ocean_lighthouse_art.png` via Clipstral.
- **Spoken audio:** Whisper or `--speech-url` transcripts match spoken phrases with millisecond windows.
- **Look-alike:** `--image` ranks `ocean_lighthouse_art.png` closest at score `0.7210`.

```bash
eidx --visual search "canary 503" --limit 4
eidx --visual search "red and white striped lighthouse over dark ocean waves" --limit 2
eidx --visual search "reimbursement ledger approved" --limit 2
eidx --visual search --image ~/Pictures/Art/sunset_mountain_landscape.png --limit 2
```

## 2. Locate a video slide and peek its keyframe + transcript

![Multi-frame OCR matches Aurora Billing Ledger 7742 across video Segments, while eidx peek returns the bounded OCR excerpt, 960x600 Segment 2 keyframe, and transcript.](../annotated/06-bounded-peek.png)

Video Items split into 15-second **Segments**. With `video-ocr-v3`, local OCR scans early, middle, and late frames per Segment and deduplicates repeated lines so slides are matched across the exact 15-second windows where they appear.

`eidx peek <locator> --keyframe` returns the bounded OCR excerpt and one representative JPEG frame (`--keyframe-max-dim` up to 1024 px; `--transcript` returns a timestamped speech window).

- **Captured Segment:** 211 OCR characters and one 36.0 KB keyframe (960×600) at 22500 ms.
- **Bounded output:** Excerpts default to 1,000 chars (`--offset` pages forward); keyframes default to 512 px and clamp at 1,024 px.

```bash
eidx --no-semantic --no-rerank search "ledger 7742" --kind video --limit 2
eidx peek ~/Movies/Recordings/product_demo_clip.mp4#15000-30000 --keyframe --keyframe-max-dim 960
eidx peek ~/"Movies/Recordings/telegram_voice_export.mp4#0-4482" --transcript
```

## 3. Keep Apple Silicon MLX models warm across searches

![Warm MLX helpers on Apple Silicon stay resident over owner-only Unix sockets, achieving 17.8 ms visual search and 34.0 ms reranked search.](../annotated/07-warm-helpers.png)

Clipstral and Qwen3-VL-Reranker stay loaded in owner-only Unix socket helpers (`0700`) shared across CLI, Raycast, and MCP searches, automatically releasing memory after five idle minutes.

Warm searches measured **17.8 ms** (visual) and **34.0 ms** (reranked) on Apple Silicon, **34× to 46× faster** than cold startup.

- **Inspect:** `eidx helper status` prints PID, model, idle timeout, and readiness without starting models.
- **Release:** `eidx helper stop` immediately frees model RAM; `EIDX_WARM_HELPER=0` opts out.

```bash
eidx helper status
eidx helper stop
eidx helper status
```

## 4. Filter by people, dates, offline places, Calendar & Reminders

![Contacts vCard resolution connects Sarah Chen to Messages, Mail, and Calendar events at Red Bridge Café, alongside VTODO Reminders.](../annotated/08-contacts-calendar-reminders.png)

Adding an opt-in Contacts Source (live macOS Contacts.framework or portable `.vcf`) connects phone numbers and email addresses to names and nicknames (`Sarah` / `Sal`) at search time across Mail, Messages, and Calendar.

Calendar (`VEVENT` or EventKit) and Reminders (`VTODO` or EventKit) support natural-language date/app phrases (`"meetings with Sarah last week"`, `"in my reminders about taxes"`) plus explicit `--after`, `--before`, `--from`, `--with`, and offline `--place` filters.

- **--from vs --with:** `--from` requires a sender/organizer; `--with` matches any participant or chat member.
- **Offline places:** `--place` matches Apple Photos reverse-geocoded places, EXIF, and Calendar locations with zero cloud calls.

```bash
eidx sync --source people
eidx search "meetings with Sarah last week"
eidx search --source-kind calendar --place "Red Bridge"
eidx search "in my reminders about taxes"
eidx search "messages with Sarah about the cabin last month"
```

## 5. Instant desktop lookup in Raycast

![Raycast Search Everyindex renders captured remote matches with bounded peek inspection, locator copy, and verified URL copy shortcuts.](../annotated/09-raycast-quick-search.png)

Import `extensions/raycast` (`npm ci && npm run dev`) for fast keyboard search supporting inline filters (`from:Sarah`, `after:"last week"`, `format:docx`, `kind:pdf`) and optional Tailnet peers.

Press **Return** for a bounded Peek. Active Mail Peeks with verified Catalog v7 `Message-ID` expose **Open in Mail** (`message://...`), complete Browser/Bookmark Peeks verify URLs against their locator digest, and video/audio Segments copy exact timestamps.

- **Safe deep links:** Local app actions require explicit user action and are automatically suppressed for remote peer Matches.
- **Zero query log:** Raycast runs with `EIDX_QUERY_LOG=0`; Semantic, Warm MLX Reranking, Visual, and Tailnet Peers are separate opt-in toggles.

```bash
cd extensions/raycast
npm ci
npm run dev
```

## Search filters and Peek views

| Flag / syntax | Effect |
| --- | --- |
| `--kind image|video|audio|pdf|text` | Filter by media kind (`--has-audio`, `--min-width`, `--min-height`, `--format`) |
| `--after` / `--before` / `--place` | Filter by capture/event date (ISO or natural language) and offline place name |
| `--from <PERSON>` / `--with <PERSON>` | Filter Mail, Messages, Portable Chats, and Calendar via handles or Contacts |
| `--source <NAME>` / `--source-kind <K>` | Restrict to specific registered Sources or repeatable Source kinds |
| `--visual` / `--image <PATH>` | Enable Clipstral scene search or reference-image look-alike retrieval |
| `eidx peek <LOC> --keyframe --transcript` | Inspect bounded OCR/text excerpts, 512 px JPEG keyframe, or speech window |
