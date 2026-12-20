//! Signal portable export parser (JSON, JSONL, and decrypted Signal SQLite exports).
//!
//! Because Signal's live SQLite store is SQLCipher-encrypted, Everyindex indexes
//! user-initiated plaintext exports in read-only mode:
//! - JSON exports (`{ "conversations": [...] }`, `{ "chats": [...] }`, single-chat JSON,
//!   or flat message arrays)
//! - JSONL / NDJSON exports (one message object per line, streamed without full-DOM buffering)
//! - Decrypted Signal Android SQLite backups (`recipient` + `thread` + `message` / `sms`)
//!   and decrypted Signal Desktop SQLite databases (`conversations` + `messages`), verified
//!   against `sqlite_master` (`type = 'table'`) with strict file-size and row bounds.

use super::{
    ChatPlatform, ExportBuilder, MAX_DIR_ENTRIES, MAX_EXPORT_FILE_BYTES, SenderInfo,
    is_local_regular_file, parse_iso_timestamp_ns, read_bounded_export_file, read_file_prefix,
    sanitize_field, unix_secs_or_millis_to_ns,
};
use crate::connector::ConnectorError;
use crate::connector::sqlite_ro::{open_immutable_bounded, snapshot_bounded, table_columns_only};
use rusqlite::{Connection, types::ValueRef};
use serde_json::Value;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

const MAX_SQLITE_METADATA_ROWS: usize = 100_000;

pub(super) fn is_signal_file(path: &Path) -> bool {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("jsonl" | "ndjson") => is_signal_jsonl_file(path),
        Some("json") => is_signal_json_file(path),
        Some("sqlite" | "sqlite3" | "db") => is_signal_sqlite_file(path),
        _ => false,
    }
}

pub(super) fn is_signal_dir_direct(dir: &Path) -> bool {
    direct_signal_files(dir).next().is_some()
}

pub(super) fn scan_dir_direct(
    dir: &Path,
    claimed: &HashSet<PathBuf>,
    builder: &mut ExportBuilder,
) -> Result<(), ConnectorError> {
    let mut files: Vec<PathBuf> = direct_signal_files(dir)
        .filter(|p| !claimed.contains(p))
        .collect();
    files.sort();
    for path in files {
        scan_file(&path, Some(dir), builder)?;
    }
    Ok(())
}

fn direct_signal_files(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .take(MAX_DIR_ENTRIES)
        .flatten()
        .map(|e| e.path())
        .filter(|p| is_local_regular_file(p) && is_signal_file(p))
}

fn is_signal_json_file(path: &Path) -> bool {
    // Never claim Slack metadata files or Telegram `result.json`.
    if let Some(name) = path.file_name().and_then(|s| s.to_str())
        && (name.eq_ignore_ascii_case("result.json")
            || super::slack::METADATA_FILES
                .iter()
                .any(|m| name.eq_ignore_ascii_case(m)))
    {
        return false;
    }
    let Some(prefix) = read_file_prefix(path, 32 * 1024) else {
        return false;
    };
    let text = String::from_utf8_lossy(&prefix);
    let trimmed = text.trim_start_matches(['\u{FEFF}', ' ', '\t', '\r', '\n']);
    // Exclude Telegram and Slack JSON formats.
    if trimmed.contains("\"date_unixtime\"")
        || trimmed.contains("\"text_entities\"")
        || trimmed.contains("\"from_id\"")
        || trimmed.contains("\"personal_information\"")
        || trimmed.contains("\"personal_chat\"")
        || (trimmed.starts_with('[') && trimmed.contains("\"ts\"") && trimmed.contains("\"type\""))
    {
        return false;
    }
    if trimmed.starts_with('{') {
        let has_chats_array = trimmed.split_once("\"chats\"").is_some_and(|(_, after)| {
            after
                .trim_start()
                .strip_prefix(':')
                .unwrap_or("")
                .trim_start()
                .starts_with('[')
        });
        return trimmed.contains("\"conversations\"")
            || (has_chats_array && trimmed.contains("\"messages\""))
            || (trimmed.contains("\"messages\"")
                && (trimmed.contains("\"timestamp\"")
                    || trimmed.contains("\"sent_at\"")
                    || trimmed.contains("\"date_sent\"")
                    || trimmed.contains("\"date\""))
                && (trimmed.contains("\"body\"") || trimmed.contains("\"text\"")));
    }
    if trimmed.starts_with('[') {
        return (trimmed.contains("\"body\"") || trimmed.contains("\"text\""))
            && (trimmed.contains("\"timestamp\"")
                || trimmed.contains("\"sent_at\"")
                || trimmed.contains("\"date_sent\"")
                || trimmed.contains("\"date\""))
            && (trimmed.contains("\"sender\"")
                || trimmed.contains("\"conversation\"")
                || trimmed.contains("\"from\"")
                || trimmed.contains("\"source\"")
                || trimmed.contains("\"is_outgoing\"")
                || trimmed.contains("\"type\""));
    }
    false
}

