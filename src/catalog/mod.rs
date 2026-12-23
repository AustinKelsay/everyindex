//! The local **Catalog**: Item locators, Segment timestamps, Interpretations, and
//! Decisions in SQLite + FTS5 + sqlite-vec (ADRs 0002, 0008).
//!
//! [`Catalog`] is the single deep Interface over the index. Callers open one with
//! [`Catalog::open`], register **Sources**, sync them through their **Connectors**
//! and **Interpreters**, then search for compact **Matches**, **Peek** at one, and
//! evaluate or filter by **Decisions**. The Catalog never copies source Items; it
//! stores locators and Interpretations only.
//!
//! This file holds `Catalog::open`, configuration, and Source registration.
//! Public DTOs and each responsibility behind the Interface live in private
//! submodules (`types` re-exported here; the rest add methods to `Catalog`):
//!
//! | Module | Responsibility |
//! | --- | --- |
//! | `types` | Public DTOs, `CatalogError`, query/peek/triage builders |
//! | `schema` | SQLite/FTS5/sqlite-vec DDL and additive migrations |
//! | `items` | Item/locator resolution and Source/Connector lookup |
//! | `sync` | Source sync, change detection, `interpreter_runs` ledger |
//! | `backfill` | Interpretation upgrades for unchanged Items |
//! | `interpretations` | Computing and persisting Segments, text, OCR, transcripts, embeddings |
//! | `text_embedding` | Opt-in `text_embedding` stage: chunk stored text, embed, store dense vectors |
//! | `media_facts` | `media_facts` stage: width, height, duration, has-audio, format for search filters |
//! | `search` | FTS5 lexical + sqlite-vec visual retrieval, RRF fusion, Decision and media filters |
//! | `peek` | Bounded Peek views of one Match |
//! | `triage` | Decision model evaluation, Decision persistence, triage ranking |
//! | `snippet` | Bounded text shaping for snippets and excerpts |

mod backfill;
mod directory;
mod directory_suggest;
mod interpretations;
pub(crate) mod items;
mod maintenance;
mod media_facts;
mod peek;
mod schema;
pub(crate) mod search;
mod snippet;
mod sync;
mod text_embedding;
mod triage;
mod types;

pub use directory::{
    DirectoryCardBinding, DirectoryCardMap, DirectoryOverlay, DirectoryOverlayCard,
};
pub use directory_suggest::{
    DEFAULT_SUGGEST_LIMIT, DirectoryExistingIndex, DirectoryInventorySnapshot,
    DirectoryOverlayBindingHint, DirectorySuggestOptions, DirectorySuggestReport,
    DirectorySuggestion, DirectorySuggestionKind, DirectoryV1Card, DirectoryV1Document,
    MAX_SUGGEST_LIMIT,
};
pub use maintenance::{CompactReport, SourceStats};
pub use schema::CURRENT_SCHEMA_VERSION;
pub use search::time_place::parse_date_bound;
pub use triage::triage_texts;
pub use types::*;

use schema::initialize_schema_if_needed;

use crate::connector::{
    ApplePhotosConnector, MAX_EXCLUDE_PATTERNS_PER_SOURCE, RcloneConnector, Source, SourceKind,
    calendar, contacts, ical, reminders, validate_exclude_pattern,
};
use crate::interpreter::{TextEmbeddingInterpreter, VisualEmbeddingInterpreter};
use rusqlite::{Connection, OptionalExtension, params};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Once};
use std::time::{SystemTime, UNIX_EPOCH};

static REGISTER_SQLITE_VEC: Once = Once::new();

fn ensure_sqlite_vec_registered() {
    REGISTER_SQLITE_VEC.call_once(|| unsafe {
        type AutoExtFn = unsafe extern "C" fn(
            *mut rusqlite::ffi::sqlite3,
            *mut *mut std::ffi::c_char,
            *const rusqlite::ffi::sqlite3_api_routines,
        ) -> std::ffi::c_int;

        let init_fn: AutoExtFn =
            std::mem::transmute::<*const (), AutoExtFn>(sqlite_vec::sqlite3_vec_init as *const ());
        rusqlite::ffi::sqlite3_auto_extension(Some(init_fn));
    });
}

pub(crate) struct CatalogMutationGuard {
    _file: Option<std::fs::File>,
}

fn mutation_lock_path_for(catalog_path: &Path) -> Option<PathBuf> {
    if catalog_path == Path::new(":memory:") {
        return None;
    }
    let resolved =
        std::fs::canonicalize(catalog_path).unwrap_or_else(|_| catalog_path.to_path_buf());
    let mut os = resolved.into_os_string();
    os.push(".mutation.lock");
    Some(PathBuf::from(os))
}

struct ImmutableReadonlyState {
    resolved_path: PathBuf,
    initial_fingerprint: Option<(u64, std::time::SystemTime)>,
}

pub struct Catalog {
    pub(crate) path: PathBuf,
    conn: Connection,
    lock_path: Option<PathBuf>,
    readonly_resolved_path: Option<PathBuf>,
    readonly_immutable: Option<ImmutableReadonlyState>,
    visual_interpreter: Option<Box<dyn VisualEmbeddingInterpreter>>,
    text_interpreter: Option<Box<dyn TextEmbeddingInterpreter>>,
    reranker: Option<Box<dyn crate::interpreter::RerankInterpreter>>,
    rerank_enabled: bool,
    rclone_bin: Option<PathBuf>,
    live_calendar: Option<Arc<dyn calendar::LiveCalendar>>,
    live_reminders: Option<Arc<dyn reminders::LiveReminders>>,
    live_contacts: Option<Arc<dyn contacts::LiveContacts>>,
    photos_connectors: std::sync::Mutex<std::collections::HashMap<PathBuf, ApplePhotosConnector>>,
}

