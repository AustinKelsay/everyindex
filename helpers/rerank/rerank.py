#!/usr/bin/env python3
"""Disposable local Qwen3 MLX reranker. NDJSON stdout; never echo private input/errors."""
import argparse
import contextlib
import json
import os
import sys

MODEL = "mlx-community/Qwen3-Reranker-0.6B-4bit"
REVISION = "5f324548f1d20c2b5a450f126fc6ef2fb1126524"
DEEP_MODEL = "vserifsaglam/Qwen3-Reranker-4B-4bit-MLX"
DEEP_REVISION = "9655b27c01d2ff1c49f7e672a04b70d630161b46"
VISUAL_MODEL = "arthurcollet/Qwen3-VL-Reranker-2B-mlx-4bit"
VISUAL_REVISION = "adea566fa8d913bf78bbded001f9419e21c62cf8"
VISUAL_MAX_DIM = 384

# Escalate ambiguous or tied Stage-1 text queries to the optional cached 4B model while
# keeping easy queries (top1 >= 0.70 with >= 0.15 lead) and non-text queries (top1 < 0.05)
# on the fast 0.6B path.
DEEP_MIN_TOP = 0.05
DEEP_MAX_TOP = 0.70
DEEP_MAX_MARGIN = 0.15
DEEP_BLEND = 0.50
DEEP_TOPK = 8


PATTERNS = ["*.json", "*.safetensors", "*.txt", "*.jinja"]


def fetch():
    """Download the pinned text reranker weights into the Hugging Face cache."""
    from huggingface_hub import snapshot_download

    if not os.environ.get("EIDX_RERANK_MODEL_PATH"):
        snapshot_download(MODEL, revision=REVISION, allow_patterns=PATTERNS)


def fetch_deep():
    """Download the optional pinned 4B deep text reranker weights into the Hugging Face cache."""
    from huggingface_hub import snapshot_download

    if not os.environ.get("EIDX_RERANK_DEEP_MODEL_PATH"):
        snapshot_download(DEEP_MODEL, revision=DEEP_REVISION, allow_patterns=PATTERNS)


def fetch_visual():
    """Download the pinned visual reranker weights into the Hugging Face cache."""
    from huggingface_hub import snapshot_download

    if not os.environ.get("EIDX_VISUAL_RERANK_MODEL_PATH"):
        snapshot_download(VISUAL_MODEL, revision=VISUAL_REVISION, allow_patterns=PATTERNS)


class Reranker:
    def __init__(self, model_path=None):
        import mlx.core as mx
        from mlx_lm import load
        from huggingface_hub import snapshot_download

        mx.set_cache_limit(256 * 1024 * 1024)
        path = model_path or os.environ.get("EIDX_RERANK_MODEL_PATH")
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
        self.escalator = None
        if model_path is None and os.environ.get("EIDX_RERANK_DEEP") != "0":
            esc_path = os.environ.get("EIDX_RERANK_DEEP_MODEL_PATH")
            if not esc_path and not os.environ.get("EIDX_RERANK_MODEL_PATH"):
                try:
                    esc_path = snapshot_download(
                        DEEP_MODEL,
                        revision=DEEP_REVISION,
                        allow_patterns=PATTERNS,
                        local_files_only=True,
                    )
                except Exception:
                    esc_path = None
            if esc_path:
                try:
                    self.escalator = Reranker(model_path=esc_path)
                except Exception:
                    self.escalator = None

    def _score_raw(self, query, documents):
        import mlx.core as mx
        seqs = [self.prefix + self.tok.encode(
            '<Instruct>: Given a personal file search query, retrieve the relevant document, screenshot text, or transcript that matches the query.\n<Query>: '
            + query + '\n<Document>: ' + doc, add_special_tokens=False
        )[:512 - len(self.prefix) - len(self.suffix)] + self.suffix for doc in documents]
        # Sort by token length before batching so one long passage does not pad seven short ones.
        order = sorted(range(len(seqs)), key=lambda i: len(seqs[i]))
        out = [0.0] * len(seqs)
        pad = self.tok.pad_token_id or 0
        for start in range(0, len(order), 8):
            idxs = order[start:start + 8]
            batch = [seqs[i] for i in idxs]
            width = max(map(len, batch))
            tokens = mx.array([s + [pad] * (width - len(s)) for s in batch])
            hidden = self.model.model(tokens)[mx.arange(len(batch)), mx.array([len(s) - 1 for s in batch]), :]
            logits = (self.model.model.embed_tokens.as_linear(hidden) if self.model.args.tie_word_embeddings
                      else self.model.lm_head(hidden))
            scores = mx.sigmoid(logits[:, self.yes].astype(mx.float32) - logits[:, self.no].astype(mx.float32))
            mx.eval(scores)
            for idx, val in zip(idxs, scores.tolist()):
                out[idx] = val
        return out

    def score(self, query, documents):
        out = self._score_raw(query, documents)
        if self.escalator is None or len(out) < 2:
            return out
        ranked = sorted(range(len(out)), key=lambda i: out[i], reverse=True)
        top1 = out[ranked[0]]
        top2 = out[ranked[1]]
        if top1 >= DEEP_MIN_TOP and (top1 < DEEP_MAX_TOP or (top1 - top2) < DEEP_MAX_MARGIN):
            sub_idxs = ranked[:DEEP_TOPK]
            sub_docs = [documents[i] for i in sub_idxs]
            esc_scores = self.escalator._score_raw(query, sub_docs)
            for idx, es in zip(sub_idxs, esc_scores):
                out[idx] = (1.0 - DEEP_BLEND) * out[idx] + DEEP_BLEND * es
        return out


