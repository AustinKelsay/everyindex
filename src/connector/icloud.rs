//! Native macOS Apple iCloud Drive Connector (ADR 0009).
//!
//! Indexes materialized local iCloud Drive files normally while detecting evicted
//! cloud-only placeholders (`.<name>.icloud` stub files AND macOS `SF_DATALESS`
//! BSD file flag) via `lstat`/`symlink_metadata` so syncing NEVER triggers bulk
//! iCloud downloads (ADR 0002).

use crate::connector::{
    Connector, ConnectorError, ItemSnapshot, LocalFolderConnector, MaterializedItem, ScannedItem,
    SourceKind,
};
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
}

impl IcloudDriveConnector {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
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

    /// Returns true if `path` is an evicted `.name.icloud` stub OR has `SF_DATALESS` set.
    /// Never opens or reads file bytes.
    pub fn is_cloud_only_path(path: &Path) -> bool {
        if let Some(name) = path.file_name().and_then(|n| n.to_str())
            && Self::parse_icloud_placeholder_name(name).is_some()
        {
            return true;
        }
        if let Ok(meta) = std::fs::symlink_metadata(path) {
            return Self::is_dataless_metadata(&meta);
        }
        false
    }
}

impl Connector for IcloudDriveConnector {
    fn kind(&self) -> SourceKind {
        SourceKind::IcloudDrive
    }

    fn scan(&self) -> Result<Vec<ScannedItem>, ConnectorError> {
        if !self.root.is_dir() {
            return Err(ConnectorError::InvalidRoot(self.root.display().to_string()));
        }
        let canonical_root = std::fs::canonicalize(&self.root)?;
        let mut items = Vec::new();

        for entry in WalkDir::new(&canonical_root)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| e.depth() == 0 || should_visit_entry(e))
        {
            let entry = entry?;
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            let file_name = entry.file_name().to_string_lossy();
            let metadata = entry.metadata()?;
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
                let rel_parent = path
                    .parent()
                    .and_then(|p| p.strip_prefix(&canonical_root).ok())
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_default();
                let relative_path = if rel_parent.is_empty() {
                    logical_name.to_string()
                } else {
                    format!("{rel_parent}/{logical_name}")
                };
                let locator = path.to_string_lossy().into_owned();
                let hash_hint = LocalFolderConnector::hash_str(&format!(
                    "icloud-placeholder:{locator}:{size_bytes}:{modified_ns}"
                ));
                let metadata_note = format!(
                    "iCloud Drive cloud_only placeholder (evicted .icloud stub; not downloaded locally): {relative_path}"
                );
                items.push(ScannedItem {
                    locator,
                    relative_path,
                    media_kind,
                    size_bytes,
                    modified_ns,
                    cloud_only: true,
                    metadata_note: Some(metadata_note),
                    content_hash_hint: Some(hash_hint),
                });
                continue;
            }

            let Some(media_kind) = LocalFolderConnector::classify_extension(path) else {
                continue;
            };
            let relative_path = path
                .strip_prefix(&canonical_root)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");
            let locator = path.to_string_lossy().into_owned();

            if Self::is_dataless_metadata(&metadata) {
                let hash_hint = LocalFolderConnector::hash_str(&format!(
                    "icloud-dataless:{locator}:{size_bytes}:{modified_ns}"
                ));
                let metadata_note = format!(
                    "iCloud Drive cloud_only placeholder (macOS SF_DATALESS; not downloaded locally): {relative_path}"
                );
                items.push(ScannedItem {
                    locator,
                    relative_path,
                    media_kind,
                    size_bytes,
                    modified_ns,
                    cloud_only: true,
                    metadata_note: Some(metadata_note),
                    content_hash_hint: Some(hash_hint),
                });
            } else {
                items.push(ScannedItem {
                    locator,
                    relative_path,
                    media_kind,
                    size_bytes,
                    modified_ns,
                    cloud_only: false,
                    metadata_note: None,
                    content_hash_hint: None,
                });
            }
        }

        items.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        Ok(items)
    }

    fn materialize(&self, locator: &str) -> Result<MaterializedItem, ConnectorError> {
        let path = Path::new(locator);
        if Self::is_cloud_only_path(path) {
            return Err(ConnectorError::CloudOnlyItem(locator.to_string()));
        }
        LocalFolderConnector::new(&self.root).materialize(locator)
    }

    fn inspect(&self, locator: &str) -> Result<ItemSnapshot, ConnectorError> {
        let path = Path::new(locator);
        if Self::is_cloud_only_path(path) {
            return Err(ConnectorError::CloudOnlyItem(locator.to_string()));
        }
        LocalFolderConnector::inspect_item(path)
    }

    fn exists(&self, locator: &str) -> Result<bool, ConnectorError> {
        Ok(LocalFolderConnector::path_exists(Path::new(locator)))
    }

    fn move_within(
        &self,
        from_locator: &str,
        to_locator: &str,
    ) -> Result<ItemSnapshot, ConnectorError> {
        let from_path = Path::new(from_locator);
        if Self::is_cloud_only_path(from_path) {
            return Err(ConnectorError::CloudOnlyItem(from_locator.to_string()));
        }
        LocalFolderConnector::move_item(from_path, Path::new(to_locator))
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
