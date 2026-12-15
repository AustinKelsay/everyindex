//! Stateful pure-Rust RTF (Rich Text Format) text extractor.

use super::{ExtractionLimits, doc_err, strip_utf8_bom_and_ws};
use crate::interpreter::InterpreterError;
use encoding_rs::{
    BIG5, EUC_KR, Encoding, GBK, MACINTOSH, SHIFT_JIS, UTF_8, WINDOWS_1250, WINDOWS_1251,
    WINDOWS_1252, WINDOWS_1253, WINDOWS_1254, WINDOWS_1255, WINDOWS_1256, WINDOWS_1257,
    WINDOWS_1258,
};
use std::fs::File;
use std::io::Read;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GroupKind {
    Body,
    Skip,
    Info,
    InfoField,
}

#[derive(Debug, Clone, Copy)]
struct GroupState {
    kind: GroupKind,
    uc: usize,
}

pub(super) fn extract_rtf(
    path: &Path,
    limits: ExtractionLimits,
) -> Result<String, InterpreterError> {
    let cap = limits.max_total_decompressed_bytes;
    let file = File::open(path)?;
    let mut raw = Vec::new();
    file.take((cap as u64).saturating_add(1))
        .read_to_end(&mut raw)?;
    if raw.len() > cap {
        return Err(doc_err(
            path,
            format!("RTF file exceeds size limit of {cap} bytes"),
        ));
    }

    let trimmed = strip_utf8_bom_and_ws(&raw);
    if !trimmed.starts_with(b"{\\rtf") {
        return Err(doc_err(path, "invalid RTF header (expected '{\\rtf')"));
    }

    Ok(parse_rtf_bytes(trimmed, limits.max_output_bytes))
}

