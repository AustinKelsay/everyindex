# Describe video pictures in words with a local vision model (#4, fix B)

## In plain words

Some videos can only be found by what you see in them: no speech, no words on screen. Search could not match those. So I tried this: a small vision model that runs on the Mac looks at a still from each video and writes one short sentence. The sentence is saved as a note on the video, and search uses it.

It helped on the set I tuned on and did not help on the set I kept hidden. On the tuning set (32 audio/video questions), the right clip came first 20 times before and 26 times after. On the hidden set (28 questions), it came first 18 times before and 17 times after. Photo questions also got a little worse (2 fewer first places out of 54 on the hidden set). The photo checks are a hard gate, and three of the six gates fail with captions on.

The owner decided to drop it (2026-12-10): the code was built and tested in PR #15, but that PR was closed unmerged, so `--captions` does not exist on main. This Ledger keeps the numbers. The writeup of what was learned is below. Everything here is counts. No caption, query or file name is in this file.

A bug found by the gates: the first version also put the caption words in the normal full-text index. That moved the scores of unrelated results by a tiny amount and caused one extra lexical gate failure. The fix (captions are not in the full-text index at all) was in the PR #15 code, and the gates below ran after the fix.

## Setup

- Catalog copies under `$H/av6/` (never the live Catalog). Base copy reproduces the committed baselines (gates PASS with captions off: main lexical, main semantic, main rerank, supplementary semantic and rerank).
- Supplementary set: 60 audio/video queries (dev 32, test 28); dev: speech 5, on-screen text 13, picture only 14. Main set: dev 187 positives, test 181.
- Videos captioned: 668 Items (715 keyframes). 6 iCloud-only videos plus about 5 more cloud-only were skipped, 3 videos with no picture got a marker only. Photos-video stills count as keyframes (591 of the 668).
- Tuned on dev only. The test split was looked at once, with the six gates, on the final variant. One later re-run happened only because of the full-text bug above (no tuning).

## Variants (dev; AV = supplementary AV hit@1 out of 32; photo = main dev photo hit@1 out of 56; base: AV lexical 18, semantic 16, rerank 20; photo 34 for all)

| # | Variant | AV rerank | Photo rerank | Verdict |
| --- | --- | --- | --- | --- |
| v1 | `qwen3-vl:4b` (thinking model) | - | - | Aborted: blank captions, about 8 s per Item |
| v1_4b_p1 | 4b-instruct, long prompt, captions fully in lexical and dense | 23 | 14 | Photos wrecked (22 of 56 photo queries now returned a captioned video first) |
| | same, caption lexical and dense weights 0.25 / 0.1 / 0 | 18-21 | 37 at 0 | Photos recover only as the AV gain goes away |
| | separate caption chunk, dense floor 0.60, lexical off | 24 | 27 | Photo regressed |
| | floor 0.64 / 0.67 / 0.70 / 0.80, lexical off | 23 / 21 / 21 / 19 | 31 / 33 / 33 / 35 | Trade-off is steep |
| | lexical 0.1 with floor 0.65 to 0.75 | 19-20 | 33-34 | Flat |
| v2_2b_p1 | 2b-instruct, long prompt, raw | 22 | 12 | Photos wrecked |
| | floor 0.60 / 0.70, lexical off | 24 / 23 | 23 / 34 | |
| | lexical 0.1 and 0.3 with floor 0.70 | 20 / 19 | 36 / 25 | |
| v3_8b_p1 | 8b-instruct, long prompt, floor 0.60 / 0.70 | 23 / 20 | 21 / 34 | Bigger is not better |
| v4_4b_p2 | 4b-instruct, short prompt (8 to 15 words), floor 0.60 / 0.70 | 23 / 23 | 26 / 35 | |
| v5_2b_p2 | 2b-instruct, short prompt, all keyframes, floor 0.60 | 26 | 24 | Photo regressed |
| | **same, floor 0.70, captions not ranked lexically** | **26** | **34** | Chosen (dev). Reranker not reading captions: 21. |
| v6_2b_p2_first | same, first keyframe only (496 s) | 26 | 34 (doc 47) | Same as v5; every keyframe kept for coverage |
| final_2b | shipped code, no experiment knobs, full-text rows removed | 26 | 34 | Gates run on this |

Lexical-only photo hit@1 on dev by caption lexical weight: weight 1: 17, 0.3: 25, 0.1: 32, 0.03: 34, off: 34 (base 34). Hence captions are not ranked lexically.

## Final variant, dev (supplementary AV hit@1; groups: speech / on-screen text / picture only)

| Config | Base | Captions | Base groups | Captions groups |
| --- | --- | --- | --- | --- |
| lexical | 18/32 | 18/32 | - | 1 / 8 / 9 (speech/ocr/picture) |
| semantic | 16/32 | 17/32 | 2 / 5 / 9 | 2 / 5 / 10 |
| rerank | 20/32 | 26/32 (0.625 to 0.812, +6) | 3 / 8 / 9 | 4 / 11 / 11 |

