//! Strict RFC 5322 §3.6.4 outer-header `Message-ID` parsing, locator validation,
//! and rendered Mail header sanitization.
//!
//! Operates exclusively on raw outer header bytes (never RFC 2047-decoded text,
//! MIME subparts, or message bodies) so decoded newlines or malformed headers
//! can never spoof an Item's `message_id`.

use std::path::Path;

use super::MAIL_SCHEME;

/// Maximum allowed byte length of a raw `Message-ID` field value (before CFWS stripping)
/// and of the canonical `<id-left@id-right>` result.
pub const MAX_MESSAGE_ID_BYTES: usize = 512;

/// Parses a canonical `<offset>:<len>` byte span used by Mbox locators.
/// Requires strict ASCII digits, no leading zeroes (except `"0"`), `offset >= 6`
/// (room for a preceding `From ` envelope line), and `len > 0`.
pub(super) fn parse_mbox_span(span: &str) -> Option<(u64, u64)> {
    let (offset_s, len_s) = span.split_once(':')?;
    let parse_canonical = |s: &str| -> Option<u64> {
        if s.is_empty()
            || !s.bytes().all(|b| b.is_ascii_digit())
            || (s.len() > 1 && s.starts_with('0'))
        {
            return None;
        }
        s.parse::<u64>().ok()
    };
    let offset = parse_canonical(offset_s)?;
    let len = parse_canonical(len_s)?;
    (offset >= 6 && len > 0).then_some((offset, len))
}

fn is_valid_relative_locator_path(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.contains('\\')
        && !rel.chars().any(char::is_control)
        && !rel
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
}

/// True iff `locator` identifies a local Mail message Item:
/// - Apple Mail: `mail://<root>/msg/<rel>` ending in `.eml` or `.emlx`,
/// - Maildir: `mail://<root>/maildir/<rel>` with parent `cur` or `new` and non-hidden filename,
/// - Mbox: `mail://<root>/mbox/<offset>:<len>/<rel>` with canonical non-zero span.
///
/// Excludes attachments (`att/`, `maildir-att/`, `mbox-att/`, `side/`), traversal segments,
/// control characters, and peer-prefixed locators (`peer://`).
pub fn is_mail_message_locator(locator: &str) -> bool {
    let Some(rest) = locator.strip_prefix(MAIL_SCHEME) else {
        return false;
    };
    let Some((root, suffix)) = rest.split_once('/') else {
        return false;
    };
    if root.is_empty()
        || root == "."
        || root == ".."
        || root.contains('\\')
        || root.chars().any(char::is_control)
    {
        return false;
    }
    if let Some(rel) = suffix.strip_prefix("msg/") {
        if !is_valid_relative_locator_path(rel) {
            return false;
        }
        return Path::new(rel)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| {
                ext.eq_ignore_ascii_case("eml") || ext.eq_ignore_ascii_case("emlx")
            });
    }
    if let Some(rel) = suffix.strip_prefix("maildir/") {
        if !is_valid_relative_locator_path(rel) {
            return false;
        }
        let segs: Vec<&str> = rel.split('/').collect();
        if segs.len() < 2 {
            return false;
        }
        let parent = segs[segs.len() - 2];
        let file = segs[segs.len() - 1];
        return (parent == "cur" || parent == "new")
            && !super::maildir::is_maildir_metadata_filename(file);
    }
    if let Some(mbox_rest) = suffix.strip_prefix("mbox/") {
        let Some((span, rel)) = mbox_rest.split_once('/') else {
            return false;
        };
        return parse_mbox_span(span).is_some() && is_valid_relative_locator_path(rel);
    }
    false
}

/// Splits optional Apple Mail `.emlx` leading byte-count framing from `bytes`.
/// Returns `(rfc_bytes, truncated_by_declared_count)`.
fn split_emlx_framing(bytes: &[u8]) -> (&[u8], bool) {
    let Some(end) = bytes.iter().position(|&b| b == b'\n') else {
        return (bytes, false);
    };
    let count = bytes[..end].trim_ascii();
    if count.is_empty() || !count.iter().all(u8::is_ascii_digit) {
        return (bytes, false);
    }
    let rest = &bytes[end + 1..];
    match std::str::from_utf8(count)
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
    {
        Some(n) if n <= rest.len() => (&rest[..n], false),
        _ => (rest, true),
    }
}