impl Catalog {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        ensure_sqlite_vec_registered();
        let path = path.as_ref();
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.busy_timeout(std::time::Duration::from_secs(15))?;
        initialize_schema_if_needed(&conn)?;
        let lock_path = mutation_lock_path_for(path);
        Ok(Self {
            path: path.to_path_buf(),
            conn,
            lock_path,
            readonly_resolved_path: None,
            readonly_immutable: None,
            visual_interpreter: None,
            text_interpreter: None,
            reranker: None,
            rerank_enabled: false,
            rclone_bin: None,
            live_calendar: None,
            live_reminders: None,
            live_contacts: None,
            photos_connectors: std::sync::Mutex::new(std::collections::HashMap::new()),
        })
    }

    /// Opens an existing local **Catalog** strictly read-only without running schema
    /// migrations or creating WAL sidecar files (used by `eidx doctor`).
    ///
    /// Resolves symlinks first so live `-wal`/`-shm` sidecars next to the real target
    /// database are always detected. When no live `-wal`/`-shm` exists, opens with SQLite
    /// `immutable=1` URI mode so no sidecars are materialized; [`Catalog::stats`] rechecks
    /// sidecar state in both directions (live WAL activation and writer shutdown) before
    /// querying so it neither reads stale state nor recreates `-wal`/`-shm` on a closed DB.
    pub fn open_readonly(path: impl AsRef<Path>) -> Result<Self> {
        ensure_sqlite_vec_registered();
        let path = path.as_ref();
        let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        let has_live_sidecar = has_wal_or_shm_sidecar(&resolved);

        let (conn, readonly_immutable) = if has_live_sidecar {
            let conn = Connection::open_with_flags(
                &resolved,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                    | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            (conn, None)
        } else {
            let initial_fingerprint = file_size_mtime(&resolved);
            let uri = sqlite_readonly_uri(&resolved, true);
            let conn = Connection::open_with_flags(
                &uri,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                    | rusqlite::OpenFlags::SQLITE_OPEN_URI
                    | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            (
                conn,
                Some(ImmutableReadonlyState {
                    resolved_path: resolved.clone(),
                    initial_fingerprint,
                }),
            )
        };
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Ok(Self {
            path: path.to_path_buf(),
            conn,
            lock_path: None,
            readonly_resolved_path: Some(resolved),
            readonly_immutable,
            visual_interpreter: None,
            text_interpreter: None,
            reranker: None,
            rerank_enabled: false,
            rclone_bin: None,
            live_calendar: None,
            live_reminders: None,
            live_contacts: None,
            photos_connectors: std::sync::Mutex::new(std::collections::HashMap::new()),
        })
    }

    /// Acquires a cross-process advisory exclusive lock serializing Catalog `sync`
    /// writes across processes while leaving read queries concurrent.
    pub(crate) fn acquire_mutation_lock(&self) -> Result<CatalogMutationGuard> {
        let Some(ref lock_path) = self.lock_path else {
            return Ok(CatalogMutationGuard { _file: None });
        };
        if let Some(parent) = lock_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)?;
        file.lock()?;
        Ok(CatalogMutationGuard { _file: Some(file) })
    }

    pub fn with_rclone_bin(mut self, bin: impl Into<PathBuf>) -> Self {
        self.rclone_bin = Some(bin.into());
        self
    }

    /// Override EventKit for this Catalog only. Explicit .ics paths always use disk.
    pub fn with_live_calendar(mut self, provider: Arc<dyn calendar::LiveCalendar>) -> Self {
        self.live_calendar = Some(provider);
        self
    }

    /// Override live Reminders only. Explicit .ics paths always use disk.
    pub fn with_live_reminders(mut self, provider: Arc<dyn reminders::LiveReminders>) -> Self {
        self.live_reminders = Some(provider);
        self
    }

    /// Supply a live directory for this Catalog only. Explicit vCard roots always use disk.
    pub fn with_live_contacts(mut self, provider: Arc<dyn contacts::LiveContacts>) -> Self {
        self.live_contacts = Some(provider);
        self
    }

    pub fn set_rclone_bin(&mut self, bin: Option<PathBuf>) {
        self.rclone_bin = bin;
    }

    pub fn rclone_bin(&self) -> PathBuf {
        if let Some(ref bin) = self.rclone_bin {
            return bin.clone();
        }
        std::env::var_os("EIDX_RCLONE_BIN")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("rclone"))
    }

    pub fn with_visual_interpreter(mut self, visual: Box<dyn VisualEmbeddingInterpreter>) -> Self {
        self.visual_interpreter = Some(visual);
        self
    }

    /// Enables semantic (dense text) retrieval at query time (`--semantic`).
    pub fn with_text_interpreter(mut self, text: Box<dyn TextEmbeddingInterpreter>) -> Self {
        self.text_interpreter = Some(text);
        self
    }

    /// Enables conservative local reranking; failures preserve the original Matches.
    pub fn with_reranker(
        mut self,
        reranker: Box<dyn crate::interpreter::RerankInterpreter>,
    ) -> Self {
        self.set_reranker(reranker, true);
        self
    }

    /// Configures the local model and the default; a SearchQuery can override the default.
    pub fn set_reranker(
        &mut self,
        reranker: Box<dyn crate::interpreter::RerankInterpreter>,
        enabled: bool,
    ) {
        self.reranker = Some(reranker);
        self.rerank_enabled = enabled;
    }

    pub fn set_text_interpreter(&mut self, text: Option<Box<dyn TextEmbeddingInterpreter>>) {
        self.text_interpreter = text;
    }

    pub fn set_visual_interpreter(&mut self, visual: Option<Box<dyn VisualEmbeddingInterpreter>>) {
        self.visual_interpreter = visual;
    }

    pub fn sqlite_vec_version(&self) -> Result<String> {
        let version: String = self
            .conn
            .query_row("SELECT vec_version()", [], |row| row.get(0))?;
        Ok(version)
    }

    pub fn register_local_source(
        &self,
        folder_path: impl AsRef<Path>,
        name: Option<&str>,
    ) -> Result<Source> {
        self.register_directory_source(SourceKind::LocalFolder, folder_path.as_ref(), name, "local")
    }

    pub fn register_icloud_source(
        &self,
        folder_path: impl AsRef<Path>,
        name: Option<&str>,
    ) -> Result<Source> {
        self.register_directory_source(
            SourceKind::IcloudDrive,
            folder_path.as_ref(),
            name,
            "icloud-drive",
        )
    }

    pub fn register_apple_photos_source(
        &self,
        library_path: impl AsRef<Path>,
        name: Option<&str>,
    ) -> Result<Source> {
        let raw_path = library_path.as_ref();
        match std::fs::metadata(raw_path) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => {
                return Err(CatalogError::InvalidSourcePath {
                    path: raw_path.display().to_string(),
                    reason: "Photos library path is not a directory bundle".to_string(),
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(CatalogError::InvalidSourcePath {
                    path: raw_path.display().to_string(),
                    reason: format!(
                        "Permission denied accessing Apple Photos library '{}'. Grant Full Disk Access to your terminal or agent in System Settings -> Privacy & Security -> Full Disk Access.",
                        raw_path.display()
                    ),
                });
            }
            Err(_) => {
                return Err(CatalogError::InvalidSourcePath {
                    path: raw_path.display().to_string(),
                    reason: "Photos library path does not exist".to_string(),
                });
            }
        }
        let canonical = std::fs::canonicalize(raw_path).map_err(|err| {
            if err.kind() == std::io::ErrorKind::PermissionDenied {
                CatalogError::InvalidSourcePath {
                    path: raw_path.display().to_string(),
                    reason: format!(
                        "Permission denied accessing Apple Photos library '{}'. Grant Full Disk Access to your terminal or agent in System Settings -> Privacy & Security -> Full Disk Access.",
                        raw_path.display()
                    ),
                }
            } else {
                CatalogError::Io(err)
            }
        })?;
        let db_path = canonical.join("database").join("Photos.sqlite");
        match std::fs::metadata(&db_path) {
            Ok(meta) if meta.is_file() => {
                if let Err(err) = std::fs::File::open(&db_path) {
                    if err.kind() == std::io::ErrorKind::PermissionDenied {
                        return Err(CatalogError::InvalidSourcePath {
                            path: canonical.display().to_string(),
                            reason: format!(
                                "Permission denied reading Apple Photos database '{}'. Grant Full Disk Access to your terminal or agent in System Settings -> Privacy & Security -> Full Disk Access.",
                                db_path.display()
                            ),
                        });
                    }
                    return Err(CatalogError::InvalidSourcePath {
                        path: canonical.display().to_string(),
                        reason: format!(
                            "Cannot read Apple Photos database '{}': {err}",
                            db_path.display()
                        ),
                    });
                }
            }
            Ok(_) => {
                return Err(CatalogError::InvalidSourcePath {
                    path: canonical.display().to_string(),
                    reason: format!(
                        "Apple Photos database path is not a regular file: '{}'",
                        db_path.display()
                    ),
                });
            }
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                return Err(CatalogError::InvalidSourcePath {
                    path: canonical.display().to_string(),
                    reason: format!(
                        "Permission denied reading Apple Photos database '{}'. Grant Full Disk Access to your terminal or agent in System Settings -> Privacy & Security -> Full Disk Access.",
                        db_path.display()
                    ),
                });
            }
            Err(_) => {
                return Err(CatalogError::InvalidSourcePath {
                    path: canonical.display().to_string(),
                    reason: format!("expected Apple Photos database at '{}'", db_path.display()),
                });
            }
        }

        let root_locator = canonical.to_string_lossy().into_owned();
        if let Some(existing) = self.find_source_by_root(&root_locator)? {
            return Ok(existing);
        }

        let derived_name = match name {
            Some(explicit) if !explicit.trim().is_empty() => explicit.trim().to_string(),
            _ => ApplePhotosConnector::library_name_for_root(&canonical),
        };
        if let Some(conflict) = self.find_source_by_name(&derived_name)? {
            return Err(CatalogError::DuplicateSourceName {
                name: derived_name,
                existing_root: conflict.root_locator,
            });
        }

        let now = now_epoch_ms();
        self.conn.execute(
            "INSERT INTO sources (name, kind, root_locator, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![
                derived_name,
                SourceKind::ApplePhotos.as_str(),
                root_locator,
                now
            ],
        )?;

        let id = self.conn.last_insert_rowid();
        Ok(Source {
            id,
            name: derived_name,
            kind: SourceKind::ApplePhotos,
            root_locator,
            created_at_ms: now,
            last_synced_at_ms: None,
            exclude_patterns: Vec::new(),
        })
    }

    pub fn register_rclone_source(&self, remote_root: &str, name: Option<&str>) -> Result<Source> {
        let normalized = RcloneConnector::normalize_root(remote_root)?;
        if let Some(existing) = self.find_source_by_root(&normalized)? {
            return Ok(existing);
        }

        let derived_name = match name {
            Some(explicit) if !explicit.trim().is_empty() => explicit.trim().to_string(),
            _ => RcloneConnector::default_source_name(&normalized),
        };
        if let Some(conflict) = self.find_source_by_name(&derived_name)? {
            return Err(CatalogError::DuplicateSourceName {
                name: derived_name,
                existing_root: conflict.root_locator,
            });
        }

        let now = now_epoch_ms();
        self.conn.execute(
            "INSERT INTO sources (name, kind, root_locator, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![derived_name, SourceKind::Rclone.as_str(), normalized, now],
        )?;

        let id = self.conn.last_insert_rowid();
        Ok(Source {
            id,
            name: derived_name,
            kind: SourceKind::Rclone,
            root_locator: normalized,
            created_at_ms: now,
            last_synced_at_ms: None,
            exclude_patterns: Vec::new(),
        })
    }

    /// Registers a Source with optional validated `--exclude` patterns (supported on
    /// `local_folder`, `icloud_drive`, and `rclone`).
    pub fn register_source_with_excludes(
        &mut self,
        kind: SourceKind,
        root: &str,
        name: Option<&str>,
        excludes: &[String],
    ) -> Result<Source> {
        let validated = validate_exclude_list(kind, excludes)?;
        let _lock = self.acquire_mutation_lock()?;
        let mut source = self.register_source(kind, root, name)?;
        if !validated.is_empty() {
            if !source.kind.supports_excludes() {
                return Err(CatalogError::ExcludesUnsupported(source.kind));
            }
            let mut merged = source.exclude_patterns.clone();
            for pat in validated {
                if !merged.contains(&pat) {
                    merged.push(pat);
                }
            }
            source.exclude_patterns =
                self.replace_source_excludes_locked(source.id, source.kind, &merged)?;
        }
        Ok(source)
    }

    /// Returns the stored `--exclude` patterns for a registered Source.
    pub fn get_source_excludes(&self, source_name: &str) -> Result<Vec<String>> {
        let source = self
            .find_source_by_name(source_name)?
            .ok_or_else(|| CatalogError::SourceNotFound(source_name.to_string()))?;
        Ok(source.exclude_patterns)
    }

    fn replace_source_excludes_locked(
        &mut self,
        source_id: i64,
        kind: SourceKind,
        patterns: &[String],
    ) -> Result<Vec<String>> {
        let validated = validate_exclude_list(kind, patterns)?;
        let tx = self.conn.transaction()?;
        tx.execute(
            "DELETE FROM source_excludes WHERE source_id = ?1",
            params![source_id],
        )?;
        for (pos, pat) in validated.iter().enumerate() {
            tx.execute(
                "INSERT INTO source_excludes (source_id, position, pattern) VALUES (?1, ?2, ?3)",
                params![source_id, pos as i64, pat],
            )?;
        }
        tx.commit()?;
        Ok(validated)
    }

    /// Replaces the stored `--exclude` patterns for a registered tree Source.
    pub fn set_source_excludes(
        &mut self,
        source_name: &str,
        patterns: &[String],
    ) -> Result<Vec<String>> {
        let _lock = self.acquire_mutation_lock()?;
        let source = self
            .find_source_by_name(source_name)?
            .ok_or_else(|| CatalogError::SourceNotFound(source_name.to_string()))?;
        self.replace_source_excludes_locked(source.id, source.kind, patterns)
    }

    /// Atomically removes matching patterns then appends validated patterns under one lock
    /// and transaction (so swapping a pattern at the 256-pattern cap succeeds cleanly).
    pub fn update_source_excludes(
        &mut self,
        source_name: &str,
        add: &[String],
        remove: &[String],
    ) -> Result<Vec<String>> {
        let _lock = self.acquire_mutation_lock()?;
        let source = self
            .find_source_by_name(source_name)?
            .ok_or_else(|| CatalogError::SourceNotFound(source_name.to_string()))?;
        if !source.kind.supports_excludes() {
            return Err(CatalogError::ExcludesUnsupported(source.kind));
        }
        // Validate all additions upfront before modifying anything.
        let mut to_add = Vec::with_capacity(add.len());
        for raw in add {
            let clean =
                validate_exclude_pattern(raw).map_err(CatalogError::InvalidExcludePattern)?;
            if !to_add.contains(&clean) {
                to_add.push(clean);
            }
        }
        let to_remove: Vec<String> = remove
            .iter()
            .map(|p| validate_exclude_pattern(p).unwrap_or_else(|_| p.trim().to_string()))
            .collect();
        let mut updated: Vec<String> = source
            .exclude_patterns
            .into_iter()
            .filter(|existing| !to_remove.contains(existing))
            .collect();
        for pat in to_add {
            if !updated.contains(&pat) {
                updated.push(pat);
            }
        }
        self.replace_source_excludes_locked(source.id, source.kind, &updated)
    }

    /// Appends validated `--exclude` patterns to a registered tree Source (deduplicating exact matches).
    pub fn add_source_excludes(
        &mut self,
        source_name: &str,
        patterns: &[String],
    ) -> Result<Vec<String>> {
        self.update_source_excludes(source_name, patterns, &[])
    }

    /// Removes matching `--exclude` patterns from a registered tree Source.
    pub fn remove_source_excludes(
        &mut self,
        source_name: &str,
        patterns: &[String],
    ) -> Result<Vec<String>> {
        self.update_source_excludes(source_name, &[], patterns)
    }

    /// Clears all stored `--exclude` patterns for a registered tree Source.
    pub fn clear_source_excludes(&mut self, source_name: &str) -> Result<Vec<String>> {
        let _lock = self.acquire_mutation_lock()?;
        let source = self
            .find_source_by_name(source_name)?
            .ok_or_else(|| CatalogError::SourceNotFound(source_name.to_string()))?;
        if !source.kind.supports_excludes() {
            return Err(CatalogError::ExcludesUnsupported(source.kind));
        }
        self.replace_source_excludes_locked(source.id, source.kind, &[])
    }

    /// Save an approved selection and register exactly the app seen in the preview.
    pub fn register_executor_plan(&self, plan: &crate::connector::ExecutorPlan) -> Result<Source> {
        if let Some(existing) = self.find_source_by_name(plan.name())?
            && existing.root_locator != plan.root()
        {
            return Err(CatalogError::DuplicateSourceName {
                name: plan.name().to_owned(),
                existing_root: existing.root_locator,
            });
        }
        plan.save()?;
        self.register_root(SourceKind::Executor, plan.root(), None, plan.name())
    }

    /// Bind the Source to the current Executor app installation.
    pub fn register_executor_source(&self, root: &str, name: Option<&str>) -> Result<Source> {
        let (locator, default_name) = crate::connector::executor::resolve_root(root)?;
        self.register_root(SourceKind::Executor, locator, name, default_name)
    }

    pub fn register_source(
        &self,
        kind: SourceKind,
        root: &str,
        name: Option<&str>,
    ) -> Result<Source> {
        match kind {
            SourceKind::LocalFolder => self.register_local_source(Path::new(root), name),
            SourceKind::IcloudDrive => self.register_icloud_source(Path::new(root), name),
            SourceKind::ApplePhotos => self.register_apple_photos_source(Path::new(root), name),
            SourceKind::AppleMessages => {
                self.register_directory_source(kind, Path::new(root), name, "messages")
            }
            SourceKind::Calendar if root == calendar::LIVE_ROOT => {
                if !cfg!(target_os = "macos") && self.live_calendar.is_none() {
                    return Err(CatalogError::InvalidSourcePath {
                        path: root.into(),
                        reason: calendar::EXPORT_REQUIRED.into(),
                    });
                }
                self.register_root(kind, root.into(), name, "Apple Calendar")
            }
            SourceKind::Calendar => {
                self.register_directory_source(kind, Path::new(root), name, "calendar")
            }
            SourceKind::Reminders if root == reminders::LIVE_ROOT => {
                if !cfg!(target_os = "macos") && self.live_reminders.is_none() {
                    return Err(CatalogError::InvalidSourcePath {
                        path: root.into(),
                        reason: reminders::EXPORT_REQUIRED.into(),
                    });
                }
                self.register_root(kind, root.into(), name, "Apple Reminders")
            }
            SourceKind::Reminders => {
                self.register_directory_source(kind, Path::new(root), name, "reminders")
            }
            SourceKind::Contacts if root == contacts::LIVE_ROOT => {
                if !cfg!(target_os = "macos") && self.live_contacts.is_none() {
                    return Err(CatalogError::InvalidSourcePath {
                        path: root.into(),
                        reason: contacts::EXPORT_REQUIRED.into(),
                    });
                }
                self.register_root(kind, root.into(), name, "Apple Contacts")
            }
            SourceKind::Contacts => {
                self.register_directory_source(kind, Path::new(root), name, "contacts")
            }
            SourceKind::AppleMail => {
                self.register_directory_source(kind, Path::new(root), name, "mail")
            }
            SourceKind::AppleNotes => {
                self.register_directory_source(kind, Path::new(root), name, "notes")
            }
            SourceKind::AppleVoiceMemos => {
                self.register_directory_source(kind, Path::new(root), name, "voicememos")
            }
            SourceKind::Browser => {
                self.register_directory_source(kind, Path::new(root), name, "browser")
            }
            SourceKind::Executor => self.register_executor_source(root, name),
            SourceKind::Rclone => self.register_rclone_source(root, name),
        }
    }

    fn register_directory_source(
        &self,
        kind: SourceKind,
        raw_path: &Path,
        name: Option<&str>,
        fallback_name: &str,
    ) -> Result<Source> {
        if !raw_path.exists() {
            return Err(CatalogError::InvalidSourcePath {
                path: raw_path.display().to_string(),
                reason: "path does not exist".to_string(),
            });
        }
        let mut canonical = std::fs::canonicalize(raw_path)?;
        let is_chat_export = kind == SourceKind::AppleMessages
            && crate::connector::chat_exports::is_chat_export_root(&canonical);
        let is_reading_export = kind == SourceKind::AppleNotes
            && crate::connector::reading::is_reading_root(&canonical);
        let is_bookmark_export = kind == SourceKind::Browser
            && crate::connector::reading::is_bookmark_export_root(&canonical);
        let database = match kind {
            SourceKind::AppleNotes if !is_reading_export => Some((
                "NoteStore.sqlite",
                "expected a Notes container, NoteStore.sqlite, or reading highlights (Apple Books, Kindle)",
            )),
            SourceKind::AppleMessages if !is_chat_export => Some((
                "chat.db",
                "expected a Messages directory, chat.db, or supported chat export (WhatsApp, Telegram, Slack, Signal)",
            )),
            _ => None,
        };
        if let Some((filename, reason)) = database {
            if canonical.is_file() && canonical.ends_with(filename) {
                canonical.pop();
            }
            if !canonical.join(filename).is_file() {
                return Err(CatalogError::InvalidSourcePath {
                    path: raw_path.display().to_string(),
                    reason: reason.into(),
                });
            }
        }
        let export = match kind {
            SourceKind::Contacts => contacts::is_vcard(&canonical),
            SourceKind::Calendar | SourceKind::Reminders => ical::is_ics(&canonical),
            SourceKind::AppleMail => crate::connector::apple_mail::is_mbox_path(&canonical),
            SourceKind::AppleMessages => is_chat_export,
            SourceKind::AppleNotes => is_reading_export,
            SourceKind::Browser => is_bookmark_export,
            _ => false,
        };
        if !canonical.is_dir() && !(export && canonical.is_file()) {
            return Err(CatalogError::InvalidSourcePath {
                path: canonical.display().to_string(),
                reason: match kind {
                    SourceKind::Contacts => "expected a .vcf file or a directory of vCards",
                    SourceKind::Calendar | SourceKind::Reminders => {
                        "expected an .ics file or directory"
                    }
                    SourceKind::AppleMail => {
                        "expected a Mail directory (Apple Mail, Thunderbird, Maildir) or an .mbox file"
                    }
                    SourceKind::AppleMessages => {
                        "expected a Messages directory, chat.db, or supported chat export (WhatsApp, Telegram, Slack, Signal)"
                    }
                    SourceKind::AppleNotes => {
                        "expected a Notes container, NoteStore.sqlite, or reading highlights (Apple Books, Kindle)"
                    }
                    SourceKind::Browser => {
                        "expected a browser profile directory or bookmark export (.html, .csv)"
                    }
                    _ => "path is not a directory",
                }
                .into(),
            });
        }
        let default_name = canonical
            .file_name()
            .map(|n| n.to_string_lossy())
            .filter(|n| !n.is_empty() && n != "com~apple~CloudDocs");
        self.register_root(
            kind,
            canonical.to_string_lossy().into_owned(),
            name,
            default_name.as_deref().unwrap_or(fallback_name),
        )
    }

    fn register_root(
        &self,
        kind: SourceKind,
        root_locator: String,
        name: Option<&str>,
        default_name: &str,
    ) -> Result<Source> {
        if let Some(existing) = self.find_source_by_root(&root_locator)? {
            if existing.kind != kind
                && [kind, existing.kind].iter().any(|k| {
                    matches!(
                        k,
                        SourceKind::Contacts | SourceKind::Calendar | SourceKind::Reminders
                    )
                })
            {
                return Err(CatalogError::InvalidSourcePath {
                    path: root_locator,
                    reason: format!("already registered as {}", existing.kind),
                });
            }
            return Ok(existing);
        }

        let derived_name = match name {
            Some(explicit) if !explicit.trim().is_empty() => explicit.trim().to_string(),
            _ => default_name.to_owned(),
        };
        if let Some(conflict) = self.find_source_by_name(&derived_name)? {
            return Err(CatalogError::DuplicateSourceName {
                name: derived_name,
                existing_root: conflict.root_locator,
            });
        }

        let now = now_epoch_ms();
        self.conn.execute(
            "INSERT INTO sources (name, kind, root_locator, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![derived_name, kind.as_str(), root_locator, now],
        )?;

        let id = self.conn.last_insert_rowid();
        Ok(Source {
            id,
            name: derived_name,
            kind,
            root_locator,
            created_at_ms: now,
            last_synced_at_ms: None,
            exclude_patterns: Vec::new(),
        })
    }

    /// Inspect registrations without initializing the Catalog or writing WAL
    /// read marks. Even SQLITE_OPEN_READ_ONLY can normally modify shared memory.
    pub fn inspect_sources(path: impl AsRef<Path>) -> Result<Vec<Source>> {
        let resolved = std::fs::canonicalize(path)?;
        let sidecar = |suffix: &str| {
            let mut name = resolved.as_os_str().to_owned();
            name.push(suffix);
            Path::new(&name).try_exists()
        };
        let wal = sidecar("-wal")?;
        if wal != sidecar("-shm")? {
            return Err(std::io::Error::other("incomplete Catalog sidecars").into());
        }
        ensure_sqlite_vec_registered();
        let conn = Connection::open_with_flags(
            sqlite_readonly_uri(&resolved, !wal),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                | rusqlite::OpenFlags::SQLITE_OPEN_URI
                | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        Self::query_sources(&conn)
    }

    pub fn list_sources(&self) -> Result<Vec<Source>> {
        Self::query_sources(&self.conn)
    }

    fn query_sources(conn: &Connection) -> Result<Vec<Source>> {
        let mut stmt = conn.prepare(
            "SELECT id, name, kind, root_locator, created_at_ms, last_synced_at_ms
             FROM sources
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], row_to_source)?;
        let mut sources = Vec::new();
        for row in rows {
            sources.push(row?);
        }
        drop(stmt);
        hydrate_sources_excludes(conn, &mut sources)?;
        Ok(sources)
    }

    /// Removes a registered **Source** and all of its **Catalog** entries (Items,
    /// Segments, Interpretations, FTS5 entries, `vec_embeddings`, and Decisions) in
    /// one atomic transaction. Never touches any file in the underlying Source (ADR 0011).
    pub fn remove_source(&mut self, name: &str) -> Result<RemoveSourceReport> {
        let _lock = self.acquire_mutation_lock()?;
        let source = self
            .find_source_by_name(name)?
            .ok_or_else(|| CatalogError::SourceNotFound(name.to_string()))?;

        let tx = self.conn.transaction()?;
        let removed_items: usize = tx.query_row(
            "SELECT COUNT(*) FROM items WHERE source_id = ?1",
            params![source.id],
            |r| r.get::<_, i64>(0),
        )? as usize;
        let removed_segments: usize = tx.query_row(
            "SELECT COUNT(*) FROM segments WHERE item_id IN (SELECT id FROM items WHERE source_id = ?1)",
            params![source.id],
            |r| r.get::<_, i64>(0),
        )? as usize;
        let removed_interpretations: usize = tx.query_row(
            "SELECT COUNT(*) FROM interpretations WHERE item_id IN (SELECT id FROM items WHERE source_id = ?1)",
            params![source.id],
            |r| r.get::<_, i64>(0),
        )? as usize;
        let removed_embeddings: usize = tx.query_row(
            "SELECT COUNT(*) FROM embeddings WHERE item_id IN (SELECT id FROM items WHERE source_id = ?1)",
            params![source.id],
            |r| r.get::<_, i64>(0),
        )? as usize;
        let removed_decisions: usize = tx.query_row(
            "SELECT COUNT(*) FROM decisions WHERE item_id IN (SELECT id FROM items WHERE source_id = ?1)",
            params![source.id],
            |r| r.get::<_, i64>(0),
        )? as usize;

        // Clean virtual tables (`interpretations_fts` and `vec_embeddings`) before cascading `DELETE FROM sources`.
        tx.execute(
            "DELETE FROM interpretations_fts
             WHERE rowid IN (
                 SELECT id FROM interpretations
                 WHERE item_id IN (SELECT id FROM items WHERE source_id = ?1)
             )",
            params![source.id],
        )?;
        tx.execute(
            "DELETE FROM vec_embeddings
             WHERE rowid IN (
                 SELECT id FROM embeddings
                 WHERE item_id IN (SELECT id FROM items WHERE source_id = ?1)
             )",
            params![source.id],
        )?;
        tx.execute(
            "DELETE FROM vec_text_chunks
             WHERE rowid IN (
                 SELECT id FROM text_chunks
                 WHERE item_id IN (SELECT id FROM items WHERE source_id = ?1)
             )",
            params![source.id],
        )?;
        // Preserve historical rows in pre-ADR-0011 legacy tables (`action_plan_items`,
        // `action_journal`) while clearing their non-cascading nullable FKs to this Source/Items.
        for legacy_table in ["action_plan_items", "action_journal"] {
            let exists: bool = tx
                .query_row(
                    "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1",
                    params![legacy_table],
                    |_| Ok(()),
                )
                .is_ok();
            if exists {
                tx.execute(
                    &format!(
                        "UPDATE {legacy_table} SET item_id = NULL
                         WHERE item_id IN (SELECT id FROM items WHERE source_id = ?1)"
                    ),
                    params![source.id],
                )?;
                tx.execute(
                    &format!("UPDATE {legacy_table} SET source_id = NULL WHERE source_id = ?1"),
                    params![source.id],
                )?;
            }
        }
        tx.execute("DELETE FROM sources WHERE id = ?1", params![source.id])?;
        tx.commit()?;

        Ok(RemoveSourceReport {
            source_name: source.name,
            root_locator: source.root_locator,
            removed_items,
            removed_segments,
            removed_interpretations,
            removed_embeddings,
            removed_decisions,
        })
    }

    /// Returns lightweight **Catalog** health and row-count statistics for diagnostics.
    pub fn stats(&self) -> Result<CatalogStats> {
        self.with_fresh_readonly_conn(Self::query_stats_on_conn)
    }

    pub(super) fn with_fresh_readonly_conn<T>(
        &self,
        query: impl Fn(&Connection) -> Result<T>,
    ) -> Result<T> {
        if let Some(ref state) = self.readonly_immutable {
            if Self::immutable_snapshot_may_be_stale(state) {
                return Self::run_on_fresh_readonly_conn(&state.resolved_path, &query);
            }
            let out = query(&self.conn)?;
            if Self::immutable_snapshot_may_be_stale(state) {
                return Self::run_on_fresh_readonly_conn(&state.resolved_path, &query);
            }
            return Ok(out);
        }
        // If `open_readonly` opened a live-WAL handle while a writer was active, and that
        // writer has since closed and cleaned up `-wal`/`-shm`, avoid querying `self.conn`
        // (which would recreate `-wal`/`-shm` sidecars) and read via immutable mode instead.
        if let Some(ref resolved) = self.readonly_resolved_path
            && !has_wal_or_shm_sidecar(resolved)
        {
            return Self::run_on_fresh_readonly_conn(resolved, &query);
        }
        query(&self.conn)
    }

    fn immutable_snapshot_may_be_stale(state: &ImmutableReadonlyState) -> bool {
        has_wal_or_shm_sidecar(&state.resolved_path)
            || file_size_mtime(&state.resolved_path) != state.initial_fingerprint
    }

    fn run_on_fresh_readonly_conn<T>(
        resolved: &Path,
        query: &impl Fn(&Connection) -> Result<T>,
    ) -> Result<T> {
        let conn = if has_wal_or_shm_sidecar(resolved) {
            Connection::open_with_flags(
                resolved,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                    | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?
        } else {
            let uri = sqlite_readonly_uri(resolved, true);
            Connection::open_with_flags(
                &uri,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY
                    | rusqlite::OpenFlags::SQLITE_OPEN_URI
                    | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?
        };
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        query(&conn)
    }

    fn query_stats_on_conn(conn: &Connection) -> Result<CatalogStats> {
        let schema_version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        let db_bytes = conn
            .path()
            .filter(|p| !p.is_empty())
            .and_then(|p| std::fs::metadata(p).ok())
            .map(|m| m.len())
            .unwrap_or(0);
        let sources: usize =
            conn.query_row("SELECT COUNT(*) FROM sources", [], |r| r.get::<_, i64>(0))? as usize;
        let active_items: usize = conn.query_row(
            "SELECT COUNT(*) FROM items WHERE status = 'active'",
            [],
            |r| r.get::<_, i64>(0),
        )? as usize;
        let stale_items: usize = conn.query_row(
            "SELECT COUNT(*) FROM items WHERE status != 'active'",
            [],
            |r| r.get::<_, i64>(0),
        )? as usize;
        let segments: usize =
            conn.query_row("SELECT COUNT(*) FROM segments", [], |r| r.get::<_, i64>(0))? as usize;
        let interpretations: usize =
            conn.query_row("SELECT COUNT(*) FROM interpretations", [], |r| {
                r.get::<_, i64>(0)
            })? as usize;
        let embeddings: usize = conn.query_row("SELECT COUNT(*) FROM embeddings", [], |r| {
            r.get::<_, i64>(0)
        })? as usize;
        let decisions: usize =
            conn.query_row("SELECT COUNT(*) FROM decisions", [], |r| r.get::<_, i64>(0))? as usize;

        Ok(CatalogStats {
            schema_version,
            db_bytes,
            sources,
            active_items,
            stale_items,
            segments,
            interpretations,
            embeddings,
            decisions,
            per_source: maintenance::query_source_stats(conn)?,
        })
    }

    fn find_source_by_root(&self, root_locator: &str) -> Result<Option<Source>> {
        let mut found = self
            .conn
            .query_row(
                "SELECT id, name, kind, root_locator, created_at_ms, last_synced_at_ms
                 FROM sources
                 WHERE root_locator = ?1",
                params![root_locator],
                row_to_source,
            )
            .optional()?;
        if let Some(ref mut src) = found {
            src.exclude_patterns = load_source_excludes(&self.conn, src.id)?;
        }
        Ok(found)
    }

    fn find_source_by_name(&self, name: &str) -> Result<Option<Source>> {
        let mut found = self
            .conn
            .query_row(
                "SELECT id, name, kind, root_locator, created_at_ms, last_synced_at_ms
                 FROM sources
                 WHERE name = ?1",
                params![name],
                row_to_source,
            )
            .optional()?;
        if let Some(ref mut src) = found {
            src.exclude_patterns = load_source_excludes(&self.conn, src.id)?;
        }
        Ok(found)
    }

    pub(super) fn find_source_by_id(&self, id: i64) -> Result<Option<Source>> {
        let mut found = self
            .conn
            .query_row(
                "SELECT id, name, kind, root_locator, created_at_ms, last_synced_at_ms
                 FROM sources
                 WHERE id = ?1",
                params![id],
                row_to_source,
            )
            .optional()?;
        if let Some(ref mut src) = found {
            src.exclude_patterns = load_source_excludes(&self.conn, src.id)?;
        }
        Ok(found)
    }
}

fn validate_exclude_list(kind: SourceKind, patterns: &[String]) -> Result<Vec<String>> {
    if patterns.is_empty() {
        return Ok(Vec::new());
    }
    if !kind.supports_excludes() {
        return Err(CatalogError::ExcludesUnsupported(kind));
    }
    let mut out = Vec::with_capacity(patterns.len());
    for raw in patterns {
        let clean = validate_exclude_pattern(raw).map_err(CatalogError::InvalidExcludePattern)?;
        if !out.contains(&clean) {
            out.push(clean);
        }
    }
    if out.len() > MAX_EXCLUDE_PATTERNS_PER_SOURCE {
        return Err(CatalogError::InvalidExcludePattern(format!(
            "at most {MAX_EXCLUDE_PATTERNS_PER_SOURCE} exclude patterns are allowed per Source"
        )));
    }
    Ok(out)
}

pub(super) fn has_source_excludes_table(conn: &Connection) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'source_excludes')",
        [],
        |r| r.get(0),
    )
}

