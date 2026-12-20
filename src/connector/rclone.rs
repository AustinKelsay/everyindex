//! Local `rclone` Connector for Google Drive and external cloud Sources (ADR 0009).
//!
//! Wraps a local `rclone` binary (`EIDX_RCLONE_BIN`, default `rclone`) so all cloud
//! credentials and transfers stay 100% on-host. Uses `rclone lsjson --recursive --files-only --hash`
//! for enumeration, streams single items into an auto-cleaned `TempDir` (`MaterializedItem`)
//! only while running local Interpreters or `peek` (ADR 0002). Strictly read-only: it never
//! modifies the remote (`rclone copyto` only streams one Item into a local `TempDir`).

use crate::connector::{
    Connector, ConnectorError, ItemMediaKind, LocalFolderConnector, MaterializedItem, ScannedItem,
    SourceKind,
};
use crate::subprocess::{
    RCLONE_COPY_TIMEOUT, RCLONE_LIST_TIMEOUT, run_command_with_timeout,
    run_command_with_timeout_and_dir_cap,
};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tempfile::TempDir;

pub const RCLONE_SCHEME: &str = "rclone://";

/// Default maximum remote file size materialized into `/tmp` by `rclone copyto` (512 MiB).
pub const DEFAULT_MAX_RCLONE_MATERIALIZE_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct RcloneConnector {
    root: String,
    binary: PathBuf,
    max_materialize_bytes: u64,
    excludes: Vec<String>,
    known_sizes: Arc<Mutex<HashMap<String, u64>>>,
}

#[derive(Debug, Deserialize)]
struct RcloneLsEntry {
    #[serde(rename = "Path")]
    path: String,
    #[serde(rename = "Size", default)]
    size: i64,
    #[serde(rename = "MimeType", default)]
    mime_type: String,
    #[serde(rename = "ModTime", default)]
    mod_time: String,
    #[serde(rename = "IsDir", default)]
    is_dir: bool,
    #[serde(rename = "Hashes", default)]
    hashes: HashMap<String, String>,
}

