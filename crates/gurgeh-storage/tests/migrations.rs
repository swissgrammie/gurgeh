//! `PRAGMA user_version` migration ladder for index.db
//! (design §6.2): versioned, transactional, refuses to open databases from
//! a NEWER gurgeh instead of guessing, and replaces the old blind
//! `ALTER TABLE ... ADD COLUMN prompt_id` (error swallowed) with a checked
//! `pragma_table_info` migration.

#![allow(
    clippy::unwrap_used,
    reason = "test fixture: integration-test helpers assert on real binaries/stores; unwrap/expect are the test idiom"
)]
use rusqlite::Connection;
use tempfile::TempDir;

use gurgeh_storage::index::SqliteIndex;

fn user_version(path: &std::path::Path) -> i64 {
    let conn = Connection::open(path).unwrap();
    conn.query_row("PRAGMA user_version", [], |r| r.get(0))
        .unwrap()
}

fn table_names(path: &std::path::Path) -> Vec<String> {
    let conn = Connection::open(path).unwrap();
    let mut stmt = conn
        .prepare("SELECT name FROM sqlite_master WHERE type='table' ORDER BY name")
        .unwrap();
    let names = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(|r| r.unwrap())
        .collect();
    names
}

fn column_count(path: &std::path::Path, table: &str, column: &str) -> i64 {
    let conn = Connection::open(path).unwrap();
    conn.query_row(
        &format!("SELECT COUNT(*) FROM pragma_table_info('{table}') WHERE name = ?1"),
        [column],
        |r| r.get(0),
    )
    .unwrap()
}

/// Today's pre-versioning schema, as `init_schema` created it before the
/// ladder existed (sessions incl. `prompt_id`; `user_version` left at 0).
/// Fabricates the exact on-disk state every existing install has.
fn fabricate_legacy_db(path: &std::path::Path, with_prompt_id: bool) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "CREATE TABLE sessions (
            id TEXT PRIMARY KEY,
            run_id TEXT,
            source_session_id TEXT NOT NULL,
            project_path TEXT NOT NULL,
            project_hash TEXT NOT NULL,
            slug TEXT,
            started_at TEXT NOT NULL,
            ended_at TEXT NOT NULL,
            duration_seconds INTEGER NOT NULL,
            message_count INTEGER NOT NULL,
            files_changed_count INTEGER NOT NULL,
            jj_changes_count INTEGER NOT NULL,
            outcome TEXT NOT NULL DEFAULT 'unknown',
            review_status TEXT NOT NULL DEFAULT 'pending',
            is_ralph_iteration INTEGER NOT NULL DEFAULT 0,
            ralph_iteration_index INTEGER,
            team_role TEXT,
            size_bytes INTEGER NOT NULL
        );",
    )
    .unwrap();
    if with_prompt_id {
        conn.execute_batch("ALTER TABLE sessions ADD COLUMN prompt_id TEXT;")
            .unwrap();
    }
    conn.execute(
        "INSERT INTO sessions (id, source_session_id, project_path, project_hash,
            started_at, ended_at, duration_seconds, message_count,
            files_changed_count, jj_changes_count, size_bytes)
         VALUES ('11111111-2222-3333-4444-555555555555', 'src-1', '/p', 'p',
            '2026-01-01T00:00:00Z', '2026-01-01T01:00:00Z', 3600, 4, 1, 1, 1024)",
        [],
    )
    .unwrap();
}

#[test]
fn fresh_db_is_stamped_with_the_latest_schema_version() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("index.db");

    SqliteIndex::open(&path).unwrap();

    assert_eq!(
        user_version(&path),
        i64::from(SqliteIndex::SCHEMA_VERSION),
        "fresh DB lands on the ladder's top"
    );
    let tables = table_names(&path);
    assert!(
        tables.contains(&"events".to_string()),
        "v2 adds events: {tables:?}"
    );
    assert!(
        tables.contains(&"log_heads".to_string()),
        "v2 adds log_heads: {tables:?}"
    );
}

#[test]
fn legacy_unversioned_db_migrates_in_place_preserving_rows() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("index.db");
    fabricate_legacy_db(&path, true);
    assert_eq!(user_version(&path), 0, "legacy DBs carry no version stamp");

    let idx = SqliteIndex::open(&path).unwrap();

    assert_eq!(user_version(&path), i64::from(SqliteIndex::SCHEMA_VERSION));
    assert_eq!(idx.session_count().unwrap(), 1, "existing rows survive");
    assert_eq!(
        column_count(&path, "sessions", "prompt_id"),
        1,
        "prompt_id present exactly once (no blind duplicate ALTER)"
    );
}

#[test]
fn pre_prompt_id_db_gains_the_column_via_checked_migration() {
    // The oldest real shape: sessions without prompt_id. The old code papered
    // over this with an ALTER whose error was swallowed; the ladder checks
    // pragma_table_info instead.
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("index.db");
    fabricate_legacy_db(&path, false);

    SqliteIndex::open(&path).unwrap();

    assert_eq!(user_version(&path), i64::from(SqliteIndex::SCHEMA_VERSION));
    assert_eq!(column_count(&path, "sessions", "prompt_id"), 1);
}

#[test]
fn db_from_a_newer_gurgeh_is_refused_with_an_upgrade_error() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("index.db");
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("PRAGMA user_version = 99;").unwrap();
    }

    let Err(err) = SqliteIndex::open(&path) else {
        panic!("open must refuse a DB from a newer gurgeh")
    };

    let msg = err.to_string();
    assert!(
        msg.contains("99") && msg.contains("upgrade gurgeh"),
        "never downgrade, never guess — name the versions and the fix: {msg}"
    );
    assert_eq!(user_version(&path), 99, "a refused DB is left untouched");
}

#[test]
fn reopening_a_migrated_db_is_a_no_op() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("index.db");
    SqliteIndex::open(&path).unwrap();
    SqliteIndex::open(&path).unwrap();
    assert_eq!(user_version(&path), i64::from(SqliteIndex::SCHEMA_VERSION));
}

#[test]
fn approved_team_index_upgrades_version_two_without_losing_existing_rows() {
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("index.db");
    fabricate_legacy_db(&path, true);
    SqliteIndex::open(&path).unwrap();
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "DROP TABLE team_entries; DROP TABLE team_heads; PRAGMA user_version = 2;",
        )
        .unwrap();
    }
    let idx = SqliteIndex::open(&path).unwrap();
    assert_eq!(idx.session_count().unwrap(), 1);
    assert_eq!(user_version(&path), 3);
    let tables = table_names(&path);
    assert!(tables.contains(&"team_entries".to_string()));
    assert!(tables.contains(&"team_heads".to_string()));
}
