//! Portable bookmark export parsers (ADR 0037):
//! - Netscape Bookmark HTML (`bookmarks.html` from Chrome, Safari, Firefox, Edge, Brave, Raindrop, Instapaper)
//! - Raindrop.io CSV (`id,title,note,excerpt,url,folder,tags,created,cover,highlights,favorite`)
//! - Pocket CSV (`title,url,time_added,cursor,tags,status`)
//! - Instapaper CSV (`URL,Title,Selection,Folder,Timestamp`)
//! - Generic bookmark CSV (`url`, `title`, optional `folder`/`collection`/`tags`/`note`/`notes`/`excerpt`/`description`/`highlights`/`created`/`time_added`/`timestamp`/`date`)
//!
//! All entries emit wire-stable `browser://<root_id>/<sha256(url)>` locators with
//! canonical HTTP(S) `URL: <url>` lines so Raycast's SHA-256-verified **Open URL in Browser**
//! and **Copy URL** actions work automatically (for complete Peeks).

use super::{
    BookmarkFormat, MAX_FOLDER_DEPTH, MAX_FOLDER_PATH_BYTES, MAX_ITEM_BYTES,
    MAX_READING_FILE_BYTES, MAX_READING_ITEMS, MAX_URL_BYTES, is_local_regular_file,
    list_sorted_entries_bounded, list_sorted_subdirs, read_bounded_file, read_file_prefix,
    sanitize_header_field, truncate_utf8,
};
use crate::connector::{
    ConnectorError, LocalFolderConnector,
    chat_exports::{parse_iso_timestamp_ns, unix_secs_or_millis_to_ns},
    native::{self, Inventory},
};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use url::Url;

#[derive(Debug, Clone)]
struct BookmarkEntry {
    title: String,
    title_is_fallback: bool,
    folder: String,
    tags: String,
    note: String,
    saved_ns: Option<i64>,
    source_label: &'static str,
}

pub(super) fn is_bookmark_export_root(root: &Path) -> bool {
    !collect_bookmark_files(root, None).is_empty()
}

pub(super) fn matches_bookmark_format(format: BookmarkFormat, root: &Path) -> bool {
    !collect_bookmark_files(root, Some(format)).is_empty()
}

