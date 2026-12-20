//! Read-only iMessage and SMS conversation days from a private chat.db snapshot.
use super::{
    ConnectorError, MediaHints, Participant, ParticipantRole, SourceKind,
    native::{self, Inventory, NativeSource},
    sqlite_ro::{marked, snapshot, table_columns},
};
use rusqlite::{Connection, Row};
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
};
use time::OffsetDateTime;

pub const MESSAGES_SCHEME: &str = "messages://";

pub struct AppleMessagesConnector {
    root: PathBuf,
    cache: RefCell<Option<Inventory>>,
}

impl AppleMessagesConnector {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let mut root = root.into();
        if root.ends_with("chat.db") && !root.is_dir() {
            root.pop();
            if root.as_os_str().is_empty() {
                root.push(".");
            }
        }
        Self {
            root,
            cache: Default::default(),
        }
    }

    pub fn default_root() -> Option<PathBuf> {
        Some(native::library()?.join("Messages"))
    }
}

// NSArchiver writes an NSString as a typed '+' byte string. Read only the
// length-delimited payload, never trailing attribute dictionaries or class names.
fn attributed_body(data: &[u8]) -> Option<&str> {
    let data = data
        .strip_prefix(b"\x04\x0b")?
        .strip_prefix(b"streamtyped")?;
    let class = [b"NSString".as_slice(), b"NSMutableString"]
        .into_iter()
        .filter_map(|name| data.windows(name.len()).position(|w| w == name))
        .min()?;
    let data = &data[class..];
    let start = data.windows(2).position(|w| w == b"\x01+")? + 2;
    let (&tag, bytes) = data[start..].split_first()?;
    let (len, bytes) = match tag {
        0x81 => (
            u16::from_le_bytes(bytes.get(..2)?.try_into().ok()?) as usize,
            &bytes[2..],
        ),
        0x82 => (
            u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?) as usize,
            &bytes[4..],
        ),
        0x80..=0x91 => return None,
        _ => (tag as usize, bytes),
    };
    std::str::from_utf8(bytes.get(..len)?).ok()
}

const APPLE_EPOCH_NS: i128 = 978_307_200_000_000_000;

fn timestamp(value: i64) -> Option<i64> {
    let ns = if value.unsigned_abs() >= 1_000_000_000_000 {
        i128::from(value)
    } else {
        i128::from(value) * 1_000_000_000
    };
    (ns + APPLE_EPOCH_NS).try_into().ok()
}

fn message_date(row: &Row<'_>) -> Option<i64> {
    use rusqlite::types::ValueRef;
    match row.get_ref("date").ok()? {
        ValueRef::Integer(n) => timestamp(n),
        ValueRef::Text(bytes) => timestamp(std::str::from_utf8(bytes).ok()?.trim().parse().ok()?),
        ValueRef::Real(seconds) if seconds.abs() < 1e12 => {
            let ns = (seconds * 1e9).round() as i128;
            (ns + APPLE_EPOCH_NS).try_into().ok()
        }
        ValueRef::Real(ns) if ns.is_finite() => timestamp(ns as i64),
        _ => None,
    }
}

