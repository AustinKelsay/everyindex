# Why audio/video searches miss (investigation, no code changes)

Aggregates only. Issue #5, part of #4. Workflow: `evals/hillclimb/README.md`, ADRs 0012-0015. No product code, baseline, answer key or equivalents file was changed. The test split was not run, scored or read.

## In plain words

On the 32 dev audio/video questions, the shipped search puts the right clip first 20 times (0.625). It misses 12 times. What the 12 misses are:

- **Only 1 of the 12 is "not found".** The other 11 were found, just not first. 7 of the 12 are in the top 5; 4 are at rank 6 to 15.
- **About a quarter to a third of the 12 look like the test's fault, not the search's.** 2 are beaten by a clip that is almost the same picture (Clipstral similarity 0.98) that nobody labelled as an acceptable answer. A local model judged a rival better than the target in 2 of 12 and a toss-up in 2 more. If you count those as hits, hit@1 is about 0.72 to 0.75, not 0.625. Our own check on queries that already succeeded flags 2 of 20 the same way, so some of this is judge noise.
- **4 of the 12 are one near-miss at rank 2.** A photo or clip that matches both a query word (on-screen text) and the picture slightly beats the target. The reranker has seen both and does not fix it. It reads text only, and a picture-only target has no text.
- **Picture-only questions have no words to lean on.** 5 of the 14 picture-only dev questions miss, and a clip that only exists as one still competes with thousands of photos.
- **Speech misses are 2 of 5.** One is a paraphrase with no word in common with the transcript, and its meaning match scores 0.53, just under the 0.55 trust cutoff, so it is not found at all. The other sits in a long recording (61 transcript pieces) and is only found by the reranker, at rank 4.
- **The biggest coverage gap is not visible in this eval.** All 593 Photos videos are single stills with no transcript, but the eval has no speech questions about them, so fixing that would show 0 dev gain even if it helps real searches.

Best next step by gain per cost: (1) fix the labels and the noisy picture-only questions, then (2) caption the keyframes with a local vision model so the reranker has words for picture-only items. Details and the other candidates are at the end.

## Eval design

- Set: supplementary audio/video set. Dev split only: 32 positives (5 speech, 13 on-screen text, 14 picture only) and 30 negatives. Negatives are not scored here.
- Query file SHA-256 `42ae47758562faef47f35ca5d74d06eea292ac588a430a2af0421d2271f9f173` and equivalents SHA-256 `0d6333b8d9c4893b793ebc8bb2dcffcdf434217cae9063681f066aa47e783c8b`; both equal the values pinned in `baseline_extra.json`. Near-duplicates count as hits under those labels.
- Build: `eidx 0.2.5` code at `3952672`, release build. Disposable `.backup` copies of the two snapshots under `$H/av5/`; the snapshots and the live Catalog were not touched.
- The three runs reproduce `baseline_extra.json` dev exactly (hit@1 / R@10 / MRR@20, rounded to 4 places): lexical 0.5625 / 0.8438 / 0.6692, semantic 0.5000 / 0.8750 / 0.6427, rerank 0.6250 / 0.9062 / 0.7302. Rerank was run 3 times with identical ranks on all 32 queries.
- Reference run is the shipped default (semantic + rerank). Lexical and semantic-only runs attribute signals.

```bash
H=~/.local/share/everyindex/hillclimb
C="python3 evals/hillclimb/run_eval.py --queries $H/queries_extra.json --equivalents $H/equivalents_extra.json --split dev"
$C --rerank --semantic --catalog $H/av5/catalog_sem.sqlite --out $H/av5/dev-rerank.json   # reference
$C --semantic --catalog $H/av5/catalog_sem.sqlite --out $H/av5/dev-semantic.json
$C --catalog $H/av5/catalog.sqlite --out $H/av5/dev-lexical.json
```

Deeper traces used the same server commands through `eidx mcp serve` with `limit` 50, saving only per-rank item ids, media kinds, `interpretation_kind` and scores. Extra checks (all private scripts under `$H/av5/`, aggregates printed): per-signal counterfactual ranks (Clipstral text-to-image cosine over all stored vectors; `qwen3-embedding:0.6b` text cosine over all stored chunks), query/target word overlap counts, and Clipstral item-to-item cosines. Content was judged only by oMLX `Qwen3.6-35B-A3B-8bit` on `127.0.0.1`.

