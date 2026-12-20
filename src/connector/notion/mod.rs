//! Read-only Notion workspace export & archive connector (ADR 0038).
//!
//! Indexes local Notion exports (extracted directories, direct `.zip` downloads, and
//! 1-level nested `ExportBlock-*-Part-*.zip` archives) under wire-stable
//! `SourceKind::AppleNotes` (`notes://<root_id>/notion/<kind>/<id>`):
//! - Strips Notion's trailing 32-hex page/database IDs from titles, folder breadcrumbs,
//!   and internal Markdown/relation links while preserving them as stable locator anchors.
//! - Parses top-of-page Notion Markdown and HTML property dates (`Created`, `Last Edited`,
//!   `Date`, etc.) so `--after`/`--before` date filters work accurately.
//! - Deduplicates `<db>.csv` vs `<db>_all.csv` (preferring `_all.csv`) and indexes each
//!   database row as a focused searchable Item.
//! - Extracts Notion HTML exports via Everyindex's bounded linear-time HTML5 extractor.
//!
//! Zero new Cargo dependencies; reuses `interpreter::document::BoundedZip`,
//! `interpreter::document::extract_html_bytes`, and `reading::CsvRows`.

use super::{
    ConnectorError, IcloudDriveConnector, LocalFolderConnector,
    chat_exports::parse_iso_timestamp_ns,
    native::{self, Inventory},
    reading::{
        CsvRows, MAX_HEADER_FIELD_BYTES, MAX_ITEM_BYTES, MAX_VALID_UNIX_NS, MIN_VALID_UNIX_NS,
        is_local_regular_file, open_regular_readonly_opt, read_bounded_file,
        read_file_prefix_bounded, sanitize_field, sanitize_header_field, truncate_utf8,
    },
};
use crate::interpreter::document::{BoundedZip, ExtractionLimits, extract_html_bytes};
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Seek};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use time::{Date, Month, PrimitiveDateTime, Time};
use walkdir::WalkDir;

/// Maximum bytes for any single Notion `.zip` export archive (128 MiB).
pub(crate) const MAX_NOTION_ARCHIVE_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum bytes read from any single Markdown, CSV, or HTML file inside a Notion export (16 MiB).
pub(crate) const MAX_NOTION_FILE_BYTES: u64 = 16 * 1024 * 1024;
/// Maximum cumulative bytes read/decompressed across an entire Notion scan (128 MiB).
pub(crate) const MAX_NOTION_TOTAL_BYTES: usize = 128 * 1024 * 1024;
/// Maximum cumulative rendered output bytes across all emitted Notion Items (256 MiB).
const MAX_NOTION_RENDERED_BYTES: usize = 256 * 1024 * 1024;
/// Maximum Items emitted per Notion Source scan.
pub(crate) const MAX_NOTION_ITEMS: usize = 100_000;
/// Maximum ZIP entries inspected per archive.
const MAX_ZIP_ENTRIES: usize = 20_000;
/// Maximum nested `Part-*.zip` archives opened inside a top-level Notion archive or folder.
const MAX_NESTED_ZIPS: usize = 32;
/// Maximum directory walk depth for extracted Notion export folders.
const MAX_WALK_DEPTH: usize = 16;
/// Maximum filesystem entries inspected during directory walk.
const MAX_WALK_ENTRIES: usize = 100_000;
/// Maximum breadcrumb `Path:` length in bytes.
const MAX_PATH_BREADCRUMB_BYTES: usize = 512;
/// Maximum HTML prefix bytes read when sniffing HTML-only Notion exports (accommodates Notion's inline `<style>`).
const HTML_SNIFF_PREFIX_BYTES: u64 = 32 * 1024;

fn zip_limits(remaining_total: usize, allow_nested_zip: bool) -> ExtractionLimits {
    let max_entry_bytes = if allow_nested_zip {
        (MAX_NOTION_ARCHIVE_BYTES as usize).min(remaining_total.max(1))
    } else {
        (MAX_NOTION_FILE_BYTES as usize).min(remaining_total.max(1))
    };
    ExtractionLimits {
        max_file_bytes: MAX_NOTION_ARCHIVE_BYTES,
        max_zip_entries: MAX_ZIP_ENTRIES,
        max_entry_bytes,
        max_total_decompressed_bytes: (MAX_NOTION_ARCHIVE_BYTES as usize)
            .max(MAX_NOTION_TOTAL_BYTES),
        max_output_bytes: MAX_ITEM_BYTES,
    }
}

/// Open an on-disk `.zip` via `O_NOFOLLOW | O_NONBLOCK` without slurping the file into RAM.
fn open_zip_on_disk(
    path: &Path,
    remaining_total: usize,
    allow_nested_zip: bool,
) -> Result<Option<(BoundedZip<File>, u64)>, ConnectorError> {
    if !has_zip_ext(path) || !is_local_regular_file(path) {
        return Ok(None);
    }
    let Some(file) = open_regular_readonly_opt(path)? else {
        return Ok(None);
    };
    let fmeta = file.metadata().map_err(ConnectorError::Io)?;
    if !fmeta.is_file()
        || IcloudDriveConnector::is_dataless_metadata(&fmeta)
        || fmeta.len() > MAX_NOTION_ARCHIVE_BYTES
    {
        return Ok(None);
    }
    let file_len = fmeta.len();
    let zip = BoundedZip::open_file(
        file,
        file_len,
        path,
        zip_limits(remaining_total, allow_nested_zip),
    )
    .map_err(|e| ConnectorError::Database(format!("invalid Notion ZIP archive: {e}")))?;
    Ok(Some((zip, file_len)))
}

/// Check whether `root` is a Notion workspace export (extracted directory or `.zip` archive).
pub fn is_notion_export_root(root: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return false;
    };
    if meta.file_type().is_symlink()
        || IcloudDriveConnector::is_dataless_metadata(&meta)
        || IcloudDriveConnector::is_cloud_only_path(root)
    {
        return false;
    }
    if meta.is_file() {
        return is_notion_zip_file(root);
    }
    if meta.is_dir() {
        return is_notion_dir(root);
    }
    false
}

fn has_zip_ext(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
}

fn is_zip_magic(path: &Path) -> bool {
    if !has_zip_ext(path) || !is_local_regular_file(path) {
        return false;
    }
    read_file_prefix_bounded(path, 4, MAX_NOTION_ARCHIVE_BYTES)
        .is_some_and(|p| p.starts_with(b"PK\x03\x04") || p.starts_with(b"PK\x05\x06"))
}

fn is_notion_entry_name(entry_name: &str) -> bool {
    if should_skip_virtual_path(entry_name) {
        return false;
    }
    let Some(kind) = classify_doc_ext(entry_name) else {
        return false;
    };
    let file_name = entry_name.rsplit('/').next().unwrap_or(entry_name);
    let stem = file_stem_str(file_name);
    let (_, file_id, _) = strip_notion_id(stem, kind == NotionDocKind::Csv);
    if file_id.is_some() {
        return true;
    }
    // For `.html`/`.htm`, require either a Notion ID on the filename itself or explicit Notion HTML
    // class markers (checked separately via `is_notion_html_prefix`) so unpacked EPUB assets inside
    // 32-hex directories (such as macOS Apple Books containers) never false-positive.
    if kind == NotionDocKind::Html {
        return false;
    }
    entry_name
        .split('/')
        .any(|seg| strip_notion_id(seg, false).1.is_some())
}

