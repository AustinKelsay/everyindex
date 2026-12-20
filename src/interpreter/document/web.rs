//! Pure-Rust saved web page and archive Interpreters (`.html`, `.htm`, `.mhtml`, `.mht`,
//! Safari `.webarchive`) — ADR 0031.
//!
//! Strictly offline: never fetches remote URLs, never executes scripts, streams Safari
//! `.webarchive` plists iteratively via `plist::stream` (immune to bplist DAG OOM and recursive
//! Drop stack overflows), bounds MIME parts before parsing, and scans HTML5 in linear O(N) time.

use super::xml::{push_bounded, push_char_bounded};
use super::{ExtractionLimits, doc_err};
use crate::connector::DocumentFormat;
use crate::interpreter::InterpreterError;
use mailparse::{MailHeaderMap, ParsedMail};
use serde::de::{self, Deserialize, DeserializeSeed, Deserializer, MapAccess, SeqAccess, Visitor};
use std::borrow::Cow;
use std::cell::Cell;
use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{BufReader, Cursor, Read, Seek};
use std::path::Path;
use url::Url;

const MAX_MHTML_DEPTH: usize = 16;
const MAX_MHTML_PARTS: usize = 1_024;
const MAX_MHTML_BOUNDARY_OCCURRENCES: usize = MAX_MHTML_PARTS * 4;
const MAX_WEBARCHIVE_DEPTH: usize = 4;
const MAX_WEBARCHIVE_SUBFRAMES: usize = 32;
const MAX_PLIST_DEPTH: usize = 32;
const MAX_PLIST_EVENTS: usize = 65_536;
const SNIFF_PLIST_EVENTS: usize = 4_096;
const SNIFF_PLIST_BYTES: usize = 512 * 1024;
const META_FIELD_CAP: usize = 4_096;

/// Opens a regular file using `O_NONBLOCK` on Unix so FIFOs or special devices never hang.
fn open_regular_file(path: &Path) -> Result<(File, u64), InterpreterError> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NONBLOCK);
    }
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(doc_err(path, "document path is not a regular file"));
    }
    Ok((file, meta.len()))
}

fn read_bounded_regular_file(path: &Path, max_bytes: usize) -> Result<Vec<u8>, InterpreterError> {
    let (file, file_len) = open_regular_file(path)?;
    if file_len > max_bytes as u64 {
        return Err(doc_err(
            path,
            format!("web document size {file_len} bytes exceeds limit of {max_bytes} bytes"),
        ));
    }
    let mut bytes = Vec::with_capacity((file_len as usize).min(64 * 1024));
    file.take(max_bytes as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        return Err(doc_err(
            path,
            format!("web document exceeds limit of {max_bytes} bytes"),
        ));
    }
    Ok(bytes)
}

/// Sniffs extensionless files for HTML, MHTML, or Safari WebArchive without reading entire
/// multi-megabyte binary plists into RAM or hanging on FIFOs.
pub(super) fn sniff_web_format(
    path: &Path,
    prefix: &[u8],
    _trimmed_prefix: &[u8],
    file_len: u64,
    max_archive_bytes: usize,
) -> Option<DocumentFormat> {
    if file_len > max_archive_bytes as u64 {
        return None;
    }

    // 1. Safari binary `.webarchive`: stream top-level dictionary keys directly from `File`
    //    (reads only trailer + offset table + root keys, zero false positives from payloads).
    if prefix.starts_with(b"bplist00") {
        let (file, _) = open_regular_file(path).ok()?;
        return sniff_plist_has_web_main_resource(file).then_some(DocumentFormat::WebArchive);
    }

    let head_bytes = read_file_head(path, 4096)?;
    let trimmed_head = super::strip_utf8_bom_and_ws(&head_bytes);

    // 2. XML plist `.webarchive`: requires explicit `<!DOCTYPE plist` or `<plist` header and a
    //    real top-level `WebMainResource` dictionary key.
    if looks_like_xml_plist_head(trimmed_head) {
        let (file, _) = open_regular_file(path).ok()?;
        if sniff_plist_has_web_main_resource(BufReader::new(file)) {
            return Some(DocumentFormat::WebArchive);
        }
        return None;
    }

    // 3. HTML: inspect after leading BOM, whitespace, HTML comments (e.g. Mark of the Web), and
    //    optional `<?xml ...?>` declaration.
    if looks_like_html_head(trimmed_head) {
        return Some(DocumentFormat::Html);
    }

    // 4. MHTML: anchored RFC 5322 `MIME-Version:` + `Content-Type: multipart/related` headers.
    if looks_like_mhtml_headers(&head_bytes) {
        return Some(DocumentFormat::Mhtml);
    }

    None
}

fn read_file_head(path: &Path, cap: usize) -> Option<Vec<u8>> {
    let (file, _) = open_regular_file(path).ok()?;
    let mut buf = Vec::with_capacity(cap.min(4096));
    file.take(cap as u64).read_to_end(&mut buf).ok()?;
    Some(buf)
}

fn starts_with_ascii_ci(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && haystack[..needle.len()].eq_ignore_ascii_case(needle)
}

fn starts_with_html_tag(trimmed: &[u8]) -> bool {
    if !starts_with_ascii_ci(trimmed, b"<html") {
        return false;
    }
    match trimmed.get(5) {
        Some(&b) => b.is_ascii_whitespace() || b == b'>' || b == b'/',
        None => false,
    }
}

fn looks_like_html_head(mut s: &[u8]) -> bool {
    // Skip leading whitespace, HTML comments (`<!-- saved from url=... -->`), and optional `<?xml ...?>`.
    for _ in 0..16 {
        s = trim_ascii_ws_start(s);
        if s.starts_with(b"<!--") {
            let Some(after) = skip_html_comment_bytes(s) else {
                return false;
            };
            s = after;
        } else if starts_with_ascii_ci(s, b"<?xml") {
            let Some(end) = find_bytes(&s[5..], b"?>") else {
                return false;
            };
            s = &s[5 + end + 2..];
        } else {
            break;
        }
    }
    starts_with_ascii_ci(s, b"<!doctype html") || starts_with_html_tag(s)
}

fn looks_like_xml_plist_head(trimmed: &[u8]) -> bool {
    if starts_with_ascii_ci(trimmed, b"<!doctype plist") || starts_with_ascii_ci(trimmed, b"<plist")
    {
        return true;
    }
    if starts_with_ascii_ci(trimmed, b"<?xml") {
        let lower = String::from_utf8_lossy(trimmed).to_ascii_lowercase();
        return lower.contains("<!doctype plist") || lower.contains("<plist");
    }
    false
}

fn trim_ascii_ws_start(mut s: &[u8]) -> &[u8] {
    while let Some((&b, rest)) = s.split_first() {
        if b.is_ascii_whitespace() {
            s = rest;
        } else {
            break;
        }
    }
    s
}

/// Skips an HTML comment starting at `s` (`<!--...`), handling HTML5 abrupt-closing `<!-->` and
/// `<!--->`. Returns remaining slice after the comment, or `None` if unclosed.
fn skip_html_comment_bytes(s: &[u8]) -> Option<&[u8]> {
    let rest = s.strip_prefix(b"<!--")?;
    if let Some(after) = rest.strip_prefix(b">") {
        return Some(after);
    }
    if let Some(after) = rest.strip_prefix(b"->") {
        return Some(after);
    }
    let end = find_bytes(rest, b"-->")?;
    Some(&rest[end + 3..])
}

/// Requires anchored RFC 5322 `MIME-Version:` and `Content-Type:` lines (with `multipart/related`
/// in the `Content-Type` header value, including folded continuation lines) before the first blank
/// line.
fn looks_like_mhtml_headers(head: &[u8]) -> bool {
    let stripped = head.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(head);
    let text = String::from_utf8_lossy(stripped);
    let mut has_mime_version = false;
    let mut in_content_type = false;
    let mut has_multipart_related = false;

    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if line.starts_with([' ', '\t']) {
            if in_content_type && line.to_ascii_lowercase().contains("multipart/related") {
                has_multipart_related = true;
            }
            continue;
        }
        in_content_type = false;
        let Some((name, val)) = line.split_once(':') else {
            return false;
        };
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            return false;
        }
        if name.eq_ignore_ascii_case("mime-version") {
            has_mime_version = true;
        } else if name.eq_ignore_ascii_case("content-type") {
            in_content_type = true;
            if val.to_ascii_lowercase().contains("multipart/related") {
                has_multipart_related = true;
            }
        }
    }
    has_mime_version && has_multipart_related
}

const FOUND_WEBARCHIVE_SENTINEL: &str = "__eidx_found_web_main_resource__";

struct PlistBudget {
    remaining_nodes: usize,
    remaining_bytes: usize,
    subframes_seen: usize,
    max_entry_bytes: usize,
}

impl PlistBudget {
    fn charge_node<E: de::Error>(&mut self) -> Result<(), E> {
        if self.remaining_nodes == 0 {
            return Err(E::custom(format!(
                "Safari .webarchive exceeds plist node limit ({MAX_PLIST_EVENTS})"
            )));
        }
        self.remaining_nodes -= 1;
        Ok(())
    }

