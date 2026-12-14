# Search hill climb (private known-item eval)

The hill climb measures **search** quality on the Owner's real **Catalog**, where the synthetic **Eval corpus** (`evals/README.md`) is too small to show ranking changes. It is how `--semantic` was found and tuned (ADR 0012), and it is the gate for any later change to ranking, fusion, or a text or visual **Interpreter**. ADR 0013 records why it works this way.

| File | What it is | Where |
| --- | --- | --- |
| `generate_queries.py` | Builds the private known-item **Answer key** (`queries.json`) with local models only | repo |
| `run_eval.py` | Runs the queries through `eidx mcp serve`, scores them, compares runs, gates against the baseline | repo |
| `baseline.json` | Aggregate-only **Baseline** for each shipped config: `lexical` (`--no-semantic`), `semantic` (the default since 2026-12-08) and `rerank` (default since 2026-12-09) | repo |
| `label_equivalents.py` | Labels near-duplicates of each image target (same shot or screen) with a local vision model, so `run_eval.py` counts them as hits | repo |
| `from_query_log.py` | Builds real known-item queries (`queries_real.json`) from the opt-in query log (ADR 0015) | repo |
| `set_eval.py` | Set-retrieval eval for Owner-written "find all X" requests, judged by a local model | repo |
| `ledgers/<date>-<topic>.md` | One **Ledger** per hill climb: every experiment, its metrics, its verdict | repo |
| `catalog.sqlite`, `catalog_sem.sqlite` | Catalog snapshot, and a copy with text embeddings | `$H` (private) |
| `queries_real.json` | Queries built from the Owner's real searches | `$H` (private) |
| `queries.json`, `gen_cache.jsonl`, `judge_cache.jsonl`, `negatives.json` | The query set and the caches that reproduce it | `$H` (private) |
| `equivalents.json`, `equivalents_cache.jsonl` | Near-duplicate labels per query, and the pair verdicts behind them | `$H` (private) |
| `snapshots/<date>/` | Retired snapshots, kept so older Ledgers can be re-run | `$H` (private) |
| `results/*.json` | Per-run **Scorecards** (per-query ranks with opaque ids) | `$H` (private) |

`$H` is `~/.local/share/everyindex/hillclimb` (override with `EIDX_HILLCLIMB_DATA`).

## Privacy rules

These rules hold for people, scripts, and any agent working on a hill climb.

- Private content (query text, file contents, OCR, transcripts, filenames, paths, images) is read only by local models: oMLX or Ollama on `127.0.0.1`. Never send it to a cloud model, paste it into an issue, or put it in a log someone else reads.
- The scripts print counts and metrics only. Don't add output that echoes a query, a locator, or a snippet.
- Hill-climb MCP processes set `EIDX_QUERY_LOG=0` and `EIDX_LOCAL_ONLY=1`. Searches and Peeks stay on the evaluation machine even when the snapshot has registered peers.
- Nothing under `$H` enters git. `generate_queries.py` refuses an `--out-dir` inside the repo, and both scripts refuse the live Catalog.
- The repo gets aggregates only: metrics, counts, config descriptions, and the query file's SHA-256.

## Prerequisites