fn is_nested_notion_zip_name(entry_name: &str) -> bool {
    if should_skip_virtual_path(entry_name) {
        return false;
    }
    let lower = entry_name.to_ascii_lowercase();
    if !lower.ends_with(".zip") {
        return false;
    }
    let base = entry_name.rsplit('/').next().unwrap_or(entry_name);
    let base_lower = base.to_ascii_lowercase();
    base_lower.starts_with("export")
        || base_lower.contains("-part-")
        || strip_notion_id(file_stem_str(base), false).1.is_some()
}

fn is_notion_html_prefix(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    (text.contains("class=\"page\"") && text.contains("class=\"page-title\""))
        || text.contains("notion-page")
        || (text.contains("class=\"properties\"") && text.contains("class=\"page-body\""))
}

fn is_notion_html_file(path: &Path) -> bool {
    if !is_local_regular_file(path) {
        return false;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    if !matches!(ext.as_deref(), Some("html" | "htm")) {
        return false;
    }
    read_file_prefix_bounded(path, HTML_SNIFF_PREFIX_BYTES, MAX_NOTION_FILE_BYTES)
        .is_some_and(|p| is_notion_html_prefix(&p))
}

fn zip_has_notion_markers<R: Read + Seek>(
    zip: &mut BoundedZip<R>,
    display_path: &Path,
    allow_nested: bool,
) -> bool {
    let names = zip.entry_names();
    if names.iter().any(|n| is_notion_entry_name(n)) {
        return true;
    }
    // Check up to 4 HTML entries for HTML-only Notion exports without 32-hex IDs in filenames.
    for html_name in names
        .iter()
        .filter(|n| classify_doc_ext(n) == Some(NotionDocKind::Html))
        .take(4)
    {
        if let Ok(Some(bytes)) = zip.read_entry_optional_capped(
            display_path,
            html_name,
            MAX_NOTION_FILE_BYTES as usize,
            MAX_NOTION_TOTAL_BYTES,
        ) && is_notion_html_prefix(&bytes[..bytes.len().min(HTML_SNIFF_PREFIX_BYTES as usize)])
        {
            return true;
        }
    }
    if allow_nested {
        for nested_name in names
            .iter()
            .filter(|n| is_nested_notion_zip_name(n))
            .take(4)
        {
            if let Ok(Some(inner_bytes)) = zip.read_entry_optional_capped(
                display_path,
                nested_name,
                MAX_NOTION_ARCHIVE_BYTES as usize,
                MAX_NOTION_ARCHIVE_BYTES as usize,
            ) && let Ok(mut inner_zip) = BoundedZip::open_bytes(
                inner_bytes,
                Path::new(nested_name),
                zip_limits(MAX_NOTION_TOTAL_BYTES, false),
            ) && zip_has_notion_markers(&mut inner_zip, Path::new(nested_name), false)
            {
                return true;
            }
        }
    }
    false
}

fn is_notion_zip_file(path: &Path) -> bool {
    if !is_zip_magic(path) {
        return false;
    }
    let Ok(Some((mut zip, _))) = open_zip_on_disk(path, MAX_NOTION_TOTAL_BYTES, true) else {
        return false;
    };
    zip_has_notion_markers(&mut zip, path, true)
}

fn is_notion_dir(root: &Path) -> bool {
    let mut inspected = 0usize;
    let mut zips_sniffed = 0usize;
    let walker = WalkDir::new(root)
        .max_depth(MAX_WALK_DEPTH)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !matches!(name.as_ref(), "__MACOSX" | ".git" | "node_modules")
        });
    for entry in walker.flatten() {
        inspected += 1;
        if inspected > MAX_WALK_ENTRIES {
            break;
        }
        if entry.depth() == 0 || entry.path_is_symlink() || !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if !is_local_regular_file(path) {
            continue;
        }
        let rel = path.strip_prefix(root).unwrap_or(path);
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if is_notion_entry_name(&rel_str) || is_notion_html_file(path) {
            return true;
        }
        if has_zip_ext(path) && zips_sniffed < MAX_NESTED_ZIPS {
            zips_sniffed += 1;
            if is_notion_zip_file(path) {
                return true;
            }
        }
    }
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NotionDocKind {
    Markdown,
    Csv,
    Html,
}

#[derive(Debug)]
struct VirtualDoc {
    virtual_path: String,
    kind: NotionDocKind,
    parent_dir: String,
    clean_stem: String,
    notion_id: Option<String>,
    is_all_csv: bool,
    mtime_ns: Option<i64>,
    bytes: Vec<u8>,
}

struct ScanBudget {
    total_doc_bytes: usize,
    total_archive_bytes: u64,
    nested_zips_opened: usize,
}

impl ScanBudget {
    fn new() -> Self {
        Self {
            total_doc_bytes: 0,
            total_archive_bytes: 0,
            nested_zips_opened: 0,
        }
    }

    fn remaining_doc_bytes(&self) -> usize {
        MAX_NOTION_TOTAL_BYTES.saturating_sub(self.total_doc_bytes)
    }

    fn remaining_archive_bytes(&self) -> u64 {
        (MAX_NOTION_ARCHIVE_BYTES * 2).saturating_sub(self.total_archive_bytes)
    }
}

