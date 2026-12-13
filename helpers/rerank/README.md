# Local reranking helper

Disposable Python/MLX helper behind `eidx search` and MCP search reranking (ADR 0014),
on by default. Apple Silicon is required for MLX; on any other platform `eidx` never
starts the helper. Install `uv` and let `eidx sync` fetch the model, or fetch it now:

```sh
eidx fetch-rerank-model        # one-time 335 MB download; `eidx doctor` shows cached/missing
eidx search "quarterly budget notes"
# Turn it off: eidx --no-rerank search ...   or   EIDX_RERANK=0
```

The Rust client launches `uv run --project <helper-directory> --frozen rerank.py`
and keeps a single worker warm. NDJSON requests and responses share one locked
transaction. `ping` and `--self-check` report metadata without loading weights.
`rerank` returns raw 0.6B probabilities. For ambiguous results Rust can send up
to eight passages to `rerank_deep`, which loads the optional cached 4B model on
first use. Rust blends valid scores equally and keeps the 0.6B scores on failure.
Set `EIDX_RERANK_DEEP=0` to disable the second pass.
The helper never logs query/document content or exception messages. An unavailable
helper, invalid response, or timeout silently retains the original search results. If
the helper fails before its first successful model request, `eidx` stops launching it
for the rest of that process. Sync only runs it as `rerank.py --fetch`, to download weights.

## Model, licence, and cache

[Qwen3-Reranker-0.6B](https://huggingface.co/Qwen/Qwen3-Reranker-0.6B)
and the [MLX 4-bit conversion](https://huggingface.co/mlx-community/Qwen3-Reranker-0.6B-4bit)
are Apache-2.0 licensed. The helper pins conversion revision
`5f324548f1d20c2b5a450f126fc6ef2fb1126524`. Weights are **335,296,756 bytes**
(about 320 MiB), plus tokenizer/config files and Python dependencies. Weights are
not distributed in this repository or release tarballs.

`rerank.py --fetch` (run by `eidx sync` when the model is missing, or by
`eidx fetch-rerank-model`) calls `huggingface_hub.snapshot_download` to fetch the pinned
revision into the standard Hugging Face cache (`HF_HOME` / `HF_HUB_CACHE` can
relocate it). **Search never downloads:** `eidx` checks the cache first and skips
reranking, without starting the helper, until the weights are there, and the helper
itself loads with `local_files_only`. "Cached" means the config, both tokenizer files and
every weight shard are present; `eidx fetch-rerank-model` completes a partial snapshot. The download is 335 MB and sends no Catalog,
query, passage, or Source content. All inference runs locally. Set
`EIDX_RERANK_MODEL_PATH=/path/to/cached/model` to load an existing local model
directory without fetching weights, including offline evals. MCP clients must
inherit that environment variable when using a nonstandard model directory.

Input is capped at 512 tokens, including the Qwen yes/no prompt; batches contain
at most eight passages. Final-token projection avoids allocating logits for all
512 positions; the MLX allocation cache is limited to 256 MiB. Quantized scores
can vary slightly with batch composition.

```sh
python3 helpers/rerank/rerank.py --help
python3 helpers/rerank/rerank.py --self-check
uv run --project helpers/rerank --frozen helpers/rerank/rerank.py
# {"op":"ping"}
# {"op":"rerank","query":"capital of France","documents":["Paris is the capital of France."]}
```

Use `--rerank-helper <PATH>` / `EIDX_RERANK_HELPER` to select a helper script.
The installed helper lives at `<prefix>/share/everyindex/helpers/rerank/`.
`eidx doctor` checks its availability without downloading/loading the model.
