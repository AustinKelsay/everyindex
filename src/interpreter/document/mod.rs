//! Pure-Rust Office and ebook **Interpreter** (`.docx`, `.xlsx`, `.pptx`, `.epub`, `.rtf`).

mod epub;
mod ooxml;
mod rtf;
mod xml;

pub use crate::connector::DocumentFormat;
use crate::connector::{ItemMediaKind, ScannedItem, is_explicit_plain_text_extension};
use crate::interpreter::InterpreterError;
use crate::interpreter::text::{max_extracted_text_bytes, truncate_utf8_to_max_bytes};
use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;
use zip::ZipArchive;

/// Interpreter name stored in `interpretations` and `interpreter_runs`.
pub const NAME: &str = "document_text";

/// Interpreter version stored in `interpretations` and `interpreter_runs`.
pub const VERSION: &str = "1";

/// Maximum compressed/raw document size accepted by the built-in document Interpreter (128 MiB).
pub const MAX_DOCUMENT_FILE_BYTES: u64 = 128 * 1024 * 1024;

/// Maximum ZIP entries scanned inside a single OOXML or EPUB archive.
pub const MAX_ZIP_ENTRIES: usize = 2_048;

/// Maximum uncompressed bytes read from a single ZIP entry (16 MiB).
pub const MAX_ENTRY_DECOMPRESSED_BYTES: usize = 16 * 1024 * 1024;

/// Maximum total uncompressed bytes read across all entries of one archive (32 MiB).
pub const MAX_TOTAL_DECOMPRESSED_BYTES: usize = 32 * 1024 * 1024;

/// OLE2 Compound File Binary signature (used by encrypted OOXML wrappers and legacy Office files).
const OLE2_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// Detects whether a text-kind Item should be handled by [`DocumentInterpreter`].
/// Explicit plain-text extensions never sniff magic bytes or MIME hints so `.txt`/`.md` files
/// discussing RTF or ZIP syntax stay plain text.
pub fn resolve_format_for_text_item(
    path: &Path,
    hint: Option<DocumentFormat>,
) -> Option<DocumentFormat> {
    if let Some(fmt) = DocumentFormat::from_path(path) {
        return Some(fmt);
    }
    if is_explicit_plain_text_extension(path) {
        return None;
    }
    if let Some(fmt) = hint {
        return Some(fmt);
    }
    sniff_format(path)
}

pub fn detect_for_text_item(path: &Path) -> Option<DocumentFormat> {
    resolve_format_for_text_item(path, None)
}

pub(crate) fn eligible(item: &ScannedItem) -> bool {
    if item.cloud_only || item.media_kind != ItemMediaKind::Text {
        return false;
    }
    let rel = Path::new(&item.relative_path);
    DocumentFormat::from_path(rel).is_some()
        || (!is_explicit_plain_text_extension(rel) && item.document_format.is_some())
}

fn sniff_format(path: &Path) -> Option<DocumentFormat> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > MAX_DOCUMENT_FILE_BYTES {
        return None;
    }
    let mut file = File::open(path).ok()?;
    let mut prefix = [0u8; 64];
    let n = file.read(&mut prefix).ok()?;
    let slice = &prefix[..n];
    let trimmed = strip_utf8_bom_and_ws(slice);
    if trimmed.starts_with(b"{\\rtf") {
        return Some(DocumentFormat::Rtf);
    }
    if slice.len() >= 4 && &slice[..4] == b"PK\x03\x04" {
        let limits = ExtractionLimits {
            max_file_bytes: MAX_DOCUMENT_FILE_BYTES,
            max_zip_entries: MAX_ZIP_ENTRIES,
            max_entry_bytes: MAX_ENTRY_DECOMPRESSED_BYTES,
            max_total_decompressed_bytes: MAX_TOTAL_DECOMPRESSED_BYTES,
            max_output_bytes: 64 * 1024,
        };
        let mut zip = BoundedZip::open(path, limits).ok()?;
        let names = zip.entry_names();
        let mut has_word = false;
        let mut has_xl = false;
        let mut has_ppt = false;
        let mut has_epub = false;
        for name in &names {
            match name.as_str() {
                "word/document.xml" => has_word = true,
                "xl/workbook.xml" => has_xl = true,
                "ppt/presentation.xml" => has_ppt = true,
                "META-INF/container.xml" => has_epub = true,
                _ => {}
            }
        }
        if has_word {
            return Some(DocumentFormat::Docx);
        }
        if has_xl {
            return Some(DocumentFormat::Xlsx);
        }
        if has_ppt {
            return Some(DocumentFormat::Pptx);
        }
        if has_epub {
            return Some(DocumentFormat::Epub);
        }
        if let Ok(Some(ct_bytes)) = zip.read_entry_optional(path, "[Content_Types].xml") {
            let ct = String::from_utf8_lossy(&ct_bytes);
            if ct.contains("wordprocessingml.document.main+xml") {
                return Some(DocumentFormat::Docx);
            }
            if ct.contains("spreadsheetml.sheet.main+xml") {
                return Some(DocumentFormat::Xlsx);
            }
            if ct.contains("presentationml.presentation.main+xml") {
                return Some(DocumentFormat::Pptx);
            }
        }
    }
    None
}

pub(crate) fn strip_utf8_bom_and_ws(mut bytes: &[u8]) -> &[u8] {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        bytes = rest;
    }
    while let Some((&b, rest)) = bytes.split_first() {
        if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
            bytes = rest;
        } else {
            break;
        }
    }
    bytes
}

#[derive(Debug, Default, Clone, Copy)]
pub struct DocumentInterpreter;

impl DocumentInterpreter {
    pub fn new() -> Self {
        Self
    }

    pub fn name(&self) -> &str {
        NAME
    }

    pub fn version(&self) -> &str {
        VERSION
    }

    pub fn extract_text(
        &self,
        path: &Path,
        format: DocumentFormat,
    ) -> Result<String, InterpreterError> {
        let max_output = max_extracted_text_bytes();
        self.extract_text_with_limits(
            path,
            format,
            ExtractionLimits {
                max_file_bytes: MAX_DOCUMENT_FILE_BYTES,
                max_zip_entries: MAX_ZIP_ENTRIES,
                max_entry_bytes: MAX_ENTRY_DECOMPRESSED_BYTES,
                max_total_decompressed_bytes: MAX_TOTAL_DECOMPRESSED_BYTES,
                max_output_bytes: max_output,
            },
        )
    }

