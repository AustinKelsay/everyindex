//! Local Mail connector supporting Apple Mail (`.eml`/`.emlx`), Maildir / Maildir++,
//! Mbox (`.mbox` files and Thunderbird `.msf`-paired folders), and Thunderbird profiles.
//!
//! Locators address each message directly so Peek and visual reranking need neither a
//! mailbox walk nor an external database index.
mod html;
mod maildir;
mod mbox;
mod media;
pub(crate) mod message_id;
mod thunderbird;

pub use mbox::is_mbox_path;
pub use message_id::{is_mail_message_locator, parse_rfc5322_message_id};
pub use thunderbird::{
    DiscoveredMailProfile, default_thunderbird_root, discover_thunderbird_profiles,
};

use super::{
    Connector, ConnectorError, IcloudDriveConnector, ItemMediaKind, LocalFolderConnector,
    MaterializedItem, MediaHints, Participant, ParticipantRole, Participants, ScannedItem,
    SourceKind, native,
};
use mailparse::{DispositionType, MailHeaderMap, ParsedMail};
use std::{
    cell::RefCell,
    collections::HashMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
};
use time::{OffsetDateTime, format_description::well_known::Rfc2822};
use walkdir::WalkDir;

pub const MAIL_SCHEME: &str = "mail://";

pub struct AppleMailConnector {
    root: PathBuf,
    people: RefCell<Participants>,
    hints: RefCell<Option<HashMap<String, MediaHints>>>,
    message_ids: RefCell<HashMap<String, String>>,
    legacy_hashes: RefCell<HashMap<String, String>>,
}

impl AppleMailConnector {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            people: Default::default(),
            hints: Default::default(),
            message_ids: Default::default(),
            legacy_hashes: Default::default(),
        }
    }

    pub fn default_root() -> Option<PathBuf> {
        Some(native::library()?.join("Mail"))
    }

    pub fn default_thunderbird_root() -> Option<PathBuf> {
        thunderbird::default_thunderbird_root()
    }

    pub fn discover_thunderbird_profiles() -> Vec<DiscoveredMailProfile> {
        thunderbird::discover_thunderbird_profiles()
    }

    fn prefix(&self) -> Result<String, ConnectorError> {
        Ok(format!("{MAIL_SCHEME}{}/", native::root_id(&self.root)?))
    }

    fn resolve_mbox_path(&self, rel: &str) -> Result<Option<PathBuf>, ConnectorError> {
        let root_meta = match fs::symlink_metadata(&self.root) {
            Ok(meta) => meta,
            Err(_) => return Ok(None),
        };
        if root_meta.file_type().is_symlink() {
            return Ok(None);
        }
        if root_meta.is_file() {
            if IcloudDriveConnector::is_dataless_metadata(&root_meta)
                || IcloudDriveConnector::is_cloud_only_path(&self.root)
            {
                return Err(ConnectorError::CloudOnlyItem(
                    self.root.display().to_string(),
                ));
            }
            let expected = self.root.file_name().and_then(|n| n.to_str());
            if expected == Some(rel) && mbox::is_mbox_path(&self.root) {
                return Ok(Some(self.root.clone()));
            }
            return Ok(None);
        }
        let Some(path) = native::local_path(&self.root, Path::new(rel))? else {
            return Ok(None);
        };
        if !mbox::is_mbox_candidate(&path) {
            return Ok(None);
        }
        Ok(Some(path))
    }
}

fn is_message(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("emlx") || ext.eq_ignore_ascii_case("eml"))
}

fn is_emlx_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("emlx"))
}

/// Reads a regular file up to `max_bytes`; returns `Ok(None)` if larger than `max_bytes`.
fn read_bounded_file(path: &Path, max_bytes: u64) -> std::io::Result<Option<Vec<u8>>> {
    let file = fs::File::open(path)?;
    if file.metadata()?.len() > max_bytes {
        return Ok(None);
    }
    let mut buf = Vec::new();
    file.take(max_bytes + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Ok(None);
    }
    Ok(Some(buf))
}

