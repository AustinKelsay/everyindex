//! Apple Photos queries its library in place. For live app stores we isolate SQLite
//! completely from the Source, including its shared-memory locks and WAL recovery.
use super::{ConnectorError, IcloudDriveConnector};
use rusqlite::{Connection, OpenFlags};
use std::{
    collections::HashSet,
    fs,
    io::{self, Read},
    path::Path,
};
use tempfile::TempDir;

impl From<rusqlite::Error> for ConnectorError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(error.to_string())
    }
}

pub(super) fn open_readonly(path: &Path) -> rusqlite::Result<Connection> {
    Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
}

pub(super) struct Snapshot {
    conn: Connection,
    // Fields drop in declaration order, closing SQLite before removing its sidecars.
    _dir: TempDir,
}

impl std::ops::Deref for Snapshot {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.conn
    }
}

pub(super) fn local_file(path: &Path) -> io::Result<fs::File> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || IcloudDriveConnector::is_dataless_metadata(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a local regular file",
        ));
    }
    let mut opts = fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opts.open(path)?;
    let fmeta = file.metadata()?;
    if !fmeta.is_file() || IcloudDriveConnector::is_dataless_metadata(&fmeta) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a local regular file",
        ));
    }
    Ok(file)
}

/// Open a local regular SQLite file read-only with `immutable=1` for fast, zero-copy schema sniffing.
pub(super) fn open_immutable_bounded(
    path: &Path,
    max_bytes: u64,
) -> Result<Option<Connection>, ConnectorError> {
    let file = match local_file(path) {
        Ok(f) => f,
        Err(_) => return Ok(None),
    };
    let len = file.metadata().map_err(ConnectorError::Io)?.len();
    if len > max_bytes {
        return Ok(None);
    }
    drop(file);
    let Some(path_str) = path.to_str() else {
        return Ok(None);
    };
    let encoded =
        percent_encoding::utf8_percent_encode(path_str, percent_encoding::NON_ALPHANUMERIC)
            .to_string()
            .replace("%2F", "/")
            .replace("%3A", ":");
    let uri = format!("file:{encoded}?immutable=1");
    let conn = Connection::open_with_flags(
        uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_URI
            | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")?;
    Ok(Some(conn))
}

// Concurrent appends are fine. A checkpoint or a WAL reset during the copy
// invalidates the snapshot, so check the main file and the WAL generation.
fn wal_header(path: &Path) -> io::Result<Vec<u8>> {
    let mut header = Vec::new();
    match local_file(path) {
        Ok(file) => {
            file.take(32).read_to_end(&mut header)?;
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e),
    }
    Ok(header)
}

pub(super) fn snapshot(path: &Path) -> Result<Snapshot, ConnectorError> {
    snapshot_inner(path, None)
}

pub(super) fn snapshot_bounded(path: &Path, max_bytes: u64) -> Result<Snapshot, ConnectorError> {
    snapshot_inner(path, Some(max_bytes))
}

fn snapshot_inner(path: &Path, max_bytes: Option<u64>) -> Result<Snapshot, ConnectorError> {
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    let wal = Path::new(&wal);
    let dir = super::native::private_dir()?;
    let copy = dir.path().join("store");
    for _ in 0..3 {
        let db = local_file(path)?;
        let before = db.metadata()?;
        if let Some(cap) = max_bytes
            && before.len() > cap
        {
            return Err(ConnectorError::Database(format!(
                "SQLite export exceeds maximum size ({cap} bytes)"
            )));
        }
        let header = wal_header(wal)?;
        if let Some(cap) = max_bytes {
            let copied = io::copy(&mut db.take(cap + 1), &mut fs::File::create(&copy)?)?;
            if copied > cap {
                return Err(ConnectorError::Database(format!(
                    "SQLite export exceeds maximum size ({cap} bytes)"
                )));
            }
        } else {
            let mut db = db;
            io::copy(&mut db, &mut fs::File::create(&copy)?)?;
        }
        // Never copy -shm. SQLite rebuilds it in the private writable directory.
        if !header.is_empty() {
            let file = match local_file(wal) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                result => result?,
            };
            let len = file.metadata()?.len();
            if let Some(cap) = max_bytes
                && before.len().saturating_add(len) > cap
            {
                return Err(ConnectorError::Database(format!(
                    "SQLite export (with WAL) exceeds maximum size ({cap} bytes)"
                )));
            }
            io::copy(
                &mut file.take(len),
                &mut fs::File::create(dir.path().join("store-wal"))?,
            )?;
        } else if dir.path().join("store-wal").try_exists()? {
            fs::remove_file(dir.path().join("store-wal"))?;
        }
        let after = fs::symlink_metadata(path)?;
        if before.modified()? == after.modified()?
            && before.len() == after.len()
            && header == wal_header(wal)?
        {
            let conn = open_readonly(&copy)?;
            conn.execute_batch("PRAGMA trusted_schema=OFF; PRAGMA query_only=ON;")?;
            return Ok(Snapshot { conn, _dir: dir });
        }
    }
    Err(ConnectorError::Database(
        "database changed during snapshot, retry Sync".into(),
    ))
}

