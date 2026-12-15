//! Read-only iCalendar exports and live macOS Calendar.
mod ics;
mod live;
use super::{
    ConnectorError, IcloudDriveConnector, LocalFolderConnector, Participant, ParticipantRole,
    SourceKind,
    native::{self, Inventory, NativeSource},
};
#[cfg(target_os = "macos")]
pub use live::apple_calendar_status;
pub use live::{ACCESS_HINT, Authorization, LiveCalendar};
use serde::Deserialize;
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    sync::Arc,
};

pub const LIVE_ROOT: &str = "macos-calendar://default";
pub const EXPORT_REQUIRED: &str =
    "Live Calendar requires macOS. Pass an explicit .ics file or directory.";
pub const CALENDAR_SCHEME: &str = "calendar://";
pub const PRIVACY_NOTE: &str = "Calendar is opt-in. Event titles, times, locations, notes, URLs and participants become searchable. Serving this Catalog shares them with trusted Tailnet peers.";

pub(crate) fn is_ics(path: &Path) -> bool {
    path.extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("ics"))
}

enum Backend {
    Export(PathBuf),
    Live(Arc<dyn LiveCalendar>),
    #[cfg(not(target_os = "macos"))]
    Unsupported,
}

pub struct CalendarConnector {
    backend: Backend,
    cache: RefCell<Option<Inventory>>,
}

impl CalendarConnector {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let backend = if root.as_os_str() == LIVE_ROOT {
            #[cfg(target_os = "macos")]
            {
                Backend::Live(Arc::new(live::AppleCalendar))
            }
            #[cfg(not(target_os = "macos"))]
            {
                Backend::Unsupported
            }
        } else {
            Backend::Export(root)
        };
        Self {
            backend,
            cache: Default::default(),
        }
    }

    pub fn live(provider: Arc<dyn LiveCalendar>) -> Self {
        Self {
            backend: Backend::Live(provider),
            cache: Default::default(),
        }
    }
}

impl NativeSource for CalendarConnector {
    const KIND: SourceKind = SourceKind::Calendar;

    fn cache(&self) -> &RefCell<Option<Inventory>> {
        &self.cache
    }

    fn load(&self) -> Result<Inventory, ConnectorError> {
        match &self.backend {
            Backend::Export(root) => ics::load(root),
            Backend::Live(provider) => live::load(provider.as_ref()),
            #[cfg(not(target_os = "macos"))]
            Backend::Unsupported => Err(ConnectorError::InvalidRoot(EXPORT_REQUIRED.into())),
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Person {
    name: String,
    email: String,
}

impl Person {
    fn participant(self, role: ParticipantRole) -> Option<Participant> {
        let name = self.name.trim();
        let raw = self.email.trim();
        let address = match raw.split_once(':') {
            Some((scheme, value))
                if scheme.eq_ignore_ascii_case("mailto") || scheme.eq_ignore_ascii_case("tel") =>
            {
                let value = value.split(['?', '#']).next().unwrap_or_default();
                percent_encoding::percent_decode_str(value).decode_utf8_lossy()
            }
            Some(_) => "".into(),
            None => raw.into(),
        };
        let mut person =
            Participant::new(role, &address, (!name.is_empty()).then(|| name.to_owned()));
        let digits = person.handle.strip_prefix('+').unwrap_or(&person.handle);
        if !(person.handle.contains('@')
            || !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()))
        {
            if name.is_empty() {
                return None;
            }
            // EventKit can supply only a display name. Keep distinct names
            // separate without inventing a directory email or phone number.
            person.handle = format!("name:{}", LocalFolderConnector::hash_str(name));
        }
        Some(person)
    }
}

#[derive(Default, Deserialize)]
struct Event {
    identifier: String,
    occurrence: Option<i64>,
    start_secs: i64,
    end_secs: Option<i64>,
    #[serde(default)]
    all_day: bool,
    #[serde(default)]
    calendar: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    location: String,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    url: String,
    organizer: Option<Person>,
    #[serde(default)]
    attendees: Vec<Person>,
}

fn nanos(secs: i64) -> Option<i64> {
    secs.checked_mul(1_000_000_000)
}

impl Event {
    fn valid(&self) -> bool {
        !self.identifier.trim().is_empty() && self.end_secs.is_none_or(|end| end >= self.start_secs)
    }

    fn add_to(self, inventory: &mut Inventory, prefix: &str) -> Result<(), ConnectorError> {
        let invalid = || ConnectorError::Database("Invalid calendar event".into());
        let start = nanos(self.start_secs).ok_or_else(invalid)?;
        if !self.valid() {
            return Err(invalid());
        }
        let identity = match self.occurrence {
            Some(original) => format!("occurrence:{original}:{}", self.identifier),
            None => format!("event:{}", self.identifier),
        };
        let id = LocalFolderConnector::hash_str(&identity);
        let locator = format!("{prefix}/{id}");
        if inventory.people.contains_key(&locator) {
            return Ok(());
        }
        let mut lines = vec![
            self.title,
            self.calendar,
            format!("Start: {}", native::date(Some(start))),
        ];
        if self.all_day {
            lines.push("All day".into());
        }
        if let Some(end) = self.end_secs {
            lines.push(format!(
                "End: {}",
                native::date(Some(nanos(end).ok_or_else(invalid)?))
            ));
        }
        let place = self.location.trim();
        if !place.is_empty() {
            lines.push(format!("Location: {place}"));
        }
        let people: Vec<_> = self
            .organizer
            .into_iter()
            .filter_map(|p| p.participant(ParticipantRole::Sender))
            .chain(
                self.attendees
                    .into_iter()
                    .filter_map(|p| p.participant(ParticipantRole::Member)),
            )
            .collect();
        for person in &people {
            let label = if person.role == ParticipantRole::Sender {
                "Organizer"
            } else {
                "Attendee"
            };
            let name = person.display_name.as_deref().unwrap_or_default();
            let handle = if person.handle.starts_with("name:") {
                ""
            } else {
                &person.handle
            };
            lines.push(format!("{label}: {name} {handle}").trim_end().to_owned());
        }
        lines.extend([self.url, self.notes]);
        lines.retain(|line| !line.is_empty());
        inventory.people.insert(locator.clone(), people);
        let hints = inventory.text(
            locator,
            format!("Calendar/{id}.txt"),
            lines.join("\n"),
            Some(start),
            None,
        );
        hints.place_name = (!place.is_empty()).then(|| place.to_owned());
        Ok(())
    }
}