// The count is in bytes, excluding the count line and trailing property list.
// A truncated partial download can advertise more bytes than are available.
fn rfc_message(bytes: &[u8]) -> &[u8] {
    let Some(end) = bytes.iter().position(|&b| b == b'\n') else {
        return bytes;
    };
    let count = bytes[..end].trim_ascii();
    if count.is_empty() || !count.iter().all(u8::is_ascii_digit) {
        return bytes;
    }
    let rest = &bytes[end + 1..];
    std::str::from_utf8(count)
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .and_then(|n| rest.get(..n))
        .unwrap_or(rest)
}

fn parse_rfc(bytes: &[u8], strip_emlx_framing: bool) -> Result<ParsedMail<'_>, ConnectorError> {
    let bytes = if strip_emlx_framing {
        rfc_message(bytes)
    } else {
        bytes
    };
    mailparse::parse_mail(bytes)
        // A truncated MIME subtree shouldn't make a whole mailbox unavailable.
        // Retain every intact outer header up to the first malformed field.
        .or_else(|_| {
            let mut end = 0;
            while let Ok((_, n)) = mailparse::parse_header(&bytes[end..]) {
                if n == 0 || bytes[end..].starts_with(b"\r\n") || bytes[end..].starts_with(b"\n") {
                    break;
                }
                end += n;
            }
            mailparse::parse_mail(&bytes[..end])
        })
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()).into())
}

fn mailbox(relative: &Path) -> String {
    let names = relative
        .iter()
        .filter_map(|n| n.to_str()?.strip_suffix(".mbox"))
        .collect::<Vec<_>>();
    if names.is_empty() {
        "Mail".into()
    } else {
        names.join("/")
    }
}

fn participants(mail: &ParsedMail<'_>) -> Vec<Participant> {
    use mailparse::{MailAddr, addrparse_header};
    let mut people = Vec::new();
    for (field, role) in [
        ("From", ParticipantRole::Sender),
        ("To", ParticipantRole::Recipient),
        ("Cc", ParticipantRole::Cc),
    ] {
        for header in mail.headers.get_all_headers(field) {
            // Parse the original header so encoded punctuation stays inside names.
            let Ok(list) = addrparse_header(header) else {
                continue;
            };
            for entry in list.iter() {
                let addresses = match entry {
                    MailAddr::Single(address) => std::slice::from_ref(address),
                    MailAddr::Group(group) => group.addrs.as_slice(),
                };
                for address in addresses {
                    people.push(Participant::new(
                        role,
                        &address.addr,
                        address.display_name.clone(),
                    ));
                }
            }
        }
    }
    people
}

struct Message {
    title: String,
    headers: String,
    legacy_headers: Option<String>,
    date: Option<i64>,
    message_id: Option<String>,
}

impl Message {
    fn new(relative: &Path, raw_bytes: &[u8], mail: &ParsedMail<'_>) -> Self {
        Self::new_with_mailbox(mailbox(relative), is_emlx_path(relative), raw_bytes, mail)
    }

    fn new_with_mailbox(
        raw_mailbox: String,
        is_emlx: bool,
        raw_bytes: &[u8],
        mail: &ParsedMail<'_>,
    ) -> Self {
        let raw_header = |name| mail.headers.get_first_value(name).unwrap_or_default();
        let raw_subject = raw_header("Subject");
        let subject = message_id::sanitize_header_value(&raw_subject);
        let clean_mailbox = message_id::sanitize_header_value(&raw_mailbox);

        let mut headers = format!("Mailbox: {clean_mailbox}\nSubject: {subject}");
        let mut legacy = format!("Mailbox: {raw_mailbox}\nSubject: {raw_subject}");
        for field in ["From", "To", "Cc", "Date", "Message-ID"] {
            let raw_value = raw_header(field);
            if !raw_value.is_empty() {
                legacy.push_str(&format!("\n{field}: {raw_value}"));
            }
            let value = message_id::sanitize_header_value(&raw_value);
            if !value.is_empty() {
                headers.push_str(&format!("\n{field}: {value}"));
            }
        }
        let legacy_headers = (legacy != headers).then_some(legacy);
        let date = OffsetDateTime::parse(
            &message_id::sanitize_header_value(&raw_header("Date")),
            &Rfc2822,
        )
        .ok()
        .and_then(|date| date.unix_timestamp_nanos().try_into().ok());
        let message_id = message_id::extract_outer_message_id_from_raw(raw_bytes, is_emlx);
        Self {
            title: format!("{clean_mailbox}/{}", native::component(&subject)),
            headers,
            legacy_headers,
            date,
            message_id,
        }
    }

