//! OOXML extractors (`.docx`, `.xlsx`, `.pptx`).

use super::{BoundedZip, ExtractionLimits, doc_err, parent_zip_dir, resolve_zip_path};
use crate::interpreter::InterpreterError;
use quick_xml::events::{BytesRef, Event};
use quick_xml::{Reader, XmlVersion};
use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;

pub(super) fn extract_docx(
    path: &Path,
    limits: ExtractionLimits,
) -> Result<String, InterpreterError> {
    let mut zip = BoundedZip::open(path, limits)?;
    let mut out = String::new();

    append_core_properties(&mut zip, path, &mut out, limits.max_output_bytes)?;

    let main_target = resolve_root_office_document(&mut zip, path)?
        .unwrap_or_else(|| "word/document.xml".to_string());
    let main_bytes = zip
        .read_entry_optional(path, &main_target)?
        .ok_or_else(|| doc_err(path, format!("missing '{main_target}' in DOCX archive")))?;
    extract_word_xml(&main_bytes, path, &mut out, limits.max_output_bytes)?;

    let names = zip.entry_names();
    let mut aux: Vec<String> = names
        .into_iter()
        .filter(|name| is_word_auxiliary_xml(name))
        .collect();
    aux.sort();

    for entry in aux {
        if out.len() >= limits.max_output_bytes {
            break;
        }
        if let Some(bytes) = zip.read_entry_optional(path, &entry)? {
            extract_word_xml(&bytes, path, &mut out, limits.max_output_bytes)?;
        }
    }

    Ok(out)
}

pub(super) fn extract_xlsx(
    path: &Path,
    limits: ExtractionLimits,
) -> Result<String, InterpreterError> {
    let mut zip = BoundedZip::open(path, limits)?;
    let mut out = String::new();

    append_core_properties(&mut zip, path, &mut out, limits.max_output_bytes)?;

    let workbook_path = resolve_root_office_document(&mut zip, path)?
        .unwrap_or_else(|| "xl/workbook.xml".to_string());
    let workbook_dir = parent_zip_dir(&workbook_path).to_string();

    let shared_strings_path = resolve_zip_path(&workbook_dir, "sharedStrings.xml")
        .unwrap_or_else(|| "xl/sharedStrings.xml".to_string());
    let shared_strings = match zip.read_entry_optional(path, &shared_strings_path)? {
        Some(bytes) => parse_shared_strings(&bytes, path)?,
        None => Vec::new(),
    };

    let sheets = resolve_xlsx_sheets(&mut zip, path, &workbook_path)?;
    if sheets.is_empty() {
        return Err(doc_err(path, "no worksheets found in XLSX archive"));
    }

    for (sheet_name, sheet_path) in sheets {
        if out.len() >= limits.max_output_bytes {
            break;
        }
        let Some(bytes) = zip.read_entry_optional(path, &sheet_path)? else {
            continue;
        };
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("Sheet: ");
        out.push_str(&sheet_name);
        out.push('\n');
        extract_worksheet_xml(
            &bytes,
            &shared_strings,
            path,
            &mut out,
            limits.max_output_bytes,
        )?;
    }

    let mut comment_entries: Vec<String> = zip
        .entry_names()
        .into_iter()
        .filter(|n| {
            let lower = n.to_ascii_lowercase();
            lower.starts_with("xl/comments") && lower.ends_with(".xml")
        })
        .collect();
    comment_entries.sort();
    for entry in comment_entries {
        if out.len() >= limits.max_output_bytes {
            break;
        }
        if let Some(bytes) = zip.read_entry_optional(path, &entry)? {
            extract_xlsx_comments(&bytes, path, &mut out, limits.max_output_bytes)?;
        }
    }

    Ok(out)
}

