//! Opt-in vCard exports and live macOS Contacts. Only the directory projection is materialized.
use super::{
    ConnectorError, IcloudDriveConnector, LocalFolderConnector, Participant, ParticipantRole,
    SourceKind,
    native::{self, Inventory, NativeSource},
    normalize_handle,
};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
};

pub const LIVE_ROOT: &str = "macos-contacts://default";
pub const EXPORT_REQUIRED: &str =
    "Live Contacts requires macOS. On other platforms, pass an explicit .vcf file or directory.";
pub const CONTACTS_SCHEME: &str = "contacts://";

mod live;
#[cfg(target_os = "macos")]
pub use live::apple_contacts_status;
pub use live::{ACCESS_HINT, Authorization, LiveContacts};

enum Backend {
    Export(PathBuf),
    Live(Arc<dyn LiveContacts>),
    #[cfg(not(target_os = "macos"))]
    Unsupported,
}

pub struct ContactsConnector {
    backend: Backend,
    cache: RefCell<Option<Inventory>>,
}

impl ContactsConnector {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        if root.as_os_str() == LIVE_ROOT {
            #[cfg(target_os = "macos")]
            return Self::live(Arc::new(live::AppleContacts));
            #[cfg(not(target_os = "macos"))]
            return Self {
                backend: Backend::Unsupported,
                cache: Default::default(),
            };
        }
        Self {
            backend: Backend::Export(root),
            cache: Default::default(),
        }
    }

    pub fn live(provider: Arc<dyn LiveContacts>) -> Self {
        Self {
            backend: Backend::Live(provider),
            cache: Default::default(),
        }
    }
}

pub(crate) fn is_vcard(path: &Path) -> bool {
    path.extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("vcf"))
}

impl NativeSource for ContactsConnector {
    const KIND: SourceKind = SourceKind::Contacts;

    fn cache(&self) -> &RefCell<Option<Inventory>> {
        &self.cache
    }

    fn load(&self) -> Result<Inventory, ConnectorError> {
        let root = match &self.backend {
            Backend::Live(provider) => return live::load(provider.as_ref()),
            Backend::Export(root) => root,
            #[cfg(not(target_os = "macos"))]
            Backend::Unsupported => {
                return Err(ConnectorError::InvalidRoot(EXPORT_REQUIRED.into()));
            }
        };
        let meta = fs::symlink_metadata(root)?;
        if !(meta.is_dir() || meta.is_file() && is_vcard(root)) {
            return Err(ConnectorError::InvalidRoot(root.display().to_string()));
        }
        let prefix = format!("{CONTACTS_SCHEME}{}", native::root_id(root)?);
        let mut inventory = Inventory::default();
        for entry in walkdir::WalkDir::new(root)
            .follow_root_links(false)
            .sort_by_file_name()
        {
            let entry = entry?;
            if !entry.file_type().is_file()
                || !is_vcard(entry.path())
                || IcloudDriveConnector::is_dataless_metadata(&entry.metadata()?)
            {
                continue;
            }
            let bytes = fs::read(entry.path())?;
            parse(&String::from_utf8_lossy(&bytes), |card| {
                card.add_to(&mut inventory, &prefix);
            });
        }
        Ok(inventory)
    }
}

#[derive(Default)]
struct Card {
    uid: Option<String>,
    names: Vec<String>,
    orgs: Vec<String>,
    handles: BTreeSet<String>,
}

impl Card {
    fn add_to(self, inventory: &mut Inventory, prefix: &str) {
        // Without a UID, keep the locator stable across renames, file moves
        // within the export and reordered or differently formatted handles.
        let identity = if let Some(uid) = self.uid {
            format!("uid:{uid}")
        } else if !self.handles.is_empty() {
            let handles = self.handles.iter().map(String::as_str).collect::<Vec<_>>();
            format!("handles:{}", handles.join("\0"))
        } else {
            return;
        };
        let id = LocalFolderConnector::hash_str(&identity);
        let locator = format!("{prefix}/{id}");
        if inventory.people.contains_key(&locator) {
            return;
        }
        let fields = self.names.iter().chain(&self.orgs).chain(&self.handles);
        let text = fields.map(String::as_str).collect::<Vec<_>>().join("\n");
        if text.is_empty() {
            return;
        }
        let people = self
            .handles
            .into_iter()
            .map(|handle| Participant {
                role: ParticipantRole::ContactIdentity,
                handle,
                display_name: self.names.first().cloned(),
                aliases: self.names.iter().skip(1).cloned().collect(),
            })
            .collect();
        inventory.people.insert(locator.clone(), people);
        inventory.text(locator, format!("Contacts/{id}.txt"), text, None, None);
    }