/// Extracts and validates the canonical `<id-left@id-right>` directly from the raw
/// outer header block of an `.eml` or `.emlx` file.
///
/// Rejects unreliable header blocks:
/// - truncated `.emlx` files whose declared byte count exceeds EOF without completing the
///   outer header block (`CRLF CRLF` / `LF LF`),
/// - colonless non-continuation lines or invalid RFC 5322 field names in the header block,
/// - zero or multiple outer `Message-ID` headers (including RFC 5322 §4.5 obsolete
///   whitespace-before-colon forms such as `Message-ID :`),
/// - non-CRLF folding, bare CR/LF, oversized raw field values (> 512 bytes), or invalid syntax.
pub(super) fn extract_outer_message_id_from_raw(
    raw_file_bytes: &[u8],
    is_emlx: bool,
) -> Option<String> {
    let (msg, emlx_truncated) = if is_emlx {
        split_emlx_framing(raw_file_bytes)
    } else {
        (raw_file_bytes, false)
    };

    let mut fields: Vec<(Vec<u8>, Vec<u8>)> = Vec::new();
    let mut pos = 0;
    let mut prev_term: &[u8] = b"";
    let mut saw_header_terminator = false;

    while pos < msg.len() {
        let rem = &msg[pos..];
        let (line, term, next_pos) = match rem.iter().position(|&b| b == b'\n') {
            Some(lf) => {
                if lf > 0 && rem[lf - 1] == b'\r' {
                    (&rem[..lf - 1], &b"\r\n"[..], pos + lf + 1)
                } else {
                    (&rem[..lf], &b"\n"[..], pos + lf + 1)
                }
            }
            None => (rem, &b""[..], msg.len()),
        };

        if line.is_empty() {
            saw_header_terminator = true;
            break;
        }

        if matches!(line[0], b' ' | b'\t') {
            // Folded continuation of the previous header field.
            let (_, value) = fields.last_mut()?;
            value.extend_from_slice(prev_term);
            value.extend_from_slice(line);
        } else {
            let colon = line.iter().position(|&b| b == b':')?;
            let raw_name = &line[..colon];
            // RFC 5322 §4.5.4 / §3.6.8 allows obsolete WSP before `:` (e.g. `Message-ID :`).
            let name_end = raw_name
                .iter()
                .rposition(|&b| !matches!(b, b' ' | b'\t'))
                .map_or(0, |idx| idx + 1);
            let name = &raw_name[..name_end];
            if name.is_empty() || !name.iter().all(|&b| is_ftext(b)) {
                return None;
            }
            let raw_value = &line[colon + 1..];
            fields.push((name.to_vec(), raw_value.to_vec()));
        }

        prev_term = term;
        pos = next_pos;
    }

    if emlx_truncated && !saw_header_terminator {
        return None;
    }

    let mut matched: Option<&[u8]> = None;
    for (name, value) in &fields {
        if name.eq_ignore_ascii_case(b"Message-ID") {
            if matched.is_some() {
                return None;
            }
            matched = Some(value.as_slice());
        }
    }
    parse_rfc5322_message_id(matched?)
}