    fn charge_bytes<E: de::Error>(&mut self, n: usize) -> Result<(), E> {
        if n > self.remaining_bytes {
            return Err(E::custom(
                "Safari .webarchive decoded payload exceeds limit",
            ));
        }
        self.remaining_bytes -= n;
        Ok(())
    }
}

struct BoundedSkip<'a> {
    budget: &'a mut PlistBudget,
    depth: usize,
}

impl<'de> DeserializeSeed<'de> for BoundedSkip<'_> {
    type Value = ();

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for BoundedSkip<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("any bounded plist value")
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<(), E> {
        self.budget.charge_node()
    }
    fn visit_i64<E: de::Error>(self, _: i64) -> Result<(), E> {
        self.budget.charge_node()
    }
    fn visit_u64<E: de::Error>(self, _: u64) -> Result<(), E> {
        self.budget.charge_node()
    }
    fn visit_f64<E: de::Error>(self, _: f64) -> Result<(), E> {
        self.budget.charge_node()
    }
    fn visit_str<E: de::Error>(self, v: &str) -> Result<(), E> {
        self.budget.charge_node()?;
        self.budget.charge_bytes(v.len())
    }
    fn visit_string<E: de::Error>(self, v: String) -> Result<(), E> {
        self.budget.charge_node()?;
        self.budget.charge_bytes(v.len())
    }
    fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<(), E> {
        self.budget.charge_node()?;
        self.budget.charge_bytes(v.len())
    }
    fn visit_byte_buf<E: de::Error>(self, v: Vec<u8>) -> Result<(), E> {
        self.budget.charge_node()?;
        self.budget.charge_bytes(v.len())
    }
    fn visit_unit<E: de::Error>(self) -> Result<(), E> {
        self.budget.charge_node()
    }
    fn visit_none<E: de::Error>(self) -> Result<(), E> {
        self.budget.charge_node()
    }
    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        self.deserialize(deserializer)
    }
    fn visit_newtype_struct<D: Deserializer<'de>>(self, deserializer: D) -> Result<(), D::Error> {
        self.deserialize(deserializer)
    }
    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        self.budget.charge_node()?;
        if self.depth >= MAX_PLIST_DEPTH {
            return Err(de::Error::custom(format!(
                "Safari .webarchive exceeds plist nesting limit ({MAX_PLIST_DEPTH})"
            )));
        }
        while seq
            .next_element_seed(BoundedSkip {
                budget: self.budget,
                depth: self.depth + 1,
            })?
            .is_some()
        {}
        Ok(())
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        self.budget.charge_node()?;
        if self.depth >= MAX_PLIST_DEPTH {
            return Err(de::Error::custom(format!(
                "Safari .webarchive exceeds plist nesting limit ({MAX_PLIST_DEPTH})"
            )));
        }
        while map
            .next_key_seed(BoundedSkip {
                budget: self.budget,
                depth: self.depth + 1,
            })?
            .is_some()
        {
            map.next_value_seed(BoundedSkip {
                budget: self.budget,
                depth: self.depth + 1,
            })?;
        }
        Ok(())
    }
}

struct SniffWebArchive;

impl<'de> Deserialize<'de> for SniffWebArchive {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RootKeySniffer;
        impl<'de> Visitor<'de> for RootKeySniffer {
            type Value = SniffWebArchive;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("top-level plist dictionary")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<SniffWebArchive, A::Error> {
                let mut budget = PlistBudget {
                    remaining_nodes: SNIFF_PLIST_EVENTS,
                    remaining_bytes: SNIFF_PLIST_BYTES,
                    subframes_seen: 0,
                    max_entry_bytes: SNIFF_PLIST_BYTES,
                };
                while let Some(key) = map.next_key_seed(BoundedKeySeed {
                    budget: &mut budget,
                })? {
                    if key == "WebMainResource" {
                        return Err(de::Error::custom(FOUND_WEBARCHIVE_SENTINEL));
                    }
                    map.next_value_seed(BoundedSkip {
                        budget: &mut budget,
                        depth: 1,
                    })?;
                }
                Ok(SniffWebArchive)
            }
        }
        deserializer.deserialize_map(RootKeySniffer)
    }
}

struct BoundedKeySeed<'a> {
    budget: &'a mut PlistBudget,
}

impl<'de> DeserializeSeed<'de> for BoundedKeySeed<'_> {
    type Value = String;
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<String, D::Error> {
        struct KeyVisitor<'a>(&'a mut PlistBudget);
        impl<'de> Visitor<'de> for KeyVisitor<'_> {
            type Value = String;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("plist dictionary key string")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<String, E> {
                self.0.charge_node()?;
                self.0.charge_bytes(v.len())?;
                let mut bounded = String::new();
                push_bounded(&mut bounded, v, 256);
                Ok(bounded)
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<String, E> {
                self.visit_str(&v)
            }
        }
        deserializer.deserialize_str(KeyVisitor(self.budget))
    }
}

/// Streams plist events via `plist::from_reader` with tight bounds to detect a top-level
/// dictionary key `"WebMainResource"` without reading or allocating the rest of the archive.
fn sniff_plist_has_web_main_resource<R: Read + Seek>(reader: R) -> bool {
    match plist::from_reader::<_, SniffWebArchive>(reader) {
        Err(err) => err.to_string().contains(FOUND_WEBARCHIVE_SENTINEL),
        Ok(_) => false,
    }
}

pub(super) fn extract_html(
    path: &Path,
    limits: ExtractionLimits,
) -> Result<String, InterpreterError> {
    let bytes = read_bounded_regular_file(path, limits.max_total_decompressed_bytes)?;
    Ok(extract_html_bytes(&bytes, limits.max_output_bytes))
}

/// Extract clean text from in-memory HTML bytes using the bounded linear-time HTML5 scanner.
pub(crate) fn extract_html_bytes(bytes: &[u8], max_output_bytes: usize) -> String {
    let mut out = String::new();
    extract_html_from_bytes(bytes, None, None, None, true, &mut out, max_output_bytes);
    out
}

/// Pre-checks the outer multipart boundary occurrence count before invoking `mailparse::parse_mail`
/// so a crafted 32 MiB MHTML containing millions of tiny `--boundary` parts cannot exhaust memory.
fn check_mhtml_boundary_budget(bytes: &[u8], path: &Path) -> Result<(), InterpreterError> {
    let head = &bytes[..bytes.len().min(16 * 1024)];
    let text = String::from_utf8_lossy(head);
    let mut header_val = String::new();
    let mut in_ct = false;
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if line.is_empty() {
            break;
        }
        if line.starts_with([' ', '\t']) {
            if in_ct {
                header_val.push(' ');
                header_val.push_str(line.trim());
            }
            continue;
        }
        in_ct = false;
        if let Some((name, val)) = line.split_once(':')
            && name.eq_ignore_ascii_case("content-type")
        {
            in_ct = true;
            header_val.clear();
            header_val.push_str(val.trim());
        }
    }
    let Some(boundary) = extract_header_param(&header_val, "boundary") else {
        return Ok(());
    };
    if boundary.is_empty() || boundary.len() > 200 {
        return Ok(());
    }
    let mut needle = Vec::with_capacity(boundary.len() + 2);
    needle.extend_from_slice(b"--");
    needle.extend_from_slice(boundary.as_bytes());
    let mut count = 0usize;
    let mut pos = 0usize;
    while pos + needle.len() <= bytes.len() {
        let Some(rel) = find_bytes(&bytes[pos..], &needle) else {
            break;
        };
        let hit = pos + rel;
        if hit == 0 || bytes[hit - 1] == b'\n' {
            count += 1;
            if count > MAX_MHTML_BOUNDARY_OCCURRENCES {
                return Err(doc_err(
                    path,
                    format!(
                        "MHTML archive exceeds boundary part limit ({MAX_MHTML_BOUNDARY_OCCURRENCES})"
                    ),
                ));
            }
        }
        pos = hit + needle.len();
    }
    Ok(())
}

