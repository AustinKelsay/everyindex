//! SQLite + FTS5 + sqlite-vec schema for the local Catalog (ADR 0008).
//!
//! Stores only Item locators, Segment timestamps, Interpretations, and Decisions—never
//! copies of source files (ADR 0002). Everyindex is read-only toward Sources, so the
//! schema has no Action, plan, tag, or journal tables. Catalogs created by older builds
//! may still contain such legacy tables; they are left untouched and simply ignored.

use rusqlite::Connection;

/// Current SQLite Catalog schema version stored in `PRAGMA user_version`.
/// Bump whenever additive tables, columns, or indexes are introduced so `Catalog::open`
/// skips redundant DDL on up-to-date Catalogs.
pub const CURRENT_SCHEMA_VERSION: i64 = 8;

/// Connection-level PRAGMAs applied on every `Catalog::open` (cheap, read-friendly).
pub const CONNECTION_PRAGMAS_SQL: &str = r#"
PRAGMA foreign_keys = ON;
PRAGMA synchronous = NORMAL;
"#;

pub const SCHEMA_SQL: &str = r#"
PRAGMA foreign_keys = ON;
PRAGMA journal_mode = WAL;
PRAGMA synchronous = NORMAL;

CREATE TABLE IF NOT EXISTS sources (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL,
    root_locator TEXT NOT NULL UNIQUE,
    created_at_ms INTEGER NOT NULL,
    last_synced_at_ms INTEGER
);

CREATE TABLE IF NOT EXISTS source_excludes (
    source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    pattern TEXT NOT NULL,
    PRIMARY KEY (source_id, position)
);

CREATE TABLE IF NOT EXISTS items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    source_id INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    locator TEXT NOT NULL UNIQUE,
    relative_path TEXT NOT NULL,
    media_kind TEXT NOT NULL,
    size_bytes INTEGER NOT NULL,
    modified_ns INTEGER NOT NULL,
    content_hash TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'active',
    first_seen_at_ms INTEGER NOT NULL,
    last_seen_at_ms INTEGER NOT NULL,
    indexed_at_ms INTEGER
);

CREATE INDEX IF NOT EXISTS idx_items_source_status ON items(source_id, status);

-- A successful scan, including a Source with no addresses, is distinct from
-- a v5 Source whose participants have never been collected.
CREATE TABLE IF NOT EXISTS participant_coverage (
    source_id INTEGER PRIMARY KEY REFERENCES sources(id) ON DELETE CASCADE
);

-- Roles are extensible. One handle may have several roles on an Item.
CREATE TABLE IF NOT EXISTS item_participants (
    id INTEGER PRIMARY KEY,
    item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    role TEXT NOT NULL,
    handle TEXT NOT NULL,
    display_name TEXT,
    name_key TEXT,
    UNIQUE(item_id, role, handle)
);
CREATE INDEX IF NOT EXISTS idx_participants_handle ON item_participants(handle, role, item_id);
CREATE INDEX IF NOT EXISTS idx_participants_name ON item_participants(name_key, role, item_id);
CREATE INDEX IF NOT EXISTS idx_participants_item ON item_participants(item_id);

