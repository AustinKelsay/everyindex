//! Slack workspace / channel JSON export parser.
//!
//! Supports standard Slack workspace exports (`users.json`, optional
//! `channels.json`/`groups.json`/`dms.json`/`mpims.json`, and
//! `<channel_dir>/YYYY-MM-DD.json`) as well as single-channel directories.

use super::{
    ChatPlatform, ExportBuilder, MAX_DIR_ENTRIES, MAX_EXPORT_FILE_BYTES, SenderInfo,
    is_local_regular_file, read_bounded_export_file, read_file_prefix, sanitize_field,
};
use crate::connector::ConnectorError;
use serde_json::Value;
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use time::OffsetDateTime;

#[derive(Debug, Clone)]
struct SlackUser {
    display: String,
    handle: String,
}

#[derive(Debug, Clone)]
struct SlackChannelMeta {
    name: String,
    member_ids: Vec<String>,
}

#[derive(Default)]
struct ChannelsIndex {
    by_dir_name: HashMap<String, SlackChannelMeta>,
    by_channel_id: HashMap<String, String>,
    dms_by_id: HashMap<String, SlackChannelMeta>,
}

pub(super) const METADATA_FILES: &[&str] = &[
    "users.json",
    "channels.json",
    "groups.json",
    "dms.json",
    "mpims.json",
];

const IGNORED_SUBTYPES: &[&str] = &[
    "channel_join",
    "channel_leave",
    "channel_topic",
    "channel_purpose",
    "channel_name",
    "channel_archive",
    "channel_unarchive",
    "group_join",
    "group_leave",
    "group_topic",
    "group_purpose",
];

pub(super) fn is_slack_dir(dir: &Path) -> bool {
    let has_meta = METADATA_FILES
        .iter()
        .any(|f| is_local_regular_file(&dir.join(f)));
    if has_meta && !channel_subdirs(dir).is_empty() {
        return true;
    }
    // Single-channel export directory: check up to 16 daily files (earliest may be empty `[]`).
    daily_json_files(dir)
        .into_iter()
        .take(16)
        .any(|p| looks_like_slack_day_file(&p))
}

fn is_yyyy_mm_dd_json(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    let Some(stem) = name.strip_suffix(".json") else {
        return false;
    };
    let b = stem.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
}

fn looks_like_slack_day_file(path: &Path) -> bool {
    let Some(prefix) = read_file_prefix(path, 16 * 1024) else {
        return false;
    };
    let text = String::from_utf8_lossy(&prefix);
    let trimmed = text.trim_start_matches(['\u{FEFF}', ' ', '\t', '\r', '\n']);
    trimmed.starts_with('[') && trimmed.contains("\"ts\"") && trimmed.contains("\"type\"")
}

pub(super) fn daily_json_files(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .take(MAX_DIR_ENTRIES)
        .flatten()
        .map(|e| e.path())
        .filter(|p| is_local_regular_file(p) && is_yyyy_mm_dd_json(p))
        .collect();
    files.sort();
    files
}

