//! EventKit shares authorization values and the bridge allocator across entity types.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Authorization {
    NotDetermined,
    Restricted,
    Denied,
    FullAccess,
    WriteOnly,
    Unknown,
}

impl Authorization {
    pub fn readable(self) -> bool {
        self == Self::FullAccess
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotDetermined => "not_determined",
            Self::Restricted => "restricted",
            Self::Denied => "denied",
            Self::FullAccess => "full_access",
            Self::WriteOnly => "write_only",
            Self::Unknown => "unknown",
        }
    }
}

#[cfg(target_os = "macos")]
pub(super) fn authorization(status: i32) -> Authorization {
    match status {
        0 => Authorization::NotDetermined,
        1 => Authorization::Restricted,
        2 => Authorization::Denied,
        3 => Authorization::FullAccess,
        4 => Authorization::WriteOnly,
        _ => Authorization::Unknown,
    }
}

#[cfg(target_os = "macos")]
pub(super) fn snapshot(
    fetch: impl FnOnce(*mut *mut std::ffi::c_char, *mut *mut std::ffi::c_char) -> i32,
    denied: impl FnOnce() -> super::ConnectorError,
) -> Result<Vec<u8>, super::ConnectorError> {
    use std::ffi::{CStr, c_char};
    unsafe extern "C" {
        fn eidx_apple_eventkit_free(ptr: *mut c_char);
    }
    let mut json = std::ptr::null_mut();
    let mut error = std::ptr::null_mut();
    let code = fetch(&mut json, &mut error);
    // SAFETY: Both bridge functions return owned NUL-terminated strings or NULL.
    // Copy before freeing both with the matching bridge allocator.
    unsafe {
        let result = if code == 0 && !json.is_null() {
            Ok(CStr::from_ptr(json).to_bytes().to_vec())
        } else if code == 1 {
            Err(denied())
        } else {
            Err(super::ConnectorError::Database(if error.is_null() {
                "Cannot read EventKit snapshot".into()
            } else {
                CStr::from_ptr(error).to_string_lossy().into_owned()
            }))
        };
        eidx_apple_eventkit_free(json);
        eidx_apple_eventkit_free(error);
        result
    }
}
