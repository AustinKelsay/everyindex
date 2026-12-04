# 02: Verify Clipstral MLX and Clef open weights locally on Apple Silicon

Type: prototype
Status: open
Blocked by: None

## Question

Can we run both **Clipstral** (`notnotsamuel/mistral-multimodal-embed-1B-MLX` or official Mistral Multimodal Embed 1B) and **Clef** (Cloudflare's open-weight Apache 2.0 multimodal **Decision model**, e.g. Clef / Clef-flash) cleanly on this Apple Silicon Mac Mac, and what are their real-world characteristics?

Specific facts to measure:
1. Exact installation/runtime requirements (MLX, PyTorch/MPS, llama.cpp, or transformers) and model download sizes.
2. Cold-start load time, peak unified memory footprint when loaded together, and per-item throughput (single image, 30–60s video **Segment**, and Clef `yes/no` + `choice` evaluation).
3. Video **Segment** input format for Clipstral (frame sampling rate, max duration, and practical window length for screen recordings).
4. Whether Apple's native Vision framework (via PyObjC / Swift CLI) is the cleanest local OCR **Interpreter** to pair alongside them.

Deliverable: Record measured numbers and model IDs so ticket `01` (runtime stack) and v1 tickets `02` and `04` can proceed with real constraints.