impl RcloneConnector {
    pub fn new(root: impl Into<String>) -> Self {
        let max_materialize_bytes = std::env::var("EIDX_RCLONE_MAX_BYTES")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(DEFAULT_MAX_RCLONE_MATERIALIZE_BYTES);
        Self {
            root: root.into(),
            binary: Self::default_binary(),
            max_materialize_bytes,
            excludes: Vec::new(),
            known_sizes: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn with_excludes(mut self, excludes: Vec<String>) -> Self {
        self.excludes = excludes;
        self
    }

    pub fn with_binary(mut self, binary: impl Into<PathBuf>) -> Self {
        self.binary = binary.into();
        self
    }

    pub fn with_max_materialize_bytes(mut self, max_bytes: u64) -> Self {
        self.max_materialize_bytes = max_bytes;
        self
    }

    pub fn default_binary() -> PathBuf {
        std::env::var_os("EIDX_RCLONE_BIN")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("rclone"))
    }

    /// Normalize an Owner-supplied rclone root (either `gdrive:Documents` or `rclone://gdrive/Documents`)
    /// into canonical `<remote>:<subpath>` form (e.g. `gdrive:Documents` or `gdrive:`).
    pub fn normalize_root(raw: &str) -> Result<String, ConnectorError> {
        let trimmed = raw.trim();
        let (remote, subpath) = if let Some(rest) = trimmed.strip_prefix(RCLONE_SCHEME) {
            let mut parts = rest.splitn(2, '/');
            let remote = parts.next().unwrap_or("").trim();
            let sub = parts.next().unwrap_or("");
            (remote, sub)
        } else if let Some((remote, sub)) = trimmed.split_once(':') {
            (remote.trim(), sub)
        } else {
            return Err(ConnectorError::InvalidRoot(format!(
                "rclone root '{raw}' must be in '<remote>:<path>' or 'rclone://<remote>/<path>' form"
            )));
        };

        if remote.is_empty()
            || remote.contains('/')
            || remote.contains('\\')
            || remote.contains(char::is_whitespace)
        {
            return Err(ConnectorError::InvalidRoot(format!(
                "invalid rclone remote name '{remote}' in '{raw}'"
            )));
        }

        let normalized_sub = subpath.replace('\\', "/");
        let mut clean_segments = Vec::new();
        for seg in normalized_sub.split('/') {
            if seg.is_empty() || seg == "." {
                continue;
            }
            if seg == ".." {
                return Err(ConnectorError::InvalidRoot(format!(
                    "rclone root '{raw}' must not contain '..' path traversal"
                )));
            }
            clean_segments.push(seg);
        }

        if clean_segments.is_empty() {
            Ok(format!("{remote}:"))
        } else {
            Ok(format!("{remote}:{}", clean_segments.join("/")))
        }
    }

    /// Split a normalized `<remote>:<subpath>` root into `(remote, subpath)`.
    pub fn split_remote_root(root: &str) -> Option<(&str, &str)> {
        let (remote, sub) = root.split_once(':')?;
        if remote.is_empty() {
            return None;
        }
        Some((remote, sub.trim_matches('/')))
    }

    /// Parse `rclone://<remote>/<full_path>` into `(remote, full_path)`.
    pub fn parse_locator(locator: &str) -> Option<(&str, &str)> {
        let rest = locator.strip_prefix(RCLONE_SCHEME)?;
        let (remote, rel) = rest.split_once('/')?;
        let rel = rel.trim_start_matches('/');
        if remote.is_empty() || rel.is_empty() {
            return None;
        }
        Some((remote, rel))
    }

    /// Convert `rclone://<remote>/<full_path>` into `<remote>:<full_path>`.
    pub fn locator_to_remote_spec(locator: &str) -> Result<String, ConnectorError> {
        let Some((remote, rel)) = Self::parse_locator(locator) else {
            return Err(ConnectorError::InvalidLocator(format!(
                "expected rclone://<remote>/<path>, got '{locator}'"
            )));
        };
        if rel.split('/').any(|seg| seg == "..") {
            return Err(ConnectorError::InvalidLocator(format!(
                "rclone locator '{locator}' must not contain '..'"
            )));
        }
        Ok(format!("{remote}:{rel}"))
    }

    /// Format `(remote, full_remote_path)` as `rclone://<remote>/<full_remote_path>`.
    pub fn format_locator(remote: &str, full_remote_path: &str) -> String {
        let clean = full_remote_path.trim_start_matches('/');
        format!("{RCLONE_SCHEME}{remote}/{clean}")
    }

    /// Derive a friendly default Source name for an rclone root (e.g. `gdrive:Documents` -> `gdrive-Documents` or `gdrive`).
    pub fn default_source_name(root: &str) -> String {
        let Some((remote, sub)) = Self::split_remote_root(root) else {
            return "rclone".to_string();
        };
        if sub.is_empty() {
            remote.to_string()
        } else {
            let leaf = sub.rsplit('/').next().unwrap_or(sub);
            format!("{remote}-{leaf}")
        }
    }

    fn run_rclone(
        &self,
        args: &[&str],
        timeout: Duration,
    ) -> Result<std::process::Output, ConnectorError> {
        let mut cmd = Command::new(&self.binary);
        cmd.args(args);
        run_command_with_timeout(&mut cmd, timeout).map_err(|err| ConnectorError::CommandFailed {
            command: format!("{} {}", self.binary.display(), args.join(" ")),
            message: err.with_missing_hint("install rclone with `brew install rclone`"),
        })
    }

    fn lsjson_single(&self, remote_spec: &str) -> Result<Option<RcloneLsEntry>, ConnectorError> {
        let output = self.run_rclone(&["lsjson", "--hash", remote_spec], RCLONE_LIST_TIMEOUT)?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let lower = stderr.to_ascii_lowercase();
            // rclone uses exit code 3 (or 4) / "not found" / "doesn't exist" for missing paths.
            if output.status.code() == Some(3)
                || output.status.code() == Some(4)
                || lower.contains("not found")
                || lower.contains("doesn't exist")
                || lower.contains("no such file")
            {
                return Ok(None);
            }
            return Err(ConnectorError::CommandFailed {
                command: format!("{} lsjson --hash {remote_spec}", self.binary.display()),
                message: stderr.trim().to_string(),
            });
        }
        let entries: Vec<RcloneLsEntry> =
            serde_json::from_slice(&output.stdout).map_err(|err| {
                ConnectorError::CommandFailed {
                    command: format!("{} lsjson --hash {remote_spec}", self.binary.display()),
                    message: format!("failed to parse lsjson output: {err}"),
                }
            })?;
        Ok(entries.into_iter().find(|e| !e.is_dir))
    }
}

