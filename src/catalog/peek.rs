//! Peek: bounded inspection of a single Match.
//!
//! `Catalog::peek` resolves a Match locator (Item, `item:<id>`, or Segment) and
//! returns a bounded view of it: metadata, paged OCR/text excerpts, a size-capped
//! keyframe JPEG, a Segment transcript window, and stored Decisions.
//! Every view is capped (`max_chars`, keyframe max dimension) so an Agent gets
//! detail without flooding its context.

use super::items::format_segment_locator;
use super::{
    Catalog, CatalogError, PeekExcerpt, PeekKeyframe, PeekRequest, PeekResult, PeekSegment,
    PeekTranscript, PeekView, Result, Segment,
};

use crate::connector::{ItemMediaKind, ItemStatus};
use crate::interpreter::{
    InterpretationKind, encode_base64, extract_keyframe_jpeg, render_bounded_image_jpeg,
};
use rusqlite::{OptionalExtension, params};

impl Catalog {
    pub fn list_segments(&self, locator: &str) -> Result<Vec<Segment>> {
        let item_id = self
            .resolve_item_id(locator)?
            .ok_or_else(|| CatalogError::ItemNotFound(locator.to_string()))?;

        let mut stmt = self.conn.prepare(
            "SELECT id, item_id, segment_index, start_ms, end_ms
             FROM segments
             WHERE item_id = ?1
             ORDER BY segment_index ASC, start_ms ASC",
        )?;
        let rows = stmt.query_map(params![item_id], |row| {
            Ok(Segment {
                id: row.get(0)?,
                item_id: row.get(1)?,
                segment_index: row.get::<_, i64>(2)? as usize,
                start_ms: row.get(3)?,
                end_ms: row.get(4)?,
            })
        })?;
        let mut segments = Vec::new();
        for row in rows {
            segments.push(row?);
        }
        Ok(segments)
    }

    pub fn peek(&self, request: &PeekRequest) -> Result<PeekResult> {
        self.peek_inner(request, false)
    }