pub(super) fn extract_pptx(
    path: &Path,
    limits: ExtractionLimits,
) -> Result<String, InterpreterError> {
    let mut zip = BoundedZip::open(path, limits)?;
    let mut out = String::new();

    append_core_properties(&mut zip, path, &mut out, limits.max_output_bytes)?;

    let pres_path = resolve_root_office_document(&mut zip, path)?
        .unwrap_or_else(|| "ppt/presentation.xml".to_string());
    let slides = resolve_pptx_slides(&mut zip, path, &pres_path)?;
    if slides.is_empty() {
        return Err(doc_err(path, "no slides found in PPTX archive"));
    }

    for (idx, slide_path) in slides.into_iter().enumerate() {
        if out.len() >= limits.max_output_bytes {
            break;
        }
        let Some(slide_bytes) = zip.read_entry_optional(path, &slide_path)? else {
            continue;
        };
        let mut slide_text = String::new();
        extract_drawing_xml(
            &slide_bytes,
            path,
            false,
            &mut slide_text,
            limits.max_output_bytes.saturating_sub(out.len()),
        )?;

        let mut notes_text = String::new();
        if out.len() + slide_text.len() < limits.max_output_bytes
            && let Some(notes_path) = resolve_slide_notes_path(&mut zip, path, &slide_path)?
            && let Some(notes_bytes) = zip.read_entry_optional(path, &notes_path)?
        {
            extract_drawing_xml(
                &notes_bytes,
                path,
                true,
                &mut notes_text,
                limits
                    .max_output_bytes
                    .saturating_sub(out.len() + slide_text.len()),
            )?;
        }

        let has_slide = !slide_text.trim().is_empty();
        let has_notes = !notes_text.trim().is_empty();
        if !has_slide && !has_notes {
            continue;
        }

        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&format!("Slide {}\n", idx + 1));
        if has_slide {
            out.push_str(slide_text.trim_matches('\n'));
            out.push('\n');
        }
        if has_notes {
            out.push_str("Notes:\n");
            out.push_str(notes_text.trim_matches('\n'));
            out.push('\n');
        }
    }

    Ok(out)
}

fn resolve_pptx_slides(
    zip: &mut BoundedZip,
    doc_path: &Path,
    pres_path: &str,
) -> Result<Vec<String>, InterpreterError> {
    let pres_dir = parent_zip_dir(pres_path);
    let mut resolved = Vec::new();
    if let Some(pres_bytes) = zip.read_entry_optional(doc_path, pres_path)? {
        let rels_path = rels_path_for(pres_path);
        let rels = match zip.read_entry_optional(doc_path, &rels_path)? {
            Some(bytes) => parse_relationships(&bytes, doc_path)?,
            None => HashMap::new(),
        };
        let text = decode_xml_bytes(&pres_bytes);
        let mut reader = xml_reader(&text);
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) | Ok(Event::Empty(e))
                    if local_name(e.name().as_ref()) == "sldId" =>
                {
                    let mut rid = None;
                    for attr in e.attributes().flatten() {
                        if local_name(attr.key.as_ref()) == "id" && attr.key.as_ref().contains(':')
                        {
                            rid = Some(
                                attr.normalized_value(XmlVersion::default())
                                    .unwrap_or_default()
                                    .into_owned(),
                            );
                        }
                    }
                    if let Some(rid) = rid
                        && let Some(rel) = rels.get(&rid)
                        && !rel.is_external
                        && let Some(target_path) = resolve_zip_path(pres_dir, &rel.target)
                    {
                        resolved.push(target_path);
                    }
                }
                Ok(Event::Eof) => break,
                Err(e) => {
                    return Err(doc_err(
                        doc_path,
                        format!("invalid XML in presentation: {e}"),
                    ));
                }
                _ => {}
            }
        }
    }
    if !resolved.is_empty() {
        return Ok(resolved);
    }

    let mut fallback: Vec<String> = zip
        .entry_names()
        .into_iter()
        .filter(|n| {
            let lower = n.to_ascii_lowercase();
            lower.starts_with("ppt/slides/slide") && lower.ends_with(".xml")
        })
        .collect();
    fallback.sort_by_key(|name| (trailing_number(name), name.clone()));
    Ok(fallback)
}