- A release build: `cargo build --release --bin eidx`.
- `uv` (for the Clipstral helper and the generator's `numpy`).
- For `--semantic` runs: Ollama with `ollama pull qwen3-embedding:0.6b`.
- To generate a new query set only: a local OpenAI-compatible vision model server. The current set used oMLX serving `Qwen3.6-35B-A3B-8bit` on `127.0.0.1:8000`; the key comes from `OMLX_API_KEY` or oMLX's own settings file.

## 1. Snapshot the Catalog

Never run experiments against the live Catalog. Take a consistent copy, then build the semantic copy from stored text (no Source is rescanned):

```bash
H=~/.local/share/everyindex/hillclimb; mkdir -p "$H/results"
sqlite3 ~/.local/share/everyindex/catalog.sqlite ".backup '$H/catalog.sqlite'"
cp "$H/catalog.sqlite" "$H/catalog_sem.sqlite"
./target/release/eidx --catalog "$H/catalog_sem.sqlite" sync --semantic --no-scan
```

A new snapshot changes what the queries can find. Either start a new query set (step 2), or keep the current one: label near-duplicates on the new snapshot (step 1b), then write a new baseline (step 6). Move the old snapshot to `$H/snapshots/<date>/` first.

## 1b. Label near-duplicates

A known-item query names one Item, but a library often holds a burst shot, a retake, an edited copy, or a second capture of the same screen. Returning that copy first is not a search failure. For every photo and screenshot target, `label_equivalents.py` takes up to 15 look-alikes with a Clipstral cosine of at least 0.80. It shows each target–candidate pair to the local vision model and asks whether the candidate is the same shot or screen. Verdicts are cached, so re-labelling a new snapshot only judges new pairs:

```bash
uv run --with numpy evals/hillclimb/label_equivalents.py --catalog "$H/catalog.sqlite" --eidx target/release/eidx
```

`run_eval.py` reads `$H/equivalents.json` when it exists. A query's `rank` is then its first result that is the target, an exact byte-identical copy (`content_hash`), or a labelled near-duplicate; `rank_target` keeps the target-only rank. The baseline records the labels' SHA-256, and `--check` refuses a run scored with different labels. `--no-equivalents` scores the target only.

## 2. Generate the query set

```bash
uv run --with numpy evals/hillclimb/generate_queries.py \
    --catalog "$H/catalog.sqlite" --out-dir "$H" --eidx target/release/eidx
```

It picks candidate Items per modality (documents, screenshots, photos, audio/video), asks the local model for one query per Item in a rotating style (`question`, `partial_memory`, `short_keywords`, `visual_description`, `vague_paraphrase`), drops queries that copy the filename or the text, and keeps only those a local judge rates as matching and specific. It then adds 25 negatives (things the Owner almost certainly doesn't have), splits everything 50/50 into `dev` and `test` per modality and style, and writes `$H/queries.json`. Near-duplicate photos count as extra correct answers.

Every model output is cached. Re-running with the same seed and the caches in `$H` reproduces `queries.json` byte for byte without calling the model. The current set (393 queries, seed `20261207`) was verified this way, and its SHA-256 is pinned in `baseline.json`.

## 3. Run and compare

```bash
python3 evals/hillclimb/run_eval.py --split dev --out "$H/results/<name>.json"
python3 evals/hillclimb/run_eval.py --semantic --catalog "$H/catalog_sem.sqlite" --split dev --out "$H/results/<name>.json"
python3 evals/hillclimb/run_eval.py --compare "$H/results/A.json" "$H/results/B.json"
```

Metrics are per split and bucket (all positives, each modality, each style): `hit@1`, `R@5`, `R@10`, `MRR@20`, latency p50/p95, and for negatives `neg_fp` (share of no-match queries that still return results). `--compare` adds a per-query win/loss/tie count.

## 4. Climb on dev, confirm on test

- Change one thing per experiment and run it on `--split dev` only.
- **Keep rule:** keep a change only when dev `MRR@20` improves, no modality's `R@10` drops by more than 0.02 (audio/video: at most one query), and `neg_fp` does not rise.
- Run the `test` split once per finalist config, never to choose between configs. Record every look at `test` in the Ledger.
- Search-time experiment knobs (environment variables and the like) stay on a throwaway branch. Only the winning values are committed, as named constants.

## 5. Keep a Ledger

Each hill climb gets `ledgers/<YYYY-MM-DD>-<topic>.md`. It records the eval design, the baseline, then one row per experiment (config, dev metrics, verdict), the test-split results, and the costs, stated plainly. Aggregates only. The first one is [`ledgers/2026-12-07-semantic-search.md`](ledgers/2026-12-07-semantic-search.md).

## 6. Gate changes against the baseline

Before merging a change to ranking, fusion, or a text or visual Interpreter, run both shipped configs on the full set against `baseline.json`:

```bash
python3 evals/hillclimb/run_eval.py --split all --check evals/hillclimb/baseline.json --config lexical --out "$H/results/check-lexical.json"
python3 evals/hillclimb/run_eval.py --semantic --catalog "$H/catalog_sem.sqlite" --split all \
    --check evals/hillclimb/baseline.json --config semantic --out "$H/results/check-semantic.json"
```

The check fails (exit 1) when `hit@1`, `R@10`, or `MRR@20` falls, or `neg_fp` rises, by more than one query's worth (1/n) in any split for all positives or any modality. It errors (exit 2) when the query file is not the one the baseline was built from. `--check-result <file>` gates an existing result without re-running. This is a regression gate, not the keep rule: it catches harm, while the keep rule decides whether an experiment was a win.

Update the baseline only in the PR that intentionally moves the numbers, generated from that PR's result files and never edited by hand:

```bash
python3 evals/hillclimb/run_eval.py --write-baseline evals/hillclimb/baseline.json \
    --from lexical="$H/results/check-lexical.json" semantic="$H/results/check-semantic.json"
```

Say in the PR body which metrics moved and link the Ledger. A new snapshot or query set also needs a fresh baseline for both configs.

## 7. Set queries ("find all X")

Known-item queries have one right answer. Requests like "find all beach photos" have many, and they behave differently: they score lower, and they surfaced the empty-result bug fixed in `ledgers/2026-12-08-broad-queries.md`. The Owner writes them by hand into `$H/human/set_queries.json` (`{"queries": [{"id": "h01", "target": "photo", "query": "..."}]}`). Then run:

```bash
python3 evals/hillclimb/set_eval.py            # all queries; or list ids to run a subset
```

- **What it does:**
  - Searches each request (top 50) in the semantic and lexical configs.
  - Pools the returned Items across every run file, including earlier builds and `SET_VARIANT` runs.
  - Asks the local oMLX model whether each pooled Item belongs in the answer.
- **What it prints:** per request, relevant Items at 10, 20 and 50 and recall against the pool, as counts only.
- **Caching:** search runs and verdicts are cached under `$H/human/`, so a new build only judges Items it hasn't seen.
- **Ollama:** it refuses to run when Ollama is down, because the semantic config would quietly fall back to lexical.
- **Limits:** recall is relative to the pool, not the whole library, and the judge can't hear audio or measure image size.
- **Other Catalogs:** `SET_CATALOG_SEM` / `SET_CATALOG_LEX` point the configs at another copy, such as a re-synced one, with `SET_VARIANT` naming its run file. Item ids must share the Catalog's lineage, or cached verdicts attach to the wrong Items.

`neg_fp` in `run_eval.py` counts a no-match query only when it returns confident Matches (`"confident": true` from MCP `search`). Results from servers that predate the flag read as confident.

## 8. Real queries from the query log

Generated queries share one model's style. The Owner's own searches are the better signal. Turn on the query log (`EIDX_QUERY_LOG=1`, or `--query-log`; ADR 0015) and use `eidx search` and `eidx mcp serve` as usual. It is off by default, writes only `query_log.jsonl` beside the Catalog (mode 0600), and holds query text, filters, flags and result ids only: no snippets, contents or paths. With the log on, `eidx search` numbers its Matches; `eidx mark <n>` says Match _n_ of the last logged search (CLI or MCP) was the right one, and `eidx mark none` says none was. `eidx doctor` shows whether it is on and its size; `eidx query-log clear` deletes it.

Then turn it into queries:

```bash
python3 evals/hillclimb/from_query_log.py                       # log beside the live Catalog -> $H/queries_real.json
python3 evals/hillclimb/from_query_log.py LOG --catalog "$H/catalog.sqlite" --out OUT --window-minutes 10
```

- **What counts:** a search with query text that is either marked or followed within `--window-minutes` (default 10) by a `peek` of an Item that was in its results. The peek is the implicit "this was the one". Image-reference and filter-only searches are skipped, and so are peeks of Items that are no longer active in the Catalog.
- **Marks:** `eidx mark <n>` makes Match _n_ the search's target. It beats peeks for that search and ignores the window, and the last mark on a search wins. `eidx mark none` is a miss: it is counted in `misses`, makes no query, and also stops peeks from crediting that search. A mark whose search is no longer in the log is ignored.
- **Deduplication** groups normalised text and matching Source name, Source kind, media and Decision filters. The requested `filters.source_kinds` are independent of the target’s `source_kind` in the Scorecard. Order and duplicates in kinds, formats and Decision lists do not matter. When repeats have active marked targets, only those targets count. Otherwise the first result matching any active peeked target counts. A `none` mark settles only its own search.
- **Output** follows `queries.json` with `style: "real"`. Only the normalised text determines the 50/50 dev/test split, so all filter variants stay together. The optional `filters` object keeps the Query log's nested shape. The evaluator translates resolved time bounds to UTC dates or timestamps and controls the limit, semantic search and reranking itself.
- **Provenance** comes from `signal` (`mark` or `peek`) and the target's `source_kind` (`mixed` when targets span kinds). The converter reads locators and Source kinds from the Catalog read-only. Pass the Catalog that issued the Item ids or a snapshot of it (step 1) with `--catalog`.
- **Privacy** applies to both the query file and per-run Scorecards. Both scripts require `--out` outside the repo and write mode `0600`. The converter prints counts including `misses`. The evaluator reports aggregate metrics by Source kind, filtered or unfiltered search, and signal. Older queries and Scorecards can omit these fields.
- **Using it:** `run_eval.py --queries "$H/queries_real.json" --no-equivalents ...` runs it like any query set. `--no-equivalents` is needed because `equivalents.json` was labelled for `queries.json`. The file's SHA-256 differs from the baseline's, so `--check` refuses it by design; use it to compare experiments, not to gate.

Tests: `python3 -I -m unittest discover -s evals/hillclimb -p 'test_*.py'` (synthetic log and Catalog only).

## Limits

- One Owner's Catalog, about 6.6k Items, mostly photos. Small buckets (audio/video, negatives) move a lot per query.
- Queries come from one local model and one judge, so they share that model's style. The test split guards against overfitting the tuning, not against the generator's blind spots.
- The baseline is machine-specific in latency and Catalog-specific in everything else; the gate ignores latency.
- CI cannot run this (it needs the private data and local models), so the check runs locally before merge. The synthetic `eidx-eval` gate in `evals/README.md` still runs as before.

## Next climb

The 2026-12-08 climbs shipped a better query instruction (`ledgers/2026-12-08-semantic-gate.md`) and tested making `--semantic` safe by default (`ledgers/2026-12-08-semantic-default.md`). The second one shipped nothing. Treating near-equal dense cosines as ties, and a type-aware guard (images get no dense boost when the dense top hit is a confident document), each gained +0.02 to +0.03 dev MRR, but both were flat on test. Across all queries, semantic is about even with lexical on screenshots (−0.004 MRR) and photos (−0.008), and well ahead on documents, audio/video and negatives. Open leads:
- the no-match cutoff costs two photo queries;
- near-duplicate screenshots could be grouped as one result instead of re-ranked;
- a query set written by people rather than the local model would give a second view of the screenshot gap.

Counting near-duplicates (`ledgers/2026-12-08-near-duplicates.md`) showed that most of the screenshot gap was duplicate screenshots scored as misses: on the same runs, test screenshot hit@1 is 0.70, not 0.48 (semantic config).

The broad-query climb (`ledgers/2026-12-08-broad-queries.md`) replaced empty no-match results with flagged closest Matches and strips request phrasing. The biggest remaining losses on the Owner's set queries are indexing gaps, not ranking:
- Photos videos have no visual embedding or transcript;
- about 40% of Photos images lack visual embeddings;
- iCloud Drive Items are uninterpreted;
- there is no has-audio, dimension or format metadata.

The Photos coverage change (`ledgers/2026-12-08-photos-coverage.md`) closed the first two: local `masters` thumbnails and video stills now get visual embeddings and OCR. On a re-synced copy the known-item gate drops on photo queries, because newly searchable similar shots outrank the single labelled target (median Clipstral cosine 0.78 to it). The gate's baseline stays on its fixed snapshot until the Owner decides how near-duplicates should count. iCloud Drive stays unanalysed by design. The `media_facts` stage and search filters (kind, has-audio, format, minimum size) then covered the metadata gap: `h12` and `h13` become exact filter listings for every video whose file is local, though the sound of iCloud-only Photos videos stays unknown, and `h18` becomes a size and format filter. The LLM judge can't hear audio or measure pixels, so those three are checked with the filters' own ffprobe facts rather than with `set_eval.py`.

Judge every change against both baselines and the set queries.

## Reranking

Reranking is on by default in `eidx` (ADR 0014), so `run_eval.py` passes `--no-rerank` for
every config except `--rerank`; the `lexical` and `semantic` baselines therefore keep
measuring exactly what they measured. `--rerank` refuses to run until the model is cached
(`eidx fetch-rerank-model`), because an uncached model would silently measure plain search.
Set `EIDX_RERANK_MODEL_PATH` to a cached MLX model directory to reuse existing weights.
Reproduce dev first, then check one all-split run against `rerank`:
`run_eval.py --semantic --rerank --check evals/hillclimb/baseline.json --config rerank`.
Write the `rerank` config with
`--write-baseline evals/hillclimb/baseline.json --merge --from rerank=RESULT.json`.
Baseline writing replaces the file by default, including removal of any unlisted
configs. Use `--merge` explicitly to retain unlisted configs; it requires matching
query/equivalent fingerprints and prints the names kept. Supplying a config name
replaces that entry in either mode. Sync is unnecessary.

## Supplementary set (audio/video and negatives)

The main set has only 18 audio/video queries and 25 negatives, too few to measure a change in either. `extra/` builds a separate set of 120 queries (`$H/queries_extra.json`, ids `x0001`…), with its own baseline in `evals/hillclimb/baseline_extra.json`. The main set, its labels and its baseline are untouched.

What's in it:
- **Audio/video positives (60, split 30/30):** generated by the local model in three tiers (`source_kind`).
  - Transcript: 8. Only 13 audio/video Items have a usable transcript, and most are already targets.
  - On-screen text (OCR) plus a keyframe: 24.
  - Keyframe only: 28.

  At most 4 queries per Item. Visual Items within Clipstral cosine 0.95 of the target also count as hits.
- **Negatives (60, split 30/30):** invented personal-library queries across 8 themes. Each one survives only if the local judge rejects every top-10 result in both the semantic and lexical configs. That makes them stricter than the main set's negatives, which have no such check.
- **Quality:** a second yes/no prompt agrees with the generator on 72% of the positives (transcript 1.00, OCR 0.79, keyframe-only 0.57). Treat the keyframe-only tier as the noisiest.

Rebuild it (local models only; caches make it reproducible byte for byte) from `evals/hillclimb/extra/`:
`python3 av_pool.py && python3 gen_av.py && python3 gen_neg.py && python3 assemble_extra.py && python3 quality_check.py`.

`common.py` reads `EIDX_BIN` (default `target/release/eidx`) and puts its disposable catalog copies in `EIDX_EXTRA_WORK` (default `/tmp/eidx-evalgrow`).

Score and gate it like the main set, passing its own files:
`run_eval.py --queries $H/queries_extra.json --equivalents $H/equivalents_extra.json --split all [--semantic [--rerank]] --check evals/hillclimb/baseline_extra.json --config {lexical,semantic,rerank}`.

Judge a search change against both baselines.