fn sniff_bookmark_file(path: &Path) -> Option<BookmarkFormat> {
    if !is_local_regular_file(path) {
        return None;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    match ext.as_deref() {
        Some("html" | "htm") => {
            let prefix = read_file_prefix(path, 16 * 1024)?;
            let text = String::from_utf8_lossy(&prefix);
            let upper = text.to_ascii_uppercase();
            if upper.contains("NETSCAPE-BOOKMARK-FILE")
                || ((upper.contains("<DL>") || upper.contains("<DL "))
                    && (upper.contains("<DT><A ")
                        || upper.contains("<DT><A\n")
                        || upper.contains("<DT><A\t")))
            {
                Some(BookmarkFormat::NetscapeHtml)
            } else {
                None
            }
        }
        Some("csv") => {
            let prefix = read_file_prefix(path, 8192)?;
            let text = String::from_utf8_lossy(&prefix);
            let header_line = text
                .strip_prefix('\u{FEFF}')
                .unwrap_or(&text)
                .lines()
                .next()?;
            let cols: Vec<String> = parse_csv_row(header_line)
                .into_iter()
                .map(|c| c.trim().to_ascii_lowercase())
                .collect();
            classify_csv_headers(&cols)
        }
        _ => None,
    }
}

fn classify_csv_headers(cols: &[String]) -> Option<BookmarkFormat> {
    let has = |name: &str| cols.iter().any(|c| c == name);
    if !has("url") {
        return None;
    }
    if has("title") && has("folder") && has("tags") && (has("excerpt") || has("highlights")) {
        return Some(BookmarkFormat::RaindropCsv);
    }
    if has("title") && has("time_added") && (has("tags") || has("status") || has("cursor")) {
        return Some(BookmarkFormat::PocketCsv);
    }
    if has("title") && has("selection") && has("folder") && has("timestamp") {
        return Some(BookmarkFormat::InstapaperCsv);
    }
    if has("title")
        && [
            "tags",
            "folder",
            "collection",
            "note",
            "notes",
            "description",
            "excerpt",
            "selection",
            "highlights",
            "created",
            "time_added",
            "timestamp",
            "date",
        ]
        .iter()
        .any(|c| has(c))
    {
        return Some(BookmarkFormat::GenericCsv);
    }
    None
}

fn collect_bookmark_files(
    root: &Path,
    filter: Option<BookmarkFormat>,
) -> Vec<(PathBuf, BookmarkFormat)> {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return Vec::new();
    };
    if meta.file_type().is_symlink() {
        return Vec::new();
    }
    let matches_filter = |fmt: BookmarkFormat| filter.is_none_or(|want| want == fmt);
    if meta.is_file() {
        return sniff_bookmark_file(root)
            .filter(|&fmt| matches_filter(fmt))
            .map(|fmt| vec![(root.to_path_buf(), fmt)])
            .unwrap_or_default();
    }
    if !meta.is_dir() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut scan_dir = |dir: &Path| {
        for p in list_sorted_entries_bounded(dir) {
            if let Some(fmt) = sniff_bookmark_file(&p)
                && matches_filter(fmt)
            {
                out.push((p, fmt));
            }
        }
    };
    scan_dir(root);
    for sub in list_sorted_subdirs(root) {
        scan_dir(&sub);
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    out.dedup_by(|a, b| a.0 == b.0);
    out
}

pub(super) fn load_inventory(root: &Path, prefix: String) -> Result<Inventory, ConnectorError> {
    let meta = fs::symlink_metadata(root).map_err(ConnectorError::Io)?;
    if meta.file_type().is_symlink() {
        return Err(ConnectorError::InvalidRoot(
            "refusing to follow symlinked bookmark export root".into(),
        ));
    }
    let is_single_file_root = meta.is_file();
    if is_single_file_root && meta.len() > MAX_READING_FILE_BYTES {
        return Err(ConnectorError::InvalidRoot(format!(
            "bookmark export '{}' exceeds the {} MiB safety limit",
            root.display(),
            MAX_READING_FILE_BYTES / (1024 * 1024)
        )));
    }
    let files = collect_bookmark_files(root, None);
    if files.is_empty() {
        return Err(ConnectorError::InvalidRoot(
            "no local bookmarks, history, or portable bookmark exports found".into(),
        ));
    }
    let mut entries: BTreeMap<String, BookmarkEntry> = BTreeMap::new();
    for (path, fmt) in files {
        let Some(bytes) = read_bounded_file(&path, MAX_READING_FILE_BYTES, is_single_file_root)?
        else {
            continue;
        };
        let text = String::from_utf8_lossy(&bytes);
        let text = text.strip_prefix('\u{FEFF}').unwrap_or(&text);
        match fmt {
            BookmarkFormat::NetscapeHtml => parse_netscape_html(text, &mut entries),
            other => parse_bookmark_csv(text, other, &mut entries),
        }
    }

    let mut inventory = Inventory::default();
    for (url_str, entry) in entries {
        let Ok(parsed) = Url::parse(&url_str) else {
            continue;
        };
        let Some(domain) = parsed.host_str() else {
            continue;
        };
        let folder = if entry.folder.is_empty() {
            "Bookmarks".to_string()
        } else {
            truncate_utf8(&entry.folder, MAX_FOLDER_PATH_BYTES).to_string()
        };
        let title = sanitize_header_field(&entry.title);
        let tags = sanitize_header_field(&entry.tags);
        let mut text =
            format!("Title: {title}\nURL: {url_str}\nDomain: {domain}\nFolder: {folder}\n");
        if !tags.is_empty() {
            text.push_str(&format!("Tags: {tags}\n"));
        }
        text.push_str(&format!(
            "Date: {}\nKind: bookmark\nSource: {}\n",
            native::date(entry.saved_ns),
            entry.source_label
        ));
        if !entry.note.is_empty() {
            text.push('\n');
            let remaining = MAX_ITEM_BYTES.saturating_sub(text.len() + 2);
            text.push_str(truncate_utf8(&entry.note, remaining));
            text.push('\n');
        }
        let locator = format!("{prefix}/{}", LocalFolderConnector::hash_str(&url_str));
        let rel_path = format!("{folder}/{}.txt", native::component(&title));
        inventory.text(locator, rel_path, text, entry.saved_ns, entry.saved_ns);
    }
    Ok(inventory)
}

fn canonicalize_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_URL_BYTES || trimmed.chars().any(char::is_control)
    {
        return None;
    }
    let mut url = Url::parse(trimmed).ok()?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return None;
    }
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_fragment(None);
    let canon = url.to_string();
    if canon.len() > MAX_URL_BYTES {
        return None;
    }
    Some(canon)
}

