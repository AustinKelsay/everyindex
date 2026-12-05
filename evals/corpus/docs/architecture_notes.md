# Architecture Notes

## Key Boundaries
1. **Index-in-place (ADR 0002):** Never copy source Items into an internal vault; store native locators, Segment timestamps, and Interpretations.
2. **Two-stage Agent Retrieval (ADR 0004):** `search` returns compact Matches; `peek` returns bounded text excerpts, transcripts, Decisions, or JPEG keyframes on demand.
3. **Privacy Boundary (ADR 0006):** All Catalog storage and local Interpreters remain on-host on the Owner's Mac.
4. **RRF Hybrid Fusion:** Combines lexical FTS5 BM25 ranking with Clipstral cosine KNN ranking using Reciprocal Rank Fusion (`k = 60`).
