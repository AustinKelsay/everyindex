# ADR 0025: Cross-Platform OCR via Bounded Tesseract Subprocess

- **Status:** Accepted
- **Date:** 2026-12-18

## Decision

Add a portable, bounded **`TesseractOcrInterpreter`** (`tesseract` CLI) implementing the existing `OcrInterpreter` trait so Linux and other non-macOS platforms get full local OCR across images, video keyframes, email/chat image attachments, and scanned PDFs (ADR 0023) without changing macOS Apple Vision defaults, Catalog schema (**v7**), or Tailnet peer wire formats.

1. **Platform-aware native default.** `InterpreterSuite::native()` continues to select `AppleVisionOcrInterpreter` on macOS (zero behavior change) and selects `TesseractOcrInterpreter::from_env()` on non-macOS platforms. On macOS, passing `--tesseract-bin` / `EIDX_TESSERACT_BIN` explicitly opts into `TesseractOcrInterpreter` (e.g., for custom Tesseract language packs); otherwise Apple Vision remains the default.
2. **Graceful unavailability and backfill semantics.** `TesseractOcrInterpreter::available()` checks executable availability on `PATH` (or at an explicit path) without spawning a subprocess. When `tesseract` is not installed on Linux, `available()` returns `false`, Sync completes cleanly without failing or recording a false `ocr` run marker, and installing `tesseract` later triggers automatic backfill on the next Sync.
3. **Language-versioned `interpreter_runs` tracking.** `TesseractOcrInterpreter` reports `name() = "tesseract_ocr"` and `version() = "tesseract-cli-v1:<lang>"` (default `<lang> = "eng"`). Changing `--tesseract-lang` / `EIDX_TESSERACT_LANG` automatically re-runs OCR backfill on existing images and scanned PDFs, while keeping unchanged Syncs zero-work.
4. **Hardened subprocess execution.**
   - Validates language tags against `[A-Za-z0-9_+/\-]` (rejecting empty values, leading `-`, `..`, whitespace, control characters, and values > 128 bytes) before invocation.
   - Prefixes relative input paths with `./` so filenames like `-file.png` or `stdin` cannot inject Tesseract flags or hang reading standard input.
   - Executes inside a dedicated Unix process group with `OCR_TIMEOUT` (60 s), `Stdio::null()` stdin, stdout capped at `max_extracted_text_bytes() + 1`, stderr capped at 256 KiB, and `OMP_THREAD_LIMIT=1` (unless already set by the caller) to avoid OpenMP thread thrashing during batch Syncs.
   - Strips Tesseract form-feed (`\x0c`) characters and trims surrounding whitespace so blank images produce empty text cleanly.
5. **Diagnostics.** `eidx doctor` keeps `"apple_vision_ocr"` on macOS (adding `"tesseract_ocr"` only if `--tesseract-bin` is explicitly set) and reports `"tesseract_ocr"` on non-macOS with redacted status and an actionable install hint when missing.

## Considered Options

- **Link `libtesseract` / `leptonica` via C FFI:** Rejected. Native C++ library linkage adds heavy system build dependencies, complicates static/portable Linux release binaries across Ubuntu/Debian/Fedora/Arch, and increases memory-safety risk compared to a timeout-bounded, process-group-isolated CLI subprocess (matching `pdftotext`, `pdftoppm`, `ffmpeg`, and `whisper-cli`).
- **Keep OCR macOS-only:** Rejected. Linux Tailnet peers already support local folders, Mail (Thunderbird/Mbox/Maildir), Browsers, Office/eBook documents, Calendar/Reminders `.ics`, and Contacts `.vcf`, leaving screenshots, receipts, video slides, and scanned PDFs unsearchable on Linux.

## Consequences

- Linux machines with `tesseract` installed automatically OCR images, video keyframes, attachments, and scanned PDFs (when `pdftoppm` is also present) during `eidx sync`, and serve those Interpretations over Tailnet peer search and MCP.
- Linux machines without `tesseract` retain exact non-failing graceful skip behavior and receive a clear `eidx doctor` warning.
- macOS behavior, Catalog schema **v7**, and existing `AppleVisionOcrInterpreter` run markers remain 100% unchanged.
