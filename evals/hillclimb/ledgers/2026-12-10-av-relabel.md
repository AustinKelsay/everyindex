# Count near-identical audio/video clips as hits (supplementary set, #4 fix A)

## In plain words

The owner approved changing the answer key: if a clip is almost the same clip as the one a query was written for, finding it should count. I applied one rule to every audio/video query, hits and misses, dev and test. The rule found 12 acceptable clips for 4 of the 60 queries. **No score moved.** In all three configs, every hit@1, R@10 and MRR@20 is identical before and after, overall and in every group.

The 4 queries that got labels were already ranked the same either way (3 at rank 1, 1 at rank 4 with the target itself). The clips that beat the target on the dev misses were not labelled, because the local model did not say "same clip" in both directions. The new `baseline_extra.json` therefore has the same numbers as before, with a new labels fingerprint. The main set was not touched and its gate passes.

## The rule (fixed before any score was looked at)

- Targets: every audio/video target of the 60 positive queries in the supplementary set. Audio-only targets (8 queries; the 11 audio items have no visual vector) get **no new labels**. Every video target has a vector.
- Candidates: video items with Clipstral item-to-item cosine of at least 0.80 to the target, at most 15 per target (same floor and cap as the image labeller). Candidates come from the cosine alone, never from search results or ranks, so the labels do not depend on any search config.
- Judge: the local vision model (`Qwen3.6-35B-A3B-8bit`, temperature 0) sees one keyframe of each clip and is asked "same shot or clip?". A candidate counts only when it says yes in **both** orders (A against B, and B against A).
- Existing labels are kept (there were none). Exact byte-identical copies already counted before this change and still do.
- `label_equivalents.py --av` implements this (new flag; image behaviour is unchanged). Unit tests: `test_label_equivalents.py`.

## A mistake in the first run, fixed

The first run read only item-level vectors, which dropped 13 on-screen-text video targets whose pictures are embedded per segment (video keyframes) and left only 46 distinct targets. The lookup now uses the item-level vector when there is one, otherwise the mean of the item's segment vectors (`combine_vectors`, with a test). The rule is unchanged. The result is the same 15 pairs and the same 12 labels (identical file SHA-256), and no score moved.

## Counts

| | n |
| --- | --- |
| Audio/video positive queries | 60 (dev 32, test 28) |
| Targets with a visual vector | 59 (every video target; the 8 audio-only queries have none) |
| Candidate pairs (cosine 0.80 or more, cap 15) | 161 |
| Directed judgments made | 296 (38 said same) |
| Pairs judged same in both orders | 15 |
| Locators added | 12 |
| Queries gaining at least one equivalent | 4 of 60 |

By split and group (queries / with a visual vector / gained equivalents):

| Split | Group | Queries | With vector | Gained |
| --- | --- | --- | --- | --- |
| dev | on-screen text (video) | 13 | 13 | 1 |
| dev | picture only (video) | 14 | 14 | 0 |
| dev | transcript (audio) | 5 | 0 | 0 |
| test | on-screen text (video) | 11 | 11 | 1 |
| test | picture only (video) | 14 | 14 | 2 |
| test | transcript (audio) | 3 | 0 | 0 |

14 pairs were "same" in one order only and were not counted. Of the 7 dev and test misses (rerank) that have a video rival at cosine 0.80 or more above the target, the model said "same" in neither order for 6 and in one order only for 1, so none is labelled. Both clips at cosine 0.98 that the #13 investigation found are **videos** (not Photos images), are in the candidate set, and were judged "not same" in both orders. Had they been Photos images they would correctly stay out under the video-only rule. Every judged item had a keyframe, so these are real model verdicts, not missing frames.

## Fingerprint of the labels

