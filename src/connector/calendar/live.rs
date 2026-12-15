use super::{ConnectorError, Event, Inventory};
use jiff::{ToSpan, Zoned};

pub const ACCESS_HINT: &str = "Check System Settings -> Privacy & Security -> Calendars for Full Access for the calling app. If unavailable, use an .ics export.";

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

/// Status only. No event store, permission prompt or event enumeration.
#[cfg(target_os = "macos")]
pub fn apple_calendar_status() -> Authorization {
    unsafe extern "C" {
        fn eidx_apple_calendar_auth_status() -> i32;
    }
    // SAFETY: no pointers or caller resources cross the boundary.
    match unsafe { eidx_apple_calendar_auth_status() } {
        0 => Authorization::NotDetermined,
        1 => Authorization::Restricted,
        2 => Authorization::Denied,
        3 => Authorization::FullAccess,
        4 => Authorization::WriteOnly,
        _ => Authorization::Unknown,
    }
}

/// Return a complete JSON snapshot of the requested interval, or an error.
pub trait LiveCalendar: Send + Sync {
    fn authorization(&self) -> Authorization;
    fn fetch_json(&self, start_secs: i64, end_secs: i64) -> Result<Vec<u8>, ConnectorError>;
}

#[cfg(target_os = "macos")]
pub(super) struct AppleCalendar;

#[cfg(target_os = "macos")]
impl LiveCalendar for AppleCalendar {
    fn authorization(&self) -> Authorization {
        apple_calendar_status()
    }

    fn fetch_json(&self, start_secs: i64, end_secs: i64) -> Result<Vec<u8>, ConnectorError> {
        use std::ffi::{CStr, c_char};
        unsafe extern "C" {
            fn eidx_apple_calendar_fetch_json(
                start: i64,
                end: i64,
                json: *mut *mut c_char,
                error: *mut *mut c_char,
            ) -> i32;
            fn eidx_apple_eventkit_free(ptr: *mut c_char);
        }
        let mut json = std::ptr::null_mut();
        let mut error = std::ptr::null_mut();
        // SAFETY: each output is NULL or an owned, NUL-terminated string.
        // Copy before freeing both through the matching bridge allocator.
        unsafe {
            let code = eidx_apple_calendar_fetch_json(start_secs, end_secs, &mut json, &mut error);
            let result = if code == 0 && !json.is_null() {
                Ok(CStr::from_ptr(json).to_bytes().to_vec())
            } else if code == 1 {
                Err(ConnectorError::CalendarAccess(self.authorization()))
            } else {
                Err(ConnectorError::Database(if error.is_null() {
                    "Cannot read Apple Calendar".into()
                } else {
                    CStr::from_ptr(error).to_string_lossy().into_owned()
                }))
            };
            eidx_apple_eventkit_free(json);
            eidx_apple_eventkit_free(error);
            result
        }
    }
}

pub(super) fn load(provider: &dyn LiveCalendar) -> Result<Inventory, ConnectorError> {
    let access = provider.authorization();
    if !access.readable() {
        return Err(ConnectorError::CalendarAccess(access));
    }
    let now = Zoned::now();
    let start = (&now - 5.years()).timestamp().as_second();
    let end = (&now + 2.years()).timestamp().as_second();
    let rows: Vec<Event> = serde_json::from_slice(&provider.fetch_json(start, end)?)
        .map_err(|_| ConnectorError::Database("Invalid Apple Calendar snapshot".into()))?;
    let mut inventory = Inventory::default();
    for event in rows {
        event.add_to(&mut inventory, "calendar://macos")?;
    }
    Ok(inventory)
}
