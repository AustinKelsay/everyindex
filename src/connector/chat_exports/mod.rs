//! Read-only portable chat & messaging export parsers (ADR 0036):
//! WhatsApp (`.txt`), Telegram Desktop (`result.json`), Slack workspace exports,
//! and Signal portable JSON/JSONL & decrypted SQLite exports.
//!
//! All four platforms emit UTC conversation-day text Items and bounded local media
//! attachments under wire-stable `SourceKind::AppleMessages` (`messages://<root>/export/...`).

mod signal;
mod slack;
mod telegram;
mod whatsapp;

use super::{
    ConnectorError, DocumentFormat, IcloudDriveConnector, LocalFolderConnector, MediaHints,
    Participant, ParticipantRole, is_pem_key_file,
    native::{self, Inventory},
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time, UtcOffset};

/// Maximum bytes read from any single export text/JSON/SQLite file (64 MiB).
pub(crate) const MAX_EXPORT_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum export files scanned in one Source sync.
pub(crate) const MAX_EXPORT_FILES: usize = 10_000;
/// Maximum total parsed messages in one Source sync.
pub(crate) const MAX_EXPORT_MESSAGES: usize = 500_000;
/// Maximum local media attachments indexed in one Source sync.
pub(crate) const MAX_EXPORT_ATTACHMENTS: usize = 50_000;
/// Maximum rendered text bytes per conversation-day Item (2 MiB).
pub(crate) const MAX_DAY_TEXT_BYTES: usize = 2 * 1024 * 1024;
/// Maximum bytes retained for any single message body (128 KiB).
pub(crate) const MAX_MESSAGE_BYTES: usize = 128 * 1024;
/// Maximum directory entries inspected per directory level.
pub(crate) const MAX_DIR_ENTRIES: usize = 10_000;

/// Supported portable chat export platforms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ChatPlatform {
    WhatsApp,
    Telegram,
    Slack,
    Signal,
}

impl ChatPlatform {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WhatsApp => "whatsapp",
            Self::Telegram => "telegram",
            Self::Slack => "slack",
            Self::Signal => "signal",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::WhatsApp => "WhatsApp",
            Self::Telegram => "Telegram",
            Self::Slack => "Slack",
            Self::Signal => "Signal",
        }
    }
}

/// Sanitize a single-line header field (chat title, sender name) by stripping control chars.
pub(crate) fn sanitize_field(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.chars() {
        if matches!(
            ch,
            '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{FEFF}'
        ) {
            continue;
        }
        if ch.is_control() || ch.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Truncate `s` to at most `max_bytes` on a UTF-8 char boundary.
fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut idx = max_bytes;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    &s[..idx]
}

/// Return true if `path` is a non-symlink, non-dataless regular file.
pub(crate) fn is_local_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| {
        !m.file_type().is_symlink()
            && m.is_file()
            && !IcloudDriveConnector::is_dataless_metadata(&m)
            && !IcloudDriveConnector::is_cloud_only_path(path)
    })
}

/// Read a bounded regular file without following symlinks or blocking on FIFOs/devices.
/// Rejects cloud-only (`SF_DATALESS`) stubs and files exceeding `max_bytes`, and treats
/// concurrent disappearance / symlink swap as `Ok(None)`.
pub(crate) fn read_bounded_export_file(
    path: &Path,
    max_bytes: u64,
) -> Result<Option<Vec<u8>>, ConnectorError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(ConnectorError::Io(e)),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Ok(None);
    }
    if IcloudDriveConnector::is_dataless_metadata(&meta)
        || IcloudDriveConnector::is_cloud_only_path(path)
    {
        return Ok(None);
    }
    if meta.len() > max_bytes {
        return Ok(None);
    }
    let Some(file) = open_regular_readonly_opt(path)? else {
        return Ok(None);
    };
    let fmeta = file.metadata().map_err(ConnectorError::Io)?;
    if !fmeta.is_file()
        || IcloudDriveConnector::is_dataless_metadata(&fmeta)
        || fmeta.len() > max_bytes
    {
        return Ok(None);
    }
    let mut buf = Vec::new();
    file.take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(ConnectorError::Io)?;
    if buf.len() as u64 > max_bytes {
        return Ok(None);
    }
    Ok(Some(buf))
}