Reference, dev, hit@1 by where the answer lives (n; lexical / semantic / rerank hits):

| Group | n | Lexical | Semantic | Rerank | Rerank misses |
| --- | ---: | ---: | ---: | ---: | ---: |
| speech (transcript) | 5 | 1 | 2 | 3 | 2 |
| on-screen text (OCR) | 13 | 8 | 5 | 8 | 5 |
| picture only | 14 | 9 | 9 | 9 | 5 |
| all | 32 | 18 | 16 | 20 | 12 |

Per-query changes between configs (wins / losses / ties): lexical to semantic 4 / 6 / 22; semantic to rerank 5 / 0 / 27; lexical to rerank 6 / 3 / 23. Dense text fusion costs 3 on-screen-text hits that rerank only partly wins back; two of the 12 misses (one OCR pair) are rank 1 in the lexical config.

## Misses: failure type and rank

| Rank in reference run | Misses |
| --- | ---: |
| 2 | 4 |
| 3 | 2 |
| 4 | 1 |
| 6 to 10 | 2 (6, 8) |
| 11 to 20 | 2 (11, 15) |
| not in the top 50 | 1 |
| **total** | **12** |

Found but ranked too low: 11. Not found: 1. Inside the reranker's top-5 pool: 7 of 12 (the reranker moved none of them to rank 1). Outside it: 5.

## Cause buckets (exclusive, applied in this order; they sum to 12)

Rule order: B1 not in the top 50. B2 an item above the target has Clipstral cosine at least 0.90 to the target or its labelled equivalents. B3 rank 2 behind exactly one item that matched both words and picture. B4 other ranks of 6 or lower with at least 5 items above. B5 the rest.

| Bucket | Speech | On-screen text | Picture only | Total |
| --- | ---: | ---: | ---: | ---: |
| B1 not retrieved (dense 0.53 under the 0.55 gate, 0 shared words) | 1 | 0 | 0 | 1 |
| B2 outranked by an unlabelled near-identical clip (cos 0.98 for 2; 0.94 and 0.90 for 2) | 0 | 2 | 2 | 4 |
| B3 rank 2 behind one word-and-picture item of different content (cos 0.32 to 0.69) | 0 | 3 | 1 | 4 |
| B4 crowded by 5+ items, none near-identical (14 Photos images with cos 0.60 to 0.79; or 7 items of mixed kinds: PDF, text, images, clips) | 0 | 0 | 2 | 2 |
| B5 found only through the transcript OR path and the reranker (rank 4), under 3 visual-only low-confidence items | 1 | 0 | 0 | 1 |
| **total** | **2** | **5** | **5** | **12** |

By source of the target: 6 Apple Photos videos (all single stills), 4 folder videos, 2 folder audio files. 6 of the 12 are beaten by a Photos image at rank 1, 2 by a Photos video, 2 by a folder video, 2 by a PDF; 0 by audio.

## Which signal surfaced the target (reference run)

| Signal that placed the target | Misses |
| --- | ---: |
| words (OCR) and picture together ("hybrid") | 4 |
| picture only (Clipstral, no word match) | 6 |
| transcript OR query, via the reranker only | 1 |
| none | 1 |

Stand-alone signals (all stored items, computed as if one signal ruled; ranks over every item in the snapshot): the picture signal alone ranks the target at 1 to 3 for 6 of the 12, at 5 to 15 for 4, and cannot hold it at all for 2 (the speech items have no visual vector). Typical top cosines are only 0.22 to 0.33, so a rank is decided by a margin of a few hundredths. The meaning signal alone ranks the target at 1 to 4 for 5 of the 12, past rank 250 for 3, and has no text chunk for 4 (picture-only items with no words). In 0 of the 12 does the filename or path share a content word with the query. For the 6 misses surfaced by picture only, fusion with the other signals moved the target down (by 1 to 6 places) for 4 and left it unchanged for 2.

What outranked the target at rank 1: image 6, video 4, PDF 2, audio 0. Same-kind (video/audio) items: 4 of 12. A different kind: 8 of 12.

