//! Native macOS Apple Photos Connector (ADR 0009).
//!
//! Opens `<library>.photoslibrary/database/Photos.sqlite` strictly read-only
//! (`SQLITE_OPEN_READ_ONLY`), indexes `ZASSET` / `ZADDITIONALASSETATTRIBUTES`
//! under `photos://<library-name>/<uuid>` locators, resolves materialized
//! originals (`originals/<bucket>/<filename>`) or lightweight derivatives
//! (`resources/derivatives/...`) on demand without copying the library, and
//! refuses any in-library mutation.

use crate::connector::{
    Connector, ConnectorError, ItemSnapshot, IcloudDriveConnector, ItemMediaKind,
    LocalFolderConnector, MaterializedItem, ScannedItem, SourceKind,
};
use rusqlite::{Connection, OpenFlags};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

/// Seconds between Unix epoch (1970-01-01T00:00:00Z) and Apple Core Data epoch (2001-01-01T00:00:00Z).
const CORE_DATA_EPOCH_OFFSET_SECS: f64 = 978_307_200.0;

pub const PHOTOS_SCHEME: &str = "photos://";

pub struct ApplePhotosConnector {
    root: PathBuf,
}

#[derive(Debug, Clone)]
struct PhotosItemRow {
    uuid: String,
    directory: Option<String>,
    filename: Option<String>,
    original_filename: Option<String>,
    original_file_size: Option<u64>,
    media_kind: ItemMediaKind,
    date_created_ns: i64,
}

impl ApplePhotosConnector {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Default macOS Photos library bundle (`~/Pictures/Photos Library.photoslibrary`).
    pub fn default_root() -> Option<PathBuf> {
        let home = std::env::var_os("HOME")?;
        if home.is_empty() {
            return None;
        }
        Some(
            PathBuf::from(home)
                .join("Pictures")
                .join("Photos Library.photoslibrary"),
        )
    }