/// Read a bounded prefix of a regular file for lightweight format sniffing.
pub(crate) fn read_file_prefix(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    if !is_local_regular_file(path) {
        return None;
    }
    let file = open_regular_readonly_opt(path).ok()??;
    let fmeta = file.metadata().ok()?;
    if !fmeta.is_file() || IcloudDriveConnector::is_dataless_metadata(&fmeta) {
        return None;
    }
    let mut buf = Vec::new();
    file.take(max_bytes).read_to_end(&mut buf).ok()?;
    Some(buf)
}

#[cfg(unix)]
fn open_regular_readonly_opt(path: &Path) -> Result<Option<File>, ConnectorError> {
    use std::os::unix::fs::OpenOptionsExt;
    match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => Ok(Some(f)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e)
            if matches!(
                e.raw_os_error(),
                Some(libc::ELOOP | libc::EISDIR | libc::ENXIO)
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(ConnectorError::Io(e)),
    }
}

#[cfg(not(unix))]
fn open_regular_readonly_opt(path: &Path) -> Result<Option<File>, ConnectorError> {
    match File::open(path) {
        Ok(f) => Ok(Some(f)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(ConnectorError::Io(e)),
    }
}

/// Parse an ISO-8601 / RFC 3339 or `YYYY-MM-DD[T ]HH:MM[:SS][.fff][Z|±HH[:MM]]` timestamp
/// into UTC nanoseconds, preserving timezone offsets and enforcing `1970..=2200`.
pub(crate) fn parse_iso_timestamp_ns(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if let Ok(dt) = OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339) {
        if !(1970..=2200).contains(&dt.year()) {
            return None;
        }
        return i64::try_from(dt.unix_timestamp_nanos()).ok();
    }
    let (date_part, rest) = s.split_once('T').or_else(|| s.split_once(' '))?;
    let mut d_parts = date_part.split('-');
    let year: i32 = d_parts.next()?.parse().ok()?;
    let month_num: u8 = d_parts.next()?.parse().ok()?;
    let day_num: u8 = d_parts.next()?.parse().ok()?;
    if d_parts.next().is_some() || !(1970..=2200).contains(&year) {
        return None;
    }
    let month = Month::try_from(month_num).ok()?;
    let date = Date::from_calendar_date(year, month, day_num).ok()?;

    // Split optional timezone suffix (`Z`, `z`, `+HH:MM`, `+HHMM`, `-HH:MM`, `-HHMM`, `+HH`).
    let rest = rest.trim();
    let (time_clean, offset) = if let Some(t) = rest.strip_suffix(['Z', 'z']) {
        (t.trim_end(), UtcOffset::UTC)
    } else if let Some(tz_idx) = rest.rfind(['+', '-']) {
        let t = rest[..tz_idx].trim_end();
        let tz = &rest[tz_idx..];
        (t, parse_utc_offset(tz)?)
    } else {
        (rest, UtcOffset::UTC)
    };

    let (hms, frac) = time_clean
        .split_once('.')
        .map_or((time_clean, ""), |(a, b)| (a, b));
    let mut t_parts = hms.split(':');
    let hour: u8 = t_parts.next()?.parse().ok()?;
    let minute: u8 = t_parts.next()?.parse().ok()?;
    let second: u8 = t_parts.next().map_or(Some(0), |v| v.parse().ok())?;
    if t_parts.next().is_some() {
        return None;
    }
    let nanos: u32 = if frac.is_empty() {
        0
    } else {
        if !frac.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let digits: String = frac.chars().take(9).collect();
        let padded = format!("{digits:0<9}");
        padded.parse().ok()?
    };
    let time = Time::from_hms_nano(hour, minute, second, nanos).ok()?;
    let dt = PrimitiveDateTime::new(date, time).assume_offset(offset);
    if !(1970..=2200).contains(&dt.year()) {
        return None;
    }
    i64::try_from(dt.unix_timestamp_nanos()).ok()
}

