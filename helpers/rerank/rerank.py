#!/usr/bin/env python3
"""Disposable local Qwen3 MLX reranker. NDJSON stdout; never echo private input/errors."""
import argparse
import contextlib
import json
import os
import sys

MODEL = "mlx-community/Qwen3-Reranker-0.6B-4bit"
REVISION = "5f324548f1d20c2b5a450f126fc6ef2fb1126524"


PATTERNS = ["*.json", "*.safetensors", "*.txt", "*.jinja"]


def fetch():
    """Download the pinned weights into the Hugging Face cache (the only place that downloads)."""
    from huggingface_hub import snapshot_download

    if not os.environ.get("EIDX_RERANK_MODEL_PATH"):
        snapshot_download(MODEL, revision=REVISION, allow_patterns=PATTERNS)


class Reranker:
    def __init__(self):
        import mlx.core as mx
        from mlx_lm import load
        from huggingface_hub import snapshot_download

        mx.set_cache_limit(256 * 1024 * 1024)
        path = os.environ.get("EIDX_RERANK_MODEL_PATH")
        if not path:
            # Search never downloads: a missing cache fails here instead (use `--fetch`).
            path = snapshot_download(MODEL, revision=REVISION, allow_patterns=PATTERNS,
                                     local_files_only=True)
        self.model, self.tok = load(path)
        self.yes = self.tok.convert_tokens_to_ids("yes")
        self.no = self.tok.convert_tokens_to_ids("no")
        self.prefix = self.tok.encode(
            '<|im_start|>system\nJudge whether the Document meets the requirements based on the Query and the Instruct provided. Note that the answer can only be "yes" or "no".<|im_end|>\n<|im_start|>user\n',
            add_special_tokens=False)
        self.suffix = self.tok.encode(
            '<|im_end|>\n<|im_start|>assistant\n<think>\n\n</think>\n\n',
            add_special_tokens=False)

    def score(self, query, documents):
        import mlx.core as mx
        seqs = [self.prefix + self.tok.encode(
            '<Instruct>: Given a personal file search query, retrieve the relevant document, screenshot text, or transcript that matches the query.\n<Query>: '
            + query + '\n<Document>: ' + doc, add_special_tokens=False
        )[:512 - len(self.prefix) - len(self.suffix)] + self.suffix for doc in documents]
        out = []
        for start in range(0, len(seqs), 8):
            batch = seqs[start:start + 8]
            width = max(map(len, batch))
            tokens = mx.array([s + [self.tok.pad_token_id or 0] * (width - len(s)) for s in batch])
            hidden = self.model.model(tokens)[mx.arange(len(batch)), mx.array([len(s) - 1 for s in batch]), :]
            logits = (self.model.model.embed_tokens.as_linear(hidden) if self.model.args.tie_word_embeddings
                      else self.model.lm_head(hidden))
            scores = mx.sigmoid(logits[:, self.yes].astype(mx.float32) - logits[:, self.no].astype(mx.float32))
            mx.eval(scores)
            out.extend(scores.tolist())
        return out


def main():
    parser = argparse.ArgumentParser(description=f"Local {MODEL} NDJSON ping/rerank helper")
    parser.add_argument("--self-check", action="store_true", help="report protocol metadata without loading weights")
    parser.add_argument("--fetch", action="store_true", help="download the pinned weights (335 MB) and exit")
    args = parser.parse_args()
    os.umask(0o077)
    if args.fetch:
        try:
            fetch()
        except Exception:
            print("download failed", file=sys.stderr)
            sys.exit(1)
        return
    metadata = {"ok": True, "model": MODEL, "revision": REVISION, "max_tokens": 512, "batch_size": 8}
    if args.self_check:
        print(json.dumps(metadata))
        return
    reranker = None
    for line in sys.stdin:
        try:
            request = json.loads(line)
            if request.get("op") == "ping":
                response = metadata
            elif request.get("op") == "rerank":
                query, documents = request["query"], request["documents"]
                if not isinstance(query, str) or not isinstance(documents, list) or not all(isinstance(d, str) for d in documents):
                    raise ValueError("invalid_request")
                # Library diagnostics are never allowed onto the protocol or to echo inputs.
                with open(os.devnull, "w") as quiet, contextlib.redirect_stdout(quiet), contextlib.redirect_stderr(quiet):
                    if reranker is None:
                        reranker = Reranker()
                    scores = reranker.score(query, documents)
                response = {"ok": True, "scores": scores}
            else:
                response = {"ok": False, "error": "unsupported_operation"}
        except Exception:
            response = {"ok": False, "error": "local_reranker_failed"}
        print(json.dumps(response), flush=True)


if __name__ == "__main__":
    main()
