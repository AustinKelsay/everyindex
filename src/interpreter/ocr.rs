//! On-device OCR **Interpreters**:
//! - [`AppleVisionOcrInterpreter`]: native macOS Apple Vision via Objective-C FFI shim (`native/`).
//! - [`TesseractOcrInterpreter`]: portable, bounded `tesseract` CLI backend for Linux / non-macOS
//!   (and opt-in on macOS when `--tesseract-bin` / `EIDX_TESSERACT_BIN` is configured).

use crate::interpreter::{InterpreterError, OcrInterpreter};
use crate::subprocess::{
    OCR_TIMEOUT, binary_is_available, run_command_with_timeout_and_stdout_cap,
};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Default `tesseract` executable name looked up on `PATH`.
pub const DEFAULT_TESSERACT_BIN: &str = "tesseract";

/// Default Tesseract OCR language tag (`-l eng`).
pub const DEFAULT_TESSERACT_LANG: &str = "eng";

const MAX_TESSERACT_LANG_BYTES: usize = 128;

pub struct AppleVisionOcrInterpreter;

impl AppleVisionOcrInterpreter {
    pub fn new() -> Self {
        Self
    }
}

impl Default for AppleVisionOcrInterpreter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::InterpreterError;
    use std::ffi::{CStr, CString};
    use std::os::raw::{c_char, c_int};
    use std::path::Path;

    unsafe extern "C" {
        fn eidx_vision_ocr_file(
            path: *const c_char,
            out_text: *mut *mut c_char,
            out_error: *mut *mut c_char,
        ) -> c_int;
        fn eidx_vision_free(ptr: *mut c_char);
    }

    struct OwnedCString(*mut c_char);

    impl OwnedCString {
        fn to_lossy_string(&self) -> Option<String> {
            if self.0.is_null() {
                None
            } else {
                // SAFETY: Pointer was allocated by strdup in native/apple_vision_ocr.m
                // and remains valid until Drop calls eidx_vision_free.
                let s = unsafe { CStr::from_ptr(self.0) }
                    .to_string_lossy()
                    .into_owned();
                Some(s)
            }
        }
    }

    impl Drop for OwnedCString {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: Pointer was returned by eidx_vision_ocr_file and has not been freed yet.
                unsafe { eidx_vision_free(self.0) };
                self.0 = std::ptr::null_mut();
            }
        }
    }

    pub fn extract_text(path: &Path) -> Result<String, InterpreterError> {
        let path_str = path.to_string_lossy();
        let c_path =
            CString::new(path_str.as_ref()).map_err(|err| InterpreterError::OcrFailed {
                path: path.display().to_string(),
                message: format!("path contains interior NUL byte: {err}"),
            })?;

        let mut text_ptr: *mut c_char = std::ptr::null_mut();
        let mut err_ptr: *mut c_char = std::ptr::null_mut();

        // SAFETY: c_path is a valid NUL-terminated C string; output pointers are valid stack locals.
        let status = unsafe { eidx_vision_ocr_file(c_path.as_ptr(), &mut text_ptr, &mut err_ptr) };
        let text = OwnedCString(text_ptr);
        let err = OwnedCString(err_ptr);

        if status == 0 {
            Ok(text.to_lossy_string().unwrap_or_default())
        } else {
            Err(InterpreterError::OcrFailed {
                path: path.display().to_string(),
                message: err
                    .to_lossy_string()
                    .unwrap_or_else(|| format!("Vision OCR failed with code {status}")),
            })
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::InterpreterError;
    use std::path::Path;

    pub fn extract_text(path: &Path) -> Result<String, InterpreterError> {
        Err(InterpreterError::OcrFailed {
            path: path.display().to_string(),
            message: "Apple Vision OCR is only available on macOS".to_string(),
        })
    }
}

impl OcrInterpreter for AppleVisionOcrInterpreter {
    fn available(&self) -> bool {
        cfg!(target_os = "macos")
    }

    fn name(&self) -> &str {
        "apple_vision_ocr"
    }

    fn version(&self) -> &str {
        "macos-vision-accurate-1"
    }

    fn extract_text(&self, path: &Path) -> Result<String, InterpreterError> {
        imp::extract_text(path)
    }
}

/// Validates a Tesseract `-l` language specification (e.g. `eng`, `eng+deu`, `chi_sim`,
/// `script/Latin`). Rejects empty values, leading hyphens, traversal segments, whitespace,
/// control characters, shell metacharacters, and overly long strings.
pub fn validate_tesseract_lang(lang: &str) -> Result<&str, String> {
    let trimmed = lang.trim();
    if trimmed.is_empty() {
        return Err("tesseract language must not be empty".to_string());
    }
    if trimmed != lang {
        return Err(
            "tesseract language must not contain leading or trailing whitespace".to_string(),
        );
    }
    if trimmed.len() > MAX_TESSERACT_LANG_BYTES {
        return Err(format!(
            "tesseract language exceeds {MAX_TESSERACT_LANG_BYTES} bytes"
        ));
    }
    if trimmed.starts_with('-')
        || trimmed.starts_with('/')
        || trimmed.starts_with('+')
        || trimmed.ends_with('/')
        || trimmed.ends_with('+')
        || trimmed.contains("..")
        || trimmed.contains("//")
        || trimmed.contains("++")
    {
        return Err(format!(
            "invalid tesseract language specification '{trimmed}'"
        ));
    }
    if !trimmed
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'+' | b'/' | b'-'))
    {
        return Err(format!(
            "tesseract language '{trimmed}' contains unsupported characters"
        ));
    }
    for part in trimmed.split('+') {
        if part.is_empty() || part.starts_with('-') || part.starts_with('/') || part.ends_with('/')
        {
            return Err(format!(
                "invalid tesseract language component in '{trimmed}'"
            ));
        }
    }
    Ok(trimmed)
}