fn parse_utc_offset(tz: &str) -> Option<UtcOffset> {
    let sign: i8 = match tz.as_bytes().first()? {
        b'+' => 1,
        b'-' => -1,
        _ => return None,
    };
    let digits = &tz[1..];
    let (h, m): (i8, i8) = if let Some((hs, ms)) = digits.split_once(':') {
        if hs.len() != 2 || ms.len() != 2 {
            return None;
        }
        (hs.parse().ok()?, ms.parse().ok()?)
    } else if digits.len() == 4 {
        (digits[..2].parse().ok()?, digits[2..].parse().ok()?)
    } else if digits.len() == 2 {
        (digits.parse().ok()?, 0)
    } else {
        return None;
    };
    if !(0..=23).contains(&h) || !(0..=59).contains(&m) {
        return None;
    }
    UtcOffset::from_hms(sign * h, sign * m, 0).ok()
}

/// Convert Unix seconds or milliseconds into UTC nanoseconds (1970..=2200).
pub(crate) fn unix_secs_or_millis_to_ns(val: i64) -> Option<i64> {
    if val <= 0 {
        return None;
    }
    let ns: i128 = if val >= 1_000_000_000_000 {
        // Milliseconds (13+ digits, e.g. 1700000000000)
        i128::from(val).checked_mul(1_000_000)?
    } else {
        // Seconds (<= 11 digits, e.g. 1700000000)
        i128::from(val).checked_mul(1_000_000_000)?
    };
    let dt = OffsetDateTime::from_unix_timestamp_nanos(ns).ok()?;
    if !(1970..=2200).contains(&dt.year()) {
        return None;
    }
    i64::try_from(ns).ok()
}

/// Normalized sender metadata for an exported chat message.
#[derive(Debug, Clone)]
pub(crate) struct SenderInfo {
    pub display: String,
    pub handle: Option<String>,
    pub is_self: bool,
}

impl SenderInfo {
    pub fn named(name: impl Into<String>) -> Self {
        let display = sanitize_field(&name.into());
        let display = if display.is_empty() {
            "Unknown".to_string()
        } else {
            display
        };
        Self {
            display,
            handle: None,
            is_self: false,
        }
    }

    pub fn with_handle(mut self, handle: impl Into<String>) -> Self {
        let h = sanitize_field(&handle.into());
        if !h.is_empty() {
            self.handle = Some(h);
        }
        self
    }

    pub fn self_sender(display: Option<String>) -> Self {
        let display = display
            .map(|s| sanitize_field(&s))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Me".to_string());
        Self {
            display,
            handle: None,
            is_self: true,
        }
    }

    pub fn to_participants(&self) -> Vec<Participant> {
        let mut out = Vec::new();
        if self.is_self {
            let disp = (self.display != "Me").then(|| self.display.clone());
            out.push(Participant::new(ParticipantRole::SelfSender, "me", disp));
            if let Some(ref h) = self.handle {
                out.push(Participant::new(
                    ParticipantRole::Sender,
                    h,
                    Some(self.display.clone()),
                ));
            }
        } else {
            let primary_handle = self.handle.as_deref().unwrap_or(&self.display);
            out.push(Participant::new(
                ParticipantRole::Sender,
                primary_handle,
                Some(self.display.clone()),
            ));
            if let Some(ref h) = self.handle
                && !h.eq_ignore_ascii_case(&self.display)
            {
                out.push(Participant::new(
                    ParticipantRole::Sender,
                    &self.display,
                    Some(self.display.clone()),
                ));
            }
        }
        out
    }
}