fn extract_header_param(header: &str, wanted: &str) -> Option<String> {
    for segment in header.split(';').skip(1) {
        let Some((k, v)) = segment.split_once('=') else {
            continue;
        };
        if !k.trim().eq_ignore_ascii_case(wanted) {
            continue;
        }
        let val = v.trim();
        let unquoted = if let Some(rest) = val.strip_prefix('"') {
            rest.split('"').next().unwrap_or("")
        } else if let Some(rest) = val.strip_prefix('\'') {
            rest.split('\'').next().unwrap_or("")
        } else {
            val.split_whitespace().next().unwrap_or("")
        };
        let trimmed = unquoted.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

pub(super) fn extract_mhtml(
    path: &Path,
    limits: ExtractionLimits,
) -> Result<String, InterpreterError> {
    let raw_bytes = read_bounded_regular_file(path, limits.max_total_decompressed_bytes)?;
    let bytes = raw_bytes
        .strip_prefix(&[0xEF, 0xBB, 0xBF])
        .unwrap_or(&raw_bytes);
    check_mhtml_boundary_budget(bytes, path)?;

    let parsed = mailparse::parse_mail(bytes)
        .map_err(|e| doc_err(path, format!("invalid MHTML MIME structure: {e}")))?;
    if parsed.headers.is_empty() {
        return Err(doc_err(path, "invalid MHTML archive: missing MIME headers"));
    }
    let has_mime_header = parsed.headers.get_first_header("Content-Type").is_some()
        || parsed.headers.get_first_header("MIME-Version").is_some();
    if !has_mime_header {
        return Err(doc_err(
            path,
            "invalid MHTML archive: missing Content-Type or MIME-Version header",
        ));
    }

    let top_subject = parsed
        .headers
        .get_first_value("Subject")
        .map(|s| collapse_ws(&s))
        .filter(|s| !s.is_empty());
    let top_snapshot_url = parsed
        .headers
        .get_first_value("Snapshot-Content-Location")
        .and_then(|u| sanitize_http_url(&u));
    let top_content_url = parsed
        .headers
        .get_first_value("Content-Location")
        .and_then(|u| sanitize_http_url(&u));

    let start_cid = if parsed
        .ctype
        .mimetype
        .eq_ignore_ascii_case("multipart/related")
    {
        parsed
            .ctype
            .params
            .get("start")
            .map(|s| normalize_cid(s))
            .filter(|s| !s.is_empty())
    } else {
        None
    };

    let mut seen_parts = 0usize;
    let mut start_match: Option<&ParsedMail<'_>> = None;
    let mut first_html: Option<&ParsedMail<'_>> = None;
    find_mhtml_root_part(
        &parsed,
        0,
        &mut seen_parts,
        start_cid.as_deref(),
        &mut start_match,
        &mut first_html,
    );

    let root_part = start_match
        .or(first_html)
        .ok_or_else(|| doc_err(path, "MHTML archive contains no HTML document part"))?;

    let decoded = root_part
        .get_body_raw()
        .map_err(|e| doc_err(path, format!("failed to decode MHTML HTML body: {e}")))?;
    if decoded.len() > limits.max_entry_bytes {
        return Err(doc_err(
            path,
            format!(
                "MHTML HTML body ({} bytes) exceeds limit of {} bytes",
                decoded.len(),
                limits.max_entry_bytes
            ),
        ));
    }

    let charset = root_part.ctype.params.get("charset").map(String::as_str);
    // Filter each URL candidate through `sanitize_http_url` BEFORE falling back so a `cid:...`
    // root-part `Content-Location` never shadows a valid HTTP(S) `Snapshot-Content-Location`.
    let resolved_url = root_part
        .headers
        .get_first_value("Content-Location")
        .and_then(|u| sanitize_http_url(&u))
        .or(top_snapshot_url)
        .or(top_content_url);
    let mime = root_part.ctype.mimetype.to_ascii_lowercase();

    let mut out = String::new();
    if mime == "text/plain" {
        emit_plain_archive_text(
            &decoded,
            charset,
            top_subject.as_deref(),
            resolved_url.as_deref(),
            true,
            &mut out,
            limits.max_output_bytes,
        );
    } else {
        extract_html_from_bytes(
            &decoded,
            charset,
            top_subject.as_deref(),
            resolved_url.as_deref(),
            true,
            &mut out,
            limits.max_output_bytes,
        );
    }
    Ok(out)
}

fn normalize_cid(raw: &str) -> String {
    raw.trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
        .to_string()
}

fn is_html_mime(mime: &str) -> bool {
    let lower = mime.trim().to_ascii_lowercase();
    let base = lower.split(';').next().unwrap_or(&lower).trim();
    matches!(base, "text/html" | "application/xhtml+xml")
}

fn find_mhtml_root_part<'a>(
    part: &'a ParsedMail<'a>,
    depth: usize,
    seen_parts: &mut usize,
    start_cid: Option<&str>,
    start_match: &mut Option<&'a ParsedMail<'a>>,
    first_html: &mut Option<&'a ParsedMail<'a>>,
) {
    if depth > MAX_MHTML_DEPTH || *seen_parts >= MAX_MHTML_PARTS || start_match.is_some() {
        return;
    }
    *seen_parts += 1;

    if part.subparts.is_empty() {
        let mime = part.ctype.mimetype.as_str();
        let is_html = is_html_mime(mime);
        let is_plain = mime.eq_ignore_ascii_case("text/plain");
        if let Some(wanted) = start_cid
            && (is_html || is_plain)
            && let Some(cid) = part.headers.get_first_value("Content-ID")
            && normalize_cid(&cid).eq_ignore_ascii_case(wanted)
        {
            *start_match = Some(part);
            return;
        }
        if first_html.is_none() && is_html {
            *first_html = Some(part);
        }
        return;
    }

    for sub in &part.subparts {
        find_mhtml_root_part(
            sub,
            depth + 1,
            seen_parts,
            start_cid,
            start_match,
            first_html,
        );
        if start_match.is_some() || *seen_parts >= MAX_MHTML_PARTS {
            break;
        }
    }
}

#[derive(Default)]
struct WebResource {
    data: Option<Vec<u8>>,
    mime_type: Option<String>,
    encoding: Option<String>,
    url: Option<String>,
}

struct WebArchiveNode {
    main_resource: Option<WebResource>,
    subframes: Vec<WebArchiveNode>,
}

thread_local! {
    static ACTIVE_PLIST_LIMITS: Cell<(usize, usize)> = const { Cell::new((16 * 1024 * 1024, 32 * 1024 * 1024)) };
}

struct PlistLimitsGuard((usize, usize));

impl Drop for PlistLimitsGuard {
    fn drop(&mut self) {
        ACTIVE_PLIST_LIMITS.with(|c| c.set(self.0));
    }
}

struct BoundedStringSeed<'a> {
    budget: &'a mut PlistBudget,
    cap: usize,
}

impl<'de> DeserializeSeed<'de> for BoundedStringSeed<'_> {
    type Value = Option<String>;
    fn deserialize<D: Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Option<String>, D::Error> {
        struct OptStrVisitor<'a> {
            budget: &'a mut PlistBudget,
            cap: usize,
        }
        impl<'de> Visitor<'de> for OptStrVisitor<'_> {
            type Value = Option<String>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("plist string")
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Option<String>, E> {
                self.budget.charge_node()?;
                self.budget.charge_bytes(v.len())?;
                let mut bounded = String::new();
                push_bounded(&mut bounded, v, self.cap);
                Ok(Some(bounded))
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Option<String>, E> {
                self.visit_str(&v)
            }
            fn visit_bool<E: de::Error>(self, _: bool) -> Result<Option<String>, E> {
                self.budget.charge_node()?;
                Ok(None)
            }
            fn visit_i64<E: de::Error>(self, _: i64) -> Result<Option<String>, E> {
                self.budget.charge_node()?;
                Ok(None)
            }
            fn visit_u64<E: de::Error>(self, _: u64) -> Result<Option<String>, E> {
                self.budget.charge_node()?;
                Ok(None)
            }
            fn visit_f64<E: de::Error>(self, _: f64) -> Result<Option<String>, E> {
                self.budget.charge_node()?;
                Ok(None)
            }
            fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<Option<String>, E> {
                self.budget.charge_node()?;
                self.budget.charge_bytes(v.len())?;
                Ok(None)
            }
            fn visit_byte_buf<E: de::Error>(self, v: Vec<u8>) -> Result<Option<String>, E> {
                self.visit_bytes(&v)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Option<String>, A::Error> {
                BoundedSkip {
                    budget: self.budget,
                    depth: 2,
                }
                .visit_seq(seq)?;
                Ok(None)
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Option<String>, A::Error> {
                BoundedSkip {
                    budget: self.budget,
                    depth: 2,
                }
                .visit_map(map)?;
                Ok(None)
            }
        }
        deserializer.deserialize_any(OptStrVisitor {
            budget: self.budget,
            cap: self.cap,
        })
    }
}

struct BoundedDataSeed<'a> {
    budget: &'a mut PlistBudget,
}