fn channel_subdirs(dir: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.take(MAX_DIR_ENTRIES).flatten() {
        let p = entry.path();
        let Ok(m) = fs::symlink_metadata(&p) else {
            continue;
        };
        if m.file_type().is_symlink() || !m.is_dir() {
            continue;
        }
        let daily = daily_json_files(&p);
        if daily.iter().take(16).any(|f| looks_like_slack_day_file(f)) {
            let name = p
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default();
            out.push((name, p));
        }
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out
}

pub(super) fn scan_dir(dir: &Path, builder: &mut ExportBuilder) -> Result<(), ConnectorError> {
    let subdirs = channel_subdirs(dir);
    let daily_root = if subdirs.is_empty() {
        daily_json_files(dir)
    } else {
        Vec::new()
    };

    if subdirs.is_empty() && daily_root.is_empty() {
        return Ok(());
    }
    builder.mark_detected();
    // Standard Slack exports carry remote URLs only (no local attachments); previews skip body parsing.
    if !builder.include_text() {
        return Ok(());
    }

    let users = load_users(&dir.join("users.json"))?;
    let channels_idx = load_channels_meta(dir, &users)?;

    if !subdirs.is_empty() {
        for (dir_name, subdir) in subdirs {
            if !builder.has_message_budget() {
                break;
            }
            let meta = channels_idx
                .by_dir_name
                .get(&dir_name)
                .or_else(|| channels_idx.dms_by_id.get(&dir_name));
            let display_name = meta
                .map(|m| m.name.clone())
                .unwrap_or_else(|| format!("#{dir_name}"));
            let members: Vec<(String, Option<String>)> = meta
                .map(|m| {
                    m.member_ids
                        .iter()
                        .filter_map(|id| users.get(id))
                        .map(|u| (u.handle.clone(), Some(u.display.clone())))
                        .collect()
                })
                .unwrap_or_default();
            let chat_key = builder.root_rel_key(&subdir);
            scan_channel_dir(
                &subdir,
                &chat_key,
                &display_name,
                members,
                &users,
                &channels_idx.by_channel_id,
                builder,
            )?;
        }
        return Ok(());
    }

    let dir_name = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "slack-channel".to_string());
    let chat_key = builder.root_rel_key(dir);
    scan_channel_dir(
        dir,
        &chat_key,
        &format!("#{dir_name}"),
        Vec::new(),
        &users,
        &channels_idx.by_channel_id,
        builder,
    )
}

fn scan_channel_dir(
    channel_dir: &Path,
    channel_key: &str,
    channel_name: &str,
    initial_members: Vec<(String, Option<String>)>,
    users: &HashMap<String, SlackUser>,
    channel_names_by_id: &HashMap<String, String>,
    builder: &mut ExportBuilder,
) -> Result<(), ConnectorError> {
    let slug = builder.register_chat(
        ChatPlatform::Slack,
        channel_key,
        channel_name,
        initial_members,
    );
    let mut extra_members: BTreeSet<(String, Option<String>)> = BTreeSet::new();

    for day_file in daily_json_files(channel_dir) {
        if !builder.has_message_budget() || !builder.consume_file_budget() {
            break;
        }
        let Some(bytes) = read_bounded_export_file(&day_file, MAX_EXPORT_FILE_BYTES)? else {
            continue;
        };
        let Ok(Value::Array(messages)) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        for msg in messages {
            if !builder.has_message_budget() {
                break;
            }
            if msg.get("type").and_then(Value::as_str) != Some("message") {
                continue;
            }
            if let Some(sub) = msg.get("subtype").and_then(Value::as_str)
                && IGNORED_SUBTYPES.contains(&sub)
            {
                continue;
            }
            let Some(ts_ns) = msg
                .get("ts")
                .and_then(Value::as_str)
                .and_then(parse_slack_ts)
            else {
                continue;
            };
            let sender = resolve_slack_sender(&msg, users);
            if let Some(ref h) = sender.handle {
                extra_members.insert((h.clone(), Some(sender.display.clone())));
            }
            let raw_text = msg.get("text").and_then(Value::as_str).unwrap_or("");
            let rendered = render_slack_mrkdwn(raw_text, users, channel_names_by_id);
            let body = if !rendered.is_empty() {
                rendered
            } else if msg
                .get("files")
                .and_then(Value::as_array)
                .is_some_and(|a| !a.is_empty())
            {
                "[Attachment]".to_string()
            } else {
                continue;
            };
            builder.push_message(ChatPlatform::Slack, &slug, ts_ns, &sender, &body);
        }
    }

    if !extra_members.is_empty() {
        builder.register_chat(
            ChatPlatform::Slack,
            channel_key,
            channel_name,
            extra_members.into_iter().collect(),
        );
    }
    Ok(())
}

