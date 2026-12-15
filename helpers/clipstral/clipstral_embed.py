#!/usr/bin/env python3
"""Disposable local Clipstral (MLX) embedding helper for Everyindex (ADR 0007).

Dependencies are declared once in `helpers/clipstral/pyproject.toml` and pinned
in `helpers/clipstral/uv.lock`; invoke via:
  uv run --project helpers/clipstral --frozen helpers/clipstral/clipstral_embed.py

Speaks a narrow JSON-lines (NDJSON) protocol over stdin/stdout so the Rust core stays
completely decoupled and this directory can be deleted once native Rust/Ollama Clipstral
support lands.

Protocol (one JSON object per line on stdin -> one JSON object per line on stdout):
  {"op": "ping"}
  {"op": "embed_text", "text": "..."}
  {"op": "embed_image", "path": "/abs/path/to/image.png"}
  {"op": "embed_video_frames", "frames": ["/tmp/f01.jpg", ...]}

Success response:
  {"ok": true, "embedding": [1024 floats]}   (or {"ok": true, "model": "...", "dim": 1024} for ping)

Error response:
  {"ok": false, "error": "message"}
"""

from __future__ import annotations

import argparse
import contextlib
import importlib.util
import json
import math
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
from typing import Any

DEFAULT_MODEL_ID = "notnotsamuel/mistral-multimodal-embed-1B-MLX"
# Pinned HuggingFace commit SHA for supply-chain reproducibility.
DEFAULT_MODEL_REVISION = "8470638d023144d57a4d6428b4c780f00ebd66a2"
DEFAULT_PRESET = "8bit"
DEFAULT_IMAGE_SIZE = 448
DEFAULT_FRAME_BATCH = 4
EMBEDDING_DIM = 1024


def _l2_normalize(values: list[float]) -> list[float]:
    if len(values) != EMBEDDING_DIM:
        raise ValueError(
            f"expected {EMBEDDING_DIM}-dim embedding, got {len(values)}"
        )
    norm_sq = 0.0
    for v in values:
        if not math.isfinite(v):
            raise ValueError("embedding contains non-finite value")
        norm_sq += v * v
    if norm_sq <= 1e-12:
        raise ValueError("embedding has zero L2 norm")
    inv_norm = 1.0 / math.sqrt(norm_sq)
    return [float(v * inv_norm) for v in values]


def _to_flat_float_list(tensor_or_array: Any) -> list[float]:
    if hasattr(tensor_or_array, "tolist"):
        raw = tensor_or_array.tolist()
    else:
        raw = list(tensor_or_array)
    # Squeeze batch dimension [[...]] -> [...]
    while isinstance(raw, list) and len(raw) == 1 and isinstance(raw[0], list):
        raw = raw[0]
    return [float(x) for x in raw]


def _extract_attr_or_key(obj: Any, names: tuple[str, ...]) -> Any:
    for name in names:
        if hasattr(obj, name):
            val = getattr(obj, name)
            if val is not None:
                return val
        if isinstance(obj, dict) and obj.get(name) is not None:
            return obj[name]
    return obj


