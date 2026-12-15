//! EPUB 2 / EPUB 3 ebook Interpreter.

use super::xml::{
    decode_xml_bytes, decode_xml_ref, html_reader, local_name, push_bounded, push_char_bounded,
    xml_reader,
};
use super::{
    BoundedZip, ExtractionLimits, doc_err, normalize_zip_path, parent_zip_dir, resolve_zip_path,
};
use crate::interpreter::InterpreterError;
use percent_encoding::percent_decode_str;
use quick_xml::XmlVersion;
use quick_xml::events::Event;
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub(super) fn extract_epub(
    path: &Path,
    limits: ExtractionLimits,
) -> Result<String, InterpreterError> {
    let mut zip = BoundedZip::open(path, limits)?;
    let container_bytes = zip
        .read_entry_optional(path, "META-INF/container.xml")?
        .ok_or_else(|| doc_err(path, "missing 'META-INF/container.xml' in EPUB archive"))?;
    let opf_path = parse_container_rootfile(&container_bytes, path)?;
    let opf_bytes = zip
        .read_entry_optional(path, &opf_path)?
        .ok_or_else(|| doc_err(path, format!("missing OPF package '{opf_path}'")))?;

    let package = parse_opf(&opf_bytes, &opf_path, path)?;
    let encrypted_uris = parse_encrypted_uris(&mut zip, path)?;

    for chapter in &package.chapters {
        if encrypted_uris.contains(chapter) {
            return Err(doc_err(
                path,
                format!("DRM-encrypted EPUB content '{chapter}' cannot be read"),
            ));
        }
    }

    let mut out = String::new();
    for meta_line in &package.metadata {
        if out.len() >= limits.max_output_bytes {
            break;
        }
        if !out.is_empty() && !out.ends_with('\n') {
            push_char_bounded(&mut out, '\n', limits.max_output_bytes);
        }
        push_bounded(&mut out, meta_line, limits.max_output_bytes);
        push_char_bounded(&mut out, '\n', limits.max_output_bytes);
    }

    for chapter_path in &package.chapters {
        if out.len() >= limits.max_output_bytes {
            break;
        }
        let Some(bytes) = zip.read_entry_optional(path, chapter_path)? else {
            continue;
        };
        if !out.is_empty() && !out.ends_with('\n') {
            push_char_bounded(&mut out, '\n', limits.max_output_bytes);
        }
        extract_xhtml(&bytes, path, &mut out, limits.max_output_bytes)?;
    }

    Ok(out)
}

fn parse_container_rootfile(xml: &[u8], doc_path: &Path) -> Result<String, InterpreterError> {
    let text = decode_xml_bytes(xml);
    let mut reader = xml_reader(&text);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e))
                if local_name(e.name().as_ref()) == "rootfile" =>
            {
                for attr in e.attributes().flatten() {
                    if local_name(attr.key.as_ref()) == "full-path" {
                        let raw = attr
                            .normalized_value(XmlVersion::default())
                            .unwrap_or_default()
                            .into_owned();
                        let decoded = percent_decode_str(&raw).decode_utf8_lossy().into_owned();
                        return normalize_zip_path(&decoded).ok_or_else(|| {
                            doc_err(
                                doc_path,
                                format!("invalid OPF path '{raw}' in container.xml"),
                            )
                        });
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(doc_err(
                    doc_path,
                    format!("invalid XML in META-INF/container.xml: {e}"),
                ));
            }
            _ => {}
        }
    }
    Err(doc_err(
        doc_path,
        "missing rootfile full-path in META-INF/container.xml",
    ))
}

struct OpfPackage {
    metadata: Vec<String>,
    chapters: Vec<String>,
}