fn parse_rtf_bytes(bytes: &[u8], max_output: usize) -> String {
    let mut stack: Vec<GroupState> = vec![GroupState {
        kind: GroupKind::Body,
        uc: 1,
    }];
    let mut encoding: &'static Encoding = WINDOWS_1252;
    let mut info_out = String::new();
    let mut body_out = String::new();
    let mut hex_buf: Vec<u8> = Vec::new();
    let mut pending_high_surrogate: Option<u16> = None;
    let mut skip_fallback_chars: usize = 0;
    let mut ignorable_next = false;

    let mut i = 0usize;
    while i < bytes.len() && body_out.len() + info_out.len() < max_output {
        let cur = *stack.last().unwrap_or(&GroupState {
            kind: GroupKind::Body,
            uc: 1,
        });
        let b = bytes[i];

        match b {
            b'{' => {
                flush_hex(
                    &mut hex_buf,
                    encoding,
                    cur.kind,
                    &mut info_out,
                    &mut body_out,
                );
                flush_surrogate(
                    &mut pending_high_surrogate,
                    cur.kind,
                    &mut info_out,
                    &mut body_out,
                );
                skip_fallback_chars = 0;
                ignorable_next = false;
                if stack.len() < 1024 {
                    stack.push(GroupState {
                        kind: cur.kind,
                        uc: cur.uc,
                    });
                }
                i += 1;
            }
            b'}' => {
                flush_hex(
                    &mut hex_buf,
                    encoding,
                    cur.kind,
                    &mut info_out,
                    &mut body_out,
                );
                flush_surrogate(
                    &mut pending_high_surrogate,
                    cur.kind,
                    &mut info_out,
                    &mut body_out,
                );
                skip_fallback_chars = 0;
                ignorable_next = false;
                if cur.kind == GroupKind::InfoField
                    && !info_out.is_empty()
                    && !info_out.ends_with('\n')
                {
                    info_out.push('\n');
                }
                if stack.len() > 1 {
                    stack.pop();
                }
                i += 1;
            }
            b'\r' | b'\n' => {
                i += 1;
            }
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    break;
                }
                let next = bytes[i];
                if next == b'\'' {
                    // Hex escape: \'hh
                    i += 1;
                    if i + 1 < bytes.len()
                        && let (Some(hi), Some(lo)) =
                            (hex_nibble(bytes[i]), hex_nibble(bytes[i + 1]))
                    {
                        i += 2;
                        if skip_fallback_chars > 0 {
                            skip_fallback_chars -= 1;
                        } else if matches!(cur.kind, GroupKind::Body | GroupKind::InfoField) {
                            flush_surrogate(
                                &mut pending_high_surrogate,
                                cur.kind,
                                &mut info_out,
                                &mut body_out,
                            );
                            hex_buf.push((hi << 4) | lo);
                        }
                    }
                    continue;
                }

                flush_hex(
                    &mut hex_buf,
                    encoding,
                    cur.kind,
                    &mut info_out,
                    &mut body_out,
                );

                if next == b'*' {
                    ignorable_next = true;
                    if let Some(top) = stack.last_mut() {
                        top.kind = GroupKind::Skip;
                    }
                    i += 1;
                    continue;
                }

                if !next.is_ascii_alphabetic() {
                    // Control symbol.
                    flush_surrogate(
                        &mut pending_high_surrogate,
                        cur.kind,
                        &mut info_out,
                        &mut body_out,
                    );
                    skip_fallback_chars = 0;
                    ignorable_next = false;
                    match next {
                        b'\\' | b'{' | b'}' => {
                            push_char(next as char, cur.kind, &mut info_out, &mut body_out);
                        }
                        b'~' => push_char(' ', cur.kind, &mut info_out, &mut body_out),
                        b'_' => push_char('-', cur.kind, &mut info_out, &mut body_out),
                        b'\r' | b'\n' => {
                            push_char('\n', cur.kind, &mut info_out, &mut body_out);
                        }
                        _ => {}
                    }
                    i += 1;
                    continue;
                }

                // Control word: ASCII letters + optional signed integer parameter + optional space delimiter.
                let word_start = i;
                while i < bytes.len() && bytes[i].is_ascii_alphabetic() {
                    i += 1;
                }
                let word = &bytes[word_start..i];

                let mut neg = false;
                if i < bytes.len() && bytes[i] == b'-' {
                    neg = true;
                    i += 1;
                }
                let param_start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                let param: Option<i64> = if i > param_start {
                    std::str::from_utf8(&bytes[param_start..i])
                        .ok()
                        .and_then(|s| s.parse::<i64>().ok())
                        .map(|n| if neg { -n } else { n })
                } else {
                    None
                };
                if i < bytes.len() && bytes[i] == b' ' {
                    i += 1;
                }

                if word == b"bin" {
                    let skip_len = param.unwrap_or(0).max(0) as usize;
                    i = i.saturating_add(skip_len).min(bytes.len());
                    ignorable_next = false;
                    continue;
                }

                if word == b"u"
                    && let Some(code) = param
                {
                    ignorable_next = false;
                    let unit = (code as i32 & 0xFFFF) as u16;
                    if matches!(cur.kind, GroupKind::Body | GroupKind::InfoField) {
                        emit_utf16_unit(
                            unit,
                            &mut pending_high_surrogate,
                            cur.kind,
                            &mut info_out,
                            &mut body_out,
                        );
                    }
                    skip_fallback_chars = cur.uc;
                    continue;
                }

                flush_surrogate(
                    &mut pending_high_surrogate,
                    cur.kind,
                    &mut info_out,
                    &mut body_out,
                );
                skip_fallback_chars = 0;

                if ignorable_next {
                    ignorable_next = false;
                    if let Some(top) = stack.last_mut() {
                        top.kind = GroupKind::Skip;
                    }
                    continue;
                }

                match word {
                    b"uc" => {
                        if let (Some(n), Some(top)) = (param, stack.last_mut()) {
                            top.uc = n.clamp(0, 64) as usize;
                        }
                    }
                    b"ansicpg" => {
                        if let Some(cp) = param
                            && let Some(enc) = codepage_to_encoding(cp)
                        {
                            encoding = enc;
                        }
                    }
                    b"mac" => encoding = MACINTOSH,
                    b"ansi" | b"pc" | b"pca" => encoding = WINDOWS_1252,
                    b"info" => {
                        if cur.kind != GroupKind::Skip
                            && let Some(top) = stack.last_mut()
                        {
                            top.kind = GroupKind::Info;
                        }
                    }
                    b"title" | b"author" | b"subject" | b"keywords"
                        if cur.kind == GroupKind::Info =>
                    {
                        if let Some(top) = stack.last_mut() {
                            top.kind = GroupKind::InfoField;
                        }
                    }
                    _ if is_skip_destination(word) => {
                        if let Some(top) = stack.last_mut() {
                            top.kind = GroupKind::Skip;
                        }
                    }
                    b"par" | b"line" | b"page" | b"column" | b"sect" | b"row" => {
                        push_char('\n', cur.kind, &mut info_out, &mut body_out);
                    }
                    b"tab" => push_char('\t', cur.kind, &mut info_out, &mut body_out),
                    b"cell" => {
                        if cur.kind == GroupKind::Body
                            && !body_out.is_empty()
                            && !body_out.ends_with('\n')
                            && !body_out.ends_with('\t')
                        {
                            body_out.push('\t');
                        }
                    }
                    b"emdash" => push_char('\u{2014}', cur.kind, &mut info_out, &mut body_out),
                    b"endash" => push_char('\u{2013}', cur.kind, &mut info_out, &mut body_out),
                    b"lquote" => push_char('\u{2018}', cur.kind, &mut info_out, &mut body_out),
                    b"rquote" => push_char('\u{2019}', cur.kind, &mut info_out, &mut body_out),
                    b"ldblquote" => push_char('\u{201C}', cur.kind, &mut info_out, &mut body_out),
                    b"rdblquote" => push_char('\u{201D}', cur.kind, &mut info_out, &mut body_out),
                    b"bullet" => push_char('\u{2022}', cur.kind, &mut info_out, &mut body_out),
                    _ => {}
                }
            }
            _ => {
                ignorable_next = false;
                if skip_fallback_chars > 0 {
                    skip_fallback_chars -= 1;
                    i += 1;
                    continue;
                }
                if matches!(cur.kind, GroupKind::Body | GroupKind::InfoField) {
                    if b < 0x80 {
                        flush_hex(
                            &mut hex_buf,
                            encoding,
                            cur.kind,
                            &mut info_out,
                            &mut body_out,
                        );
                        flush_surrogate(
                            &mut pending_high_surrogate,
                            cur.kind,
                            &mut info_out,
                            &mut body_out,
                        );
                        push_char(b as char, cur.kind, &mut info_out, &mut body_out);
                    } else {
                        flush_surrogate(
                            &mut pending_high_surrogate,
                            cur.kind,
                            &mut info_out,
                            &mut body_out,
                        );
                        hex_buf.push(b);
                    }
                } else {
                    flush_hex(
                        &mut hex_buf,
                        encoding,
                        cur.kind,
                        &mut info_out,
                        &mut body_out,
                    );
                    flush_surrogate(
                        &mut pending_high_surrogate,
                        cur.kind,
                        &mut info_out,
                        &mut body_out,
                    );
                }
                i += 1;
            }
        }
    }

    let final_kind = stack.last().map_or(GroupKind::Body, |s| s.kind);
    flush_hex(
        &mut hex_buf,
        encoding,
        final_kind,
        &mut info_out,
        &mut body_out,
    );
    flush_surrogate(
        &mut pending_high_surrogate,
        final_kind,
        &mut info_out,
        &mut body_out,
    );

    if info_out.trim().is_empty() {
        body_out
    } else if body_out.trim().is_empty() {
        info_out
    } else {
        format!(
            "{}\n\n{}",
            info_out.trim(),
            body_out.trim_start_matches('\n')
        )
    }
}

