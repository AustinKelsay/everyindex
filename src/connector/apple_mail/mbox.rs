//! Bounded streaming Mbox reader for `.mbox` exports (Gmail Takeout, Apple Mail exports)
//! and Thunderbird extensionless mbox folders paired with `.msf` summary files.

use mailparse::{MailHeaderMap, ParsedMail};
use std::{
    borrow::Cow,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    path::Path,
};

/// Maximum single-message size read into memory (32 MiB). Prevents a corrupt or
/// adversarial multi-gigabyte file without `From ` separators from exhausting RAM.
pub const MAX_MESSAGE_BYTES: u64 = 32 * 1024 * 1024;

/// Maximum length of a `From ` envelope line inspected during sniffing or boundary checks.
const MAX_ENVELOPE_LINE_BYTES: usize = 2048;

/// Thunderbird `X-Mozilla-Status` bit indicating a deleted/expunged message waiting for compaction.
const MOZILLA_MSG_FLAG_EXPUNGED: u32 = 0x0008;

/// One raw message slice located inside an Mbox file.
pub(super) struct MboxMessage {
    /// Byte offset of the first byte of RFC 5322 headers (immediately after the `From ` line).
    pub offset: u64,
    /// Exact byte length of the raw message slice inside the Mbox file.
    pub len: u64,
    /// Raw RFC 5322 message bytes with body `>From ` lines unescaped.
    pub raw_bytes: Vec<u8>,
}

/// True iff `path` has a `.mbox` extension (case-insensitive).
pub fn is_mbox_path(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mbox"))
}

/// True iff `path` is an Mbox file candidate inside a walked directory:
/// - a regular `.mbox` file,
/// - an Apple Mail `.mbox/mbox` file, or
/// - a Thunderbird folder file (including dotted names such as `Archive.2025` or `comp.lang.rust`)
///   paired with a regular non-symlink sibling `<name>.msf` file.
pub(super) fn is_mbox_candidate(path: &Path) -> bool {
    if is_mbox_path(path) {
        return true;
    }
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if name.starts_with('.') {
        return false;
    }
    if name.eq_ignore_ascii_case("mbox")
        && path
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .is_some_and(|parent| {
                parent.len() >= 5
                    && parent.as_bytes()[parent.len() - 5..].eq_ignore_ascii_case(b".mbox")
            })
    {
        return true;
    }
    let excluded_ext = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("msf")
                || ext.eq_ignore_ascii_case("sbd")
                || ext.eq_ignore_ascii_case("eml")
                || ext.eq_ignore_ascii_case("emlx")
        });
    if !excluded_ext && let Some(parent) = path.parent() {
        let msf = parent.join(format!("{name}.msf"));
        if fs::symlink_metadata(&msf).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink()) {
            return true;
        }
    }
    false
}

/// True iff `line` (with or without trailing `\r\n` / `\n`) is an RFC 4155 / Thunderbird /
/// Gmail Takeout `From ` envelope separator line (including null-sender bounces `From  Mon ...`).
pub(super) fn is_mbox_from_line(line: &[u8]) -> bool {
    let trimmed = strip_line_ending(line);
    let Some(rest) = trimmed.strip_prefix(b"From ") else {
        return false;
    };
    let tail = if matches!(rest.first(), Some(b' ' | b'\t')) {
        rest.trim_ascii_start()
    } else {
        let Some(ws) = rest.iter().position(|&b| b == b' ' || b == b'\t') else {
            return false;
        };
        let sender = &rest[..ws];
        if sender.is_empty() || sender.ends_with(b":") {
            return false;
        }
        rest[ws..].trim_ascii_start()
    };
    if tail.len() < 16 {
        return false;
    }
    (starts_with_weekday_and_month(tail) && contains_hh_mm_ss(tail))
        || starts_with_iso_datetime(tail)
}

fn strip_line_ending(mut line: &[u8]) -> &[u8] {
    if let Some(stripped) = line.strip_suffix(b"\n") {
        line = stripped;
    }
    if let Some(stripped) = line.strip_suffix(b"\r") {
        line = stripped;
    }
    line
}