impl<'de> DeserializeSeed<'de> for BoundedDataSeed<'_> {
    type Value = Option<Vec<u8>>;
    fn deserialize<D: Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Option<Vec<u8>>, D::Error> {
        struct DataVisitor<'a>(&'a mut PlistBudget);
        impl<'de> Visitor<'de> for DataVisitor<'_> {
            type Value = Option<Vec<u8>>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("plist binary data")
            }
            fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<Option<Vec<u8>>, E> {
                self.0.charge_node()?;
                if v.len() > self.0.max_entry_bytes {
                    return Err(E::custom(format!(
                        "WebMainResource data ({} bytes) exceeds limit of {} bytes",
                        v.len(),
                        self.0.max_entry_bytes
                    )));
                }
                self.0.charge_bytes(v.len())?;
                Ok(Some(v.to_vec()))
            }
            fn visit_byte_buf<E: de::Error>(self, v: Vec<u8>) -> Result<Option<Vec<u8>>, E> {
                self.0.charge_node()?;
                if v.len() > self.0.max_entry_bytes {
                    return Err(E::custom(format!(
                        "WebMainResource data ({} bytes) exceeds limit of {} bytes",
                        v.len(),
                        self.0.max_entry_bytes
                    )));
                }
                self.0.charge_bytes(v.len())?;
                Ok(Some(v))
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Option<Vec<u8>>, E> {
                self.0.charge_node()?;
                self.0.charge_bytes(v.len())?;
                Ok(None)
            }
            fn visit_string<E: de::Error>(self, v: String) -> Result<Option<Vec<u8>>, E> {
                self.visit_str(&v)
            }
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Option<Vec<u8>>, A::Error> {
                BoundedSkip {
                    budget: self.0,
                    depth: 2,
                }
                .visit_seq(seq)?;
                Ok(None)
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Option<Vec<u8>>, A::Error> {
                BoundedSkip {
                    budget: self.0,
                    depth: 2,
                }
                .visit_map(map)?;
                Ok(None)
            }
        }
        deserializer.deserialize_any(DataVisitor(self.budget))
    }
}

struct WebResourceSeed<'a> {
    budget: &'a mut PlistBudget,
    depth: usize,
}

impl<'de> DeserializeSeed<'de> for WebResourceSeed<'_> {
    type Value = Option<WebResource>;
    fn deserialize<D: Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Option<WebResource>, D::Error> {
        struct ResVisitor<'a> {
            budget: &'a mut PlistBudget,
            depth: usize,
        }
        impl<'de> Visitor<'de> for ResVisitor<'_> {
            type Value = Option<WebResource>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("WebMainResource dictionary")
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Option<WebResource>, A::Error> {
                self.budget.charge_node()?;
                if self.depth >= MAX_PLIST_DEPTH {
                    return Err(de::Error::custom(format!(
                        "Safari .webarchive exceeds plist nesting limit ({MAX_PLIST_DEPTH})"
                    )));
                }
                let mut res = WebResource::default();
                while let Some(key) = map.next_key_seed(BoundedKeySeed {
                    budget: self.budget,
                })? {
                    match key.as_str() {
                        "WebResourceData" => {
                            res.data = map.next_value_seed(BoundedDataSeed {
                                budget: self.budget,
                            })?;
                        }
                        "WebResourceMIMEType" => {
                            res.mime_type = map.next_value_seed(BoundedStringSeed {
                                budget: self.budget,
                                cap: 256,
                            })?;
                        }
                        "WebResourceTextEncodingName" => {
                            res.encoding = map.next_value_seed(BoundedStringSeed {
                                budget: self.budget,
                                cap: 128,
                            })?;
                        }
                        "WebResourceURL" => {
                            res.url = map.next_value_seed(BoundedStringSeed {
                                budget: self.budget,
                                cap: META_FIELD_CAP,
                            })?;
                        }
                        _ => {
                            map.next_value_seed(BoundedSkip {
                                budget: self.budget,
                                depth: self.depth + 1,
                            })?;
                        }
                    }
                }
                Ok(Some(res))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Option<WebResource>, A::Error> {
                BoundedSkip {
                    budget: self.budget,
                    depth: self.depth,
                }
                .visit_seq(seq)?;
                Ok(None)
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Option<WebResource>, E> {
                self.budget.charge_node()?;
                self.budget.charge_bytes(v.len())?;
                Ok(None)
            }
            fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<Option<WebResource>, E> {
                self.budget.charge_node()?;
                self.budget.charge_bytes(v.len())?;
                Ok(None)
            }
        }
        deserializer.deserialize_any(ResVisitor {
            budget: self.budget,
            depth: self.depth,
        })
    }
}

struct SubframesSeed<'a> {
    budget: &'a mut PlistBudget,
    archive_depth: usize,
    plist_depth: usize,
}

impl<'de> DeserializeSeed<'de> for SubframesSeed<'_> {
    type Value = Vec<WebArchiveNode>;
    fn deserialize<D: Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Vec<WebArchiveNode>, D::Error> {
        struct SubsVisitor<'a> {
            budget: &'a mut PlistBudget,
            archive_depth: usize,
            plist_depth: usize,
        }
        impl<'de> Visitor<'de> for SubsVisitor<'_> {
            type Value = Vec<WebArchiveNode>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("WebSubframeArchives array")
            }
            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Vec<WebArchiveNode>, A::Error> {
                self.budget.charge_node()?;
                if self.plist_depth >= MAX_PLIST_DEPTH {
                    return Err(de::Error::custom(format!(
                        "Safari .webarchive exceeds plist nesting limit ({MAX_PLIST_DEPTH})"
                    )));
                }
                let mut out = Vec::new();
                while let Some(elem) = if self.budget.subframes_seen < MAX_WEBARCHIVE_SUBFRAMES {
                    self.budget.subframes_seen += 1;
                    seq.next_element_seed(WebArchiveNodeSeed {
                        budget: self.budget,
                        archive_depth: self.archive_depth,
                        plist_depth: self.plist_depth + 1,
                    })?
                } else {
                    seq.next_element_seed(BoundedSkip {
                        budget: self.budget,
                        depth: self.plist_depth + 1,
                    })?
                    .map(|()| None)
                } {
                    if let Some(node) = elem {
                        out.push(node);
                    }
                }
                Ok(out)
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Vec<WebArchiveNode>, A::Error> {
                BoundedSkip {
                    budget: self.budget,
                    depth: self.plist_depth,
                }
                .visit_map(map)?;
                Ok(Vec::new())
            }
        }
        deserializer.deserialize_any(SubsVisitor {
            budget: self.budget,
            archive_depth: self.archive_depth,
            plist_depth: self.plist_depth,
        })
    }
}

struct WebArchiveNodeSeed<'a> {
    budget: &'a mut PlistBudget,
    archive_depth: usize,
    plist_depth: usize,
}

impl<'de> DeserializeSeed<'de> for WebArchiveNodeSeed<'_> {
    type Value = Option<WebArchiveNode>;
    fn deserialize<D: Deserializer<'de>>(
        self,
        deserializer: D,
    ) -> Result<Option<WebArchiveNode>, D::Error> {
        struct NodeVisitor<'a> {
            budget: &'a mut PlistBudget,
            archive_depth: usize,
            plist_depth: usize,
        }
        impl<'de> Visitor<'de> for NodeVisitor<'_> {
            type Value = Option<WebArchiveNode>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("Safari .webarchive dictionary")
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Option<WebArchiveNode>, A::Error> {
                self.budget.charge_node()?;
                if self.plist_depth >= MAX_PLIST_DEPTH {
                    return Err(de::Error::custom(format!(
                        "Safari .webarchive exceeds plist nesting limit ({MAX_PLIST_DEPTH})"
                    )));
                }
                let mut main_resource = None;
                let mut subframes = Vec::new();
                while let Some(key) = map.next_key_seed(BoundedKeySeed {
                    budget: self.budget,
                })? {
                    match key.as_str() {
                        "WebMainResource" => {
                            main_resource = map.next_value_seed(WebResourceSeed {
                                budget: self.budget,
                                depth: self.plist_depth + 1,
                            })?;
                        }
                        "WebSubframeArchives" if self.archive_depth < MAX_WEBARCHIVE_DEPTH => {
                            subframes = map.next_value_seed(SubframesSeed {
                                budget: self.budget,
                                archive_depth: self.archive_depth + 1,
                                plist_depth: self.plist_depth + 1,
                            })?;
                        }
                        _ => {
                            map.next_value_seed(BoundedSkip {
                                budget: self.budget,
                                depth: self.plist_depth + 1,
                            })?;
                        }
                    }
                }
                Ok(Some(WebArchiveNode {
                    main_resource,
                    subframes,
                }))
            }
            fn visit_seq<A: SeqAccess<'de>>(
                self,
                seq: A,
            ) -> Result<Option<WebArchiveNode>, A::Error> {
                BoundedSkip {
                    budget: self.budget,
                    depth: self.plist_depth,
                }
                .visit_seq(seq)?;
                Ok(None)
            }
            fn visit_str<E: de::Error>(self, v: &str) -> Result<Option<WebArchiveNode>, E> {
                self.budget.charge_node()?;
                self.budget.charge_bytes(v.len())?;
                Ok(None)
            }
            fn visit_bytes<E: de::Error>(self, v: &[u8]) -> Result<Option<WebArchiveNode>, E> {
                self.budget.charge_node()?;
                self.budget.charge_bytes(v.len())?;
                Ok(None)
            }
        }
        deserializer.deserialize_any(NodeVisitor {
            budget: self.budget,
            archive_depth: self.archive_depth,
            plist_depth: self.plist_depth,
        })
    }
}

struct WebArchiveRoot(Option<WebArchiveNode>);

