//! Item lookup and locator resolution.
//!
//! These are the narrow, read-only Item-level primitives the Peek/Triage paths share:
//! resolving a raw locator, `item:<id>` reference, or Segment locator
//! (`<item>#<start_ms>-<end_ms>`) to a Catalog Item, and loading the owning Source and
//! its read-only Connector.

use super::snippet::normalize_unicode_spaces;
use super::{Catalog, CatalogError, CatalogItemRecord, Result, row_to_source};

use crate::connector::{
    ApplePhotosConnector, Connector, IcloudDriveConnector, ItemStatus, LocalFolderConnector,
    RcloneConnector, Source, SourceKind,
};
use rusqlite::{OptionalExtension, params};

impl Catalog {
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