    fn render(&self, relative: &Path, mail: &ParsedMail<'_>) -> Option<String> {
        let body = body(mail).unwrap_or_default();
        if body.is_empty()
            && relative
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with(".partial.emlx")
        {
            return None;
        }
        Some(format!("{}\n\n{body}\n", self.headers))
    }

    fn render_complete(&self, mail: &ParsedMail<'_>) -> String {
        let body = body(mail).unwrap_or_default();
        format!("{}\n\n{body}\n", self.headers)
    }

    /// Exact pre-sanitization v6 rendered text when header sanitization changed any header,
    /// used only to recognize unchanged v6 Catalog Items during v7 backfill without re-indexing.
    fn render_legacy(&self, relative: &Path, mail: &ParsedMail<'_>) -> Option<String> {
        let legacy_headers = self.legacy_headers.as_ref()?;
        let body = body(mail).unwrap_or_default();
        if body.is_empty()
            && relative
                .to_string_lossy()
                .to_ascii_lowercase()
                .ends_with(".partial.emlx")
        {
            return Some(legacy_headers.clone());
        }
        Some(format!("{legacy_headers}\n\n{body}\n"))
    }
}

fn decoded_text(mail: &ParsedMail<'_>) -> Option<String> {
    // Some senders omit charset even for UTF-8 8bit or encoded text.
    if !mail.ctype.params.contains_key("charset")
        && let Ok(text) = String::from_utf8(mail.get_body_raw().ok()?)
    {
        return Some(text);
    }
    mail.get_body().ok()
}

fn body(mail: &ParsedMail<'_>) -> Option<String> {
    if mail.get_content_disposition().disposition == DispositionType::Attachment {
        return None;
    }
    let text = match mail.ctype.mimetype.as_str() {
        "text/plain" => decoded_text(mail)?.trim().to_owned(),
        "text/html" => html::text(&decoded_text(mail)?),
        "multipart/alternative" => {
            return mail
                .subparts
                .iter()
                .filter(|p| p.ctype.mimetype == "text/plain")
                .find_map(body)
                .or_else(|| {
                    mail.subparts
                        .iter()
                        .filter(|p| p.ctype.mimetype != "text/plain")
                        .find_map(body)
                });
        }
        _ => mail
            .subparts
            .iter()
            .filter_map(body)
            .collect::<Vec<_>>()
            .join("\n\n"),
    };
    (!text.is_empty()).then_some(text)
}

struct ScanAccum<'a> {
    prefix: &'a str,
    items: &'a mut Vec<ScannedItem>,
    people: &'a mut Participants,
    hints: &'a mut HashMap<String, MediaHints>,
    message_ids: &'a mut HashMap<String, String>,
}

