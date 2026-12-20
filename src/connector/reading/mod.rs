//! Read-only reading highlights (Apple Books, Kindle `My Clippings.txt`) and
//! portable bookmark exports (Netscape HTML, Raindrop CSV, Pocket CSV, Instapaper CSV)
//! (ADR 0037).

mod apple_books;
mod bookmarks;
mod kindle;

pub(crate) use bookmarks::CsvRows;

use super::{ConnectorError, IcloudDriveConnector, native::Inventory};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// Maximum bytes read from any single highlight/bookmark export or SQLite file (64 MiB).
pub(crate) const MAX_READING_FILE_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum highlight or bookmark Items emitted per Source scan.
pub(crate) const MAX_READING_ITEMS: usize = 100_000;
/// Maximum bytes per single rendered highlight/bookmark Item (256 KiB).
pub(crate) const MAX_ITEM_BYTES: usize = 256 * 1024;
/// Maximum directory entries inspected per directory level.
pub(crate) const MAX_DIR_ENTRIES: usize = 10_000;
/// Maximum subdirectories traversed per directory level.
pub(crate) const MAX_SUBDIRS: usize = 128;
/// Maximum bytes for a single rendered metadata header field (Book, Author, Title, Tags, etc.).
pub(crate) const MAX_HEADER_FIELD_BYTES: usize = 512;
/// Maximum canonical URL length accepted for bookmarks.
pub(crate) const MAX_URL_BYTES: usize = 4096;
/// Maximum Netscape HTML nested folder stack depth.
pub(crate) const MAX_FOLDER_DEPTH: usize = 32;
/// Maximum rendered folder path length in bytes.
pub(crate) const MAX_FOLDER_PATH_BYTES: usize = 512;
/// Earliest valid Unix timestamp in nanoseconds (1970-01-01T00:00:00Z + 1ns).
pub(crate) const MIN_VALID_UNIX_NS: i64 = 1;
/// Latest valid Unix timestamp in nanoseconds (2200-01-01T00:00:00Z).
pub(crate) const MAX_VALID_UNIX_NS: i64 = 7_258_118_400_000_000_000;

/// Supported reading-highlight platforms (stored under `SourceKind::AppleNotes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReadingPlatform {
    AppleBooks,
    Kindle,
}

impl ReadingPlatform {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::AppleBooks => "apple-books",
            Self::Kindle => "kindle",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::AppleBooks => "Apple Books",
            Self::Kindle => "Kindle",
        }
    }
}

/// Supported portable bookmark export formats (stored under `SourceKind::Browser`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BookmarkFormat {
    NetscapeHtml,
    RaindropCsv,
    PocketCsv,
    InstapaperCsv,
    GenericCsv,
}

impl BookmarkFormat {
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::NetscapeHtml => "Netscape HTML",
            Self::RaindropCsv => "Raindrop",
            Self::PocketCsv => "Pocket",
            Self::InstapaperCsv => "Instapaper",
            Self::GenericCsv => "Bookmarks CSV",
        }
    }
}

/// Default macOS Apple Books container (`~/Library/Containers/com.apple.iBooksX/Data/Documents`).
pub fn default_apple_books_root() -> Option<PathBuf> {
    apple_books::default_root()
}

