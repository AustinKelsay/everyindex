//! PDF text **Interpreter** (`pdftotext`) and scanned-PDF OCR fallback (`pdftoppm` + `OcrInterpreter`).
//!
//! Native text PDFs are extracted exclusively by `pdftotext` with zero page rendering.
//! When `pdftotext` succeeds with empty/whitespace-only text and an OCR interpreter plus
//! page renderer are available, pages are rendered into a private temporary directory with
//! strict page, dimension, disk, and wall-clock bounds, then fed through `OcrInterpreter`.

use crate::interpreter::{InterpreterError, OcrInterpreter, PdfInterpreter};
use crate::subprocess::{
    PDF_EXTRACT_TIMEOUT, run_command_with_timeout_and_dir_cap,
    run_command_with_timeout_and_stdout_cap,
};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Maximum number of pages rasterized per scanned PDF during OCR fallback.
pub const MAX_PDF_OCR_PAGES: usize = 20;

/// Maximum rendered pixel dimension on the longest edge (`pdftoppm -scale-to`).
/// Keeps standard US Letter pages crisp (~186 DPI) while bounding oversized poster/CAD pages.
pub const MAX_PDF_OCR_PAGE_DIM: u32 = 2048;

/// Hard temporary-directory byte cap for rendered page PNGs during a single PDF OCR run.
pub const MAX_PDF_OCR_RENDER_DIR_BYTES: u64 = 64 * 1024 * 1024;

const PAGE_FILE_PREFIX: &str = "page";

/// Returns true when extracted `pdf_text` contains no non-whitespace characters and
/// therefore qualifies for scanned-PDF OCR fallback.
pub fn needs_ocr_fallback(pdf_text: &str) -> bool {
    pdf_text.trim().is_empty()
}

pub struct PdftotextInterpreter;

impl PdftotextInterpreter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for PdftotextInterpreter {
    fn default() -> Self {
        Self::new()
    }
}

impl PdfInterpreter for PdftotextInterpreter {
    fn name(&self) -> &str {
        "pdftotext"
    }

    fn version(&self) -> &str {
        "poppler-cli-v2"
    }

    fn extract_text(&self, path: &Path) -> Result<String, InterpreterError> {
        let max_bytes = crate::interpreter::text::max_extracted_text_bytes();
        let mut cmd = Command::new("pdftotext");
        cmd.arg("-nopgbrk").arg("--").arg(path).arg("-");
        // Retain at most `max_bytes + 1` bytes in memory while draining any remaining stdout so
        // oversized PDFs stay bounded in RAM and `decode_utf8_prefix_lossy` detects truncation.
        let output = run_command_with_timeout_and_stdout_cap(
            &mut cmd,
            PDF_EXTRACT_TIMEOUT,
            max_bytes.saturating_add(1),
        )
        .map_err(|err| InterpreterError::PdfExtraction {
            path: path.display().to_string(),
            message: format!(
                "failed to invoke pdftotext: {}",
                err.with_missing_hint("install Poppler with `brew install poppler`")
            ),
        })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(InterpreterError::PdfExtraction {
                path: path.display().to_string(),
                message: if stderr.is_empty() {
                    format!("pdftotext exited with status {}", output.status)
                } else {
                    stderr
                },
            });
        }

        Ok(crate::interpreter::text::decode_utf8_prefix_lossy(
            &output.stdout,
            max_bytes,
        ))
    }
}

/// Renders pages of a PDF into temporary image files for scanned-PDF OCR fallback.
pub trait PdfPageRenderer: Send + Sync {
    /// An unavailable renderer must not fail Sync or record a completed OCR stage marker.
    fn available(&self) -> bool {
        true
    }

    /// Renders up to `max_pages` pages (1-indexed, ascending order) into `out_dir`
    /// and returns the rendered image paths in page order.
    fn render_pages(
        &self,
        pdf_path: &Path,
        out_dir: &Path,
        max_pages: usize,
    ) -> Result<Vec<PathBuf>, InterpreterError>;
}

/// Poppler `pdftoppm`-backed page renderer with bounded page count, image dimensions,
/// disk usage, and wall-clock timeout.
pub struct PdftoppmRenderer {
    binary: PathBuf,
}

impl PdftoppmRenderer {
    pub fn new() -> Self {
        Self {
            binary: PathBuf::from("pdftoppm"),
        }
    }

    pub fn with_binary(binary: impl Into<PathBuf>) -> Self {
        Self {
            binary: binary.into(),
        }
    }
}

impl Default for PdftoppmRenderer {
    fn default() -> Self {
        Self::new()
    }
}

impl PdfPageRenderer for PdftoppmRenderer {
    fn available(&self) -> bool {
        binary_is_available(&self.binary)
    }