#[derive(Default)]
struct ChatDay {
    labels: BTreeSet<String>,
    authors: HashSet<Participant>,
    lines: Vec<(i64, usize, String)>,
    approx_bytes: usize,
    truncated: bool,
}

struct ChatMeta {
    name: String,
    members: HashSet<Participant>,
    member_labels: BTreeSet<String>,
}

/// Accumulates messages and attachments across one or more detected chat exports,
/// enforcing global file/message/attachment/text caps and emitting a single `Inventory`.
pub(in crate::connector) struct ExportBuilder {
    root: PathBuf,
    prefix: String,
    include_text: bool,
    files_seen: usize,
    messages_seen: usize,
    attachments_seen: usize,
    chats: HashMap<(ChatPlatform, String), ChatMeta>,
    days: BTreeMap<(ChatPlatform, String, Date), ChatDay>,
    seen_attachments: HashSet<String>,
    inventory: Inventory,
    detected_any: bool,
}

impl ExportBuilder {
    pub fn new(root: &Path, prefix: String, include_text: bool) -> Self {
        Self {
            root: root.to_path_buf(),
            prefix,
            include_text,
            files_seen: 0,
            messages_seen: 0,
            attachments_seen: 0,
            chats: HashMap::new(),
            days: BTreeMap::new(),
            seen_attachments: HashSet::new(),
            inventory: Inventory::under(root),
            detected_any: false,
        }
    }

    pub fn include_text(&self) -> bool {
        self.include_text
    }

    pub fn mark_detected(&mut self) {
        self.detected_any = true;
    }

    pub fn detected_any(&self) -> bool {
        self.detected_any
    }

    pub fn has_message_budget(&self) -> bool {
        self.messages_seen < MAX_EXPORT_MESSAGES
    }

    pub fn remaining_message_budget(&self) -> usize {
        MAX_EXPORT_MESSAGES.saturating_sub(self.messages_seen)
    }

    pub fn has_attachment_budget(&self) -> bool {
        self.attachments_seen < MAX_EXPORT_ATTACHMENTS
    }

    pub fn consume_file_budget(&mut self) -> bool {
        if self.files_seen >= MAX_EXPORT_FILES {
            return false;
        }
        self.files_seen += 1;
        true
    }