-- Exact word matches without wildcard scans or tokenizing email addresses.
CREATE TABLE IF NOT EXISTS participant_words (
    participant_id INTEGER NOT NULL REFERENCES item_participants(id) ON DELETE CASCADE,
    word TEXT NOT NULL,
    PRIMARY KEY(participant_id, word)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS idx_participant_word ON participant_words(word, participant_id);

-- Verified RFC 5322 outer-header Message-IDs for Apple Mail message Items.
CREATE TABLE IF NOT EXISTS mail_metadata (
    item_id INTEGER PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE,
    message_id TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS mail_metadata_coverage (
    source_id INTEGER PRIMARY KEY REFERENCES sources(id) ON DELETE CASCADE
);

CREATE TABLE IF NOT EXISTS segments (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    segment_index INTEGER NOT NULL DEFAULT 0,
    start_ms INTEGER NOT NULL,
    end_ms INTEGER NOT NULL,
    UNIQUE(item_id, start_ms, end_ms)
);

CREATE TABLE IF NOT EXISTS interpretations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    segment_id INTEGER REFERENCES segments(id) ON DELETE CASCADE,
    interpreter_name TEXT NOT NULL,
    interpreter_version TEXT NOT NULL,
    kind TEXT NOT NULL,
    content TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_interpretations_item ON interpretations(item_id);
CREATE INDEX IF NOT EXISTS idx_interpretations_item_kind_seg ON interpretations(item_id, kind, segment_id);

CREATE VIRTUAL TABLE IF NOT EXISTS interpretations_fts USING fts5(
    content,
    relative_path,
    tokenize = 'unicode61'
);

CREATE TABLE IF NOT EXISTS interpreter_runs (
    item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    stage TEXT NOT NULL,
    interpreter_name TEXT NOT NULL,
    interpreter_version TEXT NOT NULL,
    updated_at_ms INTEGER NOT NULL,
    PRIMARY KEY (item_id, stage)
);

CREATE TABLE IF NOT EXISTS embeddings (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    segment_id INTEGER REFERENCES segments(id) ON DELETE CASCADE,
    interpreter_name TEXT NOT NULL,
    interpreter_version TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_embeddings_item_segment ON embeddings(item_id, segment_id);

CREATE VIRTUAL TABLE IF NOT EXISTS vec_embeddings USING vec0(
    embedding float[1024]
);

-- Semantic (dense) text search, opt-in via `--semantic`: one row per embedded text chunk
-- (`chunk_index` -1 is the Item head entry). Kept apart from the Clipstral `vec_embeddings`
-- space (ADR 0012); derived from stored Interpretations, never from Source bytes.
CREATE TABLE IF NOT EXISTS text_chunks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    chunk_index INTEGER NOT NULL,
    interpreter_name TEXT NOT NULL,
    interpreter_version TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_text_chunks_item ON text_chunks(item_id);

CREATE VIRTUAL TABLE IF NOT EXISTS vec_text_chunks USING vec0(
    embedding float[1024]
);

-- Per-Item media facts for search filters (`media_facts` stage). NULL means unknown.
-- `size_bytes` / `modified_ns` snapshot the Item when the facts were taken, so a changed
-- Item is re-probed; `facts_version` re-probes everything when the probing logic changes.
CREATE TABLE IF NOT EXISTS media_facts (
    item_id INTEGER PRIMARY KEY REFERENCES items(id) ON DELETE CASCADE,
    width INTEGER,
    height INTEGER,
    duration_ms INTEGER,
    has_audio INTEGER,
    format TEXT,
    captured_at_ns INTEGER,
    latitude REAL,
    longitude REAL,
    place_name TEXT,
    size_bytes INTEGER NOT NULL,
    modified_ns INTEGER NOT NULL,
    facts_version INTEGER NOT NULL,
    updated_at_ms INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS decisions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    segment_id INTEGER REFERENCES segments(id) ON DELETE CASCADE,
    model_name TEXT NOT NULL,
    question_key TEXT NOT NULL,
    schema_version TEXT NOT NULL DEFAULT '1',
    decision_type TEXT NOT NULL,
    answer TEXT NOT NULL,
    score REAL,
    confidence REAL NOT NULL,
    probabilities_json TEXT NOT NULL DEFAULT '{}',
    created_at_ms INTEGER NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_decisions_item_question ON decisions(item_id, question_key);
"#;

/// Applies idempotent, additive column/table migrations for Catalogs created by
/// older builds. Invoked by [`initialize_schema_if_needed`] when `PRAGMA user_version`
/// is behind [`CURRENT_SCHEMA_VERSION`] (or when core tables are absent).
pub(super) fn ensure_schema_migrations(conn: &Connection) -> rusqlite::Result<()> {
    let mut stmt = conn.prepare("PRAGMA table_info(segments)")?;
    let seg_columns: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    if !seg_columns.iter().any(|c| c == "segment_index") {
        conn.execute(
            "ALTER TABLE segments ADD COLUMN segment_index INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }

    let mut dec_stmt = conn.prepare("PRAGMA table_info(decisions)")?;
    let dec_columns: Vec<String> = dec_stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(dec_stmt);
    if !dec_columns.iter().any(|c| c == "schema_version") {
        conn.execute(
            "ALTER TABLE decisions ADD COLUMN schema_version TEXT NOT NULL DEFAULT '1'",
            [],
        )?;
    }
    if !dec_columns.iter().any(|c| c == "score") {
        conn.execute("ALTER TABLE decisions ADD COLUMN score REAL", [])?;
    }
    if !dec_columns.iter().any(|c| c == "probabilities_json") {
        conn.execute(
            "ALTER TABLE decisions ADD COLUMN probabilities_json TEXT NOT NULL DEFAULT '{}'",
            [],
        )?;
    }

    let has_unique_decisions_idx: bool = conn
        .query_row(
            "SELECT 1 FROM sqlite_master WHERE type = 'index' AND name = 'idx_decisions_unique'",
            [],
            |_| Ok(()),
        )
        .is_ok();
    if !has_unique_decisions_idx {
        // Legacy pre-index Catalogs may hold duplicate Decision rows for the same logical key;
        // retain the latest row by id so creating `idx_decisions_unique` never fails on upgrade.
        conn.execute(
            "DELETE FROM decisions
             WHERE id NOT IN (
                 SELECT MAX(id)
                 FROM decisions
                 GROUP BY item_id, COALESCE(segment_id, -1), question_key, schema_version, model_name
             )",
            [],
        )?;
    }

    let mut mf_stmt = conn.prepare("PRAGMA table_info(media_facts)")?;
    let mf_columns: Vec<String> = mf_stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(mf_stmt);
    if !mf_columns.is_empty() {
        for (col, ddl) in [
            (
                "captured_at_ns",
                "ALTER TABLE media_facts ADD COLUMN captured_at_ns INTEGER",
            ),
            (
                "latitude",
                "ALTER TABLE media_facts ADD COLUMN latitude REAL",
            ),
            (
                "longitude",
                "ALTER TABLE media_facts ADD COLUMN longitude REAL",
            ),
            (
                "place_name",
                "ALTER TABLE media_facts ADD COLUMN place_name TEXT",
            ),
        ] {
            if !mf_columns.iter().any(|c| c == col) {
                conn.execute(ddl, [])?;
            }
        }
    }

    conn.execute_batch(
        "CREATE INDEX IF NOT EXISTS idx_segments_item
             ON segments(item_id, segment_index);
         CREATE INDEX IF NOT EXISTS idx_interpretations_item_kind_seg
             ON interpretations(item_id, kind, segment_id);
         CREATE UNIQUE INDEX IF NOT EXISTS idx_decisions_unique
             ON decisions(item_id, COALESCE(segment_id, -1), question_key, schema_version, model_name);
         CREATE INDEX IF NOT EXISTS idx_decisions_filter
             ON decisions(question_key, answer, confidence);
         CREATE INDEX IF NOT EXISTS idx_media_facts_captured_at
             ON media_facts(captured_at_ns);",
    )?;
    conn.pragma_update(None, "user_version", CURRENT_SCHEMA_VERSION)?;
    Ok(())
}

/// Initializes or migrates the Catalog schema only when `PRAGMA user_version` is behind
/// [`CURRENT_SCHEMA_VERSION`] (or when core tables do not yet exist).
pub(super) fn initialize_schema_if_needed(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(CONNECTION_PRAGMAS_SQL)?;
    let version: i64 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let has_items_table: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'items')",
        [],
        |row| row.get(0),
    )?;
    let has_mail_metadata_coverage: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'mail_metadata_coverage')",
        [],
        |row| row.get(0),
    )?;
    let has_source_excludes: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'source_excludes')",
        [],
        |row| row.get(0),
    )?;
    if version >= CURRENT_SCHEMA_VERSION
        && has_items_table
        && has_mail_metadata_coverage
        && has_source_excludes
    {
        return Ok(());
    }
    conn.execute_batch(SCHEMA_SQL)?;
    ensure_schema_migrations(conn)
}
