use crate::connector::{Connector, ConnectorError, ItemMediaKind, ScannedItem};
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
}

impl Connector for LocalFolderConnector {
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
            });
        }

        items.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        Ok(items)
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