impl<'de> Deserialize<'de> for WebArchiveRoot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let (max_entry_bytes, max_total_bytes) = ACTIVE_PLIST_LIMITS.with(Cell::get);
        let mut budget = PlistBudget {
            remaining_nodes: MAX_PLIST_EVENTS,
            remaining_bytes: max_total_bytes,
            subframes_seen: 0,
            max_entry_bytes,
        };
        let node = WebArchiveNodeSeed {
            budget: &mut budget,
            archive_depth: 0,
            plist_depth: 0,
        }
        .deserialize(deserializer)?;
        Ok(Self(node))
    }
}

fn parse_webarchive_bytes(
    bytes: &[u8],
    path: &Path,
    limits: ExtractionLimits,
) -> Result<WebArchiveNode, InterpreterError> {
    let prev = ACTIVE_PLIST_LIMITS
        .with(|c| c.replace((limits.max_entry_bytes, limits.max_total_decompressed_bytes)));
    let _guard = PlistLimitsGuard(prev);
    let parsed: WebArchiveRoot = plist::from_reader(Cursor::new(bytes))
        .map_err(|e| doc_err(path, format!("invalid Safari .webarchive plist: {e}")))?;
    parsed.0.ok_or_else(|| {
        doc_err(
            path,
            "invalid Safari .webarchive: expected top-level dictionary",
        )
    })
}

pub(super) fn extract_webarchive(
    path: &Path,
    limits: ExtractionLimits,
) -> Result<String, InterpreterError> {
    let bytes = read_bounded_regular_file(path, limits.max_total_decompressed_bytes)?;
    let root = parse_webarchive_bytes(&bytes, path, limits)?;
    let mut out = String::new();
    emit_webarchive_node(&root, path, limits, true, &mut out)?;
    Ok(out)
}

fn emit_webarchive_node(
    node: &WebArchiveNode,
    path: &Path,
    limits: ExtractionLimits,
    is_root: bool,
    out: &mut String,
) -> Result<(), InterpreterError> {
    let Some(ref main) = node.main_resource else {
        if is_root {
            return Err(doc_err(
                path,
                "invalid Safari .webarchive: missing WebMainResource",
            ));
        }
        return Ok(());
    };
    let Some(ref data) = main.data else {
        if is_root {
            return Err(doc_err(
                path,
                "invalid Safari .webarchive: missing WebResourceData",
            ));
        }
        return Ok(());
    };

    let mime_raw = main.mime_type.as_deref().unwrap_or("text/html");
    let mime = mime_raw
        .trim()
        .split(';')
        .next()
        .unwrap_or(mime_raw)
        .trim()
        .to_ascii_lowercase();

    if !is_root && !out.is_empty() && !out.ends_with('\n') {
        push_char_bounded(out, '\n', limits.max_output_bytes);
    }

    if is_html_mime(&mime) {
        extract_html_from_bytes(
            data,
            main.encoding.as_deref(),
            None,
            main.url.as_deref(),
            is_root,
            out,
            limits.max_output_bytes,
        );
    } else if mime == "text/plain" {
        emit_plain_archive_text(
            data,
            main.encoding.as_deref(),
            None,
            main.url.as_deref(),
            is_root,
            out,
            limits.max_output_bytes,
        );
    } else if is_root {
        return Err(doc_err(
            path,
            format!("unsupported Safari .webarchive WebMainResource MIME type '{mime}'"),
        ));
    }

    for subframe in &node.subframes {
        if out.len() >= limits.max_output_bytes {
            break;
        }
        let _ = emit_webarchive_node(subframe, path, limits, false, out);
    }
    Ok(())
}

fn emit_plain_archive_text(
    bytes: &[u8],
    charset_hint: Option<&str>,
    title_fallback: Option<&str>,
    url_hint: Option<&str>,
    include_metadata: bool,
    out: &mut String,
    max_output: usize,
) {
    if include_metadata {
        if let Some(title) = title_fallback.map(collapse_ws).filter(|s| !s.is_empty()) {
            push_metadata_line(out, "Title", &title, max_output);
        }
        if let Some(url) = url_hint.and_then(sanitize_http_url) {
            push_metadata_line(out, "URL", &url, max_output);
        }
    }
    let decoded = decode_html_bytes(bytes, charset_hint);
    push_bounded(out, &decoded, max_output);
}

fn sanitize_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > META_FIELD_CAP || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    let parsed = Url::parse(trimmed).ok()?;
    if !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }
    Some(parsed.to_string())
}

fn decode_html_bytes<'a>(bytes: &'a [u8], charset_hint: Option<&str>) -> Cow<'a, str> {
    // HTML5 §13.2.3.2: BOM takes highest precedence.
    if let Some((enc, bom_len)) = encoding_rs::Encoding::for_bom(bytes) {
        let (decoded, _, _) = enc.decode(&bytes[bom_len..]);
        return decoded;
    }
    if let Some(label) = charset_hint
        && let Some(enc) = encoding_rs::Encoding::for_label(label.trim().as_bytes())
    {
        let (decoded, _, _) = enc.decode(bytes);
        return decoded;
    }
    if let Some(enc) = sniff_meta_charset(bytes) {
        let (decoded, _, _) = enc.decode(bytes);
        return decoded;
    }
    String::from_utf8_lossy(bytes)
}

/// Sniffs `<meta charset="...">` or `<meta http-equiv="content-type" content="...charset=...">`
/// within the first 4 KiB of raw bytes, skipping comments and `<script>`/`<style>` raw text and
/// mapping UTF-16 labels to UTF-8 per WHATWG HTML5 §13.2.3.3.
fn sniff_meta_charset(bytes: &[u8]) -> Option<&'static encoding_rs::Encoding> {
    let head = &bytes[..bytes.len().min(4096)];
    let text = String::from_utf8_lossy(head);
    let mut i = 0usize;
    let raw = text.as_bytes();
    while i < raw.len() {
        let Some(rel_lt) = raw[i..].iter().position(|&b| b == b'<') else {
            break;
        };
        let tag_start = i + rel_lt;
        if raw[tag_start..].starts_with(b"<!--") {
            let Some(after) = skip_html_comment_bytes(&raw[tag_start..]) else {
                break;
            };
            i = raw.len() - after.len();
            continue;
        }
        let Some(tag_end) = find_tag_end(raw, tag_start) else {
            i = tag_start + 1;
            continue;
        };
        let tag_inner = &text[tag_start + 1..tag_end];
        let trimmed = tag_inner.trim();
        let is_closing = trimmed.starts_with('/');
        let self_closing = !is_closing && is_explicit_self_closing(tag_inner);
        let name_src = trimmed.trim_start_matches('/').trim();
        let after_tag = tag_end + 1;
        if let Some((name, rest)) = split_tag_name(name_src) {
            let lower_name = name.to_ascii_lowercase();
            if !is_closing
                && !self_closing
                && matches!(
                    lower_name.as_str(),
                    "script" | "style" | "xmp" | "noembed" | "noframes"
                )
            {
                i = skip_raw_text_element(raw, after_tag, lower_name.as_bytes());
                continue;
            }
            if !is_closing && lower_name == "meta" {
                let attrs = parse_tag_attrs(rest);
                let found_enc = get_attr(&attrs, "charset")
                    .and_then(|cs| encoding_rs::Encoding::for_label(cs.trim().as_bytes()))
                    .or_else(|| {
                        get_attr(&attrs, "http-equiv")
                            .filter(|v| v.trim().eq_ignore_ascii_case("content-type"))
                            .and_then(|_| get_attr(&attrs, "content"))
                            .and_then(|c| extract_charset_from_content_type(&c))
                            .and_then(|cs| encoding_rs::Encoding::for_label(cs.as_bytes()))
                    });
                if let Some(enc) = found_enc {
                    // HTML5 §13.2.3.3: an ASCII-prescanned `<meta charset="utf-16">` maps to UTF-8.
                    if enc == encoding_rs::UTF_16LE || enc == encoding_rs::UTF_16BE {
                        return Some(encoding_rs::UTF_8);
                    }
                    return Some(enc);
                }
            }
        }
        i = after_tag;
    }
    None
}

fn extract_charset_from_content_type(content: &str) -> Option<String> {
    extract_header_param(content, "charset")
}

#[derive(Default)]
struct HtmlMeta {
    title: Option<String>,
    og_title: Option<String>,
    canonical_url: Option<String>,
    author: Option<String>,
    description: Option<String>,
    og_description: Option<String>,
    keywords: Option<String>,
}

