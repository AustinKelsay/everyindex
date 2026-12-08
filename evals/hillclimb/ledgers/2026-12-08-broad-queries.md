# Broad-query hill climb (branch `hillclimb/broad-queries`)

Aggregates only. Workflow: `evals/hillclimb/README.md`. Private data: `~/.local/share/everyindex/hillclimb/` (`human/` and `climb4/` for this climb).

## Goal

Semantic search became the default (PR #20, unreleased). The Owner then wrote 20 "find all X" requests (ids `h01`–`h20`; the wording stays private, like all query text). Examples in this Ledger are invented in the same style, such as "find all beach photos". They expose two problems that the known-item set can't show:

- **Empty results.** With semantic on, the no-match cutoff returns nothing for 9 of the 20 requests. Broad photo categories score like requests with no answer.
- **Request wording.** Openers like "find me all" pollute the lexical and visual passes.

Targets:
- **Objective:** relevant Items in the top 50 for the Owner's 20 requests, in the default (semantic) config.
- **Constraints:** the private known-item gate (`run_eval.py --check`, both configs, all splits), and both synthetic `eidx-eval` Baselines unchanged.

## Eval design: set queries (`set_eval.py`)

Each request runs `search` (limit 50) in both configs. The returned Items are pooled across every run, including earlier builds and variants. The local oMLX model (`Qwen3.6-35B-A3B-8bit`) then judges each pooled Item against the original request: a keyframe for images and videos, OCR text, transcript or document text, and the file name. Verdicts are cached, so a new build only judges Items it hasn't seen.

Recall is relative to the pool (445 relevant Items across the 20 requests), not to the whole library. Three requests (`h12`, `h13`, `h18`) depend on facts the judge can't observe (whether a video has sound, image size), so their counts are rough.

### Two pitfalls found along the way

- **Silent fallback.** On the first run Ollama had stopped, and the semantic config quietly fell back to lexical + visual, giving identical numbers. `set_eval.py` now refuses to run without Ollama.
- **Scores can't separate broad categories from missing things.** For the 0.21 no-match cutoff to work, broad requests would have to score above things the Owner doesn't have. They don't. The highest-scoring photo (Clipstral text-to-image cosine) for the trimmed broad photo requests `h15`, `h16` and `h17` is 0.177–0.203. The 25 private negatives have a median of 0.169 and a 95th percentile of 0.211. Two relative measures overlap just as much: the top-50 mean minus the catalog mean, and the top-1 z-score. So no floor can tell "a broad request" from "nothing there".

## Experiments

| id | change | Owner requests: relevant in top 50 (semantic / lexical) | private known-item dev (semantic) | verdict |
| --- | --- | --- | --- | --- |
| v0 | v0.2.1 + semantic default (main) | 209 / 263; 9 requests return nothing with semantic | baseline | — |
| s1 | search the request with its opening stripped (by hand, as a probe) | 255 / 333 | not run | big win for lexical; semantic still empty on 4 photo requests |
| c1 | no-match cutoff returns the closest Matches flagged `confident: false` (CLI note, MCP field) instead of nothing | — | MRR +0.003; photo R@10 +0.018; neg_fp unchanged (counts confident results only) | keep |
| c1+s2 | c1 + `strip_request_phrasing` in `search` | **338** / 333; no request returns nothing | MRR +0.004 (screenshot +0.004, photo +0.009); 2 wins, 0 losses; neg_fp unchanged | **ship** |

`strip_request_phrasing` drops an opening request verb and its fillers, then a trailing "(that/which) i have". The verbs are find, show, list, get, give, search, look, fetch and pull. The fillers are out/up/for, me/my, all/any/every, of, the/my, and "kinds/sorts/types of". It leaves a query unchanged when it doesn't start with a request verb, and keeps the original text when stripping would leave nothing. It applies to the lexical, visual and dense passes alike.

Per request, default config, v0 → c1+s2 (relevant in top 50):
- **Recovered from empty (9):** `h04` 0 → 3, `h05` 0 → 17, `h10` 0 → 2, `h12` 0 → 10, `h13` 0 → 3, `h14` 0 → 19, `h15` 0 → 15, `h16` 0 → 5, `h17` 0 → 32.
- **Up:** `h02` 22 → 34, `h03` 15 → 20, `h07` 20 → 25, `h09` 26 → 32, `h01` 48 → 49.
- **Down:** `h06` 23 → 19, `h08` 29 → 28, `h20` 18 → 16.
- **Lexical config, down:** `h05` 24 → 17 and `h10` 11 → 2. Those hits came from the request words themselves (for example "all" matching transcripts) rather than from the subject.

## Held-out checks

- **Private known-item gate** (`run_eval.py --check`, all splits): `lexical` CHECK PASS, with metrics identical to the baseline. `semantic` CHECK PASS, with test photo hit@1 +0.019, R@10 +0.019 and MRR +0.019, and `neg_fp` unchanged. `neg_top_visual` rises because negatives now return flagged visual candidates; it is informational and not gated.
- **Synthetic** `eidx-eval`: both Baselines PASS unchanged.
  - The full run (`--suite all --visual`, Whisper): Hit@1, Recall@5 and MRR 100%, 0/3 false positives.
  - The `--semantic` key: Hit@1 55%, `semantic` 3/12, 0/3 false positives.
  - `eidx-eval` uses the strict `Catalog::search`.

## Decision

- **Ship c1+s2.**
  - `Catalog::search` stays strict and returns nothing when not confident; triage and `eidx-eval` use it.
  - The new `Catalog::search_closest` returns a `SearchOutcome { matches, confident }`.
  - CLI `search` prints the closest results with a stderr note.
  - MCP `search` adds `"confident": false` and documents it in the tool description.
- **`run_eval.py`** records `confident` per query and counts a negative as a false positive only when it returns confident Matches. Result files without the field read as confident, so older results score as before.
- **`baseline.json`** is regenerated from this PR's runs. `semantic` moves as above; `lexical` metrics are identical apart from latency.
- **Not addressed here** (indexing, not ranking):
  - 593 Photos videos have no visual embedding or transcript.
  - About 40% of Photos images lack visual embeddings.
  - iCloud Drive Items are uninterpreted.
  - There is no has-audio, dimension or format metadata, which three of the requests need.
