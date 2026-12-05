# 03: Local speech-to-text Interpreter for audio and video Segments

**What to build:** Add a local speech-to-text **Interpreter** that transcribes spoken audio in video and audio **Items**, aligns transcript text to **Segment** timestamps in the **Catalog**, and makes spoken words searchable and inspectable via `search` and `peek`.

**Blocked by:** 01: Local folder indexing, OCR, and Search/Peek for text; 02: Clipstral visual and video Segment search.

**Status:** done (merged `78f8270`, code-review fixes `e4f00f1`)

- [x] Audio files and video **Items** with audio tracks produce local transcripts aligned to **Segment** time ranges without sending audio off-host
- [x] Silent screen recordings (no audio track or no speech) complete cleanly without error or bogus transcript noise
- [x] `search` matches spoken phrases and returns the exact **Segment** timestamp locator
- [x] `peek` exposes a bounded transcript window for a matched **Segment**
- [x] Automated tests cover speech matching, silent-video handling, and timestamp alignment
