# 02: Clipstral visual and video Segment search

**What to build:** Add the local Clipstral **Interpreter** to embed images and bounded video **Segments** (split from longer screen recordings and video clips with keyframe extraction) into the **Catalog**, enabling natural-language visual search, image-to-image similarity search, and single-keyframe `peek` at exact video timestamps.

**Blocked by:** 01: Local folder indexing, OCR, and Search/Peek for text (and `.scratch/open-questions/issues/02-clipstral-and-clef-local-mlx-benchmark.md`).

**Status:** needs-info

- [ ] Videos and screen recordings are sliced into bounded **Segments** (within Clipstral's ~1-minute window) with `(start_ms, end_ms)` timestamps recorded in the **Catalog**
- [ ] Natural-language visual queries retrieve matching images and specific video **Segments** alongside lexical hits in unified `search`
- [ ] Passing a reference image path to `search` returns visually similar **Items** and **Segments**
- [ ] `peek` on a video **Segment** **Match** returns a bounded representative keyframe plus timestamp locator without returning the raw video file
- [ ] Deterministic stub-Interpreter tests verify **Segment** alignment and ranking, and a local Apple Silicon integration check verifies real Clipstral embeddings