fn starts_with_weekday_and_month(tail: &[u8]) -> bool {
    if tail.len() < 8 {
        return false;
    }
    let weekday_ok = matches!(
        &tail[..3],
        b"Mon" | b"Tue" | b"Wed" | b"Thu" | b"Fri" | b"Sat" | b"Sun"
    );
    if !weekday_ok || tail[3] != b' ' {
        return false;
    }
    let after_wd = tail[4..].trim_ascii_start();
    if after_wd.len() < 4 {
        return false;
    }
    let month_ok = matches!(
        &after_wd[..3],
        b"Jan"
            | b"Feb"
            | b"Mar"
            | b"Apr"
            | b"May"
            | b"Jun"
            | b"Jul"
            | b"Aug"
            | b"Sep"
            | b"Oct"
            | b"Nov"
            | b"Dec"
    );
    month_ok && after_wd[3] == b' '
}

fn starts_with_iso_datetime(tail: &[u8]) -> bool {
    if tail.len() < 19 {
        return false;
    }
    let b = tail;
    (b.starts_with(b"19") || b.starts_with(b"20"))
        && b[2].is_ascii_digit()
        && b[3].is_ascii_digit()
        && b[4] == b'-'
        && b[5].is_ascii_digit()
        && b[6].is_ascii_digit()
        && b[7] == b'-'
        && b[8].is_ascii_digit()
        && b[9].is_ascii_digit()
        && matches!(b[10], b'T' | b' ')
        && is_hh_mm_ss(&b[11..19])
}

fn is_hh_mm_ss(s: &[u8]) -> bool {
    if s.len() < 8 {
        return false;
    }
    if !(s[0].is_ascii_digit()
        && s[1].is_ascii_digit()
        && s[2] == b':'
        && s[3].is_ascii_digit()
        && s[4].is_ascii_digit()
        && s[5] == b':'
        && s[6].is_ascii_digit()
        && s[7].is_ascii_digit())
    {
        return false;
    }
    let hour = (s[0] - b'0') * 10 + (s[1] - b'0');
    let min = (s[3] - b'0') * 10 + (s[4] - b'0');
    let sec = (s[6] - b'0') * 10 + (s[7] - b'0');
    hour <= 23 && min <= 59 && sec <= 60
}

fn contains_hh_mm_ss(tail: &[u8]) -> bool {
    for (idx, window) in tail.windows(8).enumerate() {
        let prev_ok = idx == 0 || matches!(tail[idx - 1], b' ' | b'\t' | b'T');
        let next_ok = idx + 8 == tail.len()
            || matches!(tail[idx + 8], b' ' | b'\t' | b'.' | b'Z' | b'+' | b'-');
        if prev_ok && next_ok && is_hh_mm_ss(window) {
            return true;
        }
    }
    false
}

/// True iff the Thunderbird `X-Mozilla-Status` header marks this message as deleted/expunged.
pub(super) fn is_mozilla_expunged(mail: &ParsedMail<'_>) -> bool {
    mail.headers
        .get_first_value("X-Mozilla-Status")
        .and_then(|val| u32::from_str_radix(val.trim(), 16).ok())
        .is_some_and(|flags| (flags & MOZILLA_MSG_FLAG_EXPUNGED) != 0)
}

/// Unescapes `>From ` (and mboxrd `>>From ` -> `>From `) lines strictly in the message body
/// (after the first blank line header separator), leaving outer headers untouched for
/// strict RFC 5322 `Message-ID` provenance.
pub(super) fn unescape_mbox_from(raw: &[u8]) -> Cow<'_, [u8]> {
    let Some(body_start) = find_body_start(raw) else {
        return Cow::Borrowed(raw);
    };
    let body = &raw[body_start..];
    if !body_needs_unescape(body) {
        return Cow::Borrowed(raw);
    }
    let mut out = Vec::with_capacity(raw.len());
    out.extend_from_slice(&raw[..body_start]);
    let mut pos = 0;
    while pos < body.len() {
        let end = match body[pos..].iter().position(|&b| b == b'\n') {
            Some(rel) => pos + rel + 1,
            None => body.len(),
        };
        let line = &body[pos..end];
        if is_escaped_from_line(line) {
            out.extend_from_slice(&line[1..]);
        } else {
            out.extend_from_slice(line);
        }
        pos = end;
    }
    Cow::Owned(out)
}