/// Sanitize a single-line header field by flattening whitespace and stripping control/bidi chars.
pub(crate) fn sanitize_field(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.chars() {
        if matches!(
            ch,
            '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{FEFF}'
        ) {
            continue;
        }
        if ch.is_control() || ch.is_whitespace() {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Sanitize a metadata header field and clamp it to `MAX_HEADER_FIELD_BYTES`.
pub(crate) fn sanitize_header_field(raw: &str) -> String {
    let clean = sanitize_field(raw);
    truncate_utf8(&clean, MAX_HEADER_FIELD_BYTES).to_string()
}

/// Append `text` formatted as Markdown blockquotes (`> ...`) without exceeding `max_bytes`.
pub(crate) fn push_blockquote_bounded(out: &mut String, text: &str, max_bytes: usize) {
    let mut written = 0usize;
    for (idx, line) in text.split('\n').enumerate() {
        let prefix = if idx == 0 { "> " } else { "\n> " };
        if written + prefix.len() >= max_bytes {
            break;
        }
        out.push_str(prefix);
        written += prefix.len();
        let clean_line = line.trim_end_matches('\r');
        let avail = max_bytes.saturating_sub(written);
        let chunk = truncate_utf8(clean_line, avail);
        out.push_str(chunk);
        written += chunk.len();
        if chunk.len() < clean_line.len() {
            break;
        }
    }
}

/// Deterministically list up to `MAX_DIR_ENTRIES` sorted paths in `dir`.
pub(crate) fn list_sorted_entries_bounded(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .take(MAX_DIR_ENTRIES)
        .flatten()
        .map(|e| e.path())
        .collect();
    paths.sort();
    paths
}

/// Deterministically list up to `MAX_SUBDIRS` non-symlink child directories in `dir`.
pub(crate) fn list_sorted_subdirs(dir: &Path) -> Vec<PathBuf> {
    list_sorted_entries_bounded(dir)
        .into_iter()
        .filter(|p| {
            fs::symlink_metadata(p).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
        })
        .take(MAX_SUBDIRS)
        .collect()
}

/// Truncate `s` to at most `max_bytes` on a UTF-8 char boundary.
pub(crate) fn truncate_utf8(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut idx = max_bytes;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    &s[..idx]
}

/// Return true if `path` is a non-symlink, non-dataless regular file.
pub(crate) fn is_local_regular_file(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| {
        !m.file_type().is_symlink()
            && m.is_file()
            && !IcloudDriveConnector::is_dataless_metadata(&m)
            && !IcloudDriveConnector::is_cloud_only_path(path)
    })
}

/// Read a bounded regular file without following symlinks or blocking on FIFOs/devices.
/// When `error_on_oversize` is true (e.g. an explicitly registered single-file root),
/// files exceeding `max_bytes` return `ConnectorError::Io(InvalidData)` instead of `Ok(None)`.
pub(crate) fn read_bounded_file(
    path: &Path,
    max_bytes: u64,
    error_on_oversize: bool,
) -> Result<Option<Vec<u8>>, ConnectorError> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(ConnectorError::Io(e)),
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Ok(None);
    }
    if IcloudDriveConnector::is_dataless_metadata(&meta)
        || IcloudDriveConnector::is_cloud_only_path(path)
    {
        return Ok(None);
    }
    if meta.len() > max_bytes {
        if error_on_oversize {
            return Err(ConnectorError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "export file '{}' exceeds the {} MiB safety limit",
                    path.display(),
                    max_bytes / (1024 * 1024)
                ),
            )));
        }
        return Ok(None);
    }
    let Some(file) = open_regular_readonly_opt(path)? else {
        return Ok(None);
    };
    let fmeta = file.metadata().map_err(ConnectorError::Io)?;
    if !fmeta.is_file() || IcloudDriveConnector::is_dataless_metadata(&fmeta) {
        return Ok(None);
    }
    if fmeta.len() > max_bytes {
        if error_on_oversize {
            return Err(ConnectorError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "export file '{}' exceeds the {} MiB safety limit",
                    path.display(),
                    max_bytes / (1024 * 1024)
                ),
            )));
        }
        return Ok(None);
    }
    let mut buf = Vec::new();
    file.take(max_bytes + 1)
        .read_to_end(&mut buf)
        .map_err(ConnectorError::Io)?;
    if buf.len() as u64 > max_bytes {
        if error_on_oversize {
            return Err(ConnectorError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "export file '{}' exceeds the {} MiB safety limit",
                    path.display(),
                    max_bytes / (1024 * 1024)
                ),
            )));
        }
        return Ok(None);
    }
    Ok(Some(buf))
}

/// Read a bounded prefix of a regular file (capped at `MAX_READING_FILE_BYTES`) for format sniffing.
pub(crate) fn read_file_prefix(path: &Path, max_bytes: u64) -> Option<Vec<u8>> {
    read_file_prefix_bounded(path, max_bytes, MAX_READING_FILE_BYTES)
}

