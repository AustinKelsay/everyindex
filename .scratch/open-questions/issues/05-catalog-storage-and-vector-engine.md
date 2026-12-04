# 05: Local Catalog storage and hybrid vector/lexical engine

Type: research
Status: resolved
Blocked by: None

## Question

Which local embedded storage engine best serves the **Catalog** without requiring a heavy background database server?

Requirements to evaluate against:
- Single local directory/file footprint with easy backup and zero Docker overhead.
- Fast hybrid retrieval combining exact lexical search (OCR + transcripts + filenames), multimodal vector search (Clipstral image/video **Segment** embeddings), and structured filtering on versioned **Decisions** (label + confidence score) and **Source** locators.
- Clean support for the append-only **Action journal** and incremental sync state.

Primary candidates:
- **SQLite + FTS5 + `sqlite-vec`** (or `usearch` sidecar)
- **LanceDB** (embedded multimodal vector + full-text + metadata)
- **DuckDB** (embedded analytics + FTS + VSS)

Deliverable: Recommend one **Catalog** engine with concrete trade-offs to inform ticket `01` and unblock v1 ticket `01`.

## Answer

Use **SQLite + FTS5 + `sqlite-vec`** as the single-file local **Catalog** engine.

- Fits ADR 0002 (stores only locators, text/transcripts, 1,024-dim Clipstral vectors, versioned **Decisions**, sync state, and the transactional **Action journal**—no raw media blobs).
- Zero background database server, trivial local backups, fast hybrid BM25 + SIMD vector search well past hundreds of thousands of **Items**/**Segments** on Apple Silicon, and easy to swap out just the vector layer later if scale ever requires ANN indexing.
