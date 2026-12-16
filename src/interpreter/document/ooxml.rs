//! OOXML Interpreters (`.docx`, `.xlsx`, `.pptx`).

use super::xml::{
    decode_xml_bytes, decode_xml_ref, local_name, push_bounded, push_char_bounded, xml_reader,
};
use super::{BoundedZip, ExtractionLimits, doc_err, parent_zip_dir, resolve_zip_path};
use crate::interpreter::InterpreterError;
use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};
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
    extract_ooxml_text_stream(
        &main_bytes,
        path,
        TextStreamMode::Word,
        &mut out,
        limits.max_output_bytes,
    )?;

    let mut aux: Vec<String> = zip
        .entry_names()
        .into_iter()
        .filter(|name| is_word_auxiliary_xml(name))
        .collect();
    aux.sort();

    for entry in aux {
        if out.len() >= limits.max_output_bytes {
            break;
        }
        if let Some(bytes) = zip.read_entry_optional(path, &entry)? {
            extract_ooxml_text_stream(
                &bytes,
                path,
                TextStreamMode::Word,
                &mut out,
                limits.max_output_bytes,
            )?;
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
            push_char_bounded(&mut out, '\n', limits.max_output_bytes);
        }
        push_bounded(&mut out, "Sheet: ", limits.max_output_bytes);
        push_bounded(&mut out, &sheet_name, limits.max_output_bytes);
        push_char_bounded(&mut out, '\n', limits.max_output_bytes);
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
    let (has_presentation, slides) = resolve_pptx_slides(&mut zip, path, &pres_path)?;
    if !has_presentation && slides.is_empty() {
        return Err(doc_err(
            path,
            "no presentation or slides found in PPTX archive",
        ));
    }

    for (idx, slide_path) in slides.into_iter().enumerate() {
        if out.len() >= limits.max_output_bytes {
            break;
        }
        let Some(slide_bytes) = zip.read_entry_optional(path, &slide_path)? else {
            continue;
        };
        let remaining = limits.max_output_bytes.saturating_sub(out.len());
        let mut slide_text = String::new();
        extract_ooxml_text_stream(
            &slide_bytes,
            path,
            TextStreamMode::PresentationSlide,
            &mut slide_text,
            remaining,
        )?;

        let mut notes_text = String::new();
        let remaining_after_slide = limits
            .max_output_bytes
            .saturating_sub(out.len().saturating_add(slide_text.len()));
        if remaining_after_slide > 0
            && let Some(notes_path) = resolve_slide_notes_path(&mut zip, path, &slide_path)?
            && let Some(notes_bytes) = zip.read_entry_optional(path, &notes_path)?
        {
            extract_ooxml_text_stream(
                &notes_bytes,
                path,
                TextStreamMode::PresentationNotes,
                &mut notes_text,
                remaining_after_slide,
            )?;
        }

        let has_slide = !slide_text.trim().is_empty();
        let has_notes = !notes_text.trim().is_empty();
        if !has_slide && !has_notes {
            continue;
        }

        if !out.is_empty() && !out.ends_with('\n') {
            push_char_bounded(&mut out, '\n', limits.max_output_bytes);
        }
        push_bounded(
            &mut out,
            &format!("Slide {}\n", idx + 1),
            limits.max_output_bytes,
        );
        if has_slide {
            push_bounded(
                &mut out,
                slide_text.trim_matches('\n'),
                limits.max_output_bytes,
            );
            push_char_bounded(&mut out, '\n', limits.max_output_bytes);
        }
        if has_notes {
            push_bounded(&mut out, "Notes:\n", limits.max_output_bytes);
            push_bounded(
                &mut out,
                notes_text.trim_matches('\n'),
                limits.max_output_bytes,
            );
            push_char_bounded(&mut out, '\n', limits.max_output_bytes);
        }
    }

    Ok(out)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TextStreamMode {
    Word,
    PresentationSlide,
    PresentationNotes,
}

impl TextStreamMode {
    fn format_label(self) -> &'static str {
        match self {
            Self::Word => "DOCX",
            Self::PresentationSlide | Self::PresentationNotes => "PPTX",
        }
    }

    fn should_skip_start(self, name: &str, e: &BytesStart<'_>) -> bool {
        match self {
            Self::Word => matches!(name, "del" | "instrText" | "delInstrText"),
            Self::PresentationSlide => false,
            Self::PresentationNotes => {
                name == "fld"
                    && e.attributes().flatten().any(|attr| {
                        local_name(attr.key.as_ref()) == "type"
                            && attr
                                .normalized_value(XmlVersion::default())
                                .ok()
                                .is_some_and(|v| v.eq_ignore_ascii_case("slidenum"))
                    })
            }
        }
    }
}

