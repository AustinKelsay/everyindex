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
/// Explicit plain-text extensions never sniff magic bytes so `.txt`/`.md` files discussing
/// RTF or ZIP syntax stay plain text.
pub fn detect_for_text_item(path: &Path) -> Option<DocumentFormat> {
    if let Some(fmt) = DocumentFormat::from_path(path) {
        return Some(fmt);
    }
    if is_explicit_plain_text_extension(path) {
        return None;
    }
    sniff_format(path)
}

pub(crate) fn eligible(item: &ScannedItem) -> bool {
    !item.cloud_only
        && item.media_kind == ItemMediaKind::Text
        && DocumentFormat::from_path(Path::new(&item.relative_path)).is_some()
}

fn sniff_format(path: &Path) -> Option<DocumentFormat> {
    let mut file = File::open(path).ok()?;
    let mut prefix = [0u8; 64];
    let n = file.read(&mut prefix).ok()?;
    let slice = &prefix[..n];
    let trimmed = strip_utf8_bom_and_ws(slice);
    if trimmed.starts_with(b"{\\rtf") {
        return Some(DocumentFormat::Rtf);
    }
    if slice.len() >= 4 && &slice[..4] == b"PK\x03\x04" {
        let mut archive = ZipArchive::new(file).ok()?;
        let count = archive.len().min(MAX_ZIP_ENTRIES);
        let mut has_word = false;
        let mut has_xl = false;
        let mut has_ppt = false;
        let mut has_epub = false;
        for i in 0..count {
            if let Ok(entry) = archive.by_index_raw(i) {
                match entry.name() {
                    "word/document.xml" => has_word = true,
                    "xl/workbook.xml" => has_xl = true,
                    "ppt/presentation.xml" => has_ppt = true,
                    "META-INF/container.xml" => has_epub = true,
                    _ => {}
                }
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
        let mut magic = [0u8; 8];
        let n = file.read(&mut magic)?;
        if n >= OLE2_MAGIC.len() && magic == OLE2_MAGIC {
            return Err(doc_err(
                path,
                "encrypted or legacy binary Office document cannot be read without a password",
            ));
        }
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
}