fn string<'a>(row: &'a Row<'_>, name: &str) -> Option<&'a str> {
    row.get_ref(name)
        .ok()?
        .as_str()
        .ok()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn message_body(row: &Row<'_>) -> Option<String> {
    let text = string(row, "text")
        .filter(|s| s.chars().any(|c| !c.is_whitespace() && c != '\u{fffc}'))
        .or_else(|| attributed_body(row.get_ref("attributedBody").ok()?.as_blob().ok()?))?
        .replace('\u{fffc}', "");
    (!text.trim().is_empty()).then_some(text)
}

fn message_fields(columns: &HashSet<String>, media: bool) -> String {
    let mut fields = [
        "DATE",
        "IS_FROM_ME",
        "HANDLE_ID",
        "DATE_RETRACTED",
        "IS_RETRACTED",
        "IS_UNSENT",
        "DATE_UNSENT",
        "IS_DELETED",
        "DATE_DELETED",
        "ASSOCIATED_MESSAGE_TYPE",
    ]
    .into_iter()
    .filter(|col| columns.contains(*col))
    .map(|col| format!("m.{col}"))
    .collect::<Vec<_>>();
    for field in ["TEXT", "ATTRIBUTEDBODY"] {
        if !columns.contains(field) {
            continue;
        }
        // For previews, only an associated message needs its body checked.
        // A pure tapback must not make the original attachment appear again.
        if !media {
            fields.push(format!("m.{field}"));
        } else if columns.contains("ASSOCIATED_MESSAGE_TYPE") {
            fields.push(format!(
                "CASE WHEN m.associated_message_type!=0 THEN m.{field} END AS {field}"
            ));
        }
    }
    fields.join(", ")
}

#[derive(Default)]
struct Chat {
    name: Option<String>,
    members: BTreeSet<String>,
}

fn members(chat: Option<&Chat>) -> impl Iterator<Item = Participant> {
    chat.into_iter()
        .flat_map(|c| &c.members)
        .map(|handle| Participant::new(ParticipantRole::Member, handle, None))
}

fn chats(
    db: &Connection,
    handles: &HashMap<i64, String>,
) -> Result<HashMap<i64, Chat>, ConnectorError> {
    let mut chats = HashMap::new();
    if !table_columns(db, "chat")?.is_empty() {
        let mut stmt = db.prepare("SELECT rowid, * FROM chat")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let name = string(row, "display_name")
                .or_else(|| string(row, "chat_identifier"))
                .map(str::to_owned);
            chats.insert(
                row.get(0)?,
                Chat {
                    name,
                    ..Default::default()
                },
            );
        }
    }
    let join = table_columns(db, "chat_handle_join")?;
    if join.contains("CHAT_ID") && join.contains("HANDLE_ID") {
        let mut stmt = db.prepare("SELECT chat_id,handle_id FROM chat_handle_join")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            if let (Ok(id), Ok(handle)) = (row.get::<_, i64>(0), row.get::<_, i64>(1))
                && let Some(name) = handles.get(&handle)
            {
                chats.entry(id).or_default().members.insert(name.clone());
            }
        }
    }
    Ok(chats)
}

#[derive(Default)]
struct Day {
    labels: BTreeSet<String>,
    authors: HashSet<Participant>,
    lines: Vec<(i64, i64, String)>,
}

impl NativeSource for AppleMessagesConnector {
    const KIND: SourceKind = SourceKind::AppleMessages;
    fn cache(&self) -> &RefCell<Option<Inventory>> {
        &self.cache
    }
    fn load(&self) -> Result<Inventory, ConnectorError> {
        self.inventory(true)
    }
}

impl AppleMessagesConnector {
    pub(crate) fn previews(root: &str) -> Result<Self, ConnectorError> {
        let connector = Self::new(root);
        connector.cache.replace(Some(connector.inventory(false)?));
        Ok(connector)
    }

