//! Mail.app files, including backups. Locators address one message directly so
//! Peek and visual reranking need neither a mailbox walk nor an Envelope Index.
mod html;
mod media;
pub(crate) mod message_id;

pub use message_id::{is_mail_message_locator, parse_rfc5322_message_id};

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

    fn prefix(&self) -> Result<String, ConnectorError> {
        Ok(format!("{MAIL_SCHEME}{}/", native::root_id(&self.root)?))
    }
}

fn is_message(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("emlx") || ext.eq_ignore_ascii_case("eml"))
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

fn parse(bytes: &[u8]) -> Result<ParsedMail<'_>, ConnectorError> {
    let bytes = rfc_message(bytes);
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
        let raw_header = |name| mail.headers.get_first_value(name).unwrap_or_default();
        let raw_subject = raw_header("Subject");
        let raw_mailbox = mailbox(relative);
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
        let is_emlx = relative
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("emlx"));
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
        for entry in WalkDir::new(&self.root)
            // During delivery both 42.emlx and 42.partial.emlx can share
            // Attachments/42. Prefer the full message's headers and date.
            // Skip Mail shard `Attachments/` subtrees so downloaded `.eml`
            // attachments stay under sidecar handling rather than `msg/`.
            .sort_by_file_name()
            .follow_links(false)
            .into_iter()
            .filter_entry(|entry| {
                !IcloudDriveConnector::is_cloud_only_path(entry.path())
                    && !(entry.depth() > 0
                        && entry.file_type().is_dir()
                        && entry.file_name() == "Attachments")
            })
        {
            let entry = entry?;
            let path = entry.path();
            if !entry.file_type().is_file() || !is_message(path) {
                continue;
            }
            let relative = path.strip_prefix(&self.root).unwrap();
            let Some(rel) = relative.to_str() else {
                continue;
            };
            let bytes = fs::read(path)?;
            let mail = parse(&bytes)?;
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
            // One envelope covers the message, embedded parts and local sidecars.
            // As with hints, the first (full) delivery wins a shared sidecar.
            let addresses = participants(&mail);
            for item in &items[start..] {
                people
                    .entry(item.locator.clone())
                    .or_insert_with(|| addresses.clone());
                hints
                    .entry(item.locator.clone())
                    .or_insert_with(|| MediaHints {
                        captured_at_ns: message.date,
                        ..Default::default()
                    });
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
        let mail = parse(&bytes)?;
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
        let mail = parse(raw).unwrap();
        let path = Path::new("1.partial.emlx");
        let text = Message::new(path, raw, &mail).render(path, &mail).unwrap();
        assert!(text.ends_with("\nHello\n"), "{text}");
    }
}
