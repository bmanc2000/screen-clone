//! The index's SQLite schema and its migrations, tracked with `PRAGMA user_version`.

use rusqlite::Connection;

/// Each entry migrates from version `i` to `i + 1`. Append only; never edit a shipped one.
const MIGRATIONS: &[&str] = &[
    // 0 → 1: captures and their tags.
    "CREATE TABLE captures (
        id INTEGER PRIMARY KEY,
        rel_path TEXT NOT NULL UNIQUE,
        name TEXT NOT NULL,
        in_trash INTEGER NOT NULL,
        captured_at INTEGER NOT NULL,
        app TEXT NOT NULL,
        window_title TEXT NOT NULL,
        url TEXT,
        width INTEGER NOT NULL,
        height INTEGER NOT NULL,
        annotations INTEGER NOT NULL,
        favorite INTEGER NOT NULL,
        file_size INTEGER NOT NULL,
        modified_ns INTEGER NOT NULL,
        search TEXT NOT NULL
    );
    CREATE INDEX captures_by_time ON captures (in_trash, captured_at);
    CREATE TABLE tags (
        capture_id INTEGER NOT NULL REFERENCES captures (id) ON DELETE CASCADE,
        position INTEGER NOT NULL,
        tag TEXT NOT NULL,
        tag_key TEXT NOT NULL,
        PRIMARY KEY (capture_id, tag_key)
    );
    CREATE INDEX tags_by_key ON tags (tag_key);",
    // 1 → 2: case-insensitive path keys and the time a capture was trashed. The index is a
    // cache of the files, so the tables are recreated and the next sync fills them.
    "DROP TABLE tags;
    DROP TABLE captures;
    CREATE TABLE captures (
        id INTEGER PRIMARY KEY,
        path_key TEXT NOT NULL UNIQUE,
        rel_path TEXT NOT NULL,
        name TEXT NOT NULL,
        in_trash INTEGER NOT NULL,
        trashed_at INTEGER,
        captured_at INTEGER NOT NULL,
        app TEXT NOT NULL,
        window_title TEXT NOT NULL,
        url TEXT,
        width INTEGER NOT NULL,
        height INTEGER NOT NULL,
        annotations INTEGER NOT NULL,
        favorite INTEGER NOT NULL,
        file_size INTEGER NOT NULL,
        modified_ns INTEGER NOT NULL,
        search TEXT NOT NULL
    );
    CREATE INDEX captures_by_time ON captures (in_trash, captured_at);
    CREATE TABLE tags (
        capture_id INTEGER NOT NULL REFERENCES captures (id) ON DELETE CASCADE,
        position INTEGER NOT NULL,
        tag TEXT NOT NULL,
        tag_key TEXT NOT NULL,
        PRIMARY KEY (capture_id, tag_key)
    );
    CREATE INDEX tags_by_key ON tags (tag_key);",
    // 2 → 3: path keys are upper-cased per character, as NTFS compares names, instead of
    // lower-cased. Old keys would no longer match, so the rows are dropped and the next sync
    // reads every file again (captures in the trash count from then, which only delays their
    // purge).
    "DELETE FROM tags;
    DELETE FROM captures;",
];

/// The schema version this build writes.
#[allow(clippy::cast_possible_truncation)] // a handful of migrations
pub const SCHEMA_VERSION: u32 = MIGRATIONS.len() as u32;

/// Brings `conn` up to [`SCHEMA_VERSION`]. An index written by a newer build is dropped and
/// recreated: it is only a cache of the files, which a sync fills again.
pub fn migrate(conn: &mut Connection) -> rusqlite::Result<()> {
    conn.pragma_update(None, "foreign_keys", true)?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    let mut version: u32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if version > SCHEMA_VERSION {
        tracing::warn!(
            found = version,
            supported = SCHEMA_VERSION,
            "library index is from a newer version; rebuilding it"
        );
        let tx = conn.transaction()?;
        tx.execute_batch("DROP TABLE IF EXISTS tags; DROP TABLE IF EXISTS captures;")?;
        tx.pragma_update(None, "user_version", 0)?;
        tx.commit()?;
        version = 0;
    }
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(
            None,
            "user_version",
            i64::try_from(i + 1).unwrap_or(i64::MAX),
        )?;
        tx.commit()?;
        tracing::info!(version = i + 1, "library index migrated");
    }
    Ok(())
}
