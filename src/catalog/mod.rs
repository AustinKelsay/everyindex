//! Catalog stores Item locators, Segment timestamps, and Interpretations in SQLite + FTS5 + sqlite-vec.

mod schema;

use crate::connector::{
    Connector, ConnectorError, ItemMediaKind, ItemStatus, LocalFolderConnector, Source, SourceKind,
};
use crate::interpreter::{Interpretation, InterpreterSuite};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Once;
use std::time::{SystemTime, UNIX_EPOCH};
use thiserror::Error;

pub const DEFAULT_SEARCH_LIMIT: usize = 10;
pub const DEFAULT_MAX_SNIPPET_CHARS: usize = 180;
pub const DEFAULT_PEEK_MAX_CHARS: usize = 1000;

static REGISTER_SQLITE_VEC: Once = Once::new();

fn ensure_sqlite_vec_registered() {
    REGISTER_SQLITE_VEC.call_once(|| unsafe {
        type AutoExtFn = unsafe extern "C" fn(
            *mut rusqlite::ffi::sqlite3,
            *mut *mut std::ffi::c_char,
            *const rusqlite::ffi::sqlite3_api_routines,
        ) -> std::ffi::c_int;

        let init_fn: AutoExtFn = std::mem::transmute::<*const (), AutoExtFn>(
            sqlite_vec::sqlite3_vec_init as *const (),
        );
        rusqlite::ffi::sqlite3_auto_extension(Some(init_fn));
    });
}

#[derive(Debug, Error)]
pub enum CatalogError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("connector error: {0}")]
    Connector(#[from] ConnectorError),
    #[error("invalid source path '{path}': {reason}")]
    InvalidSourcePath { path: String, reason: String },
    #[error("unknown source kind in catalog: {0}")]
    UnknownSourceKind(String),
    #[error("unknown media kind in catalog: {0}")]
    UnknownMediaKind(String),
    #[error("unknown item status in catalog: {0}")]
    UnknownItemStatus(String),
    #[error("source not found: {0}")]
    SourceNotFound(String),
    #[error("item not found for locator: {0}")]
    ItemNotFound(String),
}