fn load_users(path: &Path) -> Result<HashMap<String, SlackUser>, ConnectorError> {
    let mut map = HashMap::new();
    let Some(bytes) = read_bounded_export_file(path, MAX_EXPORT_FILE_BYTES)? else {
        return Ok(map);
    };
    let Ok(Value::Array(arr)) = serde_json::from_slice::<Value>(&bytes) else {
        return Ok(map);
    };
    for u in arr {
        let Some(id) = u.get("id").and_then(Value::as_str) else {
            continue;
        };
        let profile = u.get("profile");
        let real_name = u
            .get("real_name")
            .and_then(Value::as_str)
            .or_else(|| {
                profile
                    .and_then(|p| p.get("real_name"))
                    .and_then(Value::as_str)
            })
            .map(sanitize_field)
            .filter(|s| !s.is_empty());
        let display_name = profile
            .and_then(|p| p.get("display_name"))
            .and_then(Value::as_str)
            .map(sanitize_field)
            .filter(|s| !s.is_empty());
        let username = u
            .get("name")
            .and_then(Value::as_str)
            .map(sanitize_field)
            .filter(|s| !s.is_empty());
        let email = profile
            .and_then(|p| p.get("email"))
            .and_then(Value::as_str)
            .map(sanitize_field)
            .filter(|s| !s.is_empty());
        let display = real_name
            .or(display_name)
            .or_else(|| username.clone())
            .unwrap_or_else(|| id.to_string());
        let handle = email.or(username).unwrap_or_else(|| id.to_string());
        map.insert(id.to_string(), SlackUser { display, handle });
    }
    Ok(map)
}

fn load_channels_meta(
    dir: &Path,
    users: &HashMap<String, SlackUser>,
) -> Result<ChannelsIndex, ConnectorError> {
    let mut out = ChannelsIndex::default();
    for (file, is_dm) in [
        ("channels.json", false),
        ("groups.json", false),
        ("mpims.json", false),
        ("dms.json", true),
    ] {
        let Some(bytes) = read_bounded_export_file(&dir.join(file), MAX_EXPORT_FILE_BYTES)? else {
            continue;
        };
        let Ok(Value::Array(arr)) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        for item in arr {
            let id = item.get("id").and_then(Value::as_str);
            let name = item.get("name").and_then(Value::as_str);
            let member_ids: Vec<String> = item
                .get("members")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            if is_dm {
                if let Some(dm_id) = id {
                    let labels: Vec<String> = member_ids
                        .iter()
                        .map(|uid| {
                            users
                                .get(uid)
                                .map_or_else(|| uid.clone(), |u| u.display.clone())
                        })
                        .collect();
                    let label = if labels.is_empty() {
                        format!("DM {dm_id}")
                    } else {
                        format!("DM: {}", labels.join(", "))
                    };
                    out.dms_by_id
                        .entry(dm_id.to_string())
                        .or_insert(SlackChannelMeta {
                            name: label,
                            member_ids,
                        });
                }
            } else if let Some(ch_name) = name {
                let clean = sanitize_field(ch_name);
                if !clean.is_empty() {
                    let meta = SlackChannelMeta {
                        name: format!("#{clean}"),
                        member_ids,
                    };
                    out.by_dir_name
                        .entry(clean.clone())
                        .or_insert_with(|| meta.clone());
                    if let Some(ch_id) = id {
                        out.by_channel_id
                            .entry(ch_id.to_string())
                            .or_insert_with(|| clean.clone());
                        out.by_dir_name.entry(ch_id.to_string()).or_insert(meta);
                    }
                }
            }
        }
    }
    Ok(out)
}

fn resolve_slack_sender(msg: &Value, users: &HashMap<String, SlackUser>) -> SenderInfo {
    if let Some(uid) = msg.get("user").and_then(Value::as_str) {
        if let Some(u) = users.get(uid) {
            return SenderInfo::named(&u.display).with_handle(&u.handle);
        }
        if let Some(profile) = msg.get("user_profile") {
            let name = profile
                .get("real_name")
                .and_then(Value::as_str)
                .or_else(|| profile.get("display_name").and_then(Value::as_str))
                .or_else(|| profile.get("name").and_then(Value::as_str))
                .map(sanitize_field)
                .filter(|s| !s.is_empty());
            if let Some(n) = name {
                return SenderInfo::named(n).with_handle(uid);
            }
        }
        return SenderInfo::named(uid).with_handle(uid);
    }
    if let Some(bot_name) = msg
        .get("bot_profile")
        .and_then(|b| b.get("name"))
        .and_then(Value::as_str)
        .or_else(|| msg.get("username").and_then(Value::as_str))
    {
        return SenderInfo::named(bot_name);
    }
    SenderInfo::named("Unknown")
}

