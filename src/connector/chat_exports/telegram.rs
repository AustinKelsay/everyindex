//! Telegram Desktop JSON export parser (`result.json`).
//!
//! Supports both single-chat exports (`{ "name", "id", "messages": [...] }`) and
//! full account exports (`{ "personal_information", "chats": { "list": [...] } }`),
//! flattening string/entity-array `text` fields, mapping `personal_information.user_id`
//! to `SelfSender`, and indexing local `photo` / `file` attachments safely.

use super::{
    ChatPlatform, ExportBuilder, MAX_EXPORT_FILE_BYTES, SenderInfo, parse_iso_timestamp_ns,
    read_bounded_export_file, read_file_prefix, sanitize_field, unix_secs_or_millis_to_ns,
};
use crate::connector::ConnectorError;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::Path;

pub(super) fn is_telegram_dir(dir: &Path) -> bool {
    is_telegram_file(&dir.join("result.json"))
}

pub(super) fn is_telegram_file(path: &Path) -> bool {
    if !path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
    {
        return false;
    }
    // 32 KiB prefix covers full-account exports where `about` + `personal_information`
    // + `contacts` appear before `"chats"`.
    let Some(prefix) = read_file_prefix(path, 32 * 1024) else {
        return false;
    };
    let text = String::from_utf8_lossy(&prefix);
    let trimmed = text.trim_start_matches(['\u{FEFF}', ' ', '\t', '\r', '\n']);
    if !trimmed.starts_with('{') {
        return false;
    }
    // Full account export: `"personal_information"` with `"user_id"`, OR `"chats"` mapped to an object (`{`) containing `"list"`.
    let has_personal_info =
        trimmed.contains("\"personal_information\"") && trimmed.contains("\"user_id\"");
    let has_chats_object = trimmed.split_once("\"chats\"").is_some_and(|(_, after)| {
        let after_colon = after
            .trim_start()
            .strip_prefix(':')
            .unwrap_or("")
            .trim_start();
        after_colon.starts_with('{') && after_colon.contains("\"list\"")
    });
    let has_single_chat_markers = trimmed.contains("\"messages\"")
        && (trimmed.contains("\"date_unixtime\"")
            || trimmed.contains("\"from_id\"")
            || trimmed.contains("\"text_entities\"")
            || trimmed.contains("\"personal_chat\"")
            || trimmed.contains("\"private_supergroup\"")
            || trimmed.contains("\"private_group\""));
    has_personal_info || has_chats_object || has_single_chat_markers
}

pub(super) fn scan_dir(dir: &Path, builder: &mut ExportBuilder) -> Result<(), ConnectorError> {
    let result_json = dir.join("result.json");
    if is_telegram_file(&result_json) {
        scan_file(&result_json, Some(dir), builder)?;
    }
    Ok(())
}

pub(super) fn scan_file(
    path: &Path,
    attachment_base: Option<&Path>,
    builder: &mut ExportBuilder,
) -> Result<(), ConnectorError> {
    if !builder.consume_file_budget() {
        return Ok(());
    }
    let Some(bytes) = read_bounded_export_file(path, MAX_EXPORT_FILE_BYTES)? else {
        return Ok(());
    };
    let root: Value = serde_json::from_slice(&bytes)
        .map_err(|e| ConnectorError::Database(format!("invalid Telegram JSON export: {e}")))?;

    let self_user_id = root
        .get("personal_information")
        .and_then(|pi| pi.get("user_id"))
        .and_then(|v| {
            v.as_i64().map(|n| format!("user{n}")).or_else(|| {
                v.as_str().map(|s| {
                    let s = s.trim();
                    if s.starts_with("user") {
                        s.to_string()
                    } else {
                        format!("user{s}")
                    }
                })
            })
        });
    let self_name = root.get("personal_information").and_then(|pi| {
        let first = pi.get("first_name").and_then(Value::as_str).unwrap_or("");
        let last = pi.get("last_name").and_then(Value::as_str).unwrap_or("");
        let full = sanitize_field(&format!("{first} {last}"));
        (!full.is_empty()).then_some(full)
    });
    let file_scope = builder.root_rel_key(path);

    if let Some(chat_list) = root
        .get("chats")
        .and_then(|c| c.get("list"))
        .and_then(Value::as_array)
    {
        builder.mark_detected();
        for (idx, chat) in chat_list.iter().enumerate() {
            if builder.include_text() && !builder.has_message_budget() {
                break;
            }
            if !builder.include_text() && !builder.has_attachment_budget() {
                break;
            }
            ingest_chat(
                chat,
                idx,
                &file_scope,
                attachment_base,
                self_user_id.as_deref(),
                self_name.as_deref(),
                builder,
            )?;
        }
        return Ok(());
    }

    if root.get("messages").and_then(Value::as_array).is_some() {
        builder.mark_detected();
        ingest_chat(
            &root,
            0,
            &file_scope,
            attachment_base,
            self_user_id.as_deref(),
            self_name.as_deref(),
            builder,
        )?;
    }
    Ok(())
}

