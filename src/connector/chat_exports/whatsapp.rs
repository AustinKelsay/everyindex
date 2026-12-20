//! WhatsApp exported chat parser (`.txt` exports from iOS and Android).
//!
//! Supports:
//! - iOS bracketed format: `[MM/DD/YY, HH:MM:SS] Sender: message` (24h or AM/PM / a.m./p.m.)
//! - Android dash format: `MM/DD/YY, HH:MM - Sender: message` (24h or AM/PM / a.m./p.m.)
//! - ISO/YMD dates (`YYYY-MM-DD`, `YYYY/MM/DD`, `YYYY.MM.DD`), dot-separated European DMY
//!   (`31.12.24`), and majority-based `MDY`/`DMY` date-order inference
//! - Unicode directional marks (`\u{200E}`, `\u{200F}`, `\u{202F}`, BOM)
//! - Multiline continuations (including empty first line) and local attachment markers
//!   (`<attached: file>`, `file (file attached)`) anywhere in the message

use super::{
    ChatPlatform, ExportBuilder, MAX_DIR_ENTRIES, MAX_EXPORT_FILE_BYTES, SenderInfo,
    is_local_regular_file, read_bounded_export_file, read_file_prefix, sanitize_field,
};
use crate::connector::ConnectorError;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use time::{Date, Month, PrimitiveDateTime, Time};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DateOrder {
    Mdy,
    Dmy,
}

#[derive(Debug)]
struct ParsedDateTime {
    date_nums: (u32, u32, u32),
    is_ymd: bool,
    dot_sep: bool,
    hour: u8,
    minute: u8,
    second: u8,
}

#[derive(Debug)]
struct RawHeader<'a> {
    dt: ParsedDateTime,
    rest: &'a str,
}

pub(super) fn is_whatsapp_file(path: &Path) -> bool {
    if !path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
    {
        return false;
    }
    let Some(prefix) = read_file_prefix(path, 16 * 1024) else {
        return false;
    };
    let text = String::from_utf8_lossy(&prefix);
    // Require at least one valid timestamped `Sender: ...` message (not just generic log lines).
    text.lines()
        .take(64)
        .filter_map(parse_header_line)
        .any(|hdr| split_sender_body(hdr.rest).is_some())
}

pub(super) fn is_whatsapp_dir_direct(dir: &Path) -> bool {
    direct_whatsapp_files(dir).next().is_some()
}

pub(super) fn scan_dir_direct(
    dir: &Path,
    builder: &mut ExportBuilder,
) -> Result<(), ConnectorError> {
    let mut files: Vec<PathBuf> = direct_whatsapp_files(dir).collect();
    files.sort();
    for path in files {
        scan_file(&path, Some(dir), builder)?;
    }
    Ok(())
}