    /// Derive the `<library-name>` segment for `photos://<library-name>/<uuid>` locators.
    pub fn library_name_for_root(root: &Path) -> String {
        let raw = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "PhotosLibrary".to_string());
        let stripped = raw
            .strip_suffix(".photoslibrary")
            .unwrap_or(&raw)
            .trim();
        if stripped.is_empty() {
            "PhotosLibrary".to_string()
        } else {
            stripped.to_string()
        }
    }

    pub fn library_name(&self) -> String {
        Self::library_name_for_root(&self.root)
    }

    pub fn database_path(&self) -> PathBuf {
        self.root.join("database").join("Photos.sqlite")
    }

    /// Parse `photos://<library-name>/<uuid>` into `(library_name, uuid)`.
    pub fn parse_locator(locator: &str) -> Option<(&str, &str)> {
        let rest = locator.strip_prefix(PHOTOS_SCHEME)?;
        let (library, uuid) = rest.split_once('/')?;
        if library.is_empty() || uuid.is_empty() || uuid.contains('/') {
            return None;
        }
        Some((library, uuid))
    }

    pub fn format_locator(&self, uuid: &str) -> String {
        format!("{PHOTOS_SCHEME}{}/{uuid}", self.library_name())
    }

    fn open_readonly_db(&self) -> Result<Connection, ConnectorError> {
        let db_path = self.database_path();
        if !db_path.is_file() {
            return Err(ConnectorError::InvalidRoot(format!(
                "Apple Photos database not found at '{}'",
                db_path.display()
            )));
        }
        Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|err| ConnectorError::Database(err.to_string()))
    }

    fn load_items(&self, uuid_filter: Option<&str>) -> Result<Vec<PhotosItemRow>, ConnectorError> {
        let conn = self.open_readonly_db()?;
        let asset_cols = table_columns(&conn, "ZASSET")?;
        if !asset_cols.contains("ZUUID") {
            return Err(ConnectorError::Database(
                "ZASSET table is missing required column ZUUID".to_string(),
            ));
        }

        let has_addl_table = !table_columns(&conn, "ZADDITIONALASSETATTRIBUTES")?.is_empty();
        let addl_cols = if has_addl_table {
            table_columns(&conn, "ZADDITIONALASSETATTRIBUTES")?
        } else {
            HashSet::new()
        };

        let dir_expr = if asset_cols.contains("ZDIRECTORY") {
            "a.ZDIRECTORY"
        } else {
            "NULL"
        };
        let filename_expr = if asset_cols.contains("ZFILENAME") {
            "a.ZFILENAME"
        } else {
            "NULL"
        };
        let kind_expr = if asset_cols.contains("ZKIND") {
            "COALESCE(a.ZKIND, 0)"
        } else {
            "0"
        };
        let date_expr = if asset_cols.contains("ZDATECREATED") {
            "a.ZDATECREATED"
        } else {
            "NULL"
        };

        let join_clause = if has_addl_table {
            if asset_cols.contains("ZADDITIONALATTRIBUTES") && addl_cols.contains("Z_PK") {
                "LEFT JOIN ZADDITIONALASSETATTRIBUTES attr ON attr.Z_PK = a.ZADDITIONALATTRIBUTES"
            } else if addl_cols.contains("ZASSET") && asset_cols.contains("Z_PK") {
                "LEFT JOIN ZADDITIONALASSETATTRIBUTES attr ON attr.ZASSET = a.Z_PK"
            } else {
                ""
            }
        } else {
            ""
        };

        let orig_name_expr = if !join_clause.is_empty() && addl_cols.contains("ZORIGINALFILENAME") {
            "attr.ZORIGINALFILENAME"
        } else {
            "NULL"
        };
        let orig_size_expr = if !join_clause.is_empty() && addl_cols.contains("ZORIGINALFILESIZE") {
            "attr.ZORIGINALFILESIZE"
        } else {
            "NULL"
        };

        let mut where_parts = vec!["a.ZUUID IS NOT NULL".to_string(), "a.ZUUID != ''".to_string()];
        if asset_cols.contains("ZTRASHEDSTATE") {
            where_parts.push("COALESCE(a.ZTRASHEDSTATE, 0) = 0".to_string());
        }
        if uuid_filter.is_some() {
            where_parts.push("a.ZUUID = ?1".to_string());
        }

        let sql = format!(
            "SELECT
                 a.ZUUID,
                 {dir_expr},
                 {filename_expr},
                 {kind_expr},
                 {date_expr},
                 {orig_name_expr},
                 {orig_size_expr}
             FROM ZASSET a
             {join_clause}
             WHERE {}
             ORDER BY a.ZUUID ASC",
            where_parts.join(" AND ")
        );

        let mut stmt = conn
            .prepare(&sql)
            .map_err(|err| ConnectorError::Database(err.to_string()))?;

        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<PhotosItemRow> {
            let uuid: String = row.get(0)?;
            let directory: Option<String> = row.get(1)?;
            let filename: Option<String> = row.get(2)?;
            let kind_code: i64 = row.get(3)?;
            let date_created_core_data: Option<f64> = row.get(4)?;
            let original_filename: Option<String> = row.get(5)?;
            let original_file_size: Option<i64> = row.get(6)?;

            let media_kind = match kind_code {
                1 => ItemMediaKind::Video,
                _ => ItemMediaKind::Image,
            };
            let date_created_ns = date_created_core_data
                .map(core_data_secs_to_unix_ns)
                .unwrap_or(0);

            Ok(PhotosItemRow {
                uuid,
                directory,
                filename,
                original_filename,
                original_file_size: original_file_size.and_then(|s| u64::try_from(s).ok()),
                media_kind,
                date_created_ns,
            })
        };

        let mut assets = Vec::new();
        if let Some(uuid) = uuid_filter {
            let rows = stmt
                .query_map([uuid], map_row)
                .map_err(|err| ConnectorError::Database(err.to_string()))?;
            for row in rows {
                assets.push(row.map_err(|err| ConnectorError::Database(err.to_string()))?);
            }
        } else {
            let rows = stmt
                .query_map([], map_row)
                .map_err(|err| ConnectorError::Database(err.to_string()))?;
            for row in rows {
                assets.push(row.map_err(|err| ConnectorError::Database(err.to_string()))?);
            }
        }

        Ok(assets)
    }

    /// Resolve a materialized local file inside the `.photoslibrary` bundle for `asset`:
    /// 1. Full original under `originals/<dir>/<filename>` (or `masters/...`)
    /// 2. Lightweight media-kind-compatible preview/derivative under
    ///    `resources/derivatives/<bucket>/<uuid>*` or `resources/renders/...`
    ///
    /// Ignores non-media sidecars and thumbnail packs (e.g. `.plist`, `.aae`, `.thm`, `.ithmb`)
    /// and never returns image-only derivatives for `ItemMediaKind::Video` assets.
    /// Never opens or triggers downloads of `SF_DATALESS` files.
    fn resolve_local_media_path(&self, asset: &PhotosItemRow) -> Option<PathBuf> {
        let canonical_root = std::fs::canonicalize(&self.root).unwrap_or_else(|_| self.root.clone());
        self.resolve_local_media_path_in_root(&canonical_root, asset, None)
    }

    fn resolve_local_media_path_in_root(
        &self,
        canonical_root: &Path,
        asset: &PhotosItemRow,
        mut preview_cache: Option<&mut HashMap<PathBuf, Vec<(String, PathBuf)>>>,
    ) -> Option<PathBuf> {
        let first_bucket = asset
            .uuid
            .chars()
            .next()
            .map(|c| c.to_ascii_uppercase().to_string());

        // 1. Check originals/ and legacy masters/.
        if let Some(ref filename) = asset.filename {
            let mut candidate_dirs = Vec::new();
            if let Some(ref dir) = asset.directory
                && !dir.is_empty()
            {
                push_unique(&mut candidate_dirs, canonical_root.join("originals").join(dir));
                push_unique(&mut candidate_dirs, canonical_root.join("masters").join(dir));
            }
            if let Some(ref bucket) = first_bucket {
                push_unique(&mut candidate_dirs, canonical_root.join("originals").join(bucket));
            }
            for dir in candidate_dirs {
                let candidate = dir.join(filename);
                if is_materialized_regular_file(&candidate) {
                    return Some(candidate);
                }
            }
        }

        // 2. Check lightweight derivatives / renders matching `<uuid>` with a compatible media extension.
        let mut preview_dirs = Vec::new();
        if let Some(ref dir) = asset.directory
            && !dir.is_empty()
        {
            push_unique(
                &mut preview_dirs,
                canonical_root.join("resources").join("derivatives").join(dir),
            );
            push_unique(
                &mut preview_dirs,
                canonical_root.join("resources").join("renders").join(dir),
            );
        }
        if let Some(ref bucket) = first_bucket {
            push_unique(
                &mut preview_dirs,
                canonical_root.join("resources").join("derivatives").join(bucket),
            );
            push_unique(
                &mut preview_dirs,
                canonical_root.join("resources").join("renders").join(bucket),
            );
        }

        for dir in preview_dirs {
            if let Some(cache) = preview_cache.as_deref_mut() {
                let entries = cache
                    .entry(dir.clone())
                    .or_insert_with(|| load_materialized_preview_entries(&dir));
                if let Some((_, found)) = entries.iter().find(|(name, path)| {
                    matches_asset_uuid(name, &asset.uuid)
                        && is_compatible_preview_file(path, asset.media_kind)
                }) {
                    return Some(found.clone());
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
                    if matches_asset_uuid(name, &asset.uuid)
                        && is_compatible_preview_file(&path, asset.media_kind)
                        && is_materialized_regular_file(&path)
                    {
                        Some(path)
                    } else {
                        None
                    }
                })
                .collect();
            matches.sort();
            if let Some(found) = matches.into_iter().next() {
                return Some(found);
            }
        }

        None
    }

    fn resolve_locator_uuid<'a>(&self, locator: &'a str) -> Result<&'a str, ConnectorError> {
        let Some((lib, uuid)) = Self::parse_locator(locator) else {
            return Err(ConnectorError::InvalidLocator(format!(
                "expected photos://<library-name>/<uuid>, got '{locator}'"
            )));
        };
        let expected_lib = self.library_name();
        if lib != expected_lib {
            return Err(ConnectorError::InvalidLocator(format!(
                "locator '{locator}' belongs to Apple Photos library '{lib}', not '{expected_lib}'"
            )));
        }
        Ok(uuid)
    }
}

