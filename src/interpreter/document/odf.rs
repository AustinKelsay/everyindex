//! Pure-Rust OpenDocument Format (ODF 1.2/1.3) Interpreters (`.odt`, `.ods`, `.odp`) — ADR 0029.

use super::xml::{
    decode_xml_bytes, decode_xml_ref, local_name, push_bounded, push_char_bounded, xml_reader,
};
use super::{BoundedZip, ExtractionLimits, doc_err};
use crate::connector::DocumentFormat;
use crate::interpreter::InterpreterError;
use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};
use std::path::Path;

fn attr_local(e: &BytesStart<'_>, wanted: &str) -> Option<String> {
    for attr in e.attributes().flatten() {
        if local_name(attr.key.as_ref()) == wanted
            && let Ok(val) = attr.normalized_value(XmlVersion::default())
        {
            return Some(val.into_owned());
        }
    }
    None
}

fn has_odf_office_namespace_or_prefix(e: &BytesStart<'_>) -> bool {
    let raw_name = e.name();
    let qname = raw_name.as_ref();
    if qname.starts_with("office:") {
        return true;
    }
    for attr in e.attributes().flatten() {
        let key = attr.key.as_ref();
        if (key == "xmlns" || key.starts_with("xmlns:"))
            && let Ok(val) = attr.normalized_value(XmlVersion::default())
            && val.starts_with("urn:oasis:names:tc:opendocument:xmlns:office:")
        {
            return true;
        }
    }
    false
}

/// Sniffs an extensionless ZIP archive for ODF (`mimetype` entry, `META-INF/manifest.xml` root
/// `media-type`, or `content.xml` `<office:document-content>` / `<office:body>` child element).
pub(super) fn sniff_odf_format(zip: &mut BoundedZip, path: &Path) -> Option<DocumentFormat> {
    if let Ok(Some(bytes)) = zip.read_entry_optional(path, "mimetype")
        && let Ok(mime) = std::str::from_utf8(&bytes)
        && let Some(fmt) = DocumentFormat::from_mime(mime)
        && matches!(
            fmt,
            DocumentFormat::Odt | DocumentFormat::Ods | DocumentFormat::Odp
        )
    {
        return Some(fmt);
    }

    if let Ok(Some(manifest_bytes)) = zip.read_entry_optional(path, "META-INF/manifest.xml")
        && let Some(fmt) = sniff_manifest_media_type(&manifest_bytes)
    {
        return Some(fmt);
    }

    if let Ok(Some(content_bytes)) = zip.read_entry_optional(path, "content.xml") {
        return sniff_content_body_kind(&content_bytes);
    }

    None
}