fn load_source_excludes(conn: &Connection, source_id: i64) -> rusqlite::Result<Vec<String>> {
    if !has_source_excludes_table(conn)? {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare(
        "SELECT pattern FROM source_excludes WHERE source_id = ?1 ORDER BY position ASC",
    )?;
    let rows = stmt.query_map(params![source_id], |r| r.get::<_, String>(0))?;
    rows.collect()
}

pub(super) fn load_all_source_excludes(
    conn: &Connection,
) -> rusqlite::Result<std::collections::HashMap<i64, Vec<String>>> {
    let mut by_source: std::collections::HashMap<i64, Vec<String>> =
        std::collections::HashMap::new();
    if !has_source_excludes_table(conn)? {
        return Ok(by_source);
    }
    let mut stmt = conn.prepare(
        "SELECT source_id, pattern FROM source_excludes ORDER BY source_id ASC, position ASC",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    for row in rows {
        let (source_id, pattern) = row?;
        by_source.entry(source_id).or_default().push(pattern);
    }
    Ok(by_source)
}

fn hydrate_sources_excludes(conn: &Connection, sources: &mut [Source]) -> rusqlite::Result<()> {
    if sources.is_empty() {
        return Ok(());
    }
    let mut by_source = load_all_source_excludes(conn)?;
    for src in sources {
        if let Some(pats) = by_source.remove(&src.id) {
            src.exclude_patterns = pats;
        }
    }
    Ok(())
}

fn file_size_mtime(path: &Path) -> Option<(u64, std::time::SystemTime)> {
    let meta = std::fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    Some((meta.len(), modified))
}

fn has_wal_or_shm_sidecar(path: &Path) -> bool {
    let mut wal_os = path.as_os_str().to_os_string();
    wal_os.push("-wal");
    if Path::new(&wal_os).exists() {
        return true;
    }
    let mut shm_os = path.as_os_str().to_os_string();
    shm_os.push("-shm");
    Path::new(&shm_os).exists()
}

fn sqlite_readonly_uri(path: &Path, immutable: bool) -> String {
    let raw = path.to_string_lossy();
    let mut encoded = String::with_capacity(raw.len() + 32);
    encoded.push_str("file:");
    for ch in raw.chars() {
        match ch {
            '%' => encoded.push_str("%25"),
            '?' => encoded.push_str("%3F"),
            '#' => encoded.push_str("%23"),
            other => encoded.push(other),
        }
    }
    encoded.push_str(if immutable {
        "?mode=ro&immutable=1"
    } else {
        "?mode=ro&readonly_shm=1"
    });
    encoded
}

fn row_to_source(row: &rusqlite::Row<'_>) -> rusqlite::Result<Source> {
    let kind_str: String = row.get(2)?;
    let kind = SourceKind::parse(&kind_str).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            2,
            rusqlite::types::Type::Text,
            Box::new(CatalogError::UnknownSourceKind(kind_str)),
        )
    })?;
    Ok(Source {
        id: row.get(0)?,
        name: row.get(1)?,
        kind,
        root_locator: row.get(3)?,
        created_at_ms: row.get(4)?,
        last_synced_at_ms: row.get(5)?,
        exclude_patterns: Vec::new(),
    })
}

