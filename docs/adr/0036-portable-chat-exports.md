# ADR 0036 — Portable Chat & Messaging Exports (WhatsApp, Telegram, Slack, Signal)

- **Status:** Accepted
- **Date:** 2026-12-20

## Decision

Extend `AppleMessagesConnector` (`SourceKind::AppleMessages`) with a pure-Rust, read-only portable chat export module (`src/connector/chat_exports/`) supporting **WhatsApp**, **Telegram**, **Slack**, and **Signal** local exports on both macOS and Linux, with zero new Cargo dependencies, no Catalog schema changes (**v8**), and no Tailnet peer protocol changes.

1. **Wire-stable `SourceKind::AppleMessages` and CLI aliases.**
   - Following the precedent of `thunderbird`/`mbox`/`maildir` under `SourceKind::AppleMail` and `ics`/`vcard`/`vtodo` under `Calendar`/`Contacts`/`Reminders`, add CLI `--kind` aliases `chat`, `whatsapp`, `telegram`, `slack`, and `signal` mapping to `SourceKind::AppleMessages`.
   - `eidx source add --kind whatsapp|telegram|slack|signal|chat <ROOT>` requires an explicit `<ROOT>` file or directory, validates that it exists and matches the requested platform (`matches_platform_root` for specific platform aliases; any of the four for `--kind chat`), and registers a read-only `apple_messages` Source.
   - `eidx search --source-kind messages` (and Raycast's **Messages** filter) searches both live macOS Messages and registered portable chat exports together; `--source <name>` scopes to a single export.
   - `eidx setup` lists portable chat exports as an explicit opt-in choice on both macOS and Linux and validates the path at prompt time.

2. **Opaque export locators and Raycast deep-link guard.**
   - Live macOS `chat.db` roots retain their exact `messages://<root_id>/chat/...` and `messages://<root_id>/attachment/...` locators.
   - Portable chat exports emit opaque, ASCII-safe, deterministic locators scoped by relative export path so combined folders never collide:
     - Conversation days: `messages://<root_id>/export/<platform>/<chat_hash>/<YYYY-MM-DD>`
     - Local media attachments: `messages://<root_id>/export-attachment/<platform>/<chat_hash>/<att_hash>`
   - Raycast (`extensions/raycast/src/links.ts`) uses a strict allow-list (`isLiveAppleMessagesLocator`) so only live `messages://<root>/chat/...` and `messages://<root>/attachment/...` locators offer `Open in Messages` (`imessage://`).

3. **Four authentic pure-Rust export parsers (grouped by UTC conversation day with full Participant & attachment support).**
   - **WhatsApp** (`whatsapp.rs`): iOS bracketed (`[MM/DD/YY, HH:MM:SS] Sender: text`) and Android dash (`MM/DD/YY, HH:MM - Sender: text`) `.txt` exports (`_chat.txt`, `WhatsApp Chat*.txt`, or single `.txt` file), UTF-8 BOM / Unicode directional mark (`U+200E`/`U+200F`/`U+202F`) normalization, YMD (`YYYY-MM-DD`, `YYYY/MM/DD`, `YYYY.MM.DD`), dot-separated European DMY (`31.12.24`), and majority-vote `MDY`/`DMY` disambiguation, 12-hour/24-hour (`AM`/`PM`/`a.m.`/`p.m.`) timestamps, streamed multiline continuations, system-notice filtering, and local `<attached: file>` / `file (file attached)` media resolution (including `.opus` voice notes).
   - **Telegram Desktop JSON** (`telegram.rs`): both single-chat (`{ "name", "id", "messages": [...] }`) and full account (`{ "personal_information", "chats": { "list": [...] } }`) `result.json` exports (detecting `personal_information.user_id` even when large `contacts` lists precede `"chats"`), flattening mixed string/entity-array `text` fields, `date_unixtime` / offset-preserving ISO-8601 dates, `SelfSender` (`--from me`) mapping from `personal_information.user_id`, and local `photo`/`file` attachment resolution (ignoring `(File ...)` placeholders).
   - **Slack Workspace Export** (`slack.rs`): workspace root (`users.json`, optional `channels.json`/`groups.json`/`dms.json`/`mpims.json`, and `<channel>/YYYY-MM-DD.json` files) or single-channel export directory; resolves `<@U...>` mentions, `<#C...|>` channel mentions, `<!here>`/`<!channel>` broadcasts, and `<url|label>` links, unescapes Slack HTML entities without double-unescaping, maps user display names + handles/emails to `Participants`, and filters join/leave noise.
   - **Signal Export** (`signal.rs`): portable JSON / streamed JSONL exports (`conversations`/`chats` wrappers, single-chat JSON, or flat message arrays/NDJSON with millisecond/second/ISO timestamps, `outgoing`/`is_outgoing` -> `SelfSender`, and local attachment paths) as well as unencrypted decrypted Signal Android SQLite (`recipient` + `thread` + `message`/`sms`, distinguishing incoming base type `20` from outgoing `21..=26`) and Signal Desktop SQLite (`conversations` + `messages`, supporting `profileFullName`/`profileName`/`sourceServiceId`/`received_at`) verified via `sqlite_master` (`type = 'table'`) and bounded snapshots.
   - **Combined export folders & root confinement:** Direct files plus 1-level non-symlink child directories are scanned together without cross-platform double-indexing. Single-file roots never read sibling files outside the registered file (register the export directory to index local media attachments).

4. **Strict bounds and security invariants.**
   - Bounded file size (`MAX_EXPORT_FILE_BYTES = 64 MiB`, enforced for text, JSON, JSONL, and SQLite + WAL), file count (`MAX_EXPORT_FILES = 10_000`), total messages (`MAX_EXPORT_MESSAGES = 500_000`), attachments (`MAX_EXPORT_ATTACHMENTS = 50_000`), per-message body (`MAX_MESSAGE_BYTES = 128 KiB`), per-day rendered text (`MAX_DAY_TEXT_BYTES = 2 MiB`), and directory entry count (`MAX_DIR_ENTRIES = 10_000`).
   - Never follows symlinks (non-symlink `fs::symlink_metadata` checks, `O_NOFOLLOW | O_NONBLOCK` regular-file reads on Unix, `native::local_path` component-by-component checks rejecting symlinks, traversal, and `SF_DATALESS` iCloud stubs, and `sqlite_master` `type = 'table'` verification against `VIEW` recursive-CTE DoS).
   - Reuses the cross-connector PEM `.key` safeguard (`is_pem_key_file`, ADR 0034) on all export attachments.
   - Fails closed with an explicit error when a registered root contains neither `chat.db` nor any recognized chat export.

## Considered Options

- **Add a new `SourceKind::ChatExport` enum variant:** Rejected. Introducing a new wire value breaks `SourceKind::parse` on older Tailnet peers and splits personal messages across two separate `--source-kind` filters. Keeping `SourceKind::AppleMessages` matches `AppleMail` (`thunderbird`/`mbox`/`maildir`) and `Calendar`/`Contacts`/`Reminders`.
- **Read encrypted Signal Desktop / WhatsApp live databases directly:** Rejected. Live Signal/WhatsApp databases are SQLCipher-encrypted and require OS keychain extraction, violating Everyindex's zero-credential, read-only local boundary. Portable user-initiated exports work identically on macOS and Linux with zero secrets.

## Consequences

- Owners on both macOS and Linux can search WhatsApp, Telegram, Slack, and Signal histories alongside email, notes, documents, and Apple Messages using `--from`, `--with`, `--after`, `--before`, hybrid semantic/rerank search, and full media attachment indexing (OCR, speech, visual, Office/ODF/iWork docs).
- Zero new Cargo dependencies, zero Catalog schema migrations, and full Tailnet peer compatibility.
