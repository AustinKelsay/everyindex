//! The `media_facts` stage: per-Item width, height, duration, has-audio and format, stored in
//! `media_facts` for search filters ([`MediaFilter`]).
//!
//! It runs at the end of every Sync. Each fact comes from the cheapest source that knows it:
//! - **format:** the Item's name (for Apple Photos, the original file name);
//! - **Connector hints:** Apple Photos' own size and duration, known even for iCloud-only Items;
//! - **a local probe:** `ffprobe`, or `sips` for HEIC, for whatever is still unknown.
//!
//! Nothing is downloaded. An iCloud-only Item, a Photos video with only a still preview, and
//! any `rclone` Item (probing would fetch a temporary copy) keep their unknown facts as NULL.
//! Each row snapshots the Item's size and mtime, so an idle Sync probes nothing and a changed
//! Item is probed again.

use super::{
    Catalog, MediaFacts, MediaFilter, Result, SyncItemError, normalize_media_format, now_epoch_ms,
};
use crate::connector::{
    Connector, ItemMediaKind, MediaHints, Source, SourceKind, is_still_image_path,
};
use crate::interpreter::{probe_image_dimensions, probe_image_exif, probe_media};
use rusqlite::params;
use rusqlite::types::Value;
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Bump when probing changes so every Item is probed again on the next Sync.
const MEDIA_FACTS_VERSION: i64 = 2;

struct PendingItem {
    id: i64,
    locator: String,
    relative_path: String,
    media_kind: ItemMediaKind,
    size_bytes: i64,
    modified_ns: i64,
}