    /// Stable relative path key from `self.root` so combined export folders never collide on chat slugs.
    pub fn root_rel_key(&self, path: &Path) -> String {
        path.strip_prefix(&self.root)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| path.to_string_lossy().into_owned())
    }

    pub fn register_chat(
        &mut self,
        platform: ChatPlatform,
        chat_key: &str,
        chat_name: &str,
        members: Vec<(String, Option<String>)>,
    ) -> String {
        let slug = chat_slug(platform, chat_key);
        let clean_name = sanitize_field(chat_name);
        let clean_name = if clean_name.is_empty() {
            "Untitled".to_string()
        } else {
            clean_name
        };
        let entry = self
            .chats
            .entry((platform, slug.clone()))
            .or_insert_with(|| ChatMeta {
                name: clean_name.clone(),
                members: HashSet::new(),
                member_labels: BTreeSet::new(),
            });
        for (handle, display) in members {
            let h = sanitize_field(&handle);
            let d = display
                .map(|s| sanitize_field(&s))
                .filter(|s| !s.is_empty());
            if let Some(ref label) = d {
                entry.member_labels.insert(label.clone());
            } else if !h.is_empty() {
                entry.member_labels.insert(h.clone());
            }
            if !h.is_empty() {
                entry
                    .members
                    .insert(Participant::new(ParticipantRole::Member, &h, d));
            }
        }
        slug
    }

    pub fn push_message(
        &mut self,
        platform: ChatPlatform,
        chat_slug: &str,
        timestamp_ns: i64,
        sender: &SenderInfo,
        body: &str,
    ) {
        if !self.include_text || self.messages_seen >= MAX_EXPORT_MESSAGES {
            return;
        }
        let body = body.trim();
        if body.is_empty() {
            return;
        }
        let Ok(dt) = OffsetDateTime::from_unix_timestamp_nanos(timestamp_ns.into()) else {
            return;
        };
        self.messages_seen += 1;
        let seq = self.messages_seen;
        let day = self
            .days
            .entry((platform, chat_slug.to_string(), dt.date()))
            .or_default();
        day.labels.insert(sender.display.clone());
        for p in sender.to_participants() {
            day.authors.insert(p);
        }
        if day.truncated {
            return;
        }
        let bounded_body = truncate_utf8(body, MAX_MESSAGE_BYTES);
        let line = format!(
            "[{:02}:{:02}] {}: {bounded_body}",
            dt.hour(),
            dt.minute(),
            sender.display
        );
        if day.approx_bytes.saturating_add(line.len() + 1) > MAX_DAY_TEXT_BYTES {
            day.truncated = true;
            return;
        }
        day.approx_bytes += line.len() + 1;
        day.lines.push((timestamp_ns, seq, line));
    }

    /// Resolve and register a local attachment inside `base_dir` (which must itself be inside `self.root`).
    /// Returns `Ok(true)` if an attachment was registered (or already seen), `Ok(false)` if skipped.
    ///
    /// Single-file roots pass `base_dir = None` so registering a standalone file never reads
    /// unrelated sibling files outside the registered root.
    pub fn push_attachment(
        &mut self,
        platform: ChatPlatform,
        chat_slug: &str,
        base_dir: Option<&Path>,
        rel_attachment: &str,
        timestamp_ns: Option<i64>,
        sender: &SenderInfo,
    ) -> Result<bool, ConnectorError> {
        let Some(base_dir) = base_dir else {
            return Ok(false);
        };
        if !self.has_attachment_budget() {
            return Ok(false);
        }
        let mut rel_clean = rel_attachment.trim().replace('\\', "/");
        while let Some(stripped) = rel_clean.strip_prefix("./") {
            rel_clean = stripped.to_string();
        }
        if rel_clean.is_empty() || rel_clean.starts_with('/') {
            return Ok(false);
        }
        let rel_path = Path::new(&rel_clean);
        let Some(kind) = native::media_kind(rel_path) else {
            return Ok(false);
        };
        let Some(full_path) = native::local_path(base_dir, rel_path)? else {
            return Ok(false);
        };
        let Ok(rel_from_root) = full_path.strip_prefix(&self.root) else {
            return Ok(false);
        };
        if native::local_path(&self.root, rel_from_root)?.is_none() {
            return Ok(false);
        }
        if DocumentFormat::from_path(&full_path) == Some(DocumentFormat::Keynote)
            && is_pem_key_file(&full_path)
        {
            return Ok(false);
        }
        let att_hash = &LocalFolderConnector::hash_str(&rel_from_root.to_string_lossy())[..24];
        let locator = format!(
            "{}/export-attachment/{}/{chat_slug}/{att_hash}",
            self.prefix,
            platform.as_str()
        );
        if !self.seen_attachments.insert(locator.clone()) {
            return Ok(true);
        }
        self.attachments_seen += 1;
        let chat_name = self
            .chats
            .get(&(platform, chat_slug.to_string()))
            .map_or("Untitled", |c| c.name.as_str())
            .to_string();
        let file_name = full_path
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .unwrap_or_else(|| "attachment".to_string());
        let date_segment = timestamp_ns
            .and_then(|ns| OffsetDateTime::from_unix_timestamp_nanos(ns.into()).ok())
            .map(|dt| dt.date().to_string())
            .unwrap_or_else(|| "undated".to_string());
        if self.include_text {
            let mut people: HashSet<Participant> = sender.to_participants().into_iter().collect();
            if let Some(meta) = self.chats.get(&(platform, chat_slug.to_string())) {
                people.extend(meta.members.iter().cloned());
            }
            self.inventory
                .people
                .insert(locator.clone(), people.into_iter().collect());
        }
        self.inventory.local(
            locator,
            format!(
                "{}/{}/{date_segment}/{file_name}",
                platform.as_str(),
                native::component(&chat_name)
            ),
            full_path,
            kind,
            MediaHints {
                captured_at_ns: timestamp_ns,
                ..Default::default()
            },
            Some(format!(
                "Platform: {}\nChat: {chat_name}\nSender: {}\nDate: {}",
                platform.display_name(),
                sender.display,
                native::date(timestamp_ns)
            )),
        )?;
        Ok(true)
    }

    pub(in crate::connector) fn finish(mut self) -> Inventory {
        for ((platform, chat_slug, date), mut day) in self.days {
            day.lines
                .sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
            let latest = day.lines.last().map(|l| l.0);
            let meta = self.chats.get(&(platform, chat_slug.clone()));
            let chat_name = meta.map_or("Untitled", |m| m.name.as_str());
            if let Some(m) = meta {
                day.labels.extend(m.member_labels.iter().cloned());
            }
            let participants = day
                .labels
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ");
            let mut text = format!(
                "Platform: {}\nChat: {chat_name}\nParticipants: {participants}\nDate: {date} UTC\n\n",
                platform.display_name()
            );
            let mut hit_cap = day.truncated;
            for (_, _, line) in day.lines {
                if text.len() + line.len() + 1 > MAX_DAY_TEXT_BYTES {
                    hit_cap = true;
                    break;
                }
                text.push_str(&line);
                text.push('\n');
            }
            if hit_cap && MAX_DAY_TEXT_BYTES.saturating_sub(text.len()) > 16 {
                text.push_str("[truncated]\n");
            }
            let locator = format!(
                "{}/export/{}/{chat_slug}/{date}",
                self.prefix,
                platform.as_str()
            );
            let mut people = day.authors;
            if let Some(m) = meta {
                people.extend(m.members.iter().cloned());
            }
            self.inventory
                .people
                .insert(locator.clone(), people.into_iter().collect());
            self.inventory.text(
                locator,
                format!(
                    "{}/{}/{date}.txt",
                    platform.as_str(),
                    native::component(chat_name)
                ),
                text,
                latest,
                None,
            );
        }
        self.inventory
    }
}