/// Scan `root` as a Notion workspace export (folder or `.zip`) into a `Notes` Inventory.
pub(in crate::connector) fn load_notion_inventory(
    root: &Path,
    prefix: String,
    include_text: bool,
) -> Result<Inventory, ConnectorError> {
    let meta = fs::symlink_metadata(root).map_err(ConnectorError::Io)?;
    if meta.file_type().is_symlink() {
        return Err(ConnectorError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing to follow symlinked Notion export root",
        )));
    }
    if IcloudDriveConnector::is_dataless_metadata(&meta)
        || IcloudDriveConnector::is_cloud_only_path(root)
    {
        return Err(ConnectorError::InvalidRoot(
            "Notion export path is cloud-only/dataless; download it locally before indexing".into(),
        ));
    }
    if meta.is_file() && meta.len() > MAX_NOTION_ARCHIVE_BYTES {
        return Err(ConnectorError::InvalidRoot(format!(
            "Notion export archive '{}' exceeds the {} MiB safety limit",
            root.display(),
            MAX_NOTION_ARCHIVE_BYTES / (1024 * 1024)
        )));
    }

    let mut inventory = Inventory::default();
    let mut docs = Vec::new();
    let mut budget = ScanBudget::new();

    if meta.is_file() {
        // Open the `.zip` archive ONCE via `O_NOFOLLOW | O_NONBLOCK` File handle.
        let Some((mut zip, file_len)) = open_zip_on_disk(root, MAX_NOTION_TOTAL_BYTES, true)?
        else {
            return Err(ConnectorError::Database(format!(
                "no Notion workspace export found at {}",
                root.display()
            )));
        };
        if !zip_has_notion_markers(&mut zip, root, true) {
            return Err(ConnectorError::Database(format!(
                "no Notion workspace export found at {}",
                root.display()
            )));
        }
        if !include_text {
            return Ok(inventory);
        }
        budget.total_archive_bytes = budget.total_archive_bytes.saturating_add(file_len);
        collect_from_zip(&mut zip, root, "", 0, &mut docs, &mut budget)?;
    } else if meta.is_dir() {
        if !is_notion_dir(root) {
            return Err(ConnectorError::Database(format!(
                "no Notion workspace export found at {}",
                root.display()
            )));
        }
        if !include_text {
            return Ok(inventory);
        }
        collect_from_dir(root, &mut docs, &mut budget)?;
    } else {
        return Err(ConnectorError::Database(format!(
            "no Notion workspace export found at {}",
            root.display()
        )));
    }

    docs.sort_by(|a, b| a.virtual_path.cmp(&b.virtual_path));

    // Deduplicate `<db>.csv` when `<db>_all.csv` exists in the same folder.
    let all_csv_keys: HashSet<(String, String, Option<String>)> = docs
        .iter()
        .filter(|d| d.kind == NotionDocKind::Csv && d.is_all_csv)
        .map(|d| {
            (
                d.parent_dir.clone(),
                d.clean_stem.to_ascii_lowercase(),
                d.notion_id.clone(),
            )
        })
        .collect();

    let mut count = 0usize;
    let mut rendered_bytes = 0usize;
    for doc in docs {
        if count >= MAX_NOTION_ITEMS || rendered_bytes >= MAX_NOTION_RENDERED_BYTES {
            break;
        }
        if doc.kind == NotionDocKind::Csv && !doc.is_all_csv {
            let key = (
                doc.parent_dir.clone(),
                doc.clean_stem.to_ascii_lowercase(),
                doc.notion_id.clone(),
            );
            if all_csv_keys.contains(&key) {
                continue;
            }
        }
        match doc.kind {
            NotionDocKind::Markdown => {
                index_markdown_doc(
                    &doc,
                    &prefix,
                    &mut inventory,
                    &mut count,
                    &mut rendered_bytes,
                );
            }
            NotionDocKind::Csv => {
                index_csv_database(
                    &doc,
                    &prefix,
                    &mut inventory,
                    &mut count,
                    &mut rendered_bytes,
                );
            }
            NotionDocKind::Html => {
                index_html_doc(
                    &doc,
                    &prefix,
                    &mut inventory,
                    &mut count,
                    &mut rendered_bytes,
                );
            }
        }
    }

    Ok(inventory)
}

fn collect_from_dir(
    root: &Path,
    docs: &mut Vec<VirtualDoc>,
    budget: &mut ScanBudget,
) -> Result<(), ConnectorError> {
    let mut file_paths: Vec<(String, PathBuf)> = Vec::new();
    let mut inspected = 0usize;
    let walker = WalkDir::new(root)
        .max_depth(MAX_WALK_DEPTH)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !matches!(name.as_ref(), "__MACOSX" | ".git" | "node_modules")
        });

    for entry in walker.flatten() {
        inspected += 1;
        if inspected > MAX_WALK_ENTRIES {
            break;
        }
        if entry.depth() == 0 || entry.path_is_symlink() || !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if !is_local_regular_file(path) {
            continue;
        }
        let rel = path.strip_prefix(root).unwrap_or(path);
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if should_skip_virtual_path(&rel_str) {
            continue;
        }
        file_paths.push((rel_str, path.to_path_buf()));
    }
    file_paths.sort_by(|a, b| a.0.cmp(&b.0));

    for (rel_str, path) in file_paths {
        if budget.remaining_doc_bytes() == 0 {
            break;
        }
        if has_zip_ext(&path) {
            if budget.nested_zips_opened >= MAX_NESTED_ZIPS || budget.remaining_archive_bytes() == 0
            {
                continue;
            }
            if is_zip_magic(&path)
                && let Ok(Some((mut zip, file_len))) =
                    open_zip_on_disk(&path, budget.remaining_doc_bytes(), true)
            {
                if file_len > budget.remaining_archive_bytes() {
                    continue;
                }
                budget.nested_zips_opened += 1;
                budget.total_archive_bytes = budget.total_archive_bytes.saturating_add(file_len);
                let base_prefix = parent_dir_of(&rel_str);
                // Pass depth = 0 so a standard Notion `Export-*.zip` inside a folder can unpack
                // its 1-level nested `ExportBlock-*-Part-*.zip` archives!
                let _ = collect_from_zip(&mut zip, &path, base_prefix, 0, docs, budget);
            }
            continue;
        }
        let Some(kind) = classify_doc_ext(&rel_str) else {
            continue;
        };
        let max_read = (MAX_NOTION_FILE_BYTES as usize).min(budget.remaining_doc_bytes()) as u64;
        if max_read == 0 {
            break;
        }
        let Ok(Some(bytes)) = read_bounded_file(&path, max_read, false) else {
            continue;
        };
        budget.total_doc_bytes = budget.total_doc_bytes.saturating_add(bytes.len());
        let mtime_ns = fs::symlink_metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .and_then(|d| i64::try_from(d.as_nanos()).ok())
            .filter(|&ns| (MIN_VALID_UNIX_NS..=MAX_VALID_UNIX_NS).contains(&ns));
        if let Some(doc) = build_virtual_doc(rel_str, kind, mtime_ns, bytes) {
            docs.push(doc);
        }
    }
    Ok(())
}

fn collect_from_zip<R: Read + Seek>(
    zip: &mut BoundedZip<R>,
    display_path: &Path,
    mount_prefix: &str,
    depth: usize,
    docs: &mut Vec<VirtualDoc>,
    budget: &mut ScanBudget,
) -> Result<(), ConnectorError> {
    let mut names = zip.entry_names();
    names.sort();

    for name in names {
        if budget.remaining_doc_bytes() == 0 {
            break;
        }
        if should_skip_virtual_path(&name) {
            continue;
        }
        // Support 1-level nested Notion `ExportBlock-*-Part-*.zip` archives (up to 128 MiB each,
        // bounded by cumulative archive budget).
        if depth == 0 && is_nested_notion_zip_name(&name) {
            if budget.nested_zips_opened >= MAX_NESTED_ZIPS || budget.remaining_archive_bytes() == 0
            {
                continue;
            }
            let max_nested = (MAX_NOTION_ARCHIVE_BYTES.min(budget.remaining_archive_bytes()))
                .min(usize::MAX as u64) as usize;
            if let Ok(Some(inner_bytes)) =
                zip.read_entry_optional_capped(display_path, &name, max_nested, max_nested)
            {
                budget.nested_zips_opened += 1;
                budget.total_archive_bytes = budget
                    .total_archive_bytes
                    .saturating_add(inner_bytes.len() as u64);
                let sub_mount = join_virtual_prefix(mount_prefix, parent_dir_of(&name));
                if let Ok(mut inner_zip) = BoundedZip::open_bytes(
                    inner_bytes,
                    Path::new(&name),
                    zip_limits(budget.remaining_doc_bytes(), false),
                ) {
                    let _ = collect_from_zip(
                        &mut inner_zip,
                        Path::new(&name),
                        &sub_mount,
                        depth + 1,
                        docs,
                        budget,
                    );
                }
            }
            continue;
        }
        let Some(kind) = classify_doc_ext(&name) else {
            continue;
        };
        let rem_doc = budget.remaining_doc_bytes();
        let entry_cap = (MAX_NOTION_FILE_BYTES as usize).min(rem_doc);
        let Ok(Some(entry_bytes)) =
            zip.read_entry_optional_capped(display_path, &name, entry_cap, rem_doc)
        else {
            continue;
        };
        budget.total_doc_bytes = budget.total_doc_bytes.saturating_add(entry_bytes.len());
        let full_vpath = join_virtual_prefix(mount_prefix, &name);
        if let Some(doc) = build_virtual_doc(full_vpath, kind, None, entry_bytes) {
            docs.push(doc);
        }
    }
    Ok(())
}