Two further facts for the log: `confident` was false for 2 of the 12; and the result depends on the requested `limit` for one query not in the 12 (rank 1 at limit 20 but 7 at limit 50 under rerank; 5 and 7 under semantic). The numbers above use limit 20, as every scorecard does.

## Coverage gaps across every video and audio item in the snapshot (690 items)

Snapshot facts: no Source has media facts (the table is empty), so "has audio", duration and size are unknown for all 690. All 593 Photos videos are still-only: none has a local original, a segment or a speech run, so there is no split between a local Photos video and an iCloud-only one. Speech ran on all 85 folder items; items without a transcript are silent, speechless or failed, which the snapshot cannot tell apart.

| Source | Items | No transcript | No visual vector | One still or one segment | OCR under 20 chars | No OCR row | Media facts unknown |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| Apple Photos videos | 593 | 593 | 2 | 591 | 534 | 472 | 593 |
| Folder videos | 80 | 45 | 3 | 64 | 34 | 29 | 80 |
| Folder audio | 5 | 0 | n/a | n/a | 5 | 5 | 5 |
| iCloud Drive (6 video, 6 audio; dataless placeholders) | 12 | 12 | 12 | 0 | 12 | 12 | 12 |
| **all** | **690** | **650** | **17 (the 5 folder audio files excluded)** | **655** | **585** | **518** | **690** |

Extra counts: 567 of 690 items have neither a transcript nor 20 OCR characters (picture-only in practice); 14 have no text and no visual vector at all (nothing to search). Folder videos with a visual vector have one embedding for 64, two for 1, three to five for 9, six or more for 3; the median is one segment of about 6 seconds, the longest 900 seconds.

Dev targets in each gap (distinct items; 30 items serve the 32 queries):

| Source | Dev targets | Dev misses | No transcript (targets / misses) | One still or segment | No OCR row | Media facts unknown |
| --- | ---: | ---: | --- | --- | --- | --- |
| Apple Photos videos | 18 | 6 | 18 / 6 | 18 / 6 | 12 / 4 | 18 / 6 |
| Folder videos | 9 | 4 | 6 / 3 | 8 / 3 | n/a | 9 / 4 |
| Folder audio | 3 | 2 | 0 / 0 | n/a | 3 / 2 | 3 / 2 |
| iCloud Drive | 0 | 0 | n/a | n/a | n/a | n/a |

Photos videos miss 6 of 18 dev targets (0.33); folder videos 4 of 9 (0.44); folder audio 2 of 3 items (0.67). Every dev miss target in Photos is a single still with no transcript, but so is every dev hit there (12 of 18), so single-still coverage alone does not separate them.

## Eval noise (local model judge only)

Judge: `Qwen3.6-35B-A3B-8bit` on oMLX, `127.0.0.1`, temperature 0. For each miss the target and up to 5 items ranked above it were shown with keyframes and indexed text; each pair was asked in both orders. Queries and content never left the machine; only verdict counts are recorded.

| Check | Misses (12) | Control: 20 hits, rank-1 vs next result |
| --- | ---: | ---: |
| Target judged to fit its query | 12 | 20 |
| Rival judged better than target in both orders, for at least one item above | 2 | 1 |
| Verdict flips with order (a tie, or position bias), no rival better | 2 | 1 |
| Target judged better than every rival, both orders | 8 | 18 |
| Item above the target with cosine at least 0.95 (unlabelled near-duplicate) | 2 | not computed |
| Item above the target with cosine at least 0.90 | 4 | not computed |

Reading it: the likely eval-label problems are the 2 judge-better cases plus the 2 near-duplicate cases; one query is in both lists, so that is 3 distinct queries, with 1 more toss-up, so **3 to 4 of the 12 misses (25 to 33 percent)**. The control flags 2 of 20 hits (10 percent), so about 1 of the 4 may be judge noise. By group: speech 0 of 2; on-screen text 2 of 5; picture only 2 of 5 (the earlier note said picture-only checks agreed on just 57 percent, which fits). Counting all 3 to 4 as hits would take dev hit@1 from 0.625 to 0.72 to 0.75. The judge can't hear audio, sees one keyframe, and often cannot tell two views of one scene apart, so this is an upper-bound style estimate, not a relabelling.

## Candidate fixes, ranked