fn ingest_chat(
    chat: &Value,
    fallback_idx: usize,
    file_scope: &str,
    attachment_base: Option<&Path>,
    self_user_id: Option<&str>,
    self_name: Option<&str>,
    builder: &mut ExportBuilder,
) -> Result<(), ConnectorError> {
    let Some(messages) = chat.get("messages").and_then(Value::as_array) else {
        return Ok(());
    };
    let chat_id = chat
        .get("id")
        .and_then(|v| {
            v.as_i64()
                .map(|n| n.to_string())
                .or_else(|| v.as_str().map(str::to_string))
        })
        .unwrap_or_else(|| format!("chat-{fallback_idx}"));
    let chat_name = chat
        .get("name")
        .and_then(Value::as_str)
        .map(sanitize_field)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("Telegram {chat_id}"));
    let chat_key = format!("{file_scope}:{chat_id}");

    let mut members_set: BTreeSet<(String, Option<String>)> = BTreeSet::new();
    for msg in messages {
        if msg.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let from_id = msg.get("from_id").and_then(Value::as_str);
        let from = msg
            .get("from")
            .and_then(Value::as_str)
            .or_else(|| msg.get("actor").and_then(Value::as_str));
        if let Some(name) = from {
            let clean = sanitize_field(name);
            if !clean.is_empty() {
                let handle = from_id
                    .map(sanitize_field)
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| clean.clone());
                members_set.insert((handle, Some(clean)));
            }
        }
    }
    let slug = builder.register_chat(
        ChatPlatform::Telegram,
        &chat_key,
        &chat_name,
        members_set.into_iter().collect(),
    );

    for msg in messages {
        if builder.include_text() && !builder.has_message_budget() {
            break;
        }
        if !builder.include_text() && !builder.has_attachment_budget() {
            break;
        }
        if msg.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let Some(ts_ns) = parse_telegram_timestamp(msg) else {
            continue;
        };
        let from_id = msg.get("from_id").and_then(Value::as_str);
        let from_name = msg
            .get("from")
            .and_then(Value::as_str)
            .map(sanitize_field)
            .filter(|s| !s.is_empty());
        let is_self = self_user_id.is_some() && from_id == self_user_id;
        let sender = if is_self {
            let mut s =
                SenderInfo::self_sender(from_name.or_else(|| self_name.map(str::to_string)));
            if let Some(id) = from_id {
                s = s.with_handle(id);
            }
            s
        } else {
            let display = from_name
                .or_else(|| from_id.map(sanitize_field))
                .unwrap_or_else(|| "Unknown".to_string());
            let mut s = SenderInfo::named(display);
            if let Some(id) = from_id {
                s = s.with_handle(id);
            }
            s
        };

        let mut registered_attachment = false;
        for field in ["photo", "file"] {
            if let Some(rel) = msg.get(field).and_then(Value::as_str)
                && !rel.is_empty()
                && !rel.starts_with("(File ")
                && builder.push_attachment(
                    ChatPlatform::Telegram,
                    &slug,
                    attachment_base,
                    rel,
                    Some(ts_ns),
                    &sender,
                )?
            {
                registered_attachment = true;
            }
        }

        let body = extract_telegram_text(msg);
        if !body.is_empty() {
            builder.push_message(ChatPlatform::Telegram, &slug, ts_ns, &sender, &body);
        } else if registered_attachment {
            builder.push_message(
                ChatPlatform::Telegram,
                &slug,
                ts_ns,
                &sender,
                "[Attachment]",
            );
        }
    }
    Ok(())
}

fn parse_telegram_timestamp(msg: &Value) -> Option<i64> {
    if let Some(raw) = msg.get("date_unixtime") {
        let parsed = raw
            .as_i64()
            .or_else(|| raw.as_str().and_then(|s| s.trim().parse::<i64>().ok()));
        if let Some(secs) = parsed
            && let Some(ns) = unix_secs_or_millis_to_ns(secs)
        {
            return Some(ns);
        }
    }
    msg.get("date")
        .and_then(Value::as_str)
        .and_then(parse_iso_timestamp_ns)
}

fn extract_telegram_text(msg: &Value) -> String {
    if let Some(text_val) = msg.get("text") {
        let flattened = flatten_text_value(text_val);
        if !flattened.trim().is_empty() {
            return flattened;
        }
    }
    if let Some(entities) = msg.get("text_entities").and_then(Value::as_array) {
        let mut out = String::new();
        for ent in entities {
            if let Some(t) = ent.get("text").and_then(Value::as_str) {
                out.push_str(t);
            }
        }
        return out.trim().to_string();
    }
    String::new()
}

fn flatten_text_value(val: &Value) -> String {
    match val {
        Value::String(s) => s.trim().to_string(),
        Value::Array(arr) => {
            let mut out = String::new();
            for item in arr {
                match item {
                    Value::String(s) => out.push_str(s),
                    Value::Object(obj) => {
                        if let Some(t) = obj.get("text").and_then(Value::as_str) {
                            out.push_str(t);
                        }
                    }
                    _ => {}
                }
            }
            out.trim().to_string()
        }
        _ => String::new(),
    }
}