fn build_virtual_doc(
    virtual_path: String,
    kind: NotionDocKind,
    mtime_ns: Option<i64>,
    bytes: Vec<u8>,
) -> Option<VirtualDoc> {
    if bytes.is_empty() {
        return None;
    }
    let file_name = virtual_path.rsplit('/').next().unwrap_or(&virtual_path);
    let stem = file_stem_str(file_name);
    let (clean_stem, notion_id, is_all_csv) = strip_notion_id(stem, kind == NotionDocKind::Csv);
    let parent_dir = clean_breadcrumb(parent_dir_of(&virtual_path));
    Some(VirtualDoc {
        virtual_path,
        kind,
        parent_dir,
        clean_stem,
        notion_id,
        is_all_csv,
        mtime_ns,
        bytes,
    })
}

fn index_markdown_doc(
    doc: &VirtualDoc,
    prefix: &str,
    inventory: &mut Inventory,
    count: &mut usize,
    rendered_bytes: &mut usize,
) {
    let raw = String::from_utf8_lossy(&doc.bytes);
    let text = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);

    let mut lines = text.lines().peekable();
    while lines.peek().is_some_and(|l| l.trim().is_empty()) {
        lines.next();
    }

    let mut title = doc.clean_stem.clone();
    if let Some(&first) = lines.peek()
        && let Some(h1) = first.trim().strip_prefix("# ")
    {
        let clean = sanitize_header_field(h1);
        if !clean.is_empty() {
            title = clean;
        }
        lines.next();
    }

    while lines.peek().is_some_and(|l| l.trim().is_empty()) {
        lines.next();
    }

    let mut props: Vec<(String, String)> = Vec::new();
    let mut created_ns: Option<i64> = None;
    let mut modified_ns: Option<i64> = None;

    while let Some(&line) = lines.peek() {
        if props.len() >= 32 {
            // Stop consuming properties without dropping remaining lines — leave them in body.
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            lines.next();
            break;
        }
        if let Some((k, v)) = parse_notion_property_line(trimmed) {
            let clean_val = clean_markdown_notion_links(&v);
            // If a line looks like a long paragraph (`Summary: <600 bytes>`), keep it in the body
            // instead of silently truncating it at 512 bytes as a metadata header.
            if clean_val.len() > MAX_HEADER_FIELD_BYTES {
                break;
            }
            let k_lower = k.to_ascii_lowercase();
            if matches!(
                k_lower.as_str(),
                "last edited" | "last edited time" | "updated" | "updated at"
            ) {
                if modified_ns.is_none() {
                    modified_ns = parse_notion_date(&clean_val);
                }
            } else if matches!(
                k_lower.as_str(),
                "created" | "created time" | "date" | "published" | "due" | "due date"
            ) && created_ns.is_none()
            {
                created_ns = parse_notion_date(&clean_val);
            }
            props.push((k, clean_val));
            lines.next();
        } else {
            break;
        }
    }

    let raw_body: String = lines.collect::<Vec<_>>().join("\n");
    let cleaned_body = clean_markdown_notion_links(raw_body.trim());
    if cleaned_body.is_empty() && props.is_empty() && title == "Untitled" {
        return;
    }

    let ts_ns = created_ns.or(modified_ns).or(doc.mtime_ns);
    let mod_ns = modified_ns.or(created_ns).or(doc.mtime_ns);

    let locator = allocate_notion_locator(prefix, "page", doc, inventory);
    let mut rendered = format!("Source: Notion\nTitle: {}\n", sanitize_header_field(&title));
    if !doc.parent_dir.is_empty() {
        rendered.push_str(&format!("Path: {}\n", doc.parent_dir));
    }
    rendered.push_str(&format!("Date: {}\n", native::date(ts_ns)));
    for (k, v) in &props {
        if v.is_empty() {
            continue;
        }
        // Avoid emitting duplicate reserved headers (`Date:`, `Title:`, `Source:`, `Path:`).
        let k_lower = k.to_ascii_lowercase();
        if matches!(k_lower.as_str(), "source" | "title" | "path" | "date") {
            continue;
        }
        rendered.push_str(&format!("{k}: {}\n", sanitize_header_field(v)));
    }
    if !cleaned_body.is_empty() {
        rendered.push('\n');
        let rem = MAX_ITEM_BYTES.saturating_sub(rendered.len() + 2);
        rendered.push_str(truncate_utf8(&cleaned_body, rem));
        rendered.push('\n');
    }

    *rendered_bytes = rendered_bytes.saturating_add(rendered.len());
    let rel_path = build_rel_path(&doc.parent_dir, &title, "md");
    inventory.text(locator, rel_path, rendered, ts_ns, mod_ns);
    *count += 1;
}