- Old `equivalents_extra.json` SHA-256: `0d6333b8d9c4893b793ebc8bb2dcffcdf434217cae9063681f066aa47e783c8b` (empty labels)
- New `equivalents_extra.json` SHA-256: `d92fed10816ff12c69bea0fe1ae9cff8157bf2237ce37c6ad68a31657b1a5c86`
- Query file SHA-256 (unchanged): `42ae47758562faef47f35ca5d74d06eea292ac588a430a2af0421d2271f9f173`

## Before and after

Old numbers reproduce the committed `baseline_extra.json` (check passes). Each row: n, then hit@1, R@10, MRR@20 before; the "after" values are **identical in every row**, so they are listed once.

| Config | Split | Group | n | hit@1 | R@10 | MRR@20 |
| --- | --- | --- | --- | --- | --- | --- |
| lexical | dev | all av | 32 | 0.562 | 0.844 | 0.669 |
| lexical | dev | on-screen text | 13 | 0.615 | 1.000 | 0.776 |
| lexical | dev | picture only | 14 | 0.643 | 0.857 | 0.726 |
| lexical | dev | transcript | 5 | 0.200 | 0.400 | 0.235 |
| lexical | test | all av | 28 | 0.607 | 0.964 | 0.726 |
| lexical | test | on-screen text | 11 | 0.545 | 1.000 | 0.720 |
| lexical | test | picture only | 14 | 0.714 | 1.000 | 0.804 |
| lexical | test | transcript | 3 | 0.333 | 0.667 | 0.389 |
| semantic | dev | all av | 32 | 0.500 | 0.875 | 0.643 |
| semantic | dev | on-screen text | 13 | 0.385 | 1.000 | 0.624 |
| semantic | dev | picture only | 14 | 0.643 | 0.857 | 0.711 |
| semantic | dev | transcript | 5 | 0.400 | 0.600 | 0.500 |
| semantic | test | all av | 28 | 0.643 | 1.000 | 0.757 |
| semantic | test | on-screen text | 11 | 0.455 | 1.000 | 0.632 |
| semantic | test | picture only | 14 | 0.714 | 1.000 | 0.804 |
| semantic | test | transcript | 3 | 1.000 | 1.000 | 1.000 |
| rerank | dev | all av | 32 | 0.625 | 0.906 | 0.730 |
| rerank | dev | on-screen text | 13 | 0.615 | 1.000 | 0.782 |
| rerank | dev | picture only | 14 | 0.643 | 0.857 | 0.711 |
| rerank | dev | transcript | 5 | 0.600 | 0.800 | 0.650 |
| rerank | test | all av | 28 | 0.643 | 1.000 | 0.762 |
| rerank | test | on-screen text | 11 | 0.455 | 1.000 | 0.644 |
| rerank | test | picture only | 14 | 0.714 | 1.000 | 0.804 |
| rerank | test | transcript | 3 | 1.000 | 1.000 | 1.000 |

Zero per-query ranks changed in any config. Negatives and the other modalities do not use these labels. Both splits were scored for the baseline, as expected for a labelling change; nothing was tuned.

## Gates

- `baseline_extra.json` rewritten with `--write-baseline` from the three new result files (lexical, semantic, rerank). Only the labels fingerprint, version fields and latency changed.
- Main set (`queries.json`, `equivalents.json`, unchanged) against `baseline.json`: lexical CHECK PASS, semantic CHECK PASS, rerank CHECK PASS.

## Query cleanup: considered, not done

The owner also asked about cleaning up vague questions. Dropping or rewording queries because a local model judged a rival to be as good as the target would remove exactly the cases the search finds hard, and so would inflate the score. It also would not be one rule applied identically to hits and misses. Fix A changes only the answer key. Fix B (#4) is measured against these labels.

## Reading the result

The rule is strict by design (both orders). Of the 7 misses with a close video rival, 1 was "same" in one order only. Loosening to either order would change the labels and must be decided on its own, before looking at scores. Only 2 of the 22 dev and test misses have a target with no visual vector (audio), so the lack of vectors is no longer a limit.