impl Connector for ApplePhotosConnector {
    fn kind(&self) -> SourceKind {
        SourceKind::ApplePhotos
    }

    fn scan(&self) -> Result<Vec<ScannedItem>, ConnectorError> {
        let assets = self.load_items(None)?;
        let canonical_root = std::fs::canonicalize(&self.root).unwrap_or_else(|_| self.root.clone());
        let mut preview_cache: HashMap<PathBuf, Vec<(String, PathBuf)>> = HashMap::new();
        let mut items = Vec::with_capacity(assets.len());

        for asset in assets {
            let locator = self.format_locator(&asset.uuid);
            let display_name = asset
                .original_filename
                .clone()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| asset.filename.clone().filter(|s| !s.trim().is_empty()))
                .unwrap_or_else(|| {
                    let ext = match asset.media_kind {
                        ItemMediaKind::Video => "mov",
                        _ => "jpg",
                    };
                    format!("{}.{ext}", asset.uuid)
                });

            if let Some(local_path) =
                self.resolve_local_media_path_in_root(&canonical_root, &asset, Some(&mut preview_cache))
            {
                let meta = std::fs::symlink_metadata(&local_path)?;
                let size_bytes = meta.len();
                let modified_ns = if asset.date_created_ns > 0 {
                    asset.date_created_ns
                } else {
                    meta.modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos() as i64)
                        .unwrap_or(0)
                };
                let metadata_note = format!(
                    "Apple Photos item: {display_name} (uuid={}, kind={})",
                    asset.uuid, asset.media_kind
                );
                items.push(ScannedItem {
                    locator,
                    relative_path: display_name,
                    media_kind: asset.media_kind,
                    size_bytes,
                    modified_ns,
                    cloud_only: false,
                    metadata_note: Some(metadata_note),
                    content_hash_hint: None,
                });
            } else {
                let size_bytes = asset.original_file_size.unwrap_or(0);
                let modified_ns = asset.date_created_ns;
                let hash_hint = LocalFolderConnector::hash_str(&format!(
                    "apple-photos-cloud-only:{}:{}:{}",
                    asset.uuid, size_bytes, modified_ns
                ));
                let metadata_note = format!(
                    "Apple Photos cloud_only item (not downloaded locally): {display_name} (uuid={}, kind={})",
                    asset.uuid, asset.media_kind
                );
                items.push(ScannedItem {
                    locator,
                    relative_path: display_name,
                    media_kind: asset.media_kind,
                    size_bytes,
                    modified_ns,
                    cloud_only: true,
                    metadata_note: Some(metadata_note),
                    content_hash_hint: Some(hash_hint),
                });
            }
        }

        items.sort_by(|a, b| a.locator.cmp(&b.locator));
        Ok(items)
    }

    fn materialize(&self, locator: &str) -> Result<MaterializedItem, ConnectorError> {
        let uuid = self.resolve_locator_uuid(locator)?;
        let assets = self.load_items(Some(uuid))?;
        let asset = assets
            .into_iter()
            .next()
            .ok_or_else(|| ConnectorError::SourceMissing(locator.to_string()))?;

        let Some(local_path) = self.resolve_local_media_path(&asset) else {
            return Err(ConnectorError::CloudOnlyItem(locator.to_string()));
        };
        Ok(MaterializedItem::borrowed(local_path))
    }

    fn inspect(&self, locator: &str) -> Result<ItemSnapshot, ConnectorError> {
        let uuid = self.resolve_locator_uuid(locator)?;
        let assets = self.load_items(Some(uuid))?;
        let asset = assets
            .into_iter()
            .next()
            .ok_or_else(|| ConnectorError::SourceMissing(locator.to_string()))?;

        let Some(local_path) = self.resolve_local_media_path(&asset) else {
            return Err(ConnectorError::CloudOnlyItem(locator.to_string()));
        };
        let mut snap = LocalFolderConnector::inspect_item(&local_path)?;
        if asset.date_created_ns > 0 {
            snap.modified_ns = asset.date_created_ns;
        }
        Ok(snap)
    }

    fn exists(&self, locator: &str) -> Result<bool, ConnectorError> {
        let uuid = self.resolve_locator_uuid(locator)?;
        let assets = self.load_items(Some(uuid))?;
        Ok(!assets.is_empty())
    }

    fn move_within(
        &self,
        from_locator: &str,
        to_locator: &str,
    ) -> Result<ItemSnapshot, ConnectorError> {
        Err(ConnectorError::UnsupportedMutation(format!(
            "Apple Photos libraries are read-only; refusing in-library mutation '{from_locator}' -> '{to_locator}'. Use an export action to copy out to a local folder instead."
        )))
    }
}

