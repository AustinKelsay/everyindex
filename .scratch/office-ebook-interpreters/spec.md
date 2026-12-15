# Office and ebook Interpreters (`.docx`, `.xlsx`, `.pptx`, `.epub`, `.rtf`)

**Status:** in-progress

## Problem

Everyindex indexes plain text, Markdown, PDFs, images, audio, and video, but skips common Office documents and ebooks (`.docx`, `.xlsx`, `.pptx`, `.epub`, `.rtf`) in Local Folders, iCloud Drive, `rclone` remotes, and Apple attachments. An Owner searching for a contract, budget spreadsheet, slide deck, ebook passage, or rich text note gets zero Matches.

## Goal

Add pure-Rust, read-only local **Interpreters** for `.docx`, `.xlsx`, `.pptx`, `.epub`, and `.rtf` so those **Items** are discovered, extracted safely within strict byte and decompression bounds, searchable via lexical FTS5, semantic embeddings, and reranking, and inspectable via bounded **Peek** on both macOS and Linux.

## Design choices

1. **Wire-stable `ItemMediaKind::Text`**: Classify `.docx`, `.xlsx`, `.pptx`, `.epub`, and `.rtf` as `ItemMediaKind::Text`. Catalog schema stays at v6, Tailnet peer protocol stays backward compatible with v0.5.0 peers, natural language "doc" / "document" queries match them automatically, and `--format docx|xlsx|pptx|epub|rtf` filters by exact extension via `media_facts.format`.
2. **Dedicated `InterpretationKind::DocumentText` (`document_text`) and `InterpreterStage::Document` (`document`)**: Extracted text is stored as `document_text` with versioned `interpreter_runs` tracking (`document_text@1`), included in FTS5, `text_embedding`, semantic search, Stage-1 reranker passages, bounded `Peek`, and `triage` labels (`"Document text"`).
3. **Pure Rust, zero external binaries**: Extract OOXML and EPUB ZIP containers with a bounded single-pass Rust ZIP reader on `flate2` + `crc32fast` plus `quick-xml` (all already in `Cargo.lock`), and parse RTF with a stateful Rust tokenizer using `encoding_rs` (already in `Cargo.lock`) for legacy codepages.
4. **Hard safety bounds**:
   - Never extract archive entries to disk; reject `..` path traversal in ZIP/OPF/relationship targets.
   - Cap compressed input size (`MAX_DOCUMENT_FILE_BYTES = 128 MiB`), ZIP entry scans (`MAX_ZIP_ENTRIES = 2_048`), single-entry decompression (`MAX_ENTRY_DECOMPRESSED_BYTES = 16 MiB`), total archive decompression (`MAX_TOTAL_DECOMPRESSED_BYTES = 32 MiB`), and final extracted text (`max_extracted_text_bytes()`, default `8 MiB`, override `EIDX_MAX_TEXT_BYTES`).
   - Return `InterpreterError::DocumentExtraction` on corrupt, truncated, encrypted, or over-limit documents so Sync records an Item error without aborting the Source or panicking.
   - Return `Ok(String::new())` for valid textless documents (such as image-only slides or empty documents) so idle Sync stays a no-op.
