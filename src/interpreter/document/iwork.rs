//! Pure-Rust Apple iWork (`.pages`, `.numbers`, `.key`) **Interpreters** — ADR 0034.
//!
//! Supports modern single-file iWork ZIP archives (2013–present, `Index/*.iwa` Snappy-framed
//! Protobuf streams and early iWork 5.0–5.1 nested `Index.zip`) as well as legacy iWork '09
//! single-file ZIP archives (`index.xml` / `index.xml.gz`, `index.apxl` / `index.apxl.gz`),
//! with zero `unsafe` code and zero new Cargo dependencies.

use super::xml::{decode_xml_bytes, decode_xml_ref, local_name, push_bounded, xml_reader};
use super::{BoundedZip, ExtractionLimits, doc_err};
use crate::connector::DocumentFormat;
use crate::interpreter::InterpreterError;
use flate2::bufread::MultiGzDecoder;
use quick_xml::events::{BytesStart, Event};
use serde::de::{self, Deserialize, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use std::cmp::Ordering;
use std::fmt;
use std::io::{Cursor, Read, Seek};
use std::path::Path;

/// Maximum protobuf message nesting depth scanned inside an `.iwa` record.
const MAX_PROTO_DEPTH: usize = 8;

/// Maximum `.iwa` files processed per iWork archive.
const MAX_IWA_FILES: usize = 512;

/// Maximum combined `ArchiveInfo` and `MessageInfo` records parsed per `.iwa` file.
const MAX_IWA_RECORDS: usize = 65_536;

/// Maximum XML nesting depth when parsing legacy iWork '09 XML.
const MAX_XML_DEPTH: usize = 128;

/// Maximum metadata plist bytes read when sniffing extensionless iWork archives.
const MAX_METADATA_PLIST_BYTES: usize = 64 * 1024;
const MAX_METADATA_PLIST_NODES: usize = 2_048;
const MAX_METADATA_PLIST_DEPTH: usize = 16;

// Verified Apple iWorkCore protobuf message type IDs (`TSPRegistry`):
const MSG_TN_SHEET_ARCHIVE: u32 = 2; // Numbers-only: TN.SheetArchive (field 1 = name)
const MSG_TSWP_STORAGE_A: u32 = 2001; // TSWP.StorageArchive (field 3 = repeated text)
const MSG_TSWP_STORAGE_B: u32 = 2005; // TSWP.StorageArchive (field 3 = repeated text)
const MSG_TSD_COMMENT_STORAGE: u32 = 3056; // TSD.CommentStorageArchive (field 1 = text)
const MSG_TST_TABLE_MODEL: u32 = 6001; // TST.TableModelArchive (field 8 = table_name)
const MSG_TST_TABLE_DATA_LIST_A: u32 = 6005; // TST.TableDataList
const MSG_TST_TABLE_DATA_LIST_SEGMENT: u32 = 6011; // TST.TableDataListSegment
const MSG_TST_TABLE_DATA_LIST_B: u32 = 6201; // TST.TableDataList (extended)

const TABLE_DATA_LIST_TYPE_STRING: u64 = 1;

pub(super) fn extract_pages(
    path: &Path,
    limits: ExtractionLimits,
) -> Result<String, InterpreterError> {
    extract_iwork(path, DocumentFormat::Pages, limits)
}

pub(super) fn extract_numbers(
    path: &Path,
    limits: ExtractionLimits,
) -> Result<String, InterpreterError> {
    extract_iwork(path, DocumentFormat::Numbers, limits)
}

pub(super) fn extract_keynote(
    path: &Path,
    limits: ExtractionLimits,
) -> Result<String, InterpreterError> {
    extract_iwork(path, DocumentFormat::Keynote, limits)
}

/// Sniffs an extensionless ZIP archive to detect Apple iWork (`.pages`, `.numbers`, `.key`).
pub(super) fn sniff_iwork_format<R: Read + Seek>(
    zip: &mut BoundedZip<R>,
    path: &Path,
) -> Option<DocumentFormat> {
    let names = zip.entry_names();

    // 1. Modern iWork ZIP archives (direct `Index/*.iwa` or nested `Index.zip`).
    let has_direct_iwa = names.iter().any(|n| is_iwa_entry(n, false));
    let has_index_zip = names.iter().any(|n| n == "Index.zip");
    if has_direct_iwa || has_index_zip {
        for meta_name in [
            "Metadata/BuildVersionHistory.plist",
            "Metadata/Properties.plist",
        ] {
            if let Ok(Some(bytes)) = zip.read_entry_optional(path, meta_name)
                && bytes.len() <= MAX_METADATA_PLIST_BYTES
                && let Some(fmt) = detect_iwork_app_from_metadata(&bytes)
            {
                return Some(fmt);
            }
        }
        if let Some(fmt) = sniff_iwa_layout(&names, false) {
            return Some(fmt);
        }
        if has_index_zip && let Ok(Some(inner_bytes)) = zip.read_entry_optional(path, "Index.zip") {
            let inner_limits = ExtractionLimits {
                max_file_bytes: 16 * 1024 * 1024,
                max_zip_entries: 512,
                max_entry_bytes: 1024 * 1024,
                max_total_decompressed_bytes: 4 * 1024 * 1024,
                max_output_bytes: 64 * 1024,
            };
            if let Ok(inner_zip) = BoundedZip::open_bytes(inner_bytes, path, inner_limits) {
                let inner_names = inner_zip.entry_names();
                if let Some(fmt) = sniff_iwa_layout(&inner_names, true) {
                    return Some(fmt);
                }
            }
        }
    }

    // 2. Legacy iWork '09 ZIP archives.
    if names
        .iter()
        .any(|n| n == "index.apxl" || n == "index.apxl.gz")
    {
        return Some(DocumentFormat::Keynote);
    }
    for xml_name in ["index.xml", "index.xml.gz"] {
        if let Ok(Some(raw)) = zip.read_entry_optional(path, xml_name) {
            // Decompress only a bounded 64 KiB prefix for sniffing so valid large `index.xml.gz`
            // files do not fail sniffing and fall back to PlainTextInterpreter.
            let xml_bytes = if xml_name.ends_with(".gz") {
                decompress_gzip_prefix(&raw, 64 * 1024)?
            } else {
                raw[..raw.len().min(64 * 1024)].to_vec()
            };
            if let Some(fmt) = sniff_iwork09_root(&xml_bytes) {
                return Some(fmt);
            }
        }
    }

    None
}

fn sniff_iwa_layout(names: &[String], allow_root: bool) -> Option<DocumentFormat> {
    let iwa_files: Vec<&str> = names
        .iter()
        .map(String::as_str)
        .filter(|n| is_iwa_entry(n, allow_root))
        .collect();
    if iwa_files.is_empty() {
        return None;
    }
    if iwa_files
        .iter()
        .any(|n| file_basename(n).starts_with("Slide-"))
    {
        return Some(DocumentFormat::Keynote);
    }
    if iwa_files
        .iter()
        .any(|n| file_basename(n).starts_with("CalculationEngine"))
    {
        return Some(DocumentFormat::Numbers);
    }
    Some(DocumentFormat::Pages)
}

fn file_basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// Decodes XML or binary (`bplist00`, including UTF-16BE strings) iWork metadata plists using a
/// bounded streaming `serde` visitor to identify Pages, Numbers, or Keynote safely.
fn detect_iwork_app_from_metadata(bytes: &[u8]) -> Option<DocumentFormat> {
    plist::from_reader::<_, PlistAppSniff>(Cursor::new(bytes))
        .ok()
        .and_then(|res| res.0)
}

struct PlistAppSniff(Option<DocumentFormat>);

impl<'de> Deserialize<'de> for PlistAppSniff {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let mut state = PlistAppSniffState {
            nodes: 0,
            found: None,
        };
        let _ = PlistAppSeed {
            state: &mut state,
            depth: 0,
        }
        .deserialize(deserializer);
        Ok(Self(state.found))
    }
}