/// Portable, timeout- and memory-bounded OCR **Interpreter** backed by the local `tesseract` CLI.
///
/// Runs inside a dedicated Unix process group with stdin closed, stdout capped at
/// `max_extracted_text_bytes() + 1`, stderr capped at 256 KiB, and `OMP_THREAD_LIMIT=1`
/// (unless set by the caller) to avoid OpenMP thread thrashing during batch Syncs.
pub struct TesseractOcrInterpreter {
    binary: PathBuf,
    lang: String,
    version: String,
    timeout: Duration,
}

impl TesseractOcrInterpreter {
    pub fn new() -> Self {
        Self::build(PathBuf::from(DEFAULT_TESSERACT_BIN), DEFAULT_TESSERACT_LANG)
    }

    /// Constructs a `TesseractOcrInterpreter` honoring `EIDX_TESSERACT_BIN` and
    /// `EIDX_TESSERACT_LANG` when set and non-empty. Non-UTF-8 or whitespace-only language
    /// values are preserved so validation rejects them rather than silently falling back to `eng`.
    pub fn from_env() -> Self {
        let binary = std::env::var_os("EIDX_TESSERACT_BIN")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_TESSERACT_BIN));
        let lang = std::env::var_os("EIDX_TESSERACT_LANG")
            .filter(|v| !v.is_empty())
            .map(|v| v.to_string_lossy().into_owned())
            .unwrap_or_else(|| DEFAULT_TESSERACT_LANG.to_string());
        Self::build(binary, &lang)
    }

    pub fn with_binary(mut self, binary: impl Into<PathBuf>) -> Self {
        self.binary = binary.into();
        self
    }

    pub fn with_lang(mut self, lang: impl Into<String>) -> Self {
        let lang = lang.into();
        self.version = format!("tesseract-cli-v1:{lang}");
        self.lang = lang;
        self
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    pub fn binary(&self) -> &Path {
        &self.binary
    }

    pub fn lang(&self) -> &str {
        &self.lang
    }

    fn build(binary: PathBuf, lang: &str) -> Self {
        Self {
            binary,
            lang: lang.to_string(),
            version: format!("tesseract-cli-v1:{lang}"),
            timeout: OCR_TIMEOUT,
        }
    }
}

impl Default for TesseractOcrInterpreter {
    fn default() -> Self {
        Self::new()
    }
}

/// Normalizes relative paths to start with `./` so Tesseract cannot misinterpret a filename
/// like `-invoice.png` as a CLI flag or `stdin` as standard input.
fn safe_tesseract_input_path(path: &Path) -> PathBuf {
    if path.is_relative() && !path.starts_with(".") {
        Path::new(".").join(path)
    } else {
        path.to_path_buf()
    }
}

/// Verifies that `header` begins with a recognized binary raster image signature.
/// Prevents Tesseract's `ProcessPagesFileList` fallback from treating a plain-text file
/// with an image extension as a list of arbitrary file paths outside registered Sources.
fn has_supported_raster_magic(header: &[u8]) -> bool {
    header.starts_with(b"\x89PNG\r\n\x1a\n")
        || header.starts_with(&[0xFF, 0xD8, 0xFF])
        || header.starts_with(b"GIF87a")
        || header.starts_with(b"GIF89a")
        || header.starts_with(b"II*\0")
        || header.starts_with(b"MM\0*")
        || header.starts_with(b"II+\0")
        || header.starts_with(b"MM\0+")
        || (header.len() >= 12 && &header[..4] == b"RIFF" && &header[8..12] == b"WEBP")
        || (header.len() >= 12 && &header[4..8] == b"ftyp")
        || header.starts_with(b"\x00\x00\x00\x0cjP  ")
        || (header.len() >= 14 && &header[..2] == b"BM" && header[6..10] == [0, 0, 0, 0])
}

