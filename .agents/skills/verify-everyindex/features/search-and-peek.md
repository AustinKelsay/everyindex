# Search and Peek

Two-stage retrieval lets an Owner find matching **Items** or **Segments** across PDFs, Markdown, plain text, screenshots (Apple Vision OCR), and media metadata with `eidx search`, then inspect bounded excerpts, media facts, or JPEG keyframes on demand with `eidx peek` without dumping whole files or altering Sources.

## Sub-features

- `search-lexical-doc` finds matching PDFs and Markdown notes with ranked compact **Matches** (`--json` and human-readable CLI output).
- `search-ocr-screenshot` finds screenshots indexed via macOS Apple Vision OCR.
- `search-media-filter` lists or narrows Items by `--kind`, `--format`, or `--min-width` without requiring text terms.
- `search-empty` returns an empty result cleanly (`[]` in JSON, `No matches.` in text) for a query with no matches.
- `peek-bounded-excerpt` returns a bounded text excerpt for a returned locator and paginates with `--max-chars` and `--offset`.
- `peek-keyframe` extracts a bounded JPEG keyframe with dimensions and base64 payload for an image or video locator.

## How to get to it (user POV)

- Run `eidx search "<query>" [--source <NAME>] [--kind <KIND>] [--json]` in a terminal.
- Run `eidx search --kind <KIND> [--format <EXT>] [--min-width <PX>]` without a query to list matching Items newest first.
- Run `eidx peek "<locator>" [--max-chars <N>] [--offset <N>] [--keyframe] [--json]` in a terminal.

## Driving it with verify-eidx.sh

Preconditions:

- Baseline run is initialized and `.agents/skills/verify-everyindex/scripts/verify-eidx.sh doctor --run-dir "$RUN_DIR"` reports `ok: true` with `corpus` synced (`active_items >= 25`).
- The seeded corpus includes `docs/q4_canary_postmortem.pdf`, `docs/project_roadmap.md`, `screenshots/Conference Schedule Austin 2026.png`, and `photos/ocean_lighthouse_art.png`.

- **Lexical document search (JSON).** Search for `canary postmortem`. Run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/search-and-peek/search-canary-json.json" -- search "canary postmortem" --source corpus --json`. Exit code `0` and stdout JSON array contain a Match whose `locator` ends with `docs/q4_canary_postmortem.pdf` and whose `snippet` is non-empty.
- **Human-readable search output.** Run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/search-and-peek/search-roadmap-text.json" -- search "Clipstral" --source corpus`. Exit code `0` and stdout contain formatted `[score] (corpus:...)` lines referencing `project_roadmap.md` or `architecture_notes.md`.
- **Media-only filter listing.** List PNG images in the corpus without a query string. Run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/search-and-peek/search-images.json" -- search --source corpus --kind image --format png --limit 5 --json`. Exit code `0` and stdout JSON contain up to 5 Matches, all ending in `.png`.
- **Empty search state.** Search for an absent token. Run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/search-and-peek/search-empty-json.json" -- search "zxqv_no_such_token_999" --source corpus --json` and `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/search-and-peek/search-empty-text.json" -- search "zxqv_no_such_token_999" --source corpus`. Exit code `0`; JSON stdout is `[]` and text stdout is `No matches.`.
- **Bounded Peek with pagination.** Pass the exact `locator` from the `canary postmortem` Match (`$RUN_DIR/corpus/docs/q4_canary_postmortem.pdf`). Run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/search-and-peek/peek-page1.json" -- peek "$RUN_DIR/corpus/docs/q4_canary_postmortem.pdf" --max-chars 120 --offset 0 --json` and `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/search-and-peek/peek-page2.json" -- peek "$RUN_DIR/corpus/docs/q4_canary_postmortem.pdf" --max-chars 120 --offset 120 --json`. Both exit `0`; page 1 reports `offset == 0`, text length `<= 120`, and page 2 reports `offset == 120` with the next text slice.
- **Keyframe Peek.** Extract a bounded JPEG keyframe for a corpus image. Run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh cli --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/search-and-peek/peek-keyframe.json" -- peek "$RUN_DIR/corpus/photos/ocean_lighthouse_art.png" --keyframe --keyframe-max-dim 256 --json`. Exit code `0` and stdout JSON include a `keyframe` object with `mime_type == "image/jpeg"`, `width <= 256`, `height <= 256`, and non-empty base64 data.
- **Verify read-only invariant.** Run `.agents/skills/verify-everyindex/scripts/verify-eidx.sh check-readonly --run-dir "$RUN_DIR" --record "$EVIDENCE_DIR/search-and-peek/readonly.json"`. Exit code `0` and `"ok": true`.

## Gotchas

- `evals/corpus/media/Screen Recording 2026-11-18 at 4.22.56\u202fPM.mov` and macOS screenshot filenames contain a narrow no-break space (`U+202F`) before `AM`/`PM`. Copy the exact `locator` returned by `eidx search --json` instead of retyping it.
- Baseline verification disables semantic search and reranking (`EIDX_SEMANTIC=0 EIDX_RERANK=0`) for speed and determinism. When verifying semantic or reranked search, initialize with `--with-semantic` / `--with-rerank` and verify `ollama_clef` / `semantic_search` / `rerank_model` are `ok` in `eidx doctor --json` first; if unavailable, report the unmet precondition instead of weakening assertions.
- Apple Vision OCR runs only on macOS. On Linux hosts, `apple_vision_ocr` reports `warn` in `eidx doctor --json` and screenshot OCR searches will not match; report the platform precondition rather than treating it as a lexical pass.
