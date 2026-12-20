//! Apple Books annotations & highlights parser (ADR 0037).
//!
//! Reads `ZAEANNOTATION` from `AEAnnotation*.sqlite` joined with `ZBKLIBRARYASSET`
//! from `BKLibrary*.sqlite` (either in macOS's default
//! `~/Library/Containers/com.apple.iBooksX/Data/Documents` container or any explicit
//! exported directory/SQLite file on macOS or Linux).
//!
//! Uses bounded read-only snapshots (`snapshot_bounded`) after SQLite magic-header
//! verification (eliminating TOCTOU and supporting uncheckpointed WAL schemas) and
//! `sqlite_master` `type = 'table'` verification (`table_columns_only`) against
//! recursive-CTE `VIEW` DoS.

use super::{
    MAX_ITEM_BYTES, MAX_READING_FILE_BYTES, MAX_READING_ITEMS, MAX_VALID_UNIX_NS,
    MIN_VALID_UNIX_NS, is_local_regular_file, list_sorted_entries_bounded, list_sorted_subdirs,
    push_blockquote_bounded, read_file_prefix, sanitize_header_field, truncate_utf8,
};
use crate::connector::{
    ConnectorError, LocalFolderConnector,
    native::{self, Inventory},
    sqlite_ro::{core_data_secs_to_unix_ns, snapshot_bounded, table_columns_only},
};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

const MAX_LIBRARY_ASSETS: usize = 50_000;
const MAX_ANNOTATION_ROWS_SCANNED: usize = MAX_READING_ITEMS * 2;

/// Default macOS Apple Books container (`~/Library/Containers/com.apple.iBooksX/Data/Documents`).
pub(super) fn default_root() -> Option<PathBuf> {
    Some(native::library()?.join("Containers/com.apple.iBooksX/Data/Documents"))
}

#[derive(Debug, Clone)]
struct BookMeta {
    title: String,
    author: String,
    genre: String,
}

pub(super) fn is_apple_books_root(root: &Path) -> bool {
    !find_annotation_dbs(root).is_empty()
}

fn is_sqlite_header(path: &Path) -> bool {
    if !is_local_regular_file(path) {
        return false;
    }
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase());
    if !matches!(ext.as_deref(), Some("sqlite" | "sqlite3" | "db")) {
        return false;
    }
    read_file_prefix(path, 16).is_some_and(|p| p.starts_with(b"SQLite format 3\0"))
}

fn has_annotation_columns(cols: &std::collections::HashSet<String>) -> bool {
    cols.contains("ZANNOTATIONSELECTEDTEXT")
        || cols.contains("ZANNOTATIONREPRESENTATIVETEXT")
        || cols.contains("ZANNOTATIONNOTE")
}

fn is_annotation_db(path: &Path) -> bool {
    if !is_sqlite_header(path) {
        return false;
    }
    let Ok(db) = snapshot_bounded(path, MAX_READING_FILE_BYTES) else {
        return false;
    };
    table_columns_only(&db, "ZAEANNOTATION").is_ok_and(|c| has_annotation_columns(&c))
}

fn is_library_db(path: &Path) -> bool {
    if !is_sqlite_header(path) {
        return false;
    }
    let Ok(db) = snapshot_bounded(path, MAX_READING_FILE_BYTES) else {
        return false;
    };
    table_columns_only(&db, "ZBKLIBRARYASSET")
        .is_ok_and(|c| (c.contains("ZASSETID") || c.contains("ZCONTENTID")) && c.contains("ZTITLE"))
}

fn is_non_symlink_dir(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
}

