# 01: Local folder indexing, OCR, and Search/Peek for text

**What to build:** Bootstrap the Rust workspace and single-file SQLite + FTS5 + `sqlite-vec` **Catalog**, register a local Mac folder as a **Source** (targeting `~/Desktop/Screens` + `~/Downloads`), index documents, PDFs, and screenshot text (via native macOS Apple Vision OCR) in place without copying source files, and expose `search` (returning compact **Matches**) and `peek` (returning bounded text/OCR excerpts and metadata) through the CLI.

**Blocked by:** None (can start immediately).

**Status:** done (merged `520db0c`, code-review fixes `e4f00f1`)

- [x] Registering a local folder indexes supported text, PDF, and image **Items** in place while storing only locators and **Interpretations** in the **Catalog**
- [x] Re-running sync skips unchanged **Items**, updates modified **Items**, and marks removed/moved **Items** as stale
- [x] `search` returns compact **Matches** (locator, **Source**, score, short snippet) without dumping full file contents
- [x] `peek` returns bounded text/OCR excerpts and metadata for a chosen **Match**
- [x] Automated end-to-end tests verify indexing, incremental re-sync, `search`, and `peek` against a temporary local fixture folder