impl Catalog {
    /// Records media facts for every active Item of `source` that has none, or whose size,
    /// mtime or facts version changed. Callers hold the mutation lock.
    pub(super) fn run_media_facts_stage(&mut self, source: &Source) -> Result<Vec<SyncItemError>> {
        let pending: Vec<PendingItem> = {
            let mut stmt = self.conn.prepare(
                "SELECT i.id, i.locator, i.relative_path, i.media_kind, i.size_bytes, i.modified_ns
                 FROM items i
                 LEFT JOIN media_facts f ON f.item_id = i.id
                 WHERE i.source_id = ?1
                   AND i.status = 'active'
                   AND (f.item_id IS NULL
                        OR f.size_bytes <> i.size_bytes
                        OR f.modified_ns <> i.modified_ns
                        OR f.facts_version <> ?2)
                 ORDER BY i.id ASC",
            )?;
            stmt.query_map(params![source.id, MEDIA_FACTS_VERSION], |row| {
                let kind: String = row.get(3)?;
                Ok(PendingItem {
                    id: row.get(0)?,
                    locator: row.get(1)?,
                    relative_path: row.get(2)?,
                    // An unknown kind gets format only.
                    media_kind: ItemMediaKind::parse(&kind).unwrap_or(ItemMediaKind::Text),
                    size_bytes: row.get(4)?,
                    modified_ns: row.get(5)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        if pending.is_empty() {
            return Ok(Vec::new());
        }

        let mut errors = Vec::new();
        let connector = self.connector_for_source(source)?;
        let hints = connector.media_hints().unwrap_or_else(|err| {
            errors.push(SyncItemError {
                locator: source.root_locator.clone(),
                message: format!("media hints unavailable: {err}"),
            });
            HashMap::new()
        });
        let may_probe = source.kind != SourceKind::Rclone;

        let mut rows = Vec::with_capacity(pending.len());
        for item in pending {
            let facts = facts_for_item(
                connector.as_ref(),
                &item,
                hints.get(&item.locator),
                may_probe,
            );
            rows.push((item, facts));
        }

        let now = now_epoch_ms();
        let tx = self.conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT OR REPLACE INTO media_facts (
                     item_id, width, height, duration_ms, has_audio, format,
                     captured_at_ns, latitude, longitude, place_name,
                     size_bytes, modified_ns, facts_version, updated_at_ms
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            )?;
            for (item, facts) in &rows {
                stmt.execute(params![
                    item.id,
                    facts.width,
                    facts.height,
                    facts.duration_ms,
                    facts.has_audio,
                    facts.format,
                    facts.captured_at_ns,
                    facts.latitude,
                    facts.longitude,
                    facts.place_name,
                    item.size_bytes,
                    item.modified_ns,
                    MEDIA_FACTS_VERSION,
                    now,
                ])?;
            }
        }
        tx.commit()?;
        Ok(errors)
    }

    /// The stored media facts of one Item, if the `media_facts` stage has run for it.
    pub(super) fn load_media_facts(&self, item_id: i64) -> Result<Option<MediaFacts>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT width, height, duration_ms, has_audio, format,
                    captured_at_ns, latitude, longitude, place_name
             FROM media_facts WHERE item_id = ?1",
        )?;
        let mut rows = stmt.query_map(params![item_id], |row| {
            Ok(MediaFacts {
                width: row.get(0)?,
                height: row.get(1)?,
                duration_ms: row.get(2)?,
                has_audio: row.get(3)?,
                format: row.get(4)?,
                captured_at_ns: row.get(5)?,
                latitude: row.get(6)?,
                longitude: row.get(7)?,
                place_name: row.get(8)?,
            })
        })?;
        Ok(rows.next().transpose()?)
    }

    /// True if any active Item in scope has a stored `place_name` matching `place`
    /// (case-insensitive substring). Used to validate natural-language place mentions against
    /// real Catalog metadata so ordinary phrases like "notes in markdown" never mis-filter.
    pub(super) fn has_matching_place(&self, place: &str, source: Option<&str>) -> Result<bool> {
        let trimmed = place.trim();
        if trimmed.is_empty() {
            return Ok(false);
        }
        let pattern = format!("%{}%", escape_like(&trimmed.to_lowercase()));
        let exists: i64 = self.conn.query_row(
            "SELECT EXISTS(
                 SELECT 1
                 FROM media_facts f
                 JOIN items i ON i.id = f.item_id
                 JOIN sources s ON s.id = i.source_id
                 WHERE i.status = 'active'
                   AND (?1 IS NULL OR s.name = ?1)
                   AND f.place_name IS NOT NULL
                   AND LOWER(f.place_name) LIKE ?2 ESCAPE '\\'
             )",
            params![source, pattern],
            |row| row.get(0),
        )?;
        Ok(exists != 0)
    }

    /// The subset of `item_ids` that pass `filter`.
    pub(super) fn item_ids_passing_media_filter(
        &self,
        item_ids: &[i64],
        filter: &MediaFilter,
    ) -> Result<HashSet<i64>> {
        let mut passing = HashSet::new();
        for chunk in item_ids.chunks(500) {
            let mut bound: Vec<Value> = chunk.iter().map(|&id| Value::Integer(id)).collect();
            let placeholders = vec!["?"; chunk.len()].join(", ");
            let conditions = media_filter_conditions(filter, &mut bound);
            let sql = format!(
                "SELECT i.id FROM items i LEFT JOIN media_facts f ON f.item_id = i.id
                 WHERE i.id IN ({placeholders}){conditions}"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let ids = stmt.query_map(rusqlite::params_from_iter(bound.iter()), |row| row.get(0))?;
            for id in ids {
                passing.insert(id?);
            }
        }
        Ok(passing)
    }

    /// Subset of `item_ids` whose stored capture timestamp (`media_facts.captured_at_ns`)
    /// falls within the half-open UTC range `[after_ns, before_ns)`. Used as a non-destructive
    /// soft boost for topical natural-language time queries so documents mentioning a year in
    /// text are never excluded.
    pub(super) fn item_ids_captured_in_range(
        &self,
        item_ids: &[i64],
        after_ns: Option<i64>,
        before_ns: Option<i64>,
    ) -> Result<HashSet<i64>> {
        if item_ids.is_empty() || (after_ns.is_none() && before_ns.is_none()) {
            return Ok(HashSet::new());
        }
        let mut matched = HashSet::new();
        for chunk in item_ids.chunks(500) {
            let mut bound: Vec<Value> = chunk.iter().map(|&id| Value::Integer(id)).collect();
            let placeholders = vec!["?"; chunk.len()].join(", ");
            let mut conds = String::from(" AND f.captured_at_ns IS NOT NULL");
            if let Some(a) = after_ns {
                conds.push_str(" AND f.captured_at_ns >= ?");
                bound.push(Value::Integer(a));
            }
            if let Some(b) = before_ns {
                conds.push_str(" AND f.captured_at_ns < ?");
                bound.push(Value::Integer(b));
            }
            let sql = format!(
                "SELECT f.item_id FROM media_facts f WHERE f.item_id IN ({placeholders}){conds}"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let ids = stmt.query_map(rusqlite::params_from_iter(bound.iter()), |row| row.get(0))?;
            for id in ids {
                matched.insert(id?);
            }
        }
        Ok(matched)
    }
}

/// `" AND …"` SQL conditions over `items i` and `media_facts f` for every set field of
/// `filter`, pushing their values onto `bound` (positional `?` parameters).
pub(super) fn media_filter_conditions(filter: &MediaFilter, bound: &mut Vec<Value>) -> String {
    let mut sql = String::new();
    let mut any_of = |column: &str, values: Vec<Value>, bound: &mut Vec<Value>| {
        if values.is_empty() {
            return;
        }
        sql.push_str(&format!(
            " AND {column} IN ({})",
            vec!["?"; values.len()].join(", ")
        ));
        bound.extend(values);
    };
    any_of(
        "i.media_kind",
        filter
            .kinds
            .iter()
            .map(|k| Value::Text(k.as_str().to_string()))
            .collect(),
        bound,
    );
    any_of(
        "f.format",
        filter
            .formats
            .iter()
            .map(|f| Value::Text(normalize_media_format(f)))
            .collect(),
        bound,
    );
    if let Some(has_audio) = filter.has_audio {
        sql.push_str(" AND f.has_audio = ?");
        bound.push(Value::Integer(i64::from(has_audio)));
    }
    if let Some(min) = filter.min_width {
        sql.push_str(" AND f.width >= ?");
        bound.push(Value::Integer(i64::from(min)));
    }
    if let Some(min) = filter.min_height {
        sql.push_str(" AND f.height >= ?");
        bound.push(Value::Integer(i64::from(min)));
    }
    if let Some(after_ns) = filter.created_after_ns {
        sql.push_str(" AND COALESCE(f.captured_at_ns, i.modified_ns) >= ?");
        bound.push(Value::Integer(after_ns));
    }
    if let Some(before_ns) = filter.created_before_ns {
        sql.push_str(" AND COALESCE(f.captured_at_ns, i.modified_ns) < ?");
        bound.push(Value::Integer(before_ns));
    }
    if let Some(ref place) = filter.place {
        let trimmed = place.trim();
        if !trimmed.is_empty() {
            sql.push_str(
                " AND f.place_name IS NOT NULL AND LOWER(f.place_name) LIKE ? ESCAPE '\\'",
            );
            bound.push(Value::Text(format!(
                "%{}%",
                escape_like(&trimmed.to_lowercase())
            )));
        }
    }
    sql
}

fn escape_like(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if matches!(ch, '\\' | '%' | '_') {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// The facts for one Item. Facts are best-effort: when the file can't be materialized or
/// probed (an unreadable or mislabelled file), those facts stay unknown and Sync reports no
/// error. The row is still stored, so the file isn't probed again until it changes.
fn facts_for_item(
    connector: &dyn Connector,
    item: &PendingItem,
    hint: Option<&MediaHints>,
    may_probe: bool,
) -> MediaFacts {
    let mut facts = MediaFacts {
        format: Path::new(&item.relative_path)
            .extension()
            .and_then(|e| e.to_str())
            .map(normalize_media_format)
            .filter(|f| !f.is_empty()),
        ..MediaFacts::default()
    };
    if let Some(hint) = hint {
        facts.width = hint.width;
        facts.height = hint.height;
        facts.duration_ms = hint.duration_ms;
        facts.captured_at_ns = hint.captured_at_ns;
        facts.latitude = hint.latitude;
        facts.longitude = hint.longitude;
        facts.place_name = hint.place_name.clone();
    }
    let needs_probe = match item.media_kind {
        ItemMediaKind::Image => {
            facts.width.is_none()
                || facts.height.is_none()
                || facts.captured_at_ns.is_none()
                || facts.latitude.is_none()
        }
        // Sound and container tags are only known from the file itself.
        ItemMediaKind::Video | ItemMediaKind::Audio => true,
        _ => false,
    };
    if !needs_probe || !may_probe {
        return facts;
    }
    // iCloud-only or unreadable: nothing is downloaded, the facts stay unknown.
    let Ok(materialized) = connector.materialize(&item.locator) else {
        return facts;
    };
    let path = materialized.path();
    match item.media_kind {
        ItemMediaKind::Image => {
            if (facts.width.is_none() || facts.height.is_none())
                && let Ok((w, h)) = probe_image_dimensions(path)
            {
                facts.width = Some(w);
                facts.height = Some(h);
            }
            if facts.captured_at_ns.is_none() || facts.latitude.is_none() {
                let exif = probe_image_exif(path);
                if facts.captured_at_ns.is_none() {
                    facts.captured_at_ns = exif.captured_at_ns;
                }
                if facts.latitude.is_none() && facts.longitude.is_none() {
                    facts.latitude = exif.latitude;
                    facts.longitude = exif.longitude;
                }
            }
        }
        // Only a still preview is local (an iCloud-only Photos video): sound stays unknown.
        ItemMediaKind::Video if is_still_image_path(path) => {}
        _ => {
            if let Ok(probe) = probe_media(path) {
                facts.has_audio = Some(probe.has_audio);
                if facts.duration_ms.is_none() && probe.duration_ms > 0 {
                    facts.duration_ms = Some(probe.duration_ms);
                }
                if let (None, None, Some((w, h))) = (facts.width, facts.height, probe.dimensions) {
                    facts.width = Some(w);
                    facts.height = Some(h);
                }
                if facts.captured_at_ns.is_none() {
                    facts.captured_at_ns = probe.creation_time_ns;
                }
                if facts.latitude.is_none()
                    && facts.longitude.is_none()
                    && let Some((lat, lon)) = probe.location
                {
                    facts.latitude = Some(lat);
                    facts.longitude = Some(lon);
                }
            }
        }
    }
    facts
}