/// Single-pass, bounded HTML5 metadata + readable body extractor.
fn extract_html_from_bytes(
    bytes: &[u8],
    charset_hint: Option<&str>,
    title_fallback: Option<&str>,
    url_hint: Option<&str>,
    include_metadata: bool,
    out: &mut String,
    max_output: usize,
) {
    let remaining_budget = max_output.saturating_sub(out.len());
    if remaining_budget == 0 {
        return;
    }
    let text = decode_html_bytes(bytes, charset_hint);
    let raw = text.as_bytes();

    let mut meta = HtmlMeta::default();
    let mut body = String::new();
    let mut in_head = false;
    let mut skip_container: Option<(&'static str, usize)> = None;
    let mut i = 0usize;

    while i < raw.len() {
        if let Some(rel_lt) = raw[i..].iter().position(|&b| b == b'<') {
            if rel_lt > 0 && skip_container.is_none() && body.len() < remaining_budget {
                let seg = &text[i..i + rel_lt];
                if !in_head {
                    append_html_text(seg, &mut body, remaining_budget);
                }
            }
            let tag_start = i + rel_lt;

            // HTML comment `<!-- ... -->` (including abrupt `<!-->` and `<!--->`)
            if raw[tag_start..].starts_with(b"<!--") {
                if let Some(after) = skip_html_comment_bytes(&raw[tag_start..]) {
                    i = raw.len() - after.len();
                } else {
                    break;
                }
                continue;
            }

            // CDATA `<![CDATA[ ... ]]>`
            if raw[tag_start..].starts_with(b"<![CDATA[") {
                if let Some(end) = find_bytes(&raw[tag_start + 9..], b"]]>") {
                    if !in_head && skip_container.is_none() && body.len() < remaining_budget {
                        push_collapsed_text(
                            &text[tag_start + 9..tag_start + 9 + end],
                            &mut body,
                            remaining_budget,
                        );
                    }
                    i = tag_start + 9 + end + 3;
                } else {
                    break;
                }
                continue;
            }

            // DOCTYPE / declaration `<!...>` or processing instruction `<?...?>`
            if raw
                .get(tag_start + 1)
                .is_some_and(|&b| b == b'!' || b == b'?')
            {
                if let Some(rel_gt) = raw[tag_start + 2..].iter().position(|&b| b == b'>') {
                    i = tag_start + 2 + rel_gt + 1;
                } else {
                    break;
                }
                continue;
            }

            // Literal `<` not starting a tag (e.g. `3 < 5` in text).
            if !raw
                .get(tag_start + 1)
                .is_some_and(|&b| b == b'/' || b.is_ascii_alphabetic())
            {
                if !in_head && skip_container.is_none() && body.len() < remaining_budget {
                    push_char_bounded(&mut body, '<', remaining_budget);
                }
                i = tag_start + 1;
                continue;
            }

            let Some(tag_end) = find_tag_end(raw, tag_start) else {
                // Unclosed `<...` without `>`: treat `<` literally and advance so a single stray
                // `<word` never drops the rest of the page.
                if !in_head && skip_container.is_none() && body.len() < remaining_budget {
                    push_char_bounded(&mut body, '<', remaining_budget);
                }
                i = tag_start + 1;
                continue;
            };
            let tag_inner = &text[tag_start + 1..tag_end];
            let trimmed_inner = tag_inner.trim();
            let is_closing = trimmed_inner.starts_with('/');
            let self_closing = !is_closing && is_explicit_self_closing(tag_inner);
            let name_src = trimmed_inner.trim_start_matches('/').trim();
            let Some((raw_name, attr_rest)) = split_tag_name(name_src) else {
                i = tag_end + 1;
                continue;
            };
            let name = raw_name.to_ascii_lowercase();
            let after_tag = tag_end + 1;

            // Active skipped container (`svg`, `noscript`, `template`, `iframe`, `object`, `canvas`, `audio`, `video`).
            if let Some((skip_name, ref mut depth)) = skip_container {
                // Honor HTML5 raw-text elements (`<script>`, `<style>`) even inside skipped
                // containers so `const s = "</template>";` never closes `skip_container` early.
                if !is_closing
                    && !self_closing
                    && matches!(
                        name.as_str(),
                        "script" | "style" | "xmp" | "noembed" | "noframes"
                    )
                {
                    i = skip_raw_text_element(raw, after_tag, name.as_bytes());
                    continue;
                }
                if name == skip_name {
                    if is_closing {
                        *depth = depth.saturating_sub(1);
                        if *depth == 0 {
                            skip_container = None;
                        }
                    } else if !self_closing {
                        *depth += 1;
                    }
                }
                i = after_tag;
                continue;
            }

            // HTML5 raw-text elements (`<script>`, `<style>`, `<xmp>`, `<noembed>`, `<noframes>`):
            // scan straight to matching closing tag so `<` inside JS/CSS never breaks parsing.
            if !is_closing
                && !self_closing
                && matches!(
                    name.as_str(),
                    "script" | "style" | "xmp" | "noembed" | "noframes"
                )
            {
                i = skip_raw_text_element(raw, after_tag, name.as_bytes());
                continue;
            }

            // HTML5 RCDATA `<title>...</title>`: capture first non-empty title even inside `<head>`.
            if !is_closing && !self_closing && name == "title" {
                let (content_end, next_i) = scan_raw_text_element(raw, after_tag, b"title");
                if include_metadata && meta.title.is_none() {
                    let mut decoded_title = String::new();
                    append_html_text(
                        &text[after_tag..content_end],
                        &mut decoded_title,
                        META_FIELD_CAP,
                    );
                    let cleaned = collapse_ws(&decoded_title);
                    if !cleaned.is_empty() {
                        meta.title = Some(cleaned);
                    }
                }
                i = next_i;
                continue;
            }

            // HTML5 RCDATA `<textarea>...</textarea>`: decode body text without parsing tags inside.
            if !is_closing && !self_closing && name == "textarea" {
                let (content_end, next_i) = scan_raw_text_element(raw, after_tag, b"textarea");
                if in_head {
                    in_head = false;
                }
                if body.len() < remaining_budget {
                    push_newline_if_needed(&mut body, remaining_budget);
                    append_html_text(&text[after_tag..content_end], &mut body, remaining_budget);
                    push_newline_if_needed(&mut body, remaining_budget);
                }
                i = next_i;
                continue;
            }

            if name == "head" {
                in_head = !is_closing && !self_closing;
                i = after_tag;
                continue;
            }
            if name == "body" && !is_closing {
                in_head = false;
                i = after_tag;
                continue;
            }

            // Only parse attributes on `<meta>` and `<link>` (avoids allocating giant `data:` URIs).
            if include_metadata && !is_closing && name == "meta" {
                record_meta_tag(attr_rest, &mut meta);
                i = after_tag;
                continue;
            }
            if include_metadata && !is_closing && name == "link" {
                record_link_tag(attr_rest, &mut meta);
                i = after_tag;
                continue;
            }

            // HTML5 implicitly closes `<head>` upon encountering any non-head element (handles
            // valid HTML5 documents that omit both `</head>` and `<body>`).
            if in_head && !is_closing && !is_head_allowed_tag(&name) {
                in_head = false;
            }

            if !is_closing
                && !self_closing
                && let Some(skip_tag) = skipped_container_name(&name)
            {
                skip_container = Some((skip_tag, 1));
                i = after_tag;
                continue;
            }

            if !in_head && body.len() < remaining_budget {
                if matches!(name.as_str(), "br" | "hr") || is_html_block_tag(&name) {
                    push_newline_if_needed(&mut body, remaining_budget);
                } else if !is_closing && matches!(name.as_str(), "td" | "th") {
                    while body.ends_with(' ') {
                        body.pop();
                    }
                    if !body.is_empty() && !body.ends_with('\n') && !body.ends_with('\t') {
                        push_char_bounded(&mut body, '\t', remaining_budget);
                    }
                }
            }

            i = after_tag;
        } else {
            if !in_head && skip_container.is_none() && body.len() < remaining_budget {
                append_html_text(&text[i..], &mut body, remaining_budget);
            }
            break;
        }
    }

    if include_metadata {
        let title = meta
            .title
            .or(meta.og_title)
            .or_else(|| title_fallback.map(collapse_ws).filter(|s| !s.is_empty()));
        let url = url_hint.and_then(sanitize_http_url).or(meta.canonical_url);
        let desc = meta.description.or(meta.og_description);

        if let Some(t) = title.as_deref() {
            push_metadata_line(out, "Title", t, max_output);
        }
        if let Some(u) = url.as_deref() {
            push_metadata_line(out, "URL", u, max_output);
        }
        if let Some(a) = meta.author.as_deref() {
            push_metadata_line(out, "Author", a, max_output);
        }
        if let Some(k) = meta.keywords.as_deref() {
            push_metadata_line(out, "Keywords", k, max_output);
        }
        if let Some(d) = desc.as_deref() {
            push_metadata_line(out, "Description", d, max_output);
        }
    }

    let trimmed_body = body.trim();
    if !trimmed_body.is_empty() {
        push_newline_if_needed(out, max_output);
        push_bounded(out, trimmed_body, max_output);
        push_char_bounded(out, '\n', max_output);
    }
}

fn push_metadata_line(out: &mut String, label: &str, value: &str, max_output: usize) {
    if value.is_empty() || out.len() >= max_output {
        return;
    }
    push_bounded(out, label, max_output);
    push_bounded(out, ": ", max_output);
    push_bounded(out, value, max_output);
    push_char_bounded(out, '\n', max_output);
}

fn is_head_allowed_tag(name: &str) -> bool {
    matches!(
        name,
        "html"
            | "head"
            | "base"
            | "basefont"
            | "bgsound"
            | "link"
            | "meta"
            | "title"
            | "noscript"
            | "noframes"
            | "style"
            | "script"
            | "template"
    )
}

fn skipped_container_name(name: &str) -> Option<&'static str> {
    match name {
        "svg" => Some("svg"),
        "noscript" => Some("noscript"),
        "template" => Some("template"),
        "iframe" => Some("iframe"),
        "object" => Some("object"),
        "canvas" => Some("canvas"),
        "audio" => Some("audio"),
        "video" => Some("video"),
        _ => None,
    }
}