    fn render_pages(
        &self,
        pdf_path: &Path,
        out_dir: &Path,
        max_pages: usize,
    ) -> Result<Vec<PathBuf>, InterpreterError> {
        if max_pages == 0 {
            return Ok(Vec::new());
        }
        let prefix = out_dir.join(PAGE_FILE_PREFIX);
        let mut cmd = Command::new(&self.binary);
        cmd.arg("-png")
            .arg("-scale-to")
            .arg(MAX_PDF_OCR_PAGE_DIM.to_string())
            .arg("-f")
            .arg("1")
            .arg("-l")
            .arg(max_pages.to_string())
            .arg("--")
            .arg(pdf_path)
            .arg(&prefix);

        let output = run_command_with_timeout_and_dir_cap(
            &mut cmd,
            PDF_EXTRACT_TIMEOUT,
            Some((out_dir, MAX_PDF_OCR_RENDER_DIR_BYTES)),
        )
        .map_err(|err| InterpreterError::OcrFailed {
            path: pdf_path.display().to_string(),
            message: format!(
                "failed to render PDF pages with pdftoppm: {}",
                err.with_missing_hint("install Poppler with `brew install poppler`")
            ),
        })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(InterpreterError::OcrFailed {
                path: pdf_path.display().to_string(),
                message: if stderr.is_empty() {
                    format!("pdftoppm exited with status {}", output.status)
                } else {
                    format!("pdftoppm failed: {stderr}")
                },
            });
        }

        collect_rendered_pages(out_dir, max_pages).map_err(|err| InterpreterError::OcrFailed {
            path: pdf_path.display().to_string(),
            message: format!("failed reading rendered PDF pages: {err}"),
        })
    }
}

/// Renders pages of a scanned PDF into a private temporary directory, runs `ocr` across
/// pages in ascending numeric order, and joins non-empty page outputs within `max_bytes`.
pub fn extract_pdf_ocr_text(
    pdf_path: &Path,
    renderer: &dyn PdfPageRenderer,
    ocr: &dyn OcrInterpreter,
    max_pages: usize,
) -> Result<String, InterpreterError> {
    let max_bytes = crate::interpreter::text::max_extracted_text_bytes();
    extract_pdf_ocr_text_bounded(pdf_path, renderer, ocr, max_pages, max_bytes)
}

fn extract_pdf_ocr_text_bounded(
    pdf_path: &Path,
    renderer: &dyn PdfPageRenderer,
    ocr: &dyn OcrInterpreter,
    max_pages: usize,
    max_bytes: usize,
) -> Result<String, InterpreterError> {
    if max_pages == 0 || max_bytes == 0 {
        return Ok(String::new());
    }
    let temp_dir = tempfile::Builder::new().prefix("eidx-pdf-ocr-").tempdir()?;
    let pages = renderer.render_pages(pdf_path, temp_dir.path(), max_pages)?;

    let mut combined = String::new();
    for page_path in pages.into_iter().take(max_pages) {
        let sep_len = if combined.is_empty() { 0 } else { 2 };
        if combined.len().saturating_add(sep_len) >= max_bytes {
            break;
        }
        let raw = ocr.extract_text(&page_path)?;
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let remaining = max_bytes - combined.len() - sep_len;
        let end = if trimmed.len() <= remaining {
            trimmed.len()
        } else {
            let mut e = remaining;
            while e > 0 && !trimmed.is_char_boundary(e) {
                e -= 1;
            }
            e
        };
        if end == 0 {
            break;
        }
        if sep_len > 0 {
            combined.push_str("\n\n");
        }
        combined.push_str(&trimmed[..end]);
        if end < trimmed.len() {
            break;
        }
    }
    drop(temp_dir);
    Ok(combined)
}

/// Collects regular non-symlink `page-<N>.png` files in `out_dir`, sorted strictly by numeric `N`.
fn collect_rendered_pages(out_dir: &Path, max_pages: usize) -> std::io::Result<Vec<PathBuf>> {
    let mut numbered: Vec<(usize, PathBuf)> = Vec::new();
    for entry_res in std::fs::read_dir(out_dir)? {
        let entry = entry_res?;
        let file_type = entry.file_type()?;
        if !file_type.is_file() {
            continue;
        }
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if let Some(page_num) = parse_rendered_page_number(name) {
            numbered.push((page_num, entry.path()));
        }
    }
    numbered.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    Ok(numbered
        .into_iter()
        .take(max_pages)
        .map(|(_, path)| path)
        .collect())
}

fn parse_rendered_page_number(file_name: &str) -> Option<usize> {
    let stem = file_name.strip_suffix(".png")?;
    let digits = stem.strip_prefix("page-")?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<usize>().ok()
}

