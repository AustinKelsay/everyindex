//! PDF text **Interpreter** backed by Poppler's local `pdftotext` CLI.

use crate::interpreter::{InterpreterError, PdfInterpreter};
use crate::subprocess::{PDF_EXTRACT_TIMEOUT, run_command_with_timeout_and_stdout_cap};
use std::path::Path;
use std::process::Command;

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
        cmd.arg("-nopgbrk").arg(path).arg("-");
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
