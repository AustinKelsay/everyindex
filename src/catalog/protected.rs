//! Catalog-wide local paths. Unlike Source globs these also cover nested Sources,
//! new Sources, and already indexed Items. There is no Distill process dependency.
use super::{Catalog, CatalogError, Result, schema::has_table, sync::clear_tree_item_content};
use crate::connector::protected::{ProtectedPaths, is_archive_root};
use rusqlite::{Connection, Transaction};
use serde::Serialize;
use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};

/// Counts only, suitable for a preflight without publishing private paths.
#[derive(Debug, Default, Serialize)]
pub struct ProtectionReport {
    pub paths: usize,
    pub unprotected_paths: usize,
    pub overlapping_sources: usize,
    pub nested_sources: usize,
    pub indexed_items: usize,
    pub removed_items: usize,
}

// Resolve aliases even for an export directory that has not been created yet.
fn resolve(path: &Path) -> Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    for ancestor in absolute.ancestors() {
        match ancestor.canonicalize() {
            Ok(base) => {
                let tail = absolute.strip_prefix(ancestor).expect("ancestor");
                if tail
                    .components()
                    .any(|c| c == std::path::Component::ParentDir)
                {
                    break;
                }
                return Ok(if tail.as_os_str().is_empty() {
                    base
                } else {
                    base.join(tail)
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(CatalogError::InvalidSourcePath {
        path: path.display().to_string(),
        reason: "could not resolve protected path".into(),
    })
}

fn requested(paths: &[PathBuf]) -> Result<BTreeSet<PathBuf>> {
    paths.iter().map(|p| resolve(p)).collect()
}

fn stored(conn: &Connection) -> rusqlite::Result<Vec<PathBuf>> {
    if !has_table(conn, "protected_paths")? {
        return Ok(Vec::new()); // read-only inspection of a legacy Catalog
    }
    let mut stmt = conn.prepare("SELECT path FROM protected_paths ORDER BY path")?;
    stmt.query_map([], |row| row.get::<_, String>(0).map(PathBuf::from))?
        .collect()
}

fn inspect(conn: &Connection, paths: &BTreeSet<PathBuf>) -> Result<(ProtectionReport, Vec<i64>)> {
    let mut declared = ProtectedPaths::default();
    for root in stored(conn)? {
        declared.insert(&root);
    }
    let mut targets = ProtectedPaths::default();
    let mut report = ProtectionReport {
        paths: paths.len(),
        ..ProtectionReport::default()
    };
    for path in paths {
        targets.insert(path);
        report.unprotected_paths += usize::from(!declared.contains(path));
    }
    let mut sources = conn.prepare(
        "SELECT root_locator FROM sources WHERE kind IN ('local_folder','icloud_drive')",
    )?;
    for row in sources.query_map([], |row| row.get::<_, String>(0))? {
        let root = PathBuf::from(row?);
        let nested = targets.contains(&root);
        report.nested_sources += usize::from(nested);
        report.overlapping_sources +=
            usize::from(nested || paths.iter().any(|p| p.starts_with(&root)));
    }
    let mut ids = Vec::new();
    let mut stmt = conn.prepare(
        "SELECT i.id, i.locator FROM items i JOIN sources s ON i.source_id=s.id
        WHERE s.kind IN ('local_folder','icloud_drive')",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if targets.contains(Path::new(&row.get::<_, String>(1)?)) {
            ids.push(row.get(0)?);
        }
    }
    report.indexed_items = ids.len();
    Ok((report, ids))
}

fn remove_items(tx: &Transaction<'_>, ids: &[i64]) -> rusqlite::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    // As in remove_source, preserve any historical records from pre-0011 builds.
    for table in ["action_plan_items", "action_journal"] {
        if has_table(tx, table)? {
            let mut stmt =
                tx.prepare(&format!("UPDATE {table} SET item_id=NULL WHERE item_id=?"))?;
            for &id in ids {
                stmt.execute([id])?;
            }
        }
    }
    let mut delete = tx.prepare("DELETE FROM items WHERE id=?")?;
    for &id in ids {
        clear_tree_item_content(tx, id)?;
        delete.execute([id])?;
    }
    Ok(())
}

impl Catalog {
    /// Paths explicitly protected in this Catalog, independent of process settings.
    pub fn protected_paths(&self) -> Result<Vec<PathBuf>> {
        Ok(stored(&self.conn)?)
    }

    /// Inspect existing and nested folder Sources without changing the Catalog.
    pub fn check_protected_paths(&self, paths: &[PathBuf]) -> Result<ProtectionReport> {
        let tx = self.conn.unchecked_transaction()?;
        Ok(inspect(&tx, &requested(paths)?)?.0)
    }

    /// Atomically register paths and forget their ordinary folder Items, or remove
    /// explicit rules. Only a later Sync can bring an unprotected file back.
    pub fn update_protected_paths(
        &mut self,
        paths: &[PathBuf],
        protect: bool,
    ) -> Result<ProtectionReport> {
        let paths = requested(paths)?;
        let _lock = self.acquire_mutation_lock()?;
        let tx = self.conn.transaction()?;
        let sql = if protect {
            "INSERT OR IGNORE INTO protected_paths(path) VALUES (?)"
        } else {
            "DELETE FROM protected_paths WHERE path=?"
        };
        for path in &paths {
            let value = path
                .to_str()
                .ok_or_else(|| CatalogError::InvalidSourcePath {
                    path: path.display().to_string(),
                    reason: "protected paths require UTF-8".into(),
                })?;
            tx.execute(sql, [value])?;
        }
        let (mut report, ids) = inspect(&tx, &paths)?;
        if protect {
            remove_items(&tx, &ids)?;
            report.removed_items = ids.len();
            report.indexed_items = 0;
        }
        tx.commit()?;
        Ok(report)
    }
}

/// v8 and earlier could retain stale bodies. Recognize the old archive layout
/// once during upgrade, without statting every ancestor of every file.
pub(super) fn clean_legacy_items(tx: &Transaction<'_>) -> rusqlite::Result<()> {
    let mut roots = ProtectedPaths::automatic();
    let mut candidates = HashSet::new();
    let mut stmt = tx.prepare(
        "SELECT i.locator FROM items i JOIN sources s ON s.id=i.source_id
        WHERE s.kind IN ('local_folder','icloud_drive')",
    )?;
    for row in stmt.query_map([], |row| row.get::<_, String>(0))? {
        let locator = row?;
        for p in Path::new(&locator).ancestors() {
            if matches!(
                p.file_name().and_then(|n| n.to_str()),
                Some("raw" | "sessions" | "machines" | "state" | "runs" | "config.toml")
            ) && let Some(parent) = p.parent()
                && candidates.insert(parent.to_owned())
                && is_archive_root(parent)
            {
                roots.insert(parent);
            }
        }
    }
    let mut stale = Vec::new();
    let mut protected = Vec::new();
    let mut stmt = tx.prepare(
        "SELECT i.id, i.locator, i.status, s.kind FROM items i JOIN sources s ON s.id=i.source_id
        WHERE s.kind IN ('local_folder','icloud_drive','rclone')",
    )?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let id = row.get(0)?;
        let path = row.get::<_, String>(1)?;
        if row.get::<_, String>(3)? != "rclone" && roots.contains(Path::new(&path)) {
            protected.push(id);
        } else if row.get::<_, String>(2)? == "stale" {
            stale.push(id);
        }
    }
    drop(rows);
    for id in stale {
        clear_tree_item_content(tx, id)?;
    }
    remove_items(tx, &protected)
}