/// Parses a single RFC 5322 §3.6.4 `msg-id` (`[CFWS] "<" id-left "@" id-right ">" [CFWS]`)
/// from raw header bytes without RFC 2047 decoding, returning canonical `<id-left@id-right>`.
///
/// Enforces the 512-byte limit on the raw field value before CFWS stripping, requires CRLF
/// for RFC header folding, and supports `no-fold-literal` (`"[" *dtext "]"`) including
/// empty brackets and `>` inside brackets.
pub fn parse_rfc5322_message_id(raw: &[u8]) -> Option<String> {
    if raw.len() > MAX_MESSAGE_ID_BYTES {
        return None;
    }
    let rest = skip_cfws(raw)?;
    let rest = rest.strip_prefix(b"<")?;
    let at = rest.iter().position(|&b| b == b'@')?;
    let id_left = &rest[..at];
    if !is_dot_atom_text(id_left) {
        return None;
    }
    let after_at = &rest[at + 1..];
    let (id_right, after_close) = if let Some(after_open_bracket) = after_at.strip_prefix(b"[") {
        let close_bracket = after_open_bracket.iter().position(|&b| b == b']')?;
        let dtext = &after_open_bracket[..close_bracket];
        if !dtext.iter().all(|&b| is_dtext(b)) {
            return None;
        }
        let after_bracket = &after_open_bracket[close_bracket + 1..];
        let after_angle = after_bracket.strip_prefix(b">")?;
        (&after_at[..close_bracket + 2], after_angle)
    } else {
        let close_angle = after_at.iter().position(|&b| b == b'>')?;
        let domain = &after_at[..close_angle];
        if !is_dot_atom_text(domain) {
            return None;
        }
        (domain, &after_at[close_angle + 1..])
    };

    let trailing = skip_cfws(after_close)?;
    if !trailing.is_empty() {
        return None;
    }

    let total_len = 1 + id_left.len() + 1 + id_right.len() + 1;
    if total_len > MAX_MESSAGE_ID_BYTES {
        return None;
    }
    let left_str = std::str::from_utf8(id_left).ok()?;
    let right_str = std::str::from_utf8(id_right).ok()?;
    Some(format!("<{left_str}@{right_str}>"))
}

/// Flattens all control characters (including CR, LF, TAB, and Unicode line/paragraph
/// separators) into single spaces so decoded header values stay strictly single-line.
/// Leaves ordinary single-line values untouched.
pub(super) fn sanitize_header_value(raw: &str) -> String {
    let needs_clean = raw
        .chars()
        .any(|c| matches!(c, '\u{2028}' | '\u{2029}') || c.is_control());
    if !needs_clean {
        return raw.to_owned();
    }
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.chars() {
        if matches!(ch, '\u{2028}' | '\u{2029}') || ch.is_control() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = ch == ' ';
        }
    }
    out.trim().to_owned()
}

/// Sanitizes the leading rendered header block of a stored Mail interpretation (e.g., from a
/// legacy v6 Catalog before header sanitization existed) without modifying the database.
///
/// The Mail renderer emits headers in strict order: `Mailbox`, `Subject`, `From`, `To`, `Cc`,
/// `Date`, `Message-ID`, followed by `\n\n`. Any header line containing control characters or
/// breaking that strict order (such as a decoded `\nMessage-ID:` inside `Subject`) is folded
/// onto its preceding header line.
pub(crate) fn sanitize_rendered_mail_text(
    content: &str,
    item_modified_ns: i64,
    verified_message_id: Option<&str>,
    mail_metadata_covered: bool,
) -> String {
    if !content.starts_with("Mailbox: ") {
        return content.to_owned();
    }
    let (header_block, body_suffix) =
        split_legacy_mail_header_block(content, item_modified_ns, verified_message_id);
    let lines: Vec<&str> = header_block.split('\n').collect();
    let ranks: Vec<Option<usize>> = lines
        .iter()
        .map(|line| rendered_header_rank(line))
        .collect();
    let mut out_lines: Vec<String> = Vec::with_capacity(lines.len());

    for (idx, line) in lines.iter().enumerate() {
        let cleaned = sanitize_header_value(line);
        if idx == 0 {
            out_lines.push(cleaned);
            continue;
        }
        let mut is_injected = match ranks[idx] {
            None => true,
            Some(rank) => {
                // If an earlier-or-equal rendered header appears AFTER this line (e.g., `From:`
                // after a `Message-ID:` injected by `Subject:`, or a duplicate `Message-ID:`),
                // this line belonged to the previous header value.
                ranks[idx + 1..]
                    .iter()
                    .flatten()
                    .any(|&later_rank| later_rank <= rank)
            }
        };
        if !is_injected && ranks[idx] == Some(6) {
            // A terminal `Message-ID:` line can still be synthetic if a legacy v6 `Date:`
            // decoded with `\nMessage-ID: ...` or `\n\nMessage-ID: ...` (causing v6 RFC 2822
            // Date parsing to fail -> `modified_ns == 0`), or if v7 `mail_metadata` proved no
            // matching outer `Message-ID` exists.
            let id_value = cleaned.strip_prefix("Message-ID: ").unwrap_or("");
            let matches_verified = verified_message_id.is_some_and(|canonical| {
                parse_rfc5322_message_id(id_value.as_bytes()).as_deref() == Some(canonical)
            });
            let prev_is_unparsed_date = !matches_verified
                && item_modified_ns == 0
                && out_lines
                    .last()
                    .is_some_and(|prev| is_unparsed_rfc2822_date_line(prev));
            let contradicts_v7_provenance = mail_metadata_covered
                && match verified_message_id {
                    Some(_) => !matches_verified,
                    None => parse_rfc5322_message_id(id_value.as_bytes()).is_some(),
                };
            if prev_is_unparsed_date || contradicts_v7_provenance {
                is_injected = true;
            }
        }
        if is_injected {
            if let Some(prev) = out_lines.last_mut()
                && !cleaned.is_empty()
            {
                if !prev.ends_with(' ') && !prev.is_empty() {
                    prev.push(' ');
                }
                prev.push_str(&cleaned);
            }
        } else {
            out_lines.push(cleaned);
        }
    }

    let mut rendered = out_lines.join("\n");
    if let Some(body) = body_suffix {
        rendered.push_str(body);
    }
    rendered
}

