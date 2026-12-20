# ADR 0037 — Reading Highlights (Apple Books, Kindle) & Portable Bookmark Exports

- **Status:** Accepted
- **Date:** 2026-12-20

## Decision

Add pure-Rust, read-only **reading highlight** and **portable bookmark export** support (`src/connector/reading/`) on both macOS and Linux with zero new Cargo dependencies, no Catalog schema changes (**v8**), and no Tailnet peer protocol changes.

1. **Wire-stable `SourceKind` mapping and CLI aliases.**
   - **Reading highlights** (`Kindle` `My Clippings.txt` and `Apple Books` annotations/library SQLite) live under wire-stable `SourceKind::AppleNotes` (`notes://<root_id>/reading/<platform>/<item_hash>`), registered via `--kind kindle`, `--kind apple-books` (alias `books`), or `--kind highlights`.
     - `--kind apple-books` defaults on macOS to `~/Library/Containers/com.apple.iBooksX/Data/Documents` when `<ROOT>` is omitted; explicit paths work on both macOS and Linux.
     - `--kind kindle` and `--kind highlights` require an explicit `<ROOT>` file or directory.
   - **Portable bookmark exports** (Netscape HTML `bookmarks.html`, Raindrop.io CSV, Pocket CSV, Instapaper CSV, and generic bookmark CSVs) live under wire-stable `SourceKind::Browser` (`browser://<root_id>/<sha256(url)>`), registered via `--kind bookmarks`, `--kind raindrop`, `--kind pocket`, or `--kind instapaper` (all requiring an explicit `<ROOT>` file or directory).
   - Platform-specific CLI aliases (`kindle`, `apple-books`, `raindrop`, `pocket`, `instapaper`) validate that `<ROOT>` matches the requested format at `eidx source add` time.

2. **Per-highlight Items and SHA-256-verified Browser URLs.**
   - **Apple Books** (`apple_books.rs`): reads `ZAEANNOTATION` (`ZANNOTATIONSELECTEDTEXT`, `ZANNOTATIONREPRESENTATIVETEXT` fallback, `ZANNOTATIONNOTE`, `ZANNOTATIONLOCATION`, `ZFUTUREPROOFING5`, `ZANNOTATIONCREATIONDATE`, `ZANNOTATIONMODIFICATIONDATE`, skipping `ZANNOTATIONDELETED != 0`) joined with `ZBKLIBRARYASSET` (`ZASSETID` / `ZCONTENTID`, `ZTITLE`, `ZAUTHOR`, `ZGENRE`) via bounded read-only SQLite snapshots (`sqlite_ro::snapshot_bounded`) and `sqlite_master` `type = 'table'` verification. Each non-empty highlight or note becomes a focused text Item (`Book`, `Author`, `Chapter`, `Date`, quote, and personal `Note`) so quotes fit completely inside Raycast Peek and `--after`/`--before` filter accurately.
   - **Kindle `My Clippings.txt`** (`kindle.rs`): parses line-anchored `==========`-delimited clipping blocks, strips UTF-8 BOM and directional marks, extracts `Title (Author)` using balanced trailing parentheses, parses Highlight / Note metadata (page, location, English & ISO date formats, 12h/24h times), skips empty Bookmarks, and deduplicates exact duplicate clippings.
   - **Portable Bookmark Exports** (`bookmarks.rs`):
     - **Netscape Bookmark HTML:** bounded quote-aware streaming tag tokenizer extracting nested `<H3>` folder paths (depth-capped), multiline `<A HREF="..." ADD_DATE="..." TAGS="...">Title</A>`, and optional multiline `<DD>` descriptions, decoding HTML entities safely without double-unescaping.
     - **RFC 4180 CSV** (Raindrop, Pocket, Instapaper, generic): streaming quoted-field CSV parser supporting CRLF/LF, doubled `""` quotes, multiline notes/highlights, Unix-seconds and ISO-8601 dates, folders/collections, tags, and notes/excerpts/highlights.
     - Emits the exact same `browser://<root_id>/<sha256(url)>` locator and canonical `URL: <url>` header as `BrowserConnector` (rejecting non-HTTP(S) schemes and stripping URL credentials/fragments) so Raycast's SHA-256-verified **Open URL in Browser** and **Copy URL** actions work automatically for complete Peeks.

3. **Raycast deep-link guard and strict bounds.**
   - `extensions/raycast/src/links.ts` replaces `notes://` prefix matching with a strict allow-list `isLiveAppleNotesLocator` (`notes://<root>/note/...` and `notes://<root>/attachment/...`), so Apple Books / Kindle highlights (`notes://<root>/reading/...`) never wrongly open Apple Notes.
   - All readers enforce strict bounds (`MAX_READING_FILE_BYTES = 64 MiB`, `MAX_READING_ITEMS = 100_000`, `MAX_ITEM_BYTES = 256 KiB`, `MAX_DIR_ENTRIES = 10_000`), `O_NOFOLLOW | O_NONBLOCK` non-symlink/non-dataless file checks, and `type = 'table'` SQLite verification against recursive-CTE `VIEW` DoS.

4. **Deterministic synthetic seed generator (`evals/seed_scenarios.py`).**
   - Ships a zero-dependency Python seed generator creating realistic, non-private example datasets for Apple Books, Kindle, Netscape/Raindrop/Pocket/Instapaper bookmarks, and portable chat exports (WhatsApp, Telegram, Slack, Signal) so Owners without existing exports can demo, test, and benchmark every source end-to-end.

## Considered Options

- **Add new `SourceKind::Reading` and `SourceKind::Bookmarks` variants:** Rejected. Keeping `AppleNotes` for highlights/notes and `Browser` for URL bookmarks preserves Catalog schema **v8**, full Tailnet peer compatibility, and automatic Raycast browser deep-linking.
- **Combine all highlights of a book into one giant Item:** Rejected. Individual highlights span distinct topics and timestamps; per-highlight Items yield sharper BM25 + semantic retrieval, exact `--after`/`--before` date filtering, and complete quotes inside Raycast's 1,000-character Peek window.

## Consequences

- Owners can search book highlights, reading notes, and saved links from Apple Books, Kindle, Raindrop, Pocket, Instapaper, and browser HTML exports across macOS and Linux using the same `eidx search`, `eidx peek`, MCP, and Raycast flows.
- Zero new Cargo dependencies, zero Catalog schema migrations, and deterministic seed data ready for immediate testing and the upcoming Hill climb.
