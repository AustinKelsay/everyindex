//! Opt-in, local-only **Query log** (ADR 0015).
//!
//! When the Owner turns it on (`--query-log` or `EIDX_QUERY_LOG=1`), each `search` and `peek`
//! appends one JSON line to `query_log.jsonl` beside the **Catalog** file, created with mode
//! `0600`. A search line holds the query text, the filters and flags in effect, whether the
//! answer was confident, and the returned results as `[item_id, segment_id, rank]` triples. A
//! peek line holds only the ids. Snippets, OCR, transcripts, file contents, and paths are never
//! written, and nothing here leaves the machine. A peek that follows a search is the implicit
//! "this was the one" signal that `evals/hillclimb/from_query_log.py` turns into real
//! known-item queries.
//!
//! A write failure never fails the search or peek: the line is dropped, with at most one
//! stderr note per [`QueryLog`].

use crate::catalog::{PeekResult, SearchOutcome, SearchQuery};
use serde_json::{Value, json};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// File name of the log, kept in the same directory as the Catalog file.
pub const QUERY_LOG_FILE_NAME: &str = "query_log.jsonl";

/// Log line schema version, so later readers can tell formats apart.
const SCHEMA_VERSION: u32 = 1;

/// Where the query log for a Catalog lives: `query_log.jsonl` in the Catalog's directory.
pub fn query_log_path(catalog_path: &Path) -> PathBuf {
    match catalog_path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join(QUERY_LOG_FILE_NAME),
        _ => PathBuf::from(QUERY_LOG_FILE_NAME),
    }
}

/// Which front end made a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuerySurface {
    Cli,
    Mcp,
}

impl QuerySurface {
    fn as_str(self) -> &'static str {
        match self {
            QuerySurface::Cli => "cli",
            QuerySurface::Mcp => "mcp",
        }
    }
}

/// An enabled query log. Construct one only when the Owner opted in.
#[derive(Debug)]
pub struct QueryLog {
    path: PathBuf,
    semantic: bool,
    rerank: bool,
    noted: AtomicBool,
}

impl QueryLog {
    /// A log at `path`, recording the server-wide `semantic` and `rerank` defaults as the flags
    /// in effect (a per-request `rerank` override is applied on top).
    pub fn new(path: impl Into<PathBuf>, semantic: bool, rerank: bool) -> Self {
        Self {
            path: path.into(),
            semantic,
            rerank,
            noted: AtomicBool::new(false),
        }
    }

    /// A log beside the Catalog file (see [`query_log_path`]).
    pub fn beside_catalog(catalog_path: &Path, semantic: bool, rerank: bool) -> Self {
        Self::new(query_log_path(catalog_path), semantic, rerank)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Records a search: the query, filters, flags, confidence, and result ids only.
    pub fn log_search(&self, surface: QuerySurface, query: &SearchQuery, outcome: &SearchOutcome) {
        let results: Vec<Value> = outcome
            .matches
            .iter()
            .enumerate()
            .map(|(i, m)| json!([m.item_id, m.segment_id, i + 1]))
            .collect();
        self.append(&json!({
            "v": SCHEMA_VERSION,
            "event": "search",
            "ts_ms": now_ms(),
            "surface": surface.as_str(),
            // A reference-image path is a host path, so only the fact of an image query is kept.
            "query": query.text,
            "image_query": query.image_path.is_some(),
            "filters": {
                "source": query.source,
                "media": query.media_filter,
                "decisions": query.decision_filters,
                "limit": query.limit,
            },
            "semantic": self.semantic,
            "rerank": query.rerank.unwrap_or(self.rerank),
            "confident": outcome.confident,
            "results": results,
        }));
    }

    /// Records a peek: the Item (and Segment, when the peek was of one) by id only.
    pub fn log_peek(&self, surface: QuerySurface, result: &PeekResult) {
        self.append(&json!({
            "v": SCHEMA_VERSION,
            "event": "peek",
            "ts_ms": now_ms(),
            "surface": surface.as_str(),
            "item_id": result.item_id,
            "segment_id": result.segment.as_ref().map(|s| s.id),
        }));
    }

    fn append(&self, event: &Value) {
        if let Err(err) = self.try_append(event)
            && !self.noted.swap(true, Ordering::Relaxed)
        {
            eprintln!("note: query log not written ({err}); continuing without it");
        }
    }

    fn try_append(&self, event: &Value) -> std::io::Result<()> {
        let mut line = serde_json::to_string(event).map_err(std::io::Error::other)?;
        line.push('\n');
        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            // A symlink planted at the log path is refused (ELOOP), never followed.
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let mut file = options.open(&self.path)?;
        #[cfg(unix)]
        {
            // A log made earlier by something else with looser permissions is tightened.
            use std::os::unix::fs::PermissionsExt;
            if file.metadata()?.permissions().mode() & 0o077 != 0 {
                file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            }
        }
        // One write call per line, so concurrent processes appending never interleave lines.
        file.write_all(line.as_bytes())
    }
}

/// Size in bytes of the log at `path`, or `None` when there is none.
pub fn query_log_size(path: &Path) -> Option<u64> {
    std::fs::symlink_metadata(path)
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len())
}

/// Deletes the log at `path`. Returns its size, or `None` when there was none. Never touches
/// the Catalog or any Source.
pub fn clear_query_log(path: &Path) -> std::io::Result<Option<u64>> {
    let size = query_log_size(path);
    match std::fs::remove_file(path) {
        Ok(()) => Ok(size.or(Some(0))),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_path_sits_beside_the_catalog() {
        assert_eq!(
            query_log_path(Path::new("/data/everyindex/catalog.sqlite")),
            PathBuf::from("/data/everyindex/query_log.jsonl")
        );
        assert_eq!(
            query_log_path(Path::new("catalog.sqlite")),
            PathBuf::from("query_log.jsonl")
        );
    }
}