/// Shared paragraph, table, and text-run walker for WordprocessingML and DrawingML XML.
fn extract_ooxml_text_stream(
    xml: &[u8],
    doc_path: &Path,
    mode: TextStreamMode,
    out: &mut String,
    max_output: usize,
) -> Result<(), InterpreterError> {
    let text = decode_xml_bytes(xml);
    let mut reader = xml_reader(&text);
    let mut open_elements: usize = 0;
    let mut skip_depth: usize = 0;
    let mut in_text = false;
    let mut in_row = false;
    let mut cell_index_in_row: usize = 0;
    let mut in_cell = false;
    let mut cell_has_para = false;
    let mut para_has_content = false;

    if !out.is_empty() && !out.ends_with('\n') {
        push_char_bounded(out, '\n', max_output);
    }

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                open_elements += 1;
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if skip_depth > 0 {
                    skip_depth += 1;
                } else if mode.should_skip_start(name, &e) {
                    skip_depth = 1;
                } else {
                    match name {
                        "tr" => {
                            in_row = true;
                            cell_index_in_row = 0;
                        }
                        "tc" => {
                            if in_row && cell_index_in_row > 0 && !out.ends_with('\t') {
                                push_char_bounded(out, '\t', max_output);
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
                                push_char_bounded(out, ' ', max_output);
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
                        "tab" if mode == TextStreamMode::Word => {
                            push_char_bounded(out, '\t', max_output);
                            para_has_content = true;
                        }
                        "br" | "cr" => {
                            push_char_bounded(out, '\n', max_output);
                            para_has_content = true;
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Text(e)) => {
                if skip_depth == 0 && in_text && out.len() < max_output {
                    let value = e.xml_content(XmlVersion::default());
                    push_bounded(out, &value, max_output);
                    if !value.is_empty() {
                        para_has_content = true;
                    }
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if skip_depth == 0
                    && in_text
                    && out.len() < max_output
                    && let Some(decoded) = decode_xml_ref(&e)
                {
                    push_bounded(out, &decoded, max_output);
                    para_has_content = true;
                }
            }
            Ok(Event::End(e)) => {
                open_elements = open_elements.saturating_sub(1);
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
                                push_char_bounded(out, '\n', max_output);
                            }
                        }
                        "tc" => in_cell = false,
                        "tr" => {
                            in_row = false;
                            if !out.ends_with('\n') {
                                push_char_bounded(out, '\n', max_output);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(doc_err(
                    doc_path,
                    format!("invalid XML in {}: {e}", mode.format_label()),
                ));
            }
            _ => {}
        }
    }
    if open_elements != 0 {
        return Err(doc_err(
            doc_path,
            format!(
                "truncated XML in {}: unexpected end of file",
                mode.format_label()
            ),
        ));
    }
    Ok(())
}

fn resolve_pptx_slides(
    zip: &mut BoundedZip,
    doc_path: &Path,
    pres_path: &str,
) -> Result<(bool, Vec<String>), InterpreterError> {
    let pres_dir = parent_zip_dir(pres_path);
    let mut resolved = Vec::new();
    let has_presentation = if let Some(pres_bytes) = zip.read_entry_optional(doc_path, pres_path)? {
        let rels_path = rels_path_for(pres_path);
        let rels = match zip.read_entry_optional(doc_path, &rels_path)? {
            Some(bytes) => parse_relationships(&bytes, doc_path)?,
            None => HashMap::new(),
        };
        let text = decode_xml_bytes(&pres_bytes);
        let mut reader = xml_reader(&text);
        let mut open_elements: usize = 0;
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) => {
                    open_elements += 1;
                    if local_name(e.name().as_ref()) == "sldId" {
                        collect_slide_rel(&e, &rels, pres_dir, &mut resolved);
                    }
                }
                Ok(Event::Empty(e)) => {
                    if local_name(e.name().as_ref()) == "sldId" {
                        collect_slide_rel(&e, &rels, pres_dir, &mut resolved);
                    }
                }
                Ok(Event::End(_)) => open_elements = open_elements.saturating_sub(1),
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
        if open_elements != 0 {
            return Err(doc_err(
                doc_path,
                "truncated XML in presentation: unexpected end of file",
            ));
        }
        true
    } else {
        false
    };
    if !resolved.is_empty() {
        return Ok((has_presentation, resolved));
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
    Ok((has_presentation, fallback))
}

fn collect_slide_rel(
    e: &BytesStart<'_>,
    rels: &HashMap<String, Relationship>,
    pres_dir: &str,
    resolved: &mut Vec<String>,
) {
    let mut rid = None;
    for attr in e.attributes().flatten() {
        if local_name(attr.key.as_ref()) == "id" && attr.key.as_ref().contains(':') {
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
        let mut open_elements: usize = 0;
        loop {
            match reader.read_event() {
                Ok(Event::Start(e)) => {
                    open_elements += 1;
                    if local_name(e.name().as_ref()) == "sheet" {
                        collect_sheet_rel(&e, &rels, workbook_dir, &mut resolved);
                    }
                }
                Ok(Event::Empty(e)) => {
                    if local_name(e.name().as_ref()) == "sheet" {
                        collect_sheet_rel(&e, &rels, workbook_dir, &mut resolved);
                    }
                }
                Ok(Event::End(_)) => open_elements = open_elements.saturating_sub(1),
                Ok(Event::Eof) => break,
                Err(e) => {
                    return Err(doc_err(doc_path, format!("invalid XML in workbook: {e}")));
                }
                _ => {}
            }
        }
        if open_elements != 0 {
            return Err(doc_err(
                doc_path,
                "truncated XML in workbook: unexpected end of file",
            ));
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

fn collect_sheet_rel(
    e: &BytesStart<'_>,
    rels: &HashMap<String, Relationship>,
    workbook_dir: &str,
    resolved: &mut Vec<(String, String)>,
) {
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

fn parse_shared_strings(xml: &[u8], doc_path: &Path) -> Result<Vec<String>, InterpreterError> {
    let text = decode_xml_bytes(xml);
    let mut reader = xml_reader(&text);
    let mut strings = Vec::new();
    let mut open_elements: usize = 0;
    let mut in_si = false;
    let mut in_t = false;
    let mut skip_phonetic_depth: usize = 0;
    let mut current = String::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                open_elements += 1;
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
            Ok(Event::Empty(e)) => {
                // Preserve shared-string index alignment for self-closing empty `<si/>` entries.
                if skip_phonetic_depth == 0 && local_name(e.name().as_ref()) == "si" {
                    strings.push(String::new());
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
                open_elements = open_elements.saturating_sub(1);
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
    if open_elements != 0 {
        return Err(doc_err(
            doc_path,
            "truncated XML in sharedStrings.xml: unexpected end of file",
        ));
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
    let mut open_elements: usize = 0;
    let mut row_has_cell = false;
    let mut cell_type = CellType::Numeric;
    let mut cell_buf = String::new();
    let mut in_cell = false;
    let mut in_v = false;
    let mut in_is = false;
    let mut in_t = false;
    let mut skip_phonetic_depth: usize = 0;

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                open_elements += 1;
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if skip_phonetic_depth > 0 {
                    skip_phonetic_depth += 1;
                } else if name == "rPh" {
                    skip_phonetic_depth = 1;
                } else {
                    match name {
                        "row" => row_has_cell = false,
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
                if skip_phonetic_depth == 0 && (in_v || in_t) && out.len() < max_output {
                    let value = e.xml_content(XmlVersion::default());
                    match cell_type {
                        // Shared-string index and boolean tokens are bounded by the worksheet
                        // entry decompression cap; do not truncate them before parsing.
                        CellType::SharedString | CellType::Boolean => cell_buf.push_str(&value),
                        CellType::InlineStr | CellType::Str | CellType::Numeric => {
                            push_bounded(
                                &mut cell_buf,
                                &value,
                                max_output.saturating_sub(out.len()),
                            );
                        }
                    }
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if skip_phonetic_depth == 0
                    && (in_v || in_t)
                    && out.len() < max_output
                    && let Some(decoded) = decode_xml_ref(&e)
                {
                    match cell_type {
                        CellType::SharedString | CellType::Boolean => cell_buf.push_str(&decoded),
                        CellType::InlineStr | CellType::Str | CellType::Numeric => {
                            push_bounded(
                                &mut cell_buf,
                                &decoded,
                                max_output.saturating_sub(out.len()),
                            );
                        }
                    }
                }
            }
            Ok(Event::End(e)) => {
                open_elements = open_elements.saturating_sub(1);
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
                            if out.len() < max_output {
                                let resolved: &str = match cell_type {
                                    CellType::SharedString => cell_buf
                                        .trim()
                                        .parse::<usize>()
                                        .ok()
                                        .and_then(|idx| shared_strings.get(idx))
                                        .map(String::as_str)
                                        .unwrap_or(""),
                                    CellType::Boolean => match cell_buf.trim() {
                                        "1" => "TRUE",
                                        "0" => "FALSE",
                                        other => other,
                                    },
                                    CellType::InlineStr | CellType::Str | CellType::Numeric => {
                                        cell_buf.as_str()
                                    }
                                };
                                if !resolved.trim().is_empty() {
                                    if row_has_cell {
                                        push_char_bounded(out, '\t', max_output);
                                    }
                                    push_cleaned_cell_bounded(out, resolved, max_output);
                                    row_has_cell = true;
                                }
                            }
                            cell_buf.clear();
                        }
                        "row" if row_has_cell => {
                            push_char_bounded(out, '\n', max_output);
                            row_has_cell = false;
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
    if open_elements != 0 {
        return Err(doc_err(
            doc_path,
            "truncated XML in worksheet: unexpected end of file",
        ));
    }
    Ok(())
}

fn push_cleaned_cell_bounded(out: &mut String, cell: &str, max_output: usize) {
    for ch in cell.chars() {
        let emitted = if matches!(ch, '\r' | '\n' | '\t') {
            ' '
        } else {
            ch
        };
        if !push_char_bounded(out, emitted, max_output) {
            break;
        }
    }
}

fn extract_xlsx_comments(
    xml: &[u8],
    doc_path: &Path,
    out: &mut String,
    max_output: usize,
) -> Result<(), InterpreterError> {
    let text = decode_xml_bytes(xml);
    let mut reader = xml_reader(&text);
    let mut open_elements: usize = 0;
    let mut in_text = false;
    let mut in_t = false;
    let mut buf = String::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                open_elements += 1;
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
                if in_text && in_t && out.len() < max_output {
                    let cap = max_output.saturating_sub(out.len());
                    push_bounded(&mut buf, &e.xml_content(XmlVersion::default()), cap);
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if in_text
                    && in_t
                    && out.len() < max_output
                    && let Some(decoded) = decode_xml_ref(&e)
                {
                    let cap = max_output.saturating_sub(out.len());
                    push_bounded(&mut buf, &decoded, cap);
                }
            }
            Ok(Event::End(e)) => {
                open_elements = open_elements.saturating_sub(1);
                let qname = e.name();
                match local_name(qname.as_ref()) {
                    "t" => in_t = false,
                    "text" if in_text => {
                        in_text = false;
                        let trimmed = buf.trim();
                        if !trimmed.is_empty() && out.len() < max_output {
                            if !out.is_empty() && !out.ends_with('\n') {
                                push_char_bounded(out, '\n', max_output);
                            }
                            push_bounded(out, trimmed, max_output);
                            push_char_bounded(out, '\n', max_output);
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
    if open_elements != 0 {
        return Err(doc_err(
            doc_path,
            "truncated XML in XLSX comments: unexpected end of file",
        ));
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
struct Relationship {
    rel_type: String,
    target: String,
    is_external: bool,
}

fn parse_relationships(
    xml: &[u8],
    doc_path: &Path,
) -> Result<HashMap<String, Relationship>, InterpreterError> {
    let text = decode_xml_bytes(xml);
    let mut reader = xml_reader(&text);
    let mut map = HashMap::new();
    let mut open_elements: usize = 0;
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                open_elements += 1;
                if local_name(e.name().as_ref()) == "Relationship" {
                    insert_relationship(&e, &mut map);
                }
            }
            Ok(Event::Empty(e)) => {
                if local_name(e.name().as_ref()) == "Relationship" {
                    insert_relationship(&e, &mut map);
                }
            }
            Ok(Event::End(_)) => open_elements = open_elements.saturating_sub(1),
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
    if open_elements != 0 {
        return Err(doc_err(
            doc_path,
            "truncated XML in relationships: unexpected end of file",
        ));
    }
    Ok(map)
}

fn insert_relationship(e: &BytesStart<'_>, map: &mut HashMap<String, Relationship>) {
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

#[derive(Clone, Copy)]
enum CorePropField {
    Title,
    Subject,
    Creator,
    Keywords,
}

impl CorePropField {
    fn from_local_name(name: &str) -> Option<Self> {
        match name {
            "title" => Some(Self::Title),
            "subject" => Some(Self::Subject),
            "creator" => Some(Self::Creator),
            "keywords" => Some(Self::Keywords),
            _ => None,
        }
    }

    fn slot(self) -> usize {
        match self {
            Self::Title => 0,
            Self::Subject => 1,
            Self::Creator => 2,
            Self::Keywords => 3,
        }
    }
}

fn append_core_properties(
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
    let mut field: Option<CorePropField> = None;
    let mut values: [String; 4] = Default::default();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                field = CorePropField::from_local_name(local_name(e.name().as_ref()));
            }
            Ok(Event::End(_)) => field = None,
            Ok(Event::Text(e)) => {
                if let Some(f) = field {
                    let target = &mut values[f.slot()];
                    if target.len() < 4096 {
                        target.push_str(&e.xml_content(XmlVersion::default()));
                    }
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if let Some(f) = field
                    && let Some(decoded) = decode_xml_ref(&e)
                {
                    let target = &mut values[f.slot()];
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

    for value in &values {
        let trimmed = value.trim();
        if !trimmed.is_empty() && out.len() < max_output {
            if !out.is_empty() && !out.ends_with('\n') {
                push_char_bounded(out, '\n', max_output);
            }
            push_bounded(out, trimmed, max_output);
            push_char_bounded(out, '\n', max_output);
        }
    }
    Ok(())
}

fn rels_path_for(part_path: &str) -> String {
    let dir = parent_zip_dir(part_path);
    let file = part_path.rsplit('/').next().unwrap_or(part_path);
    if dir.is_empty() {
        format!("_rels/{file}.rels")
    } else {
        format!("{dir}/_rels/{file}.rels")
    }
}