struct PlistAppSniffState {
    nodes: usize,
    found: Option<DocumentFormat>,
}

fn classify_iwork_metadata_string(s: &str) -> Option<DocumentFormat> {
    let trimmed = s.trim();
    if trimmed.contains("com.apple.iWork.Pages")
        || trimmed.eq_ignore_ascii_case("pages")
        || trimmed.starts_with("Pages ")
        || trimmed.starts_with("Pages-")
    {
        return Some(DocumentFormat::Pages);
    }
    if trimmed.contains("com.apple.iWork.Numbers")
        || trimmed.eq_ignore_ascii_case("numbers")
        || trimmed.starts_with("Numbers ")
        || trimmed.starts_with("Numbers-")
    {
        return Some(DocumentFormat::Numbers);
    }
    if trimmed.contains("com.apple.iWork.Keynote")
        || trimmed.eq_ignore_ascii_case("keynote")
        || trimmed.starts_with("Keynote ")
        || trimmed.starts_with("Keynote-")
    {
        return Some(DocumentFormat::Keynote);
    }
    None
}

struct PlistAppSeed<'a> {
    state: &'a mut PlistAppSniffState,
    depth: usize,
}

impl<'de> DeserializeSeed<'de> for PlistAppSeed<'_> {
    type Value = ();

    fn deserialize<D>(self, deserializer: D) -> Result<(), D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        if self.state.found.is_some()
            || self.depth > MAX_METADATA_PLIST_DEPTH
            || self.state.nodes >= MAX_METADATA_PLIST_NODES
        {
            return Err(de::Error::custom("plist sniff limit reached"));
        }
        self.state.nodes += 1;
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for PlistAppSeed<'_> {
    type Value = ();

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("plist value")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<(), E> {
        if self.state.found.is_none() {
            self.state.found = classify_iwork_metadata_string(v);
        }
        Ok(())
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<(), E> {
        Ok(())
    }
    fn visit_i64<E: de::Error>(self, _: i64) -> Result<(), E> {
        Ok(())
    }
    fn visit_u64<E: de::Error>(self, _: u64) -> Result<(), E> {
        Ok(())
    }
    fn visit_f64<E: de::Error>(self, _: f64) -> Result<(), E> {
        Ok(())
    }
    fn visit_bytes<E: de::Error>(self, _: &[u8]) -> Result<(), E> {
        Ok(())
    }
    fn visit_none<E: de::Error>(self) -> Result<(), E> {
        Ok(())
    }
    fn visit_unit<E: de::Error>(self) -> Result<(), E> {
        Ok(())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<(), A::Error> {
        while seq
            .next_element_seed(PlistAppSeed {
                state: self.state,
                depth: self.depth + 1,
            })?
            .is_some()
        {
            if self.state.found.is_some() {
                break;
            }
        }
        Ok(())
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<(), A::Error> {
        while map
            .next_key_seed(PlistAppSeed {
                state: self.state,
                depth: self.depth + 1,
            })?
            .is_some()
        {
            map.next_value_seed(PlistAppSeed {
                state: self.state,
                depth: self.depth + 1,
            })?;
            if self.state.found.is_some() {
                break;
            }
        }
        Ok(())
    }
}

fn has_iwork_encryption_marker(names: &[String]) -> bool {
    names.iter().any(|n| {
        let lower = n.to_ascii_lowercase();
        lower == "index/document.iwa.enc"
            || lower == "document.iwa.enc"
            || lower == "metadata/encryption.plist"
            || lower.ends_with(".iwpv2")
    })
}

fn extract_iwork(
    path: &Path,
    format: DocumentFormat,
    limits: ExtractionLimits,
) -> Result<String, InterpreterError> {
    let mut zip = BoundedZip::open(path, limits)?;
    let names = zip.entry_names();

    if has_iwork_encryption_marker(&names) {
        return Err(doc_err(
            path,
            "password-protected iWork document cannot be read",
        ));
    }

    let mut combined_budget = limits.max_total_decompressed_bytes;

    let direct_iwa = collect_ordered_iwa_entries(&names, false);
    if !direct_iwa.is_empty() {
        let mut out = String::new();
        extract_iwa_from_zip(
            &mut zip,
            &direct_iwa,
            format,
            path,
            limits,
            &mut combined_budget,
            &mut out,
        )?;
        return Ok(out);
    }

    // Early iWork '13 (5.0 / 5.1) nested `Index.zip` container (supports both `Index/*.iwa` and
    // root-level `Document.iwa` / `Slide-*.iwa` / `Tables/DataList-*.iwa`).
    if names.iter().any(|n| n == "Index.zip") {
        let inner_bytes = zip
            .read_entry_optional(path, "Index.zip")?
            .ok_or_else(|| doc_err(path, "missing nested Index.zip in iWork archive"))?;
        if inner_bytes.len() > combined_budget {
            return Err(doc_err(
                path,
                "iWork nested Index.zip exceeds total decompression budget",
            ));
        }
        combined_budget = combined_budget.saturating_sub(inner_bytes.len());
        let remaining_zip_entries = limits.max_zip_entries.saturating_sub(names.len());
        let inner_limits = ExtractionLimits {
            max_file_bytes: inner_bytes.len() as u64,
            max_zip_entries: remaining_zip_entries,
            max_entry_bytes: limits.max_entry_bytes.min(combined_budget),
            max_total_decompressed_bytes: combined_budget,
            max_output_bytes: limits.max_output_bytes,
        };
        let mut inner_zip = BoundedZip::open_bytes(inner_bytes, path, inner_limits)?;
        let inner_names = inner_zip.entry_names();
        if has_iwork_encryption_marker(&inner_names) {
            return Err(doc_err(
                path,
                "password-protected iWork document cannot be read",
            ));
        }
        let inner_iwa = collect_ordered_iwa_entries(&inner_names, true);
        if inner_iwa.is_empty() {
            return Err(doc_err(
                path,
                "iWork nested Index.zip contains no .iwa entries",
            ));
        }
        let mut out = String::new();
        extract_iwa_from_zip(
            &mut inner_zip,
            &inner_iwa,
            format,
            path,
            inner_limits,
            &mut combined_budget,
            &mut out,
        )?;
        return Ok(out);
    }

    // Legacy iWork '09 XML container (`index.apxl[.gz]` for Keynote, `index.xml[.gz]` for Pages/Numbers).
    let xml_candidates: &[&str] = match format {
        DocumentFormat::Keynote => &["index.apxl", "index.apxl.gz", "index.xml", "index.xml.gz"],
        _ => &["index.xml", "index.xml.gz"],
    };
    for candidate in xml_candidates {
        if let Some(raw) = zip.read_entry_optional(path, candidate)? {
            let xml_bytes = if candidate.ends_with(".gz") {
                let gz_limit = limits
                    .max_entry_bytes
                    .min(zip.remaining_decompressed_budget());
                decompress_gzip_bounded(&raw, path, gz_limit)?
            } else {
                raw
            };
            let mut out = String::new();
            extract_iwork09_xml(&xml_bytes, path, limits.max_output_bytes, &mut out)?;
            return Ok(out);
        }
    }

    Err(doc_err(
        path,
        "invalid iWork archive: missing Index/*.iwa, Index.zip, or iWork '09 XML index",
    ))
}

fn is_iwa_entry(name: &str, allow_root: bool) -> bool {
    if !name.ends_with(".iwa") {
        return false;
    }
    allow_root || name.starts_with("Index/")
}

fn is_skipped_iwa_entry(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let rel = lower.strip_prefix("index/").unwrap_or(&lower);
    let file_name = rel.rsplit('/').next().unwrap_or(rel);
    file_name.starts_with("masterslide")
        || file_name.starts_with("documentstylesheet")
        || file_name.starts_with("themestylesheet")
        || file_name.starts_with("viewstate")
        || file_name.starts_with("annotationauthorstorage")
        || file_name.starts_with("calculationengine")
        || file_name == "metadata.iwa"
        || rel.starts_with("tables/tile-")
}

/// Orders `.iwa` entries deterministically: `Document.iwa`, then naturally sorted slides,
/// then naturally sorted table data lists (`DataList-*` / `TableDataList-*`), then remaining
/// non-excluded `.iwa` files.
fn collect_ordered_iwa_entries(names: &[String], allow_root: bool) -> Vec<String> {
    let mut entries: Vec<String> = names
        .iter()
        .filter(|n| is_iwa_entry(n, allow_root) && !is_skipped_iwa_entry(n))
        .cloned()
        .collect();
    entries.sort_by(|a, b| {
        let rank = |s: &str| -> u8 {
            let rel = s.strip_prefix("Index/").unwrap_or(s);
            if rel == "Document.iwa" {
                0
            } else if rel.starts_with("Slide-") {
                1
            } else if rel.starts_with("Tables/DataList-")
                || rel.starts_with("Tables/TableDataList-")
            {
                2
            } else {
                3
            }
        };
        rank(a).cmp(&rank(b)).then_with(|| natural_cmp(a, b))
    });
    entries
}

/// Natural ASCII numeric comparison (`Slide-2.iwa` before `Slide-10.iwa`).
fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (ab, bb) = (a.as_bytes(), b.as_bytes());
    let (mut i, mut j) = (0usize, 0usize);
    while i < ab.len() && j < bb.len() {
        if ab[i].is_ascii_digit() && bb[j].is_ascii_digit() {
            let a_start = i;
            while i < ab.len() && ab[i].is_ascii_digit() {
                i += 1;
            }
            let b_start = j;
            while j < bb.len() && bb[j].is_ascii_digit() {
                j += 1;
            }
            let a_num = &ab[a_start..i];
            let b_num = &bb[b_start..j];
            let a_trim = trim_leading_zeros(a_num);
            let b_trim = trim_leading_zeros(b_num);
            let ord = a_trim
                .len()
                .cmp(&b_trim.len())
                .then_with(|| a_trim.cmp(b_trim))
                .then_with(|| a_num.len().cmp(&b_num.len()));
            if ord != Ordering::Equal {
                return ord;
            }
        } else {
            let ord = ab[i].cmp(&bb[j]);
            if ord != Ordering::Equal {
                return ord;
            }
            i += 1;
            j += 1;
        }
    }
    ab.len().cmp(&bb.len())
}

fn trim_leading_zeros(digits: &[u8]) -> &[u8] {
    let first_nonzero = digits
        .iter()
        .position(|&b| b != b'0')
        .unwrap_or(digits.len());
    &digits[first_nonzero..]
}

fn extract_iwa_from_zip<R: Read + Seek>(
    zip: &mut BoundedZip<R>,
    iwa_entries: &[String],
    format: DocumentFormat,
    path: &Path,
    limits: ExtractionLimits,
    combined_budget: &mut usize,
    out: &mut String,
) -> Result<(), InterpreterError> {
    if iwa_entries.len() > MAX_IWA_FILES {
        return Err(doc_err(
            path,
            format!(
                "iWork archive has {} .iwa files, exceeding limit of {MAX_IWA_FILES}",
                iwa_entries.len()
            ),
        ));
    }

    for entry_name in iwa_entries {
        if out.len() >= limits.max_output_bytes {
            break;
        }
        let Some(raw_iwa) = zip.read_entry_optional(path, entry_name)? else {
            continue;
        };
        if raw_iwa.is_empty() {
            continue;
        }
        // Account for ZIP-decompressed `.iwa` bytes AND Snappy-decompressed bytes under one shared
        // total decompression budget so combined expansion never exceeds `max_total_decompressed_bytes`.
        if raw_iwa.len() > *combined_budget {
            return Err(doc_err(
                path,
                "iWork archive exceeds combined decompression budget",
            ));
        }
        *combined_budget = combined_budget.saturating_sub(raw_iwa.len());
        let per_file_cap = limits.max_entry_bytes.min(*combined_budget);
        let decompressed = decompress_iwa_stream(&raw_iwa, path, per_file_cap)?;
        *combined_budget = combined_budget.saturating_sub(decompressed.len());
        parse_iwa_protobuf_stream(&decompressed, format, path, limits.max_output_bytes, out)?;
    }

    Ok(())
}

/// Decompresses an Apple `.iwa` Snappy-framed stream (`0x00` + 24-bit LE chunk length + raw Snappy).
fn decompress_iwa_stream(
    raw: &[u8],
    path: &Path,
    max_bytes: usize,
) -> Result<Vec<u8>, InterpreterError> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < raw.len() {
        if pos + 4 > raw.len() {
            return Err(doc_err(path, "truncated IWA Snappy chunk header"));
        }
        let chunk_type = raw[pos];
        if chunk_type != 0x00 {
            return Err(doc_err(
                path,
                format!("unsupported or encrypted IWA chunk header byte 0x{chunk_type:02x}"),
            ));
        }
        let chunk_len = u32::from_le_bytes([raw[pos + 1], raw[pos + 2], raw[pos + 3], 0]) as usize;
        pos += 4;
        if chunk_len == 0 || pos.checked_add(chunk_len).is_none_or(|end| end > raw.len()) {
            return Err(doc_err(path, "truncated or empty IWA Snappy chunk payload"));
        }
        let chunk = &raw[pos..pos + chunk_len];
        pos += chunk_len;

        let remaining = max_bytes.saturating_sub(out.len());
        decompress_snappy_raw_into(chunk, &mut out, remaining, path)?;
    }
    Ok(out)
}

