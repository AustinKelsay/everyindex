# 05: Local Catalog storage and hybrid vector/lexical engine

Type: research
Status: open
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