fn parse_opf(xml: &[u8], opf_path: &str, doc_path: &Path) -> Result<OpfPackage, InterpreterError> {
    let opf_dir = parent_zip_dir(opf_path);
    let text = decode_xml_bytes(xml);
    let mut reader = xml_reader(&text);

    let mut in_metadata = false;
    let mut in_meta_field = false;
    let mut meta_buf = String::new();
    let mut metadata = Vec::new();
    let mut manifest: HashMap<String, (String, String)> = HashMap::new();
    let mut manifest_order: Vec<String> = Vec::new();
    let mut spine: Vec<String> = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                match name {
                    "metadata" => in_metadata = true,
                    "title" | "creator" | "subject" | "description" if in_metadata => {
                        in_meta_field = true;
                        meta_buf.clear();
                    }
                    "item" => {
                        record_manifest_item(&e, opf_dir, &mut manifest, &mut manifest_order);
                    }
                    "itemref" => record_spine_item(&e, &mut spine),
                    _ => {}
                }
            }
            Ok(Event::Empty(e)) => {
                let qname = e.name();
                match local_name(qname.as_ref()) {
                    "item" => {
                        record_manifest_item(&e, opf_dir, &mut manifest, &mut manifest_order);
                    }
                    "itemref" => record_spine_item(&e, &mut spine),
                    _ => {}
                }
            }
            Ok(Event::Text(e)) => {
                if in_meta_field && meta_buf.len() < 4096 {
                    meta_buf.push_str(&e.xml_content(XmlVersion::default()));
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if in_meta_field
                    && meta_buf.len() < 4096
                    && let Some(decoded) = decode_xml_ref(&e)
                {
                    meta_buf.push_str(&decoded);
                }
            }
            Ok(Event::End(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref());
                if name == "metadata" {
                    in_metadata = false;
                }
                if in_meta_field && matches!(name, "title" | "creator" | "subject" | "description")
                {
                    let trimmed = meta_buf.trim();
                    if !trimmed.is_empty() {
                        metadata.push(trimmed.to_string());
                    }
                    in_meta_field = false;
                    meta_buf.clear();
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(doc_err(
                    doc_path,
                    format!("invalid XML in OPF '{opf_path}': {e}"),
                ));
            }
            _ => {}
        }
    }

    let ordered_ids = if spine.is_empty() {
        manifest_order
    } else {
        spine
    };
    let mut seen = HashSet::new();
    let mut chapters = Vec::new();
    for id in ordered_ids {
        if let Some((path, media_type)) = manifest.get(&id)
            && is_epub_document_media_type(media_type, path)
            && seen.insert(path.clone())
        {
            chapters.push(path.clone());
        }
    }

    Ok(OpfPackage { metadata, chapters })
}

fn record_manifest_item(
    e: &quick_xml::events::BytesStart<'_>,
    opf_dir: &str,
    manifest: &mut HashMap<String, (String, String)>,
    manifest_order: &mut Vec<String>,
) {
    let mut id = None;
    let mut href = None;
    let mut media_type = String::new();
    for attr in e.attributes().flatten() {
        let val = attr
            .normalized_value(XmlVersion::default())
            .unwrap_or_default()
            .into_owned();
        match local_name(attr.key.as_ref()) {
            "id" => id = Some(val),
            "href" => href = Some(val),
            "media-type" => media_type = val,
            _ => {}
        }
    }
    if let (Some(id), Some(href)) = (id, href) {
        let stripped = href.split('#').next().unwrap_or(&href);
        let decoded = percent_decode_str(stripped).decode_utf8_lossy();
        if let Some(resolved) = resolve_zip_path(opf_dir, &decoded) {
            manifest_order.push(id.clone());
            manifest.insert(id, (resolved, media_type));
        }
    }
}

fn record_spine_item(e: &quick_xml::events::BytesStart<'_>, spine: &mut Vec<String>) {
    for attr in e.attributes().flatten() {
        if local_name(attr.key.as_ref()) == "idref" {
            let val = attr
                .normalized_value(XmlVersion::default())
                .unwrap_or_default()
                .into_owned();
            if !val.is_empty() {
                spine.push(val);
            }
        }
    }
}

fn is_epub_document_media_type(media_type: &str, path: &str) -> bool {
    let mt = media_type.trim().to_ascii_lowercase();
    if matches!(
        mt.as_str(),
        "application/xhtml+xml" | "text/html" | "application/x-dtbook+xml" | "text/plain"
    ) {
        return true;
    }
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".xhtml") || lower.ends_with(".html") || lower.ends_with(".htm")
}