impl Connector for RcloneConnector {
    fn kind(&self) -> SourceKind {
        SourceKind::Rclone
    }

    fn scan(&self) -> Result<Vec<ScannedItem>, ConnectorError> {
        let normalized_root = Self::normalize_root(&self.root)?;
        let (remote, base_subpath) = Self::split_remote_root(&normalized_root)
            .ok_or_else(|| ConnectorError::InvalidRoot(normalized_root.clone()))?;

        let output = self.run_rclone(
            &[
                "lsjson",
                "--recursive",
                "--files-only",
                "--hash",
                &normalized_root,
            ],
            RCLONE_LIST_TIMEOUT,
        )?;
        if !output.status.success() {
            return Err(ConnectorError::CommandFailed {
                command: format!(
                    "{} lsjson --recursive --files-only --hash {normalized_root}",
                    self.binary.display()
                ),
                message: String::from_utf8_lossy(&output.stderr).trim().to_string(),
            });
        }

        let entries: Vec<RcloneLsEntry> =
            serde_json::from_slice(&output.stdout).map_err(|err| {
                ConnectorError::CommandFailed {
                    command: format!(
                        "{} lsjson --recursive --files-only --hash {normalized_root}",
                        self.binary.display()
                    ),
                    message: format!("failed to parse lsjson output: {err}"),
                }
            })?;

        let matcher = crate::connector::IgnoreMatcher::new(&self.excludes);
        let mut items = Vec::new();
        for entry in entries {
            if entry.is_dir {
                continue;
            }
            let raw_rel = entry.path.replace('\\', "/");
            let mut norm_parts = Vec::new();
            let mut has_traversal = false;
            for part in raw_rel.split('/') {
                if part.is_empty() || part == "." {
                    continue;
                }
                if part == ".." {
                    has_traversal = true;
                    break;
                }
                norm_parts.push(part);
            }
            if has_traversal || norm_parts.is_empty() {
                continue;
            }
            let rel_path = norm_parts.join("/");
            // Unlike the local walkers, lsjson also lists hidden vault internals.
            if norm_parts.contains(&".obsidian") || matcher.is_ignored(&rel_path, false) {
                continue;
            }
            let rel_path_obj = Path::new(&rel_path);
            if crate::connector::DocumentFormat::from_path(rel_path_obj)
                == Some(crate::connector::DocumentFormat::Keynote)
                && crate::connector::is_non_keynote_key_mime(&entry.mime_type)
            {
                continue;
            }
            let media_kind = LocalFolderConnector::classify_extension(rel_path_obj)
                .or_else(|| classify_mime_type(&entry.mime_type));
            let Some(media_kind) = media_kind else {
                continue;
            };
            let document_format = crate::connector::DocumentFormat::from_path(rel_path_obj)
                .or_else(|| {
                    (!crate::connector::is_explicit_plain_text_extension(rel_path_obj))
                        .then(|| crate::connector::DocumentFormat::from_mime(&entry.mime_type))
                        .flatten()
                });

            let full_remote_path = if base_subpath.is_empty() {
                rel_path.clone()
            } else {
                format!("{base_subpath}/{rel_path}")
            };
            let locator = Self::format_locator(remote, &full_remote_path);
            let size_bytes = u64::try_from(entry.size).unwrap_or(0);
            let modified_ns = parse_rfc3339_ns(&entry.mod_time).unwrap_or(0);
            let content_hash_hint = entry
                .hashes
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("sha256"))
                .map(|(_, v)| v.to_ascii_lowercase())
                .filter(|v| !v.is_empty());

            items.push(ScannedItem {
                locator,
                relative_path: rel_path,
                media_kind,
                size_bytes,
                modified_ns,
                cloud_only: false,
                metadata_note: None,
                content_hash_hint,
                still_preview: false,
                document_format,
            });
        }

        if let Ok(mut sizes) = self.known_sizes.lock() {
            sizes.clear();
            for item in &items {
                sizes.insert(item.locator.clone(), item.size_bytes);
            }
        }

