//! On-device OCR **Interpreter** via Apple Vision (macOS FFI shim in `native/`).
//!
//! On non-macOS targets the crate still builds, and every OCR call returns
//! `InterpreterError::OcrFailed`.

use crate::interpreter::{InterpreterError, OcrInterpreter};
use std::path::Path;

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
