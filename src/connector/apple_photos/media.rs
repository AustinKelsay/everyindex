//! Resolves an Apple Photos Item to a local file inside the library without copying it:
//! materialized originals first, then `resources/derivatives` / `resources/renders`
//! previews found through fingerprint-validated directory listings.

use super::PhotosItemRow;
use crate::connector::{IcloudDriveConnector, ItemMediaKind};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DirFingerprint {
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    dev: u64,
}

fn dir_fingerprint(dir: &Path) -> Option<DirFingerprint> {
    let meta = std::fs::metadata(dir).ok()?;
    if !meta.is_dir() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(DirFingerprint {
            modified: meta.modified().ok(),
            ino: meta.ino(),
            dev: meta.dev(),
        })
    }
    #[cfg(not(unix))]
    {
        Some(DirFingerprint {
            modified: meta.modified().ok(),
        })
    }
}

pub(super) struct CachedPreviewDir {
    /// Directory stat fingerprint when this listing was loaded; a mismatch triggers reload.
    fingerprint: Option<DirFingerprint>,
    /// Sorted preview entries indexed by ASCII-lowercased prefix before the first `.` or `_`.
    /// Materialization is validated at selection time so deletions or evictions mid-scan
    /// never return stale paths.
    by_stem: HashMap<String, Vec<(ItemMediaKind, PathBuf)>>,
    /// Sorted fallback listing used only if an Item UUID itself contains `.` or `_`.
    all_entries: Vec<(String, ItemMediaKind, PathBuf)>,
}

pub(super) fn resolve_local_media_in_root(
    canonical_root: &Path,
    item: &PhotosItemRow,
    mut preview_cache: Option<&mut HashMap<PathBuf, CachedPreviewDir>>,
) -> Option<(PathBuf, std::fs::Metadata)> {
    let first_bucket = item
        .uuid
        .chars()
        .next()
        .map(|c| c.to_ascii_uppercase().to_string());

    // 1. Check originals/ and legacy masters/.
    if let Some(ref filename) = item.filename {
        let mut candidate_dirs = Vec::new();
        if let Some(ref dir) = item.directory
            && !dir.is_empty()
        {
            push_unique(
                &mut candidate_dirs,
                canonical_root.join("originals").join(dir),
            );
            push_unique(
                &mut candidate_dirs,
                canonical_root.join("masters").join(dir),
            );
        }
        if let Some(ref bucket) = first_bucket {
            push_unique(
                &mut candidate_dirs,
                canonical_root.join("originals").join(bucket),
            );
        }
        for dir in candidate_dirs {
            let candidate = dir.join(filename);
            if let Some(meta) = materialized_regular_metadata(&candidate) {
                return Some((candidate, meta));
            }
        }
    }

    // 2. Check lightweight derivatives / renders matching `<uuid>` with a compatible media extension.
    let mut preview_dirs = Vec::new();
    if let Some(ref dir) = item.directory
        && !dir.is_empty()
    {
        push_unique(
            &mut preview_dirs,
            canonical_root
                .join("resources")
                .join("derivatives")
                .join(dir),
        );
        push_unique(
            &mut preview_dirs,
            canonical_root.join("resources").join("renders").join(dir),
        );
    }
    if let Some(ref bucket) = first_bucket {
        push_unique(
            &mut preview_dirs,
            canonical_root
                .join("resources")
                .join("derivatives")
                .join(bucket),
        );
        push_unique(
            &mut preview_dirs,
            canonical_root
                .join("resources")
                .join("renders")
                .join(bucket),
        );
        // Smaller (~480-780 px) master thumbnails: the only local copy of many iCloud-optimized
        // photos, so they are the last resort for Images.
        push_unique(
            &mut preview_dirs,
            canonical_root
                .join("resources")
                .join("derivatives")
                .join("masters")
                .join(bucket),
        );
    }

    let simple_stem = !item.uuid.is_empty() && !item.uuid.contains(['.', '_']);
    let uuid_stem_lower = if simple_stem {
        Some(item.uuid.to_ascii_lowercase())
    } else {
        None
    };

    for dir in preview_dirs {
        if let Some(cache) = preview_cache.as_deref_mut() {
            let current_fp = dir_fingerprint(&dir);
            let needs_reload = cache
                .get(&dir)
                .is_none_or(|cached| cached.fingerprint != current_fp);
            if needs_reload {
                cache.insert(dir.clone(), load_preview_dir_listing(&dir, current_fp));
            }
            let listing = cache.get(&dir).expect("inserted above");
            if let Some(ref stem) = uuid_stem_lower {
                if let Some(candidates) = listing.by_stem.get(stem) {
                    for (kind, path) in candidates {
                        if *kind == item.media_kind
                            && let Some(meta) = materialized_regular_metadata(path)
                        {
                            return Some((path.clone(), meta));
                        }
                    }
                }
            } else {
                for (name, kind, path) in &listing.all_entries {
                    if *kind == item.media_kind
                        && matches_item_uuid(name, &item.uuid)
                        && let Some(meta) = materialized_regular_metadata(path)
                    {
                        return Some((path.clone(), meta));
                    }
                }
            }
            continue;
        }

        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut matches: Vec<PathBuf> = entries
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                let name = path.file_name()?.to_str()?;
                if matches_item_uuid(name, &item.uuid)
                    && classify_preview_media_kind(&path) == Some(item.media_kind)
                {
                    Some(path)
                } else {
                    None
                }
            })
            .collect();
        matches.sort();
        for candidate in matches {
            if let Some(meta) = materialized_regular_metadata(&candidate) {
                return Some((candidate, meta));
            }
        }
    }

    None
}

