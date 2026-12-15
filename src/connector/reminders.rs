//! Explicit iCalendar tasks and independently authorized macOS Reminders.
mod live;
use super::{
    ConnectorError, LocalFolderConnector, SourceKind,
    ical::{self, Component, nanos, timestamp, unescape},
    native::{self, Inventory, NativeSource},
};
#[cfg(target_os = "macos")]
pub use live::apple_reminders_status;
pub use live::{ACCESS_HINT, Authorization, LiveReminders};
use serde::Deserialize;
use std::{cell::RefCell, path::PathBuf, sync::Arc};

pub const LIVE_ROOT: &str = "macos-reminders://default";
pub const EXPORT_REQUIRED: &str =
    "Live Reminders requires macOS. Pass an explicit .ics file or directory.";
pub const REMINDERS_SCHEME: &str = "reminders://";
pub const PRIVACY_NOTE: &str = "Reminders is opt-in. Titles, lists, status, dates, priorities, notes and URLs become searchable. Serving this Catalog shares them with trusted Tailnet peers.";

enum Backend {
    Export(PathBuf),
    Live(Arc<dyn LiveReminders>),
    #[cfg(not(target_os = "macos"))]
    Unsupported,
}

pub struct RemindersConnector {
    backend: Backend,
    cache: RefCell<Option<Inventory>>,
}

impl RemindersConnector {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let backend = if root.as_os_str() == LIVE_ROOT {
            #[cfg(target_os = "macos")]
            {
                Backend::Live(Arc::new(live::AppleReminders))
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

    pub fn live(provider: Arc<dyn LiveReminders>) -> Self {
        Self {
            backend: Backend::Live(provider),
            cache: Default::default(),
        }
    }
}

impl NativeSource for RemindersConnector {
    const KIND: SourceKind = SourceKind::Reminders;

    fn cache(&self) -> &RefCell<Option<Inventory>> {
        &self.cache
    }

    fn load(&self) -> Result<Inventory, ConnectorError> {
        match &self.backend {
            Backend::Export(root) => ical::load::<Todo>(root, REMINDERS_SCHEME),
            Backend::Live(provider) => live::load(provider.as_ref()),
            #[cfg(not(target_os = "macos"))]
            Backend::Unsupported => Err(ConnectorError::InvalidRoot(EXPORT_REQUIRED.into())),
        }
    }
}

#[derive(Default, Deserialize)]
struct Reminder {
    identifier: String,
    #[serde(default)]
    list: String,
    #[serde(default)]
    title: String,
    completed: bool,
    due_secs: Option<i64>,
    completion_secs: Option<i64>,
    #[serde(default)]
    priority: u8,
    #[serde(default)]
    notes: String,
    #[serde(default)]
    url: String,
}

impl Reminder {
    fn add_to(self, inventory: &mut Inventory, prefix: &str) -> Result<(), ConnectorError> {
        let invalid = || ConnectorError::Database("Invalid reminder snapshot".into());
        if self.identifier.trim().is_empty() || self.priority > 9 {
            return Err(invalid());
        }
        let checked = |secs| nanos(secs).ok_or_else(invalid);
        let due = self.due_secs.map(checked).transpose()?;
        let completion = self.completion_secs.map(checked).transpose()?;
        let id = LocalFolderConnector::hash_str(&self.identifier);
        let locator = format!("{prefix}/{id}");
        if inventory.contains(&locator) {
            return Ok(());
        }
        let mut lines = vec![self.title, self.list];
        lines.push(
            if self.completed || completion.is_some() {
                "Status: completed"
            } else {
                "Status: open"
            }
            .into(),
        );
        if self.priority != 0 {
            let label = match self.priority {
                1..=4 => "high",
                5 => "medium",
                _ => "low",
            };
            lines.push(format!("Priority: {label}"));
        }
        for (label, date) in [("Due", due), ("Completed", completion)] {
            if date.is_some() {
                lines.push(format!("{label}: {}", native::date(date)));
            }
        }
        lines.extend([self.notes, self.url]);
        lines.retain(|line| !line.is_empty());
        inventory.text(
            locator,
            format!("Reminders/{id}.txt"),
            lines.join("\n"),
            due.or(completion),
            None,
        );
        Ok(())
    }
}

#[derive(Default)]
struct Todo {
    item: Reminder,
    categories: Vec<String>,
    skipped: bool,
}

impl Component for Todo {
    const NAME: &'static str = "VTODO";

    fn property(&mut self, name: &str, params: &str, raw: &str) {
        let item = &mut self.item;
        match name {
            "UID" => item.identifier = unescape(raw),
            "SUMMARY" => item.title = unescape(raw),
            "DESCRIPTION" => item.notes = unescape(raw),
            "URL" => item.url = raw.to_owned(),
            "X-WR-CALNAME" => item.list = unescape(raw),
            "CATEGORIES" => self.categories.push(unescape(raw)),
            "STATUS" if raw.eq_ignore_ascii_case("CANCELLED") => self.skipped = true,
            "STATUS" if raw.eq_ignore_ascii_case("COMPLETED") => item.completed = true,
            "PRIORITY" => match raw.parse::<u8>() {
                Ok(priority @ 0..=9) => item.priority = priority,
                _ => self.skipped = true,
            },
            "DUE" | "COMPLETED" => {
                let Some((secs, _)) = timestamp(params, raw) else {
                    self.skipped = true;
                    return;
                };
                if name == "DUE" {
                    item.due_secs = Some(secs);
                } else {
                    item.completion_secs = Some(secs);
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
        if self.skipped || self.item.identifier.trim().is_empty() {
            return Ok(());
        }
        if self.item.list.is_empty() {
            self.item.list = calendar.to_owned();
        }
        for category in self.categories {
            if !category.is_empty() && category != self.item.list {
                if !self.item.list.is_empty() {
                    self.item.list.push('\n');
                }
                self.item.list.push_str(&category);
            }
        }
        self.item.add_to(inventory, prefix)
    }
}