Rerank R@10: 29 to 30. Acceptance bar (at least +1 query in semantic + rerank) was met on dev. Main dev (rerank): doc 47, screenshot 39, photo 34, AV 7 of 10 (base: 47, 38, 34, 7).

## The six gates (`--split all`, final catalogs, captions on)

Verbatim summary lines (exit codes from `run_eval.py --check`):

```
main lexical      CHECK PASS
main semantic     CHECK FAIL: 3 regression(s)
main rerank       CHECK FAIL: 2 regression(s)
extra lexical     CHECK PASS
extra semantic    CHECK PASS
extra rerank      CHECK FAIL: 2 regression(s)
```

Regression lines:

```
main semantic  test all_positive hit@1  0.691 -> 0.680 (-0.011) REGRESSION
main semantic  test all_positive MRR@20 0.782 -> 0.777 (-0.006) REGRESSION
main semantic  test mod:photo    hit@1  0.685 -> 0.648 (-0.037) REGRESSION
main rerank    test all_positive hit@1  0.729 -> 0.718 (-0.011) REGRESSION
main rerank    test mod:photo    hit@1  0.685 -> 0.648 (-0.037) REGRESSION
extra rerank   test all_positive hit@1  0.643 -> 0.607 (-0.036) REGRESSION
extra rerank   test mod:av       hit@1  0.643 -> 0.607 (-0.036) REGRESSION
```

First gate run (before the full-text fix): main lexical also failed (all_positive hit@1 0.569 -> 0.558, MRR 0.627 -> 0.622) because caption rows in the full-text table shifted BM25 scores. After the fix, main lexical passes and is identical to the base.

Baselines were not edited and no baseline or snapshot change was needed.

## The single test-split look (supplementary AV hit@1; groups speech / on-screen text / picture only)

| Config | Base test | Captions test | Groups base | Groups captions |
| --- | --- | --- | --- | --- |
| lexical | 17/28 | 17/28 | - | 1/3, 6/11, 10/14 |
| semantic | 18/28 | 19/28 | 3/3, 5/11, 10/14 | 3/3, 6/11, 10/14 |
| rerank | 18/28 | 17/28 | 3/3, 5/11, 10/14 | 3/3, 5/11, 9/14 |

Main test, reranked: photo 37 to 35 of 54, AV 8 of 8 in both, doc and screenshot unchanged. The dev gain from the reranker reading captions (+6) did not show on test. With 28 queries and one-query steps, the honest reading is: the dev gain is partly luck and partly tuning on dev (the 0.70 floor was chosen on dev, in a narrow band), and the photo cost is real.

## Speed, size and sync time

- Model: `qwen3-vl:2b-instruct`, 1,930,568,531 bytes (4b-instruct 3,337,225,651; 8b-instruct 6,190,971,795).
- Captioning on the Catalog copy: 519 s for 668 Items and 715 keyframes (about 0.73 s per keyframe, 0.78 s per Item), 0 errors, then 15 s to re-embed. For the Owner's roughly 680 videos: about 9 minutes the first time, then only new videos.
- Search latency, eval p50 / p95 ms, captions off to on: supplementary semantic 192/359 to 187/354; supplementary rerank 255/403 to 264/486; main semantic 196/389 to 201/374; main rerank 269/448 to 269/432. Runs were on a machine doing other work, so differences are within noise. Search with captions on adds no model call (captions are embedded at sync time).
- Larger models: 4b and 8b took 865 s and 1846 s under contention and did not beat 2b.

## Synthetic eval (`eidx-eval run`, offline)

All evaluated metrics equal the baseline: Hit@1 100%, Recall@5 100%, MRR 100%, segment accuracy 100%, negative false positives 0 of 3, latency p50 0.06 ms. The command's overall verdict is REGRESSED only because the offline run skips visual, speech and Clef sections (coverage lines), as it does without captions; captions are off by default and this eval does not turn them on.

## What I would try next (not done)

- Caption photos and screenshots too, with the same floor, to see whether the photo cost goes away when both sides are captioned.
- A tighter rule for when a caption match may beat a photo (for example only when the photo's own score is weak), judged on a fresh test split.
- A larger supplementary set. 32 dev and 28 test queries cannot tell a 2-query effect from luck.

## Verdict

Negative. Three of six gates fail with captions on, and the dev gain (+6 AV) did not hold on test (-1 AV, -2 photo). The owner chose to drop it rather than keep an opt-in: PR #15 (code and its draft ADR 0016) was closed unmerged; only this Ledger is kept. The code stays reachable on the closed PR if a later climb wants it.