class ClipstralMlxEngine:
    """Lazy-loading Clipstral MLX embedding runner.

    Supports both:
    - Native `notnotsamuel/mistral-multimodal-embed-1B-MLX` repos (`clipstral.py` + `preprocess.py` + `weights/<preset>.safetensors`)
    - Standard `mlx_vlm` repos as a fallback.
    """

    def __init__(
        self,
        model_id: str,
        preset: str = DEFAULT_PRESET,
        image_size: int = DEFAULT_IMAGE_SIZE,
        frame_batch: int = DEFAULT_FRAME_BATCH,
        revision: str | None = None,
        cache_only: bool = False,
    ) -> None:
        self.model_id = model_id
        self.cache_only = cache_only
        self.preset = preset
        self.image_size = image_size
        self.frame_batch = frame_batch
        self.revision = (
            revision
            if revision is not None
            else (DEFAULT_MODEL_REVISION if model_id == DEFAULT_MODEL_ID else None)
        )
        self._backend: str | None = None
        self._model: Any = None
        self._processor: Any = None
        self._root: Path | None = None
        self._preprocess: Any = None
        self._tokenizer: Any = None
        self._tokenizer_eos_id: int | None = None

    def _resolve_snapshot_dir(self) -> Path:
        local = Path(self.model_id)
        if local.is_dir():
            return local.resolve()
        from huggingface_hub import snapshot_download  # type: ignore[import-not-found]

        patterns = [
            "*.py",
            "*.json",
            "*.txt",
            f"weights/{self.preset}.safetensors",
            "*.safetensors",
        ]
        download_kwargs: dict[str, Any] = {"allow_patterns": patterns}
        if self.revision:
            download_kwargs["revision"] = self.revision
        with contextlib.redirect_stdout(sys.stderr):
            try:
                snap = snapshot_download(
                    self.model_id,
                    local_files_only=True,
                    **download_kwargs,
                )
            except Exception:
                if self.cache_only:
                    raise
                snap = snapshot_download(
                    self.model_id,
                    **download_kwargs,
                )
        return Path(snap).resolve()

    def _ensure_loaded(self) -> None:
        if self._model is not None and self._backend is not None:
            return

        # Validate the actual MLX runtime BEFORE resolving/downloading multi-GB
        # HuggingFace snapshots so non-Apple-Silicon hosts fail fast cleanly.
        try:
            import mlx.core as mx  # type: ignore[import-not-found]
        except (ImportError, OSError) as exc:
            raise RuntimeError(
                "MLX (`mlx.core`) is not usable on this host. Local Clipstral MLX visual "
                "embeddings require Apple Silicon macOS (run via "
                "`uv run --project helpers/clipstral --frozen helpers/clipstral/clipstral_embed.py`), "
                "or configure a custom embedder via `--clipstral-cmd`."
            ) from exc

        snap_dir = self._resolve_snapshot_dir()
        if (snap_dir / "clipstral.py").is_file() and (snap_dir / "preprocess.py").is_file():
            if mx.metal.is_available():
                mx.set_default_device(mx.gpu)

            snap_str = str(snap_dir)
            if snap_str not in sys.path:
                sys.path.insert(0, snap_str)
            with contextlib.redirect_stdout(sys.stderr):
                import clipstral as clipstral_mod  # type: ignore[import-not-found]
                import preprocess as preprocess_mod  # type: ignore[import-not-found]

                model = clipstral_mod.load(snap_dir, self.preset)

            self._backend = "native_clipstral_mlx"
            self._model = model
            self._root = snap_dir
            self._preprocess = preprocess_mod
            # Load the 16 MB tokenizer.json once per worker instead of re-parsing it on every query.
            tok_path = snap_dir / "tokenizer.json"
            if tok_path.is_file():
                try:
                    from tokenizers import Tokenizer  # type: ignore[import-not-found]

                    tok = Tokenizer.from_file(str(tok_path))
                    pad_id = tok.token_to_id("<pad>")
                    eos_id = tok.token_to_id("</s>")
                    if pad_id is not None and eos_id is not None:
                        tok.enable_padding(direction="right", pad_id=pad_id, pad_token="<pad>")
                        self._tokenizer = tok
                        self._tokenizer_eos_id = eos_id
                except Exception:
                    self._tokenizer = None
                    self._tokenizer_eos_id = None
            return

        try:
            from mlx_vlm import load  # type: ignore[import-not-found]
        except ImportError as exc:
            raise RuntimeError(
                "mlx-vlm is not installed. Run via `uv run --project helpers/clipstral --frozen "
                "helpers/clipstral/clipstral_embed.py` on Apple Silicon."
            ) from exc

        with contextlib.redirect_stdout(sys.stderr):
            model, processor = load(str(snap_dir), trust_remote_code=False)
        self._backend = "mlx_vlm"
        self._model = model
        self._processor = processor
        self._root = snap_dir

    def embed_text(self, text: str) -> list[float]:
        if not isinstance(text, str) or not text.strip():
            raise ValueError("embed_text requires non-empty 'text'")
        self._ensure_loaded()
        if self._backend == "native_clipstral_mlx":
            import mlx.core as mx  # type: ignore[import-not-found]
            import numpy as np

            if self._tokenizer is not None and self._tokenizer_eos_id is not None:
                batch = self._tokenizer.encode_batch([text], add_special_tokens=True)
                if not all(self._tokenizer_eos_id in item.ids for item in batch):
                    raise ValueError("Tokenizer did not insert the required EOS token")
                tokenized = {
                    "input_ids": np.asarray([item.ids for item in batch], dtype=np.int64),
                    "attention_mask": np.asarray(
                        [item.attention_mask for item in batch], dtype=np.int64
                    ),
                }
            else:
                tokenized = self._preprocess.tokenize([text], self._root)
            inputs = {key: mx.array(val) for key, val in tokenized.items()}
            out = np.asarray(self._model.get_text_features(**inputs))
            return _l2_normalize(_to_flat_float_list(out))

        inputs = self._processor(text=[text])
        if hasattr(self._model, "get_text_features"):
            out = self._model.get_text_features(**inputs)
        else:
            out = self._model(**inputs)
        vec = _extract_attr_or_key(out, ("text_embeds", "text_features", "embeddings"))
        return _l2_normalize(_to_flat_float_list(vec))

    def _transcode_image_for_pil(self, src: Path, dst_dir: Path) -> Path:
        """Transcodes HEIC/HEIF or oversized images into a bounded RGB JPEG via macOS sips (or ffmpeg)."""
        out_path = dst_dir / "decoded.jpg"
        max_dim = max(self.image_size * 2, 1024)

        sips_bin = shutil.which("sips")
        if sips_bin:
            proc = subprocess.run(
                [
                    sips_bin,
                    "-s",
                    "format",
                    "jpeg",
                    "-Z",
                    str(max_dim),
                    str(src),
                    "--out",
                    str(out_path),
                ],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
                text=True,
                check=False,
            )
            if proc.returncode == 0 and out_path.is_file() and out_path.stat().st_size > 0:
                return out_path

        ffmpeg_bin = shutil.which("ffmpeg")
        if ffmpeg_bin:
            vf = f"scale='min({max_dim},iw)':'min({max_dim},ih)':force_original_aspect_ratio=decrease"
            proc = subprocess.run(
                [
                    ffmpeg_bin,
                    "-v",
                    "error",
                    "-y",
                    "-i",
                    str(src),
                    "-vf",
                    vf,
                    "-frames:v",
                    "1",
                    "-q:v",
                    "3",
                    str(out_path),
                ],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
                text=True,
                check=False,
            )
            if proc.returncode == 0 and out_path.is_file() and out_path.stat().st_size > 0:
                return out_path

        raise RuntimeError(
            f"failed to decode or downscale image '{src}' with Pillow, sips, or ffmpeg"
        )

    def _embed_image_path(self, img_path: Path) -> list[float]:
        if self._backend == "native_clipstral_mlx":
            import mlx.core as mx  # type: ignore[import-not-found]
            import numpy as np

            pixels = mx.array(self._preprocess.image_pixels(img_path, self.image_size))
            out = np.asarray(self._model.get_image_features([pixels]))
            return _l2_normalize(_to_flat_float_list(out))

        from PIL import Image  # type: ignore[import-not-found]

        with Image.open(img_path) as img:
            rgb = img.convert("RGB")
            inputs = self._processor(images=[rgb])
        if hasattr(self._model, "get_image_features"):
            out = self._model.get_image_features(**inputs)
        else:
            out = self._model(**inputs)
        vec = _extract_attr_or_key(out, ("image_embeds", "image_features", "embeddings"))
        return _l2_normalize(_to_flat_float_list(vec))

    def embed_image(self, path: str) -> list[float]:
        if not path or not os.path.isfile(path):
            raise FileNotFoundError(f"image path does not exist: {path}")
        self._ensure_loaded()
        img_path = Path(path)

        # HEIC/HEIF images are not natively decoded by Pillow without extra C extensions;
        # transcode directly on macOS via sips (or ffmpeg) with zero extra Python deps.
        if img_path.suffix.lower() in {".heic", ".heif"}:
            with tempfile.TemporaryDirectory(prefix="eidx-clipstral-img-") as tmp_dir:
                decoded = self._transcode_image_for_pil(img_path, Path(tmp_dir))
                return self._embed_image_path(decoded)

        from PIL import Image, UnidentifiedImageError  # type: ignore[import-not-found]

        try:
            return self._embed_image_path(img_path)
        except (UnidentifiedImageError, Image.DecompressionBombError, OSError):
            with tempfile.TemporaryDirectory(prefix="eidx-clipstral-img-") as tmp_dir:
                decoded = self._transcode_image_for_pil(img_path, Path(tmp_dir))
                return self._embed_image_path(decoded)

    def embed_video_frames(self, frame_paths: list[str]) -> list[float]:
        if not frame_paths:
            raise ValueError("embed_video_frames requires at least one frame path")
        for p in frame_paths:
            if not os.path.isfile(p):
                raise FileNotFoundError(f"video frame path does not exist: {p}")

        self._ensure_loaded()
        selected_paths = [Path(p) for p in frame_paths[:16]]
        if self._backend == "native_clipstral_mlx":
            import mlx.core as mx  # type: ignore[import-not-found]
            import numpy as np

            frames_arr = mx.array(
                self._preprocess.frame_pixels(selected_paths, self.image_size)
            )
            out = np.asarray(
                self._model.get_video_features(
                    [frames_arr], frame_batch=self.frame_batch
                )
            )
            return _l2_normalize(_to_flat_float_list(out))

        from PIL import Image  # type: ignore[import-not-found]

        frames = []
        for p in selected_paths:
            with Image.open(p) as img:
                frames.append(img.convert("RGB"))

        if hasattr(self._model, "get_video_features"):
            inputs = self._processor(videos=[frames])
            pixel_key = (
                "video_pixel_values"
                if "video_pixel_values" in inputs
                else "pixel_values"
            )
            out = self._model.get_video_features(inputs[pixel_key])
            vec = _extract_attr_or_key(
                out, ("video_embeds", "video_features", "embeddings")
            )
            return _l2_normalize(_to_flat_float_list(vec))

        try:
            inputs = self._processor(videos=[frames])
            out = self._model(**inputs)
            vec = _extract_attr_or_key(
                out, ("video_embeds", "video_features", "embeddings")
            )
            return _l2_normalize(_to_flat_float_list(vec))
        except Exception:
            accum = [0.0] * EMBEDDING_DIM
            for frame in frames:
                inputs = self._processor(images=[frame])
                out = self._model(**inputs)
                vec = _l2_normalize(
                    _to_flat_float_list(
                        _extract_attr_or_key(
                            out, ("image_embeds", "image_features", "embeddings")
                        )
                    )
                )
                for idx, val in enumerate(vec):
                    accum[idx] += val
            return _l2_normalize(accum)


