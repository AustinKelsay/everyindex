//! Local folder **Connector**: walks a directory **Source**, classifies **Items** by
//! extension, hashes content for change detection. Strictly read-only.

use crate::connector::protected::ProtectedPaths;
use crate::connector::{
    Connector, ConnectorError, DocumentFormat, EIDXIGNORE_FILE_NAME, IgnoreMatcher, ItemMediaKind,
    MaterializedItem, ScanError, ScannedItem, SourceKind, has_valid_cachedir_tag,
    is_explicit_plain_text_extension,
};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use walkdir::{DirEntry, WalkDir};

pub struct LocalFolderConnector {
    root: PathBuf,
    excludes: Vec<String>,
    protected: ProtectedPaths,
}

impl LocalFolderConnector {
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

    pub fn classify_extension(path: &Path) -> Option<ItemMediaKind> {
        if DocumentFormat::from_path(path).is_some() || is_explicit_plain_text_extension(path) {
            return Some(ItemMediaKind::Text);
        }
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "pdf" => Some(ItemMediaKind::Pdf),
            "png" | "jpg" | "jpeg" | "webp" | "heic" | "heif" | "tiff" | "tif" | "bmp" | "gif" => {
                Some(ItemMediaKind::Image)
            }
            "mov" | "mp4" | "m4v" | "mkv" | "webm" => Some(ItemMediaKind::Video),
            "wav" | "mp3" | "m4a" | "aac" | "flac" | "ogg" | "opus" => Some(ItemMediaKind::Audio),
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
        if self.protected.blocks_root(&canonical_root) {
            return Ok((Vec::new(), Vec::new()));
        }
        let mut matcher = IgnoreMatcher::new(&self.excludes);
        let mut items = Vec::new();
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
            if is_hidden(&entry) {
                if entry.file_type().is_dir() {
                    iter.skip_current_dir();
                }
                continue;
            }
            let path = entry.path();
            let relative_path = path
                .strip_prefix(&canonical_root)
                .unwrap_or(path)
                .to_string_lossy()
                .replace('\\', "/");

            if entry.file_type().is_dir() {
                matcher.enter_dir(&relative_path);
                if has_valid_cachedir_tag(path) {
                    matcher.mark_cachedir(&relative_path);
                }
                if matcher.can_prune_dir(&relative_path) {
                    iter.skip_current_dir();
                    continue;
                }
                if let Err(err) = matcher.load_eidxignore_in(path, &relative_path) {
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
            if let Some(parent_rel) = relative_path.rsplit_once('/').map(|(p, _)| p) {
                matcher.enter_dir(parent_rel);
            } else {
                matcher.enter_dir("");
            }
            if matcher.is_ignored(&relative_path, false) {
                continue;
            }
            let Some(media_kind) = Self::classify_extension(path) else {
                continue;
            };
            // Skip PEM-armored cryptographic keys (`server.key`, etc.) so TLS/SSH private keys
            // in local folders are never indexed or reported as corrupt Keynote presentations.
            if DocumentFormat::from_path(path) == Some(DocumentFormat::Keynote)
                && crate::connector::is_pem_key_file(path)
            {
                continue;
            }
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

            items.push(ScannedItem {
                locator: path.to_string_lossy().into_owned(),
                relative_path,
                media_kind,
                size_bytes,
                modified_ns,
                cloud_only: false,
                metadata_note: None,
                content_hash_hint: None,
                still_preview: false,
                document_format: None,
            });
        }

        items.sort_by(|a, b| a.relative_path.cmp(&b.relative_path));
        Ok((items, errors))
    }

    fn materialize(&self, locator: &str) -> Result<MaterializedItem, ConnectorError> {
        materialize_local(&self.protected, locator)
    }
}

pub(super) fn materialize_local(
    protected: &ProtectedPaths,
    locator: &str,
) -> Result<MaterializedItem, ConnectorError> {
    let path = Path::new(locator);
    if protected.contains(path) {
        return Err(ConnectorError::SourceMissing("protected path".into()));
    }
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_file() => {
            let real = path.canonicalize()?;
            if protected.blocks_root(&real) {
                return Err(ConnectorError::SourceMissing("protected path".into()));
            }
            Ok(MaterializedItem::borrowed(path))
        }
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
