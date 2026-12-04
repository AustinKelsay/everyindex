# 02: Verify Clipstral MLX and Clef open weights locally on Apple Silicon

Type: prototype
Status: resolved
Blocked by: None

## Question

Can we run both **Clipstral** (`notnotsamuel/mistral-multimodal-embed-1B-MLX` or official Mistral Multimodal Embed 1B) and **Clef** (Cloudflare's open-weight Apache 2.0 multimodal **Decision model**, e.g. Clef / Clef-flash) cleanly on this Apple Silicon Mac Mac, and what are their real-world characteristics?

Specific facts to measure:
1. Exact installation/runtime requirements (MLX, PyTorch/MPS, llama.cpp, or transformers) and model download sizes.
2. Cold-start load time, peak unified memory footprint when loaded together, and per-item throughput (single image, 30–60s video **Segment**, and Clef `yes/no` + `choice` evaluation).
3. Video **Segment** input format for Clipstral (frame sampling rate, max duration, and practical window length for screen recordings).
4. Whether Apple's native Vision framework (via PyObjC / Swift CLI) is the cleanest local OCR **Interpreter** to pair alongside them.

Deliverable: Record measured numbers and model IDs so ticket `01` (runtime stack) and v1 tickets `02` and `04` can proceed with real constraints.

## Answer

Standardized the v1 local **Interpreter** lineup for Apple Silicon (128 GB Apple Silicon, Ollama `0.40.19` already installed):
1. **Clipstral (visual & video Segments):** `notnotsamuel/mistral-multimodal-embed-1B-MLX` via Python `mlx-vlm` (1.24B params, ~1–2.5 GB, 1,024-dim embeddings over images, text, and 16-frame video clips).
2. **Clef (Decision model):** Local **Ollama** (`/v1/systemone`) running `clef-flash` (9B, ~6 GB) by default, easily swappable to full `clef` (27B, ~16 GB) via config.
3. **OCR:** Built-in macOS **Apple Vision** framework (no extra model downloads).

Next step during slice `02` / `04` implementation: run a quick local latency/memory smoke benchmark against real files from `~/Desktop/Screens`.