pub type Result<T> = std::result::Result<T, CatalogError>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncItemError {
    pub locator: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncReport {
    pub source_name: String,
    pub indexed: usize,
    pub updated: usize,
    pub skipped: usize,
    pub marked_stale: usize,
    pub errors: Vec<SyncItemError>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchQuery {
    pub text: String,
    pub source: Option<String>,
    pub limit: usize,
    pub max_snippet_chars: usize,
}

impl SearchQuery {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            source: None,
            limit: DEFAULT_SEARCH_LIMIT,
            max_snippet_chars: DEFAULT_MAX_SNIPPET_CHARS,
        }
    }

    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = Some(source.into());
        self
    }

    pub fn with_limit(mut self, limit: usize) -> Self {
        self.limit = limit;
        self
    }

    pub fn with_max_snippet_chars(mut self, max_snippet_chars: usize) -> Self {
        self.max_snippet_chars = max_snippet_chars;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Match {
    pub item_id: i64,
    pub segment_id: Option<i64>,
    pub locator: String,
    pub relative_path: String,
    pub source_name: String,
    pub media_kind: ItemMediaKind,
    pub interpretation_kind: String,
    pub score: f64,
    pub snippet: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeekRequest {
    pub locator: String,
    pub max_chars: usize,
    pub offset: usize,
}

impl PeekRequest {
    pub fn new(locator: impl Into<String>) -> Self {
        Self {
            locator: locator.into(),
            max_chars: DEFAULT_PEEK_MAX_CHARS,
            offset: 0,
        }
    }

    pub fn with_max_chars(mut self, max_chars: usize) -> Self {
        self.max_chars = max_chars;
        self
    }

    pub fn with_offset(mut self, offset: usize) -> Self {
        self.offset = offset;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeekExcerpt {
    pub interpreter_name: String,
    pub interpreter_version: String,
    pub kind: String,
    pub text: String,
    pub offset: usize,
    pub total_chars: usize,
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeekResult {
    pub item_id: i64,
    pub locator: String,
    pub relative_path: String,
    pub source_name: String,
    pub media_kind: ItemMediaKind,
    pub status: ItemStatus,
    pub size_bytes: u64,
    pub modified_ms: i64,
    pub excerpts: Vec<PeekExcerpt>,
}

struct ExistingItem {
    id: i64,
    size_bytes: u64,
    modified_ns: i64,
    content_hash: String,
    status: ItemStatus,
}

pub struct Catalog {
    conn: Connection,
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
        conn.execute_batch(schema::SCHEMA_SQL)?;
        Ok(Self { conn })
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
        let raw_path = folder_path.as_ref();
        if !raw_path.exists() {
            return Err(CatalogError::InvalidSourcePath {
                path: raw_path.display().to_string(),
                reason: "path does not exist".to_string(),
            });
        }
        let canonical = std::fs::canonicalize(raw_path)?;
        if !canonical.is_dir() {
            return Err(CatalogError::InvalidSourcePath {
                path: canonical.display().to_string(),
                reason: "path is not a directory".to_string(),
            });
        }
        let root_locator = canonical.to_string_lossy().into_owned();

        if let Some(existing) = self.find_source_by_root(&root_locator)? {
            return Ok(existing);
        }

        let derived_name = match name {
            Some(explicit) if !explicit.trim().is_empty() => explicit.trim().to_string(),
            _ => canonical
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| "local".to_string()),
        };

        let now = now_epoch_ms();
        self.conn.execute(
            "INSERT INTO sources (name, kind, root_locator, created_at_ms) VALUES (?1, ?2, ?3, ?4)",
            params![derived_name, SourceKind::LocalFolder.as_str(), root_locator, now],
        )?;

        let id = self.conn.last_insert_rowid();
        Ok(Source {
            id,
            name: derived_name,
            kind: SourceKind::LocalFolder,
            root_locator,
            created_at_ms: now,
            last_synced_at_ms: None,
        })
    }

    pub fn list_sources(&self) -> Result<Vec<Source>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, name, kind, root_locator, created_at_ms, last_synced_at_ms
             FROM sources
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map([], row_to_source)?;
        let mut sources = Vec::new();
        for row in rows {
            sources.push(row?);
        }
        Ok(sources)
    }

    pub fn sync_all_sources(&mut self, interpreters: &InterpreterSuite) -> Result<Vec<SyncReport>> {
        let sources = self.list_sources()?;
        let mut reports = Vec::with_capacity(sources.len());
        for source in sources {
            reports.push(self.sync_source_record(&source, interpreters)?);
        }
        Ok(reports)
    }

    pub fn sync_source(
        &mut self,
        source_name: &str,
        interpreters: &InterpreterSuite,
    ) -> Result<SyncReport> {
        let source = self
            .find_source_by_name(source_name)?
            .ok_or_else(|| CatalogError::SourceNotFound(source_name.to_string()))?;
        self.sync_source_record(&source, interpreters)
    }

    fn sync_source_record(
        &mut self,
        source: &Source,
        interpreters: &InterpreterSuite,
    ) -> Result<SyncReport> {
        let connector = LocalFolderConnector::new(&source.root_locator);
        let scanned_items = connector.scan()?;
        let existing_items = self.load_existing_items(source.id)?;

        let mut report = SyncReport {
            source_name: source.name.clone(),
            indexed: 0,
            updated: 0,
            skipped: 0,
            marked_stale: 0,
            errors: Vec::new(),
        };

        let now = now_epoch_ms();
        let mut seen_locators = HashSet::with_capacity(scanned_items.len());

        for scanned in scanned_items {
            seen_locators.insert(scanned.locator.clone());

            if let Some(existing) = existing_items.get(&scanned.locator) {
                if existing.status == ItemStatus::Active
                    && existing.size_bytes == scanned.size_bytes
                    && existing.modified_ns == scanned.modified_ns
                {
                    self.conn.execute(
                        "UPDATE items SET last_seen_at_ms = ?1 WHERE id = ?2",
                        params![now, existing.id],
                    )?;
                    report.skipped += 1;
                    continue;
                }

                let content_hash = match LocalFolderConnector::hash_file(Path::new(&scanned.locator))
                {
                    Ok(h) => h,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };

                if existing.status == ItemStatus::Active && existing.content_hash == content_hash {
                    self.conn.execute(
                        "UPDATE items
                         SET size_bytes = ?1, modified_ns = ?2, last_seen_at_ms = ?3
                         WHERE id = ?4",
                        params![scanned.size_bytes as i64, scanned.modified_ns, now, existing.id],
                    )?;
                    report.skipped += 1;
                    continue;
                }

                let interpretation = match interpreters
                    .interpret(Path::new(&scanned.locator), scanned.media_kind)
                {
                    Ok(interp) => interp,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };

                let tx = self.conn.transaction()?;
                tx.execute(
                    "UPDATE items
                     SET relative_path = ?1,
                         media_kind = ?2,
                         size_bytes = ?3,
                         modified_ns = ?4,
                         content_hash = ?5,
                         status = 'active',
                         last_seen_at_ms = ?6,
                         indexed_at_ms = ?6
                     WHERE id = ?7",
                    params![
                        scanned.relative_path,
                        scanned.media_kind.as_str(),
                        scanned.size_bytes as i64,
                        scanned.modified_ns,
                        content_hash,
                        now,
                        existing.id
                    ],
                )?;
                replace_item_interpretation(
                    &tx,
                    existing.id,
                    &scanned.relative_path,
                    interpretation.as_ref(),
                    now,
                )?;
                tx.commit()?;
                report.updated += 1;
            } else {
                let content_hash = match LocalFolderConnector::hash_file(Path::new(&scanned.locator))
                {
                    Ok(h) => h,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };

                let interpretation = match interpreters
                    .interpret(Path::new(&scanned.locator), scanned.media_kind)
                {
                    Ok(interp) => interp,
                    Err(err) => {
                        report.errors.push(SyncItemError {
                            locator: scanned.locator,
                            message: err.to_string(),
                        });
                        continue;
                    }
                };

                let tx = self.conn.transaction()?;
                tx.execute(
                    "INSERT INTO items (
                         source_id, locator, relative_path, media_kind,
                         size_bytes, modified_ns, content_hash, status,
                         first_seen_at_ms, last_seen_at_ms, indexed_at_ms
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'active', ?8, ?8, ?8)",
                    params![
                        source.id,
                        scanned.locator,
                        scanned.relative_path,
                        scanned.media_kind.as_str(),
                        scanned.size_bytes as i64,
                        scanned.modified_ns,
                        content_hash,
                        now
                    ],
                )?;
                let item_id = tx.last_insert_rowid();
                replace_item_interpretation(
                    &tx,
                    item_id,
                    &scanned.relative_path,
                    interpretation.as_ref(),
                    now,
                )?;
                tx.commit()?;
                report.indexed += 1;
            }
        }

        for (locator, existing) in &existing_items {
            if existing.status == ItemStatus::Active && !seen_locators.contains(locator) {
                self.conn.execute(
                    "UPDATE items SET status = 'stale' WHERE id = ?1",
                    params![existing.id],
                )?;
                report.marked_stale += 1;
            }
        }

        self.conn.execute(
            "UPDATE sources SET last_synced_at_ms = ?1 WHERE id = ?2",
            params![now, source.id],
        )?;

        Ok(report)
    }

    pub fn search(&self, query: &SearchQuery) -> Result<Vec<Match>> {
        let Some(fts_expr) = build_fts_query(&query.text) else {
            return Ok(Vec::new());
        };
        let limit = query.limit.max(1) as i64;
        let max_snippet_chars = query.max_snippet_chars.max(16);

        let sql = r#"
            SELECT
                items.id,
                interpretations.segment_id,
                items.locator,
                items.relative_path,
                sources.name,
                items.media_kind,
                interpretations.kind,
                bm25(interpretations_fts) AS rank,
                snippet(interpretations_fts, 0, '', '', '...', 24) AS raw_snippet
            FROM interpretations_fts
            JOIN interpretations ON interpretations.id = interpretations_fts.rowid
            JOIN items ON items.id = interpretations.item_id
            JOIN sources ON sources.id = items.source_id
            WHERE interpretations_fts MATCH ?1
              AND items.status = 'active'
              AND (?2 IS NULL OR sources.name = ?2)
            ORDER BY rank ASC, items.id ASC
            LIMIT ?3
        "#;

        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params![fts_expr, query.source.as_deref(), limit], |row| {
            let media_str: String = row.get(5)?;
            let media_kind = ItemMediaKind::parse(&media_str).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    5,
                    rusqlite::types::Type::Text,
                    Box::new(CatalogError::UnknownMediaKind(media_str)),
                )
            })?;
            let raw_rank: f64 = row.get(7)?;
            let raw_snippet: String = row.get(8)?;
            let relative_path: String = row.get(3)?;
            let snippet = format_compact_snippet(&raw_snippet, &relative_path, max_snippet_chars);

            Ok(Match {
                item_id: row.get(0)?,
                segment_id: row.get(1)?,
                locator: row.get(2)?,
                relative_path,
                source_name: row.get(4)?,
                media_kind,
                interpretation_kind: row.get(6)?,
                score: (-raw_rank).max(1e-6),
                snippet,
            })
        })?;

        let mut matches = Vec::new();
        for row in rows {
            matches.push(row?);
        }
        Ok(matches)
    }

    pub fn peek(&self, request: &PeekRequest) -> Result<PeekResult> {
        let mut item_row = self.load_item_for_peek(&request.locator)?;
        if item_row.is_none()
            && let Ok(canonical) = std::fs::canonicalize(&request.locator)
        {
            let canonical_str = canonical.to_string_lossy().into_owned();
            if canonical_str != request.locator {
                item_row = self.load_item_for_peek(&canonical_str)?;
            }
        }

        let mut result =
            item_row.ok_or_else(|| CatalogError::ItemNotFound(request.locator.clone()))?;

        let max_chars = request.max_chars.max(1);
        let mut stmt = self.conn.prepare(
            "SELECT interpreter_name, interpreter_version, kind, content
             FROM interpretations
             WHERE item_id = ?1
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![result.item_id], |row| {
            let interpreter_name: String = row.get(0)?;
            let interpreter_version: String = row.get(1)?;
            let kind: String = row.get(2)?;
            let content: String = row.get(3)?;
            Ok((interpreter_name, interpreter_version, kind, content))
        })?;

        for row in rows {
            let (interpreter_name, interpreter_version, kind, content) = row?;
            let total_chars = content.chars().count();
            let text: String = content
                .chars()
                .skip(request.offset)
                .take(max_chars)
                .collect();
            let shown_chars = text.chars().count();
            let truncated = request.offset.saturating_add(shown_chars) < total_chars;

            result.excerpts.push(PeekExcerpt {
                interpreter_name,
                interpreter_version,
                kind,
                text,
                offset: request.offset,
                total_chars,
                truncated,
            });
        }

        Ok(result)
    }

    fn load_item_for_peek(&self, locator: &str) -> Result<Option<PeekResult>> {
        self.conn
            .query_row(
                "SELECT
                     items.id,
                     items.locator,
                     items.relative_path,
                     sources.name,
                     items.media_kind,
                     items.status,
                     items.size_bytes,
                     items.modified_ns
                 FROM items
                 JOIN sources ON sources.id = items.source_id
                 WHERE items.locator = ?1",
                params![locator],
                |row| {
                    let media_str: String = row.get(4)?;
                    let media_kind = ItemMediaKind::parse(&media_str).ok_or_else(|| {
                        rusqlite::Error::FromSqlConversionFailure(
                            4,
                            rusqlite::types::Type::Text,
                            Box::new(CatalogError::UnknownMediaKind(media_str)),
                        )
                    })?;
                    let status_str: String = row.get(5)?;
                    let status = ItemStatus::parse(&status_str).ok_or_else(|| {
                        rusqlite::Error::FromSqlConversionFailure(
                            5,
                            rusqlite::types::Type::Text,
                            Box::new(CatalogError::UnknownItemStatus(status_str)),
                        )
                    })?;
                    let modified_ns: i64 = row.get(7)?;
                    Ok(PeekResult {
                        item_id: row.get(0)?,
                        locator: row.get(1)?,
                        relative_path: row.get(2)?,
                        source_name: row.get(3)?,
                        media_kind,
                        status,
                        size_bytes: row.get::<_, i64>(6)? as u64,
                        modified_ms: modified_ns / 1_000_000,
                        excerpts: Vec::new(),
                    })
                },
            )
            .optional()
            .map_err(CatalogError::from)
    }

    fn load_existing_items(&self, source_id: i64) -> Result<HashMap<String, ExistingItem>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, locator, size_bytes, modified_ns, content_hash, status
             FROM items
             WHERE source_id = ?1",
        )?;
        let rows = stmt.query_map(params![source_id], |row| {
            let status_str: String = row.get(5)?;
            let status = ItemStatus::parse(&status_str).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    5,
                    rusqlite::types::Type::Text,
                    Box::new(CatalogError::UnknownItemStatus(status_str)),
                )
            })?;
            Ok((
                row.get::<_, String>(1)?,
                ExistingItem {
                    id: row.get(0)?,
                    size_bytes: row.get::<_, i64>(2)? as u64,
                    modified_ns: row.get(3)?,
                    content_hash: row.get(4)?,
                    status,
                },
            ))
        })?;

        let mut map = HashMap::new();
        for row in rows {
            let (locator, item) = row?;
            map.insert(locator, item);
        }
        Ok(map)
    }

    fn find_source_by_root(&self, root_locator: &str) -> Result<Option<Source>> {
        self.conn
            .query_row(
                "SELECT id, name, kind, root_locator, created_at_ms, last_synced_at_ms
                 FROM sources
                 WHERE root_locator = ?1",
                params![root_locator],
                row_to_source,
            )
            .optional()
            .map_err(CatalogError::from)
    }

    fn find_source_by_name(&self, name: &str) -> Result<Option<Source>> {
        self.conn
            .query_row(
                "SELECT id, name, kind, root_locator, created_at_ms, last_synced_at_ms
                 FROM sources
                 WHERE name = ?1",
                params![name],
                row_to_source,
            )
            .optional()
            .map_err(CatalogError::from)
    }
}

