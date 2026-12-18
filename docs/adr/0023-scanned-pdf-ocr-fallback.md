# ADR 0023: Scanned PDF OCR Fallback

**Status:** Accepted
**Date:** 2026-12-18

## Decision

Add a bounded, read-only OCR fallback for image-only (scanned) PDFs modeled as `InterpreterStage::Ocr` on `ItemMediaKind::Pdf`, storing extracted text under `InterpretationKind::Ocr` with pipeline version tag `pdf-ocr-v1` (`<ocr_version>+pdf-ocr-v1`) and requiring zero Catalog schema changes.

1. **Exact trigger rule (`src/interpreter/pdf.rs`):**
   - `PdftotextInterpreter` (`pdftotext`) always runs first.
   - OCR fallback triggers only when `pdftotext` succeeds with empty or whitespace-only text (`needs_ocr_fallback(pdf_text)`) and both `OcrInterpreter::available()` and `PdfPageRenderer::available()` are true.
   - Digital PDFs with any embedded text skip page rendering and Vision OCR completely.
   - Corrupt or password-protected PDFs where `pdftotext` returns an error surface that `PdfExtraction` error directly without invoking OCR.

2. **Subprocess-isolated page rendering seam (`PdfPageRenderer` / `PdftoppmRenderer`):**
   - Pages are rendered via Poppler's `pdftoppm` (already bundled with `pdftotext` in the `poppler` package) into a private temporary directory (`eidx-pdf-ocr-*`, deleted on drop), never modifying Source files.
   - Hard resource bounds prevent pathological PDFs from exhausting CPU, RAM, or disk: at most `20` pages (`-f 1 -l 20`), longest edge capped at `2048 px` (`-scale-to 2048`), hard wall-clock timeout (`PDF_EXTRACT_TIMEOUT` = 60 s) with Unix process-group cleanup, hard temp directory cap (`64 MiB`), `--` option termination before the PDF path, numeric page ordering, and early stop once `max_extracted_text_bytes()` is reached.
   - `InterpreterSuite::native()` wires `PdftoppmRenderer`; `InterpreterSuite::new(ocr, pdf)` leaves `pdf_renderer` unset by default and exposes `.with_pdf_page_renderer(...)` for deterministic cross-platform testing.

3. **Zero-rework incremental backfill and cross-platform behavior (`src/catalog/backfill.rs`, `src/catalog/sync.rs`):**
   - Catalog remains at **v7**.
   - On existing Catalogs, unchanged digital PDFs with stored non-empty `pdf_text` immediately record their `Ocr` stage marker in `interpreter_runs` without materializing or downloading the file.
   - Unchanged scanned PDFs with empty/absent `pdf_text` materialize once, run OCR, store `kind = 'ocr'` (clearing any empty `pdf_text` row so Peek stays clean), invalidate `text_embedding` once so semantic search embeds the OCR text, and record the `Ocr` marker so later Syncs skip in 0 ms.
   - When OCR or `pdftoppm` is unavailable (such as Linux or macOS without Poppler), PDF OCR is skipped cleanly with zero errors and no `Ocr` stage marker, so installing Poppler later backfills scanned PDFs automatically.

## Considered Options

- **Bake OCR inside `PdftotextInterpreter` under `pdf_text`:** Conflates two independent Interpreters, breaks injectable `OcrInterpreter` seams in tests, and would force a `PdftotextInterpreter` version bump that re-runs `pdftotext` across every existing digital PDF.
- **In-process macOS CoreGraphics / PDFKit rendering (`CGPDFDocument`):** Avoids spawning `pdftoppm`, but runs untrusted PDF decoding inside the `eidx` process without subprocess crash/OOM/timeout isolation and adds non-portable Objective-C rendering code.
- **Character-count heuristic (e.g. `< 30` chars):** Risks double-processing short digital PDFs (brief memos, single-line receipts, test fixtures) and introduces an arbitrary threshold.

## Consequences

- Scanned receipts, signed contracts, and image-only PDFs become searchable via FTS5, semantic embeddings, reranking, Peek, MCP, Tailnet peers, and Raycast on macOS with Poppler installed.
- Digital PDFs incur zero page rendering or Vision OCR cost on both fresh Sync and upgrade backfill.
- `eidx doctor` reports `pdftoppm` readiness alongside `pdftotext` and `apple_vision_ocr`.