fn chat_slug(platform: ChatPlatform, chat_key: &str) -> String {
    let key = format!("{}:{chat_key}", platform.as_str());
    LocalFolderConnector::hash_str(&key)[..16].to_string()
}

/// Check whether `root` matches one specific portable chat export platform.
pub fn matches_platform_root(platform: ChatPlatform, root: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return false;
    }
    if meta.is_file() {
        return match platform {
            ChatPlatform::WhatsApp => whatsapp::is_whatsapp_file(root),
            ChatPlatform::Telegram => telegram::is_telegram_file(root),
            ChatPlatform::Slack => false,
            ChatPlatform::Signal => signal::is_signal_file(root),
        };
    }
    if !meta.is_dir() {
        return false;
    }
    let direct = |dir: &Path| match platform {
        ChatPlatform::WhatsApp => whatsapp::is_whatsapp_dir_direct(dir),
        ChatPlatform::Telegram => telegram::is_telegram_dir(dir),
        ChatPlatform::Slack => slack::is_slack_dir(dir),
        ChatPlatform::Signal => signal::is_signal_dir_direct(dir),
    };
    if direct(root) {
        return true;
    }
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten().take(128) {
            let p = entry.path();
            if let Ok(m) = fs::symlink_metadata(&p)
                && !m.file_type().is_symlink()
                && m.is_dir()
                && direct(&p)
            {
                return true;
            }
        }
    }
    false
}