    pub(crate) fn extract_text_with_limits(
        &self,
        path: &Path,
        format: DocumentFormat,
        limits: ExtractionLimits,
    ) -> Result<String, InterpreterError> {
        let meta = std::fs::metadata(path)?;
        if meta.len() > limits.max_file_bytes {
            return Err(doc_err(
                path,
                format!(
                    "file size {} bytes exceeds limit of {} bytes",
                    meta.len(),
                    limits.max_file_bytes
                ),
            ));
        }

        let raw = match format {
            DocumentFormat::Docx => ooxml::extract_docx(path, limits)?,
            DocumentFormat::Xlsx => ooxml::extract_xlsx(path, limits)?,
            DocumentFormat::Pptx => ooxml::extract_pptx(path, limits)?,
            DocumentFormat::Epub => epub::extract_epub(path, limits)?,
            DocumentFormat::Rtf => rtf::extract_rtf(path, limits)?,
        };

        Ok(truncate_utf8_to_max_bytes(
            normalize_output(raw),
            limits.max_output_bytes,
        ))
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct ExtractionLimits {
    pub max_file_bytes: u64,
    pub max_zip_entries: usize,
    pub max_entry_bytes: usize,
    pub max_total_decompressed_bytes: usize,
    pub max_output_bytes: usize,
}

pub(crate) fn doc_err(path: &Path, message: impl Into<String>) -> InterpreterError {
    InterpreterError::DocumentExtraction {
        path: path.display().to_string(),
        message: message.into(),
    }
}

/// Normalizes line endings and trims trailing blank lines without destroying structure.
pub(crate) fn normalize_output(input: String) -> String {
    let mut out = String::with_capacity(input.len());
    let mut consecutive_empty = 0usize;
    for raw_line in input.replace("\r\n", "\n").replace('\r', "\n").split('\n') {
        let trimmed_end = raw_line.trim_end_matches([' ', '\t']);
        if trimmed_end.is_empty() {
            if !out.is_empty() && consecutive_empty == 0 {
                out.push('\n');
                consecutive_empty = 1;
            }
        } else {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(trimmed_end);
            consecutive_empty = 0;
        }
    }
    while out.ends_with('\n') {
        out.pop();
    }
    out
}

/// Safe ZIP reader enforcing entry-count, per-entry, and total decompression budgets.
pub(crate) struct BoundedZip {
    archive: ZipArchive<File>,
    limits: ExtractionLimits,
    total_read: usize,
}

impl BoundedZip {
    pub(crate) fn open(path: &Path, limits: ExtractionLimits) -> Result<Self, InterpreterError> {
        let mut file = File::open(path)?;
        let file_len = file.metadata()?.len();
        if file_len > limits.max_file_bytes {
            return Err(doc_err(
                path,
                format!(
                    "file size {} bytes exceeds limit of {} bytes",
                    file_len, limits.max_file_bytes
                ),
            ));
        }
        let mut magic = [0u8; 8];
        let n = file.read(&mut magic)?;
        if n >= OLE2_MAGIC.len() && magic == OLE2_MAGIC {
            return Err(doc_err(
                path,
                "encrypted or legacy binary Office document cannot be read without a password",
            ));
        }
        check_zip_entry_count_before_open(&mut file, file_len, path, limits.max_zip_entries)?;
        file.seek(std::io::SeekFrom::Start(0))?;
        let archive = ZipArchive::new(file)
            .map_err(|e| doc_err(path, format!("invalid ZIP archive: {e}")))?;
        if archive.len() > limits.max_zip_entries {
            return Err(doc_err(
                path,
                format!(
                    "archive entry count {} exceeds limit of {}",
                    archive.len(),
                    limits.max_zip_entries
                ),
            ));
        }
        Ok(Self {
            archive,
            limits,
            total_read: 0,
        })
    }

    pub(crate) fn entry_names(&mut self) -> Vec<String> {
        let mut names = Vec::with_capacity(self.archive.len());
        for i in 0..self.archive.len() {
            if let Ok(entry) = self.archive.by_index_raw(i) {
                names.push(entry.name().to_string());
            }
        }
        names
    }

    pub(crate) fn read_entry_optional(
        &mut self,
        doc_path: &Path,
        entry_name: &str,
    ) -> Result<Option<Vec<u8>>, InterpreterError> {
        let normalized = normalize_zip_path(entry_name)
            .ok_or_else(|| doc_err(doc_path, format!("invalid archive path '{entry_name}'")))?;
        let file = match self.archive.by_name(&normalized) {
            Ok(f) => f,
            Err(zip::result::ZipError::FileNotFound) => return Ok(None),
            Err(zip::result::ZipError::UnsupportedArchive(msg))
                if msg.to_ascii_lowercase().contains("password")
                    || msg.to_ascii_lowercase().contains("encrypt") =>
            {
                return Err(doc_err(doc_path, "encrypted archive entry cannot be read"));
            }
            Err(e) => {
                return Err(doc_err(
                    doc_path,
                    format!("failed reading archive entry '{normalized}': {e}"),
                ));
            }
        };

        let remaining_total = self
            .limits
            .max_total_decompressed_bytes
            .saturating_sub(self.total_read);
        let cap = self.limits.max_entry_bytes.min(remaining_total);
        let mut buf = Vec::new();
        file.take((cap as u64).saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|e| {
                doc_err(
                    doc_path,
                    format!("failed decompressing '{normalized}': {e}"),
                )
            })?;
        if buf.len() > cap {
            return Err(doc_err(
                doc_path,
                format!("archive entry '{normalized}' exceeds decompression limit"),
            ));
        }
        self.total_read = self.total_read.saturating_add(buf.len());
        Ok(Some(buf))
    }
}

/// Resolves a relative target inside a ZIP archive against `base_dir`, rejecting traversal
/// above the archive root or empty paths.
pub(crate) fn resolve_zip_path(base_dir: &str, target: &str) -> Option<String> {
    let target = target.trim();
    if target.is_empty() || target.contains('\0') {
        return None;
    }
    let combined = if let Some(stripped) = target.strip_prefix('/') {
        stripped.to_string()
    } else if base_dir.is_empty() {
        target.to_string()
    } else {
        format!("{base_dir}/{target}")
    };
    normalize_zip_path(&combined)
}

pub(crate) fn normalize_zip_path(raw: &str) -> Option<String> {
    if raw.contains('\0') {
        return None;
    }
    let cleaned = raw.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in cleaned.split('/') {
        match seg {
            "" | "." => continue,
            ".." => {
                parts.pop()?;
            }
            other => parts.push(other),
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

pub(crate) fn parent_zip_dir(entry_path: &str) -> &str {
    match entry_path.rfind('/') {
        Some(idx) => &entry_path[..idx],
        None => "",
    }
}

/// Checks every candidate Zip32 EOCD and reachable ZIP64 EOCD across the entire file against
/// `max_entries` before `ZipArchive::new` runs. Because `zip::ZipArchive::get_metadata` can
/// fall back to an earlier EOCD if a later directory fails full header parsing, this scan never
/// stops early on the first valid-looking footer: any reachable directory exceeding `max_entries`
/// is rejected before `ZipArchive::new` can allocate metadata or deduplicate duplicate entry names.
fn check_zip_entry_count_before_open(
    file: &mut File,
    file_len: u64,
    doc_path: &Path,
    max_entries: usize,
) -> Result<(), InterpreterError> {
    const EOCD_MIN_LEN: u64 = 22;
    const CHUNK_LEN: usize = 64 * 1024;
    if file_len < EOCD_MIN_LEN {
        return Err(doc_err(doc_path, "invalid ZIP archive: file too short"));
    }

    let mut found_valid_footer = false;
    let mut search_end = file_len;
    while search_end >= EOCD_MIN_LEN {
        let chunk_start = search_end.saturating_sub(CHUNK_LEN as u64);
        let read_len = (search_end - chunk_start) as usize;
        file.seek(std::io::SeekFrom::Start(chunk_start))?;
        let mut buf = vec![0u8; read_len];
        file.read_exact(&mut buf)?;

        // Scan backward for every `PK\x05\x06` EOCD candidate whose 22-byte header fits in `file_len`.
        let max_rel = read_len.saturating_sub(4);
        for rel in (0..=max_rel).rev() {
            if &buf[rel..rel + 4] != b"PK\x05\x06" {
                continue;
            }
            let eocd_offset = chunk_start + rel as u64;
            if eocd_offset + EOCD_MIN_LEN > file_len {
                continue;
            }
            let mut hdr = [0u8; 22];
            if rel + 22 <= read_len {
                hdr.copy_from_slice(&buf[rel..rel + 22]);
            } else {
                file.seek(std::io::SeekFrom::Start(eocd_offset))?;
                file.read_exact(&mut hdr)?;
            }

            let comment_len = u16::from_le_bytes([hdr[20], hdr[21]]) as u64;
            if eocd_offset + EOCD_MIN_LEN + comment_len > file_len {
                continue;
            }
            let entries_disk = u16::from_le_bytes([hdr[8], hdr[9]]) as u64;
            let entries_total = u16::from_le_bytes([hdr[10], hdr[11]]) as u64;
            let cd_size = u32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]);
            let cd_offset = u32::from_le_bytes([hdr[16], hdr[17], hdr[18], hdr[19]]);

            // `zip` checks ZIP64 whenever entry count OR central directory offset is saturated
            // (we also check `entries_disk` / `cd_size` saturation).
            let may_be_zip64 = entries_total == u16::MAX as u64
                || entries_disk == u16::MAX as u64
                || cd_offset == u32::MAX
                || cd_size == u32::MAX;

            if may_be_zip64 && inspect_zip64_for_eocd(file, eocd_offset, max_entries, doc_path)? {
                found_valid_footer = true;
            }

            // Also inspect the Zip32 branch (reached when no valid ZIP64 locator/EOCD applied).
            let count = entries_disk.max(entries_total);
            let zip32_valid = entries_total == 0
                || (u64::from(cd_offset) < eocd_offset
                    && has_signature_in_range(
                        file,
                        b"PK\x01\x02",
                        u64::from(cd_offset),
                        eocd_offset,
                    )?);
            if zip32_valid {
                if count > max_entries as u64 {
                    return Err(doc_err(
                        doc_path,
                        format!("archive entry count {count} exceeds limit of {max_entries}"),
                    ));
                }
                found_valid_footer = true;
            }
        }

        if chunk_start == 0 {
            break;
        }
        // Overlap by 3 bytes so a signature straddling a chunk boundary is never missed.
        search_end = chunk_start.saturating_add(3);
    }

    if !found_valid_footer {
        return Err(doc_err(
            doc_path,
            "invalid ZIP archive: missing end of central directory",
        ));
    }
    Ok(())
}

/// Checks every reachable ZIP64 EOCD record for a candidate Zip32 EOCD.
/// Rejects immediately if any candidate ZIP64 directory reports more than `max_entries`.
/// Returns `Ok(true)` if at least one structurally plausible ZIP64 footer was observed.
fn inspect_zip64_for_eocd(
    file: &mut File,
    eocd_offset: u64,
    max_entries: usize,
    doc_path: &Path,
) -> Result<bool, InterpreterError> {
    if eocd_offset < 20 {
        return Ok(false);
    }
    let loc_offset = eocd_offset - 20;
    file.seek(std::io::SeekFrom::Start(loc_offset))?;
    let mut loc = [0u8; 20];
    file.read_exact(&mut loc)?;
    if &loc[0..4] != b"PK\x06\x07" {
        return Ok(false);
    }
    let z64_rel_offset = u64::from_le_bytes(loc[8..16].try_into().unwrap());
    let num_disks = u32::from_le_bytes(loc[16..20].try_into().unwrap());
    if num_disks > 1 || z64_rel_offset >= loc_offset {
        return Ok(false);
    }

    let mut found = false;
    let mut cursor = z64_rel_offset;
    while let Some(z64_pos) = find_signature_in_range(file, b"PK\x06\x06", cursor, loc_offset)? {
        cursor = z64_pos.saturating_add(4);
        if z64_pos.saturating_add(56) > loc_offset {
            break;
        }
        file.seek(std::io::SeekFrom::Start(z64_pos))?;
        let mut z64 = [0u8; 56];
        file.read_exact(&mut z64)?;
        let z64_disk = u64::from_le_bytes(z64[24..32].try_into().unwrap());
        let z64_total = u64::from_le_bytes(z64[32..40].try_into().unwrap());
        let z64_cd_offset = u64::from_le_bytes(z64[48..56].try_into().unwrap());
        let archive_offset = z64_pos.saturating_sub(z64_rel_offset);
        let count = z64_disk.max(z64_total);

        if z64_total == 0 {
            if count > max_entries as u64 {
                return Err(doc_err(
                    doc_path,
                    format!("archive entry count {count} exceeds limit of {max_entries}"),
                ));
            }
            found = true;
            continue;
        }
        let Some(abs_cd_offset) = z64_cd_offset.checked_add(archive_offset) else {
            continue;
        };
        if abs_cd_offset >= z64_pos {
            continue;
        }
        if has_signature_in_range(file, b"PK\x01\x02", abs_cd_offset, z64_pos)? {
            if count > max_entries as u64 {
                return Err(doc_err(
                    doc_path,
                    format!("archive entry count {count} exceeds limit of {max_entries}"),
                ));
            }
            found = true;
        }
    }
    Ok(found)
}

fn has_signature_in_range(
    file: &mut File,
    sig: &[u8; 4],
    start: u64,
    end: u64,
) -> Result<bool, InterpreterError> {
    Ok(find_signature_in_range(file, sig, start, end)?.is_some())
}

fn find_signature_in_range(
    file: &mut File,
    sig: &[u8; 4],
    start: u64,
    end: u64,
) -> Result<Option<u64>, InterpreterError> {
    if start.saturating_add(4) > end {
        return Ok(None);
    }
    // Fast path: check exact `start` first (valid non-prepended ZIPs hit immediately in 4 bytes).
    file.seek(std::io::SeekFrom::Start(start))?;
    let mut head = [0u8; 4];
    file.read_exact(&mut head)?;
    if &head == sig {
        return Ok(Some(start));
    }

    const BUF_LEN: usize = 64 * 1024;
    let mut pos = start;
    while pos.saturating_add(4) <= end {
        let to_read = (end - pos).min(BUF_LEN as u64) as usize;
        file.seek(std::io::SeekFrom::Start(pos))?;
        let mut buf = vec![0u8; to_read];
        file.read_exact(&mut buf)?;
        for idx in 0..=to_read.saturating_sub(4) {
            if &buf[idx..idx + 4] == sig {
                return Ok(Some(pos + idx as u64));
            }
        }
        if pos + to_read as u64 >= end {
            break;
        }
        pos = pos + to_read as u64 - 3;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use tempfile::TempDir;
    use zip::CompressionMethod;
    use zip::write::SimpleFileOptions;

    fn write_zip(dir: &TempDir, name: &str, entries: &[(&str, &[u8])]) -> std::path::PathBuf {
        let path = dir.path().join(name);
        let file = File::create(&path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        for (entry_name, bytes) in entries {
            writer.start_file(*entry_name, opts).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
        path
    }

    #[test]
    fn docx_extracts_metadata_body_tables_notes_and_skips_deleted_and_field_codes() {
        let dir = TempDir::new().unwrap();
        let core_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"
  xmlns:dc="http://purl.org/dc/elements/1.1/">
  <dc:title>Q3 Vendor Agreement</dc:title>
  <dc:creator>Taylor Morgan</dc:creator>
  <cp:keywords>procurement, renewal</cp:keywords>
</cp:coreProperties>"#;
        let doc_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:body>
    <w:p>
      <w:r><w:t>Hello </w:t></w:r>
      <w:r><w:t>world</w:t></w:r>
      <w:del><w:r><w:delText>redacted old draft</w:delText></w:r></w:del>
      <w:r><w:instrText>HYPERLINK "https://example.invalid/noise"</w:instrText></w:r>
    </w:p>
    <w:tbl>
      <w:tr>
        <w:tc><w:p><w:r><w:t>Item</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>Cost</w:t></w:r></w:p></w:tc>
      </w:tr>
      <w:tr>
        <w:tc><w:p><w:r><w:t>Cabin roof</w:t></w:r></w:p></w:tc>
        <w:tc><w:p><w:r><w:t>$4,200</w:t></w:r></w:p></w:tc>
      </w:tr>
    </w:tbl>
  </w:body>
</w:document>"#;
        let header_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:hdr xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:p><w:r><w:t>CONFIDENTIAL HEADER</w:t></w:r></w:p>
</w:hdr>"#;
        let footnote_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:footnotes xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:footnote w:id="1"><w:p><w:r><w:t>See appendix B</w:t></w:r></w:p></w:footnote>
</w:footnotes>"#;
        let comments_xml = br#"<?xml version="1.0" encoding="UTF-8"?>
<w:comments xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main">
  <w:comment w:id="0"><w:p><w:r><w:t>Legal signed off Friday</w:t></w:r></w:p></w:comment>
</w:comments>"#;

        let path = write_zip(
            &dir,
            "agreement.docx",
            &[
                ("docProps/core.xml", core_xml),
                ("word/document.xml", doc_xml),
                ("word/header1.xml", header_xml),
                ("word/footnotes.xml", footnote_xml),
                ("word/comments.xml", comments_xml),
            ],
        );

        let interp = DocumentInterpreter::new();
        let text = interp.extract_text(&path, DocumentFormat::Docx).unwrap();
        assert!(text.contains("Q3 Vendor Agreement"), "got:\n{text}");
        assert!(text.contains("Taylor Morgan"), "got:\n{text}");
        assert!(text.contains("procurement, renewal"), "got:\n{text}");
        assert!(text.contains("Hello world"), "got:\n{text}");
        assert!(text.contains("Cabin roof\t$4,200"), "got:\n{text}");
        assert!(text.contains("CONFIDENTIAL HEADER"), "got:\n{text}");
        assert!(text.contains("See appendix B"), "got:\n{text}");
        assert!(text.contains("Legal signed off Friday"), "got:\n{text}");
        assert!(!text.contains("redacted old draft"), "got:\n{text}");
        assert!(!text.contains("HYPERLINK"), "got:\n{text}");
    }

    #[test]
    fn docx_rejects_encrypted_ole2_and_zip_bomb_decompression() {
        let dir = TempDir::new().unwrap();
        let encrypted = dir.path().join("locked.docx");
        std::fs::write(&encrypted, OLE2_MAGIC).unwrap();
        let interp = DocumentInterpreter::new();
        let err = interp
            .extract_text(&encrypted, DocumentFormat::Docx)
            .unwrap_err();
        assert!(
            err.to_string().contains("encrypted"),
            "unexpected error: {err}"
        );

        // Highly compressible payload exceeding small per-entry test cap.
        let payload = format!(
            "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body><w:p><w:r><w:t>{}</w:t></w:r></w:p></w:body></w:document>",
            "A".repeat(4096)
        );
        let bomb = write_zip(
            &dir,
            "bomb.docx",
            &[("word/document.xml", payload.as_bytes())],
        );
        let err = interp
            .extract_text_with_limits(
                &bomb,
                DocumentFormat::Docx,
                ExtractionLimits {
                    max_file_bytes: MAX_DOCUMENT_FILE_BYTES,
                    max_zip_entries: MAX_ZIP_ENTRIES,
                    max_entry_bytes: 512,
                    max_total_decompressed_bytes: 1024,
                    max_output_bytes: 1024,
                },
            )
            .unwrap_err();
        assert!(
            err.to_string().contains("decompression limit"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn xlsx_extracts_sheets_in_workbook_order_shared_strings_inline_values_and_comments() {
        let dir = TempDir::new().unwrap();
        let workbook = br#"<?xml version="1.0" encoding="UTF-8"?>
<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <sheets>
    <sheet name="Summary" sheetId="1" r:id="rId2"/>
    <sheet name="Q3 Expenses" sheetId="2" r:id="rId1"/>
  </sheets>
</workbook>"#;
        let rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet2.xml"/>
</Relationships>"#;
        let shared = br#"<?xml version="1.0" encoding="UTF-8"?>
<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <si><t>Category</t></si>
  <si><r><t>Cabin </t></r><r><t>Solar</t></r><rPh sb="0" eb="1"><t>PHONETIC_NOISE</t></rPh></si>
  <si><t>Approved</t></si>
</sst>"#;
        let sheet2 = br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="inlineStr"><is><t>Annual Total</t></is></c>
      <c r="B1"><f>SUM(Expenses!B2:B9)</f><v>12850</v></c>
      <c r="C1" t="b"><v>1</v></c>
    </row>
  </sheetData>
</worksheet>"#;
        let sheet1 = br#"<?xml version="1.0" encoding="UTF-8"?>
<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <sheetData>
    <row r="1">
      <c r="A1" t="s"><v>0</v></c>
      <c r="B1" t="s"><v>2</v></c>
    </row>
    <row r="2">
      <c r="A2" t="s"><v>1</v></c>
      <c r="B2" t="b"><v>0</v></c>
    </row>
  </sheetData>
</worksheet>"#;
        let comments = br#"<?xml version="1.0" encoding="UTF-8"?>
<comments xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">
  <commentList>
    <comment ref="B1"><text><r><t>Verified by accounting</t></r></text></comment>
  </commentList>
</comments>"#;

        let path = write_zip(
            &dir,
            "budget.xlsx",
            &[
                ("xl/workbook.xml", workbook),
                ("xl/_rels/workbook.xml.rels", rels),
                ("xl/sharedStrings.xml", shared),
                ("xl/worksheets/sheet1.xml", sheet1),
                ("xl/worksheets/sheet2.xml", sheet2),
                ("xl/comments1.xml", comments),
            ],
        );

        let text = DocumentInterpreter::new()
            .extract_text(&path, DocumentFormat::Xlsx)
            .unwrap();
        let summary_pos = text.find("Sheet: Summary").expect("Summary sheet missing");
        let expenses_pos = text
            .find("Sheet: Q3 Expenses")
            .expect("Q3 Expenses sheet missing");
        assert!(summary_pos < expenses_pos, "workbook order wrong:\n{text}");
        assert!(text.contains("Annual Total\t12850\tTRUE"), "got:\n{text}");
        assert!(text.contains("Cabin Solar\tFALSE"), "got:\n{text}");
        assert!(text.contains("Verified by accounting"), "got:\n{text}");
        assert!(!text.contains("PHONETIC_NOISE"), "got:\n{text}");
        assert!(!text.contains("SUM(Expenses"), "got:\n{text}");
    }

    #[test]
    fn pptx_extracts_slides_in_presentation_order_tables_and_speaker_notes() {
        let dir = TempDir::new().unwrap();
        let pres = br#"<?xml version="1.0" encoding="UTF-8"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
  xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">
  <p:sldIdLst>
    <p:sldId id="256" r:id="rId2"/>
    <p:sldId id="257" r:id="rId1"/>
  </p:sldIdLst>
</p:presentation>"#;
        let pres_rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide1.xml"/>
  <Relationship Id="rId2" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/slide" Target="slides/slide2.xml"/>
</Relationships>"#;
        let slide2 = br#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <p:cSld><p:spTree><p:sp><p:txBody>
    <a:p><a:r><a:t>Opening Keynote</a:t></a:r></a:p>
    <a:p><a:r><a:t>Private local search</a:t></a:r></a:p>
  </p:txBody></p:sp></p:spTree></p:cSld>
</p:sld>"#;
        let slide2_rels = br#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
  <Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/notesSlide" Target="../notesSlides/notesSlide2.xml"/>
</Relationships>"#;
        let notes2 = br#"<?xml version="1.0" encoding="UTF-8"?>
<p:notes xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <p:cSld><p:spTree><p:sp><p:txBody>
    <a:p><a:r><a:t>Mention Tailscale latency demo</a:t></a:r></a:p>
    <a:p><a:fld id="{1}" type="slidenum"><a:t>1</a:t></a:fld></a:p>
  </p:txBody></p:sp></p:spTree></p:cSld>
</p:notes>"#;
        let slide1 = br#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"
  xmlns:a="http://schemas.openxmlformats.org/drawingml/2006/main">
  <p:cSld><p:spTree><p:graphicFrame><a:graphic><a:graphicData><a:tbl>
    <a:tr>
      <a:tc><a:txBody><a:p><a:r><a:t>Metric</a:t></a:r></a:p></a:txBody></a:tc>
      <a:tc><a:txBody><a:p><a:r><a:t>18 ms</a:t></a:r></a:p></a:txBody></a:tc>
    </a:tr>
  </a:tbl></a:graphicData></a:graphic></p:graphicFrame></p:spTree></p:cSld>
</p:sld>"#;

        let path = write_zip(
            &dir,
            "deck.pptx",
            &[
                ("ppt/presentation.xml", pres),
                ("ppt/_rels/presentation.xml.rels", pres_rels),
                ("ppt/slides/slide1.xml", slide1),
                ("ppt/slides/slide2.xml", slide2),
                ("ppt/slides/_rels/slide2.xml.rels", slide2_rels),
                ("ppt/notesSlides/notesSlide2.xml", notes2),
            ],
        );

        let text = DocumentInterpreter::new()
            .extract_text(&path, DocumentFormat::Pptx)
            .unwrap();
        let keynote_pos = text.find("Opening Keynote").expect("slide 1 missing");
        let metric_pos = text.find("Metric\t18 ms").expect("slide 2 table missing");
        assert!(keynote_pos < metric_pos, "slide order wrong:\n{text}");
        assert!(text.contains("Slide 1"), "got:\n{text}");
        assert!(text.contains("Slide 2"), "got:\n{text}");
        assert!(
            text.contains("Mention Tailscale latency demo"),
            "got:\n{text}"
        );

        // Valid image-only slide returns empty text without failing Sync.
        let empty_slide = br#"<?xml version="1.0" encoding="UTF-8"?>
<p:sld xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:cSld><p:spTree/></p:cSld></p:sld>"#;
        let empty_path = write_zip(
            &dir,
            "images-only.pptx",
            &[("ppt/slides/slide1.xml", empty_slide)],
        );
        let empty_text = DocumentInterpreter::new()
            .extract_text(&empty_path, DocumentFormat::Pptx)
            .unwrap();
        assert!(empty_text.is_empty(), "expected empty, got: {empty_text:?}");
    }

    #[test]
    fn epub_extracts_metadata_and_spine_order_skips_scripts_and_handles_encryption() {
        let dir = TempDir::new().unwrap();
        let container = br#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="OEBPS/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>"#;
        let opf = br#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <metadata xmlns:dc="http://purl.org/dc/elements/1.1/">
    <dc:title>Deep Modules in Practice</dc:title>
    <dc:creator>Jordan Lee</dc:creator>
    <dc:subject>Software Design</dc:subject>
  </metadata>
  <manifest>
    <item id="ch1" href="text/ch1.xhtml" media-type="application/xhtml+xml"/>
    <item id="ch2" href="text/chap%202.xhtml" media-type="application/xhtml+xml"/>
    <item id="css" href="styles/main.css" media-type="text/css"/>
  </manifest>
  <spine>
    <itemref idref="ch2"/>
    <itemref idref="ch1"/>
  </spine>
</package>"#;
        let ch2 = br#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
  <head><title>Ignored Head Title</title><style>body { color: red; }</style></head>
  <body>
    <h1>Prologue &mdash; Local First</h1>
    <p>Keep interfaces small&nbsp;&amp;&nbsp;deep&#x2019;s rule.</p>
    <script>alert("no_script_noise")</script>
  </body>
</html>"#;
        let ch1 = br#"<?xml version="1.0" encoding="UTF-8"?>
<html xmlns="http://www.w3.org/1999/xhtml">
  <body><h2>Chapter One</h2><p>Boundary contracts outlive internals.</p></body>
</html>"#;
        // Font-only encryption.xml (common in legitimate EPUBs) must NOT block extraction.
        let font_enc = br#"<?xml version="1.0" encoding="UTF-8"?>
<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container"
  xmlns:enc="http://www.w3.org/2001/04/xmlenc#">
  <enc:EncryptedData><enc:CipherData><enc:CipherReference URI="OEBPS/fonts/serif.woff"/></enc:CipherData></enc:EncryptedData>
</encryption>"#;

        let path = write_zip(
            &dir,
            "book.epub",
            &[
                ("mimetype", b"application/epub+zip"),
                ("META-INF/container.xml", container),
                ("META-INF/encryption.xml", font_enc),
                ("OEBPS/content.opf", opf),
                ("OEBPS/text/ch1.xhtml", ch1),
                ("OEBPS/text/chap 2.xhtml", ch2),
                ("OEBPS/styles/main.css", b"body { margin: 0; }"),
            ],
        );

        let text = DocumentInterpreter::new()
            .extract_text(&path, DocumentFormat::Epub)
            .unwrap();
        assert!(text.contains("Deep Modules in Practice"), "got:\n{text}");
        assert!(text.contains("Jordan Lee"), "got:\n{text}");
        let prologue_pos = text
            .find("Prologue \u{2014} Local First")
            .expect("prologue missing");
        let ch1_pos = text.find("Chapter One").expect("chapter one missing");
        assert!(prologue_pos < ch1_pos, "spine order wrong:\n{text}");
        assert!(
            text.contains("Keep interfaces small & deep\u{2019}s rule."),
            "got:\n{text}"
        );
        assert!(!text.contains("no_script_noise"), "got:\n{text}");
        assert!(!text.contains("color: red"), "got:\n{text}");
        assert!(!text.contains("Ignored Head Title"), "got:\n{text}");

        // DRM encrypting a spine chapter must return an explicit extraction error.
        let drm_enc = br#"<?xml version="1.0" encoding="UTF-8"?>
<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container"
  xmlns:enc="http://www.w3.org/2001/04/xmlenc#">
  <enc:EncryptedData><enc:CipherData><enc:CipherReference URI="OEBPS/text/ch1.xhtml"/></enc:CipherData></enc:EncryptedData>
</encryption>"#;
        let drm_path = write_zip(
            &dir,
            "drm.epub",
            &[
                ("META-INF/container.xml", container),
                ("META-INF/encryption.xml", drm_enc),
                ("OEBPS/content.opf", opf),
                ("OEBPS/text/ch1.xhtml", ch1),
                ("OEBPS/text/chap 2.xhtml", ch2),
            ],
        );
        let err = DocumentInterpreter::new()
            .extract_text(&drm_path, DocumentFormat::Epub)
            .unwrap_err();
        assert!(err.to_string().contains("DRM"), "unexpected error: {err}");
    }

    #[test]
    fn rtf_extracts_info_unicode_codepages_tables_skips_binary_and_rejects_invalid() {
        let dir = TempDir::new().unwrap();
        // U+1F680 (🚀) in UTF-16 surrogate pair: 0xD83D (-10179), 0xDE80 (-8576).
        // \bin5 }}}}x embeds braces that must be skipped as raw binary.
        let rtf = br#"{\rtf1\ansi\ansicpg1252\uc1
{\fonttbl{\f0 Helvetica;}}
{\colortbl;\red0\green0\blue0;}
{\*\generator Synthetic Test Engine;}
{\info{\title Cabin Inspection Notes}{\author Sam Rivera}}
{\pict\bin5 }}}}x}
Caf\'e9 budget \emdash  \ldblquote Launch \u-10179?\u-8576?\rdblquote\par
Roof\cell $4,200\cell\row
Literal \{braces\} and \\slash\par
}"#;
        let path = dir.path().join("notes.rtf");
        std::fs::write(&path, rtf).unwrap();

        let interp = DocumentInterpreter::new();
        let text = interp.extract_text(&path, DocumentFormat::Rtf).unwrap();
        assert!(text.contains("Cabin Inspection Notes"), "got:\n{text}");
        assert!(text.contains("Sam Rivera"), "got:\n{text}");
        assert!(
            text.contains("Caf\u{00e9} budget \u{2014} \u{201c}Launch \u{1f680}\u{201d}"),
            "got:\n{text}"
        );
        assert!(text.contains("Roof\t$4,200"), "got:\n{text}");
        assert!(
            text.contains("Literal {braces} and \\slash"),
            "got:\n{text}"
        );
        assert!(!text.contains("Helvetica"), "got:\n{text}");
        assert!(!text.contains("Synthetic Test Engine"), "got:\n{text}");

        // UTF-8 codepage multi-byte hex run: 0xF0 0x9F 0x9A 0x80 = 🚀
        let utf8_rtf = br#"{\rtf1\ansi\ansicpg65001 Rocket \'f0\'9f\'9a\'80 ready}"#;
        let utf8_path = dir.path().join("utf8.rtf");
        std::fs::write(&utf8_path, utf8_rtf).unwrap();
        let utf8_text = interp
            .extract_text(&utf8_path, DocumentFormat::Rtf)
            .unwrap();
        assert_eq!(utf8_text, "Rocket \u{1f680} ready");

        // Invalid non-RTF file fails cleanly.
        let bad_path = dir.path().join("corrupt.rtf");
        std::fs::write(&bad_path, b"not actually rtf").unwrap();
        let err = interp
            .extract_text(&bad_path, DocumentFormat::Rtf)
            .unwrap_err();
        assert!(err.to_string().contains("RTF"), "unexpected error: {err}");

        // Explicit .txt starting with {\rtf1 must NOT be hijacked by DocumentFormat detection.
        let txt_path = dir.path().join("example.txt");
        std::fs::write(&txt_path, rtf).unwrap();
        assert_eq!(detect_for_text_item(&txt_path), None);
        // Extensionless file starting with {\rtf1 IS detected as RTF.
        let extless_path = dir.path().join("remote-rtf-item");
        std::fs::write(&extless_path, rtf).unwrap();
        assert_eq!(
            detect_for_text_item(&extless_path),
            Some(DocumentFormat::Rtf)
        );
    }

    #[test]
    fn rejects_zip_path_traversal_malformed_encryption_and_allows_empty_pptx() {
        assert_eq!(normalize_zip_path("../../etc/passwd"), None);
        assert_eq!(resolve_zip_path("OEBPS", "../../outside.xhtml"), None);
        assert_eq!(
            resolve_zip_path("OEBPS", "text/../ch1.xhtml").as_deref(),
            Some("OEBPS/ch1.xhtml")
        );

        let dir = TempDir::new().unwrap();
        let interp = DocumentInterpreter::new();

        // EPUB with traversal in container.xml must fail cleanly.
        let bad_container = br#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="../../escape.opf"/></rootfiles>
</container>"#;
        let traversal_epub = write_zip(
            &dir,
            "traversal.epub",
            &[("META-INF/container.xml", bad_container)],
        );
        let err = interp
            .extract_text(&traversal_epub, DocumentFormat::Epub)
            .unwrap_err();
        assert!(err.to_string().contains("invalid OPF path"), "{err}");

        // EPUB with malformed META-INF/encryption.xml must fail closed rather than ignore DRM.
        let ok_container = br#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles><rootfile full-path="OEBPS/content.opf"/></rootfiles>
</container>"#;
        let ok_opf = br#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0">
  <manifest><item id="c1" href="ch1.xhtml" media-type="application/xhtml+xml"/></manifest>
  <spine><itemref idref="c1"/></spine>
</package>"#;
        let bad_enc_epub = write_zip(
            &dir,
            "bad-enc.epub",
            &[
                ("META-INF/container.xml", ok_container),
                (
                    "META-INF/encryption.xml",
                    b"<encryption><broken attr=\"unclosed",
                ),
                ("OEBPS/content.opf", ok_opf),
                ("OEBPS/ch1.xhtml", b"<html><body><p>Hello</p></body></html>"),
            ],
        );
        let err = interp
            .extract_text(&bad_enc_epub, DocumentFormat::Epub)
            .unwrap_err();
        assert!(err.to_string().contains("encryption.xml"), "{err}");

        // Valid zero-slide PPTX returns empty text rather than failing Sync.
        let zero_slide_pres = br#"<?xml version="1.0" encoding="UTF-8"?>
<p:presentation xmlns:p="http://schemas.openxmlformats.org/presentationml/2006/main"><p:sldIdLst/></p:presentation>"#;
        let zero_slide_pptx = write_zip(
            &dir,
            "empty.pptx",
            &[("ppt/presentation.xml", zero_slide_pres)],
        );
        let empty = interp
            .extract_text(&zero_slide_pptx, DocumentFormat::Pptx)
            .unwrap();
        assert!(empty.is_empty(), "expected empty, got: {empty:?}");
    }

    #[test]
    fn enforces_xlsx_output_cap_zip_entry_limit_truncation_html_entities_rtf_fallback_and_empty_si()
    {
        let dir = TempDir::new().unwrap();
        let interp = DocumentInterpreter::new();

        // S1: XLSX shared-string expansion stops cleanly at max_output_bytes.
        let big_str = "X".repeat(200);
        let sst = format!(
            r#"<sst xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><si/><si><t>{big_str}</t></si></sst>"#
        );
        let row_cells: String = (0..50).map(|_| r#"<c t="s"><v>1</v></c>"#).collect();
        let sheet = format!(
            r#"<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><sheetData><row r="1">{row_cells}</row></sheetData></worksheet>"#
        );
        let xlsx_cap = write_zip(
            &dir,
            "cap.xlsx",
            &[
                ("xl/sharedStrings.xml", sst.as_bytes()),
                ("xl/worksheets/sheet1.xml", sheet.as_bytes()),
            ],
        );
        let bounded = interp
            .extract_text_with_limits(
                &xlsx_cap,
                DocumentFormat::Xlsx,
                ExtractionLimits {
                    max_file_bytes: MAX_DOCUMENT_FILE_BYTES,
                    max_zip_entries: MAX_ZIP_ENTRIES,
                    max_entry_bytes: MAX_ENTRY_DECOMPRESSED_BYTES,
                    max_total_decompressed_bytes: MAX_TOTAL_DECOMPRESSED_BYTES,
                    max_output_bytes: 256,
                },
            )
            .unwrap();
        assert!(bounded.len() <= 256, "len={}", bounded.len());
        // S8: self-closing <si/> preserved index 1 for `big_str`.
        assert!(bounded.contains("XXXX"), "got: {bounded:?}");

        // S2: Pre-flight EOCD entry count limit rejects archives before ZipArchive::new.
        let many_entries = write_zip(
            &dir,
            "many.docx",
            &[
                ("a.xml", b"<a/>"),
                ("b.xml", b"<b/>"),
                ("c.xml", b"<c/>"),
                ("word/document.xml", b"<w:document/>"),
            ],
        );
        let err = interp
            .extract_text_with_limits(
                &many_entries,
                DocumentFormat::Docx,
                ExtractionLimits {
                    max_file_bytes: MAX_DOCUMENT_FILE_BYTES,
                    max_zip_entries: 2,
                    max_entry_bytes: MAX_ENTRY_DECOMPRESSED_BYTES,
                    max_total_decompressed_bytes: MAX_TOTAL_DECOMPRESSED_BYTES,
                    max_output_bytes: 1024,
                },
            )
            .unwrap_err();
        assert!(err.to_string().contains("entry count"), "{err}");

        // S3: Truncated DOCX XML and truncated RTF both fail cleanly.
        let trunc_docx = write_zip(
            &dir,
            "trunc.docx",
            &[(
                "word/document.xml",
                br#"<w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p><w:r><w:t>cut off"#,
            )],
        );
        let err = interp
            .extract_text(&trunc_docx, DocumentFormat::Docx)
            .unwrap_err();
        assert!(err.to_string().contains("truncated XML"), "{err}");

        let trunc_rtf = dir.path().join("trunc.rtf");
        std::fs::write(&trunc_rtf, br"{\rtf1\ansi unclosed group").unwrap();
        let err = interp
            .extract_text(&trunc_rtf, DocumentFormat::Rtf)
            .unwrap_err();
        assert!(err.to_string().contains("truncated RTF"), "{err}");

        // S6: EPUB resolves standard HTML5 named entities (&eacute;, &euml;).
        let container = br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>"#;
        let opf = br#"<package xmlns="http://www.idpf.org/2007/opf" version="2.0"><manifest><item id="c" href="c.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="c"/></spine></package>"#;
        let xhtml = br#"<html xmlns="http://www.w3.org/1999/xhtml"><body><p>Un caf&eacute; &amp; No&euml;l.</p></body></html>"#;
        let ent_epub = write_zip(
            &dir,
            "entities.epub",
            &[
                ("META-INF/container.xml", container),
                ("book.opf", opf),
                ("c.xhtml", xhtml),
            ],
        );
        assert_eq!(
            interp
                .extract_text(&ent_epub, DocumentFormat::Epub)
                .unwrap(),
            "Un caf\u{00e9} & No\u{00eb}l."
        );

        // S7: RTF consumes control-symbol fallbacks (\~) without flushing surrogate state.
        let fallback_rtf = dir.path().join("fallback.rtf");
        std::fs::write(
            &fallback_rtf,
            br"{\rtf1\ansi\uc1 A\u945\~B\u-10179\~\u-8576\~C}",
        )
        .unwrap();
        assert_eq!(
            interp
                .extract_text(&fallback_rtf, DocumentFormat::Rtf)
                .unwrap(),
            "A\u{03b1}B\u{1f680}C"
        );

        // S10: Remaining output cap must not truncate shared-string index `12` to `1`.
        let idx_sst = format!(
            "<sst><si/><si><t>Quince</t></si>{}<si><t>Apple</t></si></sst>",
            "<si/>".repeat(10)
        );
        let idx_sheet =
            r#"<worksheet><sheetData><row><c t="s"><v>12</v></c></row></sheetData></worksheet>"#;
        let idx_xlsx = write_zip(
            &dir,
            "idx.xlsx",
            &[
                ("xl/sharedStrings.xml", idx_sst.as_bytes()),
                ("xl/worksheets/sheet1.xml", idx_sheet.as_bytes()),
            ],
        );
        let capped = interp
            .extract_text_with_limits(
                &idx_xlsx,
                DocumentFormat::Xlsx,
                ExtractionLimits {
                    max_file_bytes: MAX_DOCUMENT_FILE_BYTES,
                    max_zip_entries: MAX_ZIP_ENTRIES,
                    max_entry_bytes: MAX_ENTRY_DECOMPRESSED_BYTES,
                    max_total_decompressed_bytes: MAX_TOTAL_DECOMPRESSED_BYTES,
                    max_output_bytes: 15,
                },
            )
            .unwrap();
        assert_eq!(capped, "Sheet: Sheet1\nA");

        // S2 (fallback footer after corrupt trailing directory): A trailing EOCD pointing to a
        // valid-signature but corrupt CDFH fails `zip::read_central_header` and falls back to the
        // earlier 4-entry EOCD; scanning every footer rejects it before `ZipArchive::new`.
        let mut with_corrupt_tail = std::fs::read(&many_entries).unwrap();
        let corrupt_cd_offset = with_corrupt_tail.len() as u32;
        with_corrupt_tail.extend_from_slice(b"PK\x01\x02");
        with_corrupt_tail.extend_from_slice(&[0xFFu8; 42]);
        let mut trailing_eocd = [0u8; 22];
        trailing_eocd[0..4].copy_from_slice(b"PK\x05\x06");
        trailing_eocd[8..10].copy_from_slice(&1u16.to_le_bytes());
        trailing_eocd[10..12].copy_from_slice(&1u16.to_le_bytes());
        trailing_eocd[12..16].copy_from_slice(&46u32.to_le_bytes());
        trailing_eocd[16..20].copy_from_slice(&corrupt_cd_offset.to_le_bytes());
        with_corrupt_tail.extend_from_slice(&trailing_eocd);
        let corrupt_tail_path = dir.path().join("corrupt-tail.docx");
        std::fs::write(&corrupt_tail_path, with_corrupt_tail).unwrap();
        let err = interp
            .extract_text_with_limits(
                &corrupt_tail_path,
                DocumentFormat::Docx,
                ExtractionLimits {
                    max_file_bytes: MAX_DOCUMENT_FILE_BYTES,
                    max_zip_entries: 2,
                    max_entry_bytes: MAX_ENTRY_DECOMPRESSED_BYTES,
                    max_total_decompressed_bytes: MAX_TOTAL_DECOMPRESSED_BYTES,
                    max_output_bytes: 1024,
                },
            )
            .unwrap_err();
        assert!(err.to_string().contains("entry count 4"), "{err}");

        // S2 (ZIP64 saturated offset): Consistent ZIP64 archive (4 real 46-byte CD headers so
        // `eocd64_offset >= 4 * 46` passes `zip`'s consistency check) with Zip32 count=1 and
        // `cd_offset = u32::MAX` must still be rejected by preflight when `max_zip_entries = 2`.
        let mut z64_archive = Vec::new();
        for _ in 0..4 {
            z64_archive.extend_from_slice(b"PK\x01\x02");
            z64_archive.extend_from_slice(&[0u8; 42]);
        }
        let z64_eocd_offset = z64_archive.len() as u64;
        let mut z64_eocd = [0u8; 56];
        z64_eocd[0..4].copy_from_slice(b"PK\x06\x06");
        z64_eocd[4..12].copy_from_slice(&44u64.to_le_bytes());
        z64_eocd[24..32].copy_from_slice(&4u64.to_le_bytes());
        z64_eocd[32..40].copy_from_slice(&4u64.to_le_bytes());
        z64_eocd[40..48].copy_from_slice(&(4u64 * 46).to_le_bytes());
        z64_eocd[48..56].copy_from_slice(&0u64.to_le_bytes());
        z64_archive.extend_from_slice(&z64_eocd);
        let mut z64_loc = [0u8; 20];
        z64_loc[0..4].copy_from_slice(b"PK\x06\x07");
        z64_loc[8..16].copy_from_slice(&z64_eocd_offset.to_le_bytes());
        z64_loc[16..20].copy_from_slice(&1u32.to_le_bytes());
        z64_archive.extend_from_slice(&z64_loc);
        let mut z32_eocd = [0u8; 22];
        z32_eocd[0..4].copy_from_slice(b"PK\x05\x06");
        z32_eocd[8..10].copy_from_slice(&1u16.to_le_bytes());
        z32_eocd[10..12].copy_from_slice(&1u16.to_le_bytes());
        z32_eocd[16..20].copy_from_slice(&u32::MAX.to_le_bytes());
        z64_archive.extend_from_slice(&z32_eocd);
        let z64_path = dir.path().join("z64-offset.docx");
        std::fs::write(&z64_path, z64_archive).unwrap();
        let err = interp
            .extract_text_with_limits(
                &z64_path,
                DocumentFormat::Docx,
                ExtractionLimits {
                    max_file_bytes: MAX_DOCUMENT_FILE_BYTES,
                    max_zip_entries: 2,
                    max_entry_bytes: MAX_ENTRY_DECOMPRESSED_BYTES,
                    max_total_decompressed_bytes: MAX_TOTAL_DECOMPRESSED_BYTES,
                    max_output_bytes: 1024,
                },
            )
            .unwrap_err();
        assert!(err.to_string().contains("entry count 4"), "{err}");

        // S11: Zero-padded shared-string index longer than 32 bytes parses cleanly.
        let padded_sst = r#"<sst><si><t>First</t></si><si><t>Second</t></si></sst>"#;
        let padded_sheet = format!(
            r#"<worksheet><sheetData><row><c t="s"><v>{}1</v></c></row></sheetData></worksheet>"#,
            "0".repeat(32)
        );
        let padded_xlsx = write_zip(
            &dir,
            "padded.xlsx",
            &[
                ("xl/sharedStrings.xml", padded_sst.as_bytes()),
                ("xl/worksheets/sheet1.xml", padded_sheet.as_bytes()),
            ],
        );
        assert_eq!(
            interp
                .extract_text(&padded_xlsx, DocumentFormat::Xlsx)
                .unwrap(),
            "Sheet: Sheet1\nSecond"
        );
    }
}