        items.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        Ok(items)
    }

    fn materialize(&self, locator: &str) -> Result<MaterializedItem, ConnectorError> {
        let remote_spec = Self::locator_to_remote_spec(locator)?;
        if self.max_materialize_bytes > 0 {
            let cached_size = self
                .known_sizes
                .lock()
                .ok()
                .and_then(|sizes| sizes.get(locator).copied());
            let known_size = match cached_size {
                Some(size) if size > 0 => Some(size),
                _ => match self.lsjson_single(&remote_spec)? {
                    Some(entry) => {
                        let size = u64::try_from(entry.size).ok().filter(|&s| s > 0);
                        if let Some(s) = size
                            && let Ok(mut sizes) = self.known_sizes.lock()
                        {
                            sizes.insert(locator.to_string(), s);
                        }
                        size
                    }
                    None => return Err(ConnectorError::SourceMissing(locator.to_string())),
                },
            };
            if let Some(size) = known_size
                && size > self.max_materialize_bytes
            {
                return Err(ConnectorError::CommandFailed {
                    command: format!("{} copyto {remote_spec}", self.binary.display()),
                    message: format!(
                        "refusing to materialize '{locator}': remote size ({size} bytes) exceeds limit ({} bytes; override via EIDX_RCLONE_MAX_BYTES)",
                        self.max_materialize_bytes
                    ),
                });
            }
        }

        let temp_dir = TempDir::new()?;
        let file_name = Self::parse_locator(locator)
            .and_then(|(_, rel)| rel.rsplit('/').next())
            .filter(|n| !n.is_empty() && *n != "." && *n != "..")
            .unwrap_or("item.bin");
        let temp_file = temp_dir.path().join(file_name);
        let temp_str = temp_file.to_string_lossy();

        let dir_cap = (self.max_materialize_bytes > 0)
            .then_some((temp_dir.path(), self.max_materialize_bytes));
        let mut cmd = Command::new(&self.binary);
        cmd.args(["copyto", &remote_spec, temp_str.as_ref()]);
        let output = run_command_with_timeout_and_dir_cap(&mut cmd, RCLONE_COPY_TIMEOUT, dir_cap)
            .map_err(|err| ConnectorError::CommandFailed {
            command: format!("{} copyto {remote_spec} {temp_str}", self.binary.display()),
            message: err.to_string(),
        })?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let lower = stderr.to_ascii_lowercase();
            if output.status.code() == Some(3)
                || lower.contains("not found")
                || lower.contains("doesn't exist")
            {
                return Err(ConnectorError::SourceMissing(locator.to_string()));
            }
            return Err(ConnectorError::CommandFailed {
                command: format!("{} copyto {remote_spec} {temp_str}", self.binary.display()),
                message: stderr.trim().to_string(),
            });
        }

        // Fail-closed final validation: the materialized file must exist, be a regular file,
        // and stay within the byte cap.
        let meta = std::fs::metadata(&temp_file).map_err(|err| ConnectorError::CommandFailed {
            command: format!("{} copyto {remote_spec} {temp_str}", self.binary.display()),
            message: if err.kind() == std::io::ErrorKind::NotFound && self.max_materialize_bytes > 0
            {
                format!(
                    "refusing to materialize '{locator}': remote transfer produced no file (may exceed limit of {} bytes; override via EIDX_RCLONE_MAX_BYTES)",
                    self.max_materialize_bytes
                )
            } else {
                format!("failed to validate materialized file '{locator}': {err}")
            },
        })?;
        if !meta.is_file() {
            return Err(ConnectorError::CommandFailed {
                command: format!("{} copyto {remote_spec} {temp_str}", self.binary.display()),
                message: format!("materialized path for '{locator}' is not a regular file"),
            });
        }
        if self.max_materialize_bytes > 0 && meta.len() > self.max_materialize_bytes {
            return Err(ConnectorError::CommandFailed {
                command: format!("{} copyto {remote_spec} {temp_str}", self.binary.display()),
                message: format!(
                    "refusing to materialize '{locator}': downloaded file ({} bytes) exceeds limit ({} bytes; override via EIDX_RCLONE_MAX_BYTES)",
                    meta.len(),
                    self.max_materialize_bytes
                ),
            });
        }

        Ok(MaterializedItem::temporary(temp_file, temp_dir))
    }
}