fn is_html_block_tag(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "section"
            | "article"
            | "aside"
            | "header"
            | "footer"
            | "main"
            | "nav"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "hgroup"
            | "li"
            | "ul"
            | "ol"
            | "menu"
            | "dl"
            | "dt"
            | "dd"
            | "blockquote"
            | "pre"
            | "tr"
            | "table"
            | "thead"
            | "tbody"
            | "tfoot"
            | "caption"
            | "figure"
            | "figcaption"
            | "address"
            | "details"
            | "summary"
            | "dialog"
            | "form"
            | "fieldset"
            | "legend"
            | "option"
            | "search"
    )
}

fn record_meta_tag(attr_rest: &str, meta: &mut HtmlMeta) {
    let attrs = parse_tag_attrs(attr_rest);
    let Some(content_raw) = get_attr(&attrs, "content") else {
        return;
    };
    let mut decoded = String::new();
    append_html_text(&content_raw, &mut decoded, META_FIELD_CAP);
    let cleaned = collapse_ws(&decoded);
    if cleaned.is_empty() {
        return;
    }
    if let Some(name) = get_attr(&attrs, "name") {
        match name.trim().to_ascii_lowercase().as_str() {
            "author" if meta.author.is_none() => meta.author = Some(cleaned.clone()),
            "description" if meta.description.is_none() => meta.description = Some(cleaned.clone()),
            "keywords" if meta.keywords.is_none() => meta.keywords = Some(cleaned.clone()),
            "twitter:title" | "og:title" if meta.og_title.is_none() => {
                meta.og_title = Some(cleaned.clone());
            }
            "twitter:description" | "og:description" if meta.og_description.is_none() => {
                meta.og_description = Some(cleaned.clone());
            }
            _ => {}
        }
    }
    // Check `property` independently (many CMSes emit `<meta name="title" property="og:title">`).
    if let Some(prop) = get_attr(&attrs, "property") {
        match prop.trim().to_ascii_lowercase().as_str() {
            "og:title" if meta.og_title.is_none() => meta.og_title = Some(cleaned),
            "og:description" if meta.og_description.is_none() => {
                meta.og_description = Some(cleaned);
            }
            _ => {}
        }
    }
}

fn record_link_tag(attr_rest: &str, meta: &mut HtmlMeta) {
    if meta.canonical_url.is_some() {
        return;
    }
    let attrs = parse_tag_attrs(attr_rest);
    let is_canonical = get_attr(&attrs, "rel").is_some_and(|rel| {
        rel.split_whitespace()
            .any(|tok| tok.eq_ignore_ascii_case("canonical"))
    });
    if is_canonical && let Some(href_raw) = get_attr(&attrs, "href") {
        let mut decoded = String::new();
        append_html_text(&href_raw, &mut decoded, META_FIELD_CAP);
        if let Some(safe) = sanitize_http_url(&decoded) {
            meta.canonical_url = Some(safe);
        }
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Finds the closing `>` of a tag starting at `tag_start`, opening quoted attribute values ONLY
/// immediately after `=` (+ optional ASCII whitespace) per HTML5 §13.2.5.35 so apostrophes in
/// unquoted attribute values (`href=https://example.org/O'Brien`) never swallow `>`.
fn find_tag_end(raw: &[u8], tag_start: usize) -> Option<usize> {
    let mut i = tag_start + 1;
    let mut quote: Option<u8> = None;
    let mut expect_attr_value = false;
    while i < raw.len() {
        let b = raw[i];
        match quote {
            Some(q) if b == q => {
                quote = None;
                expect_attr_value = false;
            }
            Some(_) => {}
            None if b == b'>' => return Some(i),
            None if expect_attr_value && (b == b'"' || b == b'\'') => {
                quote = Some(b);
                expect_attr_value = false;
            }
            None if expect_attr_value && b.is_ascii_whitespace() => {}
            None if b == b'=' => {
                expect_attr_value = true;
            }
            None => {
                expect_attr_value = false;
            }
        }
        i += 1;
    }
    None
}

/// Returns `true` only when a tag ends with an explicit self-closing `/` outside any unquoted
/// attribute value (so `<script data-url=https://cdn.example.com/>` is NOT misclassified as
/// self-closing).
fn is_explicit_self_closing(tag_inner: &str) -> bool {
    let trimmed = tag_inner.trim_end();
    if !trimmed.ends_with('/') {
        return false;
    }
    let before = &trimmed.as_bytes()[..trimmed.len() - 1];
    let Some(&prev) = before.last() else {
        return false;
    };
    if prev.is_ascii_whitespace() || prev == b'"' || prev == b'\'' {
        return true;
    }
    // Also allow `<br/>` / `<svg/>` where there are no attributes at all (no `=` in the tag).
    !before.contains(&b'=')
}

/// Scans an HTML5 raw-text / RCDATA element body (`<script>`, `<style>`, `<title>`, `<textarea>`)
/// starting at `start`, returning `(content_end, next_index_after_closing_tag)`.
fn scan_raw_text_element(raw: &[u8], start: usize, tag_name_lower: &[u8]) -> (usize, usize) {
    let mut i = start;
    let needle_len = tag_name_lower.len();
    while i + 2 + needle_len <= raw.len() {
        let Some(rel) = raw[i..].iter().position(|&b| b == b'<') else {
            return (raw.len(), raw.len());
        };
        let pos = i + rel;
        if pos + 2 + needle_len <= raw.len()
            && raw[pos + 1] == b'/'
            && raw[pos + 2..pos + 2 + needle_len].eq_ignore_ascii_case(tag_name_lower)
        {
            let after_name = pos + 2 + needle_len;
            let boundary_ok = raw
                .get(after_name)
                .is_some_and(|&b| b == b'>' || b == b'/' || b.is_ascii_whitespace());
            if boundary_ok {
                let next_i = raw[after_name..]
                    .iter()
                    .position(|&b| b == b'>')
                    .map_or(raw.len(), |gt| after_name + gt + 1);
                return (pos, next_i);
            }
        }
        i = pos + 1;
    }
    (raw.len(), raw.len())
}

fn skip_raw_text_element(raw: &[u8], start: usize, tag_name_lower: &[u8]) -> usize {
    scan_raw_text_element(raw, start, tag_name_lower).1
}

fn split_tag_name(s: &str) -> Option<(&str, &str)> {
    let end = s
        .bytes()
        .position(|b| b.is_ascii_whitespace() || b == b'/')
        .unwrap_or(s.len());
    if end == 0 {
        return None;
    }
    Some((&s[..end], &s[end..]))
}

/// Lightweight bounded attribute parser used exclusively on `<meta>` and `<link>` tags.
fn parse_tag_attrs(input: &str) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && attrs.len() < 16 {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        if i == name_start {
            i += 1;
            continue;
        }
        let name = input[name_start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            attrs.push((name, String::new()));
            continue;
        }
        i += 1; // skip '='
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let value = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            let v = &input[val_start..i.min(bytes.len())];
            if i < bytes.len() {
                i += 1;
            }
            v
        } else {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let raw_val = &input[val_start..i];
            // Strip trailing `/` when immediately before `>` (e.g. `<meta charset=utf-8/>`).
            if i == bytes.len() {
                raw_val.trim_end_matches('/')
            } else {
                raw_val
            }
        };
        let mut bounded_val = String::new();
        push_bounded(&mut bounded_val, value, META_FIELD_CAP);
        attrs.push((name, bounded_val));
    }
    attrs
}

fn get_attr(attrs: &[(String, String)], key: &str) -> Option<String> {
    attrs.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
}

/// Decodes HTML5 entities and collapses whitespace into `out` within `max_output`.
fn append_html_text(input: &str, out: &mut String, max_output: usize) {
    let bytes = input.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() && out.len() < max_output {
        if bytes[i] == b'&'
            && let Some((decoded, consumed)) = decode_html_entity(&input[i..])
        {
            push_collapsed_text(&decoded, out, max_output);
            i += consumed;
            continue;
        }
        let ch = input[i..].chars().next().unwrap();
        if ch.is_whitespace() || ch == '\u{00A0}' {
            if !out.is_empty() && !out.ends_with([' ', '\n', '\t']) {
                push_char_bounded(out, ' ', max_output);
            }
        } else if !ch.is_control() {
            push_char_bounded(out, ch, max_output);
        }
        i += ch.len_utf8();
    }
}

