//! Native macOS Apple Photos Connector (ADR 0009).
//!
//! Opens `<library>.photoslibrary/database/Photos.sqlite` strictly read-only
//! (`SQLITE_OPEN_READ_ONLY`), indexes `ZASSET` / `ZADDITIONALASSETATTRIBUTES`
//! under `photos://<library-name>/<uuid>` locators, resolves materialized
//! originals (`originals/<bucket>/<filename>`) or lightweight derivatives
//! (`resources/derivatives/...`) on demand without copying the library, and
//! refuses any in-library mutation.

use crate::connector::{
    Connector, ConnectorError, ItemMediaKind, LocalFolderConnector, MaterializedItem, MediaHints,
    ScannedItem, SourceKind,
};
use rusqlite::{Connection, OpenFlags};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, UNIX_EPOCH};

mod media;
mod revgeo;

use media::{
    CachedPreviewDir, resolve_image_preview_in_root, resolve_local_media_in_root,
    resolve_still_preview_in_root,
};
use revgeo::extract_place_from_revgeo_bplist;

/// Seconds between Unix epoch (1970-01-01T00:00:00Z) and Apple Core Data epoch (2001-01-01T00:00:00Z).
const CORE_DATA_EPOCH_OFFSET_SECS: f64 = 978_307_200.0;

pub const PHOTOS_SCHEME: &str = "photos://";

#[derive(Clone)]
struct CachedPhotosSchema {
    all_items_sql: String,
    by_uuid_sql: String,
}

#[derive(Default)]
struct PhotosRuntimeCache {
    /// Cached `Photos.sqlite` SELECT queries derived from `ZASSET` / `ZADDITIONALASSETATTRIBUTES`
    /// schema introspection so repeated `materialize()` calls skip `PRAGMA table_info`.
    schema_queries: Option<CachedPhotosSchema>,
    /// Fingerprint-validated `resources/derivatives/<bucket>` and `resources/renders/<bucket>`
    /// directory listings cached across `scan()` and `materialize()`.
    preview_dirs: HashMap<PathBuf, CachedPreviewDir>,
}

