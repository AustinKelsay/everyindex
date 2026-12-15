//! One Item per explicit VEVENT. RRULEs can be infinite, so only EventKit
//! expands them. An exception keeps its original RECURRENCE-ID when moved.
use super::{CALENDAR_SCHEME, ConnectorError, Event, Inventory, Person};
use crate::connector::ical::{self, Component, parameter, timestamp, unescape};
use std::path::Path;

pub(super) fn load(root: &Path) -> Result<Inventory, ConnectorError> {
    ical::load::<Builder>(root, CALENDAR_SCHEME)
}

#[derive(Default)]
struct Builder {
    item: Event,
    start: Option<(i64, bool)>,
    skipped: bool,
}

impl Component for Builder {
    const NAME: &'static str = "VEVENT";
    fn property(&mut self, name: &str, params: &str, raw: &str) {
        let item = &mut self.item;
        match name {
            "UID" => item.identifier = unescape(raw),
            "SUMMARY" => item.title = unescape(raw),
            "DESCRIPTION" => item.notes = unescape(raw),
            "LOCATION" => item.location = unescape(raw),
            "URL" => item.url = raw.to_owned(),
            "STATUS" if raw.eq_ignore_ascii_case("CANCELLED") => self.skipped = true,
            "DTSTART" => self.start = timestamp(params, raw),
            "DTEND" | "RECURRENCE-ID" => {
                let Some((secs, _)) = timestamp(params, raw) else {
                    self.skipped = true;
                    return;
                };
                if name == "DTEND" {
                    item.end_secs = Some(secs);
                } else {
                    item.occurrence = Some(secs);
                }
            }
            "ORGANIZER" | "ATTENDEE" => {
                let person = Person {
                    name: unescape(parameter(params, "CN").unwrap_or_default()),
                    email: raw.to_owned(),
                };
                if name == "ORGANIZER" {
                    item.organizer = Some(person);
                } else {
                    item.attendees.push(person);
                }
            }
            _ => (),
        }
    }

    fn emit(
        mut self,
        calendar: &str,
        inventory: &mut Inventory,
        prefix: &str,
    ) -> Result<(), ConnectorError> {
        if let Some((start, all_day)) = self.start {
            self.item.start_secs = start;
            self.item.all_day = all_day;
            if !self.skipped && self.item.valid() {
                self.item.calendar = calendar.to_owned();
                self.item.add_to(inventory, prefix)?;
            }
        }
        Ok(())
    }
}