pub(super) fn table_columns(
    conn: &Connection,
    table: &str,
) -> Result<HashSet<String>, ConnectorError> {
    let mut stmt = conn.prepare("SELECT name FROM pragma_table_info(?1)")?;
    let cols = stmt
        .query_map([table], |row| {
            row.get::<_, String>(0).map(|s| s.to_ascii_uppercase())
        })?
        .collect::<rusqlite::Result<HashSet<_>>>()?;
    Ok(cols)
}

/// Like [`table_columns`], but requires `table` to be a real `type = 'table'` in `sqlite_master`
/// (never a `VIEW`, preventing recursive-CTE DoS from untrusted SQLite exports).
pub(super) fn table_columns_only(
    conn: &Connection,
    table: &str,
) -> Result<HashSet<String>, ConnectorError> {
    let is_table: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND lower(name) = lower(?1))",
            [table],
            |row| row.get::<_, i64>(0),
        )
        .map(|n| n != 0)?;
    if !is_table {
        return Ok(HashSet::new());
    }
    table_columns(conn, table)
}

pub(super) fn core_data_secs_to_unix_ns(secs: f64) -> i64 {
    let unix_secs = secs + CORE_DATA_EPOCH_OFFSET_SECS;
    if !unix_secs.is_finite() || unix_secs <= 0.0 {
        return 0;
    }
    (unix_secs * 1_000_000_000.0) as i64
}

/// Seconds between Unix epoch (1970-01-01T00:00:00Z) and Apple Core Data epoch (2001-01-01T00:00:00Z).
const CORE_DATA_EPOCH_OFFSET_SECS: f64 = 978_307_200.0;

/// Core Data backups may store flags or deletion dates as INTEGER, REAL or
/// numeric text. Treat an unrecognized non-null marker as private.
pub(super) fn marked(row: &rusqlite::Row<'_>, column: &str) -> bool {
    use rusqlite::types::ValueRef;
    match row.get_ref(column) {
        Err(_) | Ok(ValueRef::Null) => false,
        Ok(ValueRef::Integer(n)) => n != 0,
        Ok(ValueRef::Real(n)) => n != 0.0,
        Ok(ValueRef::Text(text)) => {
            std::str::from_utf8(text)
                .ok()
                .and_then(|s| s.trim().parse::<f64>().ok())
                != Some(0.0)
        }
        Ok(ValueRef::Blob(_)) => true,
    }
}

/// Column names come only from Connector constants. Never interpolate schema contents.
pub(super) fn projection(columns: &HashSet<String>, names: &[&str]) -> String {
    names
        .iter()
        .filter(|name| columns.contains(**name))
        .copied()
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use rusqlite::Connection;

    #[test]
    fn snapshot_sees_only_committed_wal_rows_and_cannot_write() {
        let source = tempfile::tempdir().unwrap();
        let path = source.path().join("live.db");
        let writer = Connection::open(&path).unwrap();
        writer
            .execute_batch(
                "PRAGMA journal_mode=WAL; PRAGMA locking_mode=EXCLUSIVE;
            CREATE TABLE items(id INTEGER); INSERT INTO items VALUES(1);
            BEGIN EXCLUSIVE; INSERT INTO items VALUES(2)",
            )
            .unwrap();
        let snapshot = super::snapshot(&path).unwrap();
        assert_eq!(
            snapshot
                .query_row("SELECT sum(id) FROM items", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert!(snapshot.execute("DELETE FROM items", []).is_err());
        let copy = std::path::PathBuf::from(snapshot.path().unwrap());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                copy.parent()
                    .unwrap()
                    .metadata()
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o077,
                0
            );
        }
        drop(snapshot);
        assert!(!copy.exists());
        assert!(!source.path().join("live.db-shm").exists());
    }
}
