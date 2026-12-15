# Pure-Rust Office and ebook Interpreters

**Everyindex** extracts searchable text from `.docx`, `.xlsx`, `.pptx`, `.epub`, and `.rtf` **Items** with a built-in pure-Rust **Interpreter** (`document_text`). All five formats classify as `ItemMediaKind::Text`, store their extracted text as `InterpretationKind::DocumentText` (`document_text`), and track versioned runs under the `document` stage in `interpreter_runs`. No external binaries, Catalog schema migrations, or Tailnet peer wire changes are required.

## Considered Options

- Adding a new `ItemMediaKind::Document` variant would separate rich documents from plain text in `--kind` filters. However, `Match.media_kind` and `MediaFilter.kinds` serialize `ItemMediaKind` across Tailnet peers, so a new variant would break JSON deserialization on v0.5.0 peers and **Agents**. Keeping `ItemMediaKind::Text` preserves wire compatibility, keeps natural-language "document" queries working (which already target `[Text, Pdf]`), and still lets **Owners** and **Agents** filter exact formats with `--format docx|xlsx|pptx|epub|rtf` via `media_facts.format`.
- Shelling out to host tools (`textutil`, `pandoc`, `libreoffice`, or Python libraries) would avoid writing XML and RTF parsers. That approach diverges between macOS and Linux, adds fragile external dependencies, and risks executing macros or unbounded decompression inside third-party tools.
- Using heavyweight format crates (such as `calamine`, `docx-rs`, or `epub`) hides archive decompression behind full-buffer APIs that are hard to cap against ZIP bombs. Reading OOXML and EPUB containers directly with a bounded single-pass ZIP reader on `flate2` and `crc32fast` plus `quick-xml` (already in `Cargo.lock`), and parsing RTF with a stateful Rust tokenizer using `encoding_rs` (already in `Cargo.lock`), adds zero new production runtime crates and enforces strict byte, entry-count, and decompression limits uniformly.

## Consequences

- Local Folders, iCloud Drive (keeping evicted `.icloud` placeholders metadata-only), `rclone` remotes (by extension or MIME type), Apple Mail attachments, Apple Messages attachments, and Apple Notes attachments all index `.docx`, `.xlsx`, `.pptx`, `.epub`, and `.rtf` **Items** identically on macOS and Linux.
- Explicit plain-text extensions (`.txt`, `.md`, `.csv`, `.json`, `.toml`, `.yaml`, `.yml`, `.log`, `.rst`) always route to `PlainTextInterpreter`, even if their contents start with `{\rtf` or `PK`. Extensionless `rclone` **Items** classified by MIME sniff container structure safely.
- Archive entries are never written to disk. Path traversal targets are rejected. Extraction caps compressed input size (128 MiB), scanned ZIP entries (2,048), per-entry decompression (16 MiB), total archive decompression (32 MiB), and output text (`EIDX_MAX_TEXT_BYTES`, default 8 MiB).
- Corrupt, truncated, encrypted, or over-limit documents fail with `InterpreterError::DocumentExtraction`, recording a per-Item Sync error without aborting the Source. Valid textless documents succeed with empty text and record a completed `document` stage run so idle Syncs stay no-ops.
- Pre-existing `rclone` `.rtf` **Items** indexed as raw `text` before this change upgrade automatically during backfill: the `document` stage extracts clean `document_text`, clears the stale raw `text` Interpretation, and invalidates `text_embedding` when extracted text changes.
- Legacy binary Office formats (`.doc`, `.xls`, `.ppt`) remain unsupported and skipped.