fn table_columns(conn: &Connection, table: &str) -> Result<HashSet<String>, ConnectorError> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(|err| ConnectorError::Database(err.to_string()))?;
    let cols = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|err| ConnectorError::Database(err.to_string()))?
        .collect::<rusqlite::Result<HashSet<_>>>()
        .map_err(|err| ConnectorError::Database(err.to_string()))?;
    Ok(cols)
}

fn core_data_secs_to_unix_ns(secs: f64) -> i64 {
    let unix_secs = secs + CORE_DATA_EPOCH_OFFSET_SECS;
    if !unix_secs.is_finite() || unix_secs <= 0.0 {
        return 0;
    }
    (unix_secs * 1_000_000_000.0) as i64
}

fn is_materialized_regular_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    meta.file_type().is_file() && !IcloudDriveConnector::is_dataless_metadata(&meta)
}

fn push_unique(dirs: &mut Vec<PathBuf>, dir: PathBuf) {
    if !dirs.contains(&dir) {
        dirs.push(dir);
    }
}

fn matches_asset_uuid(file_name: &str, uuid: &str) -> bool {
    if file_name.len() < uuid.len() {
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

fn is_compatible_preview_file(path: &Path, media_kind: ItemMediaKind) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    match media_kind {
        ItemMediaKind::Image => matches!(
            ext.to_ascii_lowercase().as_str(),
            "jpg" | "jpeg" | "png" | "heic" | "heif" | "webp" | "gif" | "bmp" | "tif" | "tiff"
        ),
        ItemMediaKind::Video => matches!(
            ext.to_ascii_lowercase().as_str(),
            "mov" | "mp4" | "m4v" | "mkv" | "avi" | "webm" | "3gp" | "mts" | "m2ts"
        ),
        _ => false,
    }
}

fn is_any_supported_preview_file(path: &Path) -> bool {
    is_compatible_preview_file(path, ItemMediaKind::Image)
        || is_compatible_preview_file(path, ItemMediaKind::Video)
}

fn load_materialized_preview_entries(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if !is_any_supported_preview_file(&path) || !is_materialized_regular_file(&path) {
                return None;
            }
            let name = path.file_name()?.to_str()?.to_string();
            Some((name, path))
        })
        .collect();
    out.sort_by(|a, b| a.1.cmp(&b.1));
    out
}