fn parse_encrypted_uris(
    zip: &mut BoundedZip,
    doc_path: &Path,
) -> Result<HashSet<String>, InterpreterError> {
    let Some(bytes) = zip.read_entry_optional(doc_path, "META-INF/encryption.xml")? else {
        return Ok(HashSet::new());
    };
    let text = decode_xml_bytes(&bytes);
    let mut reader = xml_reader(&text);
    let mut uris = HashSet::new();
    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) | Ok(Event::Empty(e))
                if local_name(e.name().as_ref()) == "CipherReference" =>
            {
                for attr in e.attributes().flatten() {
                    if local_name(attr.key.as_ref()) == "URI" {
                        let raw = attr
                            .normalized_value(XmlVersion::default())
                            .unwrap_or_default()
                            .into_owned();
                        let decoded = percent_decode_str(&raw).decode_utf8_lossy();
                        if let Some(norm) = normalize_zip_path(&decoded) {
                            uris.insert(norm);
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(doc_err(
                    doc_path,
                    format!("invalid XML in META-INF/encryption.xml: {e}"),
                ));
            }
            _ => {}
        }
    }
    Ok(uris)
}

fn extract_xhtml(
    bytes: &[u8],
    doc_path: &Path,
    out: &mut String,
    max_output: usize,
) -> Result<(), InterpreterError> {
    let text = decode_xml_bytes(bytes);
    let mut reader = html_reader(&text);
    let mut skip_depth: usize = 0;

    loop {
        if out.len() >= max_output {
            break;
        }
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref()).to_ascii_lowercase();
                if skip_depth > 0 {
                    skip_depth += 1;
                } else if matches!(name.as_str(), "head" | "script" | "style" | "noscript") {
                    skip_depth = 1;
                } else if is_xhtml_block_tag(&name) {
                    push_newline_if_needed(out, max_output);
                } else if matches!(name.as_str(), "td" | "th")
                    && !out.is_empty()
                    && !out.ends_with('\n')
                    && !out.ends_with('\t')
                {
                    push_char_bounded(out, '\t', max_output);
                }
            }
            Ok(Event::Empty(e)) => {
                if skip_depth == 0 {
                    let qname = e.name();
                    let name = local_name(qname.as_ref()).to_ascii_lowercase();
                    if matches!(name.as_str(), "br" | "hr") || is_xhtml_block_tag(&name) {
                        push_newline_if_needed(out, max_output);
                    }
                }
            }
            Ok(Event::Text(e)) => {
                if skip_depth == 0 {
                    let value = e.xml_content(XmlVersion::default());
                    push_collapsed_xhtml_text(&value, out, max_output);
                }
            }
            Ok(Event::CData(e)) => {
                if skip_depth == 0 {
                    push_collapsed_xhtml_text(e.as_ref(), out, max_output);
                }
            }
            Ok(Event::GeneralRef(e)) => {
                if skip_depth == 0
                    && let Some(decoded) = decode_xml_ref(&e)
                {
                    push_collapsed_xhtml_text(&decoded, out, max_output);
                }
            }
            Ok(Event::End(e)) => {
                let qname = e.name();
                let name = local_name(qname.as_ref()).to_ascii_lowercase();
                if skip_depth > 0 {
                    skip_depth -= 1;
                } else if is_xhtml_block_tag(&name) {
                    push_newline_if_needed(out, max_output);
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => {
                return Err(doc_err(doc_path, format!("invalid XHTML in EPUB: {e}")));
            }
            _ => {}
        }
    }
    Ok(())
}

fn is_xhtml_block_tag(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "section"
            | "article"
            | "aside"
            | "header"
            | "footer"
            | "main"
            | "nav"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "li"
            | "ul"
            | "ol"
            | "dl"
            | "dt"
            | "dd"
            | "blockquote"
            | "pre"
            | "tr"
            | "table"
            | "figure"
            | "figcaption"
    )
}

fn push_newline_if_needed(out: &mut String, max_output: usize) {
    if !out.is_empty() && !out.ends_with('\n') {
        push_char_bounded(out, '\n', max_output);
    }
}

fn push_collapsed_xhtml_text(text: &str, out: &mut String, max_output: usize) {
    for ch in text.chars() {
        if out.len() >= max_output {
            break;
        }
        if ch.is_whitespace() {
            if !out.is_empty() && !out.ends_with([' ', '\n', '\t']) {
                push_char_bounded(out, ' ', max_output);
            }
        } else {
            push_char_bounded(out, ch, max_output);
        }
    }
}