fn is_signal_jsonl_file(path: &Path) -> bool {
    // 64 KiB prefix handles long single-line JSON messages cleanly.
    let Some(prefix) = read_file_prefix(path, 64 * 1024) else {
        return false;
    };
    let text = String::from_utf8_lossy(&prefix);
    for line in text.lines().take(8) {
        let trimmed = line.trim_start_matches('\u{FEFF}').trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(trimmed) else {
            return false;
        };
        let has_ts = obj.contains_key("timestamp")
            || obj.contains_key("sent_at")
            || obj.contains_key("date_sent")
            || obj.contains_key("date");
        let has_body =
            obj.contains_key("body") || obj.contains_key("text") || obj.contains_key("attachments");
        return has_ts && has_body;
    }
    false
}

fn is_signal_sqlite_file(path: &Path) -> bool {
    if path
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("chat.db"))
    {
        return false;
    }
    let Some(prefix) = read_file_prefix(path, 16) else {
        return false;
    };
    if !prefix.starts_with(b"SQLite format 3\0") {
        return false;
    }
    // Zero-copy bounded immutable open for schema sniffing (avoids 3-4x full DB copies).
    let Ok(Some(db)) = open_immutable_bounded(path, MAX_EXPORT_FILE_BYTES) else {
        return false;
    };
    has_signal_sqlite_schema(&db)
}

fn has_signal_sqlite_schema(db: &Connection) -> bool {
    let has_recipient = table_columns_only(db, "recipient").is_ok_and(|c| !c.is_empty());
    let has_message = table_columns_only(db, "message")
        .is_ok_and(|c| c.contains("BODY") && (c.contains("DATE_SENT") || c.contains("SENT_AT")));
    let has_sms = table_columns_only(db, "sms")
        .is_ok_and(|c| c.contains("BODY") && (c.contains("DATE_SENT") || c.contains("DATE")));
    let has_desktop_messages = table_columns_only(db, "messages")
        .is_ok_and(|c| c.contains("BODY") && (c.contains("SENT_AT") || c.contains("RECEIVED_AT")));
    (has_recipient && (has_message || has_sms)) || has_desktop_messages
}

pub(super) fn scan_file(
    path: &Path,
    attachment_base: Option<&Path>,
    builder: &mut ExportBuilder,
) -> Result<(), ConnectorError> {
    if !builder.consume_file_budget() {
        return Ok(());
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("sqlite" | "sqlite3" | "db") => scan_sqlite(path, builder),
        Some("jsonl" | "ndjson") => scan_jsonl(path, attachment_base, builder),
        Some("json") => scan_json(path, attachment_base, builder),
        _ => Ok(()),
    }
}

