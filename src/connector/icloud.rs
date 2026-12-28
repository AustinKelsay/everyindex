//! Native macOS Apple iCloud Drive Connector (ADR 0009).
//!
//! Indexes materialized local iCloud Drive files normally while detecting evicted
//! cloud-only placeholders (`.<name>.icloud` stub files AND macOS `SF_DATALESS`
//! BSD file flag) via `lstat`/`symlink_metadata` so syncing NEVER triggers bulk
//! iCloud downloads (ADR 0002).

use crate::connector::protected::ProtectedPaths;
use crate::connector::{
    Connector, ConnectorError, EIDXIGNORE_FILE_NAME, IgnoreMatcher, LocalFolderConnector,
    MaterializedItem, ScanError, ScannedItem, SourceKind, has_valid_cachedir_tag,
};
use std::collections::HashMap;
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use walkdir::{DirEntry, WalkDir};

/// macOS BSD `st_flags` bit marking an APFS / FileProvider dataless (evicted cloud-only) file.
/// Defined in `<sys/stat.h>` as `SF_DATALESS 0x40000000`.
#[cfg(target_os = "macos")]
pub const SF_DATALESS: u32 = 0x4000_0000;

pub struct IcloudDriveConnector {
    root: PathBuf,
    excludes: Vec<String>,
    protected: ProtectedPaths,
}

impl IcloudDriveConnector {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            excludes: Vec::new(),
            protected: ProtectedPaths::automatic(),
        }
    }

    pub fn with_excludes(mut self, excludes: Vec<String>) -> Self {
        self.excludes = excludes;
        self
    }

    pub(crate) fn with_protected_paths(mut self, roots: Vec<PathBuf>) -> Self {
        for path in roots {
            self.protected.insert(&path);
        }
        self
    }

    /// Default macOS iCloud Drive root (`~/Library/Mobile Documents/com~apple~CloudDocs`).
    pub fn default_root() -> Option<PathBuf> {
        let home = std::env::var_os("HOME")?;
        if home.is_empty() {
            return None;
        }
        Some(
            PathBuf::from(home)
                .join("Library")
                .join("Mobile Documents")
                .join("com~apple~CloudDocs"),
        )
    }

    /// Extract the logical file name from a macOS `.name.icloud` evicted placeholder.
    ///
    /// Example: `.quarterly_report.pdf.icloud` -> `Some("quarterly_report.pdf")`.
    pub fn parse_icloud_placeholder_name(file_name: &str) -> Option<&str> {
        let stripped_prefix = file_name.strip_prefix('.')?;
        let logical = stripped_prefix.strip_suffix(".icloud")?;
        if logical.is_empty() || logical == "." || logical == ".." {
            return None;
        }
        Some(logical)
    }

    /// Returns true if `metadata` carries the macOS `SF_DATALESS` flag (cloud-only file).
    /// Uses only `stat`/`lstat` metadata and never opens the file.
    pub fn is_dataless_metadata(metadata: &Metadata) -> bool {
        #[cfg(target_os = "macos")]
        {
            use std::os::darwin::fs::MetadataExt;
            (metadata.st_flags() & SF_DATALESS) != 0
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = metadata;
            false
        }
    }

    /// Converts a `.name.icloud` stub path to its logical path (`parent/name`), if applicable.
    pub fn logical_path_for_placeholder(path: &Path) -> Option<PathBuf> {
        let name = path.file_name()?.to_str()?;
        let logical_name = Self::parse_icloud_placeholder_name(name)?;
        Some(match path.parent() {
            Some(parent) => parent.join(logical_name),
            None => PathBuf::from(logical_name),
        })
    }

    /// Returns the sibling `.name.icloud` evicted placeholder path for a logical file path.
    pub fn placeholder_path_for(logical_path: &Path) -> Option<PathBuf> {
        let name = logical_path.file_name()?.to_str()?;
        if name.is_empty() || name.starts_with('.') {
            return None;
        }
        let placeholder_name = format!(".{name}.icloud");
        Some(match logical_path.parent() {
            Some(parent) => parent.join(placeholder_name),
            None => PathBuf::from(placeholder_name),
        })
    }

    /// Returns true if `path` is an evicted `.name.icloud` stub, has a sibling `.name.icloud`
    /// placeholder while the logical file is absent, OR has `SF_DATALESS` set.
    /// Never opens or reads file bytes.
    pub fn is_cloud_only_path(path: &Path) -> bool {
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && Self::parse_icloud_placeholder_name(name).is_some()
        {
            return true;
        }
        match std::fs::symlink_metadata(path) {
            Ok(meta) => Self::is_dataless_metadata(&meta),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if let Some(placeholder) = Self::placeholder_path_for(path)
                    && let Ok(meta) = std::fs::symlink_metadata(placeholder)
                {
                    return meta.file_type().is_file();
                }
                false
            }
            Err(_) => false,
        }
    }
}