/// Finds the true end of a rendered Mail header block, absorbing blank lines (including
/// consecutive empty lines such as `\n\n\n\n`) only when there is concrete evidence of a
/// legacy v6 header split before the real `\n\n` body separator. Fresh single-line v7
/// headers and ordinary email bodies (including body paragraphs starting with `To:` or
/// quoting the outer `Message-ID:`) are never rewritten.
fn split_legacy_mail_header_block<'a>(
    content: &'a str,
    item_modified_ns: i64,
    verified_message_id: Option<&str>,
) -> (&'a str, Option<&'a str>) {
    let Some(mut header_end) = content.find("\n\n") else {
        return (content, None);
    };

    loop {
        if header_end >= content.len() {
            return (content, None);
        }
        // Skip all consecutive `\n` separators so multiple decoded blank lines
        // (e.g., `Date: ...\n\n\n\nMessage-ID: <synthetic>`) are inspected together.
        let mut para_start = header_end + 2;
        while para_start < content.len() && content.as_bytes()[para_start] == b'\n' {
            para_start += 1;
        }
        if para_start >= content.len() {
            break;
        }
        let rest = &content[para_start..];
        let (para, next_end) = match rest.find("\n\n") {
            Some(rel) => (&rest[..rel], para_start + rel),
            None => (rest, content.len()),
        };
        if para.is_empty() {
            break;
        }

        let current_block = &content[..header_end];
        let max_seen_rank = current_block
            .split('\n')
            .filter_map(rendered_header_rank)
            .max()
            .unwrap_or(0);
        if max_seen_rank >= 6 {
            // Once the header block already contains a `Message-ID:` line, everything
            // after `\n\n` is the message body.
            break;
        }

        let last_nonempty_header = current_block
            .split('\n')
            .rfind(|line| !line.trim().is_empty())
            .unwrap_or("");
        let para_last_nonempty = para
            .split('\n')
            .rfind(|line| !line.trim().is_empty())
            .unwrap_or("");

        // Evidence 1: Legacy v6 `Date:` decoded with blank line(s) followed by a synthetic
        // `Message-ID:` line (which broke v6 RFC 2822 Date parsing -> `item_modified_ns == 0`,
        // even though the `Date:` line itself is valid RFC 2822).
        let leaked_after_unparsed_date = max_seen_rank == 5
            && item_modified_ns == 0
            && is_unparsed_rfc2822_date_line(last_nonempty_header)
            && para.split('\n').any(|line| {
                line.strip_prefix("Message-ID: ").is_some_and(|val| {
                    verified_message_id.is_none()
                        || parse_rfc5322_message_id(val.as_bytes()).as_deref()
                            != verified_message_id
                })
            });

        // Evidence 2: `Message-ID:` has not been seen yet, and this paragraph ends with
        // the exact verified outer `Message-ID:` right before `\n\n{body}`.
        let ends_with_verified_msg_id = verified_message_id.is_some_and(|canonical| {
            para_last_nonempty
                .strip_prefix("Message-ID: ")
                .is_some_and(|val| {
                    parse_rfc5322_message_id(val.as_bytes()).as_deref() == Some(canonical)
                })
        });

        // Evidence 3: `Date:` has not been seen yet, and this paragraph contains a `Date:`
        // line whose RFC 2822 timestamp matches the stored `item_modified_ns`.
        let contains_matching_date = max_seen_rank < 5
            && item_modified_ns != 0
            && para.split('\n').any(|line| {
                parsed_rfc2822_date_ns(line)
                    .is_some_and(|ns| ns / 1_000_000 == item_modified_ns / 1_000_000)
            });

        // Evidence 4: Legacy decoded `Subject:` pushed `From:` (and any following strictly
        // increasing rendered headers) past a blank line.
        let pushed_from_after_subject =
            max_seen_rank < 2 && para_ends_with_strict_header_tail(para, 2);

        if leaked_after_unparsed_date
            || ends_with_verified_msg_id
            || contains_matching_date
            || pushed_from_after_subject
        {
            header_end = next_end;
            continue;
        }
        break;
    }

    if header_end >= content.len() {
        (content, None)
    } else {
        (&content[..header_end], Some(&content[header_end..]))
    }
}