fn direct_whatsapp_files(dir: &Path) -> impl Iterator<Item = PathBuf> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .take(MAX_DIR_ENTRIES)
        .flatten()
        .map(|e| e.path())
        .filter(|p| is_local_regular_file(p) && is_whatsapp_file(p))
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
    let text = String::from_utf8_lossy(&bytes);
    let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);

    // Pass 1: infer date order (majority vote + dot-separated European DMY default) and confirm
    // at least one genuine `Sender: ...` message exists.
    let mut first_gt_12 = 0usize;
    let mut second_gt_12 = 0usize;
    let mut dot_dates = 0usize;
    let mut non_ymd_dates = 0usize;
    let mut sender_msg_count = 0usize;
    for line in text.lines() {
        if let Some(hdr) = parse_header_line(line) {
            if split_sender_body(hdr.rest).is_some() {
                sender_msg_count += 1;
            }
            if !hdr.dt.is_ymd {
                non_ymd_dates += 1;
                if hdr.dt.dot_sep {
                    dot_dates += 1;
                }
                if hdr.dt.date_nums.0 > 12 {
                    first_gt_12 += 1;
                }
                if hdr.dt.date_nums.1 > 12 {
                    second_gt_12 += 1;
                }
            }
        }
    }
    if sender_msg_count == 0 {
        return Ok(());
    }
    let order = if first_gt_12 > second_gt_12 {
        DateOrder::Dmy
    } else if second_gt_12 > first_gt_12 {
        DateOrder::Mdy
    } else if non_ymd_dates > 0 && dot_dates * 2 >= non_ymd_dates {
        // Dot-separated dates (e.g. `05.03.24`) are European DMY by convention.
        DateOrder::Dmy
    } else {
        DateOrder::Mdy
    };

    builder.mark_detected();
    let chat_name = infer_chat_name(
        path,
        attachment_base.unwrap_or_else(|| path.parent().unwrap_or(path)),
    );
    let chat_key = builder.root_rel_key(path);
    let slug = builder.register_chat(ChatPlatform::WhatsApp, &chat_key, &chat_name, Vec::new());

    // Pass 2: stream messages directly into `ExportBuilder` (never buffering all messages in RAM).
    let mut member_names: BTreeSet<String> = BTreeSet::new();
    let mut current: Option<(i64, SenderInfo, String)> = None;

    let flush = |msg: (i64, SenderInfo, String),
                 builder: &mut ExportBuilder|
     -> Result<(), ConnectorError> {
        let (ts_ns, sender, body) = msg;
        for att_name in extract_attachment_filenames(&body) {
            builder.push_attachment(
                ChatPlatform::WhatsApp,
                &slug,
                attachment_base,
                att_name,
                Some(ts_ns),
                &sender,
            )?;
        }
        builder.push_message(ChatPlatform::WhatsApp, &slug, ts_ns, &sender, &body);
        Ok(())
    };

    for raw_line in text.lines() {
        if let Some(hdr) = parse_header_line(raw_line) {
            if let Some(msg) = current.take() {
                flush(msg, builder)?;
            }
            if builder.include_text() && !builder.has_message_budget() {
                break;
            }
            if !builder.include_text() && !builder.has_attachment_budget() {
                break;
            }
            let Some(ts_ns) = resolve_timestamp(&hdr, order) else {
                continue;
            };
            let Some((raw_sender, raw_body)) = split_sender_body(hdr.rest) else {
                continue;
            };
            let sender = SenderInfo::named(raw_sender);
            member_names.insert(sender.display.clone());
            current = Some((ts_ns, sender, clean_whatsapp_text(raw_body)));
        } else if let Some((_, _, ref mut body)) = current {
            let cont = clean_whatsapp_text(raw_line);
            if !cont.is_empty() && body.len() < super::MAX_MESSAGE_BYTES {
                if !body.is_empty() {
                    body.push('\n');
                }
                body.push_str(&cont);
            }
        }
    }
    if let Some(msg) = current.take() {
        flush(msg, builder)?;
    }

    if !member_names.is_empty() {
        let members: Vec<(String, Option<String>)> = member_names
            .into_iter()
            .map(|n| (n.clone(), Some(n)))
            .collect();
        builder.register_chat(ChatPlatform::WhatsApp, &chat_key, &chat_name, members);
    }
    Ok(())
}

fn infer_chat_name(path: &Path, base_dir: &Path) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    let candidate = if stem.eq_ignore_ascii_case("_chat") || stem.is_empty() {
        base_dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("WhatsApp Chat")
    } else {
        stem
    };
    let stripped = candidate
        .strip_prefix("WhatsApp Chat with ")
        .or_else(|| candidate.strip_prefix("WhatsApp Chat - "))
        .or_else(|| candidate.strip_prefix("WhatsApp Chat "))
        .unwrap_or(candidate);
    let clean = sanitize_field(stripped);
    if clean.is_empty() {
        "WhatsApp Chat".to_string()
    } else {
        clean
    }
}

fn strip_bidi_and_bom(s: &str) -> &str {
    s.trim_start_matches(|c: char| {
        matches!(
            c,
            '\u{FEFF}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | ' ' | '\t'
        )
    })
}

fn clean_whatsapp_text(s: &str) -> String {
    s.chars()
        .filter(|&c| {
            !matches!(
                c,
                '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{FEFF}'
            )
        })
        .collect::<String>()
        .trim()
        .to_string()
}

fn parse_header_line(raw: &str) -> Option<RawHeader<'_>> {
    let s = strip_bidi_and_bom(raw);
    if let Some(after_open) = s.strip_prefix('[') {
        // iOS format: `[DATE, TIME] REST`
        let close = after_open.find(']')?;
        if close > 44 {
            return None;
        }
        let dt_str = &after_open[..close];
        let rest = after_open[close + 1..].trim_start();
        let dt = parse_date_and_time(dt_str)?;
        return Some(RawHeader { dt, rest });
    }
    // Android format: `DATE, TIME - REST` or `DATE, TIME – REST`
    let (dt_str, rest) = s.split_once(" - ").or_else(|| s.split_once(" – "))?;
    if dt_str.len() > 44 {
        return None;
    }
    let dt = parse_date_and_time(dt_str)?;
    Some(RawHeader { dt, rest })
}

fn parse_date_and_time(raw: &str) -> Option<ParsedDateTime> {
    let cleaned = raw.replace(['\u{202F}', '\u{00A0}'], " ");
    let (date_part, time_part) = cleaned
        .split_once(',')
        .or_else(|| cleaned.split_once(' '))?;
    let (date_nums, is_ymd, dot_sep) = parse_date_triple(date_part.trim())?;
    let (hour, minute, second) = parse_time_hms(time_part.trim())?;
    Some(ParsedDateTime {
        date_nums,
        is_ymd,
        dot_sep,
        hour,
        minute,
        second,
    })
}