fn insert_bookmark(
    entries: &mut BTreeMap<String, BookmarkEntry>,
    raw_url: &str,
    entry: BookmarkEntry,
) -> Option<String> {
    let url = canonicalize_http_url(raw_url)?;
    if let Some(existing) = entries.get_mut(&url) {
        if existing.title_is_fallback && !entry.title_is_fallback && !entry.title.is_empty() {
            existing.title = entry.title;
            existing.title_is_fallback = false;
        }
        if existing.note.is_empty() && !entry.note.is_empty() {
            existing.note = entry.note;
        }
        if existing.tags.is_empty() && !entry.tags.is_empty() {
            existing.tags = entry.tags;
        }
        if existing.folder.is_empty() && !entry.folder.is_empty() {
            existing.folder = entry.folder;
        }
        if existing.saved_ns.is_none() {
            existing.saved_ns = entry.saved_ns;
        }
        return Some(url);
    }
    if entries.len() >= MAX_READING_ITEMS {
        return None;
    }
    entries.insert(url.clone(), entry);
    Some(url)
}

fn join_folder_stack(stack: &[Option<String>]) -> String {
    let mut out = String::new();
    for name in stack.iter().flatten() {
        let sep_len = usize::from(!out.is_empty());
        if out.len() + sep_len + name.len() > MAX_FOLDER_PATH_BYTES {
            break;
        }
        if sep_len > 0 {
            out.push('/');
        }
        out.push_str(name);
    }
    out
}

/// Find the closing `>` of an HTML tag starting at `start` (pointing at `<`),
/// respecting single- and double-quoted attribute values so `TITLE="a > b"` never truncates.
fn find_tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start + 1;
    let mut quote: Option<u8> = None;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Parse Netscape Bookmark HTML with a quote-aware streaming tag tokenizer.
