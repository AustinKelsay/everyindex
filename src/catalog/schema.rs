//! SQLite + FTS5 + sqlite-vec schema for the local Catalog (ADR 0008).
//!
//! Stores only Item locators, Segment timestamps, Interpretations, Decisions,
//! and the Action journal—never copies of source files (ADR 0002).

use rusqlite::Connection;

pub const SCHEMA_SQL: &str = r#"
PRAGMA foreign_keys = ON;
PRAGMA journal_mode = WAL;

CREATE TABLE IF NOT EXISTS sources (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL,
    root_locator TEXT NOT NULL UNIQUE,
    created_at_ms INTEGER NOT NULL,
    last_synced_at_ms INTEGER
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

CREATE TABLE IF NOT EXISTS segments (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    segment_index INTEGER NOT NULL DEFAULT 0,
    start_ms INTEGER NOT NULL,
    end_ms INTEGER NOT NULL,
    keyframe_locator TEXT,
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

CREATE TABLE IF NOT EXISTS item_tags (
    item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
    tag TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    PRIMARY KEY (item_id, tag)
);

CREATE INDEX IF NOT EXISTS idx_item_tags_tag ON item_tags(tag);

CREATE TABLE IF NOT EXISTS action_plans (
    id TEXT PRIMARY KEY,
    status TEXT NOT NULL,
    created_at_ms INTEGER NOT NULL,
    executed_at_ms INTEGER,
    note TEXT,
    policy_json TEXT,
    all_auto_approved INTEGER NOT NULL DEFAULT 0,
    approved_by_owner INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS action_plan_items (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    plan_id TEXT NOT NULL REFERENCES action_plans(id) ON DELETE CASCADE,
    action_index INTEGER NOT NULL,
    action_kind TEXT NOT NULL,
    item_id INTEGER REFERENCES items(id),
    source_id INTEGER REFERENCES sources(id),
    source_name TEXT NOT NULL,
    before_locator TEXT NOT NULL,
    after_locator TEXT NOT NULL,
    expected_size_bytes INTEGER NOT NULL,
    expected_modified_ns INTEGER NOT NULL,
    expected_content_hash TEXT NOT NULL,
    approval_status TEXT NOT NULL,
    matched_rule TEXT,
    reason TEXT,
    UNIQUE(plan_id, action_index)
);

CREATE TABLE IF NOT EXISTS action_journal (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    plan_id TEXT REFERENCES action_plans(id),
    action_kind TEXT NOT NULL,
    item_id INTEGER REFERENCES items(id),
    source_id INTEGER REFERENCES sources(id),
    before_locator TEXT NOT NULL,
    after_locator TEXT NOT NULL,
    size_bytes INTEGER,
    content_hash TEXT,
    status TEXT NOT NULL,
    reversed INTEGER NOT NULL DEFAULT 0,
    reverses_journal_id INTEGER REFERENCES action_journal(id),
    executed_at_ms INTEGER NOT NULL,
    undone_at_ms INTEGER
);

CREATE INDEX IF NOT EXISTS idx_action_journal_plan ON action_journal(plan_id, id);
"#;

/// Applies idempotent, additive column/table migrations for Catalogs created by
/// older builds. Runs after [`SCHEMA_SQL`] on every `Catalog::open`.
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

    let mut plan_stmt = conn.prepare("PRAGMA table_info(action_plans)")?;
    let plan_columns: Vec<String> = plan_stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(plan_stmt);
    if !plan_columns.iter().any(|c| c == "note") {
        conn.execute("ALTER TABLE action_plans ADD COLUMN note TEXT", [])?;
    }
    if !plan_columns.iter().any(|c| c == "policy_json") {
        conn.execute("ALTER TABLE action_plans ADD COLUMN policy_json TEXT", [])?;
    }
    if !plan_columns.iter().any(|c| c == "all_auto_approved") {
        conn.execute(
            "ALTER TABLE action_plans ADD COLUMN all_auto_approved INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    if !plan_columns.iter().any(|c| c == "approved_by_owner") {
        conn.execute(
            "ALTER TABLE action_plans ADD COLUMN approved_by_owner INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }

    let mut journal_stmt = conn.prepare("PRAGMA table_info(action_journal)")?;
    let journal_columns: Vec<String> = journal_stmt
        .query_map([], |row| row.get::<_, String>(1))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(journal_stmt);
    if !journal_columns.iter().any(|c| c == "item_id") {
        conn.execute(
            "ALTER TABLE action_journal ADD COLUMN item_id INTEGER REFERENCES items(id)",
            [],
        )?;
    }
    if !journal_columns.iter().any(|c| c == "size_bytes") {
        conn.execute(
            "ALTER TABLE action_journal ADD COLUMN size_bytes INTEGER",
            [],
        )?;
    }
    if !journal_columns.iter().any(|c| c == "content_hash") {
        conn.execute(
            "ALTER TABLE action_journal ADD COLUMN content_hash TEXT",
            [],
        )?;
    }
    if !journal_columns.iter().any(|c| c == "reversed") {
        conn.execute(
            "ALTER TABLE action_journal ADD COLUMN reversed INTEGER NOT NULL DEFAULT 0",
            [],
        )?;
    }
    if !journal_columns.iter().any(|c| c == "reverses_journal_id") {
        conn.execute(
            "ALTER TABLE action_journal ADD COLUMN reverses_journal_id INTEGER REFERENCES action_journal(id)",
            [],
        )?;
    }

    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS item_tags (
             item_id INTEGER NOT NULL REFERENCES items(id) ON DELETE CASCADE,
             tag TEXT NOT NULL,
             created_at_ms INTEGER NOT NULL,
             PRIMARY KEY (item_id, tag)
         );
         CREATE INDEX IF NOT EXISTS idx_item_tags_tag
             ON item_tags(tag);
         CREATE INDEX IF NOT EXISTS idx_segments_item
             ON segments(item_id, segment_index);
         CREATE UNIQUE INDEX IF NOT EXISTS idx_decisions_unique
             ON decisions(item_id, COALESCE(segment_id, -1), question_key, schema_version, model_name);
         CREATE INDEX IF NOT EXISTS idx_decisions_filter
             ON decisions(question_key, answer, confidence);
         CREATE INDEX IF NOT EXISTS idx_action_journal_plan
             ON action_journal(plan_id, id);
         CREATE INDEX IF NOT EXISTS idx_action_journal_reverses
             ON action_journal(reverses_journal_id);",
    )?;
    Ok(())
}
