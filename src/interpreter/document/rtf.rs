//! Stateful pure-Rust RTF (Rich Text Format) Interpreter.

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

struct RtfSink {
    encoding: &'static Encoding,
    info_out: String,
    body_out: String,
    hex_buf: Vec<u8>,
    pending_high_surrogate: Option<u16>,
    max_output: usize,
}

impl RtfSink {
    fn new(max_output: usize) -> Self {
        Self {
            encoding: WINDOWS_1252,
            info_out: String::new(),
            body_out: String::new(),
            hex_buf: Vec::new(),
            pending_high_surrogate: None,
            max_output,
        }
    }

    fn at_limit(&self) -> bool {
        self.body_out.len() + self.info_out.len() >= self.max_output
    }

    fn push_char(&mut self, ch: char, kind: GroupKind) {
        if self.at_limit() {
            return;
        }
        match kind {
            GroupKind::Body => {
                if self.body_out.len() + self.info_out.len() + ch.len_utf8() <= self.max_output {
                    self.body_out.push(ch);
                }
            }
            GroupKind::InfoField => {
                if self.info_out.len() < 4096
                    && self.body_out.len() + self.info_out.len() + ch.len_utf8() <= self.max_output
                {
                    self.info_out.push(ch);
                }
            }
            GroupKind::Skip | GroupKind::Info => {}
        }
    }

    fn push_str(&mut self, s: &str, kind: GroupKind) {
        for ch in s.chars() {
            if self.at_limit() {
                break;
            }
            self.push_char(ch, kind);
        }
    }

    fn flush_hex(&mut self, kind: GroupKind) {
        if self.hex_buf.is_empty() {
            return;
        }
        let (decoded, _, _) = self.encoding.decode(&self.hex_buf);
        let text = decoded.into_owned();
        self.hex_buf.clear();
        self.push_str(&text, kind);
    }

    fn flush_surrogate(&mut self, kind: GroupKind) {
        if self.pending_high_surrogate.take().is_some() {
            self.push_char('\u{FFFD}', kind);
        }
    }

    fn flush_all(&mut self, kind: GroupKind) {
        self.flush_hex(kind);
        self.flush_surrogate(kind);
    }

    fn push_encoded_byte(&mut self, byte: u8, kind: GroupKind) {
        if matches!(kind, GroupKind::Body | GroupKind::InfoField) && !self.at_limit() {
            self.flush_surrogate(kind);
            self.hex_buf.push(byte);
        }
    }

    fn emit_utf16_unit(&mut self, unit: u16, kind: GroupKind) {
        if (0xD800..=0xDBFF).contains(&unit) {
            if self.pending_high_surrogate.is_some() {
                self.push_char('\u{FFFD}', kind);
            }
            self.pending_high_surrogate = Some(unit);
        } else if (0xDC00..=0xDFFF).contains(&unit) {
            if let Some(hi) = self.pending_high_surrogate.take() {
                let cp = 0x10000 + (((u32::from(hi) - 0xD800) << 10) | (u32::from(unit) - 0xDC00));
                let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
                self.push_char(ch, kind);
            } else {
                self.push_char('\u{FFFD}', kind);
            }
        } else {
            self.flush_surrogate(kind);
            let ch = char::from_u32(u32::from(unit)).unwrap_or('\u{FFFD}');
            self.push_char(ch, kind);
        }
    }

    fn finish(mut self, final_kind: GroupKind) -> String {
        self.flush_all(final_kind);
        if self.info_out.trim().is_empty() {
            self.body_out
        } else if self.body_out.trim().is_empty() {
            self.info_out
        } else {
            format!(
                "{}\n\n{}",
                self.info_out.trim(),
                self.body_out.trim_start_matches('\n')
            )
        }
    }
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

    parse_rtf_bytes(trimmed, path, limits.max_output_bytes)
}