/// Handles multiline `<A>`, `<H3>`, `<DD>`, same-line tags, multiple `</DL></DL>`,
/// `>` inside quoted attributes, and strictly bounded folder nesting (`MAX_FOLDER_DEPTH`).
fn parse_netscape_html(text: &str, entries: &mut BTreeMap<String, BookmarkEntry>) {
    let bytes = text.as_bytes();
    let mut pos = 0usize;
    let mut folder_stack: Vec<Option<String>> = Vec::new();
    let mut pending_folder: Option<String> = None;
    let mut last_url: Option<String> = None;

    while pos < bytes.len() {
        let Some(rel_lt) = bytes[pos..].iter().position(|&b| b == b'<') else {
            break;
        };
        let tag_start = pos + rel_lt;
        let Some(tag_end) = find_tag_end(bytes, tag_start) else {
            break;
        };
        let inner = text[tag_start + 1..tag_end].trim();
        pos = tag_end + 1;
        if inner.is_empty() || inner.starts_with('!') || inner.starts_with('?') {
            continue;
        }

        let is_closing = inner.starts_with('/');
        let name_slice = if is_closing { &inner[1..] } else { inner };
        let name_end = name_slice
            .find(|c: char| c.is_ascii_whitespace() || c == '/')
            .unwrap_or(name_slice.len());
        let tag_name = &name_slice[..name_end];
        let attrs = &name_slice[name_end..];

        if tag_name.eq_ignore_ascii_case("DL") {
            if is_closing {
                folder_stack.pop();
                pending_folder = None;
                last_url = None;
            } else {
                let f = pending_folder.take();
                if folder_stack.len() < MAX_FOLDER_DEPTH {
                    folder_stack.push(f);
                } else {
                    // Track depth with None so matching </DL> pops symmetrically without growing strings.
                    folder_stack.push(None);
                }
            }
            continue;
        }

        if is_closing {
            continue;
        }

        if tag_name.eq_ignore_ascii_case("H3") {
            let (content, next_pos) = read_until_closing_tag(text, pos, "H3");
            pos = next_pos;
            let name = sanitize_header_field(&decode_html_entities(content));
            if !name.is_empty() {
                let comp = native::component(&name);
                pending_folder = Some(truncate_utf8(&comp, 128).to_string());
            }
            last_url = None;
            continue;
        }

        if tag_name.eq_ignore_ascii_case("A") {
            let (content, next_pos) = read_until_closing_tag(text, pos, "A");
            pos = next_pos;
            if let Some(href_raw) = extract_html_attr(attrs, "HREF") {
                let href = decode_html_entities(&href_raw);
                let title_decoded = sanitize_header_field(&decode_html_entities(content));
                let (title, title_is_fallback) = if title_decoded.is_empty() {
                    (sanitize_header_field(&href), true)
                } else {
                    (title_decoded, false)
                };
                let saved_ns = extract_html_attr(attrs, "ADD_DATE")
                    .and_then(|v| v.trim().parse::<i64>().ok())
                    .and_then(unix_secs_or_millis_to_ns);
                let tags = extract_html_attr(attrs, "TAGS")
                    .map(|v| sanitize_header_field(&decode_html_entities(&v)))
                    .unwrap_or_default();
                let folder = join_folder_stack(&folder_stack);
                last_url = insert_bookmark(
                    entries,
                    &href,
                    BookmarkEntry {
                        title,
                        title_is_fallback,
                        folder,
                        tags,
                        note: String::new(),
                        saved_ns,
                        source_label: "Netscape Bookmarks",
                    },
                );
            }
            continue;
        }

        if tag_name.eq_ignore_ascii_case("DD") {
            let (content, next_pos) = read_dd_text(text, pos);
            pos = next_pos;
            if let Some(ref url) = last_url {
                let decoded = decode_html_entities(content);
                let desc: String = decoded
                    .lines()
                    .map(|l| l.trim())
                    .filter(|l| !l.is_empty())
                    .collect::<Vec<_>>()
                    .join("\n");
                if !desc.is_empty()
                    && let Some(entry) = entries.get_mut(url)
                {
                    let already_present = entry.note == desc || entry.note.contains(&desc);
                    if !already_present && entry.note.len() < MAX_ITEM_BYTES {
                        if !entry.note.is_empty() {
                            entry.note.push('\n');
                        }
                        let rem = MAX_ITEM_BYTES.saturating_sub(entry.note.len());
                        entry.note.push_str(truncate_utf8(&desc, rem));
                    }
                }
            }
        }
    }
}