impl ScanAccum<'_> {
    fn record_envelope(&mut self, start: usize, mail: &ParsedMail<'_>, date: Option<i64>) {
        let addresses = participants(mail);
        for item in &self.items[start..] {
            self.people
                .entry(item.locator.clone())
                .or_insert_with(|| addresses.clone());
            self.hints
                .entry(item.locator.clone())
                .or_insert_with(|| MediaHints {
                    captured_at_ns: date,
                    ..Default::default()
                });
        }
    }

    fn scan_mbox_path(
        &mut self,
        root: &Path,
        path: &Path,
        relative: &Path,
        rel: &str,
    ) -> Result<(), ConnectorError> {
        let mailbox_name = mbox::mbox_mailbox_name(root, relative);
        mbox::scan_mbox_file(path, |msg| {
            let Ok(mail) = parse_rfc(&msg.raw_bytes, false) else {
                return;
            };
            if mbox::is_mozilla_expunged(&mail) {
                return;
            }
            let message =
                Message::new_with_mailbox(mailbox_name.clone(), false, &msg.raw_bytes, &mail);
            let text = message.render_complete(&mail);
            let span = format!("{}:{}", msg.offset, msg.len);
            let locator = format!("{}mbox/{span}/{rel}", self.prefix);
            if let Some(id) = message.message_id.clone() {
                self.message_ids.insert(locator.clone(), id);
            }
            let start = self.items.len();
            self.items.push(ScannedItem {
                locator,
                relative_path: format!("{}.txt", message.title),
                media_kind: ItemMediaKind::Text,
                size_bytes: text.len() as u64,
                modified_ns: message.date.unwrap_or_default(),
                content_hash_hint: Some(LocalFolderConnector::hash_str(&text)),
                cloud_only: false,
                metadata_note: None,
                still_preview: false,
                document_format: None,
            });
            message.attachments_with_locator(self.items, &mail, |index| {
                format!("{}mbox-att/{span}/{index}/{rel}", self.prefix)
            });
            self.record_envelope(start, &mail, message.date);
        })?;
        Ok(())
    }
}

impl Connector for AppleMailConnector {
    fn kind(&self) -> SourceKind {
        SourceKind::AppleMail
    }