    fn inventory(&self, include_text: bool) -> Result<Inventory, ConnectorError> {
        let root_meta = std::fs::symlink_metadata(&self.root)?;
        if root_meta.file_type().is_symlink() {
            return Err(ConnectorError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "refusing to follow symlinked Messages root",
            )));
        }
        let prefix = format!("{MESSAGES_SCHEME}{}", native::root_id(&self.root)?);
        let chat_db = self.root.join("chat.db");
        let has_chat_db = !root_meta.is_file()
            && std::fs::symlink_metadata(&chat_db)
                .is_ok_and(|m| !m.file_type().is_symlink() && m.is_file());
        if !has_chat_db {
            if super::chat_exports::is_chat_export_root(&self.root) {
                return super::chat_exports::load_inventory(&self.root, prefix, include_text);
            }
            return Err(ConnectorError::Database(format!(
                "no Apple Messages chat.db or supported chat export (WhatsApp, Telegram, Slack, Signal) found at {}",
                self.root.display()
            )));
        }
        let db = snapshot(&chat_db)?;
        let mut handles = HashMap::new();
        if table_columns(&db, "handle")?.contains("ID") {
            let mut stmt = db.prepare("SELECT rowid,id FROM handle")?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                if let Some(id) = string(row, "id") {
                    handles.insert(row.get(0)?, id.to_owned());
                }
            }
        }
        let chats = chats(&db, &handles)?;
        let mut days = HashMap::<(i64, time::Date), Day>::new();
        let mut inventory = Inventory::under(&self.root);
        let columns = table_columns(&db, "message")?;
        let joins = table_columns(&db, "chat_message_join")?;
        if !columns.contains("DATE") || !joins.contains("CHAT_ID") || !joins.contains("MESSAGE_ID")
        {
            return Err(ConnectorError::Database(
                "missing Messages dates or chat membership".into(),
            ));
        }
        // Join media separately so a message with multiple attachments only
        // decodes its attributed body once. Previews run only the media query.
        let links = table_columns(&db, "message_attachment_join")?;
        let has_media = links.contains("MESSAGE_ID")
            && links.contains("ATTACHMENT_ID")
            && table_columns(&db, "attachment")?.contains("FILENAME");
        let mut with_local_media = HashSet::new();
        for media in [true, false] {
            if (media && !has_media) || (!media && !include_text) {
                continue;
            }
            let (extra, join) = if media {
                (
                    ", a.rowid AS attachment_id, a.filename",
                    "JOIN message_attachment_join link ON link.message_id=m.rowid
                     JOIN attachment a ON a.rowid=link.attachment_id",
                )
            } else {
                ("", "")
            };
            let fields = message_fields(&columns, media);
            let mut stmt = db.prepare(&format!(
                "SELECT j.chat_id, m.rowid, {fields}{extra}
                 FROM chat_message_join j JOIN message m ON m.rowid=j.message_id
                 {join}"
            ))?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                if marked(row, "date_retracted")
                    || marked(row, "is_retracted")
                    || marked(row, "is_unsent")
                    || marked(row, "date_unsent")
                    || marked(row, "is_deleted")
                    || marked(row, "date_deleted")
                {
                    continue;
                }
                let (Ok(chat_id), Some(ns)) = (row.get::<_, i64>(0), message_date(row)) else {
                    continue;
                };
                let message_id = row.get::<_, i64>(1)?;
                let dt = OffsetDateTime::from_unix_timestamp_nanos(ns.into()).unwrap();
                let chat = chats.get(&chat_id);
                let outgoing = marked(row, "is_from_me");
                let handle = row
                    .get::<_, i64>("handle_id")
                    .ok()
                    .and_then(|id| handles.get(&id));
                let sender = if outgoing {
                    "Me"
                } else {
                    handle.map_or("Unknown", String::as_str)
                };
                let author = || {
                    if outgoing {
                        Some(Participant::new(ParticipantRole::SelfSender, "me", None))
                    } else {
                        handle.map(|id| Participant::new(ParticipantRole::Sender, id, None))
                    }
                };
                if media {
                    if marked(row, "associated_message_type") && message_body(row).is_none() {
                        continue;
                    }
                    let Some(filename) = string(row, "filename") else {
                        continue;
                    };
                    let file = Path::new(filename);
                    let relative = file
                        .strip_prefix("~/Library/Messages")
                        .or_else(|_| file.strip_prefix(&self.root))
                        .unwrap_or(file);
                    let Some(kind) = native::media_kind(relative) else {
                        continue;
                    };
                    let Some(path) = native::local_path(&self.root, relative)? else {
                        continue;
                    };
                    if crate::connector::DocumentFormat::from_path(&path)
                        == Some(crate::connector::DocumentFormat::Keynote)
                        && crate::connector::is_pem_key_file(&path)
                    {
                        continue;
                    }
                    if include_text {
                        with_local_media.insert((chat_id, message_id));
                    }
                    let id: i64 = row.get("attachment_id")?;
                    let name = chat.and_then(|c| c.name.as_deref()).unwrap_or(sender);
                    let file = path.file_name().unwrap().to_string_lossy();
                    let locator = format!("{prefix}/attachment/{chat_id}/{message_id}/{id}");
                    if include_text {
                        inventory.people.insert(
                            locator.clone(),
                            author().into_iter().chain(members(chat)).collect(),
                        );
                    }
                    inventory.local(
                        locator,
                        format!("{}/{}/{file}", native::component(name), dt.date()),
                        path,
                        kind,
                        MediaHints {
                            captured_at_ns: Some(ns),
                            ..Default::default()
                        },
                        Some(format!(
                            "Chat: {name}\nSender: {sender}\nDate: {}",
                            native::date(Some(ns))
                        )),
                    )?;
                    continue;
                }
                let body = message_body(row);
                let body = match body.as_deref() {
                    Some(text) => text,
                    None if with_local_media.contains(&(chat_id, message_id)) => "[Attachment]",
                    None => continue,
                };
                let day = days.entry((chat_id, dt.date())).or_default();
                day.labels.insert(sender.to_owned());
                day.authors.extend(author());

                day.lines.push((
                    ns,
                    message_id,
                    format!(
                        "[{:02}:{:02}] {sender}: {}",
                        dt.hour(),
                        dt.minute(),
                        body.trim()
                    ),
                ));
            }
        }
        for ((id, date), mut day) in days {
            if let Some(chat) = chats.get(&id) {
                day.labels.extend(chat.members.iter().cloned());
            }
            day.lines.sort_unstable();
            let latest = day.lines.last().map(|l| l.0);
            let name = chats
                .get(&id)
                .and_then(|c| c.name.as_deref())
                .or_else(|| day.labels.iter().find(|s| *s != "Me").map(String::as_str))
                .unwrap_or("Unknown");
            let participants = day
                .labels
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            let mut text =
                format!("Chat: {name}\nParticipants: {participants}\nDate: {date} UTC\n\n");
            for (_, _, line) in day.lines {
                text.push_str(&line);
                text.push('\n');
            }
            let locator = format!("{prefix}/chat/{id}/{date}");
            inventory.people.insert(
                locator.clone(),
                day.authors
                    .into_iter()
                    .chain(members(chats.get(&id)))
                    .collect(),
            );
            inventory.text(
                locator,
                format!("{}/{date}.txt", native::component(name)),
                text,
                latest,
                None,
            );
        }
        Ok(inventory)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_strings_preserve_utf8_and_stop_before_attributes() {
        for (class, length, text) in [
            ("NSString", vec![5], "café".to_string()),
            ("NSMutableString", vec![0x81, 0, 1], "🎋".repeat(64)),
            ("NSString", vec![0x82, 0, 0, 1, 0], "a".repeat(65536)),
        ] {
            let mut data = b"\x04\x0bstreamtyped\x81\xe8\x03\x84".to_vec();
            data.extend(class.as_bytes());
            data.extend(b"\x01\x95\x84\x01+");
            data.extend(length);
            data.extend(text.as_bytes());
            assert_eq!(attributed_body(&data[..data.len() - 1]), None);
            data.extend(b"\x86\x84NSDictionary\x01+\x05other");
            assert_eq!(attributed_body(&data), Some(text.as_str()));
        }
        for data in [
            b"\x04\x0bstreamtypedNSString\x01+\x81".as_slice(),
            b"\x04\x0bstreamtypedNSString\x01+\x01\xff",
            b"\x04\x0bstreamtypedNSObject\x01+\x01a",
            b"NSString\x01+\x01a",
        ] {
            assert_eq!(attributed_body(data), None);
        }
    }

    #[test]
    fn apple_epoch_and_signed_nanoseconds_are_exact() {
        assert_eq!(timestamp(0), Some(978_307_200_000_000_000));
        assert_eq!(timestamp(-1), Some(978_307_199_000_000_000));
        assert_eq!(timestamp(-1_000_000_000_001), Some(978_306_199_999_999_999));
        assert_eq!(timestamp(i64::MAX), None);
    }

    #[test]
    fn older_schema_uses_the_handle_and_ignores_placeholder_text() {
        use crate::connector::Connector;
        let root = tempfile::tempdir().unwrap();
        let db = Connection::open(root.path().join("chat.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE message(text,date,handle_id,attributedBody);
            CREATE TABLE chat_message_join(chat_id,message_id);
            CREATE TABLE handle(id);
            INSERT INTO handle VALUES('fern');
            INSERT INTO chat_message_join VALUES(11,1);
            INSERT INTO message VALUES(char(65532),725760000,1,NULL);",
        )
        .unwrap();
        db.execute(
            "UPDATE message SET attributedBody=?",
            [b"\x04\x0bstreamtypedNSString\x01+\x04Lake".as_slice()],
        )
        .unwrap();
        let connector = AppleMessagesConnector::new(root.path());
        let items = connector.scan().unwrap();
        assert_eq!(items[0].relative_path, "fern/2024-01-01.txt");
        let file = connector.materialize(&items[0].locator).unwrap();
        assert!(
            std::fs::read_to_string(file.path())
                .unwrap()
                .contains("fern: Lake")
        );
    }
}