fn resolve_slide_notes_path(
    zip: &mut BoundedZip,
    doc_path: &Path,
    slide_path: &str,
) -> Result<Option<String>, InterpreterError> {
    let rels_path = rels_path_for(slide_path);
    let Some(bytes) = zip.read_entry_optional(doc_path, &rels_path)? else {
        return Ok(None);
    };
    let rels = parse_relationships(&bytes, doc_path)?;
    let slide_dir = parent_zip_dir(slide_path);
    for rel in rels.values() {
        if !rel.is_external
            && rel.rel_type.ends_with("/notesSlide")
            && let Some(target) = resolve_zip_path(slide_dir, &rel.target)
        {
            return Ok(Some(target));
        }
    }
    Ok(None)
}

fn extract_drawing_xml(
    xml: &[u8],
    doc_path: &Path,
    skip_slidenum_fields: bool,
    out: &mut String,
    max_output: usize,
) -> Result<(), InterpreterError> {
    let text = decode_xml_bytes(xml);
    let mut reader = xml_reader(&text);
    let mut skip_depth: usize = 0;
    let mut in_text = false;
    let mut in_row = false;
    let mut cell_index_in_row: usize = 0;
    let mut in_cell = false;
    let mut cell_has_para = false;
    let mut para_has_content = false;

    loop {
        if out.len() >= max_output {
            break;
        }
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if skip_depth > 0 {
                    skip_depth += 1;
                } else if skip_slidenum_fields && name == "fld" {
                    let is_slidenum = e.attributes().flatten().any(|attr| {
                        local_name(attr.key.as_ref()) == "type"
                            && attr
                                .normalized_value(XmlVersion::default())
                                .ok()
                                .is_some_and(|v| v.eq_ignore_ascii_case("slidenum"))
                    });
                    if is_slidenum {
                        skip_depth = 1;
                    }
                } else {
                    match name {
                        "tr" => {
                            in_row = true;
                            cell_index_in_row = 0;
                        }
                        "tc" => {
                            if in_row && cell_index_in_row > 0 && !out.ends_with('\t') {
                                out.push('\t');
                            }
                            in_cell = true;
                            cell_has_para = false;
                            cell_index_in_row += 1;
                        }
                        "p" => {
                            if in_cell
                                && cell_has_para
                                && !out.ends_with(' ')
                                && !out.ends_with('\t')
                            {
                                out.push(' ');
                            }
                            para_has_content = false;
                        }
                        "t" => in_text = true,
                        _ => {}
                    }
                }
            }
            Ok(Event::Empty(e)) => {
                if skip_depth == 0 && local_name(e.name().as_ref()) == "br" {
                    out.push('\n');
                    para_has_content = true;
                }
            }
            Ok(Event::Text(e)) => {
                if skip_depth == 0 && in_text {
                    let value = e.xml_content(XmlVersion::default());
                    out.push_str(&value);
                    if !value.is_empty() {
                        para_has_content = true;
                    }
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if skip_depth == 0
                    && in_text
                    && let Some(decoded) = decode_xml_ref(&e)
                {
                    out.push_str(&decoded);
                    para_has_content = true;
                }
            }
            Ok(Event::End(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if skip_depth > 0 {
                    skip_depth -= 1;
                } else {
                    match name {
                        "t" => in_text = false,
                        "p" => {
                            if in_cell {
                                if para_has_content {
                                    cell_has_para = true;
                                }
                            } else if para_has_content && !out.ends_with('\n') {
                                out.push('\n');
                            }
                        }
                        "tc" => in_cell = false,
                        "tr" => {
                            in_row = false;
                            if !out.ends_with('\n') {
                                out.push('\n');
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(doc_err(doc_path, format!("invalid XML in PPTX: {e}")));
            }
            _ => {}
        }
    }
    Ok(())
}

fn resolve_xlsx_sheets(
    zip: &mut BoundedZip,
    doc_path: &Path,
    workbook_path: &str,
) -> Result<Vec<(String, String)>, InterpreterError> {
    let workbook_dir = parent_zip_dir(workbook_path);
    let mut resolved = Vec::new();
    if let Some(wb_bytes) = zip.read_entry_optional(doc_path, workbook_path)? {
        let rels_path = rels_path_for(workbook_path);
        let rels = match zip.read_entry_optional(doc_path, &rels_path)? {
            Some(bytes) => parse_relationships(&bytes, doc_path)?,
            None => HashMap::new(),
        };
        let text = decode_xml_bytes(&wb_bytes);
        let mut reader = xml_reader(&text);
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) | Ok(Event::Empty(e))
                    if local_name(e.name().as_ref()) == "sheet" =>
                {
                    let mut name = String::new();
                    let mut rid = None;
                    for attr in e.attributes().flatten() {
                        let val = attr
                            .normalized_value(XmlVersion::default())
                            .unwrap_or_default()
                            .into_owned();
                        match local_name(attr.key.as_ref()) {
                            "name" => name = val,
                            "id" if attr.key.as_ref().contains(':') || rid.is_none() => {
                                rid = Some(val);
                            }
                            _ => {}
                        }
                    }
                    if let Some(rid) = rid
                        && let Some(rel) = rels.get(&rid)
                        && !rel.is_external
                        && let Some(target_path) = resolve_zip_path(workbook_dir, &rel.target)
                    {
                        let label = if name.trim().is_empty() {
                            target_path.clone()
                        } else {
                            name
                        };
                        resolved.push((label, target_path));
                    }
                }
                Ok(Event::Eof) => break,
                Err(e) => {
                    return Err(doc_err(doc_path, format!("invalid XML in workbook: {e}")));
                }
                _ => {}
            }
        }
    }
    if !resolved.is_empty() {
        return Ok(resolved);
    }

    let mut fallback: Vec<String> = zip
        .entry_names()
        .into_iter()
        .filter(|n| {
            let lower = n.to_ascii_lowercase();
            lower.starts_with("xl/worksheets/sheet") && lower.ends_with(".xml")
        })
        .collect();
    fallback.sort_by_key(|name| (trailing_number(name), name.clone()));
    Ok(fallback
        .into_iter()
        .enumerate()
        .map(|(i, p)| (format!("Sheet{}", i + 1), p))
        .collect())
}

fn parse_shared_strings(xml: &[u8], doc_path: &Path) -> Result<Vec<String>, InterpreterError> {
    let text = decode_xml_bytes(xml);
    let mut reader = xml_reader(&text);
    let mut strings = Vec::new();
    let mut in_si = false;
    let mut in_t = false;
    let mut skip_phonetic_depth: usize = 0;
    let mut current = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if skip_phonetic_depth > 0 {
                    skip_phonetic_depth += 1;
                } else if name == "rPh" {
                    skip_phonetic_depth = 1;
                } else if name == "si" {
                    in_si = true;
                    current.clear();
                } else if in_si && name == "t" {
                    in_t = true;
                }
            }
            Ok(Event::Text(e)) => {
                if in_si && in_t && skip_phonetic_depth == 0 {
                    current.push_str(&e.xml_content(XmlVersion::default()));
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if in_si
                    && in_t
                    && skip_phonetic_depth == 0
                    && let Some(decoded) = decode_xml_ref(&e)
                {
                    current.push_str(&decoded);
                }
            }
            Ok(Event::End(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if skip_phonetic_depth > 0 {
                    skip_phonetic_depth -= 1;
                } else if name == "t" {
                    in_t = false;
                } else if name == "si" && in_si {
                    in_si = false;
                    strings.push(std::mem::take(&mut current));
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(doc_err(
                    doc_path,
                    format!("invalid XML in sharedStrings.xml: {e}"),
                ));
            }
            _ => {}
        }
    }
    Ok(strings)
}

fn extract_worksheet_xml(
    xml: &[u8],
    shared_strings: &[String],
    doc_path: &Path,
    out: &mut String,
    max_output: usize,
) -> Result<(), InterpreterError> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum CellType {
        Numeric,
        SharedString,
        InlineStr,
        Boolean,
        Str,
    }

    let text = decode_xml_bytes(xml);
    let mut reader = xml_reader(&text);
    let mut row_cells: Vec<String> = Vec::new();
    let mut cell_type = CellType::Numeric;
    let mut cell_buf = String::new();
    let mut in_cell = false;
    let mut in_v = false;
    let mut in_is = false;
    let mut in_t = false;
    let mut skip_phonetic_depth: usize = 0;

    loop {
        if out.len() >= max_output {
            break;
        }
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if skip_phonetic_depth > 0 {
                    skip_phonetic_depth += 1;
                } else if name == "rPh" {
                    skip_phonetic_depth = 1;
                } else {
                    match name {
                        "row" => row_cells.clear(),
                        "c" => {
                            in_cell = true;
                            cell_buf.clear();
                            cell_type = CellType::Numeric;
                            for attr in e.attributes().flatten() {
                                if local_name(attr.key.as_ref()) == "t" {
                                    let val = attr
                                        .normalized_value(XmlVersion::default())
                                        .unwrap_or_default();
                                    cell_type = match val.as_ref() {
                                        "s" => CellType::SharedString,
                                        "inlineStr" => CellType::InlineStr,
                                        "b" => CellType::Boolean,
                                        "str" | "e" => CellType::Str,
                                        _ => CellType::Numeric,
                                    };
                                }
                            }
                        }
                        "v" if in_cell && cell_type != CellType::InlineStr => in_v = true,
                        "is" if in_cell && cell_type == CellType::InlineStr => in_is = true,
                        "t" if in_cell && in_is => in_t = true,
                        _ => {}
                    }
                }
            }
            Ok(Event::Text(e)) => {
                if skip_phonetic_depth == 0 && (in_v || in_t) {
                    cell_buf.push_str(&e.xml_content(XmlVersion::default()));
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if skip_phonetic_depth == 0
                    && (in_v || in_t)
                    && let Some(decoded) = decode_xml_ref(&e)
                {
                    cell_buf.push_str(&decoded);
                }
            }
            Ok(Event::End(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if skip_phonetic_depth > 0 {
                    skip_phonetic_depth -= 1;
                } else {
                    match name {
                        "v" => in_v = false,
                        "t" => in_t = false,
                        "is" => in_is = false,
                        "c" if in_cell => {
                            in_cell = false;
                            in_v = false;
                            in_is = false;
                            in_t = false;
                            let resolved = match cell_type {
                                CellType::SharedString => cell_buf
                                    .trim()
                                    .parse::<usize>()
                                    .ok()
                                    .and_then(|idx| shared_strings.get(idx))
                                    .cloned()
                                    .unwrap_or_default(),
                                CellType::Boolean => match cell_buf.trim() {
                                    "1" => "TRUE".to_string(),
                                    "0" => "FALSE".to_string(),
                                    other => other.to_string(),
                                },
                                CellType::InlineStr | CellType::Str | CellType::Numeric => {
                                    std::mem::take(&mut cell_buf)
                                }
                            };
                            let cleaned = resolved.replace(['\r', '\n', '\t'], " ");
                            if !cleaned.trim().is_empty() {
                                row_cells.push(cleaned);
                            }
                        }
                        "row" if !row_cells.is_empty() => {
                            out.push_str(&row_cells.join("\t"));
                            out.push('\n');
                            row_cells.clear();
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(doc_err(doc_path, format!("invalid XML in worksheet: {e}")));
            }
            _ => {}
        }
    }
    Ok(())
}

fn extract_xlsx_comments(
    xml: &[u8],
    doc_path: &Path,
    out: &mut String,
    max_output: usize,
) -> Result<(), InterpreterError> {
    let text = decode_xml_bytes(xml);
    let mut reader = xml_reader(&text);
    let mut in_text = false;
    let mut in_t = false;
    let mut buf = String::new();
    loop {
        if out.len() >= max_output {
            break;
        }
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let qname = e.name();
                match local_name(qname.as_ref()) {
                    "text" => {
                        in_text = true;
                        buf.clear();
                    }
                    "t" if in_text => in_t = true,
                    _ => {}
                }
            }
            Ok(Event::Text(e)) => {
                if in_text && in_t {
                    buf.push_str(&e.xml_content(XmlVersion::default()));
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if in_text
                    && in_t
                    && let Some(decoded) = decode_xml_ref(&e)
                {
                    buf.push_str(&decoded);
                }
            }
            Ok(Event::End(e)) => {
                let qname = e.name();
                match local_name(qname.as_ref()) {
                    "t" => in_t = false,
                    "text" if in_text => {
                        in_text = false;
                        let trimmed = buf.trim();
                        if !trimmed.is_empty() {
                            if !out.is_empty() && !out.ends_with('\n') {
                                out.push('\n');
                            }
                            out.push_str(trimmed);
                            out.push('\n');
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(doc_err(
                    doc_path,
                    format!("invalid XML in XLSX comments: {e}"),
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

fn trailing_number(path: &str) -> usize {
    let stem = path
        .rsplit('/')
        .next()
        .unwrap_or(path)
        .strip_suffix(".xml")
        .unwrap_or(path);
    let digits: String = stem
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    digits.parse::<usize>().unwrap_or(usize::MAX)
}

fn is_word_auxiliary_xml(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    if !lower.starts_with("word/") || !lower.ends_with(".xml") {
        return false;
    }
    let file = &lower["word/".len()..];
    if file.contains('/') {
        return false;
    }
    file == "footnotes.xml"
        || file == "endnotes.xml"
        || file == "comments.xml"
        || file.starts_with("header")
        || file.starts_with("footer")
}

fn resolve_root_office_document(
    zip: &mut BoundedZip,
    doc_path: &Path,
) -> Result<Option<String>, InterpreterError> {
    let Some(rels_bytes) = zip.read_entry_optional(doc_path, "_rels/.rels")? else {
        return Ok(None);
    };
    let rels = parse_relationships(&rels_bytes, doc_path)?;
    for rel in rels.values() {
        if !rel.is_external
            && rel.rel_type.ends_with("/officeDocument")
            && let Some(resolved) = resolve_zip_path("", &rel.target)
        {
            return Ok(Some(resolved));
        }
    }
    Ok(None)
}

#[derive(Debug, Clone)]
pub(super) struct Relationship {
    pub rel_type: String,
    pub target: String,
    pub is_external: bool,
}

pub(super) fn parse_relationships(
    xml: &[u8],
    doc_path: &Path,
) -> Result<HashMap<String, Relationship>, InterpreterError> {
    let text = decode_xml_bytes(xml);
    let mut reader = xml_reader(&text);
    let mut map = HashMap::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e))
                if local_name(e.name().as_ref()) == "Relationship" =>
            {
                let mut id = None;
                let mut rel_type = String::new();
                let mut target = None;
                let mut is_external = false;
                for attr in e.attributes().flatten() {
                    let val = attr
                        .normalized_value(XmlVersion::default())
                        .unwrap_or_default()
                        .into_owned();
                    match local_name(attr.key.as_ref()) {
                        "Id" => id = Some(val),
                        "Type" => rel_type = val,
                        "Target" => target = Some(val),
                        "TargetMode" if val.eq_ignore_ascii_case("External") => {
                            is_external = true;
                        }
                        _ => {}
                    }
                }
                if let (Some(id), Some(target)) = (id, target) {
                    map.insert(
                        id,
                        Relationship {
                            rel_type,
                            target,
                            is_external,
                        },
                    );
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(doc_err(
                    doc_path,
                    format!("invalid XML in relationships: {e}"),
                ));
            }
            _ => {}
        }
    }
    Ok(map)
}

pub(super) fn append_core_properties(
    zip: &mut BoundedZip,
    doc_path: &Path,
    out: &mut String,
    max_output: usize,
) -> Result<(), InterpreterError> {
    let Some(bytes) = zip.read_entry_optional(doc_path, "docProps/core.xml")? else {
        return Ok(());
    };
    let text = decode_xml_bytes(&bytes);
    let mut reader = xml_reader(&text);
    let mut field: Option<&'static str> = None;
    let mut title = String::new();
    let mut subject = String::new();
    let mut creator = String::new();
    let mut keywords = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                field = match local_name(e.name().as_ref()) {
                    "title" => Some("title"),
                    "subject" => Some("subject"),
                    "creator" => Some("creator"),
                    "keywords" => Some("keywords"),
                    _ => None,
                };
            }
            Ok(Event::End(_)) => field = None,
            Ok(Event::Text(e)) => {
                if let Some(f) = field {
                    let value = e.xml_content(XmlVersion::default());
                    let target = match f {
                        "title" => &mut title,
                        "subject" => &mut subject,
                        "creator" => &mut creator,
                        "keywords" => &mut keywords,
                        _ => continue,
                    };
                    if target.len() < 4096 {
                        target.push_str(&value);
                    }
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if let Some(f) = field
                    && let Some(decoded) = decode_xml_ref(&e)
                {
                    let target = match f {
                        "title" => &mut title,
                        "subject" => &mut subject,
                        "creator" => &mut creator,
                        "keywords" => &mut keywords,
                        _ => continue,
                    };
                    if target.len() < 4096 {
                        target.push_str(&decoded);
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => return Ok(()),
            _ => {}
        }
    }

    for value in [&title, &subject, &creator, &keywords] {
        let trimmed = value.trim();
        if !trimmed.is_empty() && out.len() < max_output {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(trimmed);
            out.push('\n');
        }
    }
    Ok(())
}

fn extract_word_xml(
    xml: &[u8],
    doc_path: &Path,
    out: &mut String,
    max_output: usize,
) -> Result<(), InterpreterError> {
    let text = decode_xml_bytes(xml);
    let mut reader = xml_reader(&text);
    let mut skip_depth: usize = 0;
    let mut in_text = false;
    let mut in_row = false;
    let mut cell_index_in_row: usize = 0;
    let mut in_cell = false;
    let mut cell_has_para = false;
    let mut para_has_content = false;

    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }

    loop {
        if out.len() >= max_output {
            break;
        }
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if skip_depth > 0 {
                    skip_depth += 1;
                } else if matches!(name, "del" | "instrText" | "delInstrText") {
                    skip_depth = 1;
                } else {
                    match name {
                        "tr" => {
                            in_row = true;
                            cell_index_in_row = 0;
                        }
                        "tc" => {
                            if in_row && cell_index_in_row > 0 && !out.ends_with('\t') {
                                out.push('\t');
                            }
                            in_cell = true;
                            cell_has_para = false;
                            cell_index_in_row += 1;
                        }
                        "p" => {
                            if in_cell
                                && cell_has_para
                                && !out.ends_with(' ')
                                && !out.ends_with('\t')
                            {
                                out.push(' ');
                            }
                            para_has_content = false;
                        }
                        "t" => in_text = true,
                        _ => {}
                    }
                }
            }
            Ok(Event::Empty(e)) => {
                if skip_depth == 0 {
                    match local_name(e.name().as_ref()) {
                        "tab" => {
                            out.push('\t');
                            para_has_content = true;
                        }
                        "br" | "cr" => {
                            out.push('\n');
                            para_has_content = true;
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Text(e)) => {
                if skip_depth == 0 && in_text {
                    let value = e.xml_content(XmlVersion::default());
                    out.push_str(&value);
                    if !value.is_empty() {
                        para_has_content = true;
                    }
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if skip_depth == 0
                    && in_text
                    && let Some(decoded) = decode_xml_ref(&e)
                {
                    out.push_str(&decoded);
                    para_has_content = true;
                }
            }
            Ok(Event::End(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if skip_depth > 0 {
                    skip_depth -= 1;
                } else {
                    match name {
                        "t" => in_text = false,
                        "p" => {
                            if in_cell {
                                if para_has_content {
                                    cell_has_para = true;
                                }
                            } else if para_has_content && !out.ends_with('\n') {
                                out.push('\n');
                            }
                        }
                        "tc" => in_cell = false,
                        "tr" => {
                            in_row = false;
                            if !out.ends_with('\n') {
                                out.push('\n');
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(doc_err(doc_path, format!("invalid XML in DOCX: {e}")));
            }
            _ => {}
        }
    }
    Ok(())
}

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

#[allow(dead_code)]
pub(super) fn rels_path_for(part_path: &str) -> String {
    let dir = parent_zip_dir(part_path);
    let file = part_path.rsplit('/').next().unwrap_or(part_path);
    if dir.is_empty() {
        format!("_rels/{file}.rels")
    } else {
        format!("{dir}/_rels/{file}.rels")
    }
}