fn parse_date_triple(s: &str) -> Option<((u32, u32, u32), bool, bool)> {
    let sep = if s.contains('/') {
        '/'
    } else if s.contains('-') {
        '-'
    } else if s.contains('.') {
        '.'
    } else {
        return None;
    };
    let mut parts = s.split(sep);
    let a_str = parts.next()?;
    let b_str = parts.next()?;
    let c_str = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    let a: u32 = a_str.parse().ok()?;
    let b: u32 = b_str.parse().ok()?;
    let c: u32 = c_str.parse().ok()?;
    if a_str.len() == 4 {
        // YMD (`YYYY-MM-DD`, `YYYY/MM/DD`, `YYYY.MM.DD`)
        if !(1970..=2200).contains(&a) || !(1..=12).contains(&b) || !(1..=31).contains(&c) {
            return None;
        }
        return Some(((a, b, c), true, sep == '.'));
    }
    if !(1..=31).contains(&a) || !(1..=31).contains(&b) || c > 2200 {
        return None;
    }
    Some(((a, b, c), false, sep == '.'))
}

fn parse_time_hms(raw: &str) -> Option<(u8, u8, u8)> {
    // Normalize localized `a.m.` / `p.m.` (CA/UK/AU/ES) to `AM` / `PM`.
    let normalized = raw.trim().replace('.', "").to_ascii_uppercase();
    let (time_core, meridiem) = if let Some(t) = normalized.strip_suffix("AM") {
        (t.trim(), Some(false))
    } else if let Some(t) = normalized.strip_suffix("PM") {
        (t.trim(), Some(true))
    } else {
        (normalized.as_str(), None)
    };
    let mut parts = time_core.split(':');
    let mut hour: u8 = parts.next()?.parse().ok()?;
    let minute: u8 = parts.next()?.parse().ok()?;
    let second: u8 = parts.next().map_or(Some(0), |s| s.parse().ok())?;
    if parts.next().is_some() || minute > 59 || second > 59 {
        return None;
    }
    match meridiem {
        Some(false) => {
            if hour == 0 || hour > 12 {
                return None;
            }
            if hour == 12 {
                hour = 0;
            }
        }
        Some(true) => {
            if hour == 0 || hour > 12 {
                return None;
            }
            if hour < 12 {
                hour += 12;
            }
        }
        None => {
            if hour > 23 {
                return None;
            }
        }
    }
    Some((hour, minute, second))
}

fn resolve_timestamp(hdr: &RawHeader<'_>, order: DateOrder) -> Option<i64> {
    let dt = &hdr.dt;
    let (year, month_num, day_num) = if dt.is_ymd {
        (
            dt.date_nums.0 as i32,
            dt.date_nums.1 as u8,
            dt.date_nums.2 as u8,
        )
    } else {
        let raw_year = dt.date_nums.2;
        let year = if raw_year < 100 {
            if raw_year >= 70 {
                1900 + raw_year as i32
            } else {
                2000 + raw_year as i32
            }
        } else {
            raw_year as i32
        };
        if !(1970..=2200).contains(&year) {
            return None;
        }
        let (m, d) = match order {
            DateOrder::Mdy => (dt.date_nums.0, dt.date_nums.1),
            DateOrder::Dmy => (dt.date_nums.1, dt.date_nums.0),
        };
        if m > 12 || d > 31 {
            (year, d as u8, m as u8)
        } else {
            (year, m as u8, d as u8)
        }
    };
    if !(1970..=2200).contains(&year) {
        return None;
    }
    let month = Month::try_from(month_num).ok()?;
    let date = Date::from_calendar_date(year, month, day_num).ok()?;
    let time = Time::from_hms(dt.hour, dt.minute, dt.second).ok()?;
    let dt = PrimitiveDateTime::new(date, time).assume_utc();
    i64::try_from(dt.unix_timestamp_nanos()).ok()
}

fn split_sender_body(rest: &str) -> Option<(&str, &str)> {
    // Support both `Sender: message` and `Sender:` (multiline body starting on next line).
    let (sender, body) = if let Some((s, b)) = rest.split_once(": ") {
        (s, b)
    } else {
        let s = rest.strip_suffix(':')?;
        (s, "")
    };
    let sender = sender.trim();
    if sender.is_empty() || sender.len() > 120 {
        return None;
    }
    Some((sender, body))
}

fn extract_attachment_filenames(body: &str) -> Vec<&str> {
    let mut out = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim();
        // iOS: `<attached: 00000012-PHOTO-2024-12-31.jpg>`
        if let Some(inner) = trimmed
            .strip_prefix("<attached:")
            .and_then(|s| s.strip_suffix('>'))
        {
            let name = inner.trim();
            if !name.is_empty() {
                out.push(name);
            }
            continue;
        }
        // Android: `IMG-20241231-WA0001.jpg (file attached)`
        if let Some(prefix) = trimmed.strip_suffix(" (file attached)") {
            let name = prefix.trim();
            if !name.is_empty() {
                out.push(name);
            }
        }
    }
    out
}
