use super::{Card, ConnectorError, Inventory};
use serde::Deserialize;

pub const ACCESS_HINT: &str = "Check System Settings -> Privacy & Security -> Contacts for the calling app. If unavailable, use a .vcf export.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Authorization {
    NotDetermined,
    Restricted,
    Denied,
    Authorized,
    Limited,
    Unknown,
}

impl Authorization {
    pub fn readable(self) -> bool {
        matches!(self, Self::Authorized | Self::Limited)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotDetermined => "not_determined",
            Self::Restricted => "restricted",
            Self::Denied => "denied",
            Self::Authorized => "authorized",
            Self::Limited => "limited",
            Self::Unknown => "unknown",
        }
    }
}

/// Checks TCC status without requesting permission or opening the contact store.
#[cfg(target_os = "macos")]
pub fn apple_contacts_status() -> Authorization {
    unsafe extern "C" {
        fn eidx_apple_contacts_auth_status() -> i32;
    }
    // SAFETY: no pointers or caller-owned resources cross this boundary.
    match unsafe { eidx_apple_contacts_auth_status() } {
        0 => Authorization::NotDetermined,
        1 => Authorization::Restricted,
        2 => Authorization::Denied,
        3 => Authorization::Authorized,
        4 => Authorization::Limited,
        _ => Authorization::Unknown,
    }
}

/// One complete JSON snapshot per Sync. A failed fetch must never become an empty directory.
pub trait LiveContacts: Send + Sync {
    fn authorization(&self) -> Authorization;
    fn fetch_json(&self) -> Result<Vec<u8>, ConnectorError>;
}

#[cfg(target_os = "macos")]
pub(super) struct AppleContacts;

#[cfg(target_os = "macos")]
impl LiveContacts for AppleContacts {
    fn authorization(&self) -> Authorization {
        apple_contacts_status()
    }

    fn fetch_json(&self) -> Result<Vec<u8>, ConnectorError> {
        use std::ffi::{CStr, c_char};
        unsafe extern "C" {
            fn eidx_apple_contacts_fetch_json(
                json: *mut *mut c_char,
                error: *mut *mut c_char,
            ) -> i32;
            fn eidx_apple_contacts_free(ptr: *mut c_char);
        }
        let mut json = std::ptr::null_mut();
        let mut error = std::ptr::null_mut();
        // SAFETY: the bridge writes either NULL or an owned, NUL-terminated
        // string to each output. Copy before releasing both with its allocator.
        unsafe {
            let code = eidx_apple_contacts_fetch_json(&mut json, &mut error);
            let result = if code == 0 && !json.is_null() {
                Ok(CStr::from_ptr(json).to_bytes().to_vec())
            } else if code == 1 {
                Err(ConnectorError::ContactsAccess(Authorization::Denied))
            } else {
                Err(ConnectorError::Database(if error.is_null() {
                    "Cannot read Apple Contacts".into()
                } else {
                    CStr::from_ptr(error).to_string_lossy().into_owned()
                }))
            };
            eidx_apple_contacts_free(json);
            eidx_apple_contacts_free(error);
            result
        }
    }
}

// Assemble names explicitly so the framework never fetches a formatter's
// additional keys. These strings are already decoded, unlike vCard fields.
#[derive(Default, Deserialize)]
#[serde(default)]
struct Row {
    identifier: String,
    prefix: String,
    given: String,
    middle: String,
    family: String,
    suffix: String,
    nickname: String,
    organization: String,
    emails: Vec<String>,
    phones: Vec<String>,
}

pub(super) fn load(provider: &dyn LiveContacts) -> Result<Inventory, ConnectorError> {
    let status = provider.authorization();
    if !status.readable() {
        return Err(ConnectorError::ContactsAccess(status));
    }
    let rows: Vec<Row> = serde_json::from_slice(&provider.fetch_json()?)
        .map_err(|_| ConnectorError::Database("Invalid Apple Contacts snapshot".into()))?;
    let mut inventory = Inventory::default();
    for row in rows {
        if row.identifier.trim().is_empty() {
            return Err(ConnectorError::Database(
                "Missing Apple Contacts identifier".into(),
            ));
        }
        let mut card = Card {
            uid: Some(row.identifier),
            ..Default::default()
        };
        let name = [row.family, row.given, row.middle, row.prefix, row.suffix];
        card.values(
            "N",
            name.into_iter()
                .map(|part| part.trim().to_owned())
                .collect(),
        );
        card.values("NICKNAME", vec![row.nickname.trim().to_owned()]);
        card.values("ORG", vec![row.organization.trim().to_owned()]);
        card.values("EMAIL", row.emails);
        card.values("TEL", row.phones);
        card.add_to(&mut inventory, "contacts://macos");
    }
    Ok(inventory)
}