fn scan_json(
    path: &Path,
    attachment_base: Option<&Path>,
    builder: &mut ExportBuilder,
) -> Result<(), ConnectorError> {
    let Some(bytes) = read_bounded_export_file(path, MAX_EXPORT_FILE_BYTES)? else {
        return Ok(());
    };
    let val: Value = serde_json::from_slice(&bytes)
        .map_err(|e| ConnectorError::Database(format!("invalid Signal JSON export: {e}")))?;

    let file_scope = builder.root_rel_key(path);
    if let Some(convos) = val
        .get("conversations")
        .or_else(|| val.get("chats"))
        .and_then(Value::as_array)
    {
        builder.mark_detected();
        for (idx, convo) in convos.iter().enumerate() {
            if builder.include_text() && !builder.has_message_budget() {
                break;
            }
            if !builder.include_text() && !builder.has_attachment_budget() {
                break;
            }
            ingest_json_conversation(convo, idx, &file_scope, path, attachment_base, builder)?;
        }
        return Ok(());
    }
    if val.get("messages").and_then(Value::as_array).is_some() {
        builder.mark_detected();
        ingest_json_conversation(&val, 0, &file_scope, path, attachment_base, builder)?;
        return Ok(());
    }
    if let Some(arr) = val.as_array() {
        builder.mark_detected();
        ingest_flat_messages(arr, &file_scope, path, attachment_base, builder)?;
    }
    Ok(())
}

fn scan_jsonl(
    path: &Path,
    attachment_base: Option<&Path>,
    builder: &mut ExportBuilder,
) -> Result<(), ConnectorError> {
    let Some(bytes) = read_bounded_export_file(path, MAX_EXPORT_FILE_BYTES)? else {
        return Ok(());
    };
    let text = String::from_utf8_lossy(&bytes);
    let file_scope = builder.root_rel_key(path);
    let fallback_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(sanitize_field)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Signal Chat".to_string());

    // Stream line-by-line instead of buffering all parsed DOMs in memory.
    for line in text.lines() {
        if builder.include_text() && !builder.has_message_budget() {
            break;
        }
        if !builder.include_text() && !builder.has_attachment_budget() {
            break;
        }
        let trimmed = line.trim_start_matches('\u{FEFF}').trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        if !val.is_object() {
            continue;
        }
        builder.mark_detected();
        ingest_flat_one(&val, &file_scope, &fallback_name, attachment_base, builder)?;
    }
    Ok(())
}

fn ingest_json_conversation(
    convo: &Value,
    idx: usize,
    file_scope: &str,
    path: &Path,
    attachment_base: Option<&Path>,
    builder: &mut ExportBuilder,
) -> Result<(), ConnectorError> {
    let Some(messages) = convo.get("messages").and_then(Value::as_array) else {
        return Ok(());
    };
    let default_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Signal Chat");
    let chat_name = convo
        .get("name")
        .or_else(|| convo.get("contact"))
        .or_else(|| convo.get("title"))
        .and_then(Value::as_str)
        .map(sanitize_field)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| sanitize_field(default_name));
    let raw_id = convo
        .get("id")
        .and_then(|v| {
            v.as_str()
                .map(str::to_string)
                .or_else(|| v.as_i64().map(|n| n.to_string()))
        })
        .unwrap_or_else(|| format!("{idx}:{chat_name}"));
    let chat_key = format!("{file_scope}:{raw_id}");

    let mut members: BTreeSet<(String, Option<String>)> = BTreeSet::new();
    if let Some(arr) = convo.get("members").and_then(Value::as_array) {
        for m in arr {
            if let Some(s) = m.as_str() {
                let clean = sanitize_field(s);
                if !clean.is_empty() {
                    members.insert((clean.clone(), Some(clean)));
                }
            }
        }
    }
    let slug = builder.register_chat(
        ChatPlatform::Signal,
        &chat_key,
        &chat_name,
        members.into_iter().collect(),
    );

    for msg in messages {
        if builder.include_text() && !builder.has_message_budget() {
            break;
        }
        if !builder.include_text() && !builder.has_attachment_budget() {
            break;
        }
        ingest_signal_message(msg, &slug, &chat_name, attachment_base, builder)?;
    }
    Ok(())
}