/// Checks that `path` is a regular file with a recognized raster image magic header before
/// spawning Tesseract (prevents non-regular-file hangs and `ProcessPagesFileList` file reads).
fn verify_raster_image_file(path: &Path) -> Result<(), InterpreterError> {
    use std::io::Read;
    let meta = std::fs::metadata(path).map_err(|err| InterpreterError::OcrFailed {
        path: path.display().to_string(),
        message: format!("cannot access image for OCR: {err}"),
    })?;
    if !meta.is_file() {
        return Err(InterpreterError::OcrFailed {
            path: path.display().to_string(),
            message: "OCR input is not a regular file".to_string(),
        });
    }
    let mut file = std::fs::File::open(path).map_err(|err| InterpreterError::OcrFailed {
        path: path.display().to_string(),
        message: format!("cannot open image for OCR: {err}"),
    })?;
    let mut header = [0u8; 16];
    let mut n = 0;
    while n < header.len() {
        let read = file
            .read(&mut header[n..])
            .map_err(|err| InterpreterError::OcrFailed {
                path: path.display().to_string(),
                message: format!("cannot read image header for OCR: {err}"),
            })?;
        if read == 0 {
            break;
        }
        n += read;
    }
    if !has_supported_raster_magic(&header[..n]) {
        return Err(InterpreterError::OcrFailed {
            path: path.display().to_string(),
            message: "input is not a supported raster image".to_string(),
        });
    }
    Ok(())
}

impl OcrInterpreter for TesseractOcrInterpreter {
    fn available(&self) -> bool {
        validate_tesseract_lang(&self.lang).is_ok() && binary_is_available(&self.binary)
    }

    fn name(&self) -> &str {
        "tesseract_ocr"
    }

    fn version(&self) -> &str {
        &self.version
    }

    fn extract_text(&self, path: &Path) -> Result<String, InterpreterError> {
        let lang =
            validate_tesseract_lang(&self.lang).map_err(|message| InterpreterError::OcrFailed {
                path: path.display().to_string(),
                message,
            })?;

        verify_raster_image_file(path)?;

        let max_bytes = crate::interpreter::text::max_extracted_text_bytes();
        let safe_input = safe_tesseract_input_path(path);
        let mut cmd = Command::new(&self.binary);
        cmd.arg(&safe_input).arg("stdout").arg("-l").arg(lang);
        if std::env::var_os("OMP_THREAD_LIMIT")
            .filter(|v| !v.is_empty())
            .is_none()
        {
            cmd.env("OMP_THREAD_LIMIT", "1");
        }

        let output = run_command_with_timeout_and_stdout_cap(
            &mut cmd,
            self.timeout,
            max_bytes.saturating_add(1),
        )
        .map_err(|err| InterpreterError::OcrFailed {
            path: path.display().to_string(),
            message: format!(
                "failed to invoke tesseract: {}",
                err.with_missing_hint("install Tesseract OCR (e.g. `apt install tesseract-ocr`)")
            ),
        })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(InterpreterError::OcrFailed {
                path: path.display().to_string(),
                message: if stderr.is_empty() {
                    format!("tesseract exited with status {}", output.status)
                } else {
                    stderr
                },
            });
        }

        let decoded = crate::interpreter::text::decode_utf8_prefix_lossy(&output.stdout, max_bytes);
        Ok(decoded.replace('\u{000c}', "\n").trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_tesseract_lang_accepts_valid_and_rejects_unsafe_specs() {
        for ok in [
            "eng",
            "deu",
            "eng+fra",
            "chi_sim+eng",
            "script/Latin",
            "ara-Latn",
        ] {
            assert_eq!(validate_tesseract_lang(ok).unwrap(), ok);
        }
        for bad in [
            "", "   ", " eng", "eng ", "-l", "--psm", "eng+-fra", "../eng", "/eng", "eng/", "eng+",
            "+eng", "eng++fra", "eng//fra", "eng fra", "eng;id", "eng\nfra",
        ] {
            assert!(
                validate_tesseract_lang(bad).is_err(),
                "expected '{bad}' to be rejected"
            );
        }
        let oversized = "a".repeat(MAX_TESSERACT_LANG_BYTES + 1);
        assert!(validate_tesseract_lang(&oversized).is_err());
    }

    #[test]
    fn safe_input_path_prefixes_relative_names_including_dash_and_stdin() {
        assert_eq!(
            safe_tesseract_input_path(Path::new("-evil.png")),
            PathBuf::from("./-evil.png")
        );
        assert_eq!(
            safe_tesseract_input_path(Path::new("stdin")),
            PathBuf::from("./stdin")
        );
        assert_eq!(
            safe_tesseract_input_path(Path::new("./already.png")),
            PathBuf::from("./already.png")
        );
        assert_eq!(
            safe_tesseract_input_path(Path::new("/tmp/photo.png")),
            PathBuf::from("/tmp/photo.png")
        );
    }

    #[test]
    fn tesseract_version_encodes_language_for_automatic_backfill() {
        let default = TesseractOcrInterpreter::new();
        assert_eq!(default.name(), "tesseract_ocr");
        assert_eq!(default.version(), "tesseract-cli-v1:eng");
        let multi = default.with_lang("eng+deu");
        assert_eq!(multi.version(), "tesseract-cli-v1:eng+deu");
    }
}