fn parse_rtf_bytes(
    bytes: &[u8],
    path: &Path,
    max_output: usize,
) -> Result<String, InterpreterError> {
    let mut stack: Vec<GroupState> = Vec::new();
    let mut brace_depth: usize = 0;
    let mut saw_root = false;
    let mut sink = RtfSink::new(max_output);
    let mut skip_fallback_chars: usize = 0;
    let mut ignorable_next = false;

    let mut i = 0usize;
    while i < bytes.len() {
        let cur = *stack.last().unwrap_or(&GroupState {
            kind: GroupKind::Body,
            uc: 1,
        });
        let b = bytes[i];

        match b {
            b'{' => {
                sink.flush_all(cur.kind);
                skip_fallback_chars = 0;
                ignorable_next = false;
                saw_root = true;
                brace_depth = brace_depth
                    .checked_add(1)
                    .ok_or_else(|| doc_err(path, "RTF group nesting overflow"))?;
                if brace_depth > 1024 {
                    return Err(doc_err(path, "RTF group nesting exceeds limit"));
                }
                stack.push(GroupState {
                    kind: cur.kind,
                    uc: cur.uc,
                });
                i += 1;
            }
            b'}' => {
                sink.flush_all(cur.kind);
                skip_fallback_chars = 0;
                ignorable_next = false;
                if brace_depth == 0 {
                    return Err(doc_err(path, "unbalanced '}' in RTF"));
                }
                if cur.kind == GroupKind::InfoField
                    && !sink.info_out.is_empty()
                    && !sink.info_out.ends_with('\n')
                {
                    sink.push_char('\n', GroupKind::InfoField);
                }
                brace_depth -= 1;
                stack.pop();
                i += 1;
                if saw_root && brace_depth == 0 {
                    // Valid end of root RTF group; ignore trailing whitespace/NUL padding.
                    if bytes[i..]
                        .iter()
                        .all(|&c| matches!(c, b' ' | b'\t' | b'\r' | b'\n' | 0))
                    {
                        break;
                    }
                }
            }
            b'\r' | b'\n' => {
                i += 1;
            }
            b'\\' => {
                i += 1;
                if i >= bytes.len() {
                    return Err(doc_err(path, "truncated escape sequence at end of RTF"));
                }
                let next = bytes[i];
                if next == b'\'' {
                    i += 1;
                    if i + 1 >= bytes.len() {
                        return Err(doc_err(path, "truncated hex escape at end of RTF"));
                    }
                    if let (Some(hi), Some(lo)) = (hex_nibble(bytes[i]), hex_nibble(bytes[i + 1])) {
                        i += 2;
                        if skip_fallback_chars > 0 {
                            skip_fallback_chars -= 1;
                        } else {
                            sink.push_encoded_byte((hi << 4) | lo, cur.kind);
                        }
                    }
                    continue;
                }

                sink.flush_hex(cur.kind);

                if next == b'*' {
                    ignorable_next = true;
                    if let Some(top) = stack.last_mut() {
                        top.kind = GroupKind::Skip;
                    }
                    i += 1;
                    continue;
                }

                if !next.is_ascii_alphabetic() {
                    ignorable_next = false;
                    // Fallback replacement characters after \uN may be control symbols like \~, \_, \-.
                    // Consume them BEFORE flushing a pending UTF-16 high surrogate so surrogate pairs survive.
                    if skip_fallback_chars > 0 {
                        skip_fallback_chars -= 1;
                        i += 1;
                        continue;
                    }
                    sink.flush_surrogate(cur.kind);
                    match next {
                        b'\\' | b'{' | b'}' => sink.push_char(next as char, cur.kind),
                        b'~' => sink.push_char(' ', cur.kind),
                        b'_' => sink.push_char('-', cur.kind),
                        b'\r' | b'\n' => sink.push_char('\n', cur.kind),
                        _ => {}
                    }
                    i += 1;
                    continue;
                }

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
                    if skip_len > bytes.len().saturating_sub(i) {
                        return Err(doc_err(path, "truncated \\bin payload in RTF"));
                    }
                    i += skip_len;
                    ignorable_next = false;
                    continue;
                }

                if word == b"u"
                    && let Some(code) = param
                {
                    ignorable_next = false;
                    let unit = (code as i32 & 0xFFFF) as u16;
                    if matches!(cur.kind, GroupKind::Body | GroupKind::InfoField) {
                        sink.emit_utf16_unit(unit, cur.kind);
                    }
                    skip_fallback_chars = cur.uc;
                    continue;
                }

                sink.flush_surrogate(cur.kind);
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
                            sink.encoding = enc;
                        }
                    }
                    b"mac" => sink.encoding = MACINTOSH,
                    b"ansi" | b"pc" | b"pca" => sink.encoding = WINDOWS_1252,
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
                        sink.push_char('\n', cur.kind);
                    }
                    b"tab" => sink.push_char('\t', cur.kind),
                    b"cell" => {
                        if cur.kind == GroupKind::Body
                            && !sink.body_out.is_empty()
                            && !sink.body_out.ends_with('\n')
                            && !sink.body_out.ends_with('\t')
                        {
                            sink.push_char('\t', GroupKind::Body);
                        }
                    }
                    b"emdash" => sink.push_char('\u{2014}', cur.kind),
                    b"endash" => sink.push_char('\u{2013}', cur.kind),
                    b"lquote" => sink.push_char('\u{2018}', cur.kind),
                    b"rquote" => sink.push_char('\u{2019}', cur.kind),
                    b"ldblquote" => sink.push_char('\u{201C}', cur.kind),
                    b"rdblquote" => sink.push_char('\u{201D}', cur.kind),
                    b"bullet" => sink.push_char('\u{2022}', cur.kind),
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
                        sink.flush_all(cur.kind);
                        sink.push_char(b as char, cur.kind);
                    } else {
                        sink.push_encoded_byte(b, cur.kind);
                    }
                } else {
                    sink.flush_all(cur.kind);
                }
                i += 1;
            }
        }
    }

    if !saw_root || brace_depth != 0 {
        return Err(doc_err(path, "truncated RTF: unclosed group"));
    }

    Ok(sink.finish(GroupKind::Body))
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
