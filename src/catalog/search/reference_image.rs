//! Image queries: resolves a reference image to bytes for Clipstral, confined to a
//! registered Source root or materialized through its Connector.

use crate::catalog::items::parse_item_id_locator;
use crate::catalog::snippet::normalize_unicode_spaces;
use crate::catalog::{Catalog, CatalogError, Result};

use std::path::{Path, PathBuf};

impl Catalog {
    fn find_containing_registered_source_root(
        &self,
        canonical_path: &Path,
    ) -> Result<Option<PathBuf>> {
        for source in self.list_sources()? {
            if matches!(
                source.kind,
                crate::connector::SourceKind::LocalFolder
                    | crate::connector::SourceKind::IcloudDrive
            ) {
                // Anchor strictly to the stored canonical `root_locator` (never re-canonicalize it,
                // so a later symlink swap of the root or any ancestor cannot redirect authorization).
                let stored_root = Path::new(&source.root_locator);
                if stored_root.is_absolute() && canonical_path.starts_with(stored_root) {
                    return Ok(Some(stored_root.to_path_buf()));
                }
            }
        }
        Ok(None)
    }

    pub(super) fn prepare_reference_image(
        &self,
        raw_path: &Path,
        restrict_to_sources: bool,
    ) -> Result<PreparedReferenceImage> {
        let raw_str = raw_path.to_string_lossy();
        let candidate = if let Some(item_id) = parse_item_id_locator(&raw_str) {
            if let Some(locator) = self.lookup_item_locator(item_id)? {
                PathBuf::from(locator)
            } else {
                return Err(CatalogError::ItemNotFound(format!("item:{item_id}")));
            }
        } else if raw_path.is_file() {
            raw_path.to_path_buf()
        } else if let Some(item_id) = self.find_unique_item_id_by_normalized_whitespace(&raw_str)?
            && let Some(locator) = self.lookup_item_locator(item_id)?
            && Path::new(&locator).is_file()
        {
            PathBuf::from(locator)
        } else if !restrict_to_sources
            && let (Some(parent), Some(file_name)) = (raw_path.parent(), raw_path.file_name())
            && parent.is_dir()
        {
            let target_norm = normalize_unicode_spaces(&file_name.to_string_lossy());
            let mut match_path: Option<PathBuf> = None;
            if let Ok(entries) = std::fs::read_dir(parent) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if normalize_unicode_spaces(&name) == target_norm {
                        if match_path.is_some() {
                            match_path = None;
                            break;
                        }
                        match_path = Some(entry.path());
                    }
                }
            }
            match_path.unwrap_or_else(|| raw_path.to_path_buf())
        } else {
            raw_path.to_path_buf()
        };

        if restrict_to_sources {
            // Authorize via descriptor-rooted `openat` traversal (`O_DIRECTORY | O_NOFOLLOW` on
            // every intermediate component + `O_NOFOLLOW` on the leaf) from the registered Source
            // root, then copy the verified descriptor into a mode-0700 TempDir / mode-0600 file.
            let canonical = std::fs::canonicalize(&candidate).map_err(|_| {
                CatalogError::UnauthorizedReferenceImage(raw_str.as_ref().to_string())
            })?;
            let Some(canonical_root) = self.find_containing_registered_source_root(&canonical)?
            else {
                return Err(CatalogError::UnauthorizedReferenceImage(
                    raw_str.as_ref().to_string(),
                ));
            };
            let rel_path = canonical.strip_prefix(&canonical_root).map_err(|_| {
                CatalogError::UnauthorizedReferenceImage(raw_str.as_ref().to_string())
            })?;

            let mut open_file =
                open_file_confined_to_root(&canonical_root, rel_path).map_err(|_| {
                    CatalogError::UnauthorizedReferenceImage(raw_str.as_ref().to_string())
                })?;
            let fd_meta = open_file.metadata().map_err(|_| {
                CatalogError::UnauthorizedReferenceImage(raw_str.as_ref().to_string())
            })?;
            if !fd_meta.is_file() {
                return Err(CatalogError::UnauthorizedReferenceImage(
                    raw_str.as_ref().to_string(),
                ));
            }

            let mut dir_builder = tempfile::Builder::new();
            dir_builder.prefix("eidx-mcp-ref-img-");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                dir_builder.permissions(std::fs::Permissions::from_mode(0o700));
            }
            let temp_dir = dir_builder.tempdir()?;
            let ext = canonical
                .extension()
                .and_then(|e| e.to_str())
                .filter(|e| !e.is_empty() && e.bytes().all(|b| b.is_ascii_alphanumeric()))
                .unwrap_or("img");
            let temp_copy = temp_dir.path().join(format!("ref.{ext}"));
            let mut out_opts = std::fs::OpenOptions::new();
            out_opts.write(true).create_new(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                out_opts.mode(0o600);
            }
            let mut out = out_opts.open(&temp_copy)?;
            std::io::copy(&mut open_file, &mut out)?;

            return Ok(PreparedReferenceImage {
                canonical_locator: canonical.to_string_lossy().into_owned(),
                embed_path: temp_copy,
                _temp_guard: Some(temp_dir),
            });
        }

        Ok(PreparedReferenceImage {
            canonical_locator: candidate.to_string_lossy().into_owned(),
            embed_path: candidate,
            _temp_guard: None,
        })
    }
}