/// Read text from `pos` until the matching `</tag>` (case-insensitive) or the next `<DT`/`<DL`/`</DL`.
fn read_until_closing_tag<'a>(text: &'a str, pos: usize, tag: &str) -> (&'a str, usize) {
    let bytes = text.as_bytes();
    let mut i = pos;
    while i < bytes.len() {
        let Some(rel_lt) = bytes[i..].iter().position(|&b| b == b'<') else {
            return (&text[pos..], bytes.len());
        };
        let lt = i + rel_lt;
        let Some(gt) = find_tag_end(bytes, lt) else {
            return (&text[pos..lt], bytes.len());
        };
        let inner = text[lt + 1..gt].trim();
        if let Some(rest) = inner.strip_prefix('/') {
            let end_name = rest
                .find(|c: char| c.is_ascii_whitespace())
                .unwrap_or(rest.len());
            if rest[..end_name].eq_ignore_ascii_case(tag) {
                return (&text[pos..lt], gt + 1);
            }
        } else {
            let end_name = inner
                .find(|c: char| c.is_ascii_whitespace() || c == '/')
                .unwrap_or(inner.len());
            let next_tag = &inner[..end_name];
            if next_tag.eq_ignore_ascii_case("DT") || next_tag.eq_ignore_ascii_case("DL") {
                return (&text[pos..lt], lt);
            }
        }
        i = gt + 1;
    }
    (&text[pos..], bytes.len())
}

/// Read a Netscape `<DD>` description (may span multiple lines) until `</DD>` or the next structural tag.
fn read_dd_text(text: &str, pos: usize) -> (&str, usize) {
    let bytes = text.as_bytes();
    let mut i = pos;
    while i < bytes.len() {
        let Some(rel_lt) = bytes[i..].iter().position(|&b| b == b'<') else {
            return (&text[pos..], bytes.len());
        };
        let lt = i + rel_lt;
        let Some(gt) = find_tag_end(bytes, lt) else {
            return (&text[pos..lt], bytes.len());
        };
        let inner = text[lt + 1..gt].trim();
        let is_closing = inner.starts_with('/');
        let name_slice = if is_closing { &inner[1..] } else { inner };
        let name_end = name_slice
            .find(|c: char| c.is_ascii_whitespace() || c == '/')
            .unwrap_or(name_slice.len());
        let name = &name_slice[..name_end];
        if is_closing && name.eq_ignore_ascii_case("DD") {
            return (&text[pos..lt], gt + 1);
        }
        if name.eq_ignore_ascii_case("DT")
            || name.eq_ignore_ascii_case("DL")
            || name.eq_ignore_ascii_case("H3")
            || name.eq_ignore_ascii_case("A")
            || name.eq_ignore_ascii_case("DD")
        {
            return (&text[pos..lt], lt);
        }
        i = gt + 1;
    }
    (&text[pos..], bytes.len())
}

fn extract_html_attr(attrs: &str, name_upper: &str) -> Option<String> {
    let bytes = attrs.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let key_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'>'
        {
            i += 1;
        }
        let key = &attrs[key_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1; // skip '='
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let value = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            i += 1;
            let val_start = i;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            let val = &attrs[val_start..i];
            if i < bytes.len() {
                i += 1;
            }
            val
        } else {
            let val_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            &attrs[val_start..i]
        };
        if key.eq_ignore_ascii_case(name_upper) {
            return Some(value.to_string());
        }
    }
    None
}

