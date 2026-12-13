# Native macOS Connectors for Apple and local rclone for external clouds

Apple **Sources** (iCloud Drive and Apple Photos) use native macOS integration first—taking advantage of existing local sign-in while respecting macOS evicted/dataless iCloud placeholders—whereas Google Drive and future external cloud **Sources** wrap local `rclone` as the common **Connector** substrate.

## Considered Options

- **Custom direct REST/OAuth clients per cloud provider:** Rejected for external drives because maintaining separate auth, pagination, rate-limit, and move logic for Google Drive, Dropbox, S3, etc. duplicates what local `rclone` already solves privately on-host.
- **Using `rclone` for iCloud Drive / Apple Photos:** Rejected because Apple Photos and macOS iCloud Drive have tighter native macOS hooks and avoid extra credential fragility.

## Consequences

- Ticket `07` delivers the Apple **Connector** (iCloud Drive / Apple Photos) first, followed by Google Drive via `rclone`.
- Google Photos imposes stricter third-party API restrictions than Google Drive and will require separate handling if added later.

## Amendments / Current State

- Shipped **Connectors**, all read-only behind `trait Connector { kind, scan, scan_with_errors, materialize, materialize_preview, media_hints }`:
  - `LocalFolderConnector`
  - `IcloudDriveConnector` (dataless placeholders indexed as `cloud_only` but never downloaded)
  - `ApplePhotosConnector`: read-only `Photos.sqlite`, `photos://<Library>/<UUID>` locators. Derivatives are filtered by media-kind-compatible extension.
  - `RcloneConnector`: `rclone://<remote>/<path>`, `lsjson --hash`, temporary materialization.
- ADR 0011 removed `move_within`, cross-**Source** transfer, and Apple Photos `export`. `rclone` is used only to list and fetch.
- Google Photos remains unsupported.
- **2026-12-08, local stills for iCloud-only Photos media:** iCloud-optimized libraries keep only small previews for many Items. An Image falls back to its `resources/derivatives/masters/<bucket>` thumbnail (about 480–780 px) when nothing larger is local. A Video whose original is not local is interpreted through a still: its `masters` poster, else the middle timed frame under `resources/derivatives/cvt/<bucket>/<uuid>/`. That still is read like an Image (OCR, visual embedding), the Item stays a Video, and nothing is downloaded. Speech and segments need the original, so they wait until Photos downloads it; the size change then re-interprets the Item. Before this, about 40% of Photos images and every iCloud-only video in the Owner's library had no visual analysis.
- Live checks: `docs/cloud-smoke-checks.md`.

### 2026-12-13 · Wave 1 read-only macOS Sources

The Owner opts in with `eidx source add --kind apple-notes`, `--kind apple-voice-memos` or `--kind browser`. Each accepts an explicit root, including a backup. With no root on macOS, Notes uses its group container, Voice Memos prefers the shared Recordings directory and falls back to Application Support, and Browser prefers Ardia's Default profile and falls back to Safari. Doctor does not probe these private app stores.

- **Apple Notes** skips locked notes, deletion markers and Recently Deleted. A small Rust decoder reads the note text from gzip-compressed protobuf. Local images and PDFs are separate Items. When the database identifies attachment owners, only attachments linked to active notes are eligible.
- **Voice Memos** borrows local M4A files for the speech Interpreter. A database path is only a filename lookup key within Recordings. Deleted and evicted recordings stay excluded even when their audio remains on disk.
- **Browser** indexes local bookmarks and titled history pages without opening a browser or fetching a page. One Item represents each canonical HTTP(S) URL. Fragments and credentials are removed, query strings are retained, and a bookmark takes precedence over history. URLs and titles become searchable Catalog text within the existing Privacy boundary.

These Connectors isolate SQLite from live app locks by copying the database and WAL to an owner-only temporary directory. SQLite opens only the copy for reading. Shared memory is rebuilt there and the snapshot is removed on drop. This trades temporary disk space for read-only access without creating sidecars in the Source. Rendered text is temporary, and the existing Catalog schema stores the locators, Interpretations and media facts.

### 2026-12-13 · Wave 2 Messages and Mail

The Owner opts in with `eidx source add --kind apple-messages` (aliases `messages`, `imessage`) or `eidx source add --kind apple-mail` (alias `mail`). On macOS the defaults are `~/Library/Messages` and `~/Library/Mail`. Both accept an explicit backup directory. Messages also accepts a direct `chat.db` path. Neither Connector launches an app, requests a download or requires a Catalog schema change.

- **Messages** shares Wave 1's private SQLite and WAL snapshot. One text Item per chat and UTC day gives replies searchable context and a stable locator. The latest included message sets the capture date. Plain text takes precedence over UTF-8 NSString payloads from a typed stream. Unsupported archives are skipped. Attachment paths beginning with `~/Library/Messages/` resolve inside the configured Source, including for backups.
- **Mail** reads local `.emlx`, `.partial.emlx` and `.eml` files directly. The byte count excludes the trailing Apple plist. The pure-Rust `mailparse` library handles MIME boundaries, transfer encodings and encoded headers. Alternatives prefer plain text, with HTML reduced to text locally. Header-only partial messages remain searchable as cloud-only Items. The Date header supplies the capture time.
- **Media** includes images, PDFs, audio and video. Messages files and Mail sidecars under `Attachments/<message-id>/` are borrowed in place. Embedded Mail parts use their depth-first MIME index and a temporary file removed on drop. Mail reads the addressed message again to materialize a part, trading repeated parsing for bounded memory across a large mailbox. Messages visual previews share a single snapshot per Source per search.

Message content, participants, addresses and attachment metadata become searchable within the existing Privacy boundary. Only synthetic stores are used for automated verification.
