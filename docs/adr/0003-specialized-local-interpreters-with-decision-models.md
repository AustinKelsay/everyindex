# Specialized local Interpreters with Decision models

Understanding is split across small, swappable local **Interpreters** rather than running one general-purpose LLM over every **Item**: Clipstral embeds images and bounded video **Segments** for visual retrieval, local OCR and speech-to-text extract exact words (covering Clipstral's out-of-scope OCR limitation), and an open-weight multimodal **Decision model** (such as Clef, API-compatible with Jev) handles fast `yes/no`, `choice`, and `score` triage in a single pass. A generative LLM is invoked only selectively when an actual prose summary is needed.

## Considered Options

- **Single multimodal LLM for tagging, OCR, and summarization:** Rejected because autoregressive generation over thousands of screenshots, docs, and video **Segments** is slow, expensive, and prone to schema drift compared to calibrated **Decisions** from a **Decision model**.
- **Clipstral alone without OCR/transcripts:** Rejected because Mistral explicitly lists OCR-heavy content as out of scope for Clipstral and short clips up to ~1 minute require segmenting longer recordings.

## Consequences

- **Decision models** do not generate prose; summarization workflows must use **Decisions** as a filter/gate to choose which **Items** or message lists warrant a separate summarization step.
- Each **Interpreter** writes versioned **Interpretations** independently into the **Catalog**, so models can be swapped or upgraded without re-running unrelated **Interpreters**.

## Amendments / Current State

- Shipped **Interpreters**:
  - Built-in pure-Rust Office and ebook Interpreter (`.docx`, `.xlsx`, `.pptx`, `.epub`, `.rtf`; ADR 0020)
  - Apple Vision OCR
  - Poppler `pdftotext`
  - Clipstral MLX (default preset `8bit`)
  - `whisper-cli` speech (`-mc 0 -sns`, to suppress hallucinated repeats and non-speech tokens)
  - Clef through Ollama (default `clef-flash`; swap to `clef` 27B with `--clef-model`)
- The optional generative summarizer is not built yet.
- Versioned **Interpretations** are backed by the `interpreter_runs` table. It records one marker per **Item** and stage (`document`, `markdown`, `pdf`, `ocr`, `visual`, `speech`, `text_embedding`), including empty results, so unchanged **Items** skip re-interpretation. A changed **Interpreter** version re-runs that stage once.
- Since ADR 0011, **Decisions** gate retrieval and triage only (`eidx triage`, `search --decision`, the MCP `triage` tool). They no longer feed an auto-approve rule, because Everyindex has no **Actions**.