fn decode_html_entities(s: &str) -> String {
    // Single-pass HTML entity decoder (never double-unescapes `&amp;lt;`).
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        let Some(semi) = after.find(';').filter(|&p| p <= 12) else {
            out.push('&');
            rest = after;
            continue;
        };
        let entity = &after[..semi];
        let decoded = match entity {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some(' '),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => {
                entity[1..].parse::<u32>().ok().and_then(char::from_u32)
            }
            _ => None,
        };
        if let Some(ch) = decoded {
            out.push(ch);
            rest = &after[semi + 1..];
        } else {
            out.push('&');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// Stream RFC 4180 CSV rows (handling quoted newlines and doubled `""` escapes).
fn parse_bookmark_csv(
    text: &str,
    format: BookmarkFormat,
    entries: &mut BTreeMap<String, BookmarkEntry>,
) {
    let mut rows = CsvRows::new(text);
    let Some(header) = rows.next() else {
        return;
    };
    let cols: Vec<String> = header
        .into_iter()
        .map(|h| h.trim().to_ascii_lowercase())
        .collect();
    let idx_of = |names: &[&str]| names.iter().find_map(|n| cols.iter().position(|c| c == n));
    let Some(url_idx) = idx_of(&["url"]) else {
        return;
    };
    let title_idx = idx_of(&["title"]);
    let folder_idx = idx_of(&["folder", "collection"]);
    let tags_idx = idx_of(&["tags"]);
    let note_idx = idx_of(&["note", "notes"]);
    let excerpt_idx = idx_of(&["excerpt", "selection", "description"]);
    let highlights_idx = idx_of(&["highlights"]);
    let date_idx = idx_of(&["created", "time_added", "timestamp", "date"]);

    let source_label = format.display_name();

    for row in rows {
        let get = |idx: Option<usize>| {
            idx.and_then(|i| row.get(i))
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
        };
        let Some(raw_url) = get(Some(url_idx)) else {
            continue;
        };
        let (title, title_is_fallback) = match get(title_idx)
            .map(sanitize_header_field)
            .filter(|s| !s.is_empty())
        {
            Some(t) => (t, false),
            None => (sanitize_header_field(raw_url), true),
        };
        let folder = get(folder_idx)
            .map(|f| {
                let parts: Vec<String> = f
                    .split('/')
                    .take(MAX_FOLDER_DEPTH)
                    .map(|p| truncate_utf8(&native::component(p), 128).to_string())
                    .filter(|s| s != "Untitled")
                    .collect();
                truncate_utf8(&parts.join("/"), MAX_FOLDER_PATH_BYTES).to_string()
            })
            .unwrap_or_default();
        let tags = get(tags_idx)
            .map(|t| sanitize_header_field(&t.replace('|', ", ")))
            .unwrap_or_default();

        let mut note_parts = Vec::new();
        if let Some(ex) = get(excerpt_idx) {
            note_parts.push(ex.to_string());
        }
        if let Some(n) = get(note_idx) {
            note_parts.push(format!("Note: {n}"));
        }
        if let Some(hl) = get(highlights_idx) {
            note_parts.push(format!("Highlights:\n{hl}"));
        }
        let note_joined = note_parts.join("\n\n");
        let note = truncate_utf8(&note_joined, MAX_ITEM_BYTES).to_string();

        let saved_ns = get(date_idx).and_then(|d| {
            d.parse::<i64>()
                .ok()
                .and_then(unix_secs_or_millis_to_ns)
                .or_else(|| parse_iso_timestamp_ns(d))
        });

        insert_bookmark(
            entries,
            raw_url,
            BookmarkEntry {
                title,
                title_is_fallback,
                folder,
                tags,
                note,
                saved_ns,
                source_label,
            },
        );
    }
}

fn parse_csv_row(line: &str) -> Vec<String> {
    CsvRows::new(line).next().unwrap_or_default()
}

pub(crate) struct CsvRows<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> CsvRows<'a> {
    pub(crate) fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
        }
    }
}