/// Pure-Rust, zero-`unsafe`, budget-bounded Google Snappy raw block decompressor.
fn decompress_snappy_raw_into(
    input: &[u8],
    out: &mut Vec<u8>,
    max_chunk_output: usize,
    path: &Path,
) -> Result<(), InterpreterError> {
    let (uncompressed_len_u64, mut pos) =
        read_varint(input).ok_or_else(|| doc_err(path, "invalid Snappy length varint"))?;
    let uncompressed_len = usize::try_from(uncompressed_len_u64)
        .map_err(|_| doc_err(path, "Snappy uncompressed length overflow"))?;
    if uncompressed_len > max_chunk_output {
        return Err(doc_err(
            path,
            "IWA Snappy chunk exceeds decompression budget",
        ));
    }
    let start_len = out.len();
    let target_len = start_len
        .checked_add(uncompressed_len)
        .ok_or_else(|| doc_err(path, "Snappy output size overflow"))?;
    out.reserve(uncompressed_len.min(64 * 1024));

    while pos < input.len() {
        let tag = input[pos];
        pos += 1;
        match tag & 0b11 {
            // Literal
            0b00 => {
                let len_code = (tag >> 2) as usize;
                let lit_len = if len_code < 60 {
                    len_code + 1
                } else {
                    let extra_bytes = len_code - 59; // 1..=4
                    if pos + extra_bytes > input.len() {
                        return Err(doc_err(path, "truncated Snappy literal length"));
                    }
                    let mut len_minus_1 = 0u64;
                    for i in 0..extra_bytes {
                        len_minus_1 |= (input[pos + i] as u64) << (8 * i);
                    }
                    pos += extra_bytes;
                    let len_u64 = len_minus_1
                        .checked_add(1)
                        .ok_or_else(|| doc_err(path, "Snappy literal length overflow"))?;
                    usize::try_from(len_u64)
                        .map_err(|_| doc_err(path, "Snappy literal length overflow"))?
                };
                if pos.checked_add(lit_len).is_none_or(|end| end > input.len()) {
                    return Err(doc_err(path, "truncated Snappy literal payload"));
                }
                if out.len().saturating_add(lit_len) > target_len {
                    return Err(doc_err(
                        path,
                        "Snappy literal exceeds declared chunk length",
                    ));
                }
                out.extend_from_slice(&input[pos..pos + lit_len]);
                pos += lit_len;
            }
            // Copy with 1-byte offset
            0b01 => {
                if pos >= input.len() {
                    return Err(doc_err(path, "truncated Snappy 1-byte copy offset"));
                }
                let copy_len = ((tag >> 2) & 0b111) as usize + 4;
                let offset = (((tag >> 5) as usize) << 8) | (input[pos] as usize);
                pos += 1;
                snappy_copy(out, start_len, target_len, offset, copy_len, path)?;
            }
            // Copy with 2-byte offset
            0b10 => {
                if pos + 2 > input.len() {
                    return Err(doc_err(path, "truncated Snappy 2-byte copy offset"));
                }
                let copy_len = (tag >> 2) as usize + 1;
                let offset = u16::from_le_bytes([input[pos], input[pos + 1]]) as usize;
                pos += 2;
                snappy_copy(out, start_len, target_len, offset, copy_len, path)?;
            }
            // Copy with 4-byte offset
            0b11 => {
                if pos + 4 > input.len() {
                    return Err(doc_err(path, "truncated Snappy 4-byte copy offset"));
                }
                let copy_len = (tag >> 2) as usize + 1;
                let offset = u32::from_le_bytes([
                    input[pos],
                    input[pos + 1],
                    input[pos + 2],
                    input[pos + 3],
                ]) as usize;
                pos += 4;
                snappy_copy(out, start_len, target_len, offset, copy_len, path)?;
            }
            _ => unreachable!(),
        }
    }

    if out.len() != target_len {
        return Err(doc_err(
            path,
            "Snappy chunk decompressed length does not match declared header",
        ));
    }
    Ok(())
}

