# Search Everyindex in Raycast

Search a synced **Catalog** from Raycast on macOS. The extension calls your installed `eidx` for each search and explicit **Peek**. It runs no Sync, starts no service and saves no results to disk.

## Import

1. [Install Everyindex and sync your Sources](../../README.md#quick-start). Check that `eidx search "workshop"` works in Terminal with a phrase from your Catalog.
2. Install Raycast and Node.js 22.22.2 or newer. From this checkout, run the following commands.

   ```sh
   cd extensions/raycast
   npm ci
   npm run dev
   ```

3. In Raycast, run **Search Everyindex**. For manual import, run **Import Extension** and choose the `extensions/raycast` folder containing `package.json`. Use [Raycast’s development command](https://developers.raycast.com/basics/contribute-to-an-extension) to rebuild on edits.

## Search and inspect

Type a phrase and optionally select a Source kind or inline filter. **All** includes all registered kinds, including iCloud Drive and rclone. **Local** filters to local folders on the machines being searched. **Mail**, **Messages**, **Notes**, and **Browser** include their cross-platform and export formats (Thunderbird/Mbox/Maildir, WhatsApp/Telegram/Slack/Signal, Apple Books/Kindle/Notion, and portable bookmark exports). The peer badge identifies the remote machine. **Closest matches** signals low confidence. A peer warning leaves the other Matches available.

Inline filters work right in the search bar (unquoted or double-quoted `"…"`, including filter-only chronological listings; single quotes stay ordinary characters):

- `from:Sarah` or `from:"Sarah Chen"` — filter by sender or Calendar organizer
- `with:Alex` — filter by sender, recipient, chat member, or meeting attendee
- `after:2025-03-01` / `after:"last month"` / `before:2025-04-01` — date bounds
- `format:docx` / `format:.pdf` — file extension filter (optional leading dot is normalized)
- `kind:image` / `kind:video` / `kind:audio` / `kind:pdf` / `kind:text` — media kind filter

Press **Return** to **Inspect**. This requests up to 1,000 characters per stored excerpt and transcript, scoped to the matching Segment when present. No keyframe or original media is requested. **Copy Locator** (⌘C) preserves the entire locator, including the peer prefix and timestamp range.

**Deep links and file actions** require an explicit action. For local (non-peer) Matches, **Open URL in Browser** and **Copy URL** (⌘⇧U) appear on complete (non-truncated) Browser Peeks (including portable bookmark exports) whose HTTP(S) URL matches the locator digest; **Open in Mail** and **Copy URL** (⌘⇧U) appear on active Apple Mail `msg/` Peeks with a verified outer-header `message_id` (including truncated Peeks, excluding Maildir/Mbox); and **Open in Calendar / Reminders / Notes / Messages / Photos** open their respective macOS apps only for live macOS locators (strict allow-lists exclude reading highlights, Notion exports, and portable chat exports). Video and audio Segment Peeks also provide **Copy Timestamp** (⌘⇧T). **Reveal in Finder** and **Open** verify macOS file metadata before offering the actions and again before invoking them: only regular files with canonical absolute paths and local data qualify, excluding remote and app locators, symlinks, placeholders, standard cloud folders and mounted shares.

## Preferences and privacy

| Raycast preference | Behavior |
| --- | --- |
| **eidx Binary** | Optional absolute path or `~/…`. With no override, lookup checks `~/.local/bin/eidx`, `/opt/homebrew/bin/eidx`, `/usr/local/bin/eidx`, then absolute entries in Raycast’s `PATH`. |
| **Catalog** | Optional path to an existing Catalog for `--catalog`. Otherwise the CLI uses `EIDX_CATALOG`, `catalog` from `~/.config/everyindex/config.toml`, or `~/.local/share/everyindex/catalog.sqlite`. |
| **Semantic Search** | Off by default. Sets `EIDX_SEMANTIC=1` on searches to blend dense text embeddings into ranking. Uses local Ollama by default or `semantic_url` / `semantic_model` from `~/.config/everyindex/config.toml` or inherited `EIDX_SEMANTIC_URL` / `EIDX_SEMANTIC_MODEL`. |
| **Warm MLX Reranking** | Off by default. Sets `EIDX_RERANK=1` on searches to rerank top Matches with the cached local Qwen3 MLX helper (~34 ms warm after the first search), or `rerank_url` / `rerank_model` from `~/.config/everyindex/config.toml` or inherited `EIDX_RERANK_URL` / `EIDX_RERANK_MODEL` for a local HTTP text reranker. Never downloads models. |
| **Visual Search** | Off by default. Enables `--visual` for text queries using the warm local Clipstral helper (~18 ms warm after the first search), or `visual_url` / `visual_model` from `~/.config/everyindex/config.toml` or inherited `EIDX_VISUAL_URL` / `EIDX_VISUAL_MODEL` settings for a local HTTP visual embedding server. When off (or during Peek / filter-only searches), Raycast passes `--no-visual` so config-file visual settings stay disabled. |
| **Tailnet Peers** | Off by default. Enabling this sends partial queries, filters and optional visual embeddings to [registered peers](../../README.md#search-across-your-tailnet) after a 200 ms typing pause. Raycast needs access to any configured token environment variables. The CLI still respects `EIDX_LOCAL_ONLY=1`. |

The extension forces `EIDX_QUERY_LOG=0` for every search and Peek, and always keeps `EIDX_SEMANTIC=0` and `EIDX_RERANK=0` on Peek. With Semantic Search and Warm MLX Reranking left off, ranking stays lexical-only and can differ from a default Terminal search. Copy Locator puts the locator on the system clipboard.

## Verify without Raycast

Run these commands in this directory. The tests use Node’s built-in test runner. The end-to-end test needs the repository’s Rust toolchain, Cargo dependencies, `ffmpeg` and `ffprobe` on PATH.

```sh
npm ci
npm run typecheck
npm test
npm run build
```

With npm and Cargo dependencies already cached, use `npm ci --offline` and `CARGO_NET_OFFLINE=true npm test`. The build writes to `dist/`. Raycast generates `raycast-env.d.ts` during builds. Neither file generation nor the desktop app is required for typechecking or tests.

The tests exercise the command with a substitute Raycast host and build the real debug `eidx`. They sync synthetic Mail, Messages and Voice Memos, use deterministic speech spans over generated audio, and start a temporary authenticated peer on loopback. They compare Source contents and modification times and check both Catalog directories for Query log writes. The timing diagnostics measure the first call and the median of ten repeats, each with a fresh CLI process. They exclude typing delay and do not flush OS caches.
