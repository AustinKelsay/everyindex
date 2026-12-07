# Single-file SQLite + FTS5 + sqlite-vec Catalog

The local **Catalog** uses a single SQLite database with native FTS5 for BM25 keyword search and `sqlite-vec` for 1,024-dimensional Clipstral embeddings, storing **Item** locators, **Segment** timestamps, extracted text/transcripts, versioned **Decisions**, sync state, and the transactional **Action journal** together. Because ADR 0002 forbids storing raw media blobs in the **Catalog**, SQLite gives ACID safety and zero background server overhead while staying fast up to roughly 500k vectors on Apple Silicon.

## Considered Options

- **LanceDB:** Rejected for v1 because its main advantages—storing raw multimodal blobs and disk-based ANN beyond millions of vectors—are unnecessary under ADR 0002 and add friction for transactional sync and **Action journal** writes.
- **DuckDB:** Rejected because its OLAP focus is a weaker fit than SQLite for frequent small incremental sync updates and transactional undo logs.

## Consequences

- Hybrid lexical + vector ranking is implemented via Reciprocal Rank Fusion (RRF) inside SQL/Rust. If a library ever outgrows `sqlite-vec` brute-force SIMD latency, only the vector table needs swapping.

## Amendments / Current State

- Concurrency: WAL journal mode plus a 15 s `busy_timeout`. **Sync** writes serialize on an advisory `<catalog>.mutation.lock` file while reads stay concurrent, so `eidx watch`, the `launchd` LaunchAgent, and live MCP sessions coexist.
- The `interpreter_runs` table (ADR 0003 amendment) lives in the same file.
- ADR 0011 removed the **Action journal** tables. The **Catalog** now holds `sources`, `items`, `segments`, `interpretations` (+ `interpretations_fts`), `interpreter_runs`, `embeddings` (+ `vec_embeddings`), and `decisions`. The default path is `~/.local/share/everyindex/catalog.sqlite` (override with `--catalog` or `EIDX_CATALOG`).
