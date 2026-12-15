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

pub(super) fn xml_reader(text: &str) -> Reader<&[u8]> {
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
    match e.as_ref() {
        "amp" => Some("&".into()),
        "lt" => Some("<".into()),
        "gt" => Some(">".into()),
        "quot" => Some("\"".into()),
        "apos" => Some("'".into()),
        "nbsp" => Some(" ".into()),
        "mdash" => Some("\u{2014}".into()),
        "ndash" => Some("\u{2013}".into()),
        "rsquo" => Some("\u{2019}".into()),
        "lsquo" => Some("\u{2018}".into()),
        "rdquo" => Some("\u{201D}".into()),
        "ldquo" => Some("\u{201C}".into()),
        "hellip" => Some("\u{2026}".into()),
        "copy" => Some("\u{00A9}".into()),
        _ => None,
    }
}