fn snappy_copy(
    out: &mut Vec<u8>,
    chunk_start: usize,
    target_len: usize,
    offset: usize,
    copy_len: usize,
    path: &Path,
) -> Result<(), InterpreterError> {
    let chunk_written = out.len() - chunk_start;
    if offset == 0 || offset > chunk_written {
        return Err(doc_err(path, "invalid Snappy back-reference offset"));
    }
    if out.len().saturating_add(copy_len) > target_len {
        return Err(doc_err(path, "Snappy copy exceeds declared chunk length"));
    }
    for _ in 0..copy_len {
        let b = out[out.len() - offset];
        out.push(b);
    }
    Ok(())
}

/// Parses a decompressed IWA protobuf archive stream: repeated `[varint len][ArchiveInfo][payloads...]`.
fn parse_iwa_protobuf_stream(
    data: &[u8],
    format: DocumentFormat,
    path: &Path,
    max_output: usize,
    out: &mut String,
) -> Result<(), InterpreterError> {
    let mut pos = 0usize;
    let mut records = 0usize;

    while pos < data.len() {
        if out.len() >= max_output {
            break;
        }
        records += 1;
        if records > MAX_IWA_RECORDS {
            return Err(doc_err(
                path,
                format!("IWA stream exceeds record limit of {MAX_IWA_RECORDS}"),
            ));
        }
        let (info_len_u64, next_pos) = read_varint(&data[pos..])
            .ok_or_else(|| doc_err(path, "invalid IWA ArchiveInfo length varint"))?;
        pos += next_pos;
        let info_len = usize::try_from(info_len_u64)
            .map_err(|_| doc_err(path, "IWA ArchiveInfo length overflow"))?;
        if pos.checked_add(info_len).is_none_or(|end| end > data.len()) {
            return Err(doc_err(path, "truncated IWA ArchiveInfo message"));
        }
        let info_bytes = &data[pos..pos + info_len];
        pos += info_len;

        let msg_infos = parse_archive_info(info_bytes, &mut records, path)?;
        for (msg_type, msg_len) in msg_infos {
            if pos.checked_add(msg_len).is_none_or(|end| end > data.len()) {
                return Err(doc_err(path, "truncated IWA protobuf payload message"));
            }
            let payload = &data[pos..pos + msg_len];
            pos += msg_len;

            if out.len() < max_output {
                extract_iwork_message(msg_type, payload, format, max_output, out);
            }
        }
    }
    Ok(())
}

/// Decodes `TSP.ArchiveInfo` (field 2 = repeated `TSP.MessageInfo`), enforcing `MAX_IWA_RECORDS`
/// on every `MessageInfo` entry so a single `ArchiveInfo` cannot amplify memory.
fn parse_archive_info(
    bytes: &[u8],
    records: &mut usize,
    path: &Path,
) -> Result<Vec<(u32, usize)>, InterpreterError> {
    let mut pos = 0usize;
    let mut infos = Vec::new();
    while pos < bytes.len() {
        let (field_num, wire_type, next) = read_proto_tag(&bytes[pos..])
            .ok_or_else(|| doc_err(path, "malformed protobuf tag in ArchiveInfo"))?;
        pos += next;
        if field_num == 2 && wire_type == 2 {
            *records += 1;
            if *records > MAX_IWA_RECORDS {
                return Err(doc_err(
                    path,
                    format!("IWA stream exceeds record limit of {MAX_IWA_RECORDS}"),
                ));
            }
            let (slice, consumed) = read_proto_bytes(&bytes[pos..])
                .ok_or_else(|| doc_err(path, "truncated MessageInfo in ArchiveInfo"))?;
            pos += consumed;
            infos.push(parse_message_info(slice, path)?);
        } else {
            let skipped = skip_proto_field(&bytes[pos..], field_num, wire_type, 0)
                .ok_or_else(|| doc_err(path, "malformed protobuf field in ArchiveInfo"))?;
            pos += skipped;
        }
    }
    Ok(infos)
}

/// Decodes `TSP.MessageInfo` (field 1 = `uint32 type`, field 3 = `uint32 length`).
fn parse_message_info(bytes: &[u8], path: &Path) -> Result<(u32, usize), InterpreterError> {
    let mut pos = 0usize;
    let mut msg_type: Option<u32> = None;
    let mut msg_len: Option<usize> = None;
    while pos < bytes.len() {
        let (field_num, wire_type, next) = read_proto_tag(&bytes[pos..])
            .ok_or_else(|| doc_err(path, "malformed protobuf tag in MessageInfo"))?;
        pos += next;
        match (field_num, wire_type) {
            (1, 0) => {
                let (v, consumed) = read_varint(&bytes[pos..])
                    .ok_or_else(|| doc_err(path, "malformed MessageInfo.type"))?;
                pos += consumed;
                msg_type =
                    Some(u32::try_from(v).map_err(|_| doc_err(path, "MessageInfo.type overflow"))?);
            }
            (3, 0) => {
                let (v, consumed) = read_varint(&bytes[pos..])
                    .ok_or_else(|| doc_err(path, "malformed MessageInfo.length"))?;
                pos += consumed;
                msg_len = Some(
                    usize::try_from(v).map_err(|_| doc_err(path, "MessageInfo.length overflow"))?,
                );
            }
            _ => {
                let skipped = skip_proto_field(&bytes[pos..], field_num, wire_type, 0)
                    .ok_or_else(|| doc_err(path, "malformed protobuf field in MessageInfo"))?;
                pos += skipped;
            }
        }
    }
    let ty = msg_type.ok_or_else(|| doc_err(path, "MessageInfo missing required type"))?;
    let len = msg_len.ok_or_else(|| doc_err(path, "MessageInfo missing required length"))?;
    Ok((ty, len))
}