fn find_body_start(raw: &[u8]) -> Option<usize> {
    if raw.starts_with(b"\r\n") {
        return Some(2);
    }
    if raw.starts_with(b"\n") {
        return Some(1);
    }
    let mut pos = 0;
    while pos < raw.len() {
        let rel = raw[pos..].iter().position(|&b| b == b'\n')?;
        let next = pos + rel + 1;
        if raw[next..].starts_with(b"\r\n") {
            return Some(next + 2);
        }
        if raw[next..].starts_with(b"\n") {
            return Some(next + 1);
        }
        pos = next;
    }
    None
}

fn is_escaped_from_line(line: &[u8]) -> bool {
    let gt_count = line.iter().take_while(|&&b| b == b'>').count();
    gt_count > 0 && line[gt_count..].starts_with(b"From ")
}

fn body_needs_unescape(body: &[u8]) -> bool {
    let mut pos = 0;
    while pos < body.len() {
        let end = match body[pos..].iter().position(|&b| b == b'\n') {
            Some(rel) => pos + rel + 1,
            None => body.len(),
        };
        if is_escaped_from_line(&body[pos..end]) {
            return true;
        }
        pos = end;
    }
    false
}

/// Streams an Mbox file line-by-line with bounded memory, calling `on_message` for each
/// message within `MAX_MESSAGE_BYTES`. Non-mbox files (non-empty files that do not start
/// with a valid `From ` line) and empty files produce zero messages without error.
pub(super) fn scan_mbox_file<F>(path: &Path, mut on_message: F) -> io::Result<()>
where
    F: FnMut(MboxMessage),
{
    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut file_pos: u64 = 0;

    // First line must be a valid `From ` separator; otherwise treat as empty / non-mbox.
    let mut first_line = Vec::new();
    let first_truncated = read_line_capped(&mut reader, &mut first_line, MAX_ENVELOPE_LINE_BYTES)?;
    if first_line.is_empty() || first_truncated || !is_mbox_from_line(&first_line) {
        return Ok(());
    }
    file_pos += first_line.len() as u64;

    let mut msg_offset = file_pos;
    let mut msg_len: u64 = 0;
    let mut msg_buf: Vec<u8> = Vec::new();
    let mut oversized = false;
    let mut line = Vec::new();

    loop {
        line.clear();
        let mut line_len: u64 = 0;
        let mut spilled_to_msg = false;
        loop {
            let chunk = reader.fill_buf()?;
            if chunk.is_empty() {
                break;
            }
            let (take_len, saw_nl) = match chunk.iter().position(|&b| b == b'\n') {
                Some(idx) => (idx + 1, true),
                None => (chunk.len(), false),
            };
            if !spilled_to_msg {
                if line.len() + take_len <= MAX_ENVELOPE_LINE_BYTES {
                    line.extend_from_slice(&chunk[..take_len]);
                } else {
                    // Line exceeds MAX_ENVELOPE_LINE_BYTES: cannot be a `From ` separator.
                    append_bounded(&mut msg_buf, &mut oversized, &line);
                    line.clear();
                    append_bounded(&mut msg_buf, &mut oversized, &chunk[..take_len]);
                    spilled_to_msg = true;
                }
            } else {
                append_bounded(&mut msg_buf, &mut oversized, &chunk[..take_len]);
            }
            line_len += take_len as u64;
            reader.consume(take_len);
            if saw_nl {
                break;
            }
        }

        if line_len == 0 {
            emit_message(
                msg_offset,
                msg_len,
                &mut msg_buf,
                oversized,
                false,
                &mut on_message,
            );
            break;
        }

        if !spilled_to_msg && is_mbox_from_line(&line) {
            emit_message(
                msg_offset,
                msg_len,
                &mut msg_buf,
                oversized,
                true,
                &mut on_message,
            );
            file_pos += line_len;
            msg_offset = file_pos;
            msg_len = 0;
            msg_buf.clear();
            oversized = false;
        } else {
            if !spilled_to_msg {
                append_bounded(&mut msg_buf, &mut oversized, &line);
            }
            msg_len += line_len;
            file_pos += line_len;
        }
    }

    Ok(())
}

