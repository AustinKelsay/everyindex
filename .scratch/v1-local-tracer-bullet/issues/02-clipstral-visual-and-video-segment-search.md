# 02: Clipstral visual and video Segment search

**What to build:** Add the local Clipstral **Interpreter** behind a narrow disposable Python (`uv` + `mlx-vlm`) helper running `notnotsamuel/mistral-multimodal-embed-1B-MLX` to embed images and bounded video **Segments** (16-frame sampling via `ffmpeg`, 1,024-dim vectors in `sqlite-vec`), enabling hybrid RRF natural-language visual search, image-to-image similarity search, and single-keyframe `peek` at exact video timestamps.

**Blocked by:** 01: Local folder indexing, OCR, and Search/Peek for text.

**Status:** done (merged `d1470fb`, code-review fixes `e4f00f1`)

- [x] Videos and screen recordings are sliced into bounded **Segments** (within Clipstral's ~1-minute window) with `(start_ms, end_ms)` timestamps recorded in the **Catalog**
- [x] Natural-language visual queries retrieve matching images and specific video **Segments** alongside lexical hits in unified `search`
- [x] Passing a reference image path to `search` returns visually similar **Items** and **Segments**
- [x] `peek` on a video **Segment** **Match** returns a bounded representative keyframe plus timestamp locator without returning the raw video file
- [x] Deterministic stub-Interpreter tests verify **Segment** alignment and ranking, and a local Apple Silicon integration check verifies real Clipstral embeddings