fn extract_iwork_message(
    msg_type: u32,
    payload: &[u8],
    format: DocumentFormat,
    max_output: usize,
    out: &mut String,
) {
    match msg_type {
        MSG_TSWP_STORAGE_A | MSG_TSWP_STORAGE_B => {
            extract_string_fields(payload, 3, max_output, out);
        }
        MSG_TSD_COMMENT_STORAGE => {
            extract_string_fields(payload, 1, max_output, out);
        }
        MSG_TST_TABLE_MODEL => {
            extract_string_fields(payload, 8, max_output, out);
        }
        MSG_TN_SHEET_ARCHIVE if format == DocumentFormat::Numbers => {
            extract_string_fields(payload, 1, max_output, out);
        }
        MSG_TST_TABLE_DATA_LIST_A | MSG_TST_TABLE_DATA_LIST_B | MSG_TST_TABLE_DATA_LIST_SEGMENT => {
            extract_table_data_list_strings(payload, max_output, out);
        }
        _ => {}
    }
}

/// Extracts UTF-8 string values at `target_field` from a protobuf message payload.
fn extract_string_fields(bytes: &[u8], target_field: u32, max_output: usize, out: &mut String) {
    let mut pos = 0usize;
    while pos < bytes.len() && out.len() < max_output {
        let Some((field_num, wire_type, next)) = read_proto_tag(&bytes[pos..]) else {
            break;
        };
        pos += next;
        if field_num == target_field && wire_type == 2 {
            let Some((slice, consumed)) = read_proto_bytes(&bytes[pos..]) else {
                break;
            };
            pos += consumed;
            if let Ok(s) = std::str::from_utf8(slice) {
                emit_iwork_text_block(s, max_output, out);
            }
        } else {
            let Some(skipped) = skip_proto_field(&bytes[pos..], field_num, wire_type, 0) else {
                break;
            };
            pos += skipped;
        }
    }
}

/// Zero-allocation two-pass extractor for `TST.TableDataList` / `TST.TableDataListSegment`.
/// Pass 1 verifies `listType == STRING (1)` (even when field 1 appears after entries); pass 2
/// streams field-3 `ListEntry` payloads with `refcount > 0` directly into `out`.
fn extract_table_data_list_strings(bytes: &[u8], max_output: usize, out: &mut String) {
    // Pass 1: find `listType` (field 1, wire type 0) with zero heap allocation.
    let mut pos = 0usize;
    let mut list_type: Option<u64> = None;
    while pos < bytes.len() {
        let Some((field_num, wire_type, next)) = read_proto_tag(&bytes[pos..]) else {
            return;
        };
        pos += next;
        if field_num == 1 && wire_type == 0 {
            let Some((v, consumed)) = read_varint(&bytes[pos..]) else {
                return;
            };
            pos += consumed;
            list_type = Some(v);
        } else {
            let Some(skipped) = skip_proto_field(&bytes[pos..], field_num, wire_type, 0) else {
                return;
            };
            pos += skipped;
        }
    }

    if list_type != Some(TABLE_DATA_LIST_TYPE_STRING) {
        return;
    }

    // Pass 2: stream field-3 `ListEntry` records directly into `out`.
    pos = 0;
    while pos < bytes.len() && out.len() < max_output {
        let Some((field_num, wire_type, next)) = read_proto_tag(&bytes[pos..]) else {
            return;
        };
        pos += next;
        if field_num == 3 && wire_type == 2 {
            let Some((entry, consumed)) = read_proto_bytes(&bytes[pos..]) else {
                return;
            };
            pos += consumed;
            let mut epos = 0usize;
            let mut refcount: u64 = 0;
            let mut text_val: Option<&str> = None;
            while epos < entry.len() {
                let Some((fnum, wtype, enext)) = read_proto_tag(&entry[epos..]) else {
                    break;
                };
                epos += enext;
                match (fnum, wtype) {
                    (2, 0) => {
                        let Some((v, econsumed)) = read_varint(&entry[epos..]) else {
                            break;
                        };
                        epos += econsumed;
                        refcount = v;
                    }
                    (3, 2) => {
                        let Some((slice, econsumed)) = read_proto_bytes(&entry[epos..]) else {
                            break;
                        };
                        epos += econsumed;
                        if let Ok(s) = std::str::from_utf8(slice) {
                            text_val = Some(s);
                        }
                    }
                    _ => {
                        let Some(skipped) = skip_proto_field(&entry[epos..], fnum, wtype, 0) else {
                            break;
                        };
                        epos += skipped;
                    }
                }
            }
            if refcount > 0
                && let Some(text) = text_val
            {
                emit_iwork_text_block(text, max_output, out);
            }
        } else {
            let Some(skipped) = skip_proto_field(&bytes[pos..], field_num, wire_type, 0) else {
                return;
            };
            pos += skipped;
        }
    }
}

/// Cleans iWork inline control characters (U+FFFC attachment placeholder, vertical tabs, page/section
/// breaks, Unicode line/paragraph separators) and appends non-empty text separated by a newline.
fn emit_iwork_text_block(raw: &str, max_output: usize, out: &mut String) {
    let mut cleaned = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\u{FFFC}' | '\u{0004}' | '\u{0005}' | '\u{0006}' | '\u{0007}' | '\u{000B}'
            | '\u{000C}' | '\u{2028}' | '\u{2029}' => cleaned.push('\n'),
            '\r' => cleaned.push('\n'),
            c if c.is_control() && c != '\n' && c != '\t' => {}
            c => cleaned.push(c),
        }
    }
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        return;
    }
    if !out.is_empty() && !out.ends_with('\n') {
        push_bounded(out, "\n", max_output);
    }
    push_bounded(out, trimmed, max_output);
}

// ---------------- Minimal pure-Rust Protobuf wire helpers ----------------

fn read_varint(bytes: &[u8]) -> Option<(u64, usize)> {
    let mut val = 0u64;
    let mut shift = 0u32;
    for (idx, &b) in bytes.iter().enumerate().take(10) {
        if idx == 9 && b > 1 {
            return None;
        }
        val |= ((b & 0x7F) as u64) << shift;
        if (b & 0x80) == 0 {
            return Some((val, idx + 1));
        }
        shift += 7;
    }
    None
}

fn read_proto_tag(bytes: &[u8]) -> Option<(u32, u8, usize)> {
    let (tag, consumed) = read_varint(bytes)?;
    let field_u64 = tag >> 3;
    // Valid protobuf field numbers are 1..=536_870_911 (2^29 - 1).
    if field_u64 == 0 || field_u64 > 0x1FFF_FFFF {
        return None;
    }
    let field_num = field_u64 as u32;
    let wire_type = (tag & 0x07) as u8;
    Some((field_num, wire_type, consumed))
}

fn read_proto_bytes(bytes: &[u8]) -> Option<(&[u8], usize)> {
    let (len_u64, head) = read_varint(bytes)?;
    let len = usize::try_from(len_u64).ok()?;
    let end = head.checked_add(len)?;
    if end > bytes.len() {
        return None;
    }
    Some((&bytes[head..end], end))
}