fn is_skip_destination(word: &[u8]) -> bool {
    matches!(
        word,
        b"fonttbl"
            | b"colortbl"
            | b"stylesheet"
            | b"listtable"
            | b"listoverridetable"
            | b"revtbl"
            | b"rsidtbl"
            | b"generator"
            | b"pict"
            | b"object"
            | b"objdata"
            | b"datastore"
            | b"themedata"
            | b"colorschememapping"
            | b"latentstyles"
            | b"mmathPr"
            | b"fldinst"
            | b"bkmkstart"
            | b"bkmkend"
            | b"xe"
            | b"tc"
            | b"rxe"
            | b"txe"
    )
}

fn codepage_to_encoding(cp: i64) -> Option<&'static Encoding> {
    match cp {
        65001 => Some(UTF_8),
        1250 => Some(WINDOWS_1250),
        1251 => Some(WINDOWS_1251),
        1252 => Some(WINDOWS_1252),
        1253 => Some(WINDOWS_1253),
        1254 => Some(WINDOWS_1254),
        1255 => Some(WINDOWS_1255),
        1256 => Some(WINDOWS_1256),
        1257 => Some(WINDOWS_1257),
        1258 => Some(WINDOWS_1258),
        10000 => Some(MACINTOSH),
        932 => Some(SHIFT_JIS),
        936 => Some(GBK),
        949 => Some(EUC_KR),
        950 => Some(BIG5),
        _ => None,
    }
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn push_char(ch: char, kind: GroupKind, info_out: &mut String, body_out: &mut String) {
    match kind {
        GroupKind::Body => body_out.push(ch),
        GroupKind::InfoField => {
            if info_out.len() < 4096 {
                info_out.push(ch);
            }
        }
        GroupKind::Skip | GroupKind::Info => {}
    }
}

