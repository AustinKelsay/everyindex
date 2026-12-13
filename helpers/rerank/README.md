# Local multimodal reranking helper

Disposable Python/MLX helper behind `eidx search` and MCP search reranking (ADR 0014),
on by default. Apple Silicon is required for MLX; on any other platform `eidx` never
starts the helper. Install `uv` and let `eidx sync` fetch the model, or fetch it now:

```sh
eidx fetch-rerank-model        # one-time 1.8 GB unified multimodal download; `eidx doctor` shows cached/missing
eidx search "quarterly budget notes"
# Turn it off: eidx --no-rerank search ...   or   EIDX_RERANK=0
```

The Rust client launches `uv run --project <helper-directory> --frozen rerank.py`
and keeps a single worker warm. NDJSON requests and responses share one locked
transaction. `ping` and `--self-check` report metadata without loading weights.
One unified `Qwen3-VL-Reranker-2B-mlx-4bit` model handles both operations:

- `rerank` scores up to 10 distinct text passages in length-sorted batches of 8 directly through
  the Qwen3-VL language backbone (no vision tower overhead).
- `rerank_images` scores up to 5 visual candidates (384 px thumbnails/keyframes, decoded in
  parallel on CPU while GPU pipelines inference), optionally accepting parallel `texts` for
  joint `(image + OCR/transcript)` scoring on screenshots and video segments.

The helper never logs query/document content or exception messages. An unavailable
helper, invalid response, or timeout silently retains the original search results. If
the helper fails before its first successful model request, `eidx` stops launching it
for the rest of that process. Sync only runs it as `rerank.py --fetch`, to download weights.

## Model, licence, and cache

[Qwen3-VL-Reranker-2B](https://huggingface.co/Qwen/Qwen3-VL-Reranker-2B)
and the [MLX 4-bit conversion](https://huggingface.co/arthurcollet/Qwen3-VL-Reranker-2B-mlx-4bit)
are Apache-2.0 licensed. The helper pins conversion revision
`adea566fa8d913bf78bbded001f9419e21c62cf8`. Weights are **~1.80 GB** (`1796 MB`),
replacing the earlier three-model reranker stack (`0.6B` + `4B` + `2B-VL`, `4.30 GB`)
and saving ~2.51 GB on disk and in memory. Weights are not distributed in this
repository or release tarballs.

`rerank.py --fetch` (run by `eidx sync` when the model is missing, or by
`eidx fetch-rerank-model`) calls `huggingface_hub.snapshot_download` to fetch the pinned
revision into the standard Hugging Face cache (`HF_HOME` / `HF_HUB_CACHE` can
relocate it). **Search never downloads:** `eidx` checks the cache first and skips
reranking, without starting the helper, until the weights are there, and the helper
itself loads with `local_files_only`. "Cached" means the config, both tokenizer files and
every weight shard are present; `eidx fetch-rerank-model` completes a partial snapshot.
The download sends no Catalog, query, passage, or Source content. All inference runs locally.
Set `EIDX_RERANK_MODEL_PATH=/path/to/cached/model` (or legacy `EIDX_VISUAL_RERANK_MODEL_PATH`)
to load an existing local model directory without fetching weights, including offline evals.

Text input is capped at 512 tokens, including the Qwen yes/no prompt; batches contain
at most eight passages. Joint visual+text passages attach up to 1,200 characters of OCR
or transcript alongside the 384 px image. The MLX allocation cache is limited to 512 MiB.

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