fn ingest_flat_messages(
    messages: &[Value],
    file_scope: &str,
    path: &Path,
    attachment_base: Option<&Path>,
    builder: &mut ExportBuilder,
) -> Result<(), ConnectorError> {
    let fallback_name = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(sanitize_field)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Signal Chat".to_string());

    for msg in messages {
        if builder.include_text() && !builder.has_message_budget() {
            break;
        }
        if !builder.include_text() && !builder.has_attachment_budget() {
            break;
        }
        ingest_flat_one(msg, file_scope, &fallback_name, attachment_base, builder)?;
    }
    Ok(())
}

fn ingest_flat_one(
    msg: &Value,
    file_scope: &str,
    fallback_name: &str,
    attachment_base: Option<&Path>,
    builder: &mut ExportBuilder,
) -> Result<(), ConnectorError> {
    let chat_name = msg
        .get("conversation")
        .or_else(|| msg.get("chat"))
        .or_else(|| msg.get("thread"))
        .and_then(Value::as_str)
        .map(sanitize_field)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| fallback_name.to_string());
    let chat_key = format!("{file_scope}:{chat_name}");
    let slug = builder.register_chat(ChatPlatform::Signal, &chat_key, &chat_name, Vec::new());
    ingest_signal_message(msg, &slug, &chat_name, attachment_base, builder)
}

