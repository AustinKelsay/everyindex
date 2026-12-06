//! Local folder **Connector**: walks a directory **Source**, classifies **Items** by
//! extension, hashes content for change detection, and performs in-place moves.

use crate::connector::{
    Connector, ConnectorError, ItemMediaKind, ItemSnapshot, MaterializedItem, ScannedItem,
    SourceKind,
};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use walkdir::{DirEntry, WalkDir};

pub struct LocalFolderConnector {
    root: PathBuf,
}

impl LocalFolderConnector {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn classify_extension(path: &Path) -> Option<ItemMediaKind> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "txt" | "md" | "markdown" | "csv" | "json" | "toml" | "yaml" | "yml" | "log"
            | "rst" => Some(ItemMediaKind::Text),
            "pdf" => Some(ItemMediaKind::Pdf),
            "png" | "jpg" | "jpeg" | "webp" | "heic" | "tiff" | "tif" | "bmp" | "gif" => {
                Some(ItemMediaKind::Image)
            }
            "mov" | "mp4" | "m4v" | "mkv" | "webm" => Some(ItemMediaKind::Video),
            "wav" | "mp3" | "m4a" | "aac" | "flac" | "ogg" => Some(ItemMediaKind::Audio),
            _ => None,
        }
    }

    pub fn hash_file(path: &Path) -> std::io::Result<String> {
        let mut file = File::open(path)?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 16 * 1024];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        let digest = hasher.finalize();
        Ok(hex_encode(&digest))
    }

    pub fn hash_str(input: &str) -> String {
        let mut hasher = Sha256::new();
        hasher.update(input.as_bytes());
        hex_encode(&hasher.finalize())
    }

    pub fn path_exists(path: &Path) -> bool {
        std::fs::symlink_metadata(path).is_ok()
    }

    pub fn inspect_item(path: &Path) -> Result<ItemSnapshot, ConnectorError> {
        let meta = match std::fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(ConnectorError::SourceMissing(path.display().to_string()));
            }
            Err(err) => return Err(ConnectorError::Io(err)),
        };
        if !meta.file_type().is_file() {
            return Err(ConnectorError::SourceMissing(format!(
                "{} (not a regular file)",
                path.display()
            )));
        }
        let size_bytes = meta.len();
        let modified_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos() as i64)
            .unwrap_or(0);
        let content_hash = Self::hash_file(path)?;
        Ok(ItemSnapshot {
            size_bytes,
            modified_ns,
            content_hash,
        })
    }

    /// Safely move a file in place, creating missing parent directories and falling back
    /// to copy-sync-rename-unlink if `rename` returns EXDEV across filesystems.
    pub fn move_item(from: &Path, to: &Path) -> Result<ItemSnapshot, ConnectorError> {
        if !Self::path_exists(from) {
            return Err(ConnectorError::SourceMissing(from.display().to_string()));
        }
        if Self::path_exists(to) {
            return Err(ConnectorError::DestinationExists(to.display().to_string()));
        }
        if let Some(parent) = to.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }

        match std::fs::rename(from, to) {
            Ok(()) => Self::inspect_item(to),
            Err(err) if is_cross_device_error(&err) => {
                copy_across_devices(from, to)?;
                Self::inspect_item(to)
            }
            Err(err) => Err(ConnectorError::Io(err)),
        }
    }
}

fn is_cross_device_error(err: &std::io::Error) -> bool {
    if err.kind() == std::io::ErrorKind::CrossesDevices {
        return true;
    }
    #[cfg(unix)]
    {
        // EXDEV is 18 on macOS and Linux.
        err.raw_os_error() == Some(18)
    }
    #[cfg(not(unix))]
    {
        false
    }
}

fn copy_across_devices(from: &Path, to: &Path) -> Result<(), ConnectorError> {
    let parent = to.parent().unwrap_or_else(|| Path::new("."));
    let file_name = to
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "item".to_string());
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let temp_path = parent.join(format!(
        ".oe-move-{}-{}-{}.tmp",
        std::process::id(),
        nonce,
        file_name
    ));

    let source_hash = LocalFolderConnector::hash_file(from)?;
    let copy_result = (|| -> std::io::Result<()> {
        let mut src = File::open(from)?;
        let mut dst = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        std::io::copy(&mut src, &mut dst)?;
        dst.sync_all()?;
        Ok(())
    })();

    if let Err(err) = copy_result {
        let _ = std::fs::remove_file(&temp_path);
        return Err(ConnectorError::Io(err));
    }

    let copied_hash = match LocalFolderConnector::hash_file(&temp_path) {
        Ok(h) => h,
        Err(err) => {
            let _ = std::fs::remove_file(&temp_path);
            return Err(ConnectorError::Io(err));
        }
    };
    if copied_hash != source_hash {
        let _ = std::fs::remove_file(&temp_path);
        return Err(ConnectorError::Io(std::io::Error::other(
            "cross-device copy checksum mismatch; aborted without removing source",
        )));
    }

    if let Err(err) = std::fs::rename(&temp_path, to) {
        let _ = std::fs::remove_file(&temp_path);
        return Err(ConnectorError::Io(err));
    }

    std::fs::remove_file(from)?;
    Ok(())
}

impl Connector for LocalFolderConnector {
    fn kind(&self) -> SourceKind {
        SourceKind::LocalFolder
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
            .filter_entry(|e| e.depth() == 0 || !is_hidden(e))
        {
            let entry = entry?;
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            let Some(media_kind) = Self::classify_extension(path) else {
                continue;
            };
            let metadata = entry.metadata()?;
            let size_bytes = metadata.len();
            let modified_ns = metadata
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos() as i64)
                .unwrap_or(0);

            let relative_path = path
                .strip_prefix(&canonical_root)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");

            items.push(ScannedItem {
                locator: path.to_string_lossy().into_owned(),
                relative_path,
                media_kind,
                size_bytes,
                modified_ns,
                cloud_only: false,
                metadata_note: None,
                content_hash_hint: None,
            });
        }

        items.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        Ok(items)
    }

    fn materialize(&self, locator: &str) -> Result<MaterializedItem, ConnectorError> {
        let path = Path::new(locator);
        match std::fs::symlink_metadata(path) {
            Ok(meta) if meta.file_type().is_file() => Ok(MaterializedItem::borrowed(path)),
            Ok(_) => Err(ConnectorError::SourceMissing(format!(
                "{} (not a regular file)",
                path.display()
            ))),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                Err(ConnectorError::SourceMissing(path.display().to_string()))
            }
            Err(err) => Err(ConnectorError::Io(err)),
        }
    }

    fn inspect(&self, locator: &str) -> Result<ItemSnapshot, ConnectorError> {
        Self::inspect_item(Path::new(locator))
    }

    fn exists(&self, locator: &str) -> Result<bool, ConnectorError> {
        Ok(Self::path_exists(Path::new(locator)))
    }

    fn move_within(
        &self,
        from_locator: &str,
        to_locator: &str,
    ) -> Result<ItemSnapshot, ConnectorError> {
        Self::move_item(Path::new(from_locator), Path::new(to_locator))
    }
}

fn is_hidden(entry: &DirEntry) -> bool {
    entry
        .file_name()
        .to_str()
        .is_some_and(|name| name.starts_with('.'))
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}
