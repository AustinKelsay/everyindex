# Near-duplicates in the known-item gate (branch `hillclimb/near-duplicates`)

Aggregates only. Workflow: `evals/hillclimb/README.md` (step 1b). Private data: `~/.local/share/everyindex/hillclimb/`.

## Problem

After the Photos coverage change (`2026-12-08-photos-coverage.md`), the known-item gate failed on a re-synced snapshot. Newly searchable photos outranked the single labelled target. The Owner chose to count near-duplicates of a target as correct answers, and to move the gate to the re-synced snapshot.

## Labels (`label_equivalents.py`)

- **Candidates:** for each of the 220 photo and screenshot queries, up to 15 images with a Clipstral cosine of at least 0.80 to the target. That gives 1,927 pairs.
- **Judge:** the local oMLX vision model (`Qwen3.6-35B-A3B-8bit`) sees target and candidate together. It is asked whether the candidate is the same shot or screen: a burst, retake, or edited, cropped or resized copy, or a second capture of essentially the same screen. A different moment at the same place, or a different screen of the same app, does not count.
- **Result:** 273 pairs judged the same, giving 102 of the 220 queries at least one equivalent.
  - **Photos:** 167 of 1,534 pairs. Same pairs have a median cosine of 0.984 (p10 0.951), against 0.881 for pairs judged different.
  - **Screenshots:** 106 of 393 pairs. Same pairs have a median cosine of 0.988, against 0.916 for different.
  - Only 18 of the same photo pairs involve an Item newly covered by the Photos change. The rest were already in the old snapshot.
- **Consistency:** 120 random pairs (60 judged same, 60 different) were re-asked with the images swapped. The judge agreed with itself on 56 of the 60 same pairs and 56 of the 60 different pairs.

## Effect (test split, semantic config, hit@1 / MRR@20)

| bucket | old snapshot, strict | old, near-dups counted | re-synced, strict | re-synced, near-dups counted |
| --- | --- | --- | --- | --- |
| all positives (n=181) | 0.619 / 0.735 | 0.691 / 0.784 | 0.608 / 0.726 | **0.680 / 0.775** |
| photo (n=54) | 0.685 / 0.785 | 0.704 / 0.794 | 0.667 / 0.761 | **0.685 / 0.775** |
| screenshot (n=54) | 0.481 / 0.634 | 0.704 / 0.787 | 0.481 / 0.634 | **0.704 / 0.787** |

The lexical config moves the same way: test screenshot hit@1 0.556 → 0.741.

- **Most of the screenshot gap was the eval.** Climb 3 found semantic search slightly behind lexical on screenshots. Counting duplicate screenshots lifts test screenshot hit@1 from 0.48 to 0.70 with no change to search. Those duplicates were in the old snapshot all along.
- **Near-duplicates explain only part of the photo drop.** On the re-synced snapshot, counting them recovers test photo hit@1 to its old strict value (0.685). Measured against the old baseline, four small losses remain:
  - dev photo hit@1 −0.054 (n=56);
  - dev photo MRR −0.047;
  - test photo R@10 −0.019 (one query);
  - semantic test doc hit@1 −0.015 (one query).

  Each comes from a newly searchable photo that resembles the target without being a copy of it, which is a real ranking question on the larger corpus. They are now part of the starting point.

## Decision

- **Gate setup:** it runs on the re-synced snapshot (2026-12-08) with near-duplicates counted. The previous snapshot is archived under `$H/snapshots/2026-12-07/`.
- **`baseline.json`:** regenerated from the two re-synced runs with near-duplicates counted (`lexical`, `semantic`). It records the labels' SHA-256, so a run scored with other labels is refused (exit 2).
- **Same query set:** a new snapshot no longer forces a new query set. Labelling near-duplicates on it is enough.
- **Result fields:** `rank` counts near-duplicates; `rank_target` keeps the strict rank. `--no-equivalents` scores strictly.

## Next

Group near-duplicates into one result (`+N similar`) in `search`. The labels above are the ground truth for measuring it.
