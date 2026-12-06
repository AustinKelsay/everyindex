//! Plain-text **Interpreter**: reads text-like Items as lossy UTF-8.

use crate::interpreter::InterpreterError;
use std::path::Path;

pub struct PlainTextInterpreter;

impl PlainTextInterpreter {
    pub fn new() -> Self {
        Self
    }

    pub fn name(&self) -> &str {
        "plain_text"
    }

    pub fn version(&self) -> &str {
        "1.0"
    }

    pub fn extract_text(&self, path: &Path) -> Result<String, InterpreterError> {
        let bytes = std::fs::read(path)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

impl Default for PlainTextInterpreter {
    fn default() -> Self {
        Self::new()
    }
}
