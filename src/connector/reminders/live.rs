use super::{ConnectorError, Inventory, Reminder};
pub use crate::connector::eventkit::Authorization;

pub const ACCESS_HINT: &str = "Check System Settings -> Privacy & Security -> Reminders for Full Access for the calling app. If unavailable, use an .ics export.";

/// Status only. No store, permission prompt or enumeration.
#[cfg(target_os = "macos")]
pub fn apple_reminders_status() -> Authorization {
    unsafe extern "C" {
        fn eidx_apple_reminders_auth_status() -> i32;
    }
    // SAFETY: No pointers or caller resources cross the boundary.
    crate::connector::eventkit::authorization(unsafe { eidx_apple_reminders_auth_status() })
}

/// Return a complete JSON array of reminders or an error. Only [] means empty.
pub trait LiveReminders: Send + Sync {
    fn authorization(&self) -> Authorization;
    fn fetch_json(&self) -> Result<Vec<u8>, ConnectorError>;
}

#[cfg(target_os = "macos")]
pub(super) struct AppleReminders;

#[cfg(target_os = "macos")]
impl LiveReminders for AppleReminders {
    fn authorization(&self) -> Authorization {
        apple_reminders_status()
    }

    fn fetch_json(&self) -> Result<Vec<u8>, ConnectorError> {
        use std::ffi::c_char;
        unsafe extern "C" {
            fn eidx_apple_reminders_fetch_json(
                json: *mut *mut c_char,
                error: *mut *mut c_char,
            ) -> i32;
        }
        crate::connector::eventkit::snapshot(
            // SAFETY: The bridge receives two valid output slots and returns owned strings.
            |json, error| unsafe { eidx_apple_reminders_fetch_json(json, error) },
            || ConnectorError::RemindersAccess(self.authorization()),
        )
    }
}

pub(super) fn load(provider: &dyn LiveReminders) -> Result<Inventory, ConnectorError> {
    let access = provider.authorization();
    if !access.readable() {
        return Err(ConnectorError::RemindersAccess(access));
    }
    let snapshot = provider.fetch_json()?;
    let access = provider.authorization();
    if !access.readable() {
        return Err(ConnectorError::RemindersAccess(access));
    }
    let rows: Vec<Reminder> = serde_json::from_slice(&snapshot)
        .map_err(|_| ConnectorError::Database("Invalid Apple Reminders snapshot".into()))?;
    let mut inventory = Inventory::default();
    for row in rows {
        row.add_to(&mut inventory, "reminders://macos")?;
    }
    Ok(inventory)
}