    pub(crate) fn peek_inner(
        &self,
        request: &PeekRequest,
        rerank_preview: bool,
    ) -> Result<PeekResult> {
        let (mut result, mut resolved_segment) =
            self.resolve_item_and_segment(&request.locator, request.item_id, request.segment_id)?;

        // Old Catalogs can still contain excerpts. Never render the original or
        // read any cached content once the Source no longer includes this Item.
        if result.status == ItemStatus::Stale {
            return Ok(result);
        }

        let wants_excerpts = request.views.contains(&PeekView::Excerpts);
        let wants_ocr = request.views.contains(&PeekView::Ocr);
        let wants_keyframe = request.views.contains(&PeekView::Keyframe);
        let wants_transcript = request.views.contains(&PeekView::Transcript);
        let wants_decisions = request.views.contains(&PeekView::Decisions);
        result.media = self.load_media_facts(result.item_id)?;
        let (mail_message_id, mail_metadata_covered) = if result.status == ItemStatus::Active
            && crate::connector::is_mail_message_locator(&result.locator)
        {
            self.load_mail_message_id(result.item_id)?
        } else {
            (None, false)
        };
        result.message_id = mail_message_id;
        result.executor_ref =
            if result.status == ItemStatus::Active && result.locator.starts_with("executor://") {
                self.load_executor_ref(result.item_id)?
            } else {
                None
            };

        if resolved_segment.is_none() && wants_keyframe && result.media_kind == ItemMediaKind::Video
        {
            resolved_segment = self.load_first_segment(result.item_id)?;
        }

        if let Some(ref seg) = resolved_segment {
            result.segment = Some(PeekSegment {
                id: seg.id,
                segment_index: seg.segment_index,
                start_ms: seg.start_ms,
                end_ms: seg.end_ms,
                timestamp_locator: format_segment_locator(
                    &result.locator,
                    seg.start_ms,
                    seg.end_ms,
                ),
            });
        }

        if wants_excerpts || wants_ocr {
            let max_chars = request.max_chars.max(1);
            let seg_filter = resolved_segment.as_ref().map(|s| s.id);
            let ocr_only = wants_ocr && !wants_excerpts;
            let mut stmt = self.conn.prepare(
                "SELECT interpreter_name, interpreter_version, kind, content, segment_id
                 FROM interpretations
                 WHERE item_id = ?1
                   AND (?2 IS NULL OR segment_id IS NULL OR segment_id = ?2)
                 ORDER BY id ASC",
            )?;
            let rows = stmt.query_map(params![result.item_id, seg_filter], |row| {
                let interpreter_name: String = row.get(0)?;
                let interpreter_version: String = row.get(1)?;
                let kind: String = row.get(2)?;
                let content: String = row.get(3)?;
                let segment_id: Option<i64> = row.get(4)?;
                Ok((
                    interpreter_name,
                    interpreter_version,
                    kind,
                    content,
                    segment_id,
                ))
            })?;

            for row in rows {
                let (interpreter_name, interpreter_version, kind, content, _segment_id) = row?;
                if ocr_only && kind != InterpretationKind::Ocr.as_str() {
                    continue;
                }
                if wants_transcript && kind == InterpretationKind::Transcript.as_str() {
                    continue;
                }
                let display_content = if crate::connector::is_mail_message_locator(&result.locator)
                    && (kind == InterpretationKind::Text.as_str()
                        || kind == InterpretationKind::LocatorSummary.as_str())
                {
                    std::borrow::Cow::Owned(
                        crate::connector::apple_mail::message_id::sanitize_rendered_mail_text(
                            &content,
                            result.modified_ms.saturating_mul(1_000_000),
                            result.message_id.as_deref(),
                            mail_metadata_covered,
                        ),
                    )
                } else {
                    std::borrow::Cow::Borrowed(content.as_str())
                };
                let total_chars = display_content.chars().count();
                let text: String = display_content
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
        }

        if wants_transcript {
            struct TranscriptRow {
                interpreter_name: String,
                interpreter_version: String,
                content: String,
                start_ms: Option<i64>,
                end_ms: Option<i64>,
            }

            let max_chars = request.max_chars.max(1);
            let seg_filter = resolved_segment.as_ref().map(|s| s.id);
            let mut stmt = self.conn.prepare(
                "SELECT
                     interpretations.interpreter_name,
                     interpretations.interpreter_version,
                     interpretations.content,
                     segments.start_ms,
                     segments.end_ms
                 FROM interpretations
                 LEFT JOIN segments ON segments.id = interpretations.segment_id
                 WHERE interpretations.item_id = ?1
                   AND interpretations.kind = 'transcript'
                   AND (?2 IS NULL OR interpretations.segment_id = ?2)
                 ORDER BY COALESCE(segments.segment_index, 0) ASC, interpretations.id ASC",
            )?;
            let rows: Vec<TranscriptRow> = stmt
                .query_map(params![result.item_id, seg_filter], |row| {
                    Ok(TranscriptRow {
                        interpreter_name: row.get(0)?,
                        interpreter_version: row.get(1)?,
                        content: row.get(2)?,
                        start_ms: row.get(3)?,
                        end_ms: row.get(4)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;

            if !rows.is_empty() {
                let interpreter_name = rows[0].interpreter_name.clone();
                let interpreter_version = rows[0].interpreter_version.clone();
                let start_ms = resolved_segment
                    .as_ref()
                    .map(|s| s.start_ms)
                    .or_else(|| rows.iter().filter_map(|r| r.start_ms).min());
                let end_ms = resolved_segment
                    .as_ref()
                    .map(|s| s.end_ms)
                    .or_else(|| rows.iter().filter_map(|r| r.end_ms).max());
                let full_text = rows
                    .into_iter()
                    .map(|r| r.content)
                    .collect::<Vec<_>>()
                    .join("\n");
                let total_chars = full_text.chars().count();
                let text: String = full_text
                    .chars()
                    .skip(request.offset)
                    .take(max_chars)
                    .collect();
                let shown_chars = text.chars().count();
                let truncated = request.offset.saturating_add(shown_chars) < total_chars;

                result.transcript = Some(PeekTranscript {
                    interpreter_name,
                    interpreter_version,
                    start_ms,
                    end_ms,
                    text,
                    offset: request.offset,
                    total_chars,
                    truncated,
                });
            }
        }

        if wants_keyframe
            && matches!(
                result.media_kind,
                ItemMediaKind::Video | ItemMediaKind::Image
            )
        {
            let timestamp_ms = match (&result.media_kind, &resolved_segment) {
                (ItemMediaKind::Video, Some(seg)) => seg.start_ms + (seg.end_ms - seg.start_ms) / 2,
                _ => 0,
            };
            let source = self
                .load_source_for_item(result.item_id)?
                .ok_or_else(|| CatalogError::SourceNotFound(result.source_name.clone()))?;
            let materialized = if rerank_preview {
                // Recheck at Peek time in case Sync changed the Source after search.
                if source.kind == crate::connector::SourceKind::Rclone {
                    return Ok(result);
                }
                self.materialize_preview_for_source(&source, &result.locator)?
            } else {
                self.connector_for_source(&source)?
                    .materialize(&result.locator)?
            };
            // A video whose only local media is a still preview renders that image.
            let still = crate::connector::is_still_image_path(materialized.path());
            let extracted = if result.media_kind == ItemMediaKind::Image || still {
                render_bounded_image_jpeg(materialized.path(), request.keyframe_max_dim)?
            } else {
                extract_keyframe_jpeg(materialized.path(), timestamp_ms, request.keyframe_max_dim)?
            };
            drop(materialized);
            let byte_len = extracted.bytes.len();
            result.keyframe = Some(PeekKeyframe {
                timestamp_ms: extracted.timestamp_ms,
                mime_type: extracted.mime_type,
                width: extracted.width,
                height: extracted.height,
                byte_len,
                data_base64: encode_base64(&extracted.bytes),
            });
        }

        if wants_decisions {
            let seg_filter = resolved_segment.as_ref().map(|s| s.id);
            result.decisions = self.load_stored_decisions(result.item_id, seg_filter)?;
        }

        Ok(result)
    }

    pub(super) fn load_segment_by_id(
        &self,
        item_id: i64,
        segment_id: i64,
    ) -> Result<Option<Segment>> {
        self.conn
            .query_row(
                "SELECT id, item_id, segment_index, start_ms, end_ms
                 FROM segments
                 WHERE item_id = ?1 AND id = ?2",
                params![item_id, segment_id],
                |row| {
                    Ok(Segment {
                        id: row.get(0)?,
                        item_id: row.get(1)?,
                        segment_index: row.get::<_, i64>(2)? as usize,
                        start_ms: row.get(3)?,
                        end_ms: row.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(CatalogError::from)
    }

    pub(super) fn load_segment_by_range(
        &self,
        item_id: i64,
        start_ms: i64,
        end_ms: i64,
    ) -> Result<Option<Segment>> {
        self.conn
            .query_row(
                "SELECT id, item_id, segment_index, start_ms, end_ms
                 FROM segments
                 WHERE item_id = ?1 AND start_ms = ?2 AND end_ms = ?3",
                params![item_id, start_ms, end_ms],
                |row| {
                    Ok(Segment {
                        id: row.get(0)?,
                        item_id: row.get(1)?,
                        segment_index: row.get::<_, i64>(2)? as usize,
                        start_ms: row.get(3)?,
                        end_ms: row.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(CatalogError::from)
    }

    pub(super) fn load_first_segment(&self, item_id: i64) -> Result<Option<Segment>> {
        self.conn
            .query_row(
                "SELECT id, item_id, segment_index, start_ms, end_ms
                 FROM segments
                 WHERE item_id = ?1
                 ORDER BY segment_index ASC, start_ms ASC
                 LIMIT 1",
                params![item_id],
                |row| {
                    Ok(Segment {
                        id: row.get(0)?,
                        item_id: row.get(1)?,
                        segment_index: row.get::<_, i64>(2)? as usize,
                        start_ms: row.get(3)?,
                        end_ms: row.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(CatalogError::from)
    }

    /// Loads the stored outer-header `Message-ID` for an active Mail message along with whether
    /// its Source has completed v7 `mail_metadata` coverage, returning `(None, false)` cleanly
    /// on un-migrated read-only v6 Catalogs.
    fn load_mail_message_id(&self, item_id: i64) -> Result<(Option<String>, bool)> {
        let has_table: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'mail_metadata')",
            [],
            |row| row.get(0),
        )?;
        if !has_table {
            return Ok((None, false));
        }
        let message_id: Option<String> = self
            .conn
            .prepare_cached("SELECT message_id FROM mail_metadata WHERE item_id = ?1")?
            .query_row(params![item_id], |row| row.get(0))
            .optional()?;
        let has_coverage_table: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'mail_metadata_coverage')",
            [],
            |row| row.get(0),
        )?;
        let covered = if has_coverage_table {
            self.conn
                .prepare_cached(
                    "SELECT EXISTS(
                         SELECT 1
                         FROM items i
                         JOIN mail_metadata_coverage c ON c.source_id = i.source_id
                         WHERE i.id = ?1
                     )",
                )?
                .query_row(params![item_id], |row| row.get(0))?
        } else {
            false
        };
        Ok((message_id, covered))
    }

    fn load_executor_ref(&self, item_id: i64) -> Result<Option<crate::connector::ExecutorRef>> {
        let has_table: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'executor_refs')",
            [],
            |row| row.get(0),
        )?;
        if !has_table {
            return Ok(None);
        }
        self.conn
            .prepare_cached("SELECT app, external_id FROM executor_refs WHERE item_id = ?1")?
            .query_row(params![item_id], |row| {
                Ok(crate::connector::ExecutorRef {
                    app: row.get(0)?,
                    id: row.get(1)?,
                })
            })
            .optional()
            .map_err(CatalogError::from)
    }

    pub(super) fn load_item_for_peek_by_id(&self, item_id: i64) -> Result<Option<PeekResult>> {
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
                 WHERE items.id = ?1",
                params![item_id],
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
                        media: None,
                        message_id: None,
                        executor_ref: None,
                        segment: None,
                        excerpts: Vec::new(),
                        keyframe: None,
                        transcript: None,
                        decisions: Vec::new(),
                    })
                },
            )
            .optional()
            .map_err(CatalogError::from)
    }

    pub(super) fn load_item_for_peek(&self, locator: &str) -> Result<Option<PeekResult>> {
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
                        media: None,
                        message_id: None,
                        executor_ref: None,
                        segment: None,
                        excerpts: Vec::new(),
                        keyframe: None,
                        transcript: None,
                        decisions: Vec::new(),
                    })
                },
            )
            .optional()
            .map_err(CatalogError::from)
    }
}
