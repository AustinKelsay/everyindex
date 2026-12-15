#!/usr/bin/env python3
"""Disposable local Qwen3-VL MLX multimodal reranker. NDJSON stdout; never echo private input/errors."""
import argparse
import contextlib
import json
import os
import sys

MODEL = "arthurcollet/Qwen3-VL-Reranker-2B-mlx-4bit"
REVISION = "adea566fa8d913bf78bbded001f9419e21c62cf8"
VISUAL_MAX_DIM = 384
JOINT_TEXT_MAX_CHARS = 1200

PATTERNS = ["*.json", "*.safetensors", "*.txt", "*.jinja"]


def _configured_model_path():
    return os.environ.get("EIDX_RERANK_MODEL_PATH") or os.environ.get("EIDX_VISUAL_RERANK_MODEL_PATH")


def fetch():
    """Download the pinned unified multimodal reranker weights into the Hugging Face cache."""
    from huggingface_hub import snapshot_download

    if not _configured_model_path():
        snapshot_download(MODEL, revision=REVISION, allow_patterns=PATTERNS)


class Reranker:
    TEXT_INSTRUCT = (
        "Given a personal file search query, retrieve the relevant document, "
        "screenshot text, or transcript that matches the query."
    )
    VISUAL_INSTRUCT = (
        "Given a personal file search query, retrieve the relevant photo, "
        "screenshot, or video frame that matches the query."
    )
    SYSTEM = (
        'Judge whether the Document meets the requirements based on the Query '
        'and the Instruct provided. Note that the answer can only be "yes" or "no".'
    )

    def __init__(self, model_path=None):
        from concurrent.futures import ThreadPoolExecutor
        import mlx.core as mx
        from huggingface_hub import snapshot_download
        from mlx_vlm import load

        mx.set_cache_limit(512 * 1024 * 1024)
        path = model_path or _configured_model_path()
        if not path:
            # Search never downloads: a missing cache fails here instead (use `--fetch`).
            path = snapshot_download(
                MODEL,
                revision=REVISION,
                allow_patterns=PATTERNS,
                local_files_only=True,
            )
        self.model, self.processor = load(path)
        tok = self.processor.tokenizer
        self.tok = tok
        self.yes = tok.convert_tokens_to_ids("yes")
        self.no = tok.convert_tokens_to_ids("no")
        self.text_prefix = tok.encode(
            f"<|im_start|>system\n{self.SYSTEM}<|im_end|>\n<|im_start|>user\n",
            add_special_tokens=False,
        )
        self.text_suffix = tok.encode(
            "<|im_end|>\n<|im_start|>assistant\n",
            add_special_tokens=False,
        )
        self._loader = ThreadPoolExecutor(max_workers=5)

    def score(self, query, documents):
        import mlx.core as mx

        if not documents:
            return []
        budget = 512 - len(self.text_prefix) - len(self.text_suffix)
        seqs = [
            self.text_prefix
            + self.tok.encode(
                f"<Instruct>: {self.TEXT_INSTRUCT}\n<Query>: {query}\n<Document>: {doc}",
                add_special_tokens=False,
            )[:budget]
            + self.text_suffix
            for doc in documents
        ]
        # Sort by token length before batching so one long passage does not pad seven short ones.
        order = sorted(range(len(seqs)), key=lambda i: len(seqs[i]))
        out = [0.0] * len(seqs)
        pad = self.tok.pad_token_id or 0
        for start in range(0, len(order), 8):
            idxs = order[start:start + 8]
            batch = [seqs[i] for i in idxs]
            width = max(map(len, batch))
            tokens = mx.array([s + [pad] * (width - len(s)) for s in batch])
            pos = mx.broadcast_to(
                mx.arange(width, dtype=mx.int32)[None, :], (len(batch), width)
            )
            hidden = self.model.language_model.model(tokens, position_ids=pos)[
                mx.arange(len(batch)), mx.array([len(s) - 1 for s in batch]), :
            ]
            logits = self.model.language_model.model.embed_tokens.as_linear(hidden)
            scores = mx.sigmoid(
                logits[:, self.yes].astype(mx.float32)
                - logits[:, self.no].astype(mx.float32)
            )
            mx.eval(scores)
            for idx, val in zip(idxs, scores.tolist()):
                out[idx] = val
        return out

    @staticmethod
    def _load_thumbnail(path):
        from PIL import Image, ImageOps

        with Image.open(path) as raw:
            img = ImageOps.exif_transpose(raw).convert("RGB")
            if max(img.size) > VISUAL_MAX_DIM:
                img.thumbnail((VISUAL_MAX_DIM, VISUAL_MAX_DIM), Image.Resampling.LANCZOS)
            return img

    def _visual_prompt(self, query, text=""):
        content = [
            {
                "type": "text",
                "text": f"<Instruct>: {self.VISUAL_INSTRUCT}\n<Query>: {query}\n<Document>: ",
            },
            {"type": "image"},
        ]
        if text:
            content.append({"type": "text", "text": f"\n{text[:JOINT_TEXT_MAX_CHARS]}"})
        messages = [
            {"role": "system", "content": [{"type": "text", "text": self.SYSTEM}]},
            {"role": "user", "content": content},
        ]
        return self.processor.apply_chat_template(
            messages, tokenize=False, add_generation_prompt=True
        )

    def score_images(self, query, image_paths, texts=None):
        import mlx.core as mx
        from mlx_vlm.utils import prepare_inputs

        if not image_paths:
            return []
        use_joint = texts is not None and len(texts) == len(image_paths)
        image_only_prompt = self._visual_prompt(query)
        # Decode and thumbnail all candidate images in parallel on CPU while GPU pipelines scoring.
        futures = [self._loader.submit(self._load_thumbnail, p) for p in image_paths]
        score_arrays = []
        for idx, fut in enumerate(futures):
            img = fut.result()
            prompt = (
                self._visual_prompt(query, texts[idx])
                if use_joint and texts[idx]
                else image_only_prompt
            )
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
    parser.add_argument("--fetch", action="store_true", help="download the pinned unified multimodal weights (1.8 GB) and exit")
    parser.add_argument("--fetch-visual", action="store_true", help="alias for --fetch (same unified multimodal weights)")
    parser.add_argument("--socket", help="Serve NDJSON over a private Unix socket")
    parser.add_argument("--idle-timeout", type=int, default=300, help="Socket idle timeout in seconds")
    args = parser.parse_args()
    os.umask(0o077)
    if args.fetch or args.fetch_visual:
        try:
            fetch()
        except Exception:
            print("download failed", file=sys.stderr)
            sys.exit(1)
        return
    metadata = {
        "ok": True,
        "model": MODEL,
        "revision": REVISION,
        "max_tokens": 512,
        "batch_size": 8,
        "multimodal": True,
    }
    if args.self_check:
        print(json.dumps(metadata))
        return
    reranker = None

    def handle(request):
        nonlocal reranker
        try:
            op = request.get("op")
            if op == "ping":
                response = metadata
            elif op == "rerank":
                query, documents = request["query"], request["documents"]
                if not isinstance(query, str) or not isinstance(documents, list) or not all(isinstance(d, str) for d in documents):
                    raise ValueError("invalid_request")
                # Library diagnostics are never allowed onto the protocol or to echo inputs.
                with open(os.devnull, "w") as quiet, contextlib.redirect_stdout(quiet), contextlib.redirect_stderr(quiet):
                    if reranker is None:
                        reranker = Reranker()
                    scores = reranker.score(query, documents)
                response = {"ok": True, "scores": scores}
            elif op == "rerank_images":
                query, image_paths = request["query"], request["image_paths"]
                texts = request.get("texts")
                if not isinstance(query, str) or not isinstance(image_paths, list) or not all(isinstance(p, str) for p in image_paths):
                    raise ValueError("invalid_request")
                if texts is not None and (not isinstance(texts, list) or len(texts) != len(image_paths) or not all(isinstance(t, str) for t in texts)):
                    raise ValueError("invalid_request")
                with open(os.devnull, "w") as quiet, contextlib.redirect_stdout(quiet), contextlib.redirect_stderr(quiet):
                    if reranker is None:
                        reranker = Reranker()
                    scores = reranker.score_images(query, image_paths, texts=texts)
                response = {"ok": True, "scores": scores}
            else:
                response = {"ok": False, "error": "unsupported_operation"}
        except Exception:
            response = {"ok": False, "error": "local_reranker_failed"}
        return response

    if args.socket:
        sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.realpath(__file__))))
        from warm_socket import serve

        def handle_socket(request):
            if request.get("op") == "ping":
                return dict(metadata, model=_configured_model_path() or MODEL,
                            model_loaded=reranker is not None)
            if request.get("op") == "rerank_visual":
                request["op"] = "rerank_images"
            return handle(request)

        serve(args.socket, args.idle_timeout, handle_socket)
        return

    for line in sys.stdin:
        try:
            response = handle(json.loads(line))
        except Exception:
            response = {"ok": False, "error": "local_reranker_failed"}
        print(json.dumps(response), flush=True)


if __name__ == "__main__":
    main()