pub struct ApplePhotosConnector {
    root: PathBuf,
    cache: Mutex<PhotosRuntimeCache>,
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
        Self {
            root: root.into(),
            cache: Mutex::new(PhotosRuntimeCache::default()),
        }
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
        let stripped = raw.strip_suffix(".photoslibrary").unwrap_or(&raw).trim();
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
        match std::fs::metadata(&db_path) {
            Ok(meta) if meta.is_file() => {}
            Ok(_) => {
                return Err(ConnectorError::InvalidRoot(format!(
                    "Apple Photos database path is not a regular file: '{}'",
                    db_path.display()
                )));
            }
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(ConnectorError::InvalidRoot(format!(
                    "Permission denied reading Apple Photos database '{}'. Grant Full Disk Access to your terminal or agent in System Settings -> Privacy & Security -> Full Disk Access.",
                    db_path.display()
                )));
            }
            Err(_) => {
                return Err(ConnectorError::InvalidRoot(format!(
                    "Apple Photos database not found at '{}'",
                    db_path.display()
                )));
            }
        }
        let conn = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|err| {
            let msg = err.to_string();
            if msg.contains("unable to open database file") || msg.contains("authorization denied") {
                ConnectorError::Database(format!(
                    "{msg} (if reading ~/Pictures/Photos Library.photoslibrary, grant Full Disk Access in System Settings -> Privacy & Security -> Full Disk Access)"
                ))
            } else {
                ConnectorError::Database(msg)
            }
        })?;
        conn.busy_timeout(Duration::from_secs(5))
            .map_err(|err| ConnectorError::Database(err.to_string()))?;
        Ok(conn)
    }

    fn resolve_schema_queries(
        &self,
        conn: &Connection,
        force_refresh: bool,
    ) -> Result<CachedPhotosSchema, ConnectorError> {
        if !force_refresh
            && let Some(cached) = self
                .cache
                .lock()
                .ok()
                .and_then(|c| c.schema_queries.clone())
        {
            return Ok(cached);
        }

        let asset_cols = table_columns(conn, "ZASSET")?;
        if !asset_cols.contains("ZUUID") {
            return Err(ConnectorError::Database(
                "ZASSET table is missing required column ZUUID".to_string(),
            ));
        }

        let addl_cols = table_columns(conn, "ZADDITIONALASSETATTRIBUTES")?;
        let has_addl_table = !addl_cols.is_empty();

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

        let mut base_where = vec![
            "a.ZUUID IS NOT NULL".to_string(),
            "a.ZUUID != ''".to_string(),
        ];
        if asset_cols.contains("ZTRASHEDSTATE") {
            base_where.push("COALESCE(a.ZTRASHEDSTATE, 0) = 0".to_string());
        }
        let all_where = base_where.join(" AND ");
        base_where.push("a.ZUUID = ?1".to_string());
        let uuid_where = base_where.join(" AND ");

        let build_sql = |where_sql: &str| {
            format!(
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
                 WHERE {where_sql}
                 ORDER BY a.ZUUID ASC"
            )
        };

        let schema = CachedPhotosSchema {
            all_items_sql: build_sql(&all_where),
            by_uuid_sql: build_sql(&uuid_where),
        };
        if let Ok(mut cache) = self.cache.lock() {
            cache.schema_queries = Some(schema.clone());
        }
        Ok(schema)
    }

    fn load_items(&self, uuid_filter: Option<&str>) -> Result<Vec<PhotosItemRow>, ConnectorError> {
        let conn = self.open_readonly_db()?;
        let schema = self.resolve_schema_queries(&conn, false)?;
        let sql = if uuid_filter.is_some() {
            &schema.by_uuid_sql
        } else {
            &schema.all_items_sql
        };
        // If `Photos.sqlite` schema changed underneath a long-lived connector, refresh once.
        let mut stmt = match conn.prepare(sql) {
            Ok(stmt) => stmt,
            Err(_) => {
                let refreshed = self.resolve_schema_queries(&conn, true)?;
                let refreshed_sql = if uuid_filter.is_some() {
                    &refreshed.by_uuid_sql
                } else {
                    &refreshed.all_items_sql
                };
                conn.prepare(refreshed_sql)
                    .map_err(|err| ConnectorError::Database(err.to_string()))?
            }
        };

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

    /// Resolve a materialized local file inside the `.photoslibrary` bundle for `item`:
    /// 1. Full original under `originals/<dir>/<filename>` (or `masters/...`)
    /// 2. Lightweight media-kind-compatible preview/derivative under
    ///    `resources/derivatives/<bucket>/<uuid>*` or `resources/renders/...`
    ///
    /// Ignores non-media sidecars and thumbnail packs (e.g. `.plist`, `.aae`, `.thm`, `.ithmb`)
    /// and never returns image-only derivatives for `ItemMediaKind::Video` Items.
    /// Never opens or triggers downloads of `SF_DATALESS` files.
    fn resolve_local_media_path(&self, item: &PhotosItemRow) -> Option<PathBuf> {
        let canonical_root =
            std::fs::canonicalize(&self.root).unwrap_or_else(|_| self.root.clone());
        if let Ok(mut cache) = self.cache.lock() {
            let mut resolved =
                resolve_local_media_in_root(&canonical_root, item, Some(&mut cache.preview_dirs))
                    .map(|(path, _)| path);
            // Fallback clear-and-retry for coarse filesystem mtime granularity when a derivative
            // lands in an already-cached bucket within the same timestamp tick.
            if resolved.is_none() && !cache.preview_dirs.is_empty() {
                cache.preview_dirs.clear();
                resolved = resolve_local_media_in_root(
                    &canonical_root,
                    item,
                    Some(&mut cache.preview_dirs),
                )
                .map(|(path, _)| path);
            }
            return resolved;
        }
        resolve_local_media_in_root(&canonical_root, item, None).map(|(path, _)| path)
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

impl ApplePhotosConnector {
    /// Pixel size, duration, capture timestamp, coordinates, and offline place names per locator
    /// from `ZASSET`, `ZADDITIONALASSETATTRIBUTES`, and `ZMOMENT` for every non-trashed asset,
    /// downloaded or not. Missing tables or columns yield `None`.
    fn load_media_hints(&self) -> Result<HashMap<String, MediaHints>, ConnectorError> {
        let conn = self.open_readonly_db()?;
        let cols = table_columns(&conn, "ZASSET")?;
        let addl_cols = table_columns(&conn, "ZADDITIONALASSETATTRIBUTES")?;
        let moment_cols = table_columns(&conn, "ZMOMENT")?;
        let col = |name: &str| {
            if cols.contains(name) {
                format!("a.{name}")
            } else {
                "NULL".to_string()
            }
        };
        let addl_join = if !addl_cols.is_empty() {
            if cols.contains("ZADDITIONALATTRIBUTES") && addl_cols.contains("Z_PK") {
                "LEFT JOIN ZADDITIONALASSETATTRIBUTES attr ON attr.Z_PK = a.ZADDITIONALATTRIBUTES"
            } else if addl_cols.contains("ZASSET") && cols.contains("Z_PK") {
                "LEFT JOIN ZADDITIONALASSETATTRIBUTES attr ON attr.ZASSET = a.Z_PK"
            } else {
                ""
            }
        } else {
            ""
        };
        let revgeo_expr = if !addl_join.is_empty() && addl_cols.contains("ZREVERSELOCATIONDATA") {
            "attr.ZREVERSELOCATIONDATA"
        } else {
            "NULL"
        };
        let moment_join = if !moment_cols.is_empty()
            && cols.contains("ZMOMENT")
            && moment_cols.contains("Z_PK")
        {
            "LEFT JOIN ZMOMENT m ON m.Z_PK = a.ZMOMENT"
        } else {
            ""
        };
        let moment_title_expr = if !moment_join.is_empty() && moment_cols.contains("ZTITLE") {
            "m.ZTITLE"
        } else {
            "NULL"
        };
        let trashed = if cols.contains("ZTRASHEDSTATE") {
            " AND COALESCE(a.ZTRASHEDSTATE, 0) = 0"
        } else {
            ""
        };
        let sql = format!(
            "SELECT a.ZUUID, {}, {}, {}, {}, {}, {}, {revgeo_expr}, {moment_title_expr}
             FROM ZASSET a
             {addl_join}
             {moment_join}
             WHERE a.ZUUID IS NOT NULL AND a.ZUUID != ''{trashed}",
            col("ZWIDTH"),
            col("ZHEIGHT"),
            col("ZDURATION"),
            col("ZDATECREATED"),
            col("ZLATITUDE"),
            col("ZLONGITUDE"),
        );
        let db_err = |err: rusqlite::Error| ConnectorError::Database(err.to_string());
        let mut stmt = conn.prepare(&sql).map_err(db_err)?;
        let rows = stmt
            .query_map([], |row| {
                let uuid: String = row.get(0)?;
                let width: Option<i64> = row.get(1)?;
                let height: Option<i64> = row.get(2)?;
                let duration_secs: Option<f64> = row.get(3)?;
                let date_created: Option<f64> = row.get(4)?;
                let latitude: Option<f64> = row.get(5)?;
                let longitude: Option<f64> = row.get(6)?;
                let revgeo_blob: Option<Vec<u8>> = row.get(7)?;
                let moment_title: Option<String> = row.get(8)?;
                Ok((
                    uuid,
                    width,
                    height,
                    duration_secs,
                    date_created,
                    latitude,
                    longitude,
                    revgeo_blob,
                    moment_title,
                ))
            })
            .map_err(db_err)?;
        let positive = |v: Option<i64>| v.and_then(|v| u32::try_from(v).ok()).filter(|v| *v > 0);
        let mut hints = HashMap::new();
        for row in rows {
            let (
                uuid,
                width,
                height,
                duration_secs,
                date_created,
                latitude,
                longitude,
                revgeo_blob,
                moment_title,
            ) = row.map_err(db_err)?;
            let captured_at_ns = date_created
                .map(core_data_secs_to_unix_ns)
                .filter(|&ns| ns > 0);
            // Apple Photos uses -180.0 as its "no location" sentinel.
            let coords = match (latitude, longitude) {
                (Some(lat), Some(lon))
                    if lat.is_finite()
                        && lon.is_finite()
                        && (-90.0..=90.0).contains(&lat)
                        && (-180.0..=180.0).contains(&lon)
                        && !(lat == -180.0 || lon == -180.0) =>
                {
                    Some((lat, lon))
                }
                _ => None,
            };
            let place_name = revgeo_blob
                .as_deref()
                .and_then(extract_place_from_revgeo_bplist)
                .or_else(|| {
                    moment_title
                        .map(|t| t.trim().to_string())
                        .filter(|t| !t.is_empty())
                });
            let hint = MediaHints {
                width: positive(width),
                height: positive(height),
                duration_ms: duration_secs
                    .filter(|d| d.is_finite() && *d > 0.0)
                    .map(|d| (d * 1000.0).round() as i64),
                captured_at_ns,
                latitude: coords.map(|(lat, _)| lat),
                longitude: coords.map(|(_, lon)| lon),
                place_name,
            };
            if hint != MediaHints::default() {
                hints.insert(self.format_locator(&uuid), hint);
            }
        }
        Ok(hints)
    }
}

impl Connector for ApplePhotosConnector {
    fn kind(&self) -> SourceKind {
        SourceKind::ApplePhotos
    }

    fn scan(&self) -> Result<Vec<ScannedItem>, ConnectorError> {
        let photos_items = self.load_items(None)?;
        let canonical_root =
            std::fs::canonicalize(&self.root).unwrap_or_else(|_| self.root.clone());
        let mut preview_cache: HashMap<PathBuf, CachedPreviewDir> = HashMap::new();
        let mut items = Vec::with_capacity(photos_items.len());

        for item in photos_items {
            let locator = self.format_locator(&item.uuid);
            let display_name = item
                .original_filename
                .clone()
                .filter(|s| !s.trim().is_empty())
                .or_else(|| item.filename.clone().filter(|s| !s.trim().is_empty()))
                .unwrap_or_else(|| {
                    let ext = match item.media_kind {
                        ItemMediaKind::Video => "mov",
                        _ => "jpg",
                    };
                    format!("{}.{ext}", item.uuid)
                });

            let local =
                resolve_local_media_in_root(&canonical_root, &item, Some(&mut preview_cache))
                    .map(|found| (found, false))
                    .or_else(|| {
                        resolve_still_preview_in_root(&canonical_root, &item)
                            .map(|found| (found, true))
                    });
            if let Some(((_local_path, meta), still_preview)) = local {
                let size_bytes = meta.len();
                let modified_ns = if item.date_created_ns > 0 {
                    item.date_created_ns
                } else {
                    meta.modified()
                        .ok()
                        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                        .map(|d| d.as_nanos() as i64)
                        .unwrap_or(0)
                };
                let metadata_note = if still_preview {
                    format!(
                        "Apple Photos item: {display_name} (uuid={}, kind={}; only a still preview is local)",
                        item.uuid, item.media_kind
                    )
                } else {
                    format!(
                        "Apple Photos item: {display_name} (uuid={}, kind={})",
                        item.uuid, item.media_kind
                    )
                };
                items.push(ScannedItem {
                    locator,
                    relative_path: display_name,
                    media_kind: item.media_kind,
                    size_bytes,
                    modified_ns,
                    cloud_only: false,
                    metadata_note: Some(metadata_note),
                    content_hash_hint: None,
                    still_preview,
                });
            } else {
                let size_bytes = item.original_file_size.unwrap_or(0);
                let modified_ns = item.date_created_ns;
                let hash_hint = LocalFolderConnector::hash_str(&format!(
                    "apple-photos-cloud-only:{}:{}:{}",
                    item.uuid, size_bytes, modified_ns
                ));
                let metadata_note = format!(
                    "Apple Photos cloud_only item (not downloaded locally): {display_name} (uuid={}, kind={})",
                    item.uuid, item.media_kind
                );
                items.push(ScannedItem {
                    locator,
                    relative_path: display_name,
                    media_kind: item.media_kind,
                    size_bytes,
                    modified_ns,
                    cloud_only: true,
                    metadata_note: Some(metadata_note),
                    content_hash_hint: Some(hash_hint),
                    still_preview: false,
                });
            }
        }

        if let Ok(mut cache) = self.cache.lock() {
            cache.preview_dirs = preview_cache;
        }

        items.sort_by(|a, b| a.locator.cmp(&b.locator));
        Ok(items)
    }

    fn materialize(&self, locator: &str) -> Result<MaterializedItem, ConnectorError> {
        let uuid = self.resolve_locator_uuid(locator)?;
        // Always revalidate against current `Photos.sqlite` metadata (using cached schema SQL)
        // and priority-ordered resolution (`originals/` before fingerprint-validated cached
        // derivative buckets) so newly downloaded originals, renames, or trashed assets take
        // effect immediately.
        let assets = self.load_items(Some(uuid))?;
        let asset = assets
            .into_iter()
            .next()
            .ok_or_else(|| ConnectorError::SourceMissing(locator.to_string()))?;

        let local_path = self.resolve_local_media_path(&asset).or_else(|| {
            let root = std::fs::canonicalize(&self.root).unwrap_or_else(|_| self.root.clone());
            resolve_still_preview_in_root(&root, &asset).map(|(path, _)| path)
        });
        let Some(local_path) = local_path else {
            return Err(ConnectorError::CloudOnlyItem(locator.to_string()));
        };
        Ok(MaterializedItem::borrowed(local_path))
    }

    fn materialize_preview(&self, locator: &str) -> Result<MaterializedItem, ConnectorError> {
        let uuid = self.resolve_locator_uuid(locator)?;
        let assets = self.load_items(Some(uuid))?;
        let asset = assets
            .into_iter()
            .next()
            .ok_or_else(|| ConnectorError::SourceMissing(locator.to_string()))?;

        let root = std::fs::canonicalize(&self.root).unwrap_or_else(|_| self.root.clone());
        if asset.media_kind == ItemMediaKind::Image {
            let preview = if let Ok(mut cache) = self.cache.lock() {
                resolve_image_preview_in_root(&root, &asset, Some(&mut cache.preview_dirs))
                    .map(|(path, _)| path)
            } else {
                resolve_image_preview_in_root(&root, &asset, None).map(|(path, _)| path)
            };
            if let Some(path) = preview {
                return Ok(MaterializedItem::borrowed(path));
            }
        }

        let local_path = self
            .resolve_local_media_path(&asset)
            .or_else(|| resolve_still_preview_in_root(&root, &asset).map(|(path, _)| path));
        let Some(local_path) = local_path else {
            return Err(ConnectorError::CloudOnlyItem(locator.to_string()));
        };
        Ok(MaterializedItem::borrowed(local_path))
    }

    fn media_hints(&self) -> Result<HashMap<String, MediaHints>, ConnectorError> {
        self.load_media_hints()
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;
    use tempfile::TempDir;

    fn make_item(
        uuid: &str,
        dir: &str,
        filename: &str,
        media_kind: ItemMediaKind,
    ) -> PhotosItemRow {
        PhotosItemRow {
            uuid: uuid.to_string(),
            directory: Some(dir.to_string()),
            filename: Some(filename.to_string()),
            original_filename: Some(filename.to_string()),
            original_file_size: Some(1234),
            media_kind,
            date_created_ns: 1_700_000_000_000_000_000,
        }
    }

    #[test]
    fn cached_resolver_skips_deleted_derivative_and_falls_back_to_render_or_cloud_only() {
        let tmp = TempDir::new().unwrap();
        let lib = tmp.path().join("Churn.photoslibrary");
        let deriv_a = lib.join("resources/derivatives/A");
        let renders_a = lib.join("resources/renders/A");
        std::fs::create_dir_all(&deriv_a).unwrap();
        std::fs::create_dir_all(&renders_a).unwrap();

        let item1 = make_item(
            "A1111111-1111-1111-1111-111111111111",
            "A",
            "one.heic",
            ItemMediaKind::Image,
        );
        let item2 = make_item(
            "A2222222-2222-2222-2222-222222222222",
            "A",
            "two.heic",
            ItemMediaKind::Image,
        );

        let deriv1 = deriv_a.join(format!("{}_1_105_c.jpeg", item1.uuid));
        let deriv2 = deriv_a.join(format!("{}_1_105_c.jpeg", item2.uuid));
        let render2 = renders_a.join(format!("{}_render.jpeg", item2.uuid));
        std::fs::write(&deriv1, b"img1").unwrap();
        std::fs::write(&deriv2, b"img2-deriv").unwrap();
        std::fs::write(&render2, b"img2-render").unwrap();

        let canonical_root = std::fs::canonicalize(&lib).unwrap();
        let mut cache = HashMap::new();

        // Populate bucket 'A' cache via item1.
        let (path1, meta1) =
            resolve_local_media_in_root(&canonical_root, &item1, Some(&mut cache)).unwrap();
        assert_eq!(path1, std::fs::canonicalize(&deriv1).unwrap());
        assert_eq!(meta1.len(), 4);

        // Simulate photolibraryd pruning item2's derivative after the bucket listing was cached.
        std::fs::remove_file(&deriv2).unwrap();

        // Cached resolver MUST skip the deleted derivative and select the existing render,
        // matching the uncached resolver identically.
        let (cached_path2, cached_meta2) =
            resolve_local_media_in_root(&canonical_root, &item2, Some(&mut cache)).unwrap();
        let (uncached_path2, _) =
            resolve_local_media_in_root(&canonical_root, &item2, None).unwrap();
        assert_eq!(cached_path2, std::fs::canonicalize(&render2).unwrap());
        assert_eq!(cached_path2, uncached_path2);
        assert_eq!(cached_meta2.len(), 11);

        // Delete the remaining render too: resolver degrades cleanly to None (cloud_only).
        std::fs::remove_file(&render2).unwrap();
        assert!(resolve_local_media_in_root(&canonical_root, &item2, Some(&mut cache)).is_none());
    }

    #[test]
    fn shared_bucket_cache_matches_materialize_and_inspect_across_edge_cases() {
        let tmp = TempDir::new().unwrap();
        let lib = tmp.path().join("SharedBucket.photoslibrary");
        let db_dir = lib.join("database");
        let deriv_a = lib.join("resources/derivatives/A");
        let renders_a = lib.join("resources/renders/A");
        std::fs::create_dir_all(&db_dir).unwrap();
        std::fs::create_dir_all(&deriv_a).unwrap();
        std::fs::create_dir_all(&renders_a).unwrap();

        // Multiple Items share bucket 'A':
        // 1. Image with lexicographical tie-break (_1_102_o.JPEG before _1_105_c.jpeg), plus paired Live Photo .mov and prefix collision.
        let img1_uuid = "A1111111-1111-1111-1111-111111111111";
        let img1_best = deriv_a.join(format!("{img1_uuid}_1_102_o.JPEG"));
        let img1_other = deriv_a.join(format!("{img1_uuid}_1_105_c.jpeg"));
        std::fs::write(&img1_best, b"best-derivative").unwrap();
        std::fs::write(&img1_other, b"smaller").unwrap();
        std::fs::write(
            deriv_a.join(format!("{img1_uuid}_3.mov")),
            b"live-photo-mov",
        )
        .unwrap();
        std::fs::write(
            deriv_a.join(format!("{img1_uuid}X.jpeg")),
            b"prefix-collision",
        )
        .unwrap();
        std::fs::write(deriv_a.join(format!("{img1_uuid}.aae")), b"sidecar").unwrap();

        // 2. Image whose derivative is a symlink (must be rejected) with a valid lowercase-uuid render fallback.
        let img2_uuid = "A2222222-2222-2222-2222-222222222222";
        let external_target = tmp.path().join("outside.jpeg");
        std::fs::write(&external_target, b"outside").unwrap();
        symlink(&external_target, deriv_a.join(format!("{img2_uuid}.jpeg"))).unwrap();
        let img2_render = renders_a.join(format!("{}_render.HEIC", img2_uuid.to_ascii_lowercase()));
        std::fs::write(&img2_render, b"valid-render-bytes").unwrap();

        // 3. Image with only a paired Live Photo .mov and .plist (must stay cloud_only).
        let img3_uuid = "A3333333-3333-3333-3333-333333333333";
        std::fs::write(deriv_a.join(format!("{img3_uuid}_3.mov")), b"live-mov-only").unwrap();
        std::fs::write(renders_a.join(format!("{img3_uuid}.plist")), b"<plist/>").unwrap();

        let conn = Connection::open(db_dir.join("Photos.sqlite")).unwrap();
        conn.execute_batch(&format!(
            r#"
            CREATE TABLE ZASSET (
                Z_PK INTEGER PRIMARY KEY,
                ZUUID TEXT NOT NULL,
                ZDIRECTORY TEXT,
                ZFILENAME TEXT,
                ZKIND INTEGER NOT NULL,
                ZDATECREATED REAL,
                ZTRASHEDSTATE INTEGER DEFAULT 0
            );
            INSERT INTO ZASSET VALUES
                (1, '{img1_uuid}', 'A', '{img1_uuid}.heic', 0, 760000000.0, 0),
                (2, '{img2_uuid}', 'A', '{img2_uuid}.heic', 0, 760000100.0, 0),
                (3, '{img3_uuid}', 'A', '{img3_uuid}.heic', 0, 760000200.0, 0);
            "#
        ))
        .unwrap();

        let photos_conn = ApplePhotosConnector::new(&lib);
        let scanned = photos_conn.scan().unwrap();
        assert_eq!(scanned.len(), 3);

        // Item 1: scan() and materialize() agree on _1_102_o.JPEG and size=15.
        let loc1 = format!("photos://SharedBucket/{img1_uuid}");
        let scan1 = scanned.iter().find(|i| i.locator == loc1).unwrap();
        assert!(!scan1.cloud_only);
        assert_eq!(scan1.size_bytes, 15);
        assert_eq!(
            std::fs::canonicalize(photos_conn.materialize(&loc1).unwrap().path()).unwrap(),
            std::fs::canonicalize(&img1_best).unwrap()
        );

        // Item 2: symlink in derivatives/ skipped; render fallback resolved consistently.
        let loc2 = format!("photos://SharedBucket/{img2_uuid}");
        let scan2 = scanned.iter().find(|i| i.locator == loc2).unwrap();
        assert!(!scan2.cloud_only);
        assert_eq!(scan2.size_bytes, 18);
        assert_eq!(
            std::fs::canonicalize(photos_conn.materialize(&loc2).unwrap().path()).unwrap(),
            std::fs::canonicalize(&img2_render).unwrap()
        );

        // Item 3: paired .mov and .plist ignored for Image -> cloud_only.
        let loc3 = format!("photos://SharedBucket/{img3_uuid}");
        let scan3 = scanned.iter().find(|i| i.locator == loc3).unwrap();
        assert!(scan3.cloud_only);
        assert!(matches!(
            photos_conn.materialize(&loc3),
            Err(ConnectorError::CloudOnlyItem(_))
        ));
    }

    #[test]
    fn caches_schema_and_buckets_and_revalidates_on_promotion_eviction_or_trash() {
        let tmp = tempfile::tempdir().unwrap();
        let lib = tmp.path().join("CacheLib.photoslibrary");
        let db_path = lib.join("database").join("Photos.sqlite");
        let uuid = "A1B2C3D4-1111-2222-3333-444455556666";
        let orig_dir = lib.join("originals").join("A");
        let deriv_dir = lib.join("resources").join("derivatives").join("A");
        std::fs::create_dir_all(&orig_dir).unwrap();
        std::fs::create_dir_all(&deriv_dir).unwrap();
        let deriv_file = deriv_dir.join(format!("{uuid}_1_105_c.jpeg"));
        std::fs::write(&deriv_file, b"initial-derivative").unwrap();

        let db_dir = db_path.parent().unwrap();
        std::fs::create_dir_all(db_dir).unwrap();
        let conn = Connection::open(&db_path).unwrap();
        conn.execute_batch(
            "CREATE TABLE ZASSET (
                 Z_PK INTEGER PRIMARY KEY,
                 ZUUID TEXT,
                 ZDIRECTORY TEXT,
                 ZFILENAME TEXT,
                 ZKIND INTEGER,
                 ZDATECREATED REAL,
                 ZTRASHEDSTATE INTEGER,
                 ZADDITIONALATTRIBUTES INTEGER
             );
             CREATE TABLE ZADDITIONALASSETATTRIBUTES (
                 Z_PK INTEGER PRIMARY KEY,
                 ZORIGINALFILENAME TEXT,
                 ZORIGINALFILESIZE INTEGER
             );",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ZADDITIONALASSETATTRIBUTES VALUES (1, 'photo.jpg', 14)",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO ZASSET VALUES (1, ?1, 'A', ?2, 0, 700000000.0, 0, 1)",
            rusqlite::params![uuid, format!("{uuid}.jpg")],
        )
        .unwrap();
        drop(conn);

        let connector = ApplePhotosConnector::new(&lib);
        let scanned = connector.scan().unwrap();
        assert_eq!(scanned.len(), 1);
        assert!(!scanned[0].cloud_only);

        {
            let cache = connector.cache.lock().unwrap();
            assert!(cache.schema_queries.is_some());
            assert!(!cache.preview_dirs.is_empty());
        }

        // Initially resolves the derivative.
        let locator = format!("photos://CacheLib/{uuid}");
        assert_eq!(
            std::fs::canonicalize(connector.materialize(&locator).unwrap().path()).unwrap(),
            std::fs::canonicalize(&deriv_file).unwrap()
        );

        // When a higher-priority original becomes locally available, materialize() MUST promote to it.
        let orig_file = orig_dir.join(format!("{uuid}.jpg"));
        std::fs::write(&orig_file, b"full-original-bytes").unwrap();
        assert_eq!(
            std::fs::canonicalize(connector.materialize(&locator).unwrap().path()).unwrap(),
            std::fs::canonicalize(&orig_file).unwrap()
        );

        // Evict original and derivative -> cloud_only.
        std::fs::remove_file(&orig_file).unwrap();
        std::fs::remove_file(&deriv_file).unwrap();
        assert!(matches!(
            connector.materialize(&locator),
            Err(ConnectorError::CloudOnlyItem(_))
        ));

        // New derivative in the cached bucket is discovered cleanly via fingerprint/fallback refresh.
        let deriv_file2 = deriv_dir.join(format!("{uuid}_1_102_o.jpeg"));
        std::fs::write(&deriv_file2, b"fresh-derivative").unwrap();
        assert_eq!(
            std::fs::canonicalize(connector.materialize(&locator).unwrap().path()).unwrap(),
            std::fs::canonicalize(&deriv_file2).unwrap()
        );

        // Trashing the asset in Photos.sqlite invalidates resolution immediately.
        let conn2 = Connection::open(&db_path).unwrap();
        conn2
            .execute(
                "UPDATE ZASSET SET ZTRASHEDSTATE = 1 WHERE ZUUID = ?1",
                [uuid],
            )
            .unwrap();
        drop(conn2);
        assert!(matches!(
            connector.materialize(&locator),
            Err(ConnectorError::SourceMissing(_))
        ));
    }

    #[test]
    fn masters_thumbnails_and_video_stills_stand_in_when_no_original_is_local() {
        let tmp = TempDir::new().unwrap();
        let lib = tmp.path().join("Stills.photoslibrary");
        let db_dir = lib.join("database");
        let masters_b = lib.join("resources/derivatives/masters/B");
        let cvt_b = lib.join("resources/derivatives/cvt/B");
        let orig_b = lib.join("originals/B");
        for dir in [&db_dir, &masters_b, &cvt_b, &orig_b] {
            std::fs::create_dir_all(dir).unwrap();
        }

        // 1. Image whose only local file is a small masters thumbnail.
        let img = "B1111111-1111-1111-1111-111111111111";
        let img_thumb = masters_b.join(format!("{img}_4_5005_c.jpeg"));
        std::fs::write(&img_thumb, b"thumb").unwrap();
        // 2. Video with a masters poster and timed frames: the poster wins.
        let vid_poster = "B2222222-2222-2222-2222-222222222222";
        let poster = masters_b.join(format!("{vid_poster}_4_5005_c.jpeg"));
        std::fs::write(&poster, b"poster").unwrap();
        let frames_2 = cvt_b.join(vid_poster);
        std::fs::create_dir_all(&frames_2).unwrap();
        std::fs::write(frames_2.join(format!("{vid_poster}_cvt_t0000.jpeg")), b"f0").unwrap();
        // 3. Video with only timed frames: the middle one stands in.
        let vid_frames = "B3333333-3333-3333-3333-333333333333";
        let frames_3 = cvt_b.join(vid_frames);
        std::fs::create_dir_all(&frames_3).unwrap();
        for t in ["0000", "0005", "0010"] {
            std::fs::write(
                frames_3.join(format!("{vid_frames}_cvt_t{t}.jpeg")),
                b"frame",
            )
            .unwrap();
        }
        // 4. Video with nothing local stays cloud_only.
        let vid_none = "B4444444-4444-4444-4444-444444444444";
        // 5. Video whose original is local: the original wins over its poster.
        let vid_local = "B5555555-5555-5555-5555-555555555555";
        let original = orig_b.join(format!("{vid_local}.mov"));
        std::fs::write(&original, b"full-video").unwrap();
        std::fs::write(
            masters_b.join(format!("{vid_local}_4_5005_c.jpeg")),
            b"poster",
        )
        .unwrap();

        let conn = Connection::open(db_dir.join("Photos.sqlite")).unwrap();
        conn.execute_batch(&format!(
            r#"
            CREATE TABLE ZASSET (
                Z_PK INTEGER PRIMARY KEY,
                ZUUID TEXT NOT NULL,
                ZDIRECTORY TEXT,
                ZFILENAME TEXT,
                ZKIND INTEGER NOT NULL,
                ZDATECREATED REAL,
                ZTRASHEDSTATE INTEGER DEFAULT 0
            );
            INSERT INTO ZASSET VALUES
                (1, '{img}', 'B', '{img}.heic', 0, 760000000.0, 0),
                (2, '{vid_poster}', 'B', '{vid_poster}.mov', 1, 760000100.0, 0),
                (3, '{vid_frames}', 'B', '{vid_frames}.mov', 1, 760000200.0, 0),
                (4, '{vid_none}', 'B', '{vid_none}.mov', 1, 760000300.0, 0),
                (5, '{vid_local}', 'B', '{vid_local}.mov', 1, 760000400.0, 0);
            "#
        ))
        .unwrap();
        drop(conn);

        let photos = ApplePhotosConnector::new(&lib);
        let scanned = photos.scan().unwrap();
        assert_eq!(scanned.len(), 5);
        let check = |uuid: &str, expect: Option<(&Path, bool)>| {
            let locator = format!("photos://Stills/{uuid}");
            let item = scanned.iter().find(|i| i.locator == locator).unwrap();
            match expect {
                Some((path, still)) => {
                    assert!(!item.cloud_only, "{uuid}");
                    assert_eq!(item.still_preview, still, "{uuid}");
                    assert_eq!(
                        item.size_bytes,
                        std::fs::metadata(path).unwrap().len(),
                        "{uuid}"
                    );
                    assert_eq!(
                        std::fs::canonicalize(photos.materialize(&locator).unwrap().path())
                            .unwrap(),
                        std::fs::canonicalize(path).unwrap(),
                        "{uuid}"
                    );
                }
                None => {
                    assert!(item.cloud_only && !item.still_preview, "{uuid}");
                    assert!(matches!(
                        photos.materialize(&locator),
                        Err(ConnectorError::CloudOnlyItem(_))
                    ));
                }
            }
        };
        check(img, Some((&img_thumb, false)));
        check(vid_poster, Some((&poster, true)));
        check(
            vid_frames,
            Some((&frames_3.join(format!("{vid_frames}_cvt_t0005.jpeg")), true)),
        );
        check(vid_none, None);
        check(vid_local, Some((&original, false)));

        // A still preview keeps its Item's media kind but is interpreted as an Image.
        let still = scanned
            .iter()
            .find(|i| i.locator.ends_with(vid_poster))
            .unwrap();
        assert_eq!(still.media_kind, ItemMediaKind::Video);
        assert_eq!(still.for_interpretation().media_kind, ItemMediaKind::Image);
        assert!(
            still
                .metadata_note
                .as_deref()
                .unwrap()
                .contains("only a still preview is local")
        );
        let full = scanned
            .iter()
            .find(|i| i.locator.ends_with(vid_local))
            .unwrap();
        assert_eq!(full.for_interpretation().media_kind, ItemMediaKind::Video);
    }

    #[test]
    fn media_hints_read_size_and_duration_for_every_asset_downloaded_or_not() {
        let tmp = TempDir::new().unwrap();
        let lib = tmp.path().join("Hints.photoslibrary");
        let db_dir = lib.join("database");
        std::fs::create_dir_all(&db_dir).unwrap();
        let conn = Connection::open(db_dir.join("Photos.sqlite")).unwrap();
        conn.execute_batch(
            r#"
            CREATE TABLE ZASSET (
                Z_PK INTEGER PRIMARY KEY,
                ZUUID TEXT NOT NULL,
                ZKIND INTEGER NOT NULL,
                ZWIDTH INTEGER,
                ZHEIGHT INTEGER,
                ZDURATION REAL,
                ZTRASHEDSTATE INTEGER DEFAULT 0
            );
            INSERT INTO ZASSET VALUES
                (1, 'C1111111-1111-1111-1111-111111111111', 0, 4032, 3024, 0.0, 0),
                (2, 'C2222222-2222-2222-2222-222222222222', 1, 1080, 1920, 12.25, 0),
                (3, 'C3333333-3333-3333-3333-333333333333', 0, 0, 0, NULL, 0),
                (4, 'C4444444-4444-4444-4444-444444444444', 0, 800, 600, 0.0, 1);
            "#,
        )
        .unwrap();
        drop(conn);

        let hints = ApplePhotosConnector::new(&lib).media_hints().unwrap();
        let hint = |uuid: &str| hints.get(&format!("photos://Hints/{uuid}")).cloned();
        assert_eq!(
            hint("C1111111-1111-1111-1111-111111111111"),
            Some(MediaHints {
                width: Some(4032),
                height: Some(3024),
                duration_ms: None,
                ..MediaHints::default()
            })
        );
        assert_eq!(
            hint("C2222222-2222-2222-2222-222222222222"),
            Some(MediaHints {
                width: Some(1080),
                height: Some(1920),
                duration_ms: Some(12_250),
                ..MediaHints::default()
            })
        );
        // No usable values, or trashed: no hint.
        assert_eq!(hint("C3333333-3333-3333-3333-333333333333"), None);
        assert_eq!(hint("C4444444-4444-4444-4444-444444444444"), None);

        // Older schemas without the columns give no hints rather than an error.
        let old = tmp.path().join("Old.photoslibrary");
        std::fs::create_dir_all(old.join("database")).unwrap();
        Connection::open(old.join("database/Photos.sqlite"))
            .unwrap()
            .execute_batch(
                "CREATE TABLE ZASSET (Z_PK INTEGER PRIMARY KEY, ZUUID TEXT NOT NULL);
                 INSERT INTO ZASSET VALUES (1, 'D1111111-1111-1111-1111-111111111111');",
            )
            .unwrap();
        assert!(
            ApplePhotosConnector::new(&old)
                .media_hints()
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn materialize_preview_prefers_local_jpeg_derivative_over_heic_original() {
        let tmp = TempDir::new().unwrap();
        let lib = tmp.path().join("Preview.photoslibrary");
        std::fs::create_dir_all(lib.join("database")).unwrap();
        std::fs::create_dir_all(lib.join("originals/A")).unwrap();
        std::fs::create_dir_all(lib.join("resources/derivatives/A")).unwrap();

        let uuid_both = "A1111111-1111-1111-1111-111111111111";
        let uuid_orig_only = "A2222222-2222-2222-2222-222222222222";
        let orig_both = lib.join(format!("originals/A/{uuid_both}.heic"));
        let deriv_both = lib.join(format!("resources/derivatives/A/{uuid_both}_1_105_c.jpeg"));
        let orig_only = lib.join(format!("originals/A/{uuid_orig_only}.heic"));
        std::fs::write(&orig_both, b"fake-heic-original").unwrap();
        std::fs::write(&deriv_both, b"fake-jpeg-preview").unwrap();
        std::fs::write(&orig_only, b"fake-heic-only").unwrap();

        Connection::open(lib.join("database/Photos.sqlite"))
            .unwrap()
            .execute_batch(&format!(
                "CREATE TABLE ZASSET (
                    Z_PK INTEGER PRIMARY KEY,
                    ZUUID TEXT NOT NULL,
                    ZDIRECTORY TEXT,
                    ZFILENAME TEXT,
                    ZKIND INTEGER,
                    ZTRASHEDSTATE INTEGER DEFAULT 0
                );
                INSERT INTO ZASSET VALUES
                    (1, '{uuid_both}', 'A', '{uuid_both}.heic', 0, 0),
                    (2, '{uuid_orig_only}', 'A', '{uuid_orig_only}.heic', 0, 0);"
            ))
            .unwrap();

        let connector = ApplePhotosConnector::new(&lib);
        let loc_both = format!("photos://Preview/{uuid_both}");
        let loc_only = format!("photos://Preview/{uuid_orig_only}");

        // Full materialize still returns the original HEIC; materialize_preview returns the JPEG derivative.
        assert_eq!(
            connector.materialize(&loc_both).unwrap().path(),
            std::fs::canonicalize(&orig_both).unwrap()
        );
        assert_eq!(
            connector.materialize_preview(&loc_both).unwrap().path(),
            std::fs::canonicalize(&deriv_both).unwrap()
        );
        // When no derivative exists, materialize_preview falls back cleanly to the original.
        assert_eq!(
            connector.materialize_preview(&loc_only).unwrap().path(),
            std::fs::canonicalize(&orig_only).unwrap()
        );
    }
}