fn ingest_signal_message(
    msg: &Value,
    slug: &str,
    chat_name: &str,
    attachment_base: Option<&Path>,
    builder: &mut ExportBuilder,
) -> Result<(), ConnectorError> {
    let Some(ts_ns) = parse_signal_timestamp(msg) else {
        return Ok(());
    };
    let is_outgoing = msg
        .get("is_outgoing")
        .or_else(|| msg.get("outgoing"))
        .or_else(|| msg.get("sent"))
        .and_then(Value::as_bool)
        .unwrap_or_else(|| {
            msg.get("type")
                .and_then(Value::as_str)
                .is_some_and(|t| t.eq_ignore_ascii_case("outgoing"))
        });
    let raw_sender = msg
        .get("sender")
        .or_else(|| msg.get("from"))
        .or_else(|| msg.get("author"))
        .or_else(|| msg.get("source"))
        .and_then(Value::as_str)
        .map(sanitize_field)
        .filter(|s| !s.is_empty());
    let raw_handle = msg
        .get("sender_phone")
        .or_else(|| msg.get("source_phone"))
        .or_else(|| msg.get("from_phone"))
        .and_then(Value::as_str)
        .map(sanitize_field)
        .filter(|s| !s.is_empty());

    let sender = if is_outgoing {
        let mut s = SenderInfo::self_sender(raw_sender);
        if let Some(h) = raw_handle {
            s = s.with_handle(h);
        }
        s
    } else {
        let display = raw_sender.unwrap_or_else(|| chat_name.to_string());
        let mut s = SenderInfo::named(display);
        if let Some(h) = raw_handle {
            s = s.with_handle(h);
        }
        s
    };

    let mut registered_attachment = false;
    if let Some(atts) = msg.get("attachments").and_then(Value::as_array) {
        for att in atts {
            let rel = att.as_str().or_else(|| {
                att.get("path")
                    .or_else(|| att.get("file"))
                    .and_then(Value::as_str)
            });
            if let Some(rel) = rel
                && !rel.is_empty()
                && builder.push_attachment(
                    ChatPlatform::Signal,
                    slug,
                    attachment_base,
                    rel,
                    Some(ts_ns),
                    &sender,
                )?
            {
                registered_attachment = true;
            }
        }
    }

    let body = msg
        .get("body")
        .or_else(|| msg.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if !body.is_empty() {
        builder.push_message(ChatPlatform::Signal, slug, ts_ns, &sender, body);
    } else if registered_attachment {
        builder.push_message(ChatPlatform::Signal, slug, ts_ns, &sender, "[Attachment]");
    }
    Ok(())
}

fn parse_signal_timestamp(msg: &Value) -> Option<i64> {
    for key in ["timestamp", "sent_at", "date_sent", "received_at", "date"] {
        let Some(val) = msg.get(key) else {
            continue;
        };
        if let Some(n) = val.as_i64()
            && let Some(ns) = unix_secs_or_millis_to_ns(n)
        {
            return Some(ns);
        }
        if let Some(s) = val.as_str() {
            if let Ok(n) = s.trim().parse::<i64>()
                && let Some(ns) = unix_secs_or_millis_to_ns(n)
            {
                return Some(ns);
            }
            if let Some(ns) = parse_iso_timestamp_ns(s) {
                return Some(ns);
            }
        }
    }
    None
}

/// Read an unencrypted Signal Android/Desktop SQLite backup export via bounded read-only snapshot.
fn scan_sqlite(path: &Path, builder: &mut ExportBuilder) -> Result<(), ConnectorError> {
    // SQLite exports emit text only (no attachment files), so previews skip snapshotting.
    if !builder.include_text() {
        if is_signal_sqlite_file(path) {
            builder.mark_detected();
        }
        return Ok(());
    }
    let db = snapshot_bounded(path, MAX_EXPORT_FILE_BYTES)?;
    let file_scope = builder.root_rel_key(path);

    let rec_cols = table_columns_only(&db, "recipient")?;
    if !rec_cols.is_empty() {
        let has_msg = table_columns_only(&db, "message").is_ok_and(|c| {
            c.contains("BODY") && (c.contains("DATE_SENT") || c.contains("SENT_AT"))
        });
        let has_sms = table_columns_only(&db, "sms")
            .is_ok_and(|c| c.contains("BODY") && (c.contains("DATE_SENT") || c.contains("DATE")));
        if has_msg || has_sms {
            builder.mark_detected();
            return scan_android_sqlite(&db, &file_scope, &rec_cols, builder);
        }
    }

    let msg_cols = table_columns_only(&db, "messages")?;
    if msg_cols.contains("BODY")
        && (msg_cols.contains("SENT_AT") || msg_cols.contains("RECEIVED_AT"))
    {
        builder.mark_detected();
        return scan_desktop_sqlite(&db, &file_scope, &msg_cols, builder);
    }
    Ok(())
}

fn scan_android_sqlite(
    db: &Connection,
    file_scope: &str,
    rec_cols: &HashSet<String>,
    builder: &mut ExportBuilder,
) -> Result<(), ConnectorError> {
    let mut recipients: HashMap<i64, (String, Option<String>)> = HashMap::new();
    let id_col = if rec_cols.contains("_ID") {
        "_id"
    } else {
        "rowid"
    };
    let name_expr = [
        rec_cols
            .contains("PROFILE_JOINED_NAME")
            .then_some("NULLIF(profile_joined_name, '')"),
        rec_cols
            .contains("SYSTEM_JOINED_NAME")
            .then_some("NULLIF(system_joined_name, '')"),
        rec_cols
            .contains("PROFILE_GIVEN_NAME")
            .then_some("NULLIF(profile_given_name, '')"),
        rec_cols
            .contains("GROUP_ID")
            .then_some("NULLIF(group_id, '')"),
        rec_cols.contains("PHONE").then_some("NULLIF(phone, '')"),
        rec_cols.contains("E164").then_some("NULLIF(e164, '')"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>();
    let phone_col = if rec_cols.contains("E164") {
        "NULLIF(e164, '')"
    } else if rec_cols.contains("PHONE") {
        "NULLIF(phone, '')"
    } else {
        "NULL"
    };
    let display_sql = if name_expr.is_empty() {
        "NULL".to_string()
    } else {
        format!("COALESCE({})", name_expr.join(", "))
    };
    if let Ok(mut stmt) = db.prepare(&format!(
        "SELECT {id_col}, {display_sql}, {phone_col} FROM recipient LIMIT {MAX_SQLITE_METADATA_ROWS}"
    )) && let Ok(mut rows) = stmt.query([])
    {
        while let Ok(Some(row)) = rows.next() {
            if let Ok(id) = row.get::<_, i64>(0) {
                let name = row
                    .get::<_, Option<String>>(1)
                    .ok()
                    .flatten()
                    .map(|s| sanitize_field(&s))
                    .filter(|s| !s.is_empty());
                let phone = row
                    .get::<_, Option<String>>(2)
                    .ok()
                    .flatten()
                    .map(|s| sanitize_field(&s))
                    .filter(|s| !s.is_empty());
                let label = name
                    .or_else(|| phone.clone())
                    .unwrap_or_else(|| format!("Recipient {id}"));
                recipients.insert(id, (label, phone));
            }
        }
    }

    // Map thread_id -> (chat_name, optional phone handle)
    let mut threads: HashMap<i64, (String, Option<String>)> = HashMap::new();
    let thread_cols = table_columns_only(db, "thread")?;
    if thread_cols.contains("_ID")
        && thread_cols.contains("RECIPIENT_ID")
        && let Ok(mut stmt) = db.prepare(&format!(
            "SELECT _id, recipient_id FROM thread LIMIT {MAX_SQLITE_METADATA_ROWS}"
        ))
        && let Ok(mut rows) = stmt.query([])
    {
        while let Ok(Some(row)) = rows.next() {
            if let (Ok(tid), Ok(rid)) = (row.get::<_, i64>(0), row.get::<_, i64>(1))
                && let Some(entry) = recipients.get(&rid)
            {
                threads.insert(tid, entry.clone());
            }
        }
    }

    for table in ["message", "sms"] {
        if !builder.has_message_budget() {
            break;
        }
        let cols = table_columns_only(db, table)?;
        if !cols.contains("BODY") {
            continue;
        }
        let ts_col = if cols.contains("DATE_SENT") {
            "date_sent"
        } else if cols.contains("SENT_AT") {
            "sent_at"
        } else if cols.contains("DATE") {
            "date"
        } else {
            continue;
        };
        let thread_col = if cols.contains("THREAD_ID") {
            "thread_id"
        } else {
            "0"
        };
        let from_col = if cols.contains("FROM_RECIPIENT_ID") {
            "from_recipient_id"
        } else if cols.contains("ADDRESS") {
            "address"
        } else {
            "NULL"
        };
        let type_col = if cols.contains("TYPE") { "type" } else { "20" };
        let limit = builder.remaining_message_budget().saturating_add(1);
        let mut stmt = db.prepare(&format!(
            "SELECT {thread_col}, {ts_col}, {from_col}, {type_col}, body \
             FROM {table} WHERE body IS NOT NULL LIMIT {limit}"
        ))?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            if !builder.has_message_budget() {
                break;
            }
            let tid: i64 = row.get(0).unwrap_or(0);
            let Ok(raw_ts) = row.get::<_, i64>(1) else {
                continue;
            };
            let Some(ts_ns) = unix_secs_or_millis_to_ns(raw_ts) else {
                continue;
            };
            let msg_type: i64 = row.get(3).unwrap_or(20);
            let body: String = row.get(4).unwrap_or_default();
            if body.trim().is_empty() {
                continue;
            }
            // Signal Android MmsSmsColumns.Types:
            //   20 = BASE_INBOX_TYPE (incoming)
            //   21..=26 = BASE_OUTBOX_TYPE..BASE_PENDING_INSECURE_SMS_FALLBACK (outgoing, 23 = sent)
            //   27 = BASE_DRAFT_TYPE (skip drafts)
            let base_type = msg_type & 0x1f;
            if base_type == 27 {
                continue;
            }
            let is_outgoing = (21..=26).contains(&base_type);

            let (chat_name, thread_member) = match threads.get(&tid) {
                Some((name, phone)) => {
                    let handle = phone.clone().unwrap_or_else(|| name.clone());
                    (name.clone(), vec![(handle, Some(name.clone()))])
                }
                None => (format!("Signal Thread {tid}"), Vec::new()),
            };

            let sender = if is_outgoing {
                SenderInfo::self_sender(None)
            } else {
                match row.get_ref(2) {
                    Ok(ValueRef::Integer(rid)) => {
                        if let Some((name, phone)) = recipients.get(&rid) {
                            let mut s = SenderInfo::named(name);
                            if let Some(p) = phone {
                                s = s.with_handle(p);
                            }
                            s
                        } else {
                            SenderInfo::named(&chat_name)
                        }
                    }
                    Ok(ValueRef::Text(bytes)) => {
                        let raw_addr = std::str::from_utf8(bytes).unwrap_or("").trim();
                        if let Ok(rid) = raw_addr.parse::<i64>()
                            && let Some((name, phone)) = recipients.get(&rid)
                        {
                            let mut s = SenderInfo::named(name);
                            if let Some(p) = phone {
                                s = s.with_handle(p);
                            }
                            s
                        } else if !raw_addr.is_empty() {
                            SenderInfo::named(raw_addr).with_handle(raw_addr)
                        } else {
                            SenderInfo::named(&chat_name)
                        }
                    }
                    _ => SenderInfo::named(&chat_name),
                }
            };
            let chat_key = format!("{file_scope}:thread:{tid}");
            let slug =
                builder.register_chat(ChatPlatform::Signal, &chat_key, &chat_name, thread_member);
            builder.push_message(ChatPlatform::Signal, &slug, ts_ns, &sender, &body);
        }
    }
    Ok(())
}

fn scan_desktop_sqlite(
    db: &Connection,
    file_scope: &str,
    msg_cols: &HashSet<String>,
    builder: &mut ExportBuilder,
) -> Result<(), ConnectorError> {
    // Map conversation id / e164 / serviceId -> (display_name, optional handle)
    let mut convos: HashMap<String, (String, Option<String>)> = HashMap::new();
    let convo_cols = table_columns_only(db, "conversations")?;
    if convo_cols.contains("ID") {
        let name_candidates = [
            convo_cols.contains("NAME").then_some("NULLIF(name, '')"),
            convo_cols
                .contains("PROFILEFULLNAME")
                .then_some("NULLIF(profileFullName, '')"),
            convo_cols
                .contains("PROFILENAME")
                .then_some("NULLIF(profileName, '')"),
            convo_cols.contains("E164").then_some("NULLIF(e164, '')"),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        let name_sql = if name_candidates.is_empty() {
            "id".to_string()
        } else {
            format!("COALESCE({}, id)", name_candidates.join(", "))
        };
        let e164_sql = if convo_cols.contains("E164") {
            "NULLIF(e164, '')"
        } else {
            "NULL"
        };
        let svc_sql = if convo_cols.contains("SERVICEID") {
            "NULLIF(serviceId, '')"
        } else {
            "NULL"
        };
        if let Ok(mut stmt) = db.prepare(&format!(
            "SELECT id, {name_sql}, {e164_sql}, {svc_sql} FROM conversations LIMIT {MAX_SQLITE_METADATA_ROWS}"
        )) && let Ok(mut rows) = stmt.query([])
        {
            while let Ok(Some(row)) = rows.next() {
                if let Ok(id) = row.get::<_, String>(0) {
                    let label = row
                        .get::<_, Option<String>>(1)
                        .ok()
                        .flatten()
                        .map(|s| sanitize_field(&s))
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| id.clone());
                    let e164 = row
                        .get::<_, Option<String>>(2)
                        .ok()
                        .flatten()
                        .map(|s| sanitize_field(&s))
                        .filter(|s| !s.is_empty());
                    let svc = row
                        .get::<_, Option<String>>(3)
                        .ok()
                        .flatten()
                        .map(|s| sanitize_field(&s))
                        .filter(|s| !s.is_empty());
                    let entry = (label, e164.clone());
                    convos.insert(id, entry.clone());
                    if let Some(phone) = e164 {
                        convos.entry(phone).or_insert_with(|| entry.clone());
                    }
                    if let Some(service_id) = svc {
                        convos.entry(service_id).or_insert(entry);
                    }
                }
            }
        }
    }

    let ts_sql = match (
        msg_cols.contains("SENT_AT"),
        msg_cols.contains("RECEIVED_AT"),
    ) {
        (true, true) => "COALESCE(sent_at, received_at)",
        (true, false) => "sent_at",
        (false, true) => "received_at",
        (false, false) => return Ok(()),
    };
    let cid_col = if msg_cols.contains("CONVERSATIONID") {
        "conversationId"
    } else {
        "'default'"
    };
    let type_col = if msg_cols.contains("TYPE") {
        "type"
    } else {
        "''"
    };
    let source_sql = match (
        msg_cols.contains("SOURCE"),
        msg_cols.contains("SOURCESERVICEID"),
    ) {
        (true, true) => "COALESCE(NULLIF(source, ''), NULLIF(sourceServiceId, ''))",
        (true, false) => "NULLIF(source, '')",
        (false, true) => "NULLIF(sourceServiceId, '')",
        (false, false) => "NULL",
    };
    let limit = builder.remaining_message_budget().saturating_add(1);
    let mut stmt = db.prepare(&format!(
        "SELECT {cid_col}, {ts_sql}, {type_col}, {source_sql}, body \
         FROM messages WHERE body IS NOT NULL LIMIT {limit}"
    ))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if !builder.has_message_budget() {
            break;
        }
        let cid: String = row.get(0).unwrap_or_else(|_| "default".into());
        let Ok(raw_ts) = row.get::<_, i64>(1) else {
            continue;
        };
        let Some(ts_ns) = unix_secs_or_millis_to_ns(raw_ts) else {
            continue;
        };
        let msg_type: String = row.get(2).unwrap_or_default();
        let source_handle: Option<String> = row.get(3).ok().flatten();
        let body: String = row.get(4).unwrap_or_default();
        if body.trim().is_empty() {
            continue;
        }
        let (chat_name, convo_member) = match convos.get(&cid) {
            Some((name, phone)) => {
                let handle = phone.clone().unwrap_or_else(|| name.clone());
                (name.clone(), vec![(handle, Some(name.clone()))])
            }
            None => (cid.clone(), Vec::new()),
        };
        let sender = if msg_type.eq_ignore_ascii_case("outgoing") {
            SenderInfo::self_sender(None)
        } else if let Some(h) = source_handle.filter(|s| !s.trim().is_empty()) {
            if let Some((label, phone)) = convos.get(&h) {
                let mut s = SenderInfo::named(label);
                if let Some(p) = phone {
                    s = s.with_handle(p);
                } else {
                    s = s.with_handle(&h);
                }
                s
            } else {
                SenderInfo::named(&h).with_handle(&h)
            }
        } else {
            SenderInfo::named(&chat_name)
        };
        let chat_key = format!("{file_scope}:desktop:{cid}");
        let slug = builder.register_chat(ChatPlatform::Signal, &chat_key, &chat_name, convo_member);
        builder.push_message(ChatPlatform::Signal, &slug, ts_ns, &sender, &body);
    }
    Ok(())
}