/// Read a bounded prefix of a regular file whose total size does not exceed `max_file_bytes`.
pub(crate) fn read_file_prefix_bounded(
    path: &Path,
    max_bytes: u64,
    max_file_bytes: u64,
) -> Option<Vec<u8>> {
    if !is_local_regular_file(path) {
        return None;
    }
    let file = open_regular_readonly_opt(path).ok()??;
    let fmeta = file.metadata().ok()?;
    if !fmeta.is_file()
        || IcloudDriveConnector::is_dataless_metadata(&fmeta)
        || fmeta.len() > max_file_bytes
    {
        return None;
    }
    let mut buf = Vec::new();
    file.take(max_bytes).read_to_end(&mut buf).ok()?;
    Some(buf)
}

#[cfg(unix)]
pub(crate) fn open_regular_readonly_opt(path: &Path) -> Result<Option<File>, ConnectorError> {
    use std::os::unix::fs::OpenOptionsExt;
    match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => Ok(Some(f)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e)
            if matches!(
                e.raw_os_error(),
                Some(libc::ELOOP | libc::EISDIR | libc::ENXIO)
            ) =>
        {
            Ok(None)
        }
        Err(e) => Err(ConnectorError::Io(e)),
    }
}

#[cfg(not(unix))]
pub(crate) fn open_regular_readonly_opt(path: &Path) -> Result<Option<File>, ConnectorError> {
    match File::open(path) {
        Ok(f) => Ok(Some(f)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(ConnectorError::Io(e)),
    }
}

/// Check whether `root` is a supported reading highlights root (Apple Books or Kindle).
pub fn is_reading_root(root: &Path) -> bool {
    matches_reading_platform(ReadingPlatform::AppleBooks, root)
        || matches_reading_platform(ReadingPlatform::Kindle, root)
}

/// Check whether `root` matches a specific reading-highlight platform.
pub fn matches_reading_platform(platform: ReadingPlatform, root: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return false;
    };
    if meta.file_type().is_symlink() {
        return false;
    }
    match platform {
        ReadingPlatform::AppleBooks => apple_books::is_apple_books_root(root),
        ReadingPlatform::Kindle => kindle::is_kindle_root(root),
    }
}

/// Scan `root` as reading highlights (Apple Books and/or Kindle) into a `Notes` Inventory.
pub(in crate::connector) fn load_reading_inventory(
    root: &Path,
    prefix: String,
    include_text: bool,
) -> Result<Inventory, ConnectorError> {
    let meta = fs::symlink_metadata(root).map_err(ConnectorError::Io)?;
    if meta.file_type().is_symlink() {
        return Err(ConnectorError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "refusing to follow symlinked reading highlights root",
        )));
    }
    let mut inventory = Inventory::default();
    let mut count = 0usize;
    let mut detected = false;

    if apple_books::is_apple_books_root(root) {
        detected = true;
        if include_text {
            apple_books::scan_root(root, &prefix, &mut inventory, &mut count)?;
        }
    }
    if kindle::is_kindle_root(root) {
        detected = true;
        if include_text {
            kindle::scan_root(root, &prefix, &mut inventory, &mut count)?;
        }
    }

    if !detected {
        return Err(ConnectorError::Database(format!(
            "no Apple Notes database or supported reading highlights (Apple Books, Kindle) found at {}",
            root.display()
        )));
    }
    Ok(inventory)
}

/// Check whether `root` is a supported portable bookmark export (Netscape HTML, Raindrop/Pocket/Instapaper CSV).
pub fn is_bookmark_export_root(root: &Path) -> bool {
    bookmarks::is_bookmark_export_root(root)
}

/// Check whether `root` matches a specific portable bookmark export format.
pub fn matches_bookmark_format(format: BookmarkFormat, root: &Path) -> bool {
    bookmarks::matches_bookmark_format(format, root)
}

/// Scan `root` as portable bookmark exports into a `Browser` Inventory (`browser://<root>/<url_sha256>`).
pub(in crate::connector) fn load_bookmark_inventory(
    root: &Path,
    prefix: String,
) -> Result<Inventory, ConnectorError> {
    bookmarks::load_inventory(root, prefix)
}