fn replace_item_interpretation(
    tx: &rusqlite::Transaction<'_>,
    item_id: i64,
    relative_path: &str,
    interpretation: Option<&Interpretation>,
    now_ms: i64,
) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM interpretations_fts
         WHERE rowid IN (SELECT id FROM interpretations WHERE item_id = ?1)",
        params![item_id],
    )?;
    tx.execute(
        "DELETE FROM interpretations WHERE item_id = ?1",
        params![item_id],
    )?;

    if let Some(interp) = interpretation {
        tx.execute(
            "INSERT INTO interpretations (
                 item_id, segment_id, interpreter_name, interpreter_version,
                 kind, content, created_at_ms
             ) VALUES (?1, NULL, ?2, ?3, ?4, ?5, ?6)",
            params![
                item_id,
                interp.interpreter_name,
                interp.interpreter_version,
                interp.kind.as_str(),
                interp.content,
                now_ms
            ],
        )?;
        let interpretation_id = tx.last_insert_rowid();
        tx.execute(
            "INSERT INTO interpretations_fts (rowid, content, relative_path)
             VALUES (?1, ?2, ?3)",
            params![interpretation_id, interp.content, relative_path],
        )?;
    }

    Ok(())
}

fn build_fts_query(raw: &str) -> Option<String> {
    let tokens: Vec<String> = raw
        .split_whitespace()
        .filter_map(|token| {
            let cleaned = token.replace('"', "");
            let trimmed = cleaned.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(format!("\"{trimmed}\""))
            }
        })
        .collect();
    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" "))
    }
}

fn format_compact_snippet(raw_snippet: &str, fallback: &str, max_chars: usize) -> String {
    let collapsed = collapse_whitespace(raw_snippet);
    let source_text = if collapsed.is_empty() {
        fallback
    } else {
        collapsed.as_str()
    };
    truncate_chars(source_text, max_chars)
}

fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len().min(256));
    let mut prev_space = true;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn truncate_chars(input: &str, max_chars: usize) -> String {
    let count = input.chars().count();
    if count <= max_chars {
        return input.to_string();
    }
    let keep = max_chars.saturating_sub(3);
    let mut out: String = input.chars().take(keep).collect();
    out.push_str("...");
    out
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
    })
}

pub(crate) fn now_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
