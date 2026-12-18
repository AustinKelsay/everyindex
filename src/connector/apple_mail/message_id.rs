//! Strict RFC 5322 §3.6.4 outer-header `Message-ID` parsing and validation.
//!
//! Operates exclusively on raw header bytes (never RFC 2047-decoded text or rendered
//! Mail excerpts) so decoded newlines in `Subject`/`Date` or forwarded message bodies
//! can never spoof an Item's `message_id`.

use mailparse::{MailHeaderMap, ParsedMail};

use super::MAIL_SCHEME;

/// Maximum allowed byte length of a canonical `<id-left@id-right>` Message-ID.
pub const MAX_MESSAGE_ID_BYTES: usize = 512;

/// True iff `locator` identifies a local Apple Mail message Item (`mail://<root>/msg/<rel>`),
/// excluding Mail attachments (`att/`, `side/`) and peer-prefixed locators (`peer://`).
pub fn is_mail_message_locator(locator: &str) -> bool {
    let Some(rest) = locator.strip_prefix(MAIL_SCHEME) else {
        return false;
    };
    let Some((root, suffix)) = rest.split_once('/') else {
        return false;
    };
    if root.is_empty() {
        return false;
    }
    suffix
        .strip_prefix("msg/")
        .is_some_and(|rel| !rel.is_empty())
}

/// Extracts and validates the canonical `<id-left@id-right>` from the outer message's
/// `Message-ID` header. Returns `None` when the outer message has zero or multiple
/// `Message-ID` headers, or when the raw value is not a single valid RFC 5322 §3.6.4 `msg-id`.
pub(super) fn extract_outer_message_id(mail: &ParsedMail<'_>) -> Option<String> {
    let headers = mail.headers.get_all_headers("Message-ID");
    if headers.len() != 1 {
        return None;
    }
    parse_rfc5322_message_id(headers[0].get_value_raw())
}

/// Parses a single RFC 5322 §3.6.4 `msg-id` (`[CFWS] "<" id-left "@" id-right ">" [CFWS]`)
/// from raw header bytes without RFC 2047 decoding, returning canonical `<id-left@id-right>`.
pub fn parse_rfc5322_message_id(raw: &[u8]) -> Option<String> {
    let rest = skip_cfws(raw)?;
    let rest = rest.strip_prefix(b"<")?;
    let close = rest.iter().position(|&b| b == b'>')?;
    let inside = &rest[..close];
    let trailing = skip_cfws(&rest[close + 1..])?;
    if !trailing.is_empty() {
        return None;
    }
    // `<` + inside + `>` must stay within the bounded budget.
    if inside.len() + 2 > MAX_MESSAGE_ID_BYTES {
        return None;
    }
    let at = inside.iter().position(|&b| b == b'@')?;
    let id_left = &inside[..at];
    let id_right = &inside[at + 1..];
    if !is_dot_atom_text(id_left) || !is_id_right(id_right) {
        return None;
    }
    // Both sides are validated printable US-ASCII, so UTF-8 conversion is infallible.
    let inside_str = std::str::from_utf8(inside).ok()?;
    Some(format!("<{inside_str}>"))
}

/// Skips RFC 5322 §3.2.2 `CFWS` (folding whitespace and balanced nested comments).
/// Returns `None` on malformed comments, bare CR/LF without following WSP, or control/non-ASCII bytes.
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

/// Skips RFC 5322 §3.2.2 `FWS` (`WSP` and folded `CRLF WSP` / `LF WSP`).
/// Rejects bare `\r` or `\n` that is not followed by `b' '` or `b'\t'`.
fn skip_fws(mut bytes: &[u8]) -> Option<&[u8]> {
    loop {
        match bytes {
            [b' ' | b'\t', rest @ ..] => bytes = rest,
            [b'\r', b'\n', b' ' | b'\t', rest @ ..] => bytes = rest,
            [b'\n', b' ' | b'\t', rest @ ..] => bytes = rest,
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

/// RFC 5322 §3.6.4 `id-right = dot-atom-text / no-fold-literal`.
fn is_id_right(bytes: &[u8]) -> bool {
    if is_dot_atom_text(bytes) {
        return true;
    }
    // `no-fold-literal = "[" 1*dtext "]"` (non-empty to avoid degenerate `<>` / `<a@[]>`).
    bytes
        .strip_prefix(b"[")
        .and_then(|rest| rest.strip_suffix(b"]"))
        .is_some_and(|inner| !inner.is_empty() && inner.iter().all(|&b| is_dtext(b)))
}

/// RFC 5322 §3.4.1 `dtext`: printable US-ASCII excluding `[`, `]`, `\`.
fn is_dtext(b: u8) -> bool {
    matches!(b, 33..=90 | 94..=126)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_valid_rfc5322_message_ids_and_strips_cfws() {
        for (raw, want) in [
            (
                b"<workshop-42@example.org>".as_slice(),
                "<workshop-42@example.org>",
            ),
            (
                b"  \t<A1B2C3D4-E5F6@icloud.com>\r\n ".as_slice(),
                "<A1B2C3D4-E5F6@icloud.com>",
            ),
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
    fn rejects_malformed_ambiguous_folded_inner_encoded_and_oversized_ids() {
        let too_long = format!("<{}@example.org>", "a".repeat(MAX_MESSAGE_ID_BYTES));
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
            b"<one@example.org> <two@example.org>".as_slice(),
            b"<one@example.org> trailing".as_slice(),
            b"<one@[]>".as_slice(),
            b"<one@[bad\\literal]>".as_slice(),
            b"=?UTF-8?B?PGZvb0BleGFtcGxlLm9yZz4=?=".as_slice(),
            b"(unclosed <one@example.org>".as_slice(),
            b"<one@example.org>\n<bare-lf@example.org>".as_slice(),
            b"<one@example.org>\x00".as_slice(),
            "<\u{00e9}@example.org>".as_bytes(),
            too_long.as_bytes(),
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
    fn extracts_only_unique_outer_message_id_and_ignores_subparts() {
        let normal = mailparse::parse_mail(
            b"From: a@example.org\r\nMessage-ID: <outer@example.org>\r\n\r\nBody",
        )
        .unwrap();
        assert_eq!(
            extract_outer_message_id(&normal).as_deref(),
            Some("<outer@example.org>")
        );

        let duplicate = mailparse::parse_mail(
            b"Message-ID: <a@example.org>\r\nMessage-ID: <b@example.org>\r\n\r\nBody",
        )
        .unwrap();
        assert_eq!(extract_outer_message_id(&duplicate), None);

        let forwarded = mailparse::parse_mail(
            b"From: a@example.org\r\nContent-Type: multipart/mixed; boundary=b\r\n\r\n\
              --b\r\nContent-Type: message/rfc822\r\n\r\n\
              Message-ID: <inner@example.org>\r\n\r\nInner body\r\n--b--\r\n",
        )
        .unwrap();
        assert_eq!(extract_outer_message_id(&forwarded), None);
    }

    #[test]
    fn recognizes_only_local_mail_message_locators() {
        assert!(is_mail_message_locator("mail://abc123/msg/1.emlx"));
        assert!(is_mail_message_locator(
            "mail://abc123/msg/Inbox.mbox/1.eml"
        ));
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
}