fn push_str(s: &str, kind: GroupKind, info_out: &mut String, body_out: &mut String) {
    match kind {
        GroupKind::Body => body_out.push_str(s),
        GroupKind::InfoField => {
            if info_out.len() < 4096 {
                info_out.push_str(s);
            }
        }
        GroupKind::Skip | GroupKind::Info => {}
    }
}

fn flush_hex(
    hex_buf: &mut Vec<u8>,
    encoding: &'static Encoding,
    kind: GroupKind,
    info_out: &mut String,
    body_out: &mut String,
) {
    if hex_buf.is_empty() {
        return;
    }
    let (decoded, _, _) = encoding.decode(hex_buf);
    push_str(&decoded, kind, info_out, body_out);
    hex_buf.clear();
}

fn emit_utf16_unit(
    unit: u16,
    pending_high: &mut Option<u16>,
    kind: GroupKind,
    info_out: &mut String,
    body_out: &mut String,
) {
    if (0xD800..=0xDBFF).contains(&unit) {
        if pending_high.is_some() {
            push_char('\u{FFFD}', kind, info_out, body_out);
        }
        *pending_high = Some(unit);
    } else if (0xDC00..=0xDFFF).contains(&unit) {
        if let Some(hi) = pending_high.take() {
            let cp = 0x10000 + (((u32::from(hi) - 0xD800) << 10) | (u32::from(unit) - 0xDC00));
            let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
            push_char(ch, kind, info_out, body_out);
        } else {
            push_char('\u{FFFD}', kind, info_out, body_out);
        }
    } else {
        flush_surrogate(pending_high, kind, info_out, body_out);
        let ch = char::from_u32(u32::from(unit)).unwrap_or('\u{FFFD}');
        push_char(ch, kind, info_out, body_out);
    }
}

fn flush_surrogate(
    pending_high: &mut Option<u16>,
    kind: GroupKind,
    info_out: &mut String,
    body_out: &mut String,
) {
    if pending_high.take().is_some() {
        push_char('\u{FFFD}', kind, info_out, body_out);
    }
}
