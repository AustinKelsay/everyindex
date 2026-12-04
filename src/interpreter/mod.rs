//! Interpreters extract structured Interpretations from Items and Segments locally.

pub mod ocr;
pub mod pdf;
pub mod text;

pub use ocr::AppleVisionOcrInterpreter;
pub use pdf::PdftotextInterpreter;
pub use text::PlainTextInterpreter;

use crate::connector::ItemMediaKind;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::Path;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterpretationKind {
    Text,
    PdfText,
    Ocr,
}

impl InterpretationKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            InterpretationKind::Text => "text",
            InterpretationKind::PdfText => "pdf_text",
            InterpretationKind::Ocr => "ocr",
        }
    }
}

impl fmt::Display for InterpretationKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interpretation {
    pub interpreter_name: String,
    pub interpreter_version: String,
    pub kind: InterpretationKind,
    pub content: String,
}

#[derive(Debug, Error)]
pub enum InterpreterError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("pdf extraction failed for '{path}': {message}")]
    PdfExtraction { path: String, message: String },
    #[error("ocr failed for '{path}': {message}")]
    OcrFailed { path: String, message: String },
}

pub trait OcrInterpreter: Send + Sync {
    fn name(&self) -> &str;
    fn version(&self) -> &str;
    fn extract_text(&self, path: &Path) -> Result<String, InterpreterError>;
}

pub trait PdfInterpreter: Send + Sync {
    fn name(&self) -> &str;
    fn version(&self) -> &str;
    fn extract_text(&self, path: &Path) -> Result<String, InterpreterError>;
}

pub struct InterpreterSuite {
    text: PlainTextInterpreter,
    ocr: Box<dyn OcrInterpreter>,
    pdf: Box<dyn PdfInterpreter>,
}

impl InterpreterSuite {
    pub fn native() -> Self {
        Self::new(
            Box::new(AppleVisionOcrInterpreter::new()),
            Box::new(PdftotextInterpreter::new()),
        )
    }

    pub fn new(ocr: Box<dyn OcrInterpreter>, pdf: Box<dyn PdfInterpreter>) -> Self {
        Self {
            text: PlainTextInterpreter::new(),
            ocr,
            pdf,
        }
    }

    pub fn interpret(
        &self,
        path: &Path,
        media_kind: ItemMediaKind,
    ) -> Result<Option<Interpretation>, InterpreterError> {
        match media_kind {
            ItemMediaKind::Text => {
                let content = self.text.extract_text(path)?;
                Ok(Some(Interpretation {
                    interpreter_name: self.text.name().to_string(),
                    interpreter_version: self.text.version().to_string(),
                    kind: InterpretationKind::Text,
                    content,
                }))
            }
            ItemMediaKind::Pdf => {
                let content = self.pdf.extract_text(path)?;
                Ok(Some(Interpretation {
                    interpreter_name: self.pdf.name().to_string(),
                    interpreter_version: self.pdf.version().to_string(),
                    kind: InterpretationKind::PdfText,
                    content,
                }))
            }
            ItemMediaKind::Image => {
                let content = self.ocr.extract_text(path)?;
                Ok(Some(Interpretation {
                    interpreter_name: self.ocr.name().to_string(),
                    interpreter_version: self.ocr.version().to_string(),
                    kind: InterpretationKind::Ocr,
                    content,
                }))
            }
            ItemMediaKind::Video | ItemMediaKind::Audio => Ok(None),
        }
    }
}