fn index_csv_database(
    doc: &VirtualDoc,
    prefix: &str,
    inventory: &mut Inventory,
    count: &mut usize,
    rendered_bytes: &mut usize,
) {
    let raw = String::from_utf8_lossy(&doc.bytes);
    let text = raw.strip_prefix('\u{FEFF}').unwrap_or(&raw);
    let mut rows = CsvRows::new(text);
    let Some(header) = rows.next() else {
        return;
    };
    let cols: Vec<String> = header
        .into_iter()
        .map(|h| sanitize_header_field(&h))
        .collect();
    if cols.iter().all(|c| c.is_empty()) {
        return;
    }

    let title_idx = cols
        .iter()
        .position(|c| {
            matches!(
                c.to_ascii_lowercase().as_str(),
                "name" | "title" | "task" | "project" | "page" | "item"
            )
        })
        .unwrap_or(0);

    let db_title = sanitize_header_field(&doc.clean_stem);
    let db_anchor = doc
        .notion_id
        .as_deref()
        .unwrap_or(doc.virtual_path.as_str());
    let mut seen_row_hashes: HashMap<String, usize> = HashMap::new();

    for row in rows {
        if *count >= MAX_NOTION_ITEMS || *rendered_bytes >= MAX_NOTION_RENDERED_BYTES {
            break;
        }
        let non_empty: Vec<(usize, String)> = row
            .iter()
            .enumerate()
            .filter_map(|(i, val)| {
                let cleaned = clean_notion_relation_text(val.trim());
                let sanitized = sanitize_field(&cleaned);
                (!sanitized.is_empty()).then_some((i, sanitized))
            })
            .collect();
        if non_empty.is_empty() {
            continue;
        }

        let row_title = non_empty
            .iter()
            .find(|(i, _)| *i == title_idx)
            .map(|(_, v)| sanitize_header_field(v))
            .unwrap_or_else(|| sanitize_header_field(&non_empty[0].1));

        let mut created_ns: Option<i64> = None;
        let mut modified_ns: Option<i64> = None;
        for (i, val) in &non_empty {
            let col_lower = cols
                .get(*i)
                .map(|c| c.to_ascii_lowercase())
                .unwrap_or_default();
            if matches!(
                col_lower.as_str(),
                "last edited" | "last edited time" | "updated" | "updated at"
            ) {
                if modified_ns.is_none() {
                    modified_ns = parse_notion_date(val);
                }
            } else if matches!(
                col_lower.as_str(),
                "created"
                    | "created time"
                    | "date"
                    | "due"
                    | "due date"
                    | "target date"
                    | "published"
            ) && created_ns.is_none()
            {
                created_ns = parse_notion_date(val);
            }
        }
        let ts_ns = created_ns.or(modified_ns).or(doc.mtime_ns);
        let mod_ns = modified_ns.or(created_ns).or(doc.mtime_ns);

        // Store only the SHA-256 hash in `seen_row_hashes` to keep memory O(rows).
        let mut fp = format!("{db_anchor}\0{row_title}");
        for (i, v) in &non_empty {
            fp.push('\0');
            if let Some(col) = cols.get(*i) {
                fp.push_str(col);
            }
            fp.push('=');
            fp.push_str(v);
        }
        let fp_hash = LocalFolderConnector::hash_str(&fp);
        let occ = seen_row_hashes.entry(fp_hash.clone()).or_insert(0);
        *occ += 1;
        let hash = if *occ == 1 {
            fp_hash
        } else {
            LocalFolderConnector::hash_str(&format!("{fp_hash}\0#{occ}"))
        };
        let short = &hash[..24];
        let locator = format!("{prefix}/notion/row/{short}");
        if inventory.contains(&locator) {
            continue;
        }

        let mut rendered = format!("Source: Notion\nDatabase: {db_title}\n");
        if !doc.parent_dir.is_empty() {
            rendered.push_str(&format!("Path: {}\n", doc.parent_dir));
        }
        rendered.push_str(&format!(
            "Title: {row_title}\nDate: {}\n\n",
            native::date(ts_ns)
        ));
        for (i, v) in &non_empty {
            if rendered.len() >= MAX_ITEM_BYTES.saturating_sub(16) {
                break;
            }
            let col_name = cols
                .get(*i)
                .filter(|c| !c.is_empty())
                .map(|c| c.as_str())
                .unwrap_or("Field");
            let line = format!("{col_name}: {v}\n");
            let rem = MAX_ITEM_BYTES.saturating_sub(rendered.len() + 1);
            rendered.push_str(truncate_utf8(&line, rem));
        }
        if !rendered.ends_with('\n') {
            rendered.push('\n');
        }

        *rendered_bytes = rendered_bytes.saturating_add(rendered.len());
        let rel_dir = if doc.parent_dir.is_empty() {
            format!("Notion/{}", native::component(&db_title))
        } else {
            format!("Notion/{}/{}", doc.parent_dir, native::component(&db_title))
        };
        let rel_path = format!(
            "{rel_dir}/{}-{}.txt",
            native::component(&row_title),
            &short[..8]
        );
        inventory.text(locator, rel_path, rendered, ts_ns, mod_ns);
        *count += 1;
    }
}

fn index_html_doc(
    doc: &VirtualDoc,
    prefix: &str,
    inventory: &mut Inventory,
    count: &mut usize,
    rendered_bytes: &mut usize,
) {
    let extracted = extract_html_bytes(&doc.bytes, MAX_ITEM_BYTES);
    let cleaned_full = clean_notion_relation_text(extracted.trim());
    if cleaned_full.is_empty() {
        return;
    }

    // `extract_html_bytes` emits `Title: <html title>\n...` when `<title>` is present.
    // Consume it so we never emit a duplicate `Title:` line and prefer `<title>` over generic stems.
    let mut title = sanitize_header_field(&doc.clean_stem);
    let mut body_start = 0usize;
    if let Some(first_line) = cleaned_full.lines().next()
        && let Some(html_title) = first_line.strip_prefix("Title: ")
    {
        let clean_html_title = sanitize_header_field(html_title);
        if !clean_html_title.is_empty() {
            title = clean_html_title;
        }
        body_start = first_line.len();
        if cleaned_full.as_bytes().get(body_start) == Some(&b'\r') {
            body_start += 1;
        }
        if cleaned_full.as_bytes().get(body_start) == Some(&b'\n') {
            body_start += 1;
        }
    }
    let body = cleaned_full[body_start..].trim();
    if body.is_empty() && title == "Untitled" {
        return;
    }

    // Scan leading extracted property table lines (`Key\tValue` or `Key: Value`) for dates.
    let mut created_ns: Option<i64> = None;
    let mut modified_ns: Option<i64> = None;
    for line in body.lines().take(32) {
        let pair = line.split_once('\t').or_else(|| line.split_once(':'));
        let Some((raw_k, raw_v)) = pair else {
            continue;
        };
        let k_lower = raw_k.trim().to_ascii_lowercase();
        let v_clean = raw_v.trim().trim_start_matches('@').trim();
        if matches!(
            k_lower.as_str(),
            "last edited" | "last edited time" | "updated" | "updated at"
        ) {
            if modified_ns.is_none() {
                modified_ns = parse_notion_date(v_clean);
            }
        } else if matches!(
            k_lower.as_str(),
            "created" | "created time" | "date" | "published" | "due" | "due date"
        ) && created_ns.is_none()
        {
            created_ns = parse_notion_date(v_clean);
        }
    }
    let ts_ns = created_ns.or(modified_ns).or(doc.mtime_ns);
    let mod_ns = modified_ns.or(created_ns).or(doc.mtime_ns);

    let locator = allocate_notion_locator(prefix, "html", doc, inventory);
    let mut rendered = format!("Source: Notion\nTitle: {title}\n");
    if !doc.parent_dir.is_empty() {
        rendered.push_str(&format!("Path: {}\n", doc.parent_dir));
    }
    rendered.push_str(&format!("Date: {}\n\n", native::date(ts_ns)));
    let rem = MAX_ITEM_BYTES.saturating_sub(rendered.len() + 2);
    rendered.push_str(truncate_utf8(body, rem));
    rendered.push('\n');

    *rendered_bytes = rendered_bytes.saturating_add(rendered.len());
    // Emit `.txt` (not `.html`) because this Item is already extracted plain text and must not
    // falsely trigger `DocumentInterpreter` eligibility on Sync/backfill.
    let rel_path = build_rel_path(&doc.parent_dir, &title, "txt");
    inventory.text(locator, rel_path, rendered, ts_ns, mod_ns);
    *count += 1;
}

fn allocate_notion_locator(
    prefix: &str,
    kind: &str,
    doc: &VirtualDoc,
    inventory: &Inventory,
) -> String {
    if let Some(ref id) = doc.notion_id {
        let candidate = format!("{prefix}/notion/{kind}/{id}");
        if !inventory.contains(&candidate) {
            return candidate;
        }
    }
    let hash = LocalFolderConnector::hash_str(&doc.virtual_path);
    format!("{prefix}/notion/{kind}/{}", &hash[..24])
}

