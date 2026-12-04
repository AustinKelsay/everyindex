# 01: Local folder indexing, OCR, and Search/Peek for text

**What to build:** Register a local Mac folder as a **Source**, index documents, PDFs, and screenshot text (via local OCR) into the in-place **Catalog** without copying source files, and expose `search` (returning compact **Matches**) and `peek` (returning bounded text/OCR excerpts and metadata) through the CLI so an **Agent** or **Owner** can find local files by exact words.

**Blocked by:** None for implementation dependencies; gated on resolving `.scratch/open-questions/issues/01-runtime-stack-and-model-hosting.md` and `.scratch/open-questions/issues/05-catalog-storage-and-vector-engine.md`.

**Status:** needs-info

- [ ] Registering a local folder indexes supported text, PDF, and image **Items** in place while storing only locators and **Interpretations** in the **Catalog**
- [ ] Re-running sync skips unchanged **Items**, updates modified **Items**, and marks removed/moved **Items** as stale
- [ ] `search` returns compact **Matches** (locator, **Source**, score, short snippet) without dumping full file contents
- [ ] `peek` returns bounded text/OCR excerpts and metadata for a chosen **Match**
- [ ] Automated end-to-end tests verify indexing, incremental re-sync, `search`, and `peek` against a temporary local fixture folder