fn skip_proto_field(bytes: &[u8], start_field: u32, wire_type: u8, depth: usize) -> Option<usize> {
    if depth > MAX_PROTO_DEPTH {
        return None;
    }
    match wire_type {
        // Varint
        0 => read_varint(bytes).map(|(_, n)| n),
        // 64-bit fixed
        1 => (bytes.len() >= 8).then_some(8),
        // Length-delimited
        2 => read_proto_bytes(bytes).map(|(_, n)| n),
        // Start group (deprecated proto2 wire type) — require matching End Group field number.
        3 => {
            let mut pos = 0usize;
            while pos < bytes.len() {
                let (fnum, wt, next) = read_proto_tag(&bytes[pos..])?;
                pos += next;
                if wt == 4 {
                    return (fnum == start_field).then_some(pos);
                }
                pos += skip_proto_field(&bytes[pos..], fnum, wt, depth + 1)?;
            }
            None
        }
        // End group without start group
        4 => None,
        // 32-bit fixed
        5 => (bytes.len() >= 4).then_some(4),
        _ => None,
    }
}

// ---------------- Legacy iWork '09 XML (`index.xml[.gz]`, `index.apxl[.gz]`) ----------------

/// Decompresses up to `max_bytes` prefix of a gzip stream for extensionless sniffing (does not fail
/// if more uncompressed bytes exist beyond the prefix).
fn decompress_gzip_prefix(raw: &[u8], max_bytes: usize) -> Option<Vec<u8>> {
    let mut decoder = MultiGzDecoder::new(Cursor::new(raw));
    let mut buf = Vec::with_capacity(raw.len().min(max_bytes));
    decoder
        .by_ref()
        .take(max_bytes as u64)
        .read_to_end(&mut buf)
        .ok()?;
    Some(buf)
}

/// Strictly decompresses a gzip stream bounded to `max_bytes`, rejecting decompression bombs and
/// trailing garbage / unconsumed bytes.
fn decompress_gzip_bounded(
    raw: &[u8],
    path: &Path,
    max_bytes: usize,
) -> Result<Vec<u8>, InterpreterError> {
    let mut decoder = MultiGzDecoder::new(Cursor::new(raw));
    let mut buf = Vec::with_capacity(raw.len().min(64 * 1024));
    let cap = (max_bytes as u64).saturating_add(1);
    decoder
        .by_ref()
        .take(cap)
        .read_to_end(&mut buf)
        .map_err(|_| doc_err(path, "invalid gzip-compressed iWork '09 XML index"))?;
    if buf.len() > max_bytes {
        return Err(doc_err(
            path,
            "iWork '09 gzipped XML exceeds decompression limit",
        ));
    }
    if decoder.into_inner().position() as usize != raw.len() {
        return Err(doc_err(
            path,
            "trailing unconsumed bytes in gzip-compressed iWork '09 XML index",
        ));
    }
    Ok(buf)
}

/// Identifies an Apple iWork '09 XML root element by its Apple namespace URI (`xmlns*`) and root
/// element name so unrelated `<document>` / `<w:document>` XML files are never misclassified.
fn classify_iwork09_root(e: &BytesStart<'_>) -> Option<DocumentFormat> {
    let full = e.name().as_ref().to_ascii_lowercase();
    let local = local_name(&full);
    let mut has_sl_ns = false;
    let mut has_ls_ns = false;
    let mut has_key_ns = false;
    for attr in e.attributes().flatten() {
        let key = attr.key.as_ref();
        if (key == "xmlns" || key.starts_with("xmlns:"))
            && let Ok(val) = attr.normalized_value(quick_xml::XmlVersion::default())
        {
            let uri = val.trim();
            if uri == "http://developer.apple.com/namespaces/sl" {
                has_sl_ns = true;
            } else if uri == "http://developer.apple.com/namespaces/ls" {
                has_ls_ns = true;
            } else if uri == "http://developer.apple.com/namespaces/keynote2" {
                has_key_ns = true;
            }
        }
    }
    if has_sl_ns && (full.starts_with("sl:") || local == "document") {
        return Some(DocumentFormat::Pages);
    }
    if has_ls_ns && (full.starts_with("ls:") || local == "document") {
        return Some(DocumentFormat::Numbers);
    }
    if has_key_ns && (full.starts_with("key:") || local == "presentation") {
        return Some(DocumentFormat::Keynote);
    }
    None
}

fn sniff_iwork09_root(xml_bytes: &[u8]) -> Option<DocumentFormat> {
    let xml = decode_xml_bytes(xml_bytes);
    let mut reader = xml_reader(&xml);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                return classify_iwork09_root(&e);
            }
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
    }
}

