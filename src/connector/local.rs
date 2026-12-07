//! Local folder **Connector**: walks a directory **Source**, classifies **Items** by
//! extension, hashes content for change detection. Strictly read-only.

use crate::connector::{
    Connector, ConnectorError, ItemMediaKind, ItemSnapshot, MaterializedItem, ScanError,
    ScannedItem, SourceKind,
};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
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
            "png" | "jpg" | "jpeg" | "webp" | "heic" | "heif" | "tiff" | "tif" | "bmp" | "gif" => {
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
}

impl Connector for LocalFolderConnector {
    fn kind(&self) -> SourceKind {
        SourceKind::LocalFolder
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
        let mut items = Vec::new();
        let mut errors = Vec::new();

        for entry_res in WalkDir::new(&canonical_root)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| e.depth() == 0 || !is_hidden(e))
        {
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
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.path();
            let Some(media_kind) = Self::classify_extension(path) else {
                continue;
            };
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
        Ok((items, errors))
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