fn build_rel_path(parent_dir: &str, title: &str, ext: &str) -> String {
    let file = format!("{}.{ext}", native::component(title));
    if parent_dir.is_empty() {
        format!("Notion/{file}")
    } else {
        format!("Notion/{parent_dir}/{file}")
    }
}

fn classify_doc_ext(vpath: &str) -> Option<NotionDocKind> {
    let lower = vpath.to_ascii_lowercase();
    if lower.ends_with(".md") {
        Some(NotionDocKind::Markdown)
    } else if lower.ends_with(".csv") {
        Some(NotionDocKind::Csv)
    } else if lower.ends_with(".html") || lower.ends_with(".htm") {
        Some(NotionDocKind::Html)
    } else {
        None
    }
}

fn should_skip_virtual_path(vpath: &str) -> bool {
    vpath.split('/').any(|seg| {
        seg.is_empty()
            || seg == "."
            || seg == ".."
            || seg == "__MACOSX"
            || seg == ".DS_Store"
            || seg.starts_with("._")
    })
}

fn parent_dir_of(vpath: &str) -> &str {
    vpath.rsplit_once('/').map_or("", |(dir, _)| dir)
}

fn join_virtual_prefix(prefix: &str, path: &str) -> String {
    let p = prefix.trim_matches('/');
    let s = path.trim_matches('/');
    if p.is_empty() {
        s.to_string()
    } else if s.is_empty() {
        p.to_string()
    } else {
        format!("{p}/{s}")
    }
}

fn file_stem_str(file_name: &str) -> &str {
    file_name
        .rsplit_once('.')
        .map_or(file_name, |(stem, _)| stem)
}

fn strip_known_notion_ext(s: &str) -> &str {
    for ext in [".md", ".csv", ".html", ".htm"] {
        if s.len() > ext.len() && s[s.len() - ext.len()..].eq_ignore_ascii_case(ext) {
            return &s[..s.len() - ext.len()];
        }
    }
    s
}

fn is_hyphenated_uuid(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 8 | 13 | 18 | 23) || c.is_ascii_hexdigit())
}

/// Strip optional trailing `_all` (only when `allow_all_suffix` is true for CSVs) and trailing
/// 32-hex Notion ID (or 36-char hyphenated UUID) from a file or folder stem.
/// Returns `(clean_name, Option<lowercase_32hex_id>, is_all_csv)`.
pub(crate) fn strip_notion_id(
    raw_stem: &str,
    allow_all_suffix: bool,
) -> (String, Option<String>, bool) {
    let trimmed = raw_stem.trim();
    let (base, is_all) = if allow_all_suffix && let Some(stripped) = trimmed.strip_suffix("_all") {
        (stripped.trim_end(), true)
    } else {
        (trimmed, false)
    };

    // 1. Standard 32-hex Notion ID preceded by space or `-`.
    if base.len() >= 33 {
        let split_at = base.len() - 32;
        if base.is_char_boundary(split_at) {
            let tail = &base[split_at..];
            let head = &base[..split_at];
            if tail.bytes().all(|b| b.is_ascii_hexdigit())
                && (head.ends_with(' ') || head.ends_with('-'))
            {
                let clean = sanitize_header_field(head.trim_end_matches([' ', '-']));
                let title = if clean.is_empty() {
                    "Untitled".to_string()
                } else {
                    clean
                };
                return (title, Some(tail.to_ascii_lowercase()), is_all);
            }
        }
    }
    // 2. Hyphenated UUID (`8-4-4-4-12`) preceded by space or `-`.
    if base.len() >= 37 {
        let split_at = base.len() - 36;
        if base.is_char_boundary(split_at) {
            let tail = &base[split_at..];
            let head = &base[..split_at];
            if is_hyphenated_uuid(tail) && (head.ends_with(' ') || head.ends_with('-')) {
                let clean = sanitize_header_field(head.trim_end_matches([' ', '-']));
                let title = if clean.is_empty() {
                    "Untitled".to_string()
                } else {
                    clean
                };
                let compact: String = tail
                    .chars()
                    .filter(|&c| c != '-')
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                return (title, Some(compact), is_all);
            }
        }
    }
    if base.len() == 32 && base.bytes().all(|b| b.is_ascii_hexdigit()) {
        return (
            "Untitled".to_string(),
            Some(base.to_ascii_lowercase()),
            is_all,
        );
    }
    let clean = sanitize_header_field(base);
    let title = if clean.is_empty() {
        "Untitled".to_string()
    } else {
        clean
    };
    (title, None, is_all)
}

fn clean_breadcrumb(raw_dir: &str) -> String {
    let mut out = String::new();
    for seg in raw_dir.split('/') {
        let trimmed = seg.trim();
        if trimmed.is_empty() {
            continue;
        }
        let decoded = percent_encoding::percent_decode_str(trimmed).decode_utf8_lossy();
        let (clean, _, _) = strip_notion_id(&decoded, false);
        if clean.is_empty() || clean == "Untitled" {
            continue;
        }
        let comp = native::component(&clean);
        let sep_len = usize::from(!out.is_empty());
        if out.len() + sep_len + comp.len() > MAX_PATH_BREADCRUMB_BYTES {
            break;
        }
        if sep_len > 0 {
            out.push('/');
        }
        out.push_str(&comp);
    }
    out
}

fn parse_notion_property_line(line: &str) -> Option<(String, String)> {
    let (key, val) = line.split_once(':')?;
    let key = key.trim();
    if key.is_empty() || key.len() > 48 {
        return None;
    }
    if key.eq_ignore_ascii_case("http")
        || key.eq_ignore_ascii_case("https")
        || key.starts_with(['#', '-', '*', '>', '[', '!', '`'])
    {
        return None;
    }
    if !key
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '/'))
    {
        return None;
    }
    let val = val.trim();
    if val.starts_with("//") {
        return None;
    }
    Some((sanitize_header_field(key), val.to_string()))
}

/// Find matching closing bracket/paren starting right after the opener, stopping at newline.
fn find_balanced_end(s: &str, open: u8, close: u8) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 1usize;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\n' || b == b'\r' {
            return None;
        }
        if b == open {
            depth += 1;
        } else if b == close {
            depth -= 1;
            if depth == 0 {
                return Some(idx);
            }
        }
    }
    None
}