fn para_ends_with_strict_header_tail(para: &str, start_rank: usize) -> bool {
    let lines: Vec<&str> = para
        .split('\n')
        .filter(|line| !line.trim().is_empty())
        .collect();
    let Some(pos) = lines
        .iter()
        .position(|line| rendered_header_rank(line) == Some(start_rank))
    else {
        return false;
    };
    let mut prev = start_rank;
    for line in &lines[pos + 1..] {
        match rendered_header_rank(line) {
            Some(rank) if rank > prev => prev = rank,
            _ => return false,
        }
    }
    true
}

fn parsed_rfc2822_date_ns(line: &str) -> Option<i64> {
    let date_str = line.strip_prefix("Date: ")?;
    time::OffsetDateTime::parse(
        date_str.trim(),
        &time::format_description::well_known::Rfc2822,
    )
    .ok()
    .and_then(|dt| i64::try_from(dt.unix_timestamp_nanos()).ok())
}

fn is_unparsed_rfc2822_date_line(line: &str) -> bool {
    parsed_rfc2822_date_ns(line).is_some_and(|ns| ns != 0)
}

fn rendered_header_rank(line: &str) -> Option<usize> {
    const PREFIXES: [&str; 7] = [
        "Mailbox: ",
        "Subject: ",
        "From: ",
        "To: ",
        "Cc: ",
        "Date: ",
        "Message-ID: ",
    ];
    PREFIXES.iter().position(|prefix| line.starts_with(prefix))
}

/// RFC 5322 §3.6.8 `ftext`: printable US-ASCII except `:`.
fn is_ftext(b: u8) -> bool {
    matches!(b, 33..=57 | 59..=126)
}

/// Skips RFC 5322 §3.2.2 `CFWS` (CRLF folding whitespace and balanced nested comments).
fn skip_cfws(mut bytes: &[u8]) -> Option<&[u8]> {
    loop {
        bytes = skip_fws(bytes)?;
        if bytes.first() == Some(&b'(') {
            bytes = skip_comment(bytes)?;
            continue;
        }
        return Some(bytes);
    }
}

/// Skips RFC 5322 §3.2.2 `FWS` (`WSP` and strict `CRLF WSP` folding).
/// Rejects bare `\r` and bare `\n`.
fn skip_fws(mut bytes: &[u8]) -> Option<&[u8]> {
    loop {
        match bytes {
            [b' ' | b'\t', rest @ ..] => bytes = rest,
            [b'\r', b'\n', b' ' | b'\t', rest @ ..] => bytes = rest,
            [b'\r' | b'\n', ..] => return None,
            _ => return Some(bytes),
        }
    }
}

/// Skips one balanced RFC 5322 comment `(...)` supporting nested comments and `quoted-pair`.
fn skip_comment(mut bytes: &[u8]) -> Option<&[u8]> {
    bytes = bytes.strip_prefix(b"(")?;
    let mut depth: usize = 1;
    while depth > 0 {
        bytes = skip_fws(bytes)?;
        match bytes {
            [b'(', rest @ ..] => {
                depth = depth.checked_add(1)?;
                bytes = rest;
            }
            [b')', rest @ ..] => {
                depth -= 1;
                bytes = rest;
            }
            [b'\\', escaped, rest @ ..] if is_vchar(*escaped) || is_wsp(*escaped) => {
                bytes = rest;
            }
            [b, rest @ ..] if is_ctext(*b) => {
                bytes = rest;
            }
            _ => return None,
        }
    }
    Some(bytes)
}