impl Iterator for CsvRows<'_> {
    type Item = Vec<String>;

    fn next(&mut self) -> Option<Self::Item> {
        const MAX_CSV_COLS: usize = 512;
        if self.pos >= self.bytes.len() {
            return None;
        }
        let mut row = Vec::new();
        let mut field = Vec::new();
        let mut in_quotes = false;

        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if in_quotes {
                if b == b'"' {
                    if self.pos < self.bytes.len() && self.bytes[self.pos] == b'"' {
                        if row.len() < MAX_CSV_COLS {
                            field.push(b'"');
                        }
                        self.pos += 1;
                    } else {
                        in_quotes = false;
                    }
                } else if row.len() < MAX_CSV_COLS {
                    field.push(b);
                }
            } else {
                match b {
                    b'"' if field.is_empty() => in_quotes = true,
                    b',' => {
                        if row.len() < MAX_CSV_COLS {
                            row.push(String::from_utf8_lossy(&field).into_owned());
                        }
                        field.clear();
                    }
                    b'\r' => {
                        if self.pos < self.bytes.len() && self.bytes[self.pos] == b'\n' {
                            self.pos += 1;
                        }
                        break;
                    }
                    b'\n' => break,
                    _ => {
                        if row.len() < MAX_CSV_COLS {
                            field.push(b);
                        }
                    }
                }
            }
        }
        if row.len() < MAX_CSV_COLS {
            row.push(String::from_utf8_lossy(&field).into_owned());
        }
        if row.len() == 1 && row[0].is_empty() && self.pos >= self.bytes.len() {
            return None;
        }
        Some(row)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn netscape_html_multiline_quoted_gt_unpaired_dl_and_entity_decoding() {
        let html = r#"<!DOCTYPE NETSCAPE-Bookmark-file-1>
<DL><p>
  <DT><H3>Work</H3><DL><DT><A
    HREF="https://example.org/a?x=1&amp;y=2"
    TITLE="a > b"
    ADD_DATE="1736899200"
    TAGS="rust,sqlite">Rust &amp;lt;3&gt; Guide</A>
    <DD>Line one of description
    line two of description
    <DL><DT><A HREF="https://example.org/nested">Nested Under Unpaired DL</A></DL>
    <DT><A HREF="https://example.org/sibling">Still In Work</A>
  </DL>
  <DT><A HREF="https://example.org/a?x=1&amp;y=2"></A>
  <DD>Line one of description
  line two of description
</DL>"#;
        let mut entries = BTreeMap::new();
        parse_netscape_html(html, &mut entries);
        assert_eq!(entries.len(), 3);

        let a = entries.get("https://example.org/a?x=1&y=2").unwrap();
        // Single-pass decoding: `&amp;lt;` -> `&lt;`, NOT `<`.
        assert_eq!(a.title, "Rust &lt;3> Guide");
        assert_eq!(a.folder, "Work");
        assert_eq!(a.tags, "rust,sqlite");
        assert!(a.note.contains("Line one of description"));
        assert!(a.note.contains("line two of description"));
        assert_eq!(
            a.note.matches("Line one of description").count(),
            1,
            "duplicate <DD> must not append twice"
        );

        let sibling = entries.get("https://example.org/sibling").unwrap();
        assert_eq!(
            sibling.folder, "Work",
            "unpaired inner <DL></DL> must not pop parent folder"
        );
    }

    #[test]
    fn generic_csv_columns_and_duplicate_title_upgrade() {
        let tmp = tempfile::tempdir().unwrap();
        let csv_path = tmp.path().join("custom.csv");
        fs::write(
            &csv_path,
            "url,title,collection,notes,description,date\n\
             https://example.org/doc,,Engineering/Search,\"Line 1\nLine 2\",\"BM25 primer\",2025-02-01T12:00:00Z\n\
             https://example.org/doc,\"Proper Title\",Engineering/Search,,,2025-02-01T12:00:00Z\n",
        )
        .unwrap();

        assert!(is_bookmark_export_root(&csv_path));
        let inv = load_inventory(&csv_path, "browser://root".into()).unwrap();
        let texts = inv.text_values();
        assert_eq!(texts.len(), 1);
        let text = texts[0];
        assert!(text.contains("Title: Proper Title"), "{text}");
        assert!(text.contains("Folder: Engineering/Search"), "{text}");
        assert!(text.contains("BM25 primer"), "{text}");
        assert!(text.contains("Line 2"), "{text}");
    }
}