/// Rewrite Notion relative Markdown links `[Label](Page%20<32hex>.md)` and `notion.so` /
/// `*.notion.site` links cleanly while preserving labels with dots (`[v1.2 Spec]`), nested
/// brackets (`[foo [bar]]`), and filenames with parentheses (`Q1%20(Draft)%20<id>.md`).
fn clean_markdown_notion_links(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let bytes = input.as_bytes();
    let mut i = 0usize;

    while i < bytes.len() {
        if bytes[i] == b'['
            && (i == 0 || bytes[i - 1] != b'!')
            && let Some(rel_close_b) = find_balanced_end(&input[i + 1..], b'[', b']')
        {
            let close_bracket = i + 1 + rel_close_b;
            if close_bracket + 1 < bytes.len()
                && bytes[close_bracket + 1] == b'('
                && let Some(rel_close_p) =
                    find_balanced_end(&input[close_bracket + 2..], b'(', b')')
            {
                let close_paren = close_bracket + 2 + rel_close_p;
                let label = &input[i + 1..close_bracket];
                let target = &input[close_bracket + 2..close_paren];
                if is_notion_link_target(target) {
                    let decoded_label =
                        percent_encoding::percent_decode_str(label).decode_utf8_lossy();
                    let label_no_ext = strip_known_notion_ext(&decoded_label);
                    let (clean_label, _, _) = strip_notion_id(label_no_ext, false);
                    if !clean_label.is_empty() && clean_label != "Untitled" {
                        out.push_str(&clean_label);
                    } else {
                        out.push_str(label);
                    }
                    i = close_paren + 1;
                    continue;
                }
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    clean_notion_relation_text(&out)
}

fn is_notion_host_url(url_str: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url_str.trim()) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let h = host.to_ascii_lowercase();
    h == "notion.so" || h == "www.notion.so" || h == "notion.site" || h.ends_with(".notion.site")
}

fn is_notion_link_target(target: &str) -> bool {
    let trimmed = target.trim();
    if is_notion_host_url(trimmed) {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
    {
        return false;
    }
    // Strip `#fragment` and `?query` before checking relative Notion document extension.
    let path_only = trimmed.split(['#', '?']).next().unwrap_or(trimmed);
    let path_lower = path_only.to_ascii_lowercase();
    if path_lower.ends_with(".md")
        || path_lower.ends_with(".csv")
        || path_lower.ends_with(".html")
        || path_lower.ends_with(".htm")
    {
        let decoded = percent_encoding::percent_decode_str(path_only).decode_utf8_lossy();
        let file = decoded.rsplit('/').next().unwrap_or(&decoded);
        let is_csv = path_lower.ends_with(".csv");
        return strip_notion_id(file_stem_str(file), is_csv).1.is_some();
    }
    false
}

/// Strip ` (https://www.notion.so/...)`, ` (https://notion.so/...)`, and
/// ` (https://<workspace>.notion.site/...)` suffixes Notion injects into database relation cells,
/// finding the earliest occurrence and matching balanced parentheses.
fn clean_notion_relation_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut i = 0usize;
    let bytes = input.as_bytes();

    while i < bytes.len() {
        if bytes[i] == b' '
            && i + 9 < bytes.len()
            && bytes[i + 1] == b'('
            && (input[i + 2..].len() >= 8
                && (input[i + 2..i + 10].eq_ignore_ascii_case("https://")
                    || input[i + 2..i + 9].eq_ignore_ascii_case("http://")))
            && let Some(rel_close) = find_balanced_end(&input[i + 2..], b'(', b')')
        {
            let candidate_url = &input[i + 2..i + 2 + rel_close];
            if is_notion_host_url(candidate_url) {
                i = i + 2 + rel_close + 1;
                continue;
            }
        }
        let ch = input[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Parse Notion date formats:
/// - ISO-8601 (`2025-02-18`, `2025-02-18T14:30:00Z`)
/// - English (`January 15, 2025 10:00 AM`, `January 15, 2025`, `15 January 2025`)
/// - Slash dates (`2025/01/15`)
/// - Date ranges (`January 15, 2025 → January 20, 2025` -> start date)
pub(crate) fn parse_notion_date(raw: &str) -> Option<i64> {
    let first_part = raw
        .split('→')
        .next()
        .unwrap_or(raw)
        .split("->")
        .next()
        .unwrap_or(raw);
    let clean = sanitize_header_field(first_part);
    if clean.is_empty() {
        return None;
    }
    if let Some(ns) = parse_iso_timestamp_ns(&clean) {
        return Some(ns);
    }
    let date_token = clean.split_whitespace().next().unwrap_or(&clean);
    if let Some(ns) = parse_ymd_date(date_token) {
        return Some(ns);
    }

    let tokens: Vec<&str> = clean.split_whitespace().collect();
    if tokens.len() < 3 {
        return None;
    }
    let (year, month, day, time_idx) = if let Some(m) = parse_month_name(tokens[0]) {
        let d: u8 = tokens[1].trim_end_matches(',').parse().ok()?;
        let y: i32 = tokens[2].trim_end_matches(',').parse().ok()?;
        (y, m, d, 3usize)
    } else if let Ok(d) = tokens[0].trim_end_matches(',').parse::<u8>() {
        let m = parse_month_name(tokens[1])?;
        let y: i32 = tokens[2].trim_end_matches(',').parse().ok()?;
        (y, m, d, 3usize)
    } else {
        return None;
    };
    if !(1970..=2200).contains(&year) {
        return None;
    }
    let date = Date::from_calendar_date(year, month, day).ok()?;
    let time = if time_idx < tokens.len() {
        let mut t_tokens = tokens[time_idx..].to_vec();
        if t_tokens
            .first()
            .is_some_and(|t| t.eq_ignore_ascii_case("at"))
        {
            t_tokens.remove(0);
        }
        parse_hm_time(&t_tokens.join(" ")).unwrap_or(Time::MIDNIGHT)
    } else {
        Time::MIDNIGHT
    };
    let dt = PrimitiveDateTime::new(date, time).assume_utc();
    i64::try_from(dt.unix_timestamp_nanos()).ok()
}

fn parse_ymd_date(s: &str) -> Option<i64> {
    let sep = if s.contains('-') {
        '-'
    } else if s.contains('/') {
        '/'
    } else {
        return None;
    };
    let mut parts = s.split(sep);
    let y: i32 = parts.next()?.parse().ok()?;
    let m: u8 = parts.next()?.parse().ok()?;
    let d: u8 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1970..=2200).contains(&y) {
        return None;
    }
    let month = Month::try_from(m).ok()?;
    let date = Date::from_calendar_date(y, month, d).ok()?;
    let dt = PrimitiveDateTime::new(date, Time::MIDNIGHT).assume_utc();
    i64::try_from(dt.unix_timestamp_nanos()).ok()
}

fn parse_month_name(raw: &str) -> Option<Month> {
    match raw
        .trim_end_matches([',', '.'])
        .to_ascii_lowercase()
        .as_str()
    {
        "january" | "jan" => Some(Month::January),
        "february" | "feb" => Some(Month::February),
        "march" | "mar" => Some(Month::March),
        "april" | "apr" => Some(Month::April),
        "may" => Some(Month::May),
        "june" | "jun" => Some(Month::June),
        "july" | "jul" => Some(Month::July),
        "august" | "aug" => Some(Month::August),
        "september" | "sep" | "sept" => Some(Month::September),
        "october" | "oct" => Some(Month::October),
        "november" | "nov" => Some(Month::November),
        "december" | "dec" => Some(Month::December),
        _ => None,
    }
}

fn parse_hm_time(raw: &str) -> Option<Time> {
    let upper = raw.trim().replace('.', "").to_ascii_uppercase();
    let (core, meridiem) = if let Some(t) = upper.strip_suffix("AM") {
        (t.trim(), Some(false))
    } else if let Some(t) = upper.strip_suffix("PM") {
        (t.trim(), Some(true))
    } else {
        (upper.as_str(), None)
    };
    let mut parts = core.split(':');
    let mut h: u8 = parts.next()?.parse().ok()?;
    let m: u8 = parts.next()?.parse().ok()?;
    let s: u8 = parts.next().map_or(Some(0), |v| v.parse().ok())?;
    if parts.next().is_some() || m > 59 || s > 59 {
        return None;
    }
    match meridiem {
        Some(false) => {
            if h == 0 || h > 12 {
                return None;
            }
            if h == 12 {
                h = 0;
            }
        }
        Some(true) => {
            if h == 0 || h > 12 {
                return None;
            }
            if h != 12 {
                h += 12;
            }
        }
        None => {
            if h > 23 {
                return None;
            }
        }
    }
    Time::from_hms(h, m, s).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn strip_notion_id_cleans_pages_folders_uuids_and_only_csv_all_suffix() {
        let (name, id, all) = strip_notion_id(
            "Engineering Handbook 8f3a1c2b4d5e6f7a8b9c0d1e2f3a4b5c",
            false,
        );
        assert_eq!(name, "Engineering Handbook");
        assert_eq!(id.as_deref(), Some("8f3a1c2b4d5e6f7a8b9c0d1e2f3a4b5c"));
        assert!(!all);

        let (name2, id2, all2) =
            strip_notion_id("Roadmap Tracker a1b2c3d4e5f60718293a4b5c6d7e8f90_all", true);
        assert_eq!(name2, "Roadmap Tracker");
        assert_eq!(id2.as_deref(), Some("a1b2c3d4e5f60718293a4b5c6d7e8f90"));
        assert!(all2);

        // Non-CSV files with `_all` in their name must NOT lose `_all`.
        let (md_all, id_md, is_all_md) = strip_notion_id("select_all", false);
        assert_eq!(md_all, "select_all");
        assert_eq!(id_md, None);
        assert!(!is_all_md);

        // Hyphenated UUIDs are stripped cleanly too.
        let (uuid_name, uuid_id, _) =
            strip_notion_id("Export-a1b2c3d4-e5f6-0718-293a-4b5c6d7e8f90", false);
        assert_eq!(uuid_name, "Export");
        assert_eq!(uuid_id.as_deref(), Some("a1b2c3d4e5f60718293a4b5c6d7e8f90"));
    }

    #[test]
    fn cleans_notion_markdown_links_with_dots_parens_fragments_and_notion_site() {
        let input = "See [v1.2 Spec](Engineering%208f3a1c2b4d5e6f7a8b9c0d1e2f3a4b5c/v1.2%20(Draft)%20a1b2c3d4e5f60718293a4b5c6d7e8f90.md#overview), \
            [Team Wiki](https://myteam.notion.site/Team-Wiki-0123456789abcdef0123456789abcdef?pvs=4), \
            and [External](https://sqlite.org/fts5.html).";
        let cleaned = clean_markdown_notion_links(input);
        assert_eq!(
            cleaned,
            "See v1.2 Spec, Team Wiki, and [External](https://sqlite.org/fts5.html)."
        );

        // Earlier `notion.so` followed by `www.notion.so` + `*.notion.site` + parens in URL all clean!
        let rel = "A (https://notion.so/A-a1b2c3d4e5f60718293a4b5c6d7e8f90), \
            B (https://www.notion.so/B-(v2)-0123456789abcdef0123456789abcdef), \
            C (https://acme.notion.site/C-11112222333344445555666677778888)";
        assert_eq!(clean_notion_relation_text(rel), "A, B, C");
    }

    #[test]
    fn parses_notion_dates_and_ranges() {
        assert!(parse_notion_date("January 15, 2025 10:00 AM").is_some());
        assert!(parse_notion_date("February 18, 2025 → February 22, 2025").is_some());
        assert!(parse_notion_date("2025-03-04").is_some());
        assert!(parse_notion_date("2025/03/04").is_some());
        assert!(parse_notion_date("not a date").is_none());
    }

    #[test]
    fn nested_zip_inside_folder_html_only_zip_duplicate_csv_rows_and_no_dup_headers() {
        let tmp = tempfile::tempdir().unwrap();

        // 1. Folder containing an outer `Export-seed.zip` with nested `ExportBlock-Part-1.zip`
        //    (including duplicate CSV rows & HTML page with property dates & no 32-hex filename).
        let folder = tmp.path().join("downloads");
        fs::create_dir_all(&folder).unwrap();
        let outer_zip_path = folder.join("Export-seed.zip");

        let mut inner_buf = std::io::Cursor::new(Vec::new());
        {
            let mut zw = zip::ZipWriter::new(&mut inner_buf);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file(
                "Workspace 0123456789abcdef0123456789abcdef/Architecture a1b2c3d4e5f60718293a4b5c6d7e8f90.md",
                opts,
            )
            .unwrap();
            zw.write_all(
                b"# Search Architecture\nDate: January 15, 2025 10:00 AM\nOwner: Maya Lin\n\nHybrid BM25 plus semantic fusion.\n",
            )
            .unwrap();
            // Duplicate CSV rows must both be indexed via `#2` disambiguation!
            zw.start_file(
                "Workspace 0123456789abcdef0123456789abcdef/Roadmap b1b2c3d4e5f60718293a4b5c6d7e8f90_all.csv",
                opts,
            )
            .unwrap();
            zw.write_all(
                b"Name,Status,Target Date\nLaunch,Active,2025-03-10\nLaunch,Active,2025-03-10\n",
            )
            .unwrap();
            zw.finish().unwrap();
        }
        {
            let f = fs::File::create(&outer_zip_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("ExportBlock-1234-Part-1.zip", opts).unwrap();
            zw.write_all(inner_buf.get_ref()).unwrap();
            zw.finish().unwrap();
        }

        // Folder containing nested ZIP must be detected AND indexed (depth = 0 fix)!
        assert!(is_notion_export_root(&folder));
        let inv = load_notion_inventory(&folder, "notes://root".into(), true).unwrap();
        let texts = inv.text_values();
        assert_eq!(texts.len(), 3, "1 page + 2 duplicate rows: {texts:?}");
        let arch = texts
            .iter()
            .find(|t| t.contains("Search Architecture"))
            .unwrap();
        assert_eq!(
            arch.matches("Date:").count(),
            1,
            "must not duplicate Date header: {arch}"
        );

        // 2. HTML-only Notion ZIP without 32-hex ID in filename (plus property date & no duplicate Title).
        let html_zip = tmp.path().join("html_only.zip");
        {
            let f = fs::File::create(&html_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("index.html", zip::write::SimpleFileOptions::default())
                .unwrap();
            zw.write_all(
                b"<!DOCTYPE html><html><head><title>Design Notes</title></head><body>\
                  <article class=\"page\"><h1 class=\"page-title\">Design Notes</h1>\
                  <table class=\"properties\"><tr><th>Created</th><td>@February 14, 2025</td></tr></table>\
                  <div class=\"page-body\"><p>Linear HTML5 scanning.</p></div></article></body></html>",
            )
            .unwrap();
            zw.finish().unwrap();
        }
        assert!(is_notion_export_root(&html_zip));
        let h_inv = load_notion_inventory(&html_zip, "notes://h".into(), true).unwrap();
        let h_texts = h_inv.text_values();
        assert_eq!(h_texts.len(), 1);
        assert_eq!(h_texts[0].matches("Title:").count(), 1, "{}", h_texts[0]);
        assert!(h_texts[0].contains("Title: Design Notes"), "{}", h_texts[0]);
        assert!(h_texts[0].contains("Date: 2025-02-14"), "{}", h_texts[0]);
    }
}