pub(crate) fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn catalog_open_sets_15s_sqlite_busy_timeout() {
        let tmp = TempDir::new().unwrap();
        let catalog = Catalog::open(tmp.path().join("catalog.sqlite")).unwrap();
        let timeout_ms: i64 = catalog
            .conn
            .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
            .unwrap();
        assert_eq!(timeout_ms, 15_000);
    }

    fn table_names(conn: &Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .unwrap();
        stmt.query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    }

    #[test]
    fn fresh_catalog_has_no_action_plan_tag_or_journal_tables() {
        let tmp = TempDir::new().unwrap();
        let catalog = Catalog::open(tmp.path().join("catalog.sqlite")).unwrap();
        let tables = table_names(&catalog.conn);
        for legacy in [
            "action_plans",
            "action_plan_items",
            "action_journal",
            "item_tags",
        ] {
            assert!(
                !tables.iter().any(|t| t == legacy),
                "read-only Catalog must not create legacy table '{legacy}': {tables:?}"
            );
        }
        assert!(tables.iter().any(|t| t == "items"));
        assert!(tables.iter().any(|t| t == "decisions"));
    }

    #[test]
    fn legacy_catalog_with_action_tables_still_opens_and_syncs_cleanly() {
        let tmp = TempDir::new().unwrap();
        let path = tmp.path().join("legacy.sqlite");
        let source_dir = tmp.path().join("Docs");
        std::fs::create_dir_all(&source_dir).unwrap();
        let note_path = source_dir.join("note.txt");
        std::fs::write(&note_path, "legacy catalog upgrade note").unwrap();

        // Simulate a Catalog created by an older build carrying all four historical Action/tag
        // tables with populated item-linked and source-linked rows.
        let canonical_note = std::fs::canonicalize(&note_path)
            .unwrap()
            .to_string_lossy()
            .into_owned();
        {
            let mut catalog = Catalog::open(&path).unwrap();
            let source = catalog
                .register_local_source(&source_dir, Some("docs"))
                .unwrap();
            let init = catalog
                .sync_all_sources(&crate::interpreter::InterpreterSuite::native())
                .unwrap();
            assert_eq!(init[0].indexed, 1);
            let item_id: i64 = catalog
                .conn
                .query_row(
                    "SELECT id FROM items WHERE locator = ?1",
                    params![canonical_note],
                    |row| row.get(0),
                )
                .unwrap();

            catalog
                .conn
                .execute_batch(
                    "CREATE TABLE item_tags (
                         item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
                         tag TEXT NOT NULL,
                         created_at_ms INTEGER NOT NULL,
                         PRIMARY KEY (item_id, tag)
                     );
                     CREATE INDEX idx_item_tags_tag ON item_tags(tag);
                     CREATE TABLE action_plans (
                         id TEXT PRIMARY KEY,
                         status TEXT NOT NULL,
                         created_at_ms INTEGER NOT NULL,
                         executed_at_ms INTEGER,
                         note TEXT,
                         policy_json TEXT,
                         all_auto_approved INTEGER NOT NULL DEFAULT 0,
                         approved_by_owner INTEGER NOT NULL DEFAULT 0
                     );
                     CREATE TABLE action_plan_items (
                         id INTEGER PRIMARY KEY AUTOINCREMENT,
                         plan_id TEXT NOT NULL REFERENCES action_plans(id) ON DELETE CASCADE,
                         action_index INTEGER NOT NULL,
                         action_kind TEXT NOT NULL,
                         item_id INTEGER REFERENCES items(id),
                         source_id INTEGER REFERENCES sources(id),
                         source_name TEXT NOT NULL,
                         before_locator TEXT NOT NULL,
                         after_locator TEXT NOT NULL,
                         expected_size_bytes INTEGER NOT NULL,
                         expected_modified_ns INTEGER NOT NULL,
                         expected_content_hash TEXT NOT NULL,
                         approval_status TEXT NOT NULL,
                         matched_rule TEXT,
                         reason TEXT,
                         UNIQUE(plan_id, action_index)
                     );
                     CREATE TABLE action_journal (
                         id INTEGER PRIMARY KEY AUTOINCREMENT,
                         plan_id TEXT REFERENCES action_plans(id),
                         action_kind TEXT NOT NULL,
                         item_id INTEGER REFERENCES items(id),
                         source_id INTEGER REFERENCES sources(id),
                         before_locator TEXT NOT NULL,
                         after_locator TEXT NOT NULL,
                         size_bytes INTEGER,
                         content_hash TEXT,
                         status TEXT NOT NULL,
                         reversed INTEGER NOT NULL DEFAULT 0,
                         reverses_journal_id INTEGER REFERENCES action_journal(id),
                         executed_at_ms INTEGER NOT NULL,
                         undone_at_ms INTEGER
                     );
                     CREATE INDEX idx_action_journal_plan ON action_journal(plan_id, id);",
                )
                .unwrap();
            catalog
                .conn
                .execute(
                    "INSERT INTO item_tags (item_id, tag, created_at_ms) VALUES (?1, 'legacy-tag', 1)",
                    params![item_id],
                )
                .unwrap();
            catalog
                .conn
                .execute(
                    "INSERT INTO action_plans (id, status, created_at_ms, executed_at_ms, note)
                     VALUES ('p1', 'executed', 1, 2, 'historical plan')",
                    [],
                )
                .unwrap();
            catalog
                .conn
                .execute(
                    "INSERT INTO action_plan_items (
                         plan_id, action_index, action_kind, item_id, source_id, source_name,
                         before_locator, after_locator, expected_size_bytes, expected_modified_ns,
                         expected_content_hash, approval_status
                     ) VALUES ('p1', 0, 'archive', ?1, ?2, 'docs', ?3, '/archive/note.txt', 27, 1, 'h1', 'auto_approved')",
                    params![item_id, source.id, canonical_note],
                )
                .unwrap();
            catalog
                .conn
                .execute(
                    "INSERT INTO action_journal (
                         plan_id, action_kind, item_id, source_id, before_locator, after_locator,
                         size_bytes, content_hash, status, executed_at_ms
                     ) VALUES ('p1', 'archive', ?1, ?2, ?3, '/archive/note.txt', 27, 'h1', 'executed', 2)",
                    params![item_id, source.id, canonical_note],
                )
                .unwrap();
        }

        let mut reopened = Catalog::open(&path).unwrap();
        let suite = crate::interpreter::InterpreterSuite::native();

        // 1. Idle sync succeeds cleanly with updated=0, skipped=1.
        let idle = reopened.sync_all_sources(&suite).unwrap();
        assert!(idle[0].errors.is_empty(), "{:?}", idle[0].errors);
        assert_eq!(idle[0].indexed, 0);
        assert_eq!(idle[0].updated, 0);
        assert_eq!(idle[0].skipped, 1);

        // 2. Search and Peek both succeed on the reopened legacy Catalog.
        let hits = reopened
            .search(&SearchQuery::new("legacy catalog"))
            .unwrap();
        assert_eq!(hits.len(), 1);
        let peeked = reopened.peek(&PeekRequest::new(&canonical_note)).unwrap();
        assert!(
            peeked
                .excerpts
                .iter()
                .any(|e| e.text.contains("legacy catalog upgrade note"))
        );

        // 3. Content-changed sync updates the item cleanly despite item-linked legacy rows.
        std::fs::write(&note_path, "updated content after everyindex migration").unwrap();
        let changed = reopened.sync_all_sources(&suite).unwrap();
        assert!(changed[0].errors.is_empty(), "{:?}", changed[0].errors);
        assert_eq!(changed[0].updated, 1);
        let updated_hits = reopened
            .search(&SearchQuery::new("everyindex migration"))
            .unwrap();
        assert_eq!(updated_hits.len(), 1);

        // Legacy rows are left untouched (never read, never dropped).
        let journal_rows: i64 = reopened
            .conn
            .query_row("SELECT COUNT(*) FROM action_journal", [], |row| row.get(0))
            .unwrap();
        let plan_item_rows: i64 = reopened
            .conn
            .query_row("SELECT COUNT(*) FROM action_plan_items", [], |row| {
                row.get(0)
            })
            .unwrap();
        let tag_rows: i64 = reopened
            .conn
            .query_row("SELECT COUNT(*) FROM item_tags", [], |row| row.get(0))
            .unwrap();
        assert_eq!(journal_rows, 1);
        assert_eq!(plan_item_rows, 1);
        assert_eq!(tag_rows, 1);
    }
}