fn extract_iwork09_xml(
    xml_bytes: &[u8],
    path: &Path,
    max_output: usize,
    out: &mut String,
) -> Result<(), InterpreterError> {
    let xml = decode_xml_bytes(xml_bytes);
    let mut reader = xml_reader(&xml);
    let mut depth = 0usize;
    let mut verified_root = false;
    let mut in_text_container = 0usize;

    loop {
        if out.len() >= max_output {
            break;
        }
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                depth += 1;
                if depth > MAX_XML_DEPTH {
                    return Err(doc_err(path, "iWork '09 XML exceeds nesting depth limit"));
                }
                let qname = e.name();
                let local = local_name(qname.as_ref());
                if !verified_root {
                    if classify_iwork09_root(&e).is_some() {
                        verified_root = true;
                    } else {
                        return Err(doc_err(path, "unexpected root element in iWork '09 XML"));
                    }
                }
                extract_iwork09_attrs(&e, local, max_output, out);
                if matches!(
                    local,
                    "p" | "span" | "t" | "ct" | "text-body" | "cell-text" | "s" | "footnote"
                ) {
                    in_text_container += 1;
                }
            }
            Ok(Event::Empty(e)) => {
                let qname = e.name();
                let local = local_name(qname.as_ref());
                if !verified_root {
                    if classify_iwork09_root(&e).is_some() {
                        verified_root = true;
                    } else {
                        return Err(doc_err(path, "unexpected root element in iWork '09 XML"));
                    }
                }
                extract_iwork09_attrs(&e, local, max_output, out);
                match local {
                    "br" | "lnbr" | "crbr" | "pgbr" | "contbr" | "colbr" | "sectbr" => {
                        push_bounded(out, "\n", max_output);
                    }
                    "tab" => {
                        push_bounded(out, "\t", max_output);
                    }
                    _ => {}
                }
            }
            Ok(Event::Text(e)) => {
                if in_text_container > 0 {
                    push_bounded(out, e.as_ref(), max_output);
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if in_text_container > 0
                    && let Some(resolved) = decode_xml_ref(&e)
                {
                    push_bounded(out, &resolved, max_output);
                }
            }
            Ok(Event::CData(e)) => {
                if in_text_container > 0 {
                    push_bounded(out, e.as_ref(), max_output);
                }
            }
            Ok(Event::End(e)) => {
                depth = depth.saturating_sub(1);
                let qname = e.name();
                let local = local_name(qname.as_ref());
                if matches!(
                    local,
                    "p" | "span" | "t" | "ct" | "text-body" | "cell-text" | "s" | "footnote"
                ) {
                    in_text_container = in_text_container.saturating_sub(1);
                }
                if matches!(local, "p" | "ct" | "text-body" | "cell-text" | "footnote")
                    && !out.is_empty()
                    && !out.ends_with('\n')
                {
                    push_bounded(out, "\n", max_output);
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => {
                return Err(doc_err(path, "malformed XML in iWork '09 index"));
            }
            _ => {}
        }
    }

    if !verified_root {
        return Err(doc_err(path, "empty iWork '09 XML index"));
    }
    Ok(())
}

fn looks_like_iwork09_style_id(val: &str) -> bool {
    let trimmed = val.trim();
    trimmed.starts_with("SFTCellStyle-")
        || trimmed.starts_with("SFWP")
        || trimmed.starts_with("sf:cell-style-")
        || trimmed.starts_with("SFTTableStyle-")
}

fn extract_iwork09_attrs(e: &BytesStart<'_>, local: &str, max_output: usize, out: &mut String) {
    // Numbers '09 stores workspace/table names in `sf:name`, and string cells in `sfa:s` on
    // `<sf:ct>` or `sf:s` on `<sf:t>`/`<sf:o>` (skipping internal style-reference IDs).
    let want_name = matches!(local, "workspace" | "tabular-model");
    let want_cell_s = matches!(local, "ct" | "t" | "o");
    if !want_name && !want_cell_s {
        return;
    }
    for attr in e.attributes().flatten() {
        let key = local_name(attr.key.as_ref());
        if ((want_name && key == "name") || (want_cell_s && key == "s"))
            && let Ok(val) = attr.normalized_value(quick_xml::XmlVersion::default())
            && !looks_like_iwork09_style_id(&val)
        {
            emit_iwork_text_block(&val, max_output, out);
        }
    }
}

#[cfg(test)]
pub(crate) mod test_helpers {
    /// Minimal raw Google Snappy encoder (literals, including >60-byte multi-byte lengths).
    pub(crate) fn snappy_encode_literals(input: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        encode_varint(input.len() as u64, &mut out);
        let mut pos = 0usize;
        while pos < input.len() {
            let chunk = (input.len() - pos).min(60);
            let tag = ((chunk - 1) as u8) << 2;
            out.push(tag);
            out.extend_from_slice(&input[pos..pos + chunk]);
            pos += chunk;
        }
        out
    }

    /// Wraps a raw protobuf byte stream into a valid Apple IWA Snappy chunk (`0x00` + 24-bit LE len).
    pub(crate) fn wrap_iwa_chunk(uncompressed_proto: &[u8]) -> Vec<u8> {
        let compressed = snappy_encode_literals(uncompressed_proto);
        let len_bytes = (compressed.len() as u32).to_le_bytes();
        let mut out = Vec::with_capacity(4 + compressed.len());
        out.push(0x00);
        out.extend_from_slice(&len_bytes[..3]);
        out.extend_from_slice(&compressed);
        out
    }

    pub(crate) fn encode_varint(mut v: u64, out: &mut Vec<u8>) {
        loop {
            let byte = (v & 0x7F) as u8;
            v >>= 7;
            if v == 0 {
                out.push(byte);
                break;
            } else {
                out.push(byte | 0x80);
            }
        }
    }

    pub(crate) fn pb_varint(field: u32, v: u64, out: &mut Vec<u8>) {
        encode_varint((field as u64) << 3, out);
        encode_varint(v, out);
    }

    pub(crate) fn pb_bytes(field: u32, data: &[u8], out: &mut Vec<u8>) {
        encode_varint(((field as u64) << 3) | 2, out);
        encode_varint(data.len() as u64, out);
        out.extend_from_slice(data);
    }

    /// Encodes one `[varint len][ArchiveInfo][payloads...]` record for an `.iwa` stream.
    pub(crate) fn build_iwa_record(id: u64, messages: &[(u32, Vec<u8>)]) -> Vec<u8> {
        let mut archive_info = Vec::new();
        pb_varint(1, id, &mut archive_info);
        for (ty, payload) in messages {
            let mut msg_info = Vec::new();
            pb_varint(1, *ty as u64, &mut msg_info);
            pb_varint(3, payload.len() as u64, &mut msg_info);
            pb_bytes(2, &msg_info, &mut archive_info);
        }
        let mut out = Vec::new();
        encode_varint(archive_info.len() as u64, &mut out);
        out.extend_from_slice(&archive_info);
        for (_, payload) in messages {
            out.extend_from_slice(payload);
        }
        out
    }

    pub(crate) fn tswp_storage(texts: &[&str]) -> Vec<u8> {
        let mut p = Vec::new();
        for t in texts {
            pb_bytes(3, t.as_bytes(), &mut p);
        }
        p
    }
}

#[cfg(test)]
mod tests {
    use super::test_helpers::*;
    use super::*;

    #[test]
    fn snappy_decompressor_handles_all_op_types_multi_chunk_and_rejects_bombs_and_bad_offsets() {
        // 1. 1-byte copy (RLE overlap), 2-byte copy, 4-byte copy, and >60-byte literal (1-byte extra length).
        let lit70 = vec![b'B'; 70];
        let mut raw = Vec::new();
        // Total output: 70 ('B') + 6 (1-byte copy) + 5 (2-byte copy) + 4 (4-byte copy) = 85 bytes
        encode_varint(85, &mut raw);
        // Literal of 70 bytes: len_code = 60 (1 extra byte), value = 69
        raw.push(60 << 2);
        raw.push(69);
        raw.extend_from_slice(&lit70);
        // Copy 1-byte offset: len = 6 -> ((6 - 4) << 2) | 0b01, offset = 1
        raw.push(((6 - 4) << 2) | 0b01);
        raw.push(1);
        // Copy 2-byte offset: len = 5 -> ((5 - 1) << 2) | 0b10, offset = 70
        raw.push(((5 - 1) << 2) | 0b10);
        raw.extend_from_slice(&70u16.to_le_bytes());
        // Copy 4-byte offset: len = 4 -> ((4 - 1) << 2) | 0b11, offset = 80
        raw.push(((4 - 1) << 2) | 0b11);
        raw.extend_from_slice(&80u32.to_le_bytes());

        let mut out = Vec::new();
        decompress_snappy_raw_into(&raw, &mut out, 256, Path::new("t.pages")).unwrap();
        assert_eq!(out.len(), 85);
        assert!(out.iter().all(|&b| b == b'B'));

        // 2. 4-byte extra literal length with len_minus_1 == u32::MAX fails cleanly without overflow panic.
        let mut u32max_lit = Vec::new();
        encode_varint(10, &mut u32max_lit);
        u32max_lit.push(63 << 2); // 4 extra bytes
        u32max_lit.extend_from_slice(&u32::MAX.to_le_bytes());
        let mut out_ov = Vec::new();
        assert!(
            decompress_snappy_raw_into(&u32max_lit, &mut out_ov, 64, Path::new("ov.pages"))
                .is_err()
        );

        // 3. Snappy bomb declared length exceeding budget rejected before allocation.
        let mut bomb = Vec::new();
        encode_varint(500_000_000, &mut bomb);
        let mut out2 = Vec::new();
        assert!(
            decompress_snappy_raw_into(&bomb, &mut out2, 1024, Path::new("bomb.pages")).is_err()
        );

        // 4. Zero offset & cross-chunk back-reference rejected.
        let mut bad_off = Vec::new();
        encode_varint(5, &mut bad_off);
        bad_off.push(0x00);
        bad_off.push(b'X');
        bad_off.push(0b01); // len 4, offset 0
        bad_off.push(0);
        let mut out3 = Vec::new();
        assert!(
            decompress_snappy_raw_into(&bad_off, &mut out3, 64, Path::new("bad.pages")).is_err()
        );

        // Cross-chunk back-reference: chunk 2 references offset 2 when chunk 2 only has 1 byte written.
        let chunk1 = wrap_iwa_chunk(b"ABCD");
        let mut bad_c2_raw = Vec::new();
        encode_varint(5, &mut bad_c2_raw);
        bad_c2_raw.push(0x00);
        bad_c2_raw.push(b'Z');
        bad_c2_raw.push(0b01); // len 4, offset = 2 (> 1 byte written in chunk 2)
        bad_c2_raw.push(2);
        let mut two_chunks = chunk1;
        two_chunks.push(0x00);
        two_chunks.extend_from_slice(&(bad_c2_raw.len() as u32).to_le_bytes()[..3]);
        two_chunks.extend_from_slice(&bad_c2_raw);
        assert!(decompress_iwa_stream(&two_chunks, Path::new("x.pages"), 1024).is_err());

        // 5. Valid multi-chunk IWA stream where one protobuf record spans two Snappy chunks.
        let full_rec = build_iwa_record(
            1,
            &[(MSG_TSWP_STORAGE_A, tswp_storage(&["Across two chunks!"]))],
        );
        let mid = full_rec.len() / 2;
        let mut multi = wrap_iwa_chunk(&full_rec[..mid]);
        multi.extend_from_slice(&wrap_iwa_chunk(&full_rec[mid..]));
        let joined = decompress_iwa_stream(&multi, Path::new("m.pages"), 4096).unwrap();
        let mut parsed_out = String::new();
        parse_iwa_protobuf_stream(
            &joined,
            DocumentFormat::Pages,
            Path::new("m.pages"),
            4096,
            &mut parsed_out,
        )
        .unwrap();
        assert_eq!(parsed_out, "Across two chunks!");
    }

    #[test]
    fn iwa_stream_extracts_storage_comments_tables_sheets_and_handles_out_of_order_list_type() {
        let mut stream = Vec::new();
        // Sheet name (Numbers type 2)
        let mut sheet = Vec::new();
        pb_bytes(1, b"Q4 Budget", &mut sheet);
        stream.extend(build_iwa_record(10, &[(MSG_TN_SHEET_ARCHIVE, sheet)]));

        // Table name (type 6001) + string table where `listType = 1` appears AFTER `entries`!
        let mut table_model = Vec::new();
        pb_bytes(8, b"Revenue Summary", &mut table_model);
        let mut reversed_list = Vec::new();
        for (k, rc, txt) in [
            (1u32, 2u32, "Product Line"),
            (2, 0, "DELETED_DEAD_CELL"),
            (3, 1, "Solar Inverter"),
        ] {
            let mut e = Vec::new();
            pb_varint(1, k as u64, &mut e);
            pb_varint(2, rc as u64, &mut e);
            pb_bytes(3, txt.as_bytes(), &mut e);
            pb_bytes(3, &e, &mut reversed_list);
        }
        pb_varint(1, 1, &mut reversed_list); // listType = STRING at the END

        // Non-string TableDataList (listType = 2 FORMAT) must be ignored.
        let mut fmt_list = Vec::new();
        pb_varint(1, 2, &mut fmt_list);
        let mut fmt_entry = Vec::new();
        pb_varint(1, 1, &mut fmt_entry);
        pb_varint(2, 1, &mut fmt_entry);
        pb_bytes(3, b"SHOULD_NOT_APPEAR_FORMAT", &mut fmt_entry);
        pb_bytes(3, &fmt_entry, &mut fmt_list);

        // TSWP StorageArchive with U+FFFC inline object replacement + comment
        let storage = tswp_storage(&["Heading\u{FFFC}Paragraph body"]);
        let mut comment = Vec::new();
        pb_bytes(1, b"Reviewer note", &mut comment);

        stream.extend(build_iwa_record(
            20,
            &[
                (MSG_TST_TABLE_MODEL, table_model),
                (MSG_TST_TABLE_DATA_LIST_A, reversed_list),
                (MSG_TST_TABLE_DATA_LIST_B, fmt_list),
                (MSG_TSWP_STORAGE_A, storage),
                (MSG_TSD_COMMENT_STORAGE, comment),
            ],
        ));

        let wrapped = wrap_iwa_chunk(&stream);
        let decompressed =
            decompress_iwa_stream(&wrapped, Path::new("b.numbers"), 64 * 1024).unwrap();
        let mut out = String::new();
        parse_iwa_protobuf_stream(
            &decompressed,
            DocumentFormat::Numbers,
            Path::new("b.numbers"),
            64 * 1024,
            &mut out,
        )
        .unwrap();

        assert!(out.contains("Q4 Budget"), "{out}");
        assert!(out.contains("Revenue Summary"), "{out}");
        assert!(out.contains("Product Line"), "{out}");
        assert!(out.contains("Solar Inverter"), "{out}");
        assert!(out.contains("Heading\nParagraph body"), "{out}");
        assert!(out.contains("Reviewer note"), "{out}");
        assert!(!out.contains("DELETED_DEAD_CELL"), "{out}");
        assert!(!out.contains("SHOULD_NOT_APPEAR_FORMAT"), "{out}");

        // For Pages, type 2 is NOT TN.SheetArchive and must not be extracted as a sheet name.
        let mut pages_out = String::new();
        parse_iwa_protobuf_stream(
            &decompressed,
            DocumentFormat::Pages,
            Path::new("b.pages"),
            64 * 1024,
            &mut pages_out,
        )
        .unwrap();
        assert!(!pages_out.contains("Q4 Budget"), "{pages_out}");
        assert!(pages_out.contains("Paragraph body"), "{pages_out}");
    }

    #[test]
    fn binary_plist_metadata_sniffing_and_record_cap_and_ordering_work() {
        // Binary plist (`bplist00`) with app version string detected cleanly.
        let val = plist::Value::Array(vec![plist::Value::String("Keynote 14.4".into())]);
        let mut bplist_bytes = Vec::new();
        val.to_writer_binary(&mut bplist_bytes).unwrap();
        assert_eq!(
            detect_iwork_app_from_metadata(&bplist_bytes),
            Some(DocumentFormat::Keynote)
        );

        // Single ArchiveInfo packing > MAX_IWA_RECORDS MessageInfo entries is rejected.
        let mut huge_archive_info = Vec::new();
        let mut one_msg_info = Vec::new();
        pb_varint(1, 2001, &mut one_msg_info);
        pb_varint(3, 0, &mut one_msg_info);
        for _ in 0..=MAX_IWA_RECORDS {
            pb_bytes(2, &one_msg_info, &mut huge_archive_info);
        }
        let mut records = 0usize;
        assert!(
            parse_archive_info(&huge_archive_info, &mut records, Path::new("dos.pages")).is_err()
        );

        // Ordering skips MasterSlide, DocumentStylesheet, ThemeStylesheet, Tile, CalculationEngine.
        let names = vec![
            "Index/MasterSlide-1.iwa".to_string(),
            "Index/Slide-10.iwa".to_string(),
            "Index/Slide-2.iwa".to_string(),
            "Index/DocumentStylesheet.iwa".to_string(),
            "Index/ThemeStylesheet-1.iwa".to_string(),
            "Index/Document.iwa".to_string(),
            "Index/Tables/Tile-1.iwa".to_string(),
            "Index/Tables/TableDataList-1.iwa".to_string(),
            "Index/Tables/DataList-2.iwa".to_string(),
            "Index/Tables/DataList-10.iwa".to_string(),
            "Index/CalculationEngine.iwa".to_string(),
        ];
        let ordered = collect_ordered_iwa_entries(&names, false);
        assert_eq!(
            ordered,
            vec![
                "Index/Document.iwa",
                "Index/Slide-2.iwa",
                "Index/Slide-10.iwa",
                "Index/Tables/DataList-2.iwa",
                "Index/Tables/DataList-10.iwa",
                "Index/Tables/TableDataList-1.iwa",
            ]
        );
    }
}