fn append_bounded(buf: &mut Vec<u8>, oversized: &mut bool, bytes: &[u8]) {
    if *oversized {
        return;
    }
    if (buf.len() as u64).saturating_add(bytes.len() as u64) > MAX_MESSAGE_BYTES {
        buf.clear();
        buf.shrink_to_fit();
        *oversized = true;
    } else {
        buf.extend_from_slice(bytes);
    }
}

fn emit_message<F>(
    offset: u64,
    mut len: u64,
    buf: &mut Vec<u8>,
    oversized: bool,
    followed_by_separator: bool,
    on_message: &mut F,
) where
    F: FnMut(MboxMessage),
{
    if oversized || len == 0 {
        return;
    }
    // Trim a single mbox inter-message separator blank line right before the next `From ` line
    // while keeping `len` and `buf` strictly equal so `materialize()` reads identical bytes.
    if followed_by_separator {
        if buf.ends_with(b"\r\n\r\n") {
            buf.truncate(buf.len() - 2);
            len -= 2;
        } else if buf.ends_with(b"\n\n") {
            buf.truncate(buf.len() - 1);
            len -= 1;
        }
    }
    if len == 0 || buf.is_empty() {
        return;
    }
    let raw_bytes = match unescape_mbox_from(buf) {
        Cow::Borrowed(_) => std::mem::take(buf),
        Cow::Owned(unescaped) => {
            buf.clear();
            unescaped
        }
    };
    on_message(MboxMessage {
        offset,
        len,
        raw_bytes,
    });
}

