//! Shared XML decoding and streaming helpers for OOXML and EPUB Interpreters.

use quick_xml::Reader;
use quick_xml::events::BytesRef;
use std::borrow::Cow;

pub(super) fn decode_xml_bytes(bytes: &[u8]) -> Cow<'_, str> {
    if let Some((enc, bom_len)) = encoding_rs::Encoding::for_bom(bytes) {
        let (decoded, _, _) = enc.decode(&bytes[bom_len..]);
        return decoded;
    }
    String::from_utf8_lossy(bytes)
}

/// Strict XML reader validating matching end tags (used for OOXML, OPF, container, and encryption XML).
pub(super) fn xml_reader(text: &str) -> Reader<&[u8]> {
    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(false);
    reader.config_mut().check_end_names = true;
    reader
}

/// Lenient reader for EPUB HTML/XHTML chapters that may contain unclosed HTML5 void elements.
pub(super) fn html_reader(text: &str) -> Reader<&[u8]> {
    let mut reader = Reader::from_str(text);
    reader.config_mut().trim_text(false);
    reader.config_mut().check_end_names = false;
    reader
}

pub(super) fn local_name(full: &str) -> &str {
    match full.rfind(':') {
        Some(idx) => &full[idx + 1..],
        None => full,
    }
}

pub(super) fn decode_xml_ref(e: &BytesRef<'_>) -> Option<String> {
    if let Ok(Some(ch)) = e.resolve_char_ref() {
        return Some(ch.to_string());
    }
    quick_xml::escape::resolve_html5_entity(e.as_ref()).map(str::to_string)
}

/// Appends as much of `text` as fits within `max_output` bytes on a clean UTF-8 boundary.
/// Returns `true` if any bytes were appended.
pub(super) fn push_bounded(out: &mut String, text: &str, max_output: usize) -> bool {
    let remaining = max_output.saturating_sub(out.len());
    if remaining == 0 || text.is_empty() {
        return false;
    }
    if text.len() <= remaining {
        out.push_str(text);
        return true;
    }
    let mut end = remaining;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    if end == 0 {
        return false;
    }
    out.push_str(&text[..end]);
    true
}

pub(super) fn push_char_bounded(out: &mut String, ch: char, max_output: usize) -> bool {
    if out.len().saturating_add(ch.len_utf8()) > max_output {
        return false;
    }
    out.push(ch);
    true
}