fn classify_mime_type(mime: &str) -> Option<ItemMediaKind> {
    let lower = mime.trim().to_ascii_lowercase();
    if lower == "application/pdf" {
        Some(ItemMediaKind::Pdf)
    } else if lower.starts_with("text/")
        || lower == "application/json"
        || crate::connector::DocumentFormat::from_mime(&lower).is_some()
    {
        Some(ItemMediaKind::Text)
    } else if lower.starts_with("image/") {
        Some(ItemMediaKind::Image)
    } else if lower.starts_with("video/") {
        Some(ItemMediaKind::Video)
    } else if lower.starts_with("audio/") {
        Some(ItemMediaKind::Audio)
    } else {
        None
    }
}

/// Parse an RFC3339 timestamp (e.g. `2026-04-12T18:30:45.123456789Z` or `+02:00`) into Unix nanoseconds.
pub fn parse_rfc3339_ns(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.len() < 20 || !s.is_ascii() {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || (bytes[10] != b'T' && bytes[10] != b't' && bytes[10] != b' ')
    {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    if bytes[13] != b':' || bytes[16] != b':' {
        return None;
    }
    let hour: i64 = s[11..13].parse().ok()?;
    let minute: i64 = s[14..16].parse().ok()?;
    let second: i64 = s[17..19].parse().ok()?;
    if !(0..=23).contains(&hour) || !(0..=59).contains(&minute) || !(0..=60).contains(&second) {
        return None;
    }

    let rest = &s[19..];
    let (frac_ns, tz_part) = if let Some(after_dot) = rest.strip_prefix('.') {
        let digits_end = after_dot
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(after_dot.len());
        let frac_str = &after_dot[..digits_end];
        let mut ns: i64 = 0;
        let mut scale: i64 = 100_000_000;
        for ch in frac_str.chars().take(9) {
            let d = ch.to_digit(10)? as i64;
            ns += d * scale;
            scale /= 10;
        }
        (ns, &after_dot[digits_end..])
    } else {
        (0, rest)
    };

    let tz_offset_secs: i64 = if tz_part.eq_ignore_ascii_case("Z") || tz_part.is_empty() {
        0
    } else if tz_part.len() == 6
        && (tz_part.starts_with('+') || tz_part.starts_with('-'))
        && tz_part.as_bytes()[3] == b':'
    {
        let sign: i64 = if tz_part.starts_with('-') { -1 } else { 1 };
        let tz_h: i64 = tz_part[1..3].parse().ok()?;
        let tz_m: i64 = tz_part[4..6].parse().ok()?;
        if !(0..=23).contains(&tz_h) || !(0..=59).contains(&tz_m) {
            return None;
        }
        sign * (tz_h * 3600 + tz_m * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day)?;
    let total_secs = days
        .checked_mul(86_400)?
        .checked_add(hour * 3600 + minute * 60 + second)?
        .checked_sub(tz_offset_secs)?;
    total_secs.checked_mul(1_000_000_000)?.checked_add(frac_ns)
}

/// Howard Hinnant's civil-from-days inverse: days since 1970-01-01.
fn days_from_civil(year: i64, month: u32, day: u32) -> Option<i64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let m = month as i64;
    let d = day as i64;
    let y = year - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_rfc3339_handles_utc_and_offsets() {
        assert_eq!(parse_rfc3339_ns("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_ns("1970-01-01T00:00:01.5Z"),
            Some(1_500_000_000)
        );
        assert_eq!(parse_rfc3339_ns("1970-01-01T01:00:00+01:00"), Some(0));
    }

    #[test]
    fn normalize_root_and_locator_round_trip() {
        assert_eq!(
            RcloneConnector::normalize_root("gdrive:Documents/").unwrap(),
            "gdrive:Documents"
        );
        assert_eq!(
            RcloneConnector::normalize_root("gdrive:").unwrap(),
            "gdrive:"
        );
        assert_eq!(
            RcloneConnector::normalize_root("rclone://gdrive/Documents/").unwrap(),
            "gdrive:Documents"
        );
        assert_eq!(
            RcloneConnector::locator_to_remote_spec("rclone://gdrive/Documents/a.md").unwrap(),
            "gdrive:Documents/a.md"
        );
    }
}