fn read_line_capped<R: BufRead>(
    reader: &mut R,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<bool> {
    out.clear();
    let mut truncated = false;
    loop {
        let chunk = reader.fill_buf()?;
        if chunk.is_empty() {
            return Ok(truncated);
        }
        let (take_len, saw_nl) = match chunk.iter().position(|&b| b == b'\n') {
            Some(idx) => (idx + 1, true),
            None => (chunk.len(), false),
        };
        if out.len() < max_bytes {
            let room = max_bytes - out.len();
            let copy = take_len.min(room);
            out.extend_from_slice(&chunk[..copy]);
            if copy < take_len {
                truncated = true;
            }
        } else {
            truncated = true;
        }
        reader.consume(take_len);
        if saw_nl {
            return Ok(truncated);
        }
    }
}

/// Reads one message slice directly from an Mbox file at `(offset, len)` in O(1) time.
/// Verifies file bounds, `MAX_MESSAGE_BYTES`, start `From ` envelope boundary, absence of
/// interior `From ` separators, and end boundary (EOF or next `From ` separator), then
/// applies body-only `>From ` unescaping.
pub(super) fn read_mbox_slice(path: &Path, offset: u64, len: u64) -> io::Result<Option<Vec<u8>>> {
    if len == 0 || len > MAX_MESSAGE_BYTES || offset < 6 {
        return Ok(None);
    }
    let mut file = File::open(path)?;
    let file_len = file.metadata()?.len();
    let Some(end) = offset.checked_add(len) else {
        return Ok(None);
    };
    if end > file_len {
        return Ok(None);
    }
    // Probe `MAX_ENVELOPE_LINE_BYTES + 1` bytes before `offset` so an exact
    // `MAX_ENVELOPE_LINE_BYTES`-byte `From ` line still includes its preceding `\n`.
    let probe_start = offset.saturating_sub((MAX_ENVELOPE_LINE_BYTES + 1) as u64);
    let probe_len = (offset - probe_start) as usize;
    let mut probe = vec![0u8; probe_len];
    file.seek(SeekFrom::Start(probe_start))?;
    file.read_exact(&mut probe)?;
    if *probe.last().unwrap_or(&0) != b'\n' {
        return Ok(None);
    }
    let line_start = probe[..probe_len - 1]
        .iter()
        .rposition(|&b| b == b'\n')
        .map(|i| i + 1)
        .unwrap_or(0);
    if (line_start == 0 && probe_start > 0) || (probe_len - line_start > MAX_ENVELOPE_LINE_BYTES) {
        return Ok(None);
    }
    if !is_mbox_from_line(&probe[line_start..]) {
        return Ok(None);
    }

    let mut raw = vec![0u8; len as usize];
    file.seek(SeekFrom::Start(offset))?;
    file.read_exact(&mut raw)?;

    // Reject slices that cross into a subsequent message (e.g., forged span or compacted mbox).
    let mut pos = 0;
    while pos < raw.len() {
        let line_end = match raw[pos..].iter().position(|&b| b == b'\n') {
            Some(rel) => pos + rel + 1,
            None => raw.len(),
        };
        if line_end - pos <= MAX_ENVELOPE_LINE_BYTES && is_mbox_from_line(&raw[pos..line_end]) {
            return Ok(None);
        }
        pos = line_end;
    }

    // Verify end boundary: either EOF or immediately followed by an optional single
    // blank separator line (trimmed by `emit_message`) and the next `From ` separator.
    if end < file_len {
        file.seek(SeekFrom::Start(end))?;
        let mut reader = BufReader::with_capacity(4096, file);
        let mut next_line = Vec::new();
        let mut truncated = read_line_capped(&mut reader, &mut next_line, MAX_ENVELOPE_LINE_BYTES)?;
        if !truncated
            && ((raw.ends_with(b"\r\n") && next_line == b"\r\n")
                || (raw.ends_with(b"\n") && next_line == b"\n"))
        {
            truncated = read_line_capped(&mut reader, &mut next_line, MAX_ENVELOPE_LINE_BYTES)?;
        }
        if truncated || next_line.is_empty() || !is_mbox_from_line(&next_line) {
            return Ok(None);
        }
    }

    Ok(Some(unescape_mbox_from(&raw).into_owned()))
}

/// Computes a clean human-readable mailbox name for an Mbox path relative to a Source root.
pub(super) fn mbox_mailbox_name(root: &Path, relative: &Path) -> String {
    let mut parts: Vec<String> = Vec::new();
    let comps: Vec<&str> = relative.iter().filter_map(|c| c.to_str()).collect();
    if comps.len() == 1
        && comps[0].eq_ignore_ascii_case("mbox")
        && let Some(root_name) = root.file_name().and_then(|n| n.to_str())
        && let Some(stripped) = strip_case_insensitive_suffix(root_name, ".mbox")
        && !stripped.is_empty()
    {
        return stripped.to_owned();
    }
    for (idx, &comp) in comps.iter().enumerate() {
        // Drop Thunderbird top-level storage container prefix when nested under a profile.
        if idx == 0 && comps.len() > 1 && matches!(comp, "ImapMail" | "Mail" | "News") {
            continue;
        }
        // Drop literal terminal `mbox` inside Apple Mail `Folder.mbox/mbox` bundles.
        if idx + 1 == comps.len()
            && comp.eq_ignore_ascii_case("mbox")
            && idx > 0
            && strip_case_insensitive_suffix(comps[idx - 1], ".mbox").is_some()
        {
            continue;
        }
        let cleaned = strip_case_insensitive_suffix(comp, ".sbd")
            .or_else(|| strip_case_insensitive_suffix(comp, ".mbox"))
            .unwrap_or(comp);
        if !cleaned.is_empty() {
            parts.push(cleaned.to_owned());
        }
    }
    if parts.is_empty() {
        "Mail".into()
    } else {
        parts.join("/")
    }
}

fn strip_case_insensitive_suffix<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let split = s.len().checked_sub(suffix.len())?;
    if s.as_bytes()[split..].eq_ignore_ascii_case(suffix.as_bytes()) && s.is_char_boundary(split) {
        Some(&s[..split])
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_line_detection_accepts_real_formats_and_rejects_prose() {
        assert!(is_mbox_from_line(b"From - Thu Jan 01 00:00:00 2024\r\n"));
        assert!(is_mbox_from_line(
            b"From 179123456@xxx Mon Jan  5 09:04:12 +0000 2026\n"
        ));
        assert!(is_mbox_from_line(
            b"From MAILER-DAEMON Fri Jul  8 12:08:34 2011\n"
        ));
        assert!(is_mbox_from_line(b"From  Mon Jan  1 00:00:00 2024\n"));
        assert!(is_mbox_from_line(
            b"From alice@example.com 2026-01-05T12:34:56Z\n"
        ));
        assert!(!is_mbox_from_line(b"From the desk of Sarah\n"));
        assert!(!is_mbox_from_line(b"From Alice: please call at 10:30:00\n"));
        assert!(!is_mbox_from_line(b"From Alice Mon, 10:30 meeting\n"));
        assert!(!is_mbox_from_line(b"From Bob 2026-01-05 at 14:00\n"));
        assert!(!is_mbox_from_line(b"From: alice@example.com\n"));
    }

    #[test]
    fn utf8_multibyte_mailbox_names_never_panic() {
        assert_eq!(
            mbox_mailbox_name(Path::new("/root"), Path::new("Entwürfe.sbd/日本語")),
            "Entwürfe/日本語"
        );
        assert_eq!(
            mbox_mailbox_name(Path::new("/root"), Path::new("Über.mbox/mbox")),
            "Über"
        );
        assert_eq!(
            mbox_mailbox_name(Path::new("/root/Entwürfe.mbox"), Path::new("mbox")),
            "Entwürfe"
        );
    }

    #[test]
    fn read_mbox_slice_rejects_cross_message_truncated_and_accepts_2048_byte_from_line() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("boundary.mbox");
        let pad_len = MAX_ENVELOPE_LINE_BYTES - "From  Mon Jan  1 00:00:00 2024\n".len();
        let sender = "a".repeat(pad_len);
        let exact_2048_from = format!("From {sender} Mon Jan  1 00:00:00 2024\n");
        assert_eq!(exact_2048_from.len(), MAX_ENVELOPE_LINE_BYTES);
        let content = format!(
            "From - Thu Jan 01 00:00:00 2024\nSubject: First\n\nBody one\n\n{exact_2048_from}Subject: Second\n\nBody two\n"
        );
        fs::write(&path, &content).unwrap();
        let mut found = Vec::new();
        scan_mbox_file(&path, |m| found.push(m)).unwrap();
        assert_eq!(found.len(), 2);
        // Exact 2048-byte From line for message 2 must succeed in read_mbox_slice.
        let m2 = read_mbox_slice(&path, found[1].offset, found[1].len)
            .unwrap()
            .expect("2048-byte envelope line slice readable");
        assert_eq!(m2, found[1].raw_bytes);
        // Truncated slice ending mid-message must be rejected.
        assert!(
            read_mbox_slice(&path, found[0].offset, found[0].len - 3)
                .unwrap()
                .is_none()
        );
        // Cross-message slice spanning into message 2 must be rejected.
        let spanning = (found[1].offset + found[1].len) - found[0].offset;
        assert!(
            read_mbox_slice(&path, found[0].offset, spanning)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn unescape_only_touches_body_not_headers() {
        let raw = b"From: alice@example.com\nSubject: Test\n\n>From the cabin\n>>From nested\nNormal line\n";
        let unescaped = unescape_mbox_from(raw);
        assert_eq!(
            unescaped.as_ref(),
            b"From: alice@example.com\nSubject: Test\n\nFrom the cabin\n>From nested\nNormal line\n"
        );
    }

    #[test]
    fn scan_and_direct_slice_read_produce_identical_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("export.mbox");
        let content = concat!(
            "From - Thu Jan 01 00:00:00 2024\r\n",
            "Subject: First\r\n",
            "Message-ID: <one@example.com>\r\n",
            "\r\n",
            "Hello\r\n",
            ">From quoted\r\n",
            "\r\n",
            "From alice@example.com Fri Jan 02 12:30:00 2024\n",
            "Subject: Second\n",
            "Message-ID: <two@example.com>\n",
            "\n",
            "Body two\n",
        );
        fs::write(&path, content).unwrap();
        let mut found = Vec::new();
        scan_mbox_file(&path, |msg| found.push(msg)).unwrap();
        assert_eq!(found.len(), 2);
        for msg in &found {
            let direct = read_mbox_slice(&path, msg.offset, msg.len)
                .unwrap()
                .expect("slice readable");
            assert_eq!(direct, msg.raw_bytes);
        }
        assert!(String::from_utf8_lossy(&found[0].raw_bytes).contains("\r\nFrom quoted\r\n"));
        // Forged offset inside message body is rejected.
        assert!(
            read_mbox_slice(&path, found[0].offset + 5, 10)
                .unwrap()
                .is_none()
        );
    }
}