    fn property(&mut self, name: &str, raw: &str) {
        let parts = fields(
            raw,
            match name {
                "N" | "ORG" => Some(';'),
                "NICKNAME" => Some(','),
                _ => None,
            },
        );
        self.values(name, parts);
    }

    fn values(&mut self, name: &str, mut parts: Vec<String>) {
        match name {
            "N" => {
                // Family, given, additional, prefix, suffix.
                let name = [3, 1, 2, 0, 4]
                    .into_iter()
                    .filter_map(|i| parts.get(i))
                    .map(String::as_str)
                    .filter(|s| !s.is_empty())
                    .collect::<Vec<_>>()
                    .join(" ");
                parts = vec![name];
            }
            "ORG" => {
                self.orgs
                    .extend(parts.into_iter().filter(|s| !s.is_empty()));
                return;
            }
            _ => {}
        }
        for value in parts.into_iter().filter(|s| !s.is_empty()) {
            match name {
                "UID" => self.uid = Some(value),
                "FN" => {
                    self.names.retain(|n| *n != value);
                    self.names.insert(0, value);
                }
                "N" | "NICKNAME" if !self.names.contains(&value) => self.names.push(value),
                "EMAIL" | "TEL" => {
                    let scheme = if name == "TEL" { "tel" } else { "mailto" };
                    let value = value
                        .split_once(':')
                        .filter(|(s, _)| s.eq_ignore_ascii_case(scheme))
                        .map_or(value.as_str(), |(_, rest)| rest);
                    let handle = normalize_handle(value);
                    let valid = if name == "EMAIL" {
                        handle.split_once('@').is_some_and(|(user, domain)| {
                            !user.is_empty() && !domain.is_empty() && !domain.contains('@')
                        }) && !handle.contains(char::is_whitespace)
                    } else {
                        let digits = handle.strip_prefix('+').unwrap_or(&handle);
                        !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
                    };
                    if valid {
                        self.handles.insert(handle);
                    }
                }
                _ => {}
            }
        }
    }
}

// Split structured fields before unescaping their delimiters.
fn fields(raw: &str, separator: Option<char>) -> Vec<String> {
    let mut fields = Vec::new();
    let mut field = String::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            field.push(match chars.next() {
                Some('n' | 'N') => '\n',
                other => other.unwrap_or('\\'),
            });
        } else if Some(c) == separator {
            fields.push(field.trim().to_owned());
            field.clear();
        } else {
            field.push(c);
        }
    }
    fields.push(field.trim().to_owned());
    fields
}

fn property(line: &str) -> Option<(&str, &str, bool)> {
    // Quoted parameters (e.g. an ALTID or a URI) may contain colons.
    let mut quoted = false;
    let pos = line.find(|c| {
        if c == '"' {
            quoted = !quoted;
        }
        c == ':' && !quoted
    })?;
    let mut header = line[..pos].split(';');
    let name = header.next()?.rsplit('.').next()?;
    let qp = header.any(|p| {
        p.split_once('=').is_some_and(|(key, value)| {
            key.trim().eq_ignore_ascii_case("ENCODING")
                && value
                    .trim()
                    .trim_matches('"')
                    .eq_ignore_ascii_case("QUOTED-PRINTABLE")
        })
    });
    Some((name, &line[pos + 1..], qp))
}

fn parse(input: &str, mut emit: impl FnMut(Card)) {
    let mut card = None;
    let mut lines = input.trim_start_matches('\u{feff}').lines().peekable();
    while let Some(line) = lines.next() {
        let mut line = line.to_owned();
        // Consume continuations even on ignored properties. A NOTE soft break
        // must never turn its next physical line into an independent FN.
        while let Some(next) = lines.peek() {
            let folded = next.strip_prefix([' ', '\t']);
            if line.ends_with('=') && property(&line).is_some_and(|(_, _, qp)| qp) {
                line.pop();
            } else if folded.is_none() {
                break;
            }
            line.push_str(folded.unwrap_or(next));
            lines.next();
        }
        if line.eq_ignore_ascii_case("BEGIN:VCARD") {
            card = Some(Card::default());
        } else if line.eq_ignore_ascii_case("END:VCARD") {
            if let Some(complete) = card.take() {
                emit(complete);
            }
        } else if let Some(card) = &mut card
            && let Some((name, raw, qp)) = property(&line)
        {
            let name = name.to_ascii_uppercase();
            if !matches!(
                name.as_str(),
                "UID" | "FN" | "N" | "NICKNAME" | "ORG" | "EMAIL" | "TEL"
            ) {
                continue;
            }
            if qp {
                if let Ok(bytes) =
                    quoted_printable::decode(raw, quoted_printable::ParseMode::Robust)
                {
                    card.property(&name, &String::from_utf8_lossy(&bytes));
                }
            } else {
                card.property(&name, raw);
            }
        }
    }
}
