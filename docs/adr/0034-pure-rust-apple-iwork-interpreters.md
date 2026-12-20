# ADR 0034 — Pure-Rust Apple iWork (`.pages`, `.numbers`, `.key`) Interpreters

- **Status:** Accepted
- **Date:** 2026-12-20

## Decision

Add pure-Rust, strictly bounded **Interpreters** for Apple iWork single-file documents (`.pages`, `.numbers`, `.key`) inside `src/interpreter/document/iwork.rs`, with zero new Cargo dependencies, no Catalog schema changes (**v8**), and no Tailnet peer protocol changes.

1. **Classification and wire stability.**
   - Extend `DocumentFormat` with `Pages` (`.pages`), `Numbers` (`.numbers`), and `Keynote` (`.key`), classified under wire-stable `ItemMediaKind::Text` and indexed by `DocumentInterpreter` (`document_text@1`) across local folders, iCloud Drive, `rclone`, Apple Mail attachments, Apple Notes attachments, and Apple Messages attachments.
   - Normalize `--format keynote` to `key` in `normalize_media_format` so both `--format key` and `--format keynote` match Keynote presentations.
   - Skip PEM-armored `.key` files (`-----BEGIN ` / OpenSSL `Bag Attributes` headers) across local folders, materialized iCloud Drive files (never opening `SF_DATALESS` or `.icloud` stubs), Apple Mail attachments/sidecars, Apple Notes attachments, and Apple Messages attachments (and non-Keynote key MIME types in `rclone`), so TLS/SSH private keys are never indexed or reported as broken Keynote files, while `DocumentInterpreter::extract_text(..., DocumentFormat::Keynote)` continues to fail closed on any non-ZIP input.

2. **Modern iWork IWA container (2013–present) + nested `Index.zip` + iWork '09 XML fallback.**
   - Reuses `BoundedZip` (generalized to `R: Read + Seek = File`) so single-file `.pages`/`.numbers`/`.key` ZIP archives—and nested `Index.zip` bundles from early iWork 5.0–5.1—share the exact same ZIP64, CRC-32, entry-count, compressed-byte, and total-decompression caps (`MAX_DOCUMENT_FILE_BYTES`, `MAX_ZIP_ENTRIES`, `MAX_ENTRY_DECOMPRESSED_BYTES`, `MAX_TOTAL_DECOMPRESSED_BYTES`) without temp files.
   - Implements a zero-`unsafe`, budget-bounded raw Google Snappy decompressor for `.iwa` framed chunks (`0x00` + 24-bit little-endian chunk length) and a minimal bounded Protobuf wire reader over `TSP.ArchiveInfo` / `TSP.MessageInfo`.
   - Extracts user-authored text from verified iWorkCore protobuf message types: `TSWP.StorageArchive` (`2001`, `2005`, field 3 `text`), `TSD.CommentStorageArchive` (`3056`, field 1 `text`), `TST.TableModelArchive` (`6001`, field 8 `table_name`), `TST.TableDataList` / `TST.TableDataListSegment` (`6005`, `6201`, `6011`, `listType == STRING (1)` entries with `refcount > 0`, field 3 `string`), and `TN.SheetArchive` (`2`, field 1 `name` for `.numbers` only). Skips non-content `.iwa` files (`MasterSlide*`, `DocumentStylesheet*`, `ThemeStylesheet*`, `ViewState*`, `AnnotationAuthorStorage*`, `CalculationEngine*`, `Metadata.iwa`, `Tables/Tile-*.iwa`) and sorts slides and data lists naturally.
   - Supports legacy iWork '09 ZIP archives (`index.xml` / `index.xml.gz` for Pages and Numbers, `index.apxl` / `index.apxl.gz` for Keynote) via bounded `flate2` gzip decompression and strict Apple-namespace-verified `quick-xml` streaming.
   - Fails closed on password-protected (`.iwpv2`, encrypted ZIP entries, `Metadata/Encryption.plist`), truncated, corrupt, or non-iWork archives rather than silently indexing empty text.

3. **Out of scope.**
   - Legacy macOS directory-package bundles (`.pages/`, `.numbers/`, `.key/` folders) are out of scope because Everyindex maps Items 1:1 to files; Apple's single-file ZIP format (default on macOS, iCloud Drive, Linux, email, and cloud drives) is supported everywhere.

## Considered Options

- **Add external `snap` + `prost` crates:** Rejected. Raw Snappy decompression (~80 lines) and bounded Protobuf wire scanning (~100 lines) in safe Rust keep `Cargo.toml` lean and guarantee explicit decompression budgets before any allocation.
- **Invoke macOS-only QuickLook / `textutil` / AppleScript:** Rejected. Fails on Linux, spawns heavyweight subprocesses, and violates the cross-platform pure-Rust Interpreter architecture (ADRs 0020, 0029, 0031).

## Consequences

- Closes the last major local office document family across macOS and Linux (`.docx`/`.xlsx`/`.pptx`, `.odt`/`.ods`/`.odp`, `.pages`/`.numbers`/`.key`, `.epub`, `.rtf`, `.html`/`.mhtml`/`.webarchive`, and PDFs).
- Zero schema migrations, zero new crates, and zero runtime overhead on existing file formats.
