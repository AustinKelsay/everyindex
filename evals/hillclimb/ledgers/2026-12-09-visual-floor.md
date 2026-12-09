# No-match visual floor: 0.21 → 0.24

Aggregates only. Workflow: `evals/hillclimb/README.md` and ADR 0013. Sets: the main private set (393 queries: 368 positives, 25 negatives) and the supplementary set (`baseline_extra.json`; 60 audio/video positives, 60 judge-verified negatives). Near-duplicates count as hits.

## Problem

On the supplementary negatives, search marked results as confident 40% of the time on dev and 57% on test, although the library holds nothing relevant. A dev-only diagnosis found that 11 of the 12 confident dev negatives were confident on one signal only: a visual (Clipstral text-to-image) top cosine between 0.21 and 0.24. None had an exact lexical match or a confident dense match.

## Change

`NO_MATCH_VISUAL_COSINE` goes from 0.21 to 0.24. Only the `confident` flag changes, along with strict `Catalog::search`, which returns nothing when not confident; triage by query uses it. CLI and MCP search return the same closest Matches in the same order as before, with the not-confident note. The 0.24 value was chosen on dev. Test was checked once and nothing was tuned after it.

`visual_only_matches_below_the_floor_are_flagged_and_above_it_are_confident` (`tests/semantic_search_e2e.rs`) fails at 0.21, where a visual-only match at 0.225 is confident, and passes at 0.24.

## Results

All six all-split gates passed (`CHECK PASS`). They covered the main set and the supplementary set, each in the lexical, semantic and rerank configs, run against disposable copies of the fixed snapshots.

`neg_fp` (confident results on queries with no answer):

| Set | Config | Dev | Test |
| --- | --- | --- | --- |
| main | semantic, rerank | 0.077 → 0.000 | 0.167 → 0.000 |
| supplementary | semantic, rerank | 0.400 → 0.133 | 0.567 → 0.167 |
| both | lexical | 1.000 (unchanged) | 1.000 (unchanged) |

Lexical is unchanged because the cutoff needs dense search, which the lexical config turns off.

**Cost.** Some real visual-only matches in the 0.21–0.24 band are now flagged as not confident. Their rank is unchanged, so hit@1, R@10 and MRR are unaffected. Counts of positives whose flag flips, semantic and rerank configs (the same queries in both):

| Split | Main set | Supplementary set |
| --- | --- | --- |
| dev | 11 (7 photo, 3 AV, 1 doc) of 187 | 2 AV of 32 |
| test | 5 photo of 181 | 3 AV of 28 |

No ranking metric changed in the lexical or semantic configs. In the main set's rerank config, one dev doc query moved up to rank 1: dev hit@1 0.668 → 0.674. The floor cannot change ranks, so this is reranker run-to-run variation. It was captured in the regenerated baseline rather than claimed as a gain.

## Baselines

Both `baseline.json` and `baseline_extra.json` were regenerated from these runs. Their `git_sha` reads `5fdfb6e`, because the runs used this change as an uncommitted working tree on that commit. Latency fields moved with machine load.

## Privacy

Only aggregates and counts were read. No query text, Item text, path or snippet was printed or committed.
