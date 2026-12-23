# 04. Documents, Archives & Reading

[All 7 Guides](../README.md) · [Interactive HTML](index.html) · Category: **Sources** · `eidx 0.9.0`

Everyindex reads documents, web archives, notes, chat exports, and reading highlights natively in pure Rust without external daemons or cloud uploads.

## 1. Office, iWork, OpenDocument, HTML, scanned PDFs & Mail

![Pure-Rust Interpreters index Office (.docx), RTF, HTML, and OpenDocument (.odt) files in place, while Mail Peek surfaces verified RFC 5322 Message-ID provenance.](../annotated/11-office-and-mail.png)

Built-in Rust Interpreters read `.docx`, `.xlsx`, `.pptx`, `.odt`, `.ods`, `.odp`, `.pages`, `.numbers`, `.key`, `.epub`, `.rtf`, `.html`/`.htm`, `.mhtml`/`.mht`, and Safari `.webarchive` directly in place with bounded single-pass parsers.

Image-only scanned PDFs automatically fall back to bounded `pdftoppm` rendering (up to 20 pages) and local OCR (Apple Vision on macOS, Tesseract on Linux). Cross-platform Mail covers Apple Mail `.eml`/`.emlx`, Thunderbird profiles, Maildir, and streaming `.mbox` with verified Catalog v7 outer-header `Message-ID`s.

- **Verified Mail IDs:** Flattened RFC 5322 headers prevent spoofed `Message-ID`s and enable Raycast Open in Mail.
- **Format filter:** Target specific extensions directly with `--format docx`, `--format odt`, `--format html`, or `--format rtf`.

```bash
eidx search "ferry schedule" --format docx --source docs
eidx search "headlamps" --format rtf --source docs
eidx search "basalt arch trail" --format html --source webdocs --limit 2
eidx search "marine radio" --format odt --source webdocs --limit 2
eidx source add --kind thunderbird
```

## 2. Obsidian & Markdown vaults with frontmatter aliases and wiki-links

![Obsidian frontmatter aliases and wiki-links find trip.md, and eidx peek returns both original Markdown text and structured extracted fields.](../annotated/12-markdown-vault.png)

Add any Obsidian vault as a normal local folder. Sync parses flat YAML frontmatter (`title`, `aliases`, `tags`), headings, inline `#tags`, and `[[wiki-links]]` without following external links or embeds.

Searching for an alias like `"Pine Hideaway"` or a link like `"Red Bridge"` resolves `trip.md`, and `eidx peek` returns original Markdown text first followed by structured extracted fields.

- **Zero config:** Works automatically on `.md` and `.markdown` inside any folder Source.
- **Safe fallback:** Malformed frontmatter leaves the raw note text fully searchable.

```bash
eidx source add ~/Documents/Vault --name vault
eidx sync --source vault
eidx search "Pine Hideaway" --source vault
eidx peek ~/Demo/Apps/Vault/trip.md
```

## 3. Built-in Mac & Browser Connectors

![Five built-in Mac app Connectors use read-only private SQLite snapshots and in-place file readers with zero mutation.](../annotated/13-mac-apps.png)

Index Apple Notes, Apple Voice Memos, Apple Messages (iMessage/SMS grouped by UTC day), Apple Mail, iCloud Drive (skipping evicted files), Apple Photos (local previews), and **11 browsers** (Ardia, Safari, Firefox, Zen, Chrome, Arc, Dia, Brave, Edge, Vivaldi, Chromium) across macOS and Linux.

Private temporary SQLite snapshots keep live app databases free of locks. Browser search indexes saved titles and URLs without loading pages or reading cookies.

- **Targeted profiles:** Use `--kind ardia`, `--kind firefox`, `--kind safari`, or pass an explicit profile path.
- **Mac FDA:** Protected macOS stores require Full Disk Access for the calling terminal or binary.

```bash
eidx source add --kind apple-notes --name notes
eidx source add --kind apple-voice-memos --name memos
eidx source add --kind browser --name web
eidx source add --kind apple-messages --name messages
eidx source add --kind apple-mail --name mail
```

## 4. Portable chat exports & reading highlights (ADR 0036 & 0037)

![Seeded Kindle clippings, Apple Books annotations, portable bookmark exports, and WhatsApp/Telegram/Slack/Signal chat exports sync and search cleanly offline.](../annotated/14-chats-and-reading.png)

Index local chat exports from **WhatsApp**, **Telegram Desktop**, **Slack**, and **Signal** (`.json` / `.jsonl`) with full `--from`, `--with`, `--after`, and `--before` filtering on both macOS and Linux.

Index reading highlights and bookmarks from **Apple Books**, **Kindle** (`My Clippings.txt`), **Netscape HTML**, **Raindrop**, **Pocket**, and **Instapaper** CSV exports. Generate a complete synthetic test workspace anytime with `python3 evals/seed_scenarios.py --out /tmp/everyindex-seed`.

- **Combined kinds:** `--kind chat` and `--kind highlights` auto-detect mixed export folders.
- **Deduplication:** Duplicate Kindle re-highlights deduplicate cleanly during Sync.

```bash
python3 evals/seed_scenarios.py --out /tmp/everyindex-seed
eidx source add --kind kindle ~/Demo/Seed/reading/kindle --name kindle
eidx source add --kind apple-books ~/Demo/Seed/reading/apple-books --name apple-books
eidx source add --kind bookmarks ~/Demo/Seed/bookmarks --name bookmarks
eidx source add --kind chat ~/Demo/Seed/chats --name chats
eidx search --source chats --from "Sarah Chen" "benchmark" --limit 2
```

## Portable archive, document & reading kinds

| Source kind / Format | Supported inputs | Platform |
| --- | --- | --- |
| Local folder (`local_folder`) | PDF (text + scanned OCR), `.docx/.xlsx/.pptx`, `.odt/.ods/.odp`, `.pages/.numbers/.key`, `.epub`, `.rtf`, `.md`, `.html/.mhtml/.webarchive`, media | macOS & Linux |
| Mail (`apple-mail`, `thunderbird`, `mbox`, `maildir`) | Apple Mail `.eml`/`.emlx`, Thunderbird profiles, Maildir, streaming `.mbox` | macOS & Linux |
| Portable Chats (`whatsapp`, `telegram`, `slack`, `signal`, `chat`) | Exported chat folders & JSON/JSONL archives with participant metadata | macOS & Linux |
| Reading Highlights (`apple-books`, `kindle`, `highlights`) | Apple Books SQLite container, Kindle `My Clippings.txt` | macOS (Books) & Cross-platform |
| Bookmarks (`bookmarks`, `raindrop`, `pocket`, `instapaper`) | Netscape HTML, Raindrop/Pocket/Instapaper CSVs (verified Raycast URLs) | macOS & Linux |