fn decode_html_entity(slice: &str) -> Option<(Cow<'static, str>, usize)> {
    let after = slice.strip_prefix('&')?;
    // Scan bytes (never slice `&str` at raw byte index 32!) so multi-byte UTF-8 straddling byte 32
    // can never panic; `b';'` is ASCII so `semi` is guaranteed to be a UTF-8 char boundary.
    let window = &after.as_bytes()[..after.len().min(32)];
    let semi = window.iter().position(|&b| b == b';')?;
    let body = &after[..semi];
    if body.is_empty() {
        return None;
    }
    let consumed = 1 + semi + 1;
    if let Some(num) = body.strip_prefix('#') {
        let code = if let Some(hex) = num.strip_prefix(['x', 'X']) {
            if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            u32::from_str_radix(hex, 16).ok()?
        } else {
            if !num.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            num.parse::<u32>().ok()?
        };
        let ch = html5_numeric_char(code)?;
        return Some((Cow::Owned(ch.to_string()), consumed));
    }
    if !body.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    let resolved = quick_xml::escape::resolve_html5_entity(body)?;
    Some((Cow::Borrowed(resolved), consumed))
}

/// Maps HTML5 numeric character references (including Windows-1252 C1 replacements per WHATWG
/// §13.2.5.80) while rejecting NUL and surrogates.
fn html5_numeric_char(code: u32) -> Option<char> {
    if code == 0 {
        return None;
    }
    let mapped = match code {
        0x80 => 0x20AC, // €
        0x82 => 0x201A, // ‚
        0x83 => 0x0192, // ƒ
        0x84 => 0x201E, // „
        0x85 => 0x2026, // …
        0x86 => 0x2020, // †
        0x87 => 0x2021, // ‡
        0x88 => 0x02C6, // ˆ
        0x89 => 0x2030, // ‰
        0x8A => 0x0160, // Š
        0x8B => 0x2039, // ‹
        0x8C => 0x0152, // Œ
        0x8E => 0x017D, // Ž
        0x91 => 0x2018, // ‘
        0x92 => 0x2019, // ’
        0x93 => 0x201C, // “
        0x94 => 0x201D, // ”
        0x95 => 0x2022, // •
        0x96 => 0x2013, // –
        0x97 => 0x2014, // —
        0x98 => 0x02DC, // ˜
        0x99 => 0x2122, // ™
        0x9A => 0x0161, // š
        0x9B => 0x203A, // ›
        0x9C => 0x0153, // œ
        0x9E => 0x017E, // ž
        0x9F => 0x0178, // Ÿ
        other => other,
    };
    char::from_u32(mapped)
}

fn push_newline_if_needed(out: &mut String, max_output: usize) {
    while out.ends_with(' ') {
        out.pop();
    }
    if !out.is_empty() && !out.ends_with('\n') {
        push_char_bounded(out, '\n', max_output);
    }
}

fn push_collapsed_text(text: &str, out: &mut String, max_output: usize) {
    for ch in text.chars() {
        if out.len() >= max_output {
            break;
        }
        if ch.is_whitespace() || ch == '\u{00A0}' {
            if !out.is_empty() && !out.ends_with([' ', '\n', '\t']) {
                push_char_bounded(out, ' ', max_output);
            }
        } else if !ch.is_control() {
            push_char_bounded(out, ch, max_output);
        }
    }
}

fn collapse_ws(input: &str) -> String {
    let cleaned: String = input
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_strips_scripts_styles_svg_and_decodes_entities_and_meta() {
        let html = br#"<!DOCTYPE html>
<html>
<head>
  <meta charset="utf-8">
  <title>Solar &amp; Battery Guide &#8212; 2026</title>
  <meta name="author" content="Elena Vance">
  <meta name="description" content="Off-grid inverter sizing &amp; wiring">
  <link rel="canonical" href="https://example.org/guides/solar">
  <style>body { color: red; } /* <p>not body</p> */</style>
  <script>if (a < b && c > d) { const x = "</p><div>SECRET_JS</div>"; }</script>
</head>
<body>
  <h1>Overview</h1>
  <svg><g><rect width="10"><text>SVG_NOISE</text></g></svg>
  <p title="a > b">Keep <b>clean</b> text &mdash; 3 &lt; 5.</p>
  <table>
    <tr>
      <td>Panel</td>
      <td>$4,800</td>
    </tr>
  </table>
</body>
</html>"#;
        let mut out = String::new();
        extract_html_from_bytes(html, None, None, None, true, &mut out, 64 * 1024);
        assert!(out.contains("Title: Solar & Battery Guide — 2026"), "{out}");
        assert!(
            out.contains("URL: https://example.org/guides/solar"),
            "{out}"
        );
        assert!(out.contains("Author: Elena Vance"), "{out}");
        assert!(
            out.contains("Description: Off-grid inverter sizing & wiring"),
            "{out}"
        );
        assert!(out.contains("Overview\nKeep clean text — 3 < 5."), "{out}");
        assert!(out.contains("Panel\t$4,800"), "{out}");
        assert!(!out.contains("SECRET_JS"), "{out}");
        assert!(!out.contains("SVG_NOISE"), "{out}");
        assert!(!out.contains("color: red"), "{out}");
    }

    #[test]
    fn entity_decoding_handles_multibyte_utf8_at_32_byte_boundary_without_panicking() {
        let s = format!("<p>&{}é and &amp;{}€</p>", "a".repeat(31), "b".repeat(30));
        let mut out = String::new();
        extract_html_from_bytes(s.as_bytes(), None, None, None, true, &mut out, 4096);
        assert!(out.contains("é and &"), "{out}");
        assert!(out.contains('€'), "{out}");
    }

    #[test]
    fn html5_edge_cases_omitted_head_close_abrupt_comments_unquoted_attrs_and_nested_script() {
        let html = br#"<!DOCTYPE html>
<html>
<head>
  <meta name="title" property="og:title" content="Combined Meta Title">
  <meta charset=utf-16/>
  <script data-url=https://cdn.example.com/>const leak = "LEAK_SCRIPT_1";</script>
<h1>Implicit Body Heading</h1>
<!-->
<!--->
<p><a href=https://example.org/O'Brien>O'Brien Notes</a></p>
<template><script>const x = "</template>";</script>LEAK_TEMPLATE</template>
<p>After template</p>
<select><option>USD</option><option>EUR</option></select>
<textarea>Raw <b>text</b> &amp; notes</textarea>
</html>"#;
        let mut out = String::new();
        extract_html_from_bytes(html, None, None, None, true, &mut out, 4096);
        assert!(out.contains("Title: Combined Meta Title"), "{out}");
        assert!(out.contains("Implicit Body Heading"), "{out}");
        assert!(out.contains("O'Brien Notes"), "{out}");
        assert!(out.contains("After template"), "{out}");
        assert!(out.contains("USD\nEUR"), "{out}");
        assert!(out.contains("Raw <b>text</b> & notes"), "{out}");
        assert!(!out.contains("LEAK_SCRIPT_1"), "{out}");
        assert!(!out.contains("LEAK_TEMPLATE"), "{out}");
    }

    #[test]
    fn sanitize_http_url_rejects_unsafe_schemes_and_credentials() {
        assert_eq!(
            sanitize_http_url("https://example.org/page"),
            Some("https://example.org/page".to_string())
        );
        assert_eq!(sanitize_http_url("javascript:alert(1)"), None);
        assert_eq!(sanitize_http_url("file:///etc/passwd"), None);
        assert_eq!(sanitize_http_url("https://user:pass@example.org/"), None);
        assert_eq!(sanitize_http_url("https://example.org/\nfoo"), None);
    }

    #[test]
    fn meta_charset_sniffing_decodes_windows_1252_and_skips_scripts() {
        let mut raw = b"<html><head><script>const s = '<meta charset=\"shift_jis\">'; // don't</script><meta charset=windows-1252/></head><body><p>Caf".to_vec();
        raw.extend_from_slice(&[0xE9, b' ', 0x97]);
        raw.extend_from_slice(b" guide</p></body></html>");
        let mut out = String::new();
        extract_html_from_bytes(&raw, None, None, None, true, &mut out, 4096);
        assert!(out.contains("Café — guide"), "{out}");
    }

    #[test]
    fn streaming_plist_rejects_deep_nesting_without_stack_overflow() {
        let mut xml = String::from(
            r#"<?xml version="1.0" encoding="UTF-8"?><!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd"><plist version="1.0">"#,
        );
        for _ in 0..200 {
            xml.push_str("<array>");
        }
        for _ in 0..200 {
            xml.push_str("</array>");
        }
        xml.push_str("</plist>");
        let limits = ExtractionLimits {
            max_file_bytes: 16 * 1024 * 1024,
            max_zip_entries: 2048,
            max_entry_bytes: 16 * 1024 * 1024,
            max_total_decompressed_bytes: 32 * 1024 * 1024,
            max_output_bytes: 64 * 1024,
        };
        let err = parse_webarchive_bytes(xml.as_bytes(), Path::new("deep.webarchive"), limits);
        assert!(err.is_err());
    }
}
