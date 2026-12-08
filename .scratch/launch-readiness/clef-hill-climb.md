# Clef hill-climb ledger (clef-flash unless noted; `eidx-eval run --suite clef --no-baseline`)

Each config run twice; results were bit-identical run to run (probabilities identical to 2 decimals), so run-to-run variance ~0. p50 latency varies with Ollama warm-up (first run ~400 ms cold, repeat ~55 ms), so it is not a signal.
Cases: 6 clutter, 14 keepers, 18 category-labelled.

| # | Change to Decision input | Clutter @0.85 | Keeper FP | Category | Stacktrace yes-prob (01/02) | Verdict |
|---|---|---|---|---|---|---|
| 0 | Baseline: `File: <path> (<kind>)` + unlabelled joined text | 4/6 | 0/14 | 12/18 | .67/.73 | reference |
| 1 | Header: `File name` / `Folder` / `Media kind` lines | 4/6 | 0/14 | 14/18 | .76/.78 | helps category |
| 2 | Labelled sections only (OCR / PDF text / File contents / Transcript) | 4/6 | 0/14 | 12/18 | .70/.74 | neutral alone |
| 3 | 1 + 2 (KEPT) | 4/6 | 0/14 | 15/18 | .76/.79 | best category |
| 4 | 3 + `Size: N KB` | 4/6 | 0/14 | 14/18 | .76/.79 | dropped (no gain; max keeper yes-prob rose .49 -> .55) |
| 5 | 3 but drop OCR when an image is attached | 4/6 | 0/14 | 15/18 | .74/.76 | dropped (loses info, no gain) |
| 6 | 3 + `Modified: N days ago` | 2/6 | 0/14 | 14/18 | .76/.78 | dropped (hurts, and time-dependent = non-reproducible) |
| 7 | 3 with `Path: <relative_path>` instead of name+folder | 4/6 | 0/14 | 14/18 | .72/.77 | dropped |
| 8 | 3 without the Folder line | 4/6 | 0/14 | 14/18 | .81/.82 | dropped (folder helps category; stacktraces still < .85) |
| 9 | 3 with metadata header placed after the text | 4/6 | 0/14 | 15/18 | .72/.77 | dropped (no gain) |
| - | Image max dim | n/a | | | | corpus images are 960x600, already below the 1024 cap, so no effect possible here; untested |
| - | Text truncation | n/a | | | | not tried: no corpus text is long, and an arbitrary cap is disallowed |

27B `--clef-model clef` (comparison only):
| config | Clutter | Keeper FP | Category | p50 |
|---|---|---|---|---|
| old input | 6/6 | 0/14 | 16/18 | ~1735 ms |
| new input (3) | 6/6 | 0/14 | 15/18 | ~1740 ms |

Kept: #3, schema version bumped to "2". Clutter recall on clef-flash is unchanged at 4/6: the two stacktrace misses sit at ~.76-.79 and no generic context change crossed 0.85.