    fn scan(&self) -> Result<Vec<ScannedItem>, ConnectorError> {
        self.hints.take();
        self.people.take();
        self.message_ids.take();
        self.legacy_hashes.take();
        let mut people = Participants::new();
        let mut message_ids = HashMap::new();
        let mut legacy_hashes = HashMap::new();
        let prefix = self.prefix()?;
        let mut items = Vec::new();
        let mut hints = HashMap::new();

        let root_meta = fs::symlink_metadata(&self.root)?;
        if root_meta.file_type().is_symlink() {
            return Err(ConnectorError::InvalidLocator(format!(
                "Mail root cannot be a symlink: {}",
                self.root.display()
            )));
        }
        if root_meta.is_file() {
            if !mbox::is_mbox_path(&self.root) {
                return Err(ConnectorError::InvalidLocator(format!(
                    "Mail file root must have an .mbox extension: {}",
                    self.root.display()
                )));
            }
            if !IcloudDriveConnector::is_dataless_metadata(&root_meta)
                && !IcloudDriveConnector::is_cloud_only_path(&self.root)
                && let Some(file_name) = self.root.file_name().and_then(|n| n.to_str())
            {
                let mut accum = ScanAccum {
                    prefix: &prefix,
                    items: &mut items,
                    people: &mut people,
                    hints: &mut hints,
                    message_ids: &mut message_ids,
                };
                accum.scan_mbox_path(&self.root, &self.root, Path::new(file_name), file_name)?;
            }
        } else {
            for entry in WalkDir::new(&self.root)
                // During delivery both 42.emlx and 42.partial.emlx can share
                // Attachments/42. Prefer the full message's headers and date.
                // Skip Mail shard `Attachments/` subtrees (unless it is a Maildir folder)
                // so downloaded `.eml` attachments stay under sidecar handling rather than `msg/`.
                // Skip Maildir `tmp/` subtrees (in-flight deliveries per Maildir spec).
                .sort_by_file_name()
                .follow_links(false)
                .into_iter()
                .filter_entry(|entry| {
                    !IcloudDriveConnector::is_cloud_only_path(entry.path())
                        && !(entry.depth() > 0
                            && entry.file_type().is_dir()
                            && ((entry.file_name() == "Attachments"
                                && !maildir::is_maildir_folder(entry.path()))
                                || maildir::is_maildir_tmp_dir(entry.path())))
                })
            {
                let entry = entry?;
                let path = entry.path();
                if !entry.file_type().is_file() {
                    continue;
                }
                let relative = path.strip_prefix(&self.root).unwrap();
                let Some(rel) = relative.to_str() else {
                    continue;
                };

                if maildir::is_maildir_message(&self.root, relative) {
                    let Some(bytes) = read_bounded_file(path, mbox::MAX_MESSAGE_BYTES)? else {
                        continue;
                    };
                    let Ok(mail) = parse_rfc(&bytes, false) else {
                        continue;
                    };
                    if mbox::is_mozilla_expunged(&mail) {
                        continue;
                    }
                    let message = Message::new_with_mailbox(
                        maildir::maildir_mailbox_name(relative),
                        false,
                        &bytes,
                        &mail,
                    );
                    let text = message.render_complete(&mail);
                    let locator = format!("{prefix}maildir/{rel}");
                    if let Some(id) = message.message_id.clone() {
                        message_ids.insert(locator.clone(), id);
                    }
                    let start = items.len();
                    items.push(ScannedItem {
                        locator,
                        relative_path: format!("{}.txt", message.title),
                        media_kind: ItemMediaKind::Text,
                        size_bytes: text.len() as u64,
                        modified_ns: message.date.unwrap_or_default(),
                        content_hash_hint: Some(LocalFolderConnector::hash_str(&text)),
                        cloud_only: false,
                        metadata_note: None,
                        still_preview: false,
                        document_format: None,
                    });
                    message.attachments_with_locator(&mut items, &mail, |index| {
                        format!("{prefix}maildir-att/{index}/{rel}")
                    });
                    let mut accum = ScanAccum {
                        prefix: &prefix,
                        items: &mut items,
                        people: &mut people,
                        hints: &mut hints,
                        message_ids: &mut message_ids,
                    };
                    accum.record_envelope(start, &mail, message.date);
                    continue;
                }

                if is_message(path) {
                    let bytes = fs::read(path)?;
                    let mail = parse_rfc(&bytes, is_emlx_path(path))?;
                    let message = Message::new(relative, &bytes, &mail);
                    let rendered = message.render(relative, &mail);
                    let text = rendered.as_ref().unwrap_or(&message.headers);
                    let locator = format!("{prefix}msg/{rel}");
                    if let Some(id) = message.message_id.clone() {
                        message_ids.insert(locator.clone(), id);
                    }
                    if let Some(legacy_text) = message.render_legacy(relative, &mail) {
                        legacy_hashes.insert(
                            locator.clone(),
                            LocalFolderConnector::hash_str(&legacy_text),
                        );
                    }
                    let start = items.len();
                    items.push(ScannedItem {
                        locator,
                        relative_path: format!("{}.txt", message.title),
                        media_kind: ItemMediaKind::Text,
                        size_bytes: text.len() as u64,
                        modified_ns: message.date.unwrap_or_default(),
                        content_hash_hint: Some(LocalFolderConnector::hash_str(text)),
                        cloud_only: rendered.is_none(),
                        metadata_note: rendered.is_none().then(|| message.headers.clone()),
                        still_preview: false,
                        document_format: None,
                    });
                    message.attachments(&mut items, &mail, &prefix, rel);
                    message.sidecars(&mut items, &self.root, &prefix, relative)?;
                    let mut accum = ScanAccum {
                        prefix: &prefix,
                        items: &mut items,
                        people: &mut people,
                        hints: &mut hints,
                        message_ids: &mut message_ids,
                    };
                    accum.record_envelope(start, &mail, message.date);
                    continue;
                }

                if mbox::is_mbox_candidate(path) {
                    let mut accum = ScanAccum {
                        prefix: &prefix,
                        items: &mut items,
                        people: &mut people,
                        hints: &mut hints,
                        message_ids: &mut message_ids,
                    };
                    accum.scan_mbox_path(&self.root, path, relative, rel)?;
                }
            }
        }

        self.people.replace(people);
        self.message_ids.replace(message_ids);
        self.legacy_hashes.replace(legacy_hashes);
        self.hints.replace(Some(hints));
        items.sort_by(|a, b| a.locator.cmp(&b.locator));
        items.dedup_by(|a, b| a.locator == b.locator);
        Ok(items)
    }

    fn participants(&self) -> Result<Participants, ConnectorError> {
        if self.hints.borrow().is_none() {
            self.scan()?;
        }
        Ok(self.people.borrow().clone())
    }