/// Resolves an existing local JPEG/PNG derivative preview for an Apple Photos Image without
/// touching full-resolution HEIC originals (so bounded-thumbnail consumers like visual reranking
/// avoid spawning `sips` on 12 MP HEIC files while remaining strictly read-only, ADR 0002).
pub(super) fn resolve_image_preview_in_root(
    canonical_root: &Path,
    item: &PhotosItemRow,
    mut preview_cache: Option<&mut HashMap<PathBuf, CachedPreviewDir>>,
) -> Option<(PathBuf, std::fs::Metadata)> {
    if item.media_kind != ItemMediaKind::Image || item.uuid.is_empty() {
        return None;
    }
    let first_bucket = item
        .uuid
        .chars()
        .next()
        .map(|c| c.to_ascii_uppercase().to_string());
    let mut preview_dirs = Vec::new();
    if let Some(ref dir) = item.directory
        && !dir.is_empty()
    {
        push_unique(
            &mut preview_dirs,
            canonical_root
                .join("resources")
                .join("derivatives")
                .join(dir),
        );
        push_unique(
            &mut preview_dirs,
            canonical_root.join("resources").join("renders").join(dir),
        );
    }
    if let Some(ref bucket) = first_bucket {
        push_unique(
            &mut preview_dirs,
            canonical_root
                .join("resources")
                .join("derivatives")
                .join(bucket),
        );
        push_unique(
            &mut preview_dirs,
            canonical_root
                .join("resources")
                .join("renders")
                .join(bucket),
        );
        push_unique(
            &mut preview_dirs,
            canonical_root
                .join("resources")
                .join("derivatives")
                .join("masters")
                .join(bucket),
        );
    }

    let simple_stem = !item.uuid.is_empty() && !item.uuid.contains(['.', '_']);
    let uuid_stem_lower = if simple_stem {
        Some(item.uuid.to_ascii_lowercase())
    } else {
        None
    };

    for dir in preview_dirs {
        if let Some(cache) = preview_cache.as_deref_mut() {
            let current_fp = dir_fingerprint(&dir);
            let needs_reload = cache
                .get(&dir)
                .is_none_or(|cached| cached.fingerprint != current_fp);
            if needs_reload {
                cache.insert(dir.clone(), load_preview_dir_listing(&dir, current_fp));
            }
            let listing = cache.get(&dir).expect("inserted above");
            if let Some(ref stem) = uuid_stem_lower {
                if let Some(candidates) = listing.by_stem.get(stem) {
                    for (kind, path) in candidates {
                        if *kind == ItemMediaKind::Image
                            && is_fast_preview_image_ext(path)
                            && let Some(meta) = materialized_regular_metadata(path)
                        {
                            return Some((path.clone(), meta));
                        }
                    }
                }
            } else {
                for (name, kind, path) in &listing.all_entries {
                    if *kind == ItemMediaKind::Image
                        && is_fast_preview_image_ext(path)
                        && matches_item_uuid(name, &item.uuid)
                        && let Some(meta) = materialized_regular_metadata(path)
                    {
                        return Some((path.clone(), meta));
                    }
                }
            }
            continue;
        }

        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut matches: Vec<PathBuf> = entries
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                let name = path.file_name()?.to_str()?;
                if matches_item_uuid(name, &item.uuid)
                    && classify_preview_media_kind(&path) == Some(ItemMediaKind::Image)
                    && is_fast_preview_image_ext(&path)
                {
                    Some(path)
                } else {
                    None
                }
            })
            .collect();
        matches.sort();
        for candidate in matches {
            if let Some(meta) = materialized_regular_metadata(&candidate) {
                return Some((candidate, meta));
            }
        }
    }
    None
}

