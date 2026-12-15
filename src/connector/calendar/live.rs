use super::{ConnectorError, Event, Inventory};
use jiff::{ToSpan, Zoned};

pub const ACCESS_HINT: &str = "Check System Settings -> Privacy & Security -> Calendars for Full Access for the calling app. If unavailable, use an .ics export.";

pub use crate::connector::eventkit::Authorization;

/// Status only. No event store, permission prompt or event enumeration.
#[cfg(target_os = "macos")]
pub fn apple_calendar_status() -> Authorization {
    unsafe extern "C" {
        fn eidx_apple_calendar_auth_status() -> i32;
    }
    // SAFETY: no pointers or caller resources cross the boundary.
    crate::connector::eventkit::authorization(unsafe { eidx_apple_calendar_auth_status() })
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
        use std::ffi::c_char;
        unsafe extern "C" {
            fn eidx_apple_calendar_fetch_json(
                start: i64,
                end: i64,
                json: *mut *mut c_char,
                error: *mut *mut c_char,
            ) -> i32;
        }
        crate::connector::eventkit::snapshot(
            // SAFETY: The bridge receives two valid output slots and returns owned strings.
            |json, error| unsafe {
                eidx_apple_calendar_fetch_json(start_secs, end_secs, json, error)
            },
            || ConnectorError::CalendarAccess(self.authorization()),
        )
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