5. **Format extraction rules**:
   - **`.docx`**: Optional `docProps/core.xml` metadata (title, subject, creator, keywords), main document (`_rels/.rels` officeDocument target or `word/document.xml`), headers, footers, footnotes, endnotes, and comments. Preserve paragraphs, line breaks, tabs, and table cells; skip `<w:del>` deleted tracked changes and `<w:instrText>` field codes.
   - **`.xlsx`**: Optional core metadata, sheet names and order from `xl/workbook.xml` + `xl/_rels/workbook.xml.rels` (fallback sorted `xl/worksheets/sheet*.xml`), shared strings from `xl/sharedStrings.xml` (ignoring `<rPh>` phonetic runs), cell values (`t="s"`, `t="inlineStr"`, `t="b"`, `t="str"`, `t="e"`, numeric `<v>`, skipping raw `<f>` formulas), and optional `xl/comments*.xml`.
   - **`.pptx`**: Optional core metadata, slide order from `ppt/presentation.xml` + `ppt/_rels/presentation.xml.rels` (fallback numeric sort on `ppt/slides/slide*.xml`), slide text (`<a:t>`, paragraphs, tables), and linked speaker notes (`notesSlide` relationship, skipping slide-number placeholders).
   - **`.epub`**: Locate OPF via `META-INF/container.xml`, emit DC metadata (`dc:title`, `dc:creator`, `dc:subject`, `dc:description`), read XHTML/HTML spine chapters in reading order, skip `<head>`, `<script>`, and `<style>`, preserve block breaks and decode XML/HTML entities. Reject DRM-encrypted EPUBs (`META-INF/encryption.xml` referencing spine content) cleanly.
   - **`.rtf`**: Stateful group stack, skip non-body destinations (`\*`, `\fonttbl`, `\colortbl`, `\stylesheet`, `\pict`, `\object`, `\listtable`, `\listoverridetable`, `\revtbl`, `\rsidtbl`, `\datastore`, `\themedata`, `\colorschememapping`, `\latentstyles`, `\mmathPr`, etc.), extract `\info` title/author/subject/keywords, honor `\bin<N>` binary skips, `\uc<N>` + `\u<N>` UTF-16 (including surrogate pairs), `\ansicpg<N>` + `\'hh` hex byte runs via `encoding_rs`, and standard control symbols (`\par`, `\line`, `\tab`, `\cell`, `\row`, quotes, dashes).
6. **Connector & Backfill coverage**:
   - `LocalFolderConnector`: classify `docx`, `xlsx`, `pptx`, `epub`, `rtf` via one shared `DocumentFormat::from_path` helper.
   - `IcloudDriveConnector`: inherits `classify_extension`, keeping evicted `.icloud` placeholders metadata-only (`cloud_only: true`).
   - `RcloneConnector`: add MIME recognition for OOXML, EPUB, and RTF (`application/rtf`, `text/rtf`); sniff format on extensionless Items classified by MIME while never misclassifying explicit plain-text extensions (`.txt`, `.md`, etc.).
   - `AppleMessagesConnector`, `AppleMailConnector` (sidecars + embedded MIME parts), and `AppleNotesConnector`: include the five rich document formats as attachments.
   - `backfill.rs`: add `InterpreterStage::Document` backfill so future Interpreter version bumps and pre-existing `rclone` `text/rtf` Items cleanly upgrade to `document_text`, clear stale raw-RTF `text` rows, and invalidate `text_embedding` when extracted text changes.

## Test seams

1. **Direct Interpreter seam (`DocumentInterpreter::extract_text`)**: Unit tests with synthetic in-memory/temp `.docx`, `.xlsx`, `.pptx`, `.epub`, `.rtf` fixtures covering normal extraction, metadata, tables/notes/spine/Unicode/codepages, encrypted/corrupt errors, path traversal rejection, and ZIP-bomb decompression caps. Catches parser bugs and safety regressions directly; misses Catalog/Connector wiring.
2. **Catalog + Connector Sync/Search/Peek/Backfill seam (`tests/document_interpreters_e2e.rs`)**: End-to-end integration tests indexing synthetic `.docx`, `.xlsx`, `.pptx`, `.epub`, `.rtf` Items across LocalFolder, iCloud evicted placeholders, rclone (including legacy `text/rtf` backfill), Apple Mail/Messages/Notes attachments, lexical FTS5 search, `--format` filtering, semantic text embeddings, Stage-1 reranker passage retrieval, bounded `Peek`, idle Sync no-op, and version-bump backfill. Catches full pipeline wiring; misses CLI/MCP argument parsing.
3. **CLI & real binary verification seam (`verify-eidx.sh` + CLI search/peek tests)**: Runs compiled `eidx` against isolated temp Sources verifying read-only Source hashes, search, `--format`, and `peek`.

## Out of scope

- Legacy binary OLE2 Office formats (`.doc`, `.xls`, `.ppt`), OpenDocument (`.odt`/`.ods`/`.odp`), and Apple iWork (`.pages`/`.numbers`/`.key`) packages.
- Modifying `evals/corpus/` or `evals/baseline.json`.
- Catalog schema migrations or Tailnet peer protocol version changes.