pub(super) struct PreparedReferenceImage {
    pub(super) canonical_locator: String,
    embed_path: PathBuf,
    _temp_guard: Option<tempfile::TempDir>,
}

impl PreparedReferenceImage {
    pub(super) fn embed_path(&self) -> &Path {
        &self.embed_path
    }
}

/// Opens `rel_path` anchored strictly inside `stored_root` by walking EVERY component from
/// `/` through `stored_root` and `rel_path` via POSIX `openat(2)` with `O_NOFOLLOW` (and
/// `O_DIRECTORY` on every directory segment, `O_NONBLOCK` on the leaf), so neither a symlink
/// anywhere in the root's ancestors/descendants nor a FIFO leaf can escape or block.
fn open_file_confined_to_root(
    stored_root: &Path,
    rel_path: &Path,
) -> std::io::Result<std::fs::File> {
    use std::path::Component;

    let mut root_components: Vec<&std::ffi::OsStr> = Vec::new();
    let mut saw_root = false;
    for comp in stored_root.components() {
        match comp {
            Component::RootDir => saw_root = true,
            Component::Normal(name) => root_components.push(name),
            Component::CurDir => {}
            _ => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "registered source root contains invalid path component",
                ));
            }
        }
    }
    if !saw_root {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "registered source root must be absolute",
        ));
    }

    let mut rel_components: Vec<&std::ffi::OsStr> = Vec::new();
    for comp in rel_path.components() {
        match comp {
            Component::Normal(name) => rel_components.push(name),
            Component::CurDir => {}
            _ => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "path component escapes source root",
                ));
            }
        }
    }
    if rel_components.is_empty() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "reference image path points to source root directory",
        ));
    }

    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        use std::os::unix::ffi::OsStrExt;

        unsafe extern "C" {
            fn open(path: *const std::ffi::c_char, oflag: i32, ...) -> i32;
            fn openat(dirfd: i32, path: *const std::ffi::c_char, oflag: i32, ...) -> i32;
        }

        const O_RDONLY: i32 = 0;
        #[cfg(target_os = "macos")]
        const O_NONBLOCK: i32 = 0x0004;
        #[cfg(target_os = "macos")]
        const O_NOFOLLOW: i32 = 0x0100;
        #[cfg(target_os = "macos")]
        const O_DIRECTORY: i32 = 0x0010_0000;
        #[cfg(target_os = "macos")]
        const O_CLOEXEC: i32 = 0x0100_0000;

        #[cfg(all(target_os = "linux", any(target_arch = "aarch64", target_arch = "arm")))]
        const O_DIRECTORY: i32 = 0o40000;
        #[cfg(all(target_os = "linux", any(target_arch = "aarch64", target_arch = "arm")))]
        const O_NOFOLLOW: i32 = 0o100000;
        #[cfg(all(
            target_os = "linux",
            not(any(target_arch = "aarch64", target_arch = "arm"))
        ))]
        const O_DIRECTORY: i32 = 0o200000;
        #[cfg(all(
            target_os = "linux",
            not(any(target_arch = "aarch64", target_arch = "arm"))
        ))]
        const O_NOFOLLOW: i32 = 0o400000;
        #[cfg(target_os = "linux")]
        const O_NONBLOCK: i32 = 0o4000;
        #[cfg(target_os = "linux")]
        const O_CLOEXEC: i32 = 0o2000000;

        // SAFETY: `"/"` is a static NUL-terminated path string; returned fd is wrapped in `OwnedFd`.
        let fs_root_raw = unsafe { open(c"/".as_ptr(), O_RDONLY | O_DIRECTORY | O_CLOEXEC) };
        if fs_root_raw < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut dir_fd = unsafe { OwnedFd::from_raw_fd(fs_root_raw) };

        let (leaf, rel_parents) = rel_components
            .split_last()
            .expect("non-empty checked above");
        for dir_comp in root_components
            .into_iter()
            .chain(rel_parents.iter().copied())
        {
            let comp_cstr = CString::new(dir_comp.as_bytes()).map_err(|_| {
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL byte in path")
            })?;
            // SAFETY: `dir_fd` is a valid open directory fd and `comp_cstr` is NUL-terminated.
            let next_raw = unsafe {
                openat(
                    dir_fd.as_raw_fd(),
                    comp_cstr.as_ptr(),
                    O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC,
                )
            };
            if next_raw < 0 {
                return Err(std::io::Error::last_os_error());
            }
            dir_fd = unsafe { OwnedFd::from_raw_fd(next_raw) };
        }

        let leaf_cstr = CString::new(leaf.as_bytes()).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "NUL byte in filename")
        })?;
        // SAFETY: `dir_fd` is a valid open directory fd and `leaf_cstr` is NUL-terminated.
        // `O_NONBLOCK` ensures opening a FIFO fails fast on the `is_file()` check instead of blocking.
        let leaf_raw = unsafe {
            openat(
                dir_fd.as_raw_fd(),
                leaf_cstr.as_ptr(),
                O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC,
            )
        };
        if leaf_raw < 0 {
            return Err(std::io::Error::last_os_error());
        }
        // SAFETY: `leaf_raw` is a freshly opened, exclusively owned file descriptor.
        Ok(unsafe { std::fs::File::from_raw_fd(leaf_raw) })
    }

    #[cfg(not(unix))]
    {
        let mut path = stored_root.to_path_buf();
        for comp in rel_components {
            path.push(comp);
        }
        std::fs::File::open(path)
    }
}
