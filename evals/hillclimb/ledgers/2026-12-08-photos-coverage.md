# Photos coverage (branch `feat/photos-coverage`)

Aggregates only. Workflow: `evals/hillclimb/README.md`. Private data: `~/.local/share/everyindex/hillclimb/` (`climb5/` for this change).

## Goal

The broad-query climb (`2026-12-08-broad-queries.md`) ended with indexing gaps, not ranking gaps. In the Owner's live Catalog:

- **Photos images:** 3,182 of 5,278 had a visual embedding. All 2,096 without one have a small local thumbnail (about 480–780 px) under `resources/derivatives/masters/<bucket>/`. The Connector never looked there.
- **Photos videos:** none of the 593 had any Interpretation. None of them has the video file on this Mac (iCloud-optimized library). Every one has a local still: a `masters` poster and/or 640 px timed frames under `resources/derivatives/cvt/<bucket>/<uuid>/`.
- **iCloud Drive:** 48 Items, all dataless placeholders. Left alone by design: ADR 0002 and ADR 0009 forbid triggering downloads.

## Change

- `media.rs`: `masters/<bucket>` is the last preview directory for Images. The new `resolve_still_preview_in_root` gives a Video whose original isn't local its `masters` poster, else its middle `cvt` frame.
- `ScannedItem.still_preview`: `scan()` sets it, and `materialize()` returns the still. Sync interprets through `ScannedItem::for_interpretation()`, which reads the still as an Image (OCR, visual embedding). The Item row keeps `media_kind = video`. `peek --keyframe` renders the still instead of calling `ffmpeg`.
- **Nothing is downloaded** and the library is never written to. The e2e test snapshots the bundle to check this. When Photos later downloads an original, its size changes and the next Sync re-interprets it as a real video (speech, segments).

## Results (re-synced copy of the live Catalog, `climb5/`)

Sync: 0 errors on all four Sources. 2,658 Photos Items re-interpreted.

| Photos | before | after |
| --- | --- | --- |
| images with a visual embedding | 3,182 / 5,278 | 5,249 / 5,278 |
| videos with a visual embedding | 0 / 593 | 591 / 593 |
| videos with OCR text | 0 | 121 |

The remaining 29 images and 2 videos have no local file of any size.

### Owner's 20 requests (`set_eval.py`, default config, relevant in top 50)

Both runs are scored against the same grown pool. The pool now holds 510 judged-relevant Items, up from 445. Most of the new ones were unreachable before.

- **Total:** 338 → **348**.
- **Photo requests** (`h01`, `h05`, `h14`–`h17`): 137 → 148. Up: `h05` +8, `h16` +5, `h14` +3, `h17` +2. Down: `h15` −6, `h01` −1.
- **Video-with-sound request** (`h12`): 10 → 5. iCloud-only videos now compete with local ones, and nothing records which videos have sound. The metadata work that comes next addresses this.
- **Newly covered Items:** 193 of the default config's top-50 slots now hold newly covered Items. 65 of those were judged relevant, 22 of them videos.

### Private known-item gate

- **On its fixed snapshot** (`catalog.sqlite` / `catalog_sem.sqlite`, this build): CHECK PASS in both configs, all splits. Search code is unchanged.
- **On the re-synced copy:** CHECK FAIL in both configs, all on photo queries except one doc hit@1 (semantic test doc hit@1 −0.015).
  - **Semantic:** dev photo hit@1 0.661 → 0.571; test photo R@10 0.963 → 0.926, MRR −0.024; test all_positive hit@1 −0.011, R@10 −0.011, MRR −0.010.
  - **Lexical:** the same pattern.
  - **Photo queries:** 12 got worse and 1 got better.
- **Every Item that newly outranks a target is a newly covered Item** (35 in semantic, 3 of them videos).
- **The intruders resemble their targets.** Their Clipstral cosine to the target has a median of 0.775 (range 0.336–0.971; 8 are at or above 0.85). Random pairs of photos have a median of 0.402 and a 95th percentile of 0.632.
  - The known-item queries were written to describe one photo, at a time when similar shots from the same scene weren't searchable. Now they are, and they match.
  - This is a corpus change that the single-answer eval counts as a loss. It is not a ranking regression.
- **The committed baseline stays tied to its snapshot.** Re-basing the gate on the new corpus, or labelling near-duplicates as acceptable answers, is a separate decision for the Owner.

## Held-out checks

- Synthetic `eidx-eval`: both Baselines PASS.
  - `--suite all --visual` with Whisper.
  - `--semantic` retrieval key.
- `cargo test --all-features`: 249 passed, 0 failed. That includes the new Connector unit test and the e2e test for a still-only video.

## Not addressed here

- **iCloud Drive's 48 dataless Items.** They remain unanalysed by design. The Owner can mark folders "Keep Downloaded" in Finder.
- **Has-audio, duration, dimension and format metadata,** with search filters. `h12`, `h13` and `h18` need them. Next change.
