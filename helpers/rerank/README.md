# Local reranking helper

Optional, disposable Python/MLX helper for `eidx --rerank search` and MCP search
(ADR 0014). Apple Silicon is required for MLX. Install `uv`, then opt in:

```sh
eidx --rerank search "quarterly budget notes"
# Or: EIDX_RERANK=1 eidx search "quarterly budget notes"
```

The Rust client launches `uv run --project <helper-directory> --frozen rerank.py`
and keeps a single worker warm. NDJSON requests and responses share one locked
transaction. `ping` and `--self-check` report metadata without loading weights;
`rerank` takes a query and a list of passages and returns only yes probabilities.
The helper never logs query/document content or exception messages. An unavailable
helper, invalid response, or 120-second request timeout silently retains the
original search results. Sync never invokes this helper.

## Model, licence, and cache

[Qwen3-Reranker-0.6B](https://huggingface.co/Qwen/Qwen3-Reranker-0.6B)
and the [MLX 4-bit conversion](https://huggingface.co/mlx-community/Qwen3-Reranker-0.6B-4bit)
are Apache-2.0 licensed. The helper pins conversion revision
`5f324548f1d20c2b5a450f126fc6ef2fb1126524`. Weights are **335,296,756 bytes**
(about 320 MiB), plus tokenizer/config files and Python dependencies. Weights are
not distributed in this repository or release tarballs.

On the first rerank request, `huggingface_hub.snapshot_download` fetches the pinned
revision into the standard Hugging Face cache (`HF_HOME` / `HF_HUB_CACHE` can
relocate it). Subsequent requests use the cache. This download sends no Catalog,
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