fn is_fast_preview_image_ext(path: &Path) -> bool {
    const FAST_EXTS: &[&str] = &["jpg", "jpeg", "png", "webp"];
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| FAST_EXTS.iter().any(|c| ext.eq_ignore_ascii_case(c)))
}

/// A still image standing in for a Video whose original is not local: the poster thumbnail
/// (`resources/derivatives/masters/<bucket>/<uuid>_*.jpeg`), else the middle of the timed video
/// thumbnails (`resources/derivatives/cvt/<bucket>/<uuid>/<uuid>_cvt_t*.jpeg`). Never returns
/// dataless files.
pub(super) fn resolve_still_preview_in_root(
    canonical_root: &Path,
    item: &PhotosItemRow,
) -> Option<(PathBuf, std::fs::Metadata)> {
    if item.media_kind != ItemMediaKind::Video || item.uuid.is_empty() {
        return None;
    }
    let bucket = item.uuid.chars().next()?.to_ascii_uppercase().to_string();
    let derivatives = canonical_root.join("resources").join("derivatives");
    let images_in = |dir: &Path| -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| matches_item_uuid(n, &item.uuid))
                    && classify_preview_media_kind(p) == Some(ItemMediaKind::Image)
            })
            .collect();
        found.sort();
        found
    };
    let poster = images_in(&derivatives.join("masters").join(&bucket));
    let frames = images_in(&derivatives.join("cvt").join(&bucket).join(&item.uuid));
    let middle = frames.get(frames.len() / 2).cloned();
    poster
        .into_iter()
        .chain(middle)
        .find_map(|p| materialized_regular_metadata(&p).map(|meta| (p, meta)))
}

fn materialized_regular_metadata(path: &Path) -> Option<std::fs::Metadata> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_file() && !IcloudDriveConnector::is_dataless_metadata(&meta) {
        Some(meta)
    } else {
        None
    }
}

fn push_unique(dirs: &mut Vec<PathBuf>, dir: PathBuf) {
    if !dirs.contains(&dir) {
        dirs.push(dir);
    }
}

fn matches_item_uuid(file_name: &str, uuid: &str) -> bool {
    if uuid.is_empty() {
        return false;
    }
    let Some(prefix) = file_name.get(..uuid.len()) else {
        return false;
    };
    if !prefix.eq_ignore_ascii_case(uuid) {
        return false;
    }
    matches!(
        file_name.as_bytes().get(uuid.len()),
        None | Some(b'.' | b'_')
    )
}

fn preview_stem_lower(file_name: &str) -> &str {
    match file_name.find(['.', '_']) {
        Some(idx) => &file_name[..idx],
        None => file_name,
    }
}

fn classify_preview_media_kind(path: &Path) -> Option<ItemMediaKind> {
    const IMAGE_EXTS: &[&str] = &[
        "jpg", "jpeg", "png", "heic", "heif", "webp", "gif", "bmp", "tif", "tiff",
    ];
    const VIDEO_EXTS: &[&str] = &[
        "mov", "mp4", "m4v", "mkv", "avi", "webm", "3gp", "mts", "m2ts",
    ];

    let ext = path.extension()?.to_str()?;
    if IMAGE_EXTS
        .iter()
        .any(|candidate| ext.eq_ignore_ascii_case(candidate))
    {
        Some(ItemMediaKind::Image)
    } else if VIDEO_EXTS
        .iter()
        .any(|candidate| ext.eq_ignore_ascii_case(candidate))
    {
        Some(ItemMediaKind::Video)
    } else {
        None
    }
}