def handle_request(engine: ClipstralMlxEngine, req: dict[str, Any]) -> dict[str, Any]:
    op = req.get("op")
    if op == "ping":
        return {"ok": True, "model": engine.model_id, "dim": EMBEDDING_DIM}
    if op == "embed_text":
        return {"ok": True, "embedding": engine.embed_text(req.get("text", ""))}
    if op == "embed_image":
        return {"ok": True, "embedding": engine.embed_image(req.get("path", ""))}
    if op == "embed_video_frames":
        frames = req.get("frames")
        if not isinstance(frames, list):
            raise ValueError("embed_video_frames requires a list of frame paths")
        return {"ok": True, "embedding": engine.embed_video_frames(frames)}
    raise ValueError(f"unsupported op: {op!r}")


def run_self_check(model_id: str) -> int:
    mlx_installed = importlib.util.find_spec("mlx") is not None
    mlx_vlm_installed = importlib.util.find_spec("mlx_vlm") is not None
    pil_installed = importlib.util.find_spec("PIL") is not None
    payload = {
        "ok": True,
        "protocol": "ndjson-v1",
        "model": model_id,
        "dim": EMBEDDING_DIM,
        "ops": ["ping", "embed_text", "embed_image", "embed_video_frames"],
        "deps": {
            "mlx": mlx_installed,
            "mlx_vlm": mlx_vlm_installed,
            "pillow": pil_installed,
        },
    }
    sys.stdout.write(json.dumps(payload) + "\n")
    sys.stdout.flush()
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="clipstral_embed.py",
        description=(
            "Disposable local Clipstral MLX embedding helper for Everyindex.\n"
            f"Default model: {DEFAULT_MODEL_ID}\n"
            "NDJSON stdin/stdout ops: ping, embed_text, embed_image, embed_video_frames."
        ),
        formatter_class=argparse.RawDescriptionHelpFormatter,
    )
    parser.add_argument(
        "--model",
        default=os.environ.get("EIDX_CLIPSTRAL_MODEL", DEFAULT_MODEL_ID),
        help=f"MLX Clipstral model repo or local path (default: {DEFAULT_MODEL_ID})",
    )
    parser.add_argument(
        "--preset",
        default=os.environ.get("EIDX_CLIPSTRAL_PRESET", DEFAULT_PRESET),
        help=f"Weight preset for native Clipstral MLX repos (4bit, 6bit, 8bit, fp16; default: {DEFAULT_PRESET})",
    )
    parser.add_argument(
        "--revision",
        default=os.environ.get("EIDX_CLIPSTRAL_REVISION"),
        help=f"Optional HuggingFace commit SHA or ref (default pinned SHA for {DEFAULT_MODEL_ID}: {DEFAULT_MODEL_REVISION})",
    )
    parser.add_argument(
        "--cache-only", action="store_true",
        default=os.environ.get("EIDX_CLIPSTRAL_CACHE_ONLY") == "1",
        help="Require local weights and disable network access for search",
    )
    parser.add_argument(
        "--self-check",
        action="store_true",
        help="Validate helper CLI, protocol contract, and optional MLX dependency status without loading weights",
    )
    parser.add_argument(
        "--once",
        action="store_true",
        help="Process a single JSON request from stdin and exit",
    )
    parser.add_argument("--socket", help="Serve NDJSON over a private Unix socket")
    parser.add_argument("--idle-timeout", type=int, default=300, help="Socket idle timeout in seconds")
    return parser


def main(argv: list[str] | None = None) -> int:
    args = build_parser().parse_args(argv)
    if args.self_check:
        return run_self_check(args.model)

    if args.cache_only:
        os.environ["HF_HUB_OFFLINE"] = "1"
    engine = ClipstralMlxEngine(
        args.model,
        preset=args.preset,
        revision=args.revision,
        cache_only=args.cache_only,
    )
    if args.socket:
        sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
        from warm_socket import serve

        def handle(request):
            try:
                return handle_request(engine, request)
            except Exception as exc:
                return {"ok": False, "error": str(exc)}

        serve(args.socket, args.idle_timeout, handle)
        return 0
    for raw_line in sys.stdin:
        line = raw_line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
            if not isinstance(req, dict):
                raise ValueError("request must be a JSON object")
            resp = handle_request(engine, req)
        except Exception as exc:  # noqa: BLE001
            resp = {"ok": False, "error": str(exc)}
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
        if args.once:
            break
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