class VisualReranker:
    INSTRUCT = (
        "Given a personal file search query, retrieve the relevant photo, "
        "screenshot, or video frame that matches the query."
    )
    SYSTEM = (
        'Judge whether the Document meets the requirements based on the Query '
        'and the Instruct provided. Note that the answer can only be "yes" or "no".'
    )

    def __init__(self):
        from concurrent.futures import ThreadPoolExecutor
        import mlx.core as mx
        from huggingface_hub import snapshot_download
        from mlx_vlm import load

        mx.set_cache_limit(512 * 1024 * 1024)
        path = os.environ.get("EIDX_VISUAL_RERANK_MODEL_PATH")
        if not path:
            # Search never downloads: a missing cache fails here instead (use `--fetch-visual`).
            path = snapshot_download(
                VISUAL_MODEL,
                revision=VISUAL_REVISION,
                allow_patterns=PATTERNS,
                local_files_only=True,
            )
        self.model, self.processor = load(path)
        tok = self.processor.tokenizer
        self.yes = tok.convert_tokens_to_ids("yes")
        self.no = tok.convert_tokens_to_ids("no")
        self._loader = ThreadPoolExecutor(max_workers=5)

    @staticmethod
    def _load_thumbnail(path):
        from PIL import Image, ImageOps

        with Image.open(path) as raw:
            img = ImageOps.exif_transpose(raw).convert("RGB")
            if max(img.size) > VISUAL_MAX_DIM:
                img.thumbnail((VISUAL_MAX_DIM, VISUAL_MAX_DIM), Image.Resampling.LANCZOS)
            return img

    def score_images(self, query, image_paths):
        import mlx.core as mx
        from mlx_vlm.utils import prepare_inputs

        if not image_paths:
            return []
        messages = [
            {"role": "system", "content": [{"type": "text", "text": self.SYSTEM}]},
            {
                "role": "user",
                "content": [
                    {
                        "type": "text",
                        "text": f"<Instruct>: {self.INSTRUCT}\n<Query>: {query}\n<Document>: ",
                    },
                    {"type": "image"},
                ],
            },
        ]
        prompt = self.processor.apply_chat_template(
            messages, tokenize=False, add_generation_prompt=True
        )
        # Decode and thumbnail all candidate images in parallel on CPU while GPU pipelines scoring.
        futures = [self._loader.submit(self._load_thumbnail, p) for p in image_paths]
        score_arrays = []
        for fut in futures:
            img = fut.result()
            inputs = prepare_inputs(
                self.processor,
                images=[img],
                prompts=prompt,
                image_token_index=self.model.config.image_token_id,
            )
            logits = self.model(
                inputs["input_ids"],
                pixel_values=inputs.get("pixel_values"),
                mask=inputs.get("attention_mask"),
                image_grid_thw=inputs.get("image_grid_thw"),
                logits_to_keep=1,
            ).logits[0, -1, :]
            score = mx.sigmoid(
                logits[self.yes].astype(mx.float32) - logits[self.no].astype(mx.float32)
            )
            mx.async_eval(score)
            score_arrays.append(score)
        mx.eval(*score_arrays)
        return [float(s.item()) for s in score_arrays]


def main():
    parser = argparse.ArgumentParser(description=f"Local {MODEL} NDJSON ping/rerank helper")
    parser.add_argument("--self-check", action="store_true", help="report protocol metadata without loading weights")
    parser.add_argument("--fetch", action="store_true", help="download the pinned text weights (335 MB) and exit")
    parser.add_argument("--fetch-deep", action="store_true", help="download the optional 4B deep text escalator weights (2.2 GB) and exit")
    parser.add_argument("--fetch-visual", action="store_true", help="download the pinned visual weights (1.8 GB) and exit")
    args = parser.parse_args()
    os.umask(0o077)
    if args.fetch or args.fetch_deep or args.fetch_visual:
        try:
            if args.fetch:
                fetch()
            if args.fetch_deep:
                fetch_deep()
            if args.fetch_visual:
                fetch_visual()
        except Exception:
            print("download failed", file=sys.stderr)
            sys.exit(1)
        return
    metadata = {
        "ok": True,
        "model": MODEL,
        "revision": REVISION,
        "deep_model": DEEP_MODEL,
        "deep_revision": DEEP_REVISION,
        "visual_model": VISUAL_MODEL,
        "visual_revision": VISUAL_REVISION,
        "max_tokens": 512,
        "batch_size": 8,
    }
    if args.self_check:
        print(json.dumps(metadata))
        return
    reranker = None
    visual_reranker = None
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
            elif request.get("op") == "rerank_images":
                query, image_paths = request["query"], request["image_paths"]
                if not isinstance(query, str) or not isinstance(image_paths, list) or not all(isinstance(p, str) for p in image_paths):
                    raise ValueError("invalid_request")
                with open(os.devnull, "w") as quiet, contextlib.redirect_stdout(quiet), contextlib.redirect_stderr(quiet):
                    if visual_reranker is None:
                        visual_reranker = VisualReranker()
                    scores = visual_reranker.score_images(query, image_paths)
                response = {"ok": True, "scores": scores}
            else:
                response = {"ok": False, "error": "unsupported_operation"}
        except Exception:
            response = {"ok": False, "error": "local_reranker_failed"}
        print(json.dumps(response), flush=True)


if __name__ == "__main__":
    main()
