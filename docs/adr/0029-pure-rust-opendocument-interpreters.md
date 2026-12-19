# ADR 0029: Pure-Rust OpenDocument Interpreters (`.odt`, `.ods`, `.odp`)

- **Status:** Accepted
- **Date:** 2026-12-19

## Decision

Extend the built-in, zero-external-tool `DocumentInterpreter` (`src/interpreter/document/`) with pure-Rust OpenDocument Format (ODF 1.2/1.3) extraction for **`.odt`** (Writer), **`.ods`** (Calc), and **`.odp`** (Impress) under wire-stable `ItemMediaKind::Text`, reusing `BoundedZip` and the strict `quick-xml` streaming helpers from ADR 0020 with zero new Cargo dependencies, no Catalog schema changes (**v8**), and no Tailnet peer protocol changes.

1. **Unified `DocumentFormat` & cross-Connector coverage.**
   - Add `DocumentFormat::Odt`, `DocumentFormat::Ods`, and `DocumentFormat::Odp` with standard OASIS MIME types (`application/vnd.oasis.opendocument.{text,spreadsheet,presentation}`), automatically enabling LocalFolder, iCloud Drive, `rclone`, Mail attachment, Apple Messages attachment, and Apple Notes attachment indexing plus `format:odt`/`format:ods`/`format:odp` search filtering.
   - Extensionless ZIP sniffing checks the ODF `mimetype` entry first (and falls back to `META-INF/manifest.xml` root `manifest:media-type` or `content.xml` `<office:body>` child element when `mimetype` is absent), preserving explicit plain-text extension precedence and `META-INF/container.xml` EPUB detection.
2. **Bounded, decompression-safe, anti-amplification extraction (`src/interpreter/document/odf.rs`).**
   - Uses `BoundedZip` (128 MiB file cap, 2,048 entry cap, 16 MiB per-entry and 32 MiB total decompressed caps, CRC32 + descriptor validation, single-pass EOCD).
   - Inspects `META-INF/manifest.xml` first and fails cleanly with `DocumentExtraction` on password-encrypted ODF documents (`<manifest:encryption-data>`).
   - Strict XML parsing (`check_end_names = true`) rejects truncated/malformed XML on premature EOF instead of storing partial garbage.
   - Bounds ODF amplification vectors: `<text:s text:c="N"/>` collapses to a single space regardless of `N`, empty repeated `<table:table-cell>`/`<table:table-row>` entries are skipped without expansion, non-empty repeated cells/rows emit once (no `table:number-rows-repeated="1048576"` bomb), and `<office:binary-data>`, `<office:scripts>`, `<office:font-face-decls>`, `<office:automatic-styles>`, and `<text:tracked-changes>` deletions are skipped.
   - Extracts `meta.xml` properties (`Title`, `Subject`, `Author`, `Description`, `Keywords`), `.odt` body + `styles.xml` headers/footers, `.ods` sheets (`Sheet: <name>`) with `<text:p>` display text and `office:value`/`office:date-value`/`office:string-value`/`office:boolean-value` fallbacks, and `.odp` slides (`Slide <N>`) with `<presentation:notes>` speaker notes.

## Considered Options

- **Shell out to LibreOffice (`soffice --headless --convert-to txt`) or `pandoc`:** Rejected. External conversion tools are heavy, slow, unavailable on minimal Linux/macOS setups, and widen attack surface compared to bounded pure-Rust ZIP + streaming XML extraction.
- **Add a new third-party ODF Rust crate:** Rejected. `BoundedZip` and `quick-xml` are already audited and in `Cargo.toml`; a self-contained `odf.rs` module keeps dependencies minimal and enforces identical output, memory, and encryption invariants as OOXML/EPUB.

## Consequences

- LibreOffice and OpenDocument users on Linux and macOS get full-text, semantic, and `format:odt`/`ods`/`odp` search across local folders, iCloud Drive, `rclone` remotes, Mail attachments, and Notes attachments with zero extra dependencies.
- Existing Catalog items require no schema migration or reindexing; previously skipped `.odt`/`.ods`/`.odp` files index automatically on the next `eidx sync`.
