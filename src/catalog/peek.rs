//! Peek: bounded inspection of a single Match.
//!
//! `Catalog::peek` resolves a Match locator (Item, `item:<id>`, or Segment) and
//! returns a bounded view of it: metadata, paged OCR/text excerpts, a size-capped
//! keyframe JPEG, a Segment transcript window, and stored Decisions.
//! Every view is capped (`max_chars`, keyframe max dimension) so an Agent gets
//! detail without flooding its context.

use super::items::{format_segment_locator, parse_item_id_locator, parse_segment_locator};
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
        let (base_locator, parsed_range) = parse_segment_locator(&request.locator);
        let effective_item_id = request
            .item_id
            .or_else(|| parse_item_id_locator(base_locator));

        let mut item_row = if let Some(item_id) = effective_item_id {
            self.load_item_for_peek_by_id(item_id)?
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

        let mut result = item_row.ok_or_else(|| {
            let label = if let Some(id) = request.item_id {
                format!("item:{id}")
            } else {
                request.locator.clone()
            };
            CatalogError::ItemNotFound(label)
        })?;

        let wants_excerpts = request.views.contains(&PeekView::Excerpts);
        let wants_ocr = request.views.contains(&PeekView::Ocr);
        let wants_keyframe = request.views.contains(&PeekView::Keyframe);
        let wants_transcript = request.views.contains(&PeekView::Transcript);
        let wants_decisions = request.views.contains(&PeekView::Decisions);

        // Resolve Segment if segment_id, locator#start_ms-end_ms, or keyframe on video was requested.
        let resolved_segment = if let Some(seg_id) = request.segment_id {
            let seg = self
                .load_segment_by_id(result.item_id, seg_id)?
                .ok_or_else(|| {
                    CatalogError::SegmentNotFound(format!(
                        "segment_id={seg_id} for item '{}'",
                        result.locator
                    ))
                })?;
            Some(seg)
        } else if let Some((start_ms, end_ms)) = parsed_range {
            let seg = self
                .load_segment_by_range(result.item_id, start_ms, end_ms)?
                .ok_or_else(|| {
                    CatalogError::SegmentNotFound(format!(
                        "{start_ms}-{end_ms} for item '{}'",
                        result.locator
                    ))
                })?;
            Some(seg)
        } else if wants_keyframe && result.media_kind == ItemMediaKind::Video {
            self.load_first_segment(result.item_id)?
        } else {
            None
        };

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
            let connector = self.connector_for_source(&source)?;
            let materialized = connector.materialize(&result.locator)?;
            let extracted = match result.media_kind {
                ItemMediaKind::Image => {
                    render_bounded_image_jpeg(materialized.path(), request.keyframe_max_dim)?
                }
                ItemMediaKind::Video => extract_keyframe_jpeg(
                    materialized.path(),
                    timestamp_ms,
                    request.keyframe_max_dim,
                )?,
                _ => unreachable!("guarded by media_kind match above"),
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

    fn load_first_segment(&self, item_id: i64) -> Result<Option<Segment>> {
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

    fn load_item_for_peek_by_id(&self, item_id: i64) -> Result<Option<PeekResult>> {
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