fn sniff_manifest_media_type(bytes: &[u8]) -> Option<DocumentFormat> {
    let text = decode_xml_bytes(bytes);
    let mut reader = xml_reader(&text);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e)) => {
                if local_name(e.name().as_ref()) == "file-entry"
                    && attr_local(&e, "full-path").as_deref() == Some("/")
                    && let Some(mt) = attr_local(&e, "media-type")
                    && let Some(fmt) = DocumentFormat::from_mime(&mt)
                    && matches!(
                        fmt,
                        DocumentFormat::Odt | DocumentFormat::Ods | DocumentFormat::Odp
                    )
                {
                    return Some(fmt);
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    None
}

fn sniff_content_body_kind(bytes: &[u8]) -> Option<DocumentFormat> {
    let text = decode_xml_bytes(bytes);
    let mut reader = xml_reader(&text);
    let mut saw_root = false;
    let mut in_body = false;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if !saw_root {
                    saw_root = true;
                    if name != "document-content" || !has_odf_office_namespace_or_prefix(&e) {
                        return None;
                    }
                    continue;
                }
                if name == "body" {
                    in_body = true;
                } else if in_body {
                    return match name {
                        "text" => Some(DocumentFormat::Odt),
                        "spreadsheet" => Some(DocumentFormat::Ods),
                        "presentation" => Some(DocumentFormat::Odp),
                        _ => None,
                    };
                }
            }
            Ok(Event::Empty(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if !saw_root {
                    return None;
                }
                if in_body {
                    return match name {
                        "text" => Some(DocumentFormat::Odt),
                        "spreadsheet" => Some(DocumentFormat::Ods),
                        "presentation" => Some(DocumentFormat::Odp),
                        _ => None,
                    };
                }
            }
            Ok(Event::End(e)) => {
                if in_body && local_name(e.name().as_ref()) == "body" {
                    break;
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    None
}

pub(super) fn extract_odt(
    path: &Path,
    limits: ExtractionLimits,
) -> Result<String, InterpreterError> {
    extract_odf(path, limits, OdfKind::Text)
}

pub(super) fn extract_ods(
    path: &Path,
    limits: ExtractionLimits,
) -> Result<String, InterpreterError> {
    extract_odf(path, limits, OdfKind::Spreadsheet)
}

pub(super) fn extract_odp(
    path: &Path,
    limits: ExtractionLimits,
) -> Result<String, InterpreterError> {
    extract_odf(path, limits, OdfKind::Presentation)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OdfKind {
    Text,
    Spreadsheet,
    Presentation,
}

fn extract_odf(
    path: &Path,
    limits: ExtractionLimits,
    kind: OdfKind,
) -> Result<String, InterpreterError> {
    let mut zip = BoundedZip::open(path, limits)?;
    check_manifest_not_encrypted(&mut zip, path, kind)?;

    let mut out = String::new();
    append_odf_metadata(&mut zip, path, &mut out, limits.max_output_bytes)?;

    let content_bytes = zip
        .read_entry_optional(path, "content.xml")?
        .ok_or_else(|| doc_err(path, "missing 'content.xml' in ODF archive"))?;

    match kind {
        OdfKind::Text => {
            extract_odt_content(&content_bytes, path, &mut out, limits.max_output_bytes)?;
            if out.len() < limits.max_output_bytes
                && let Some(styles_bytes) = zip.read_entry_optional(path, "styles.xml")?
            {
                extract_odt_headers_footers(
                    &styles_bytes,
                    path,
                    &mut out,
                    limits.max_output_bytes,
                )?;
            }
        }
        OdfKind::Spreadsheet => {
            extract_ods_content(&content_bytes, path, &mut out, limits.max_output_bytes)?;
        }
        OdfKind::Presentation => {
            extract_odp_content(&content_bytes, path, &mut out, limits.max_output_bytes)?;
        }
    }

    Ok(out)
}

fn is_extracted_manifest_entry(full_path: &str, kind: OdfKind) -> bool {
    let trimmed = full_path.trim();
    if trimmed == "/" {
        return true;
    }
    let normalized = trimmed.trim_start_matches("./").trim_start_matches('/');
    matches!(normalized, "content.xml" | "meta.xml")
        || (kind == OdfKind::Text && normalized == "styles.xml")
}

/// Rejects password-encrypted ODF packages declared in `META-INF/manifest.xml` (OASIS ODF 1.2
/// Part 3 §4.4) before attempting to parse encrypted ciphertext as XML, and fails closed if
/// `manifest.xml` is malformed or lacks `<manifest:manifest>`.
fn check_manifest_not_encrypted(
    zip: &mut BoundedZip,
    path: &Path,
    kind: OdfKind,
) -> Result<(), InterpreterError> {
    let Some(bytes) = zip.read_entry_optional(path, "META-INF/manifest.xml")? else {
        return Ok(());
    };
    let text = decode_xml_bytes(&bytes);
    let mut reader = xml_reader(&text);
    let mut open_elements: usize = 0;
    let mut saw_manifest = false;
    // Stack of whether each enclosing `<manifest:file-entry>` covers a part we read (or lacks a
    // `full-path` attribute, failing closed).
    let mut entry_relevant_stack: Vec<bool> = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                open_elements += 1;
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if name == "manifest" {
                    saw_manifest = true;
                } else if name == "file-entry" {
                    let relevant = attr_local(&e, "full-path")
                        .map(|fp| is_extracted_manifest_entry(&fp, kind))
                        .unwrap_or(true);
                    entry_relevant_stack.push(relevant);
                } else if name == "encryption-data"
                    && entry_relevant_stack.last().copied().unwrap_or(true)
                {
                    return Err(doc_err(path, "encrypted ODF document is not supported"));
                }
            }
            Ok(Event::Empty(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if name == "manifest" {
                    saw_manifest = true;
                } else if name == "encryption-data"
                    && entry_relevant_stack.last().copied().unwrap_or(true)
                {
                    return Err(doc_err(path, "encrypted ODF document is not supported"));
                }
            }
            Ok(Event::End(e)) => {
                open_elements = open_elements.saturating_sub(1);
                if local_name(e.name().as_ref()) == "file-entry" {
                    entry_relevant_stack.pop();
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(doc_err(
                    path,
                    format!("invalid XML in ODF manifest.xml: {e}"),
                ));
            }
            _ => {}
        }
    }
    if open_elements != 0 {
        return Err(doc_err(
            path,
            "truncated XML in ODF manifest.xml: unexpected end of file",
        ));
    }
    if !saw_manifest {
        return Err(doc_err(
            path,
            "invalid XML in ODF manifest.xml: missing '<manifest:manifest>'",
        ));
    }
    Ok(())
}

/// Extracts bounded document metadata (`Title`, `Subject`, `Author`, `Description`, `Keywords`)
/// from optional `meta.xml`, scoped to `<office:meta>` and resilient to nested inline markup.
fn append_odf_metadata(
    zip: &mut BoundedZip,
    path: &Path,
    out: &mut String,
    max_output: usize,
) -> Result<(), InterpreterError> {
    let Some(bytes) = zip.read_entry_optional(path, "meta.xml")? else {
        return Ok(());
    };
    let text = decode_xml_bytes(&bytes);
    let mut reader = xml_reader(&text);
    let mut open_elements: usize = 0;
    let mut meta_depth: usize = 0;
    let mut active_field: Option<(&'static str, usize)> = None;
    let mut field_buf = String::new();
    let mut title = None::<String>;
    let mut subject = None::<String>;
    let mut creator = None::<String>;
    let mut initial_creator = None::<String>;
    let mut description = None::<String>;
    let mut keywords = Vec::<String>::new();

    const META_FIELD_CAP: usize = 4096;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                open_elements += 1;
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if name == "meta" {
                    meta_depth += 1;
                } else if meta_depth > 0 && active_field.is_none() {
                    let field = match name {
                        "title" => Some("title"),
                        "subject" => Some("subject"),
                        "creator" => Some("creator"),
                        "initial-creator" => Some("initial-creator"),
                        "description" => Some("description"),
                        "keyword" => Some("keyword"),
                        _ => None,
                    };
                    if let Some(f) = field {
                        active_field = Some((f, open_elements));
                        field_buf.clear();
                    }
                }
            }
            Ok(Event::Text(e)) => {
                if active_field.is_some() {
                    let value = e.xml_content(XmlVersion::default());
                    push_bounded(&mut field_buf, &value, META_FIELD_CAP);
                }
            }
            Ok(Event::CData(e)) => {
                if active_field.is_some() {
                    let value = e.as_ref();
                    push_bounded(&mut field_buf, value, META_FIELD_CAP);
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if active_field.is_some()
                    && let Some(decoded) = decode_xml_ref(&e)
                {
                    push_bounded(&mut field_buf, &decoded, META_FIELD_CAP);
                }
            }
            Ok(Event::End(e)) => {
                let closing_depth = open_elements;
                open_elements = open_elements.saturating_sub(1);
                if local_name(e.name().as_ref()) == "meta" {
                    meta_depth = meta_depth.saturating_sub(1);
                }
                if let Some((field, field_depth)) = active_field
                    && closing_depth == field_depth
                {
                    active_field = None;
                    let cleaned = collapse_ws(&field_buf);
                    if !cleaned.is_empty() {
                        match field {
                            "title" => title = Some(cleaned),
                            "subject" => subject = Some(cleaned),
                            "creator" => creator = Some(cleaned),
                            "initial-creator" => initial_creator = Some(cleaned),
                            "description" => description = Some(cleaned),
                            "keyword" if keywords.len() < 64 && !keywords.contains(&cleaned) => {
                                keywords.push(cleaned);
                            }
                            _ => {}
                        }
                    }
                    field_buf.clear();
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(doc_err(path, format!("invalid XML in ODF meta.xml: {e}"))),
            _ => {}
        }
    }
    if open_elements != 0 {
        return Err(doc_err(
            path,
            "truncated XML in ODF meta.xml: unexpected end of file",
        ));
    }

    let author = creator.or(initial_creator);
    let kw_joined = (!keywords.is_empty()).then(|| keywords.join(", "));
    for (label, val) in [
        ("Title", title.as_deref()),
        ("Subject", subject.as_deref()),
        ("Author", author.as_deref()),
        ("Keywords", kw_joined.as_deref()),
        ("Description", description.as_deref()),
    ] {
        if let Some(v) = val {
            push_bounded(out, label, max_output);
            push_bounded(out, ": ", max_output);
            push_bounded(out, v, max_output);
            push_char_bounded(out, '\n', max_output);
        }
    }
    Ok(())
}

fn is_skipped_non_text_container(local: &str) -> bool {
    matches!(
        local,
        "binary-data"
            | "scripts"
            | "font-face-decls"
            | "automatic-styles"
            | "tracked-changes"
            | "forms"
            | "settings"
    )
}

fn is_embedded_block_container(local: &str) -> bool {
    matches!(local, "annotation" | "note" | "text-box" | "table")
}

fn collapse_ws(input: &str) -> String {
    input.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn append_odf_inline_control(local: &str, out: &mut String, max_output: usize) {
    match local {
        // ODF `<text:s text:c="N"/>` encodes repeated spaces; collapse to one space so a crafted
        // `text:c="999999999"` cannot amplify memory or CPU.
        "s" => {
            push_char_bounded(out, ' ', max_output);
        }
        "tab" => {
            push_char_bounded(out, '\t', max_output);
        }
        "line-break" => {
            push_char_bounded(out, '\n', max_output);
        }
        _ => {}
    }
}

fn append_odf_cell_control(local: &str, buf: &mut String, max_output: usize) {
    if matches!(local, "s" | "tab" | "line-break") {
        push_char_bounded(buf, ' ', max_output);
    }
}

/// Streams `.odt` `<office:body>` text including paragraphs, headings, lists, footnotes,
/// annotations, text boxes, and tables while skipping tracked deletions, scripts, styles, and
/// binary blobs.
fn extract_odt_content(
    bytes: &[u8],
    path: &Path,
    out: &mut String,
    max_output: usize,
) -> Result<(), InterpreterError> {
    let text = decode_xml_bytes(bytes);
    let mut reader = xml_reader(&text);
    let mut open_elements: usize = 0;
    let mut saw_body = false;
    let mut body_depth: usize = 0;
    let mut skip_depth: usize = 0;
    let mut text_block_depth: usize = 0;
    let mut saved_block_depths: Vec<usize> = Vec::new();
    let mut cell_depth: usize = 0;
    let mut row_has_cell = false;
    let mut cell_buf = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                open_elements += 1;
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if skip_depth > 0 {
                    skip_depth += 1;
                } else if is_skipped_non_text_container(name) || name == "styles" {
                    skip_depth = 1;
                } else if name == "body" {
                    saw_body = true;
                    body_depth += 1;
                } else if body_depth > 0 {
                    if is_embedded_block_container(name) {
                        saved_block_depths.push(text_block_depth);
                        text_block_depth = 0;
                    } else {
                        match name {
                            "table-row" if cell_depth == 0 => {
                                row_has_cell = false;
                            }
                            "table-cell" => {
                                cell_depth += 1;
                                if cell_depth == 1 {
                                    cell_buf.clear();
                                }
                            }
                            "p" | "h" => {
                                if cell_depth > 0 {
                                    if !cell_buf.is_empty() && !cell_buf.ends_with(' ') {
                                        push_char_bounded(
                                            &mut cell_buf,
                                            ' ',
                                            max_output.saturating_sub(out.len()),
                                        );
                                    }
                                } else if !out.is_empty() && !out.ends_with('\n') {
                                    push_char_bounded(out, '\n', max_output);
                                }
                                text_block_depth += 1;
                            }
                            "s" | "tab" | "line-break" if text_block_depth > 0 => {
                                if cell_depth > 0 {
                                    append_odf_cell_control(
                                        name,
                                        &mut cell_buf,
                                        max_output.saturating_sub(out.len()),
                                    );
                                } else {
                                    append_odf_inline_control(name, out, max_output);
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            Ok(Event::Empty(e)) => {
                if skip_depth == 0 {
                    let qname = e.name();
                    let name = local_name(qname.as_ref());
                    if name == "body" {
                        saw_body = true;
                    } else if body_depth > 0 && text_block_depth > 0 {
                        if cell_depth > 0 {
                            append_odf_cell_control(
                                name,
                                &mut cell_buf,
                                max_output.saturating_sub(out.len()),
                            );
                        } else {
                            append_odf_inline_control(name, out, max_output);
                        }
                    }
                }
            }
            Ok(Event::Text(e)) => {
                if body_depth > 0 && skip_depth == 0 && text_block_depth > 0 {
                    let val = e.xml_content(XmlVersion::default());
                    if cell_depth > 0 {
                        push_bounded(&mut cell_buf, &val, max_output.saturating_sub(out.len()));
                    } else {
                        push_bounded(out, &val, max_output);
                    }
                }
            }
            Ok(Event::CData(e)) => {
                if body_depth > 0 && skip_depth == 0 && text_block_depth > 0 {
                    let val = e.as_ref();
                    if cell_depth > 0 {
                        push_bounded(&mut cell_buf, val, max_output.saturating_sub(out.len()));
                    } else {
                        push_bounded(out, val, max_output);
                    }
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if body_depth > 0
                    && skip_depth == 0
                    && text_block_depth > 0
                    && let Some(decoded) = decode_xml_ref(&e)
                {
                    if cell_depth > 0 {
                        push_bounded(
                            &mut cell_buf,
                            &decoded,
                            max_output.saturating_sub(out.len()),
                        );
                    } else {
                        push_bounded(out, &decoded, max_output);
                    }
                }
            }
            Ok(Event::End(e)) => {
                open_elements = open_elements.saturating_sub(1);
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if skip_depth > 0 {
                    skip_depth -= 1;
                } else if name == "body" {
                    body_depth = body_depth.saturating_sub(1);
                } else if body_depth > 0 {
                    if is_embedded_block_container(name) {
                        text_block_depth = saved_block_depths.pop().unwrap_or(0);
                    } else {
                        match name {
                            "p" | "h" => {
                                text_block_depth = text_block_depth.saturating_sub(1);
                                if cell_depth == 0 && !out.is_empty() && !out.ends_with('\n') {
                                    push_char_bounded(out, '\n', max_output);
                                }
                            }
                            "table-cell" if cell_depth > 0 => {
                                cell_depth -= 1;
                                if cell_depth == 0 {
                                    let cleaned = collapse_ws(&cell_buf);
                                    if !cleaned.is_empty() {
                                        if row_has_cell {
                                            push_char_bounded(out, '\t', max_output);
                                        } else if !out.is_empty() && !out.ends_with('\n') {
                                            push_char_bounded(out, '\n', max_output);
                                        }
                                        push_bounded(out, &cleaned, max_output);
                                        row_has_cell = true;
                                    }
                                    cell_buf.clear();
                                }
                            }
                            "table-row" if cell_depth == 0 => {
                                if row_has_cell && !out.ends_with('\n') {
                                    push_char_bounded(out, '\n', max_output);
                                }
                                row_has_cell = false;
                            }
                            _ => {}
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(doc_err(
                    path,
                    format!("invalid XML in ODT content.xml: {e}"),
                ));
            }
            _ => {}
        }
    }
    if open_elements != 0 {
        return Err(doc_err(
            path,
            "truncated XML in ODT content.xml: unexpected end of file",
        ));
    }
    if !saw_body {
        return Err(doc_err(path, "missing '<office:body>' in ODT content.xml"));
    }
    Ok(())
}

/// Extracts visible header and footer text from `styles.xml` (`<style:header>`, `<style:footer>`,
/// `<style:header-left>`, `<style:footer-left>`, `<style:header-first>`, `<style:footer-first>`).
fn extract_odt_headers_footers(
    bytes: &[u8],
    path: &Path,
    out: &mut String,
    max_output: usize,
) -> Result<(), InterpreterError> {
    let text = decode_xml_bytes(bytes);
    let mut reader = xml_reader(&text);
    let mut open_elements: usize = 0;
    let mut hf_depth: usize = 0;
    let mut skip_depth: usize = 0;
    let mut text_block_depth: usize = 0;
    let mut saved_block_depths: Vec<usize> = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                open_elements += 1;
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if skip_depth > 0 {
                    skip_depth += 1;
                } else if is_skipped_non_text_container(name) {
                    skip_depth = 1;
                } else if matches!(
                    name,
                    "header"
                        | "footer"
                        | "header-left"
                        | "footer-left"
                        | "header-first"
                        | "footer-first"
                ) {
                    if attr_local(&e, "display").as_deref() == Some("false") {
                        skip_depth = 1;
                    } else {
                        hf_depth += 1;
                    }
                } else if hf_depth > 0 {
                    if is_embedded_block_container(name) {
                        saved_block_depths.push(text_block_depth);
                        text_block_depth = 0;
                    } else if matches!(name, "p" | "h") {
                        if !out.is_empty() && !out.ends_with('\n') {
                            push_char_bounded(out, '\n', max_output);
                        }
                        text_block_depth += 1;
                    } else if text_block_depth > 0 && matches!(name, "s" | "tab" | "line-break") {
                        append_odf_inline_control(name, out, max_output);
                    }
                }
            }
            Ok(Event::Empty(e)) => {
                if hf_depth > 0 && skip_depth == 0 && text_block_depth > 0 {
                    let qname = e.name();
                    append_odf_inline_control(local_name(qname.as_ref()), out, max_output);
                }
            }
            Ok(Event::Text(e)) => {
                if hf_depth > 0 && skip_depth == 0 && text_block_depth > 0 {
                    let val = e.xml_content(XmlVersion::default());
                    push_bounded(out, &val, max_output);
                }
            }
            Ok(Event::CData(e)) => {
                if hf_depth > 0 && skip_depth == 0 && text_block_depth > 0 {
                    let val = e.as_ref();
                    push_bounded(out, val, max_output);
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if hf_depth > 0
                    && skip_depth == 0
                    && text_block_depth > 0
                    && let Some(decoded) = decode_xml_ref(&e)
                {
                    push_bounded(out, &decoded, max_output);
                }
            }
            Ok(Event::End(e)) => {
                open_elements = open_elements.saturating_sub(1);
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if skip_depth > 0 {
                    skip_depth -= 1;
                } else if matches!(
                    name,
                    "header"
                        | "footer"
                        | "header-left"
                        | "footer-left"
                        | "header-first"
                        | "footer-first"
                ) {
                    hf_depth = hf_depth.saturating_sub(1);
                } else if hf_depth > 0 {
                    if is_embedded_block_container(name) {
                        text_block_depth = saved_block_depths.pop().unwrap_or(0);
                    } else if matches!(name, "p" | "h") {
                        text_block_depth = text_block_depth.saturating_sub(1);
                        if !out.is_empty() && !out.ends_with('\n') {
                            push_char_bounded(out, '\n', max_output);
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(doc_err(path, format!("invalid XML in ODT styles.xml: {e}")));
            }
            _ => {}
        }
    }
    if open_elements != 0 {
        return Err(doc_err(
            path,
            "truncated XML in ODT styles.xml: unexpected end of file",
        ));
    }
    Ok(())
}

/// Streams `.ods` spreadsheets directly into `out`, emitting `Sheet: <name>` headers,
/// tab-separated non-empty cells, and bounded cell annotations while immune to
/// `table:number-columns-repeated` / `table:number-rows-repeated` amplification bombs.
fn extract_ods_content(
    bytes: &[u8],
    path: &Path,
    out: &mut String,
    max_output: usize,
) -> Result<(), InterpreterError> {
    let text = decode_xml_bytes(bytes);
    let mut reader = xml_reader(&text);
    let mut open_elements: usize = 0;
    let mut saw_body = false;
    let mut body_depth: usize = 0;
    let mut skip_depth: usize = 0;
    let mut sheet_depth: usize = 0;
    let mut sheet_index: usize = 0;
    let mut pending_sheet_name: Option<String> = None;
    let mut sheet_header_written = false;

    let mut in_cell = false;
    let mut annotation_depth: usize = 0;
    let mut text_block_depth: usize = 0;
    let mut annotation_block_depth: usize = 0;
    let mut row_has_cell = false;
    let mut cell_buf = String::new();
    let mut sheet_notes = String::new();
    let mut cell_attr_fallback: Option<String> = None;

    let extract_cell_fallback = |e: &BytesStart<'_>| -> Option<String> {
        attr_local(e, "string-value")
            .or_else(|| attr_local(e, "date-value"))
            .or_else(|| attr_local(e, "time-value"))
            .or_else(|| attr_local(e, "boolean-value"))
            .or_else(|| attr_local(e, "value"))
            .map(|v| collapse_ws(&v))
            .filter(|v| !v.is_empty())
    };

    let write_sheet_header =
        |pending_sheet_name: Option<&str>, sheet_header_written: &mut bool, out: &mut String| {
            if !*sheet_header_written {
                if !out.is_empty() && !out.ends_with('\n') {
                    push_char_bounded(out, '\n', max_output);
                }
                if let Some(name) = pending_sheet_name {
                    push_bounded(out, "Sheet: ", max_output);
                    push_bounded(out, name, max_output);
                    push_char_bounded(out, '\n', max_output);
                }
                *sheet_header_written = true;
            }
        };

    let emit_cell = |cleaned: &str,
                     pending_sheet_name: Option<&str>,
                     sheet_header_written: &mut bool,
                     row_has_cell: &mut bool,
                     out: &mut String| {
        if cleaned.is_empty() || out.len() >= max_output {
            return;
        }
        write_sheet_header(pending_sheet_name, sheet_header_written, out);
        if *row_has_cell {
            push_char_bounded(out, '\t', max_output);
        }
        push_bounded(out, cleaned, max_output);
        *row_has_cell = true;
    };

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                open_elements += 1;
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if skip_depth > 0 {
                    skip_depth += 1;
                } else if is_skipped_non_text_container(name) || name == "styles" {
                    skip_depth = 1;
                } else if name == "body" {
                    saw_body = true;
                    body_depth += 1;
                } else if body_depth > 0 {
                    match name {
                        "table" => {
                            sheet_depth += 1;
                            if sheet_depth == 1 {
                                sheet_index += 1;
                                let label = attr_local(&e, "name")
                                    .map(|s| collapse_ws(&s))
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or_else(|| format!("Sheet{sheet_index}"));
                                pending_sheet_name = Some(label);
                                sheet_header_written = false;
                                sheet_notes.clear();
                            }
                        }
                        "table-row" if sheet_depth == 1 => {
                            row_has_cell = false;
                        }
                        "table-cell" if sheet_depth == 1 => {
                            in_cell = true;
                            cell_buf.clear();
                            cell_attr_fallback = if out.len() < max_output {
                                extract_cell_fallback(&e)
                            } else {
                                None
                            };
                        }
                        "annotation" if sheet_depth == 1 => {
                            annotation_depth += 1;
                        }
                        "p" | "h" if annotation_depth > 0 => {
                            let rem = max_output.saturating_sub(out.len());
                            if !sheet_notes.is_empty() && !sheet_notes.ends_with('\n') {
                                push_char_bounded(&mut sheet_notes, '\n', rem);
                            }
                            annotation_block_depth += 1;
                        }
                        "p" | "h" if in_cell => {
                            text_block_depth += 1;
                            if !cell_buf.is_empty() && !cell_buf.ends_with(' ') {
                                push_char_bounded(
                                    &mut cell_buf,
                                    ' ',
                                    max_output.saturating_sub(out.len()),
                                );
                            }
                        }
                        "s" | "tab" | "line-break" if annotation_block_depth > 0 => {
                            append_odf_inline_control(
                                name,
                                &mut sheet_notes,
                                max_output.saturating_sub(out.len()),
                            );
                        }
                        "s" | "tab" | "line-break"
                            if annotation_depth == 0 && in_cell && text_block_depth > 0 =>
                        {
                            append_odf_cell_control(
                                name,
                                &mut cell_buf,
                                max_output.saturating_sub(out.len()),
                            );
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Empty(e)) => {
                if skip_depth == 0 {
                    let qname = e.name();
                    let name = local_name(qname.as_ref());
                    if name == "body" {
                        saw_body = true;
                    } else if body_depth > 0 {
                        if name == "table-cell" && sheet_depth == 1 {
                            // Self-closing `<table:table-cell office:value="42"/>` without `<text:p>`.
                            if out.len() < max_output
                                && let Some(val) = extract_cell_fallback(&e)
                            {
                                emit_cell(
                                    &val,
                                    pending_sheet_name.as_deref(),
                                    &mut sheet_header_written,
                                    &mut row_has_cell,
                                    out,
                                );
                            }
                        } else if annotation_block_depth > 0 {
                            append_odf_inline_control(
                                name,
                                &mut sheet_notes,
                                max_output.saturating_sub(out.len()),
                            );
                        } else if annotation_depth == 0 && in_cell && text_block_depth > 0 {
                            append_odf_cell_control(
                                name,
                                &mut cell_buf,
                                max_output.saturating_sub(out.len()),
                            );
                        }
                    }
                }
            }
            Ok(Event::Text(e)) => {
                if body_depth > 0 && skip_depth == 0 {
                    if annotation_block_depth > 0 {
                        let val = e.xml_content(XmlVersion::default());
                        push_bounded(&mut sheet_notes, &val, max_output.saturating_sub(out.len()));
                    } else if annotation_depth == 0 && in_cell && text_block_depth > 0 {
                        let val = e.xml_content(XmlVersion::default());
                        push_bounded(&mut cell_buf, &val, max_output.saturating_sub(out.len()));
                    }
                }
            }
            Ok(Event::CData(e)) => {
                if body_depth > 0 && skip_depth == 0 {
                    if annotation_block_depth > 0 {
                        let val = e.as_ref();
                        push_bounded(&mut sheet_notes, val, max_output.saturating_sub(out.len()));
                    } else if annotation_depth == 0 && in_cell && text_block_depth > 0 {
                        let val = e.as_ref();
                        push_bounded(&mut cell_buf, val, max_output.saturating_sub(out.len()));
                    }
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if body_depth > 0
                    && skip_depth == 0
                    && (annotation_block_depth > 0
                        || (annotation_depth == 0 && in_cell && text_block_depth > 0))
                    && let Some(decoded) = decode_xml_ref(&e)
                {
                    let rem = max_output.saturating_sub(out.len());
                    if annotation_block_depth > 0 {
                        push_bounded(&mut sheet_notes, &decoded, rem);
                    } else {
                        push_bounded(&mut cell_buf, &decoded, rem);
                    }
                }
            }
            Ok(Event::End(e)) => {
                open_elements = open_elements.saturating_sub(1);
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if skip_depth > 0 {
                    skip_depth -= 1;
                } else if name == "body" {
                    body_depth = body_depth.saturating_sub(1);
                } else if body_depth > 0 {
                    match name {
                        "p" | "h" if annotation_depth > 0 => {
                            annotation_block_depth = annotation_block_depth.saturating_sub(1);
                            let rem = max_output.saturating_sub(out.len());
                            if !sheet_notes.is_empty() && !sheet_notes.ends_with('\n') {
                                push_char_bounded(&mut sheet_notes, '\n', rem);
                            }
                        }
                        "annotation" if annotation_depth > 0 => {
                            annotation_depth -= 1;
                            if annotation_depth == 0 {
                                annotation_block_depth = 0;
                            }
                        }
                        "p" | "h" if in_cell => {
                            text_block_depth = text_block_depth.saturating_sub(1);
                        }
                        "table-cell" if sheet_depth == 1 && in_cell => {
                            in_cell = false;
                            text_block_depth = 0;
                            let cleaned = collapse_ws(&cell_buf);
                            let final_val = if !cleaned.is_empty() {
                                Some(cleaned)
                            } else {
                                cell_attr_fallback.take()
                            };
                            if let Some(v) = final_val {
                                emit_cell(
                                    &v,
                                    pending_sheet_name.as_deref(),
                                    &mut sheet_header_written,
                                    &mut row_has_cell,
                                    out,
                                );
                            }
                            cell_buf.clear();
                            cell_attr_fallback = None;
                        }
                        "table-row" if sheet_depth == 1 => {
                            if row_has_cell && !out.ends_with('\n') {
                                push_char_bounded(out, '\n', max_output);
                            }
                            row_has_cell = false;
                        }
                        "table" if sheet_depth > 0 => {
                            sheet_depth -= 1;
                            if sheet_depth == 0 {
                                let trimmed_notes = sheet_notes.trim();
                                if !trimmed_notes.is_empty() && out.len() < max_output {
                                    write_sheet_header(
                                        pending_sheet_name.as_deref(),
                                        &mut sheet_header_written,
                                        out,
                                    );
                                    if !out.is_empty() && !out.ends_with('\n') {
                                        push_char_bounded(out, '\n', max_output);
                                    }
                                    push_bounded(out, trimmed_notes, max_output);
                                    push_char_bounded(out, '\n', max_output);
                                }
                                sheet_notes.clear();
                                pending_sheet_name = None;
                                sheet_header_written = false;
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(doc_err(
                    path,
                    format!("invalid XML in ODS content.xml: {e}"),
                ));
            }
            _ => {}
        }
    }
    if open_elements != 0 {
        return Err(doc_err(
            path,
            "truncated XML in ODS content.xml: unexpected end of file",
        ));
    }
    if !saw_body {
        return Err(doc_err(path, "missing '<office:body>' in ODS content.xml"));
    }
    Ok(())
}

/// Streams `.odp` slides (`<draw:page>`) and speaker notes (`<presentation:notes>`).
fn extract_odp_content(
    bytes: &[u8],
    path: &Path,
    out: &mut String,
    max_output: usize,
) -> Result<(), InterpreterError> {
    let text = decode_xml_bytes(bytes);
    let mut reader = xml_reader(&text);
    let mut open_elements: usize = 0;
    let mut saw_body = false;
    let mut body_depth: usize = 0;
    let mut skip_depth: usize = 0;
    let mut page_depth: usize = 0;
    let mut page_index: usize = 0;
    let mut page_name: Option<String> = None;
    let mut notes_depth: usize = 0;
    let mut text_block_depth: usize = 0;
    let mut saved_block_depths: Vec<usize> = Vec::new();
    let mut slide_buf = String::new();
    let mut notes_buf = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                open_elements += 1;
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if skip_depth > 0 {
                    skip_depth += 1;
                } else if is_skipped_non_text_container(name) || name == "styles" {
                    skip_depth = 1;
                } else if name == "body" {
                    saw_body = true;
                    body_depth += 1;
                } else if body_depth > 0 {
                    if notes_depth > 0 && name == "page-number" {
                        // Impress emits `<text:page-number>N</text:page-number>` inside
                        // `<presentation:notes>` even on slides with no speaker notes.
                        skip_depth = 1;
                    } else if name == "page" {
                        page_depth += 1;
                        if page_depth == 1 {
                            page_index += 1;
                            page_name = attr_local(&e, "name")
                                .map(|s| collapse_ws(&s))
                                .filter(|s| !s.is_empty());
                            slide_buf.clear();
                            notes_buf.clear();
                        }
                    } else if page_depth > 0 {
                        if name == "notes" {
                            notes_depth += 1;
                        } else if matches!(name, "annotation" | "note" | "text-box") {
                            saved_block_depths.push(text_block_depth);
                            text_block_depth = 0;
                        } else if matches!(name, "p" | "h") {
                            let rem = if notes_depth > 0 {
                                max_output.saturating_sub(out.len().saturating_add(slide_buf.len()))
                            } else {
                                max_output.saturating_sub(out.len())
                            };
                            let target = if notes_depth > 0 {
                                &mut notes_buf
                            } else {
                                &mut slide_buf
                            };
                            if !target.is_empty() && !target.ends_with('\n') {
                                push_char_bounded(target, '\n', rem);
                            }
                            text_block_depth += 1;
                        } else if text_block_depth > 0 && matches!(name, "s" | "tab" | "line-break")
                        {
                            let rem = if notes_depth > 0 {
                                max_output.saturating_sub(out.len().saturating_add(slide_buf.len()))
                            } else {
                                max_output.saturating_sub(out.len())
                            };
                            let target = if notes_depth > 0 {
                                &mut notes_buf
                            } else {
                                &mut slide_buf
                            };
                            append_odf_inline_control(name, target, rem);
                        }
                    }
                }
            }
            Ok(Event::Empty(e)) => {
                if skip_depth == 0 {
                    let qname = e.name();
                    let name = local_name(qname.as_ref());
                    if name == "body" {
                        saw_body = true;
                    } else if body_depth > 0 {
                        if name == "page" && page_depth == 0 {
                            // Preserve 1-based slide numbering across self-closing empty slides.
                            page_index += 1;
                        } else if page_depth > 0 && text_block_depth > 0 {
                            let rem = if notes_depth > 0 {
                                max_output.saturating_sub(out.len().saturating_add(slide_buf.len()))
                            } else {
                                max_output.saturating_sub(out.len())
                            };
                            let target = if notes_depth > 0 {
                                &mut notes_buf
                            } else {
                                &mut slide_buf
                            };
                            append_odf_inline_control(name, target, rem);
                        }
                    }
                }
            }
            Ok(Event::Text(e)) => {
                if body_depth > 0 && skip_depth == 0 && page_depth > 0 && text_block_depth > 0 {
                    let val = e.xml_content(XmlVersion::default());
                    let rem = if notes_depth > 0 {
                        max_output.saturating_sub(out.len().saturating_add(slide_buf.len()))
                    } else {
                        max_output.saturating_sub(out.len())
                    };
                    let target = if notes_depth > 0 {
                        &mut notes_buf
                    } else {
                        &mut slide_buf
                    };
                    push_bounded(target, &val, rem);
                }
            }
            Ok(Event::CData(e)) => {
                if body_depth > 0 && skip_depth == 0 && page_depth > 0 && text_block_depth > 0 {
                    let val = e.as_ref();
                    let rem = if notes_depth > 0 {
                        max_output.saturating_sub(out.len().saturating_add(slide_buf.len()))
                    } else {
                        max_output.saturating_sub(out.len())
                    };
                    let target = if notes_depth > 0 {
                        &mut notes_buf
                    } else {
                        &mut slide_buf
                    };
                    push_bounded(target, val, rem);
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if body_depth > 0
                    && skip_depth == 0
                    && page_depth > 0
                    && text_block_depth > 0
                    && let Some(decoded) = decode_xml_ref(&e)
                {
                    let rem = if notes_depth > 0 {
                        max_output.saturating_sub(out.len().saturating_add(slide_buf.len()))
                    } else {
                        max_output.saturating_sub(out.len())
                    };
                    let target = if notes_depth > 0 {
                        &mut notes_buf
                    } else {
                        &mut slide_buf
                    };
                    push_bounded(target, &decoded, rem);
                }
            }
            Ok(Event::End(e)) => {
                open_elements = open_elements.saturating_sub(1);
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if skip_depth > 0 {
                    skip_depth -= 1;
                } else if name == "body" {
                    body_depth = body_depth.saturating_sub(1);
                } else if body_depth > 0 && page_depth > 0 {
                    if matches!(name, "annotation" | "note" | "text-box") {
                        text_block_depth = saved_block_depths.pop().unwrap_or(0);
                    } else {
                        match name {
                            "p" | "h" => {
                                text_block_depth = text_block_depth.saturating_sub(1);
                                let rem = if notes_depth > 0 {
                                    max_output
                                        .saturating_sub(out.len().saturating_add(slide_buf.len()))
                                } else {
                                    max_output.saturating_sub(out.len())
                                };
                                let target = if notes_depth > 0 {
                                    &mut notes_buf
                                } else {
                                    &mut slide_buf
                                };
                                if !target.is_empty() && !target.ends_with('\n') {
                                    push_char_bounded(target, '\n', rem);
                                }
                            }
                            "notes" if notes_depth > 0 => {
                                notes_depth -= 1;
                            }
                            "page" => {
                                page_depth -= 1;
                                if page_depth == 0 {
                                    notes_depth = 0;
                                    text_block_depth = 0;
                                    saved_block_depths.clear();
                                    let has_slide = !slide_buf.trim().is_empty();
                                    let has_notes = !notes_buf.trim().is_empty();
                                    if (has_slide || has_notes) && out.len() < max_output {
                                        if !out.is_empty() && !out.ends_with('\n') {
                                            push_char_bounded(out, '\n', max_output);
                                        }
                                        let default_label = format!("page{page_index}");
                                        let header = match page_name.as_deref() {
                                            Some(n) if !n.eq_ignore_ascii_case(&default_label) => {
                                                format!("Slide {page_index}: {n}\n")
                                            }
                                            _ => format!("Slide {page_index}\n"),
                                        };
                                        push_bounded(out, &header, max_output);
                                        if has_slide {
                                            push_bounded(out, slide_buf.trim_end(), max_output);
                                            push_char_bounded(out, '\n', max_output);
                                        }
                                        if has_notes {
                                            push_bounded(out, "Notes:\n", max_output);
                                            push_bounded(out, notes_buf.trim_end(), max_output);
                                            push_char_bounded(out, '\n', max_output);
                                        }
                                    }
                                    slide_buf.clear();
                                    notes_buf.clear();
                                    page_name = None;
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(doc_err(
                    path,
                    format!("invalid XML in ODP content.xml: {e}"),
                ));
            }
            _ => {}
        }
    }
    if open_elements != 0 {
        return Err(doc_err(
            path,
            "truncated XML in ODP content.xml: unexpected end of file",
        ));
    }
    if !saw_body {
        return Err(doc_err(path, "missing '<office:body>' in ODP content.xml"));
    }
    Ok(())
}
