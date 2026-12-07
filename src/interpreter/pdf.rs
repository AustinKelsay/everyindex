//! PDF text **Interpreter** backed by Poppler's local `pdftotext` CLI.

use crate::interpreter::{InterpreterError, PdfInterpreter};
use crate::subprocess::{PDF_EXTRACT_TIMEOUT, run_command_with_timeout};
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
        "poppler-cli"
    }

    fn extract_text(&self, path: &Path) -> Result<String, InterpreterError> {
        let mut cmd = Command::new("pdftotext");
        cmd.arg("-nopgbrk").arg(path).arg("-");
        let output = run_command_with_timeout(&mut cmd, PDF_EXTRACT_TIMEOUT).map_err(|err| {
            InterpreterError::PdfExtraction {
                path: path.display().to_string(),
                message: format!("failed to invoke pdftotext: {err}"),
            }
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

        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }
}
