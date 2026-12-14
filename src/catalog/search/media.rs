//! Media filters ([`MediaFilter`]): narrowing any query by Item kind and stored media facts,
//! and listing Items by those facts alone.

use crate::catalog::media_facts::{escape_like, media_filter_conditions};
use crate::catalog::snippet::truncate_chars;
use crate::catalog::{Catalog, CatalogError, Match, MediaFacts, Result, SearchQuery};
use crate::connector::ItemMediaKind;
use rusqlite::types::Value;

/// Internal to a chronological merge. Ordinary Matches (including CLI and
/// MCP output) never expose the key.
#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct TimedMatch {
    #[serde(flatten)]
    pub hit: Match,
    pub sort_timestamp_ns: i64,
}

impl Catalog {
    /// True if any active Item in scope has a stored `place_name` matching `place`
    /// (case-insensitive substring). Used to validate natural-language place mentions against
    /// real Catalog metadata so ordinary phrases like "notes in markdown" never mis-filter.
    pub(super) fn has_matching_place(
        &self,
        place: &str,
        scope: super::SearchScope<'_>,
    ) -> Result<bool> {
        let trimmed = place.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let pattern = format!("%{}%", escape_like(&trimmed.to_lowercase()));
        let mut bound = Vec::new();
        let scope = scope.predicate(&mut bound);
        bound.push(pattern.into());
        let exists: i64 = self.conn.query_row(
            &format!(
                "SELECT EXISTS(
                 SELECT 1
                 FROM media_facts f
                 JOIN items ON items.id = f.item_id
                 JOIN sources ON sources.id = items.source_id
                 WHERE {scope}
                   AND f.place_name IS NOT NULL
                   AND LOWER(f.place_name) LIKE ? ESCAPE '\\'
             )"
            ),
            rusqlite::params_from_iter(bound),
            |row| row.get(0),
        )?;
        Ok(exists != 0)
    }

    /// Applies the media filter, then the Decision filters, then the limit.
    pub(super) fn apply_item_filters(
        &self,
        mut matches: Vec<Match>,
        query: &SearchQuery,
        limit: usize,
    ) -> Result<Vec<Match>> {
        if !query.media_filter.is_empty() && !matches.is_empty() {
            let mut ids: Vec<i64> = matches.iter().map(|m| m.item_id).collect();
            ids.sort_unstable();
            ids.dedup();
            let passing = self.item_ids_passing_media_filter(&ids, &query.media_filter)?;
            matches.retain(|m| passing.contains(&m.item_id));
        }
        self.apply_decision_filters_to_matches(matches, &query.decision_filters, limit)
    }

    /// Active Items that pass the query filters, newest first.
    pub(crate) fn search_by_media(&self, query: &SearchQuery) -> Result<Vec<TimedMatch>> {
        let limit = query.limit.max(1);
        let max_snippet_chars = query.max_snippet_chars.max(16);
        let mut bound = Vec::new();
        let scope = query.scope().predicate(&mut bound);
        let conditions = media_filter_conditions(&query.media_filter, &mut bound);
        bound.push(Value::Integer(limit as i64));
        let sql = format!(
            "SELECT items.id, items.locator, items.relative_path, sources.name, items.media_kind,
                    f.width, f.height, f.duration_ms, f.has_audio, f.format,
                    f.captured_at_ns, f.latitude, f.longitude, f.place_name,
                    COALESCE(f.captured_at_ns, items.modified_ns) AS sort_timestamp_ns
             FROM items
             JOIN sources ON sources.id = items.source_id
             LEFT JOIN media_facts f ON f.item_id = items.id
             WHERE {scope}{conditions}
             ORDER BY sort_timestamp_ns DESC, items.locator, items.id
             LIMIT ?"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(bound.iter()), |row| {
            let kind: String = row.get(4)?;
            let media_kind = ItemMediaKind::parse(&kind).ok_or_else(|| {
                rusqlite::Error::FromSqlConversionFailure(
                    4,
                    rusqlite::types::Type::Text,
                    Box::new(CatalogError::UnknownMediaKind(kind.clone())),
                )
            })?;
            let relative_path: String = row.get(2)?;
            let facts = MediaFacts {
                width: row.get(5)?,
                height: row.get(6)?,
                duration_ms: row.get(7)?,
                has_audio: row.get(8)?,
                format: row.get(9)?,
                captured_at_ns: row.get(10)?,
                latitude: row.get(11)?,
                longitude: row.get(12)?,
                place_name: row.get(13)?,
            }
            .summary();
            let described = if facts.is_empty() {
                media_kind.as_str().to_string()
            } else {
                format!("{media_kind} · {facts}")
            };
            let hit = Match {
                peer: None,
                item_id: row.get(0)?,
                segment_id: None,
                segment_index: None,
                start_ms: None,
                end_ms: None,
                locator: row.get(1)?,
                source_name: row.get(3)?,
                media_kind,
                interpretation_kind: "media_facts".to_string(),
                score: 1.0,
                snippet: truncate_chars(
                    &format!("{described} — {relative_path}"),
                    max_snippet_chars,
                ),
                relative_path,
            };
            Ok(TimedMatch {
                hit,
                sort_timestamp_ns: row.get(14)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }
}
