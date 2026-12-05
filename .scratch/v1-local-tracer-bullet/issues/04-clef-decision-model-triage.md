# 04: Clef Decision model triage and filtering

**What to build:** Integrate Cloudflare's local multimodal **Decision model** (Clef via existing local Ollama `/v1/systemone`, defaulting to `clef-flash` 9B and configurable to `clef` 27B) as an **Interpreter** in Rust that evaluates **Items** and **Segments** against typed questions (`noul` yes/no, `choice`, `score`), stores calibrated **Decisions** in SQLite, and allows **Agents** to filter `search` results by **Decision** outcome and confidence threshold or run ad-hoc triage questions over a **Match** set.

**Blocked by:** 01: Local folder indexing, OCR, and Search/Peek for text; 02: Clipstral visual and video Segment search.

**Status:** done (merged `707b71f`, code-review fixes `e4f00f1`)

- [x] Local Clef **Interpreter** evaluates `yes/no`, `choice`, and `score` questions over text and image/keyframe inputs, returning calibrated probabilities without generative prose
- [x] Stored **Decisions** are versioned by question schema and model ID in the **Catalog** and inspectable via `peek`
- [x] `search` supports filtering by **Decision** label and minimum confidence score (for example, clutter screenshots >= 0.85)
- [x] An optional triage pass can score a long list of text messages or candidate **Items** to select only high-priority ones for downstream inspection or optional summarization
- [x] Automated tests verify calibrated schema enforcement, confidence filtering, and deterministic stub behavior plus a local Clef smoke test