fn binary_is_available(binary: &Path) -> bool {
    if binary.components().count() > 1 {
        return is_executable_file(binary);
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| is_executable_file(&dir.join(binary)))
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct StubRenderer {
        pages: Vec<&'static str>,
    }

    impl PdfPageRenderer for StubRenderer {
        fn render_pages(
            &self,
            _pdf_path: &Path,
            out_dir: &Path,
            max_pages: usize,
        ) -> Result<Vec<PathBuf>, InterpreterError> {
            let mut out = Vec::new();
            for (idx, content) in self.pages.iter().take(max_pages).enumerate() {
                let path = out_dir.join(format!("page-{}.png", idx + 1));
                std::fs::write(&path, content)?;
                out.push(path);
            }
            Ok(out)
        }
    }

    struct CountingOcr {
        calls: AtomicUsize,
    }

    impl OcrInterpreter for CountingOcr {
        fn name(&self) -> &str {
            "counting_ocr"
        }

        fn version(&self) -> &str {
            "1"
        }

        fn extract_text(&self, path: &Path) -> Result<String, InterpreterError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            Ok(std::fs::read_to_string(path)?)
        }
    }

    #[test]
    fn needs_ocr_fallback_only_for_empty_or_whitespace_text() {
        assert!(needs_ocr_fallback(""));
        assert!(needs_ocr_fallback("   \r\n\t\x0c  "));
        assert!(!needs_ocr_fallback("Invoice #1"));
        assert!(!needs_ocr_fallback(" a "));
    }

    #[test]
    fn collect_rendered_pages_sorts_numerically_and_ignores_other_files() {
        let dir = tempfile::tempdir().unwrap();
        for name in [
            "page-10.png",
            "page-2.png",
            "page-1.png",
            "page-03.png",
            "notes.txt",
            "page-abc.png",
        ] {
            std::fs::write(dir.path().join(name), b"x").unwrap();
        }
        let pages = collect_rendered_pages(dir.path(), 20).unwrap();
        let names: Vec<_> = pages
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(
            names,
            vec!["page-1.png", "page-2.png", "page-03.png", "page-10.png"]
        );
    }

    #[test]
    fn extract_pdf_ocr_text_joins_non_empty_pages_and_stops_at_byte_budget() {
        let renderer = StubRenderer {
            pages: vec![
                "Page one text",
                "   ",
                "Page three café",
                "Page four skipped",
            ],
        };
        let ocr = CountingOcr {
            calls: AtomicUsize::new(0),
        };
        let full =
            extract_pdf_ocr_text_bounded(Path::new("scan.pdf"), &renderer, &ocr, 10, 1024).unwrap();
        assert_eq!(
            full,
            "Page one text\n\nPage three café\n\nPage four skipped"
        );
        assert_eq!(ocr.calls.load(Ordering::SeqCst), 4);

        let ocr2 = CountingOcr {
            calls: AtomicUsize::new(0),
        };
        // Budget fits page 1 (13 bytes) + "\n\n" (2 bytes) + "Page three caf" (14 bytes) = 29 bytes;
        // 'é' is 2 bytes so budget 30 stops cleanly before 'é' and never invokes OCR on page 4.
        let truncated =
            extract_pdf_ocr_text_bounded(Path::new("scan.pdf"), &renderer, &ocr2, 10, 30).unwrap();
        assert_eq!(truncated, "Page one text\n\nPage three caf");
        assert_eq!(ocr2.calls.load(Ordering::SeqCst), 3);

        // Exact separator boundary (`len("Page one text") + 2 == 15`) must NOT emit trailing
        // "\n\n" and must NOT invoke OCR on page 2.
        let ocr3 = CountingOcr {
            calls: AtomicUsize::new(0),
        };
        let exact_sep =
            extract_pdf_ocr_text_bounded(Path::new("scan.pdf"), &renderer, &ocr3, 10, 15).unwrap();
        assert_eq!(exact_sep, "Page one text");
        assert_eq!(ocr3.calls.load(Ordering::SeqCst), 1);

        // Multi-byte first char exceeding a 1-byte remainder must NOT emit trailing "\n\n".
        let mb_renderer = StubRenderer {
            pages: vec!["abc", "élan"],
        };
        let ocr4 = CountingOcr {
            calls: AtomicUsize::new(0),
        };
        let mb_fit =
            extract_pdf_ocr_text_bounded(Path::new("scan.pdf"), &mb_renderer, &ocr4, 10, 6)
                .unwrap();
        assert_eq!(mb_fit, "abc");
    }

    #[test]
    fn binary_is_available_handles_missing_explicit_path() {
        assert!(!binary_is_available(Path::new(
            "/nonexistent-dir-for-eidx/pdftoppm"
        )));
    }
}
