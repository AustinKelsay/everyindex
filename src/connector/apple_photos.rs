//! Native macOS Apple Photos Connector (ADR 0009).
//!
//! Opens `<library>.photoslibrary/database/Photos.sqlite` strictly read-only
//! (`SQLITE_OPEN_READ_ONLY`), indexes `ZASSET` / `ZADDITIONALASSETATTRIBUTES`
//! under `photos://<library-name>/<uuid>` locators, resolves materialized
//! originals (`originals/<bucket>/<filename>`) or lightweight derivatives
//! (`resources/derivatives/...`) on demand without copying the library, and
//! refuses any in-library mutation.

use crate::connector::{
    Connector, ConnectorError, IcloudDriveConnector, ItemMediaKind, ItemSnapshot,
    LocalFolderConnector, MaterializedItem, ScannedItem, SourceKind,
};
use rusqlite::{Connection, OpenFlags};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, UNIX_EPOCH};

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
    /// schema introspection so repeated `materialize()` / `inspect()` calls skip `PRAGMA table_info`.
    schema_queries: Option<CachedPhotosSchema>,
    /// Fingerprint-validated `resources/derivatives/<bucket>` and `resources/renders/<bucket>`
    /// directory listings cached across `scan()`, `materialize()`, and `inspect()`.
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
        if !db_path.is_file() {
            return Err(ConnectorError::InvalidRoot(format!(
                "Apple Photos database not found at '{}'",
                db_path.display()
            )));
        }
        let conn = Connection::open_with_flags(
            &db_path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .map_err(|err| ConnectorError::Database(err.to_string()))?;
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

            if let Some((_local_path, meta)) =
                resolve_local_media_in_root(&canonical_root, &item, Some(&mut preview_cache))
            {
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
                let metadata_note = format!(
                    "Apple Photos item: {display_name} (uuid={}, kind={})",
                    item.uuid, item.media_kind
                );
                items.push(ScannedItem {
                    locator,
                    relative_path: display_name,
                    media_kind: item.media_kind,
                    size_bytes,
                    modified_ns,
                    cloud_only: false,
                    metadata_note: Some(metadata_note),
                    content_hash_hint: None,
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

struct CachedPreviewDir {
    /// Directory stat fingerprint when this listing was loaded; a mismatch triggers reload.
    fingerprint: Option<DirFingerprint>,
    /// Sorted preview entries indexed by ASCII-lowercased prefix before the first `.` or `_`.
    /// Materialization is validated at selection time so deletions or evictions mid-scan
    /// never return stale paths.
    by_stem: HashMap<String, Vec<(ItemMediaKind, PathBuf)>>,
    /// Sorted fallback listing used only if an Item UUID itself contains `.` or `_`.
    all_entries: Vec<(String, ItemMediaKind, PathBuf)>,
}

fn resolve_local_media_in_root(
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

        // Item 1: scan(), materialize(), and inspect() all agree on _1_102_o.JPEG and size=15.
        let loc1 = format!("photos://SharedBucket/{img1_uuid}");
        let scan1 = scanned.iter().find(|i| i.locator == loc1).unwrap();
        assert!(!scan1.cloud_only);
        assert_eq!(scan1.size_bytes, 15);
        assert_eq!(
            std::fs::canonicalize(photos_conn.materialize(&loc1).unwrap().path()).unwrap(),
            std::fs::canonicalize(&img1_best).unwrap()
        );
        let inspect1 = photos_conn.inspect(&loc1).unwrap();
        assert_eq!(inspect1.size_bytes, scan1.size_bytes);
        assert_eq!(inspect1.modified_ns, scan1.modified_ns);

        // Item 2: symlink in derivatives/ skipped; render fallback resolved consistently.
        let loc2 = format!("photos://SharedBucket/{img2_uuid}");
        let scan2 = scanned.iter().find(|i| i.locator == loc2).unwrap();
        assert!(!scan2.cloud_only);
        assert_eq!(scan2.size_bytes, 18);
        assert_eq!(
            std::fs::canonicalize(photos_conn.materialize(&loc2).unwrap().path()).unwrap(),
            std::fs::canonicalize(&img2_render).unwrap()
        );
        let inspect2 = photos_conn.inspect(&loc2).unwrap();
        assert_eq!(inspect2.size_bytes, scan2.size_bytes);
        assert_eq!(inspect2.modified_ns, scan2.modified_ns);

        // Item 3: paired .mov and .plist ignored for Image -> cloud_only.
        let loc3 = format!("photos://SharedBucket/{img3_uuid}");
        let scan3 = scanned.iter().find(|i| i.locator == loc3).unwrap();
        assert!(scan3.cloud_only);
        assert!(matches!(
            photos_conn.materialize(&loc3),
            Err(ConnectorError::CloudOnlyItem(_))
        ));
        assert!(matches!(
            photos_conn.inspect(&loc3),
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
}