fn is_wsp(b: u8) -> bool {
    matches!(b, b' ' | b'\t')
}

fn is_vchar(b: u8) -> bool {
    matches!(b, 0x21..=0x7E)
}

/// RFC 5322 §3.2.2 `ctext`: printable US-ASCII excluding `(`, `)`, `\`.
fn is_ctext(b: u8) -> bool {
    matches!(b, 33..=39 | 42..=91 | 93..=126)
}

/// RFC 5322 §3.2.3 `atext`.
fn is_atext(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'/'
                | b'='
                | b'?'
                | b'^'
                | b'_'
                | b'`'
                | b'{'
                | b'|'
                | b'}'
                | b'~'
        )
}

/// RFC 5322 §3.2.3 `dot-atom-text = 1*atext *("." 1*atext)`.
fn is_dot_atom_text(bytes: &[u8]) -> bool {
    !bytes.is_empty()
        && bytes
            .split(|&b| b == b'.')
            .all(|part| !part.is_empty() && part.iter().all(|&b| is_atext(b)))
}

/// RFC 5322 §3.4.1 `dtext`: printable US-ASCII excluding `[`, `]`, `\`.
fn is_dtext(b: u8) -> bool {
    matches!(b, 33..=90 | 94..=126)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_rfc5322_message_ids_including_literals_and_crlf_folding() {
        for (raw, want) in [
            (
                b"<workshop-42@example.org>".as_slice(),
                "<workshop-42@example.org>",
            ),
            (
                b"  \t<A1B2C3D4-E5F6@icloud.com>\r\n ".as_slice(),
                "<A1B2C3D4-E5F6@icloud.com>",
            ),
            (b"(a\r\n b) <x@example.org>".as_slice(), "<x@example.org>"),
            (
                b"(generated) <AustinKelsay/everyindex/pull/71@github.com> (nested (comment \\)))"
                    .as_slice(),
                "<AustinKelsay/everyindex/pull/71@github.com>",
            ),
            (
                b"<CAG+123_abc=def$1@mail.gmail.com>".as_slice(),
                "<CAG+123_abc=def$1@mail.gmail.com>",
            ),
            (b"<local@[127.0.0.1]>".as_slice(), "<local@[127.0.0.1]>"),
            (
                b"<local@[IPv6:2001:db8::1]>".as_slice(),
                "<local@[IPv6:2001:db8::1]>",
            ),
            (b"<x@[a>b]>".as_slice(), "<x@[a>b]>"),
            (b"<x@[]>".as_slice(), "<x@[]>"),
        ] {
            assert_eq!(
                parse_rfc5322_message_id(raw).as_deref(),
                Some(want),
                "raw={:?}",
                String::from_utf8_lossy(raw)
            );
        }
    }

    #[test]
    fn rejects_malformed_bare_lf_oversized_cfws_and_trailing_cr() {
        let too_long_id = format!("<{}@example.org>", "a".repeat(MAX_MESSAGE_ID_BYTES));
        let too_long_cfws = format!("({}) <x@example.org>", "a".repeat(520));
        for bad in [
            b"".as_slice(),
            b"workshop-42@example.org".as_slice(),
            b"<foo@@>".as_slice(),
            b"<foo@bar@baz>".as_slice(),
            b"<@example.org>".as_slice(),
            b"<user@>".as_slice(),
            b"<no-at-sign>".as_slice(),
            b"<.leading@example.org>".as_slice(),
            b"<trailing.@example.org>".as_slice(),
            b"<double..dot@example.org>".as_slice(),
            b"<a@b..c>".as_slice(),
            b"<space inside@example.org>".as_slice(),
            b"<fold\r\n @example.org>".as_slice(),
            b"(a\n b) <x@example.org>".as_slice(),
            b"<x@example.org>\r".as_slice(),
            b"<one@example.org> <two@example.org>".as_slice(),
            b"<one@example.org> trailing".as_slice(),
            b"<one@[bad\\literal]>".as_slice(),
            b"=?UTF-8?B?PGZvb0BleGFtcGxlLm9yZz4=?=".as_slice(),
            b"(unclosed <one@example.org>".as_slice(),
            b"<one@example.org>\n<bare-lf@example.org>".as_slice(),
            b"<one@example.org>\x00".as_slice(),
            "<\u{00e9}@example.org>".as_bytes(),
            too_long_id.as_bytes(),
            too_long_cfws.as_bytes(),
        ] {
            assert_eq!(
                parse_rfc5322_message_id(bad),
                None,
                "expected rejection for {:?}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    #[test]
    fn raw_header_extractor_rejects_unreliable_blocks_obs_duplicates_and_truncated_emlx() {
        assert_eq!(
            extract_outer_message_id_from_raw(
                b"From: a@example.org\r\nMessage-ID: (a\r\n b) <outer@example.org>\r\n\r\nBody",
                false,
            )
            .as_deref(),
            Some("<outer@example.org>")
        );

        // Obsolete whitespace before colon counts as a duplicate Message-ID header.
        assert_eq!(
            extract_outer_message_id_from_raw(
                b"Message-ID: <first@example.org>\r\nMessage-ID : <second@example.org>\r\n\r\nBody",
                false,
            ),
            None
        );

        // Colonless line before Message-ID invalidates outer header provenance.
        assert_eq!(
            extract_outer_message_id_from_raw(
                b"From: a@example.org\r\nBody begins here\r\nMessage-ID: <body@example.org>\r\n\r\nBody",
                false,
            ),
            None
        );

        // Numeric byte-count framing applies ONLY to `.emlx`, never `.eml`.
        let framed = b"9999\nFrom: a@example.org\r\nMessage-ID: <partial@example.org>\r\n\r\n";
        assert_eq!(
            extract_outer_message_id_from_raw(framed, true).as_deref(),
            Some("<partial@example.org>")
        );
        assert_eq!(extract_outer_message_id_from_raw(framed, false), None);

        // Truncated .emlx mid-header (no blank-line terminator) is rejected.
        assert_eq!(
            extract_outer_message_id_from_raw(
                b"9999\nFrom: a@example.org\r\nMessage-ID: <truncated@example.org>",
                true,
            ),
            None
        );

        // 512-byte raw field limit includes leading CFWS after `:`.
        let id_512 = format!("<{}@example.org>", "a".repeat(512 - 14));
        assert_eq!(id_512.len(), 512);
        let mut exactly_513 = b"Message-ID: ".to_vec(); // 1 leading space after ':' -> 513 bytes
        exactly_513.extend_from_slice(id_512.as_bytes());
        exactly_513.extend_from_slice(b"\r\n\r\nBody");
        assert_eq!(extract_outer_message_id_from_raw(&exactly_513, false), None);

        let mut exactly_512 = b"Message-ID:".to_vec(); // 0 spaces after ':' -> 512 bytes exact
        exactly_512.extend_from_slice(id_512.as_bytes());
        exactly_512.extend_from_slice(b"\r\n\r\nBody");
        assert_eq!(
            extract_outer_message_id_from_raw(&exactly_512, false).as_deref(),
            Some(id_512.as_str())
        );

        // Trailing bare CR before CRLF is rejected.
        assert_eq!(
            extract_outer_message_id_from_raw(
                b"From: a@example.org\r\nMessage-ID: <x@example.org>\r\r\n\r\nBody",
                false,
            ),
            None
        );

        // Bare LF folding is rejected.
        assert_eq!(
            extract_outer_message_id_from_raw(
                b"From: a@example.org\r\nMessage-ID: (a\n b) <x@example.org>\r\n\r\nBody",
                false,
            ),
            None
        );

        // Forwarded MIME subpart Message-ID is ignored.
        assert_eq!(
            extract_outer_message_id_from_raw(
                b"From: a@example.org\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
                  --b\r\nContent-Type: message/rfc822\r\n\r\n\
                  Message-ID: <inner@example.org>\r\n\r\nInner body\r\n--b--\r\n",
                false,
            ),
            None
        );
    }

    #[test]
    fn recognizes_only_normal_local_mail_message_locators_with_mail_extensions() {
        assert!(is_mail_message_locator("mail://abc123/msg/1.emlx"));
        assert!(is_mail_message_locator(
            "mail://abc123/msg/Inbox.mbox/1.EML"
        ));
        assert!(!is_mail_message_locator(
            "mail://abc123/msg/not-a-message.txt"
        ));
        assert!(!is_mail_message_locator(
            "mail://abc123/msg/../side/image.png"
        ));
        assert!(!is_mail_message_locator("mail://abc123/msg/../1.eml"));
        assert!(!is_mail_message_locator("mail://abc123/msg/./1.eml"));
        assert!(!is_mail_message_locator("mail://abc123/msg/.eml"));
        assert!(!is_mail_message_locator("mail://abc123/att/1.eml#2"));
        assert!(!is_mail_message_locator(
            "mail://abc123/side/Attachments/a.png"
        ));
        assert!(!is_mail_message_locator("mail://abc123/msg/"));
        assert!(!is_mail_message_locator("mail:///msg/1.eml"));
        assert!(!is_mail_message_locator(
            "peer://desk/mail://abc123/msg/1.eml"
        ));
        assert!(!is_mail_message_locator("browser://abc123/def"));
    }

    #[test]
    fn sanitizes_header_tabs_and_legacy_rendered_header_blocks() {
        assert_eq!(sanitize_header_value("Before\tAfter"), "Before After");
        assert_eq!(
            sanitize_header_value("Order\nMessage-ID: <decoded@example.org>"),
            "Order Message-ID: <decoded@example.org>"
        );
        let legacy = "Mailbox: Mail\nSubject: Order\nMessage-ID: <decoded@example.org>\nFrom: synthetic@example.org\nDate: Thu, 17 Dec 2026 17:00:00 +0000\nMessage-ID: <outer@example.org>\n\nBody\n";
        let sanitized = sanitize_rendered_mail_text(legacy, 0, Some("<outer@example.org>"), true);
        assert_eq!(
            sanitized,
            "Mailbox: Mail\nSubject: Order Message-ID: <decoded@example.org>\nFrom: synthetic@example.org\nDate: Thu, 17 Dec 2026 17:00:00 +0000\nMessage-ID: <outer@example.org>\n\nBody\n"
        );
        let legacy_date = "Mailbox: Mail\nSubject: Synthetic\nFrom: a@example.org\nDate: Thu, 17 Dec 2026 17:00:00 +0000\nMessage-ID: <unrelated@example.org>\n\nBody\n";
        let sanitized_v6 = sanitize_rendered_mail_text(legacy_date, 0, None, false);
        assert_eq!(
            sanitized_v6,
            "Mailbox: Mail\nSubject: Synthetic\nFrom: a@example.org\nDate: Thu, 17 Dec 2026 17:00:00 +0000 Message-ID: <unrelated@example.org>\n\nBody\n"
        );
        let legacy_double_break = "Mailbox: Mail\nSubject: Synthetic\nFrom: a@example.org\nDate: Thu, 17 Dec 2026 17:00:00 +0000\n\nMessage-ID: <unrelated@example.org>\n\nBody\n";
        let sanitized_double = sanitize_rendered_mail_text(legacy_double_break, 0, None, false);
        assert_eq!(
            sanitized_double,
            "Mailbox: Mail\nSubject: Synthetic\nFrom: a@example.org\nDate: Thu, 17 Dec 2026 17:00:00 +0000 Message-ID: <unrelated@example.org>\n\nBody\n"
        );
        // Intact message with unparseable Date + quoted Message-ID in body keeps body intact.
        let unparseable_date_body = "Mailbox: Mail\nSubject: Intact\nFrom: a@example.org\nDate: not-a-date\n\nQuoted:\nMessage-ID: <quoted@example.org>\n\nEnd\n";
        assert_eq!(
            sanitize_rendered_mail_text(unparseable_date_body, 0, None, true),
            unparseable_date_body
        );
        // Legacy decoded Subject pushing From: past a blank line folds synthetic Message-ID into Subject.
        let subject_split = "Mailbox: Mail\nSubject: Rehearsal\n\nMessage-ID: <synthetic@example.org>\nFrom: a@example.org\n\nBody\n";
        assert_eq!(
            sanitize_rendered_mail_text(subject_split, 0, None, false),
            "Mailbox: Mail\nSubject: Rehearsal Message-ID: <synthetic@example.org>\nFrom: a@example.org\n\nBody\n"
        );
    }
}
