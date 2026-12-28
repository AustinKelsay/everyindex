//! Item lookup and locator resolution.
//!
//! These are the narrow, read-only Item-level primitives the Peek/Triage paths share:
//! resolving a raw locator, `item:<id>` reference, or Segment locator
//! (`<item>#<start_ms>-<end_ms>`) to a Catalog Item, and loading the owning Source and
//! its read-only Connector.

use super::snippet::normalize_unicode_spaces;
use super::{Catalog, CatalogError, Result, row_to_source};

use crate::connector::{
    AppleMailConnector, AppleMessagesConnector, AppleNotesConnector, ApplePhotosConnector,
    AppleVoiceMemosConnector, BrowserConnector, CalendarConnector, Connector, ContactsConnector,
    IcloudDriveConnector, LocalFolderConnector, MaterializedItem, RcloneConnector,
    RemindersConnector, Source, SourceKind,
};
use rusqlite::{OptionalExtension, params};
use std::path::PathBuf;

impl Catalog {
    pub(super) fn lookup_item_locator(&self, item_id: i64) -> Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT locator FROM items WHERE id = ?1",
                params![item_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(CatalogError::from)
    }

    pub(super) fn load_source_for_item(&self, item_id: i64) -> Result<Option<Source>> {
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

    pub(super) fn materialize_preview_for_source(
        &self,
        source: &Source,
        locator: &str,
    ) -> std::result::Result<MaterializedItem, crate::connector::ConnectorError> {
        if source.kind == SourceKind::ApplePhotos
            && let Ok(mut cache) = self.photos_connectors.lock()
        {
            let root = PathBuf::from(&source.root_locator);
            let connector = cache
                .entry(root.clone())
                .or_insert_with(|| ApplePhotosConnector::new(root));
            return connector.materialize_preview(locator);
        }
        self.connector_for_source(source)
            .map_err(|e| crate::connector::ConnectorError::Database(e.to_string()))?
            .materialize_preview(locator)
    }

    pub(super) fn connector_for_source(&self, source: &Source) -> Result<Box<dyn Connector>> {
        Ok(match source.kind {
            SourceKind::LocalFolder => Box::new(
                LocalFolderConnector::new(&source.root_locator)
                    .with_protected_paths(self.protected_paths()?)
                    .with_excludes(source.exclude_patterns.clone()),
            ),
            SourceKind::IcloudDrive => Box::new(
                IcloudDriveConnector::new(&source.root_locator)
                    .with_protected_paths(self.protected_paths()?)
                    .with_excludes(source.exclude_patterns.clone()),
            ),
            SourceKind::ApplePhotos => Box::new(ApplePhotosConnector::new(&source.root_locator)),
            SourceKind::AppleMessages => {
                Box::new(AppleMessagesConnector::new(&source.root_locator))
            }
            SourceKind::Calendar => {
                if source.root_locator == crate::connector::calendar::LIVE_ROOT
                    && let Some(provider) = &self.live_calendar
                {
                    return Ok(Box::new(CalendarConnector::live(provider.clone())));
                }
                Box::new(CalendarConnector::new(&source.root_locator))
            }
            SourceKind::Reminders => {
                if source.root_locator == crate::connector::reminders::LIVE_ROOT
                    && let Some(provider) = &self.live_reminders
                {
                    return Ok(Box::new(RemindersConnector::live(provider.clone())));
                }
                Box::new(RemindersConnector::new(&source.root_locator))
            }
            SourceKind::Contacts => {
                if source.root_locator == crate::connector::contacts::LIVE_ROOT
                    && let Some(provider) = &self.live_contacts
                {
                    return Ok(Box::new(ContactsConnector::live(provider.clone())));
                }
                Box::new(ContactsConnector::new(&source.root_locator))
            }
            SourceKind::AppleMail => Box::new(AppleMailConnector::new(&source.root_locator)),
            SourceKind::AppleNotes => Box::new(AppleNotesConnector::new(&source.root_locator)),
            SourceKind::AppleVoiceMemos => {
                Box::new(AppleVoiceMemosConnector::new(&source.root_locator))
            }
            SourceKind::Browser => Box::new(BrowserConnector::new(&source.root_locator)),
            SourceKind::Executor => Box::new(crate::connector::executor::ExecutorConnector::new(
                &source.root_locator,
            )),
            SourceKind::Rclone => Box::new(
                RcloneConnector::new(&source.root_locator)
                    .with_binary(self.rclone_bin())
                    .with_excludes(source.exclude_patterns.clone()),
            ),
        })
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

    /// Unified Item + optional Segment resolution shared by `peek`, `list_decisions`, and `triage`.
    /// Supports `item:<id>` references, raw locators, canonicalized paths, Unicode whitespace
    /// normalization, explicit `segment_id`, and `<locator>#<start_ms>-<end_ms>` segment suffixes.
    pub(super) fn resolve_item_and_segment(
        &self,
        locator: &str,
        item_id: Option<i64>,
        segment_id: Option<i64>,
    ) -> Result<(super::PeekResult, Option<super::Segment>)> {
        // Exact locator match takes precedence over `#<start_ms>-<end_ms>` segment splitting
        // so Maildir filenames or Thunderbird folder names ending in `#1-2` still resolve.
        if item_id.is_none()
            && segment_id.is_none()
            && let Some(exact) = self.load_item_for_peek(locator)?
        {
            return Ok((exact, None));
        }

        let (base_locator, parsed_range) = parse_segment_locator(locator);
        let effective_item_id = item_id.or_else(|| parse_item_id_locator(base_locator));

        let mut item_row = if let Some(id) = effective_item_id {
            self.load_item_for_peek_by_id(id)?
        } else {
            self.load_item_for_peek(base_locator)?
        };

        if item_row.is_none()
            && effective_item_id.is_none()
            && let Ok(canonical) = std::fs::canonicalize(base_locator)
        {
            let canonical_str = canonical.to_string_lossy().into_owned();
            if canonical_str != base_locator {
                item_row = self.load_item_for_peek(&canonical_str)?;
            }
        }

        if item_row.is_none()
            && effective_item_id.is_none()
            && let Some(matched_id) =
                self.find_unique_item_id_by_normalized_whitespace(base_locator)?
        {
            item_row = self.load_item_for_peek_by_id(matched_id)?;
        }

        let item = item_row.ok_or_else(|| {
            let label = if let Some(id) = item_id {
                format!("item:{id}")
            } else {
                locator.to_string()
            };
            CatalogError::ItemNotFound(label)
        })?;

        let resolved_segment = if let Some(seg_id) = segment_id {
            Some(
                self.load_segment_by_id(item.item_id, seg_id)?
                    .ok_or_else(|| {
                        CatalogError::SegmentNotFound(format!(
                            "segment_id={seg_id} for item '{}'",
                            item.locator
                        ))
                    })?,
            )
        } else if let Some((start_ms, end_ms)) = parsed_range {
            Some(
                self.load_segment_by_range(item.item_id, start_ms, end_ms)?
                    .ok_or_else(|| {
                        CatalogError::SegmentNotFound(format!(
                            "{start_ms}-{end_ms} for item '{}'",
                            item.locator
                        ))
                    })?,
            )
        } else {
            None
        };

        Ok((item, resolved_segment))
    }
}

pub(crate) fn format_segment_locator(item_locator: &str, start_ms: i64, end_ms: i64) -> String {
    format!("{item_locator}#{start_ms}-{end_ms}")
}

pub(crate) fn parse_segment_locator(locator: &str) -> (&str, Option<(i64, i64)>) {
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

pub(crate) fn parse_item_id_locator(input: &str) -> Option<i64> {
    let trimmed = input.trim();
    let rest = trimmed
        .strip_prefix("item:")
        .or_else(|| trimmed.strip_prefix("item#"))?;
    rest.trim().parse::<i64>().ok().filter(|id| *id > 0)
}