fn collect_sqlite_candidates(root: &Path) -> Vec<PathBuf> {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return Vec::new();
    };
    if meta.file_type().is_symlink() {
        return Vec::new();
    }
    if meta.is_file() {
        return vec![root.to_path_buf()];
    }
    if !meta.is_dir() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let push_dir = |dir: &Path, out: &mut Vec<PathBuf>| {
        for p in list_sorted_entries_bounded(dir) {
            if is_sqlite_header(&p) {
                out.push(p);
            }
        }
    };
    push_dir(root, &mut out);

    // Explicitly probe well-known macOS Apple Books container subdirectories first so they can
    // never be crowded out by >128 sibling files or directories.
    for rel in [
        "AEAnnotation",
        "BKLibrary",
        "Documents/AEAnnotation",
        "Documents/BKLibrary",
        "Data/Documents/AEAnnotation",
        "Data/Documents/BKLibrary",
    ] {
        let dir = root.join(rel);
        if is_non_symlink_dir(&dir) {
            push_dir(&dir, &mut out);
        }
    }

    // Also inspect 1-level sorted non-symlink subdirectories (e.g. combined reading export folder).
    for sub in list_sorted_subdirs(root) {
        push_dir(&sub, &mut out);
        for nested in ["AEAnnotation", "BKLibrary"] {
            let nested_dir = sub.join(nested);
            if is_non_symlink_dir(&nested_dir) {
                push_dir(&nested_dir, &mut out);
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

fn find_annotation_dbs(root: &Path) -> Vec<PathBuf> {
    collect_sqlite_candidates(root)
        .into_iter()
        .filter(|p| is_annotation_db(p))
        .collect()
}

pub(super) fn scan_root(
    root: &Path,
    prefix: &str,
    inventory: &mut Inventory,
    count: &mut usize,
) -> Result<(), ConnectorError> {
    let candidates = collect_sqlite_candidates(root);
    let mut books: HashMap<String, BookMeta> = HashMap::new();
    for path in &candidates {
        if is_library_db(path) {
            load_library_assets(path, &mut books)?;
        }
    }
    for path in &candidates {
        if *count >= MAX_READING_ITEMS {
            break;
        }
        if is_annotation_db(path) {
            scan_annotation_db(path, &books, prefix, inventory, count)?;
        }
    }
    Ok(())
}

fn load_library_assets(
    path: &Path,
    books: &mut HashMap<String, BookMeta>,
) -> Result<(), ConnectorError> {
    let db = snapshot_bounded(path, MAX_READING_FILE_BYTES)?;
    let cols = table_columns_only(&db, "ZBKLIBRARYASSET")?;
    if (!cols.contains("ZASSETID") && !cols.contains("ZCONTENTID")) || !cols.contains("ZTITLE") {
        return Ok(());
    }
    let asset_col = if cols.contains("ZASSETID") {
        "ZASSETID"
    } else {
        "NULL"
    };
    let content_col = if cols.contains("ZCONTENTID") {
        "ZCONTENTID"
    } else {
        "NULL"
    };
    let author_col = if cols.contains("ZAUTHOR") {
        "ZAUTHOR"
    } else {
        "NULL"
    };
    let genre_col = if cols.contains("ZGENRE") {
        "ZGENRE"
    } else {
        "NULL"
    };
    let mut stmt = db.prepare(&format!(
        "SELECT {asset_col}, {content_col}, ZTITLE, {author_col}, {genre_col} \
         FROM ZBKLIBRARYASSET LIMIT {MAX_LIBRARY_ASSETS}"
    ))?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let asset_id = row
            .get::<_, Option<String>>(0)
            .ok()
            .flatten()
            .map(|s| sanitize_header_field(&s))
            .filter(|s| !s.is_empty());
        let content_id = row
            .get::<_, Option<String>>(1)
            .ok()
            .flatten()
            .map(|s| sanitize_header_field(&s))
            .filter(|s| !s.is_empty());
        if asset_id.is_none() && content_id.is_none() {
            continue;
        }
        let title = row
            .get::<_, Option<String>>(2)
            .ok()
            .flatten()
            .map(|s| sanitize_header_field(&s))
            .filter(|s| !s.is_empty());
        let Some(title) = title else {
            continue;
        };
        let author = row
            .get::<_, Option<String>>(3)
            .ok()
            .flatten()
            .map(|s| sanitize_header_field(&s))
            .unwrap_or_default();
        let genre = row
            .get::<_, Option<String>>(4)
            .ok()
            .flatten()
            .map(|s| sanitize_header_field(&s))
            .unwrap_or_default();
        let meta = BookMeta {
            title,
            author,
            genre,
        };
        if let Some(aid) = asset_id {
            books.insert(aid, meta.clone());
        }
        if let Some(cid) = content_id {
            books.entry(cid).or_insert(meta);
        }
    }
    Ok(())
}

fn valid_core_data_ts(raw: f64) -> Option<i64> {
    if !raw.is_finite() {
        return None;
    }
    let ns = core_data_secs_to_unix_ns(raw);
    if (MIN_VALID_UNIX_NS..=MAX_VALID_UNIX_NS).contains(&ns) {
        Some(ns)
    } else {
        None
    }
}

fn scan_annotation_db(
    path: &Path,
    books: &HashMap<String, BookMeta>,
    prefix: &str,
    inventory: &mut Inventory,
    count: &mut usize,
) -> Result<(), ConnectorError> {
    let db = snapshot_bounded(path, MAX_READING_FILE_BYTES)?;
    let cols = table_columns_only(&db, "ZAEANNOTATION")?;
    if !has_annotation_columns(&cols) {
        return Ok(());
    }

    let sel =
        |name: &'static str| -> &'static str { if cols.contains(name) { name } else { "NULL" } };

    let mut where_clauses = Vec::new();
    if cols.contains("ZANNOTATIONDELETED") {
        where_clauses.push("COALESCE(ZANNOTATIONDELETED, 0) = 0".to_string());
    }
    let mut non_empty_checks = Vec::new();
    for col in [
        "ZANNOTATIONSELECTEDTEXT",
        "ZANNOTATIONREPRESENTATIVETEXT",
        "ZANNOTATIONNOTE",
    ] {
        if cols.contains(col) {
            non_empty_checks.push(format!("COALESCE(TRIM({col}), '') <> ''"));
        }
    }
    if !non_empty_checks.is_empty() {
        where_clauses.push(format!("({})", non_empty_checks.join(" OR ")));
    }
    let where_sql = if where_clauses.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", where_clauses.join(" AND "))
    };

    let mut stmt = db.prepare(&format!(
        "SELECT {uuid}, {asset}, {selected}, {repr}, {note}, {chapter}, {loc}, {created}, {modified} \
         FROM ZAEANNOTATION {where_sql} LIMIT {MAX_ANNOTATION_ROWS_SCANNED}",
        uuid = sel("ZANNOTATIONUUID"),
        asset = sel("ZANNOTATIONASSETID"),
        selected = sel("ZANNOTATIONSELECTEDTEXT"),
        repr = sel("ZANNOTATIONREPRESENTATIVETEXT"),
        note = sel("ZANNOTATIONNOTE"),
        chapter = sel("ZFUTUREPROOFING5"),
        loc = sel("ZANNOTATIONLOCATION"),
        created = sel("ZANNOTATIONCREATIONDATE"),
        modified = sel("ZANNOTATIONMODIFICATIONDATE"),
    ))?;

    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        if *count >= MAX_READING_ITEMS {
            break;
        }
        let uuid = row
            .get::<_, Option<String>>(0)
            .ok()
            .flatten()
            .map(|s| sanitize_header_field(&s))
            .unwrap_or_default();
        let asset_id = row
            .get::<_, Option<String>>(1)
            .ok()
            .flatten()
            .map(|s| sanitize_header_field(&s))
            .unwrap_or_default();
        let selected = row
            .get::<_, Option<String>>(2)
            .ok()
            .flatten()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                row.get::<_, Option<String>>(3)
                    .ok()
                    .flatten()
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
            });
        let note = row
            .get::<_, Option<String>>(4)
            .ok()
            .flatten()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if selected.is_none() && note.is_none() {
            continue;
        }
        let chapter = row
            .get::<_, Option<String>>(5)
            .ok()
            .flatten()
            .map(|s| sanitize_header_field(&s))
            .filter(|s| !s.is_empty());
        let location = row
            .get::<_, Option<String>>(6)
            .ok()
            .flatten()
            .map(|s| sanitize_header_field(&s))
            .filter(|s| !s.is_empty());
        let created_ns = row
            .get::<_, Option<f64>>(7)
            .ok()
            .flatten()
            .and_then(valid_core_data_ts);
        let modified_ns = row
            .get::<_, Option<f64>>(8)
            .ok()
            .flatten()
            .and_then(valid_core_data_ts);

        let book = books.get(&asset_id);
        let book_title = book
            .map(|b| b.title.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(if asset_id.is_empty() {
                "Apple Books"
            } else {
                asset_id.as_str()
            });
        let key = if !uuid.is_empty() {
            format!("{asset_id}\0{uuid}")
        } else {
            format!(
                "{asset_id}\0{}\0{}",
                selected.as_deref().unwrap_or(""),
                note.as_deref().unwrap_or("")
            )
        };
        let hash = LocalFolderConnector::hash_str(&key);
        let short = &hash[..24];
        let locator = format!("{prefix}/reading/apple-books/{short}");
        if inventory.contains(&locator) {
            continue;
        }

        let ts_ns = created_ns.or(modified_ns);
        let mut rendered = format!("Source: Apple Books\nBook: {book_title}\n");
        if let Some(b) = book {
            if !b.author.is_empty() {
                rendered.push_str(&format!("Author: {}\n", b.author));
            }
            if !b.genre.is_empty() {
                rendered.push_str(&format!("Genre: {}\n", b.genre));
            }
        }
        if let Some(ref ch) = chapter {
            rendered.push_str(&format!("Chapter: {ch}\n"));
        } else if let Some(ref loc) = location {
            rendered.push_str(&format!("Location: {loc}\n"));
        }
        rendered.push_str(&format!("Date: {}\n\n", native::date(ts_ns)));

        let budget = MAX_ITEM_BYTES.saturating_sub(rendered.len() + 2);
        let mut body = String::new();
        if let Some(ref quote) = selected {
            push_blockquote_bounded(&mut body, quote, budget);
            if !body.is_empty() {
                body.push('\n');
            }
        }
        if let Some(ref n) = note {
            let rem = budget.saturating_sub(body.len());
            if rem > 8 {
                if !body.is_empty() {
                    body.push('\n');
                }
                body.push_str("Note: ");
                let note_rem = budget.saturating_sub(body.len());
                body.push_str(truncate_utf8(n, note_rem));
                body.push('\n');
            }
        }
        rendered.push_str(&body);
        if !rendered.ends_with('\n') {
            rendered.push('\n');
        }

        let rel_path = format!(
            "Apple Books/{}/{}.txt",
            native::component(book_title),
            &short[..12]
        );
        inventory.text(locator, rel_path, rendered, ts_ns, modified_ns.or(ts_ns));
        *count += 1;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    #[test]
    fn apple_books_representative_text_note_only_wal_and_out_of_range_ts() {
        let tmp = tempfile::tempdir().unwrap();
        let ae_dir = tmp.path().join("Data/Documents/AEAnnotation");
        let bk_dir = tmp.path().join("Data/Documents/BKLibrary");
        fs::create_dir_all(&ae_dir).unwrap();
        fs::create_dir_all(&bk_dir).unwrap();

        let bk_path = bk_dir.join("BKLibrary.sqlite");
        let bk = Connection::open(&bk_path).unwrap();
        bk.execute_batch(
            "CREATE TABLE ZBKLIBRARYASSET (ZASSETID TEXT, ZCONTENTID TEXT, ZTITLE TEXT, ZAUTHOR TEXT, ZGENRE TEXT);\
             INSERT INTO ZBKLIBRARYASSET VALUES ('asset-1', 'content-1', 'Systems Performance', 'Brendan Gregg', 'Engineering');",
        )
        .unwrap();

        let ae_path = ae_dir.join("AEAnnotation.sqlite");
        let ae = Connection::open(&ae_path).unwrap();
        ae.execute_batch(
            "PRAGMA journal_mode=WAL;\
             CREATE TABLE ZAEANNOTATION (\
               ZANNOTATIONUUID TEXT, ZANNOTATIONASSETID TEXT, ZANNOTATIONSELECTEDTEXT TEXT,\
               ZANNOTATIONREPRESENTATIVETEXT TEXT, ZANNOTATIONNOTE TEXT, ZFUTUREPROOFING5 TEXT,\
               ZANNOTATIONLOCATION TEXT, ZANNOTATIONCREATIONDATE REAL, ZANNOTATIONMODIFICATIONDATE REAL,\
               ZANNOTATIONDELETED INTEGER\
             );\
             INSERT INTO ZAEANNOTATION VALUES ('u1', 'content-1', NULL, 'Flame graphs reveal CPU hotspots', NULL, 'Ch 2', NULL, 757382400.0, 757382400.0, 0);\
             INSERT INTO ZAEANNOTATION VALUES ('u2', 'asset-1', NULL, NULL, 'Remember to profile disk latency', NULL, 'epubcfi(/6/4)', 1e20, 757382400.0, 0);\
             INSERT INTO ZAEANNOTATION VALUES ('u3', 'asset-1', NULL, NULL, NULL, NULL, 'bookmark-only', 757382400.0, 757382400.0, 0);\
             INSERT INTO ZAEANNOTATION VALUES ('u4', 'asset-1', 'Deleted quote', NULL, NULL, NULL, NULL, 757382400.0, 757382400.0, 1);",
        )
        .unwrap();

        // Container root (`.../com.apple.iBooksX`) finds `Data/Documents/{AEAnnotation,BKLibrary}`!
        assert!(is_apple_books_root(tmp.path()));
        let mut inv = Inventory::default();
        let mut count = 0;
        scan_root(tmp.path(), "notes://root", &mut inv, &mut count).unwrap();
        assert_eq!(
            count, 2,
            "must index representative text + note-only, skip bookmark-only & deleted"
        );
        let texts = inv.text_values();
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Flame graphs reveal CPU hotspots")
                    && t.contains("Book: Systems Performance"))
        );
        assert!(
            texts
                .iter()
                .any(|t| t.contains("Note: Remember to profile disk latency")
                    && t.contains("Location: epubcfi(/6/4)"))
        );
        // Out-of-range 1e20 creation timestamp falls back to valid modified timestamp (2025-01-01).
        assert!(texts.iter().all(|t| t.contains("Date: 2025-01-01")));
    }
}
