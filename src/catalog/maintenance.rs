//! Day-two **Catalog** maintenance: per-**Source** statistics for `eidx status` and
//! space reclamation for `eidx compact`.
//!
//! Both operations only read or rewrite the Catalog file itself. Neither touches any
//! file inside a Source (ADR 0011).

use super::{Catalog, CatalogError, Result, row_to_source};
use crate::connector::Source;
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Row counts and indexed bytes for a single registered **Source**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceStats {
    #[serde(flatten)]
    pub source: Source,
    pub active_items: usize,
    pub stale_items: usize,
    /// Sum of `size_bytes` across active Items (bytes indexed in place, never copied).
    pub indexed_bytes: u64,
    pub segments: usize,
    pub interpretations: usize,
    pub embeddings: usize,
    pub decisions: usize,
}

/// Outcome of [`Catalog::compact`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactReport {
    pub catalog_path: String,
    pub bytes_before: u64,
    pub wal_bytes_before: u64,
    pub bytes_after: u64,
    pub wal_bytes_after: u64,
    /// `(bytes_before + wal_bytes_before) - (bytes_after + wal_bytes_after)`; may be
    /// negative on an already-compact Catalog.
    pub reclaimed_bytes: i64,
    /// True when a concurrent reader prevented the WAL from being fully truncated.
    pub checkpoint_busy: bool,
}

/// Per-Source breakdown in registration order, computed on any connection
/// (including the immutable read-only snapshots used by `eidx status`).
pub(super) fn query_source_stats(conn: &Connection) -> Result<Vec<SourceStats>> {
    let mut stmt = conn.prepare(
        "SELECT s.id, s.name, s.kind, s.root_locator, s.created_at_ms, s.last_synced_at_ms,
                (SELECT COUNT(*) FROM items i WHERE i.source_id = s.id AND i.status = 'active'),
                (SELECT COUNT(*) FROM items i WHERE i.source_id = s.id AND i.status != 'active'),
                (SELECT COALESCE(SUM(i.size_bytes), 0) FROM items i
                  WHERE i.source_id = s.id AND i.status = 'active'),
                (SELECT COUNT(*) FROM segments g JOIN items i ON i.id = g.item_id
                  WHERE i.source_id = s.id),
                (SELECT COUNT(*) FROM interpretations x JOIN items i ON i.id = x.item_id
                  WHERE i.source_id = s.id),
                (SELECT COUNT(*) FROM embeddings e JOIN items i ON i.id = e.item_id
                  WHERE i.source_id = s.id),
                (SELECT COUNT(*) FROM decisions d JOIN items i ON i.id = d.item_id
                  WHERE i.source_id = s.id)
         FROM sources s
         ORDER BY s.id ASC",
    )?;
    let rows = stmt.query_map([], |row| {
        let count = |idx: usize| row.get::<_, i64>(idx).map(|v| v.max(0) as usize);
        Ok(SourceStats {
            source: row_to_source(row)?,
            active_items: count(6)?,
            stale_items: count(7)?,
            indexed_bytes: row.get::<_, i64>(8)?.max(0) as u64,
            segments: count(9)?,
            interpretations: count(10)?,
            embeddings: count(11)?,
            decisions: count(12)?,
        })
    })?;
    let mut stats = rows
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(CatalogError::from)?;
    drop(stmt);
    if !stats.is_empty() {
        let mut by_source = super::load_all_source_excludes(conn)?;
        for row in &mut stats {
            if let Some(pats) = by_source.remove(&row.source.id) {
                row.source.exclude_patterns = pats;
            }
        }
    }
    Ok(stats)
}

fn wal_path_for(db: &Path) -> PathBuf {
    let mut name = db.as_os_str().to_os_string();
    name.push("-wal");
    PathBuf::from(name)
}

fn file_len(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

impl Catalog {
    /// Reclaims space and tidies indexes after `source remove` or long-running Sync:
    /// merges FTS5 segments, rewrites the file with `VACUUM`, runs `PRAGMA optimize`,
    /// and truncates the WAL. Holds the Catalog mutation lock so it never races a
    /// Sync. In WAL mode `VACUUM` stages the rewritten database in the WAL, so peak
    /// disk use is briefly about twice the Catalog size until the final checkpoint.
    /// Only the Catalog file changes; Source files are never touched.
    pub fn compact(&mut self) -> Result<CompactReport> {
        let _lock = self.acquire_mutation_lock()?;
        let db_path = self
            .conn
            .path()
            .filter(|p| !p.is_empty())
            .map(PathBuf::from);
        let sizes = |p: &Option<PathBuf>| match p {
            Some(p) => (file_len(p), file_len(&wal_path_for(p))),
            None => (0, 0),
        };
        let (bytes_before, wal_bytes_before) = sizes(&db_path);

        self.conn.execute(
            "INSERT INTO interpretations_fts(interpretations_fts) VALUES('optimize')",
            [],
        )?;
        self.conn.execute_batch("VACUUM; PRAGMA optimize;")?;
        let checkpoint_busy: i64 =
            self.conn
                .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get(0))?;

        let (bytes_after, wal_bytes_after) = sizes(&db_path);
        let reclaimed_bytes =
            (bytes_before + wal_bytes_before) as i64 - (bytes_after + wal_bytes_after) as i64;
        Ok(CompactReport {
            catalog_path: db_path.map(|p| p.display().to_string()).unwrap_or_default(),
            bytes_before,
            wal_bytes_before,
            bytes_after,
            wal_bytes_after,
            reclaimed_bytes,
            checkpoint_busy: checkpoint_busy != 0,
        })
    }
}