Gain is in dev queries (of 32; one query is 0.031 hit@1) and is an upper bound unless noted.

| # | Fix | Recoverable | Cost | Risk |
| ---: | --- | --- | --- | --- |
| 1 | Re-label AV near-duplicates (run the equivalents labeller on AV targets) and reword or drop ambiguous picture-only queries, on both splits | 3 to 4 of the 12 (hit@1 0.625 to 0.72 to 0.75). Raises the score, not the product | Low: a local vision pass over a few candidate pairs per AV target; no code change to search | No product risk. Changes the answer key, so it needs the owner's decision and the same treatment on test. Inflates the baseline if done to flatter results |
| 2 | Caption Photos-video and folder-video keyframes with a local vision model and index them as text, so lexical, dense and the reranker have words for picture-only items (also lets the reranker judge them) | B3 4 plus B4 2 plus a share of B2: up to 6; realistic 2 to 3 | Medium: about 680 vision calls once (under an hour at the judge's observed speed of about 0.65 s per call with 3 in parallel), then incremental; text is about 1 MB; needs a local vision model on the user's machine | Medium. More text near images shifts photo and screenshot ranks (earlier experiments regressed photos when word weights moved); gate on main and supplementary sets in all three configs. Stays local |
| 3 | Do not let dense text fusion demote an item that lexical plus picture already ranked first (AV items only, or a smaller dense weight when a visual hit exists) | Up to 2 (the two OCR queries that are rank 1 in lexical); dense also won 4 and lost 6 across the 32 (lexical to semantic), so the net is uncertain | Low: one constant plus a dev experiment | Medium to high. The dense stage was chosen for documents (dev document hit@1 0.23 to 0.62 in the transcript-recall Ledger's baselines); any AV-specific rule must not move document or photo ranks. Needs both gates |
| 4 | Lower or special-case the dense confidence gate (0.55) for transcript chunks, or a transcript fusion weight | Up to 1 (the one unretrieved speech query sits at dense rank 2 with cosine 0.53). The earlier transcript-weight attempt (`2026-12-09-av-transcript-recall.md`) failed the lexical gate on test photos and docs | Low | Medium: the gate also protects `neg_fp`; it was calibrated on documents |
| 5 | Transcribe iCloud-only Photos videos | 0 measured. The dev set has no speech question about a Photos video, so this eval cannot see the benefit. Real value likely high for "has sound" and speech searches (593 items now have no speech signal) | High: needs downloading up to 593 originals (sizes unknown; media facts are empty), Whisper compute and disk, and an explicit download policy | High: ADR 0002 and ADR 0009 forbid triggering iCloud downloads; bandwidth, storage and privacy. First step would be a small hand-made speech query set for a few already-downloaded videos |

Not worth doing now: more than one visual embedding per segment. All 12 miss targets have at most 2 segments, the folder median is one segment of about 6 seconds, and the Photos stills are one frame each; the queries were written from that same keyframe, so more frames add rivals without adding answers on this eval. The reranker pool (top 5) leaves 5 of the 12 misses unseen, but those 5 are picture-only targets with no text for a text reranker to read, so widening it alone gains nothing before fix 2.

## Limits of this study

- The supplementary dev AV set is 32 queries; one query is 0.031. Counts of 1 to 2 are within what a different sample could change.
- The judge is one local model, one keyframe per item, no audio. It over-agrees with the labels (32 of 32 targets fit) and flags 10 percent of known hits.
- Media facts, duration, has-audio and size are empty in the snapshot, so silent folder videos, short clips and long recordings cannot be separated, and the "no transcript" gap for folder videos mixes silent files with failures.
- Per-signal counterfactual ranks are computed over stored vectors, not through the shipped fusion, and use the query text as written (the search strips request phrasing first).
- Reranker output is stable across 3 runs at limit 20, but one query's rank changes with the requested limit (see above).

## Privacy and cost

Only counts, opaque ids, ranks and scores were printed or read. No query text, transcript, OCR, filename, path, locator, snippet or image entered the agent context or this repo; the only content readers were local scripts and the local oMLX and Ollama models. Private scratch scripts and intermediate files sit under `$H/av5/` and are not committed. The three scoring runs took 12 to 26 seconds of search each (plus warmup); the judge (144 local calls) took 93 seconds.