fn load_preview_dir_listing(dir: &Path, fingerprint: Option<DirFingerprint>) -> CachedPreviewDir {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return CachedPreviewDir {
            fingerprint,
            by_stem: HashMap::new(),
            all_entries: Vec::new(),
        };
    };
    let mut all_entries: Vec<(String, ItemMediaKind, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let kind = classify_preview_media_kind(&path)?;
            let name = path.file_name()?.to_str()?.to_string();
            Some((name, kind, path))
        })
        .collect();
    all_entries.sort_by(|a, b| a.2.cmp(&b.2));

    let mut by_stem: HashMap<String, Vec<(ItemMediaKind, PathBuf)>> = HashMap::new();
    for (name, kind, path) in &all_entries {
        let stem = preview_stem_lower(name).to_ascii_lowercase();
        if !stem.is_empty() {
            by_stem.entry(stem).or_default().push((*kind, path.clone()));
        }
    }

    CachedPreviewDir {
        fingerprint,
        by_stem,
        all_entries,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_preview_media_kind_filters_supported_and_sidecar_extensions() {
        let cases = [
            ("photo.jpg", Some(ItemMediaKind::Image)),
            ("photo.JPEG", Some(ItemMediaKind::Image)),
            ("photo.HEIC", Some(ItemMediaKind::Image)),
            ("photo.heif", Some(ItemMediaKind::Image)),
            ("photo.png", Some(ItemMediaKind::Image)),
            ("photo.WEBP", Some(ItemMediaKind::Image)),
            ("photo.gif", Some(ItemMediaKind::Image)),
            ("photo.bmp", Some(ItemMediaKind::Image)),
            ("photo.tif", Some(ItemMediaKind::Image)),
            ("photo.TIFF", Some(ItemMediaKind::Image)),
            ("clip.mov", Some(ItemMediaKind::Video)),
            ("clip.MOV", Some(ItemMediaKind::Video)),
            ("clip.MP4", Some(ItemMediaKind::Video)),
            ("clip.m4v", Some(ItemMediaKind::Video)),
            ("clip.mkv", Some(ItemMediaKind::Video)),
            ("clip.avi", Some(ItemMediaKind::Video)),
            ("clip.webm", Some(ItemMediaKind::Video)),
            ("clip.3gp", Some(ItemMediaKind::Video)),
            ("clip.mts", Some(ItemMediaKind::Video)),
            ("clip.m2ts", Some(ItemMediaKind::Video)),
            ("sidecar.plist", None),
            ("sidecar.PLIST", None),
            ("adjustments.aae", None),
            ("thumb.thm", None),
            ("thumb.THM", None),
            ("pack.ithmb", None),
            ("extensionless", None),
            ("A1B2C3_preview", None),
        ];

        for (file, expected) in cases {
            assert_eq!(
                classify_preview_media_kind(Path::new(file)),
                expected,
                "unexpected media kind for {file}"
            );
        }
    }

    #[test]
    fn matches_item_uuid_enforces_boundaries_case_insensitivity_and_utf8_safety() {
        let uuid = "A1B2C3D4-E5F6-4789-ABCD-0123456789AB";
        let cases = [
            ("A1B2C3D4-E5F6-4789-ABCD-0123456789AB.jpeg", uuid, true),
            (
                "A1B2C3D4-E5F6-4789-ABCD-0123456789AB_1_105_c.jpeg",
                uuid,
                true,
            ),
            (
                "a1b2c3d4-e5f6-4789-abcd-0123456789ab_1_102_o.JPEG",
                uuid,
                true,
            ),
            ("A1B2C3D4-E5F6-4789-ABCD-0123456789AB", uuid, true),
            ("A1B2C3D4-E5F6-4789-ABCD-0123456789AB2.jpeg", uuid, false),
            ("A1B2C3D4-E5F6-4789-ABCD-0123456789ABX.jpg", uuid, false),
            ("A1B2C3D4-E5F6-4789-ABCD-0123456789AB-copy.png", uuid, false),
            (".jpg", "", false),
            ("café_résumé_📷.jpeg", uuid, false),
        ];

        for (file_name, candidate_uuid, expected) in cases {
            assert_eq!(
                matches_item_uuid(file_name, candidate_uuid),
                expected,
                "matches_item_uuid({file_name:?}, {candidate_uuid:?})"
            );
        }
    }
}