/// Detect whether `root` is a supported portable chat export (or directory containing exports).
/// Used at `eidx source add` / `eidx setup` validation time and during `AppleMessagesConnector::inventory`.
pub fn is_chat_export_root(root: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return false;
    }
    if meta.is_file() {
        return telegram::is_telegram_file(root)
            || signal::is_signal_file(root)
            || whatsapp::is_whatsapp_file(root);
    }
    if meta.is_dir() {
        if telegram::is_telegram_dir(root)
            || slack::is_slack_dir(root)
            || signal::is_signal_dir_direct(root)
            || whatsapp::is_whatsapp_dir_direct(root)
        {
            return true;
        }
        // Check 1 level of non-symlink child directories for combined export folders.
        if let Ok(entries) = fs::read_dir(root) {
            for entry in entries.flatten().take(128) {
                let p = entry.path();
                if let Ok(m) = fs::symlink_metadata(&p)
                    && !m.file_type().is_symlink()
                    && m.is_dir()
                    && (telegram::is_telegram_dir(&p)
                        || slack::is_slack_dir(&p)
                        || signal::is_signal_dir_direct(&p)
                        || whatsapp::is_whatsapp_dir_direct(&p))
                {
                    return true;
                }
            }
        }
    }
    false
}

/// Scan `root` as a portable chat export (WhatsApp, Telegram, Slack, Signal, or combined folder).
pub(in crate::connector) fn load_inventory(
    root: &Path,
    prefix: String,
    include_text: bool,
) -> Result<Inventory, ConnectorError> {
    let meta = fs::symlink_metadata(root).map_err(ConnectorError::Io)?;
    if meta.file_type().is_symlink() {
        return Err(ConnectorError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing to follow symlinked chat export root",
        )));
    }
    let mut builder = ExportBuilder::new(root, prefix, include_text);

    if meta.is_file() {
        // Least-privilege root confinement: single-file roots never read sibling files.
        if telegram::is_telegram_file(root) {
            telegram::scan_file(root, None, &mut builder)?;
        } else if signal::is_signal_file(root) {
            signal::scan_file(root, None, &mut builder)?;
        } else if whatsapp::is_whatsapp_file(root) {
            whatsapp::scan_file(root, None, &mut builder)?;
        }
    } else if meta.is_dir() {
        scan_directory(root, &mut builder, true)?;
    }

    if !builder.detected_any() {
        return Err(ConnectorError::Database(format!(
            "no Apple Messages chat.db or supported chat export (WhatsApp, Telegram, Slack, Signal) found at {}",
            root.display()
        )));
    }

    Ok(builder.finish())
}

fn scan_directory(
    dir: &Path,
    builder: &mut ExportBuilder,
    recurse_children: bool,
) -> Result<(), ConnectorError> {
    let mut claimed: HashSet<PathBuf> = HashSet::new();

    if telegram::is_telegram_dir(dir) {
        let result_json = dir.join("result.json");
        claimed.insert(result_json);
        telegram::scan_dir(dir, builder)?;
    }
    let is_slack = slack::is_slack_dir(dir);
    if is_slack {
        for meta_file in slack::METADATA_FILES {
            claimed.insert(dir.join(meta_file));
        }
        for day in slack::daily_json_files(dir) {
            claimed.insert(day);
        }
        slack::scan_dir(dir, builder)?;
    }
    if signal::is_signal_dir_direct(dir) {
        signal::scan_dir_direct(dir, &claimed, builder)?;
    }
    if whatsapp::is_whatsapp_dir_direct(dir) {
        whatsapp::scan_dir_direct(dir, builder)?;
    }
    // Recurse 1 level into non-symlink child directories for combined export folders,
    // except inside a Slack workspace root (whose subdirs are channels already scanned above).
    if recurse_children && !is_slack {
        let mut children: Vec<PathBuf> = fs::read_dir(dir)
            .map_err(ConnectorError::Io)?
            .take(MAX_DIR_ENTRIES)
            .filter_map(Result::ok)
            .map(|e| e.path())
            .collect();
        children.sort();
        for child in children {
            let Ok(m) = fs::symlink_metadata(&child) else {
                continue;
            };
            if m.file_type().is_symlink() {
                continue;
            }
            if m.is_dir() {
                scan_directory(&child, builder, false)?;
            }
        }
    }
    Ok(())
}