impl Connector for IcloudDriveConnector {
    fn kind(&self) -> SourceKind {
        SourceKind::IcloudDrive
    }

    fn scan(&self) -> Result<Vec<ScannedItem>, ConnectorError> {
        let (items, _errors) = self.scan_with_errors()?;
        Ok(items)
    }

    fn scan_with_errors(&self) -> Result<(Vec<ScannedItem>, Vec<ScanError>), ConnectorError> {
        if !self.root.is_dir() {
            return Err(ConnectorError::InvalidRoot(self.root.display().to_string()));
        }
        let canonical_root = std::fs::canonicalize(&self.root)?;
        if self.protected.blocks_root(&canonical_root) {
            return Ok((Vec::new(), Vec::new()));
        }
        let mut matcher = IgnoreMatcher::new(&self.excludes);
        let mut by_locator: HashMap<String, ScannedItem> = HashMap::new();
        let mut errors = Vec::new();

        let mut iter = WalkDir::new(&canonical_root)
            .follow_links(false)
            .into_iter();
        while let Some(entry_res) = iter.next() {
            let entry = match entry_res {
                Ok(e) => e,
                Err(err) => {
                    let locator = err
                        .path()
                        .map(|p| p.to_string_lossy().into_owned())
                        .unwrap_or_else(|| canonical_root.to_string_lossy().into_owned());
                    errors.push(ScanError {
                        locator,
                        message: err.to_string(),
                    });
                    continue;
                }
            };
            if entry.depth() > 0
                && self
                    .protected
                    .blocks_entry(entry.path(), entry.file_type().is_dir())
            {
                if entry.file_type().is_dir() {
                    iter.skip_current_dir();
                }
                continue;
            }
            if entry.depth() == 0 {
                if let Err(err) = matcher.load_eidxignore_in(entry.path(), "") {
                    errors.push(ScanError {
                        locator: entry
                            .path()
                            .join(EIDXIGNORE_FILE_NAME)
                            .to_string_lossy()
                            .into_owned(),
                        message: format!("failed to read {EIDXIGNORE_FILE_NAME}: {err}"),
                    });
                }
                continue;
            }
            if !should_visit_entry(&entry) {
                if entry.file_type().is_dir() {
                    iter.skip_current_dir();
                }
                continue;
            }
            let path = entry.path();
            if entry.file_type().is_dir() {
                let rel_dir = path
                    .strip_prefix(&canonical_root)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .replace('\\', "/");
                matcher.enter_dir(&rel_dir);
                if has_valid_cachedir_tag(path) {
                    matcher.mark_cachedir(&rel_dir);
                }
                if matcher.can_prune_dir(&rel_dir) {
                    iter.skip_current_dir();
                    continue;
                }
                if let Err(err) = matcher.load_eidxignore_in(path, &rel_dir) {
                    errors.push(ScanError {
                        locator: path
                            .join(EIDXIGNORE_FILE_NAME)
                            .to_string_lossy()
                            .into_owned(),
                        message: format!("failed to read {EIDXIGNORE_FILE_NAME}: {err}"),
                    });
                }
                continue;
            }
            if !entry.file_type().is_file() {
                continue;
            }
            let file_name = entry.file_name().to_string_lossy();
            let metadata = match entry.metadata() {
                Ok(m) => m,
                Err(err) => {
                    errors.push(ScanError {
                        locator: path.to_string_lossy().into_owned(),
                        message: err.to_string(),
                    });
                    continue;
                }
            };
            let size_bytes = metadata.len();
            let modified_ns = metadata
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos() as i64)
                .unwrap_or(0);

            if let Some(logical_name) = Self::parse_icloud_placeholder_name(&file_name) {
                let Some(media_kind) =
                    LocalFolderConnector::classify_extension(Path::new(logical_name))
                else {
                    continue;
                };
                let parent_dir = path.parent().unwrap_or(&canonical_root);
                let logical_path = parent_dir.join(logical_name);
                if self.protected.contains(&logical_path) {
                    continue;
                }
                let rel_parent = parent_dir
                    .strip_prefix(&canonical_root)
                    .ok()
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                let relative_path = if rel_parent.is_empty() {
                    logical_name.to_string()
                } else {
                    format!("{rel_parent}/{logical_name}")
                };
                matcher.enter_dir(&rel_parent);
                if matcher.is_ignored(&relative_path, false) {
                    continue;
                }
                // Use the logical file path as the stable locator so eviction/download cycles
                // preserve item_id and stored Decisions instead of minting duplicate items.
                let locator = logical_path.to_string_lossy().into_owned();
                let hash_hint = LocalFolderConnector::hash_str(&format!(
                    "icloud-placeholder:{locator}:{size_bytes}:{modified_ns}"
                ));
                let metadata_note = format!(
                    "iCloud Drive cloud_only placeholder (evicted .icloud stub; not downloaded locally): {relative_path}"
                );
                by_locator.entry(locator.clone()).or_insert(ScannedItem {
                    locator,
                    relative_path,
                    media_kind,
                    size_bytes,
                    modified_ns,
                    cloud_only: true,
                    metadata_note: Some(metadata_note),
                    content_hash_hint: Some(hash_hint),
                    still_preview: false,
                    document_format: None,
                });
                continue;
            }

            let relative_path = path
                .strip_prefix(&canonical_root)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");
            if let Some(parent_rel) = relative_path.rsplit_once('/').map(|(p, _)| p) {
                matcher.enter_dir(parent_rel);
            } else {
                matcher.enter_dir("");
            }
            if matcher.is_ignored(&relative_path, false) {
                continue;
            }
            let Some(media_kind) = LocalFolderConnector::classify_extension(path) else {
                continue;
            };
            let locator = path.to_string_lossy().into_owned();

            let scanned = if Self::is_dataless_metadata(&metadata) {
                let hash_hint = LocalFolderConnector::hash_str(&format!(
                    "icloud-dataless:{locator}:{size_bytes}:{modified_ns}"
                ));
                let metadata_note = format!(
                    "iCloud Drive cloud_only placeholder (macOS SF_DATALESS; not downloaded locally): {relative_path}"
                );
                ScannedItem {
                    locator: locator.clone(),
                    relative_path,
                    media_kind,
                    size_bytes,
                    modified_ns,
                    cloud_only: true,
                    metadata_note: Some(metadata_note),
                    content_hash_hint: Some(hash_hint),
                    still_preview: false,
                    document_format: None,
                }
            } else {
                // Only inspect materialized files (never open SF_DATALESS or .icloud stubs).
                if crate::connector::DocumentFormat::from_path(path)
                    == Some(crate::connector::DocumentFormat::Keynote)
                    && crate::connector::is_pem_key_file(path)
                {
                    continue;
                }
                ScannedItem {
                    locator: locator.clone(),
                    relative_path,
                    media_kind,
                    size_bytes,
                    modified_ns,
                    cloud_only: false,
                    metadata_note: None,
                    content_hash_hint: None,
                    still_preview: false,
                    document_format: None,
                }
            };
            // Materialized entries take precedence over any concurrent `.name.icloud` stub.
            by_locator.insert(locator, scanned);
        }

        let mut items: Vec<ScannedItem> = by_locator.into_values().collect();
        items.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        Ok((items, errors))
    }

    fn materialize(&self, locator: &str) -> Result<MaterializedItem, ConnectorError> {
        let path = Path::new(locator);
        if Self::is_cloud_only_path(path) {
            return Err(ConnectorError::CloudOnlyItem(locator.to_string()));
        }
        super::local::materialize_local(&self.protected, locator)
    }
}

fn should_visit_entry(entry: &DirEntry) -> bool {
    let Some(name) = entry.file_name().to_str() else {
        return true;
    };
    if !name.starts_with('.') {
        return true;
    }
    // Keep macOS evicted `.name.icloud` file placeholders, ignore all other dotfiles/dotdirs.
    entry.file_type().is_file()
        && IcloudDriveConnector::parse_icloud_placeholder_name(name).is_some()
}
