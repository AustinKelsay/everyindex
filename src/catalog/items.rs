//! Item lookup, locator resolution, tags, and in-place locator rewrites.
//!
//! These are the narrow Item-level primitives the Action boundary (`crate::action`)
//! and the Peek/Triage paths share: resolving a raw locator, `item:<id>` reference,
//! or Segment locator (`<item>#<start_ms>-<end_ms>`) to a Catalog Item; loading the
//! owning Source and its Connector; reading and writing Owner tags; and rewriting an
//! Item's locator inside an Action journal transaction after a reversible move/rename.

use super::snippet::normalize_unicode_spaces;
use super::{
    Catalog, CatalogError, CatalogItemRecord, ItemLocatorUpdate, Result, StoredDecision,
    row_to_source,
};

use crate::connector::{
    ApplePhotosConnector, Connector, IcloudDriveConnector, ItemStatus, LocalFolderConnector,
    RcloneConnector, Source, SourceKind,
};
use rusqlite::{OptionalExtension, params};
use std::path::Path;

impl Catalog {
    pub(crate) fn lookup_item_for_action(
        &self,
        locator: &str,
    ) -> Result<Option<CatalogItemRecord>> {
        let query = "SELECT
                items.id,
                items.source_id,
                sources.name,
                sources.kind,
                sources.root_locator,
                items.locator,
                items.relative_path,
                items.size_bytes,
                items.modified_ns,
                items.content_hash,
                items.status
             FROM items
             JOIN sources ON sources.id = items.source_id
             WHERE items.locator = ?1";

        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<CatalogItemRecord> {
            let kind_str: String = row.get(3)?;
            let source_kind = SourceKind::parse(&kind_str).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    3,
                    rusqlite::types::Type::Text,
                    Box::new(CatalogError::UnknownSourceKind(kind_str)),
                )
            })?;
            let status_str: String = row.get(10)?;
            let status = ItemStatus::parse(&status_str).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    10,
                    rusqlite::types::Type::Text,
                    Box::new(CatalogError::UnknownItemStatus(status_str)),
                )
            })?;
            Ok(CatalogItemRecord {
                id: row.get(0)?,
                source_id: row.get(1)?,
                source_name: row.get(2)?,
                source_kind,
                source_root: row.get(4)?,
                locator: row.get(5)?,
                relative_path: row.get(6)?,
                size_bytes: row.get::<_, i64>(7)? as u64,
                modified_ns: row.get(8)?,
                content_hash: row.get(9)?,
                status,
            })
        };

        if let Some(parsed_id) = parse_item_id_locator(locator) {
            return self.lookup_item_by_id(parsed_id);
        }

        if let Some(found) = self
            .conn
            .query_row(query, params![locator], map_row)
            .optional()?
        {
            return Ok(Some(found));
        }

        if let Ok(canonical) = std::fs::canonicalize(locator) {
            let canonical_str = canonical.to_string_lossy().into_owned();
            if canonical_str != locator
                && let Some(found) = self
                    .conn
                    .query_row(query, params![canonical_str], map_row)
                    .optional()?
            {
                return Ok(Some(found));
            }
        }

        if let Some(matched_id) = self.find_unique_item_id_by_normalized_whitespace(locator)? {
            return self.lookup_item_by_id(matched_id);
        }

        Ok(None)
    }

    pub(crate) fn lookup_item_by_id(&self, item_id: i64) -> Result<Option<CatalogItemRecord>> {
        self.conn
            .query_row(
                "SELECT
                    items.id,
                    items.source_id,
                    sources.name,
                    sources.kind,
                    sources.root_locator,
                    items.locator,
                    items.relative_path,
                    items.size_bytes,
                    items.modified_ns,
                    items.content_hash,
                    items.status
                 FROM items
                 JOIN sources ON sources.id = items.source_id
                 WHERE items.id = ?1",
                params![item_id],
                |row| {
                    let kind_str: String = row.get(3)?;
                    let source_kind = SourceKind::parse(&kind_str).ok_or_else(|| {
                        rusqlite::Error::FromSqlConversionFailure(
                            3,
                            rusqlite::types::Type::Text,
                            Box::new(CatalogError::UnknownSourceKind(kind_str)),
                        )
                    })?;
                    let status_str: String = row.get(10)?;
                    let status = ItemStatus::parse(&status_str).ok_or_else(|| {
                        rusqlite::Error::FromSqlConversionFailure(
                            10,
                            rusqlite::types::Type::Text,
                            Box::new(CatalogError::UnknownItemStatus(status_str)),
                        )
                    })?;
                    Ok(CatalogItemRecord {
                        id: row.get(0)?,
                        source_id: row.get(1)?,
                        source_name: row.get(2)?,
                        source_kind,
                        source_root: row.get(4)?,
                        locator: row.get(5)?,
                        relative_path: row.get(6)?,
                        size_bytes: row.get::<_, i64>(7)? as u64,
                        modified_ns: row.get(8)?,
                        content_hash: row.get(9)?,
                        status,
                    })
                },
            )
            .optional()
            .map_err(CatalogError::from)
    }

    pub(crate) fn load_source_for_item(&self, item_id: i64) -> Result<Option<Source>> {
        self.conn
            .query_row(
                "SELECT sources.id, sources.name, sources.kind, sources.root_locator,
                        sources.created_at_ms, sources.last_synced_at_ms
                 FROM items
                 JOIN sources ON sources.id = items.source_id
                 WHERE items.id = ?1",
                params![item_id],
                row_to_source,
            )
            .optional()
            .map_err(CatalogError::from)
    }

    pub(crate) fn connector_for_source(&self, source: &Source) -> Result<Box<dyn Connector>> {
        match source.kind {
            SourceKind::LocalFolder => {
                Ok(Box::new(LocalFolderConnector::new(&source.root_locator)))
            }
            SourceKind::IcloudDrive => {
                Ok(Box::new(IcloudDriveConnector::new(&source.root_locator)))
            }
            SourceKind::ApplePhotos => {
                Ok(Box::new(ApplePhotosConnector::new(&source.root_locator)))
            }
            SourceKind::Rclone => Ok(Box::new(
                RcloneConnector::new(&source.root_locator).with_binary(self.rclone_bin()),
            )),
        }
    }

    pub(crate) fn load_item_decisions(&self, item_id: i64) -> Result<Vec<StoredDecision>> {
        self.load_stored_decisions(item_id, None)
    }

    pub(crate) fn item_has_tag(&self, item_id: i64, tag: &str) -> Result<bool> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM item_tags WHERE item_id = ?1 AND tag = ?2",
            params![item_id, tag],
            |row| row.get(0),
        )?;
        Ok(count > 0)
    }

    pub(crate) fn add_item_tag_in_tx(
        tx: &rusqlite::Transaction<'_>,
        item_id: i64,
        tag: &str,
        now_ms: i64,
    ) -> rusqlite::Result<()> {
        tx.execute(
            "INSERT OR IGNORE INTO item_tags (item_id, tag, created_at_ms)
             VALUES (?1, ?2, ?3)",
            params![item_id, tag, now_ms],
        )?;
        Ok(())
    }

    pub(crate) fn remove_item_tag_in_tx(
        tx: &rusqlite::Transaction<'_>,
        item_id: i64,
        tag: &str,
    ) -> rusqlite::Result<usize> {
        tx.execute(
            "DELETE FROM item_tags WHERE item_id = ?1 AND tag = ?2",
            params![item_id, tag],
        )
    }

    pub(super) fn load_item_tags(&self, item_id: i64) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT tag FROM item_tags WHERE item_id = ?1 ORDER BY tag ASC")?;
        let rows = stmt.query_map(params![item_id], |row| row.get::<_, String>(0))?;
        let mut tags = Vec::new();
        for row in rows {
            tags.push(row?);
        }
        Ok(tags)
    }

    pub fn list_item_tags(&self, locator: &str) -> Result<Vec<String>> {
        let (base_locator, _) = parse_segment_locator(locator);
        let item_id = self
            .resolve_item_id(base_locator)?
            .ok_or_else(|| CatalogError::ItemNotFound(locator.to_string()))?;
        self.load_item_tags(item_id)
    }

    pub(crate) fn find_matching_source_for_locator(&self, locator: &str) -> Result<Option<Source>> {
        let sources = self.list_sources()?;

        if let Some((lib_name, _uuid)) = ApplePhotosConnector::parse_locator(locator) {
            for src in sources {
                if src.kind == SourceKind::ApplePhotos
                    && ApplePhotosConnector::library_name_for_root(Path::new(&src.root_locator))
                        == lib_name
                {
                    return Ok(Some(src));
                }
            }
            return Ok(None);
        }

        if let Some((remote, rel_path)) = RcloneConnector::parse_locator(locator) {
            let mut best: Option<(usize, Source)> = None;
            for src in sources {
                if src.kind != SourceKind::Rclone {
                    continue;
                }
                let Some((src_remote, src_sub)) =
                    RcloneConnector::split_remote_root(&src.root_locator)
                else {
                    continue;
                };
                if src_remote != remote {
                    continue;
                }
                let matches_prefix = src_sub.is_empty()
                    || rel_path == src_sub
                    || rel_path.starts_with(&format!("{src_sub}/"));
                if matches_prefix {
                    let score = src_sub.len();
                    if best.as_ref().is_none_or(|(best_len, _)| score >= *best_len) {
                        best = Some((score, src));
                    }
                }
            }
            return Ok(best.map(|(_, src)| src));
        }

        let target = Path::new(locator);
        let mut best: Option<(usize, Source)> = None;
        for src in sources {
            if !matches!(
                src.kind,
                SourceKind::LocalFolder | SourceKind::IcloudDrive | SourceKind::ApplePhotos
            ) {
                continue;
            }
            let root = Path::new(&src.root_locator);
            if target.starts_with(root) {
                let len = src.root_locator.len();
                if best.as_ref().is_none_or(|(best_len, _)| len > *best_len) {
                    best = Some((len, src));
                }
            }
        }
        Ok(best.map(|(_, src)| src))
    }

    pub(crate) fn update_item_locator_in_tx(
        tx: &rusqlite::Transaction<'_>,
        update: &ItemLocatorUpdate<'_>,
    ) -> rusqlite::Result<()> {
        tx.execute(
            "UPDATE items
             SET source_id = ?1,
                 locator = ?2,
                 relative_path = ?3,
                 size_bytes = ?4,
                 modified_ns = ?5,
                 content_hash = ?6,
                 status = 'active',
                 last_seen_at_ms = ?7
             WHERE id = ?8",
            params![
                update.source_id,
                update.new_locator,
                update.new_relative_path,
                update.size_bytes as i64,
                update.modified_ns,
                update.content_hash,
                update.now_ms,
                update.item_id
            ],
        )?;

        // Refresh relative_path in FTS5 index so filename & lexical search reflect the move/rename immediately.
        let mut stmt = tx.prepare("SELECT id, content FROM interpretations WHERE item_id = ?1")?;
        let interps: Vec<(i64, String)> = stmt
            .query_map(params![update.item_id], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);

        tx.execute(
            "DELETE FROM interpretations_fts
             WHERE rowid IN (SELECT id FROM interpretations WHERE item_id = ?1)",
            params![update.item_id],
        )?;
        for (interp_id, content) in interps {
            tx.execute(
                "INSERT INTO interpretations_fts (rowid, content, relative_path)
                 VALUES (?1, ?2, ?3)",
                params![interp_id, content, update.new_relative_path],
            )?;
        }

        Ok(())
    }

    pub(super) fn resolve_item_id(&self, locator: &str) -> Result<Option<i64>> {
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM items WHERE locator = ?1",
                params![locator],
                |row| row.get(0),
            )
            .optional()?;
        if found.is_some() {
            return Ok(found);
        }
        if let Ok(canonical) = std::fs::canonicalize(locator) {
            let canonical_str = canonical.to_string_lossy().into_owned();
            if canonical_str != locator {
                return self
                    .conn
                    .query_row(
                        "SELECT id FROM items WHERE locator = ?1",
                        params![canonical_str],
                        |row| row.get(0),
                    )
                    .optional()
                    .map_err(CatalogError::from);
            }
        }
        Ok(None)
    }

    pub(super) fn find_unique_item_id_by_normalized_whitespace(
        &self,
        locator: &str,
    ) -> Result<Option<i64>> {
        let needle = normalize_unicode_spaces(locator);
        if needle.is_empty() {
            return Ok(None);
        }
        let mut stmt = self
            .conn
            .prepare("SELECT id, locator FROM items WHERE status = 'active'")?;
        let mut matched: Option<i64> = None;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (id, stored) = row?;
            if normalize_unicode_spaces(&stored) == needle {
                if matched.is_some() {
                    return Ok(None);
                }
                matched = Some(id);
            }
        }
        Ok(matched)
    }
}

pub(crate) fn format_segment_locator(item_locator: &str, start_ms: i64, end_ms: i64) -> String {
    format!("{item_locator}#{start_ms}-{end_ms}")
}

pub(super) fn parse_segment_locator(locator: &str) -> (&str, Option<(i64, i64)>) {
    let Some((base, suffix)) = locator.rsplit_once('#') else {
        return (locator, None);
    };
    let Some((start_str, end_str)) = suffix.split_once('-') else {
        return (locator, None);
    };
    match (start_str.parse::<i64>(), end_str.parse::<i64>()) {
        (Ok(start), Ok(end)) if start >= 0 && end >= start => (base, Some((start, end))),
        _ => (locator, None),
    }
}

pub(super) fn parse_item_id_locator(input: &str) -> Option<i64> {
    let trimmed = input.trim();
    let rest = trimmed
        .strip_prefix("item:")
        .or_else(|| trimmed.strip_prefix("item#"))?;
    rest.trim().parse::<i64>().ok().filter(|id| *id > 0)
}