/// Parse Slack `ts` (`"<unix_seconds>.<microseconds>"`) strictly as UTC nanoseconds.
fn parse_slack_ts(ts: &str) -> Option<i64> {
    let trimmed = ts.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') {
        return None;
    }
    let (secs_str, frac_str) = trimmed.split_once('.').unwrap_or((trimmed, ""));
    if secs_str.is_empty() || !secs_str.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let secs: i64 = secs_str.parse().ok()?;
    if secs <= 0 {
        return None;
    }
    let base_ns = i128::from(secs).checked_mul(1_000_000_000)?;
    let dt = OffsetDateTime::from_unix_timestamp_nanos(base_ns).ok()?;
    if !(1970..=2200).contains(&dt.year()) {
        return None;
    }
    let sub_ns: i128 = if frac_str.is_empty() {
        0
    } else {
        if !frac_str.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let digits: String = frac_str.chars().take(9).collect();
        let padded = format!("{digits:0<9}");
        padded.parse().ok()?
    };
    i64::try_from(base_ns.checked_add(sub_ns)?).ok()
}

fn render_slack_mrkdwn(
    raw: &str,
    users: &HashMap<String, SlackUser>,
    channel_names_by_id: &HashMap<String, String>,
) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(open) = rest.find('<') {
        out.push_str(&unescape_slack_entities(&rest[..open]));
        let after = &rest[open + 1..];
        let Some(close) = after.find('>') else {
            out.push('<');
            out.push_str(&unescape_slack_entities(after));
            return out.trim().to_string();
        };
        let token = &after[..close];
        if let Some(user_ref) = token.strip_prefix('@') {
            let (uid, fallback_label) = user_ref.split_once('|').unwrap_or((user_ref, ""));
            let label = users
                .get(uid)
                .map(|u| u.display.as_str())
                .or((!fallback_label.is_empty()).then_some(fallback_label))
                .unwrap_or(uid);
            out.push('@');
            out.push_str(label);
        } else if let Some(ch_ref) = token.strip_prefix('#') {
            let (cid, label) = ch_ref.split_once('|').unwrap_or((ch_ref, ""));
            let resolved = if !label.is_empty() {
                label
            } else {
                channel_names_by_id
                    .get(cid)
                    .map(String::as_str)
                    .unwrap_or(cid)
            };
            out.push('#');
            out.push_str(resolved);
        } else if let Some(special) = token.strip_prefix('!') {
            let (kind, label) = special.split_once('|').unwrap_or((special, ""));
            if !label.is_empty() {
                out.push_str(&unescape_slack_entities(label));
            } else {
                out.push('@');
                out.push_str(kind);
            }
        } else if let Some((target, label)) = token.split_once('|') {
            let clean_label = unescape_slack_entities(label);
            let clean_target = unescape_slack_entities(target);
            if clean_label.is_empty() || clean_label == clean_target {
                out.push_str(&clean_target);
            } else {
                out.push_str(&clean_label);
                out.push_str(" (");
                out.push_str(&clean_target);
                out.push(')');
            }
        } else {
            out.push_str(&unescape_slack_entities(token));
        }
        rest = &after[close + 1..];
    }
    out.push_str(&unescape_slack_entities(rest));
    out.trim().to_string()
}

fn unescape_slack_entities(s: &str) -> String {
    // Replace `&lt;` / `&gt;` BEFORE `&amp;` so `&amp;lt;` unescapes once to `&lt;`.
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}