    fn media_hints(&self) -> Result<HashMap<String, MediaHints>, ConnectorError> {
        if self.hints.borrow().is_none() {
            self.scan()?;
        }
        Ok(self.hints.borrow().as_ref().unwrap().clone())
    }

    fn message_ids(&self) -> Result<HashMap<String, String>, ConnectorError> {
        if self.hints.borrow().is_none() {
            self.scan()?;
        }
        Ok(self.message_ids.borrow().clone())
    }

    fn legacy_content_hashes(&self) -> Result<HashMap<String, String>, ConnectorError> {
        if self.hints.borrow().is_none() {
            self.scan()?;
        }
        Ok(self.legacy_hashes.borrow().clone())
    }

    fn materialize(&self, locator: &str) -> Result<MaterializedItem, ConnectorError> {
        let invalid = || ConnectorError::InvalidLocator(locator.into());
        let suffix = locator.strip_prefix(&self.prefix()?).ok_or_else(invalid)?;

        if let Some(side) = suffix.strip_prefix("side/") {
            let relative = Path::new(side);
            if native::media_kind(relative).is_none()
                || !relative.ancestors().any(|a| a.ends_with("Attachments"))
            {
                return Err(invalid());
            }
            let path = native::local_path(&self.root, relative)?.ok_or_else(invalid)?;
            return Ok(MaterializedItem::borrowed(path));
        }

        if let Some(rest) = suffix.strip_prefix("maildir-att/") {
            let (idx_str, rel) = rest.split_once('/').ok_or_else(invalid)?;
            let index = idx_str.parse::<usize>().map_err(|_| invalid())?;
            let relative = Path::new(rel);
            let path = native::local_path(&self.root, relative)?
                .ok_or_else(|| ConnectorError::SourceMissing(locator.into()))?;
            if !maildir::is_maildir_message(&self.root, relative) {
                return Err(invalid());
            }
            let bytes = read_bounded_file(&path, mbox::MAX_MESSAGE_BYTES)?.ok_or_else(invalid)?;
            let mail = parse_rfc(&bytes, false)?;
            if mbox::is_mozilla_expunged(&mail) {
                return Err(invalid());
            }
            let part = mail.parts().nth(index).ok_or_else(invalid)?;
            let media = media::decode(part).ok_or_else(invalid)?;
            return native::temporary(&format!("part.{}", media.extension), &media.data);
        }

        if let Some(rel) = suffix.strip_prefix("maildir/") {
            let relative = Path::new(rel);
            let path = native::local_path(&self.root, relative)?
                .ok_or_else(|| ConnectorError::SourceMissing(locator.into()))?;
            if !maildir::is_maildir_message(&self.root, relative) {
                return Err(invalid());
            }
            let bytes = read_bounded_file(&path, mbox::MAX_MESSAGE_BYTES)?.ok_or_else(invalid)?;
            let mail = parse_rfc(&bytes, false)?;
            if mbox::is_mozilla_expunged(&mail) {
                return Err(invalid());
            }
            let text = Message::new_with_mailbox(
                maildir::maildir_mailbox_name(relative),
                false,
                &bytes,
                &mail,
            )
            .render_complete(&mail);
            return native::temporary("message.txt", text.as_bytes());
        }

        if let Some(rest) = suffix.strip_prefix("mbox-att/") {
            let (span, rest) = rest.split_once('/').ok_or_else(invalid)?;
            let (offset, len) = message_id::parse_mbox_span(span).ok_or_else(invalid)?;
            let (idx_str, rel) = rest.split_once('/').ok_or_else(invalid)?;
            let index = idx_str.parse::<usize>().map_err(|_| invalid())?;
            let path = self
                .resolve_mbox_path(rel)?
                .ok_or_else(|| ConnectorError::SourceMissing(locator.into()))?;
            let bytes = mbox::read_mbox_slice(&path, offset, len)?.ok_or_else(invalid)?;
            let mail = parse_rfc(&bytes, false)?;
            if mbox::is_mozilla_expunged(&mail) {
                return Err(invalid());
            }
            let part = mail.parts().nth(index).ok_or_else(invalid)?;
            let media = media::decode(part).ok_or_else(invalid)?;
            return native::temporary(&format!("part.{}", media.extension), &media.data);
        }

        if let Some(rest) = suffix.strip_prefix("mbox/") {
            let (span, rel) = rest.split_once('/').ok_or_else(invalid)?;
            let (offset, len) = message_id::parse_mbox_span(span).ok_or_else(invalid)?;
            let path = self
                .resolve_mbox_path(rel)?
                .ok_or_else(|| ConnectorError::SourceMissing(locator.into()))?;
            let bytes = mbox::read_mbox_slice(&path, offset, len)?.ok_or_else(invalid)?;
            let mail = parse_rfc(&bytes, false)?;
            if mbox::is_mozilla_expunged(&mail) {
                return Err(invalid());
            }
            let text = Message::new_with_mailbox(
                mbox::mbox_mailbox_name(&self.root, Path::new(rel)),
                false,
                &bytes,
                &mail,
            )
            .render_complete(&mail);
            return native::temporary("message.txt", text.as_bytes());
        }

        let (relative, part) = if let Some(att) = suffix.strip_prefix("att/") {
            let (rel, index) = att.rsplit_once('#').ok_or_else(invalid)?;
            (
                Path::new(rel),
                Some(index.parse::<usize>().map_err(|_| invalid())?),
            )
        } else {
            (
                Path::new(suffix.strip_prefix("msg/").ok_or_else(invalid)?),
                None,
            )
        };
        if !is_message(relative) {
            return Err(invalid());
        }
        let path = native::local_path(&self.root, relative)?
            .ok_or_else(|| ConnectorError::SourceMissing(locator.into()))?;
        let bytes = fs::read(path)?;
        let mail = parse_rfc(&bytes, is_emlx_path(relative))?;
        if let Some(index) = part {
            let part = mail.parts().nth(index).ok_or_else(invalid)?;
            let media = media::decode(part).ok_or_else(invalid)?;
            return native::temporary(&format!("part.{}", media.extension), &media.data);
        }
        let text = Message::new(relative, &bytes, &mail)
            .render(relative, &mail)
            .ok_or_else(|| ConnectorError::CloudOnlyItem(locator.into()))?;
        native::temporary("message.txt", text.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_count_is_optional_and_an_oversized_count_keeps_partial_headers() {
        assert_eq!(rfc_message("4\r\n🌿<plist/>".as_bytes()), "🌿".as_bytes());
        assert_eq!(rfc_message(b"100\nSubject: Trip"), b"Subject: Trip");
        assert_eq!(
            rfc_message(b"Subject: Trip\n\nBody"),
            b"Subject: Trip\n\nBody"
        );
    }

    #[test]
    fn broken_part_does_not_hide_searchable_headers_or_other_messages() {
        let root = tempfile::tempdir().unwrap();
        fs::write(
            root.path().join("1.partial.emlx"),
            b"Subject: Trip\nContent-Type: multipart/mixed; boundary=b\n\n--b\n\rbad header\n--b--",
        )
        .unwrap();
        fs::write(root.path().join("2.eml"), b"Subject: Budget\n\nSavings").unwrap();
        let connector = AppleMailConnector::new(root.path());
        let items = connector.scan().unwrap();
        assert_eq!(items.len(), 2);
        assert!(items[0].cloud_only && items[0].metadata_note.as_ref().unwrap().contains("Trip"));
    }

    #[test]
    fn downloaded_partial_and_nested_html_are_readable() {
        let raw = b"Content-Type: multipart/alternative; boundary=a\n\n--a\nContent-Type: text/plain\n\n \n--a\nContent-Type: multipart/related; boundary=b\n\n--b\nContent-Type: text/html\nContent-Transfer-Encoding: base64\n\nPHA+SGVsbG88L3A+\n--b--\n--a--";
        let mail = parse_rfc(raw, true).unwrap();
        let path = Path::new("1.partial.emlx");
        let text = Message::new(path, raw, &mail).render(path, &mail).unwrap();
        assert!(text.ends_with("\nHello\n"), "{text}");
    }
}
