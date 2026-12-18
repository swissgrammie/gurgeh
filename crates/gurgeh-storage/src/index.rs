use rusqlite::{params, Connection, OptionalExtension};
use uuid::Uuid;

use gurgeh_schema::{
    Prompt, PromptOutcome, PromptType, ReviewStatus, Run, RunOutcome, RunType, Session,
    SessionOutcome,
};

use crate::error::{Result, StorageError};
use crate::filter::{
    PromptFilter, PromptSortField, RunFilter, RunSortField, SessionFilter, SortOrder,
};

/// Lightweight row returned from session index queries.
#[derive(Debug, Clone)]
pub struct SessionIndexEntry {
    pub id: Uuid,
    pub run_id: Option<Uuid>,
    pub source_session_id: String,
    pub project_path: String,
    pub project_hash: String,
    pub slug: Option<String>,
    pub started_at: String,
    pub ended_at: String,
    pub duration_seconds: i64,
    pub message_count: i64,
    pub files_changed_count: i64,
    pub jj_changes_count: i64,
    pub outcome: String,
    pub review_status: String,
    pub is_ralph_iteration: bool,
    pub ralph_iteration_index: Option<i64>,
    pub team_role: Option<String>,
    pub size_bytes: i64,
}

/// Lightweight row returned from run index queries.
#[derive(Debug, Clone)]
pub struct RunIndexEntry {
    pub id: Uuid,
    pub run_type: String,
    pub project_path: String,
    pub project_hash: String,
    pub started_at: String,
    pub ended_at: String,
    pub duration_seconds: i64,
    pub session_count: i64,
    pub total_files_changed: i64,
    pub sessions_passed: i64,
    pub sessions_failed: i64,
    pub sessions_incomplete: i64,
    pub outcome: String,
    pub unexplained_count: i64,
    pub review_status: String,
    pub size_bytes: i64,
}

/// Lightweight row returned from prompt index queries.
#[derive(Debug, Clone)]
pub struct PromptIndexEntry {
    pub id: Uuid,
    pub prompt_type: String,
    pub user_message: String,
    pub project_path: String,
    pub project_hash: String,
    pub started_at: String,
    pub ended_at: String,
    pub duration_seconds: i64,
    pub session_count: i64,
    pub task_count: i64,
    pub tasks_completed: i64,
    pub tasks_failed: i64,
    pub total_files_changed: i64,
    pub outcome: String,
    pub unexplained_count: i64,
    pub review_status: String,
    pub has_git_commit: bool,
    pub size_bytes: i64,
}

/// The `SQLite` index for sessions and runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingMrUpdate {
    pub id: i64,
    pub repo_root: String,
    pub branch: String,
    pub forge_backend: String,
    pub description: String,
    pub created_at: String,
    pub last_attempt_at: Option<String>,
    pub attempts: i64,
    pub last_error: Option<String>,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TeamIndexEntry {
    pub device_id: String,
    pub seq: u64,
    pub entry_hash: String,
    pub kind: String,
    pub body: serde_json::Value,
}

#[derive(Debug)]
pub struct SqliteIndex {
    conn: Connection,
}

/// The migration ladder: `MIGRATIONS[v]` moves a version-v database to
/// v+1. Module-level so `init_schema` stays a straight run.
type Migration = fn(&rusqlite::Connection) -> rusqlite::Result<()>;
const MIGRATIONS: &[Migration] = &[
    SqliteIndex::migrate_v0_baseline,
    SqliteIndex::migrate_v1_event_substrate,
    SqliteIndex::migrate_v2_team,
];

impl SqliteIndex {
    /// Open (or create) the index database at the given path.
    pub fn open(path: &std::path::Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        // Concurrent writers are normal (dashboard server + Stop hooks, or
        // two Stop hooks): wait for the lock instead of failing immediately
        // with SQLITE_BUSY and leaving a partially applied ingest behind.
        conn.busy_timeout(std::time::Duration::from_secs(5))?;
        let idx = Self { conn };
        idx.init_schema()?;
        Ok(idx)
    }

    /// Open an in-memory database (for testing).
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let idx = Self { conn };
        idx.init_schema()?;
        Ok(idx)
    }

    /// Latest index.db schema version this binary understands (§6.2 ladder).
    /// 1 = today's tables, versioned; 2 = v3 event substrate (events +
    /// `log_heads`); 3 = team feed index.
    pub const SCHEMA_VERSION: u32 = 3;

    /// Run the `PRAGMA user_version` migration ladder (design §6.2). Each
    /// migration runs in one transaction and sets `user_version` as its last
    /// statement; a DB stamped NEWER than this binary is refused with a
    /// clear upgrade error — never downgraded, never guessed at.
    // version+1 and found-as-usize are bounded by the migration ladder length.
    #[allow(
        clippy::arithmetic_side_effects,
        reason = "migration index math bounded by the ladder length"
    )]
    fn init_schema(&self) -> Result<()> {
        let found: u32 = self
            .conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))?;
        if found > Self::SCHEMA_VERSION {
            return Err(StorageError::SchemaTooNew {
                found,
                supported: Self::SCHEMA_VERSION,
            });
        }

        // The ladder: MIGRATIONS[v] moves a version-v database to v+1.
        // Boring on purpose.
        for (version, migration) in MIGRATIONS.iter().enumerate().skip(found as usize) {
            let tx = self.conn.unchecked_transaction()?;
            migration(&tx)?;
            tx.execute_batch(&format!("PRAGMA user_version = {};", version + 1))?;
            tx.commit()?;
        }
        Ok(())
    }

    /// v0 → v1: stamp the baseline. Runs today's schema idempotently —
    /// including the `prompt_id` column, now added via a `pragma_table_info`
    /// check instead of an ALTER with the error swallowed.
    fn migrate_v0_baseline(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS sessions (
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
            );

            CREATE TABLE IF NOT EXISTS runs (
                id TEXT PRIMARY KEY,
                run_type TEXT NOT NULL,
                project_path TEXT NOT NULL,
                project_hash TEXT NOT NULL,
                started_at TEXT NOT NULL,
                ended_at TEXT NOT NULL,
                duration_seconds INTEGER NOT NULL,
                session_count INTEGER NOT NULL,
                total_files_changed INTEGER NOT NULL,
                sessions_passed INTEGER NOT NULL DEFAULT 0,
                sessions_failed INTEGER NOT NULL DEFAULT 0,
                sessions_incomplete INTEGER NOT NULL DEFAULT 0,
                outcome TEXT NOT NULL DEFAULT 'unknown',
                unexplained_count INTEGER NOT NULL DEFAULT 0,
                review_status TEXT NOT NULL DEFAULT 'pending',
                size_bytes INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS prompts (
                id TEXT PRIMARY KEY,
                prompt_type TEXT NOT NULL,
                user_message TEXT NOT NULL,
                project_path TEXT NOT NULL,
                project_hash TEXT NOT NULL,
                started_at TEXT NOT NULL,
                ended_at TEXT NOT NULL,
                duration_seconds INTEGER NOT NULL,
                session_count INTEGER NOT NULL,
                task_count INTEGER NOT NULL,
                tasks_completed INTEGER NOT NULL DEFAULT 0,
                tasks_failed INTEGER NOT NULL DEFAULT 0,
                total_files_changed INTEGER NOT NULL,
                outcome TEXT NOT NULL DEFAULT 'unknown',
                unexplained_count INTEGER NOT NULL DEFAULT 0,
                review_status TEXT NOT NULL DEFAULT 'pending',
                has_git_commit INTEGER NOT NULL DEFAULT 0,
                size_bytes INTEGER NOT NULL
            );

            CREATE INDEX IF NOT EXISTS idx_sessions_run ON sessions(run_id);
            CREATE INDEX IF NOT EXISTS idx_sessions_project ON sessions(project_path);
            CREATE INDEX IF NOT EXISTS idx_runs_project ON runs(project_path);
            CREATE INDEX IF NOT EXISTS idx_runs_started ON runs(started_at);
            CREATE INDEX IF NOT EXISTS idx_runs_review ON runs(review_status);
            CREATE INDEX IF NOT EXISTS idx_prompts_project ON prompts(project_path);
            CREATE INDEX IF NOT EXISTS idx_prompts_started ON prompts(started_at);
            CREATE INDEX IF NOT EXISTS idx_prompts_review ON prompts(review_status);

            CREATE TABLE IF NOT EXISTS pending_mr_updates (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                repo_root TEXT NOT NULL,
                branch TEXT NOT NULL,
                forge_backend TEXT NOT NULL,
                description TEXT NOT NULL,
                created_at TEXT NOT NULL,
                last_attempt_at TEXT,
                attempts INTEGER NOT NULL DEFAULT 0,
                last_error TEXT,
                status TEXT NOT NULL DEFAULT 'pending'
            );
            CREATE INDEX IF NOT EXISTS idx_pending_mr_repo ON pending_mr_updates(repo_root, status);
            ",
        )?;

        // prompt_id on sessions: checked, not guessed — the old blind ALTER
        // masked real failures behind "duplicate column name".
        let has_prompt_id: i64 = conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('sessions') WHERE name = 'prompt_id'",
            [],
            |r| r.get(0),
        )?;
        if has_prompt_id == 0 {
            conn.execute_batch("ALTER TABLE sessions ADD COLUMN prompt_id TEXT;")?;
        }
        conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_sessions_prompt ON sessions(prompt_id);",
        )?;

        Ok(())
    }

    /// v1 → v2: the v3 event substrate (design §6.2). `events.body` is a
    /// query convenience (JSON1); the `.gel.jsonl` files are the source of
    /// truth the hash chain protects. `log_heads` mirrors each session log's
    /// current chain head — the cheap second witness of §4.1.
    fn migrate_v1_event_substrate(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
        conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS events (
                event_id TEXT PRIMARY KEY,
                session_uuid TEXT NOT NULL,
                project_hash TEXT NOT NULL,
                kind TEXT NOT NULL,
                seq INTEGER NOT NULL,
                occurred_at TEXT NOT NULL,
                attribution TEXT NOT NULL,
                body TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_events_session_seq ON events(session_uuid, seq);
            CREATE INDEX IF NOT EXISTS idx_events_kind ON events(kind);
            CREATE INDEX IF NOT EXISTS idx_events_project_occurred ON events(project_hash, occurred_at);

            CREATE TABLE IF NOT EXISTS log_heads (
                session_uuid TEXT PRIMARY KEY,
                seq INTEGER NOT NULL,
                entry_hash TEXT NOT NULL
            );
            ",
        )
    }

    fn migrate_v2_team(conn: &rusqlite::Connection) -> rusqlite::Result<()> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS team_entries (
                team_id TEXT NOT NULL,
                device_id TEXT NOT NULL,
                seq INTEGER NOT NULL,
                entry_hash TEXT NOT NULL,
                kind TEXT NOT NULL,
                body TEXT NOT NULL,
                PRIMARY KEY (team_id, device_id, seq, entry_hash)
            );
            CREATE INDEX IF NOT EXISTS idx_team_entries_kind ON team_entries(team_id, kind);
            CREATE TABLE IF NOT EXISTS team_heads (
                team_id TEXT NOT NULL,
                device_id TEXT NOT NULL,
                seq INTEGER NOT NULL,
                entry_hash TEXT NOT NULL,
                PRIMARY KEY (team_id, device_id)
            );",
        )
    }

    /// Replace the rebuildable index for a team with its verified feed set.
    pub fn replace_team_entries(&self, team_id: &str, entries: &[TeamIndexEntry]) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        tx.execute("DELETE FROM team_entries WHERE team_id = ?1", [team_id])?;
        tx.execute("DELETE FROM team_heads WHERE team_id = ?1", [team_id])?;
        for entry in entries {
            let seq = i64::try_from(entry.seq).map_err(|error| {
                StorageError::EventCanonicalization(format!(
                    "team sequence exceeds SQLite integer range: {error}"
                ))
            })?;
            tx.execute("INSERT INTO team_entries (team_id, device_id, seq, entry_hash, kind, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6)", params![team_id, entry.device_id, seq, entry.entry_hash, entry.kind, serde_json::to_string(&entry.body)?])?;
            tx.execute("INSERT INTO team_heads (team_id, device_id, seq, entry_hash) VALUES (?1, ?2, ?3, ?4) ON CONFLICT(team_id, device_id) DO UPDATE SET seq=excluded.seq, entry_hash=excluded.entry_hash WHERE excluded.seq > team_heads.seq", params![team_id, entry.device_id, seq, entry.entry_hash])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn team_entries(&self, team_id: &str) -> Result<Vec<TeamIndexEntry>> {
        let mut statement = self.conn.prepare("SELECT device_id, seq, entry_hash, kind, body FROM team_entries WHERE team_id = ?1 ORDER BY device_id, seq, entry_hash")?;
        let rows = statement.query_map([team_id], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?;
        rows.map(|row| {
            let (device_id, seq, entry_hash, kind, body) = row?;
            Ok(TeamIndexEntry {
                device_id,
                seq: u64::try_from(seq).map_err(|error| {
                    StorageError::EventCanonicalization(format!("negative team sequence: {error}"))
                })?,
                entry_hash,
                kind,
                body: serde_json::from_str(&body)?,
            })
        })
        .collect()
    }

    // ── Session index operations ─────────────────────────────

    // Wire conversions into SQLite INTEGER: durations/lengths are bounded by
    // real session sizes (u64 ms timestamps, Vec lengths) — the audit's
    // provably-safe class.
    #[allow(
        clippy::cast_possible_wrap,
        reason = "SQLite INTEGER wire width; values bounded by real session sizes"
    )]
    pub fn upsert_session(
        &self,
        session: &Session,
        project_hash: &str,
        size_bytes: u64,
    ) -> Result<()> {
        let team_role = session.team.as_ref().map(|t| {
            serde_json::to_value(&t.role)
                .unwrap_or_default()
                .as_str()
                .unwrap_or("teammate")
                .to_string()
        });

        self.conn.execute(
            "INSERT OR REPLACE INTO sessions
                (id, run_id, source_session_id, project_path, project_hash,
                 slug, started_at, ended_at, duration_seconds, message_count,
                 files_changed_count, jj_changes_count, outcome, review_status,
                 is_ralph_iteration, ralph_iteration_index, team_role, size_bytes,
                 prompt_id)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
            params![
                session.id.to_string(),
                session.run_id.map(|id| id.to_string()),
                session.source_session_id,
                session.project_path,
                project_hash,
                session.slug,
                session.started_at.to_rfc3339(),
                session.ended_at.to_rfc3339(),
                session.duration_seconds as i64,
                session.conversation.len() as i64,
                session.files_changed.len() as i64,
                session.jj_changes.len() as i64,
                outcome_to_str(&session.outcome),
                review_status_to_str(&session.review.status),
                i32::from(session.is_ralph_iteration),
                session.ralph_iteration_index.map(i64::from),
                team_role,
                size_bytes as i64,
                session.prompt_id.map(|id| id.to_string()),
            ],
        )?;
        Ok(())
    }

    pub fn get_session_entry(&self, id: Uuid) -> Result<Option<SessionIndexEntry>> {
        let row = self
            .conn
            .query_row(
                "SELECT id, run_id, source_session_id, project_path, project_hash,
                        slug, started_at, ended_at, duration_seconds, message_count,
                        files_changed_count, jj_changes_count, outcome, review_status,
                        is_ralph_iteration, ralph_iteration_index, team_role, size_bytes
                 FROM sessions WHERE id = ?1",
                params![id.to_string()],
                row_to_session_entry,
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_sessions(&self, filter: &SessionFilter) -> Result<Vec<SessionIndexEntry>> {
        let (where_clause, bind_values) = filter.to_sql();
        let limit_clause = filter
            .limit
            .map(|l| format!(" LIMIT {l}"))
            .unwrap_or_default();
        let sql = format!(
            "SELECT id, run_id, source_session_id, project_path, project_hash,
                    slug, started_at, ended_at, duration_seconds, message_count,
                    files_changed_count, jj_changes_count, outcome, review_status,
                    is_ralph_iteration, ralph_iteration_index, team_role, size_bytes
             FROM sessions {where_clause} ORDER BY started_at DESC{limit_clause}"
        );

        let mut stmt = self.conn.prepare(&sql)?;
        let params: Vec<&dyn rusqlite::types::ToSql> = bind_values
            .iter()
            .map(|v| v as &dyn rusqlite::types::ToSql)
            .collect();
        let rows = stmt.query_map(params.as_slice(), row_to_session_entry)?;

        let mut entries = Vec::new();
        for row in rows {
            entries.push(row?);
        }
        Ok(entries)
    }

    pub fn delete_session(&self, id: Uuid) -> Result<()> {
        self.conn.execute(
            "DELETE FROM sessions WHERE id = ?1",
            params![id.to_string()],
        )?;
        Ok(())
    }

    // ── Run index operations ─────────────────────────────────

    // Wire conversions into SQLite INTEGER: sizes/lengths bounded by real
    // session/run sizes (u64 byte counts, Vec lengths).
    #[allow(
        clippy::cast_possible_wrap,
        clippy::cast_possible_truncation,
        reason = "SQLite INTEGER/row-count wire width; values bounded by real data sizes"
    )]
    pub fn upsert_run(&self, run: &Run, project_hash: &str, size_bytes: u64) -> Result<()> {
        let outcome_str = run_outcome_to_str(&run.outcome);
        let run_type_str = run_type_to_str(&run.run_type);

        self.conn.execute(
            "INSERT OR REPLACE INTO runs
                (id, run_type, project_path, project_hash,
                 started_at, ended_at, duration_seconds, session_count,
                 total_files_changed, sessions_passed, sessions_failed,
                 sessions_incomplete, outcome, unexplained_count,
                 review_status, size_bytes)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                run.id.to_string(),
                run_type_str,
                run.project_path,
                project_hash,
                run.started_at.to_rfc3339(),
                run.ended_at.to_rfc3339(),
                run.duration_seconds as i64,
                i64::from(run.stats.session_count),
                i64::from(run.stats.total_files_changed),
                i64::from(run.stats.sessions_passed),
                i64::from(run.stats.sessions_failed),
                i64::from(run.stats.sessions_incomplete),
                outcome_str,
                run.unexplained_files.len() as i64,
                review_status_to_str(&run.review.status),
                size_bytes as i64,
            ],
        )?;
        Ok(())
    }

    pub fn get_run_entry(&self, id: Uuid) -> Result<Option<RunIndexEntry>> {
        let row = self
            .conn
            .query_row(
                "SELECT id, run_type, project_path, project_hash,
                        started_at, ended_at, duration_seconds, session_count,
                        total_files_changed, sessions_passed, sessions_failed,
                        sessions_incomplete, outcome, unexplained_count,
                        review_status, size_bytes
                 FROM runs WHERE id = ?1",
                params![id.to_string()],
                row_to_run_entry,
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_runs(&self, filter: &RunFilter) -> Result<Vec<RunIndexEntry>> {
        let (where_clause, bind_values) = filter.to_sql();

        let order = match (&filter.sort_by, &filter.sort_order) {
            (Some(field), Some(SortOrder::Asc)) => format!("{} ASC", sort_field_sql(field)),
            (Some(field), _) => format!("{} DESC", sort_field_sql(field)),
            (None, _) => "started_at DESC".to_string(),
        };

        let limit_clause = filter
            .limit
            .map(|l| format!(" LIMIT {l}"))
            .unwrap_or_default();

        let sql = format!(
            "SELECT id, run_type, project_path, project_hash,
                    started_at, ended_at, duration_seconds, session_count,
                    total_files_changed, sessions_passed, sessions_failed,
                    sessions_incomplete, outcome, unexplained_count,
                    review_status, size_bytes
             FROM runs {where_clause} ORDER BY {order}{limit_clause}"
        );

        let mut stmt = self.conn.prepare(&sql)?;
        let params: Vec<&dyn rusqlite::types::ToSql> = bind_values
            .iter()
            .map(|v| v as &dyn rusqlite::types::ToSql)
            .collect();
        let rows = stmt.query_map(params.as_slice(), row_to_run_entry)?;

        let mut entries = Vec::new();
        for row in rows {
            entries.push(row?);
        }
        Ok(entries)
    }

    pub fn delete_run(&self, id: Uuid) -> Result<()> {
        self.conn
            .execute("DELETE FROM runs WHERE id = ?1", params![id.to_string()])?;
        Ok(())
    }

    // ── Prompt index operations ────────────────────────────

    // Wire conversions into SQLite INTEGER: sizes/lengths bounded by real
    // session/run sizes (u64 byte counts, Vec lengths).
    #[allow(
        clippy::cast_possible_wrap,
        clippy::cast_possible_truncation,
        reason = "SQLite INTEGER/row-count wire width; values bounded by real data sizes"
    )]
    pub fn upsert_prompt(
        &self,
        prompt: &Prompt,
        project_hash: &str,
        size_bytes: u64,
    ) -> Result<()> {
        let prompt_type_str = prompt_type_to_str(&prompt.prompt_type);
        let outcome_str = prompt_outcome_to_str(&prompt.outcome);

        self.conn.execute(
            "INSERT OR REPLACE INTO prompts
                (id, prompt_type, user_message, project_path, project_hash,
                 started_at, ended_at, duration_seconds, session_count,
                 task_count, tasks_completed, tasks_failed,
                 total_files_changed, outcome, unexplained_count,
                 review_status, has_git_commit, size_bytes)
            VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)",
            params![
                prompt.id.to_string(),
                prompt_type_str,
                prompt.user_message,
                prompt.project_path,
                project_hash,
                prompt.started_at.to_rfc3339(),
                prompt.ended_at.to_rfc3339(),
                prompt.duration_seconds as i64,
                i64::from(prompt.stats.session_count),
                i64::from(prompt.stats.task_count),
                i64::from(prompt.stats.tasks_completed),
                i64::from(prompt.stats.tasks_failed),
                i64::from(prompt.stats.total_files_changed),
                outcome_str,
                prompt.unexplained_files.len() as i64,
                review_status_to_str(&prompt.review.status),
                i32::from(prompt.git_commit.is_some()),
                size_bytes as i64,
            ],
        )?;
        Ok(())
    }

    pub fn get_prompt_entry(&self, id: Uuid) -> Result<Option<PromptIndexEntry>> {
        let row = self
            .conn
            .query_row(
                "SELECT id, prompt_type, user_message, project_path, project_hash,
                        started_at, ended_at, duration_seconds, session_count,
                        task_count, tasks_completed, tasks_failed,
                        total_files_changed, outcome, unexplained_count,
                        review_status, has_git_commit, size_bytes
                 FROM prompts WHERE id = ?1",
                params![id.to_string()],
                row_to_prompt_entry,
            )
            .optional()?;
        Ok(row)
    }

    pub fn list_prompts(&self, filter: &PromptFilter) -> Result<Vec<PromptIndexEntry>> {
        let (where_clause, bind_values) = filter.to_sql();

        let order = match (&filter.sort_by, &filter.sort_order) {
            (Some(field), Some(SortOrder::Asc)) => {
                format!("{} ASC", prompt_sort_field_sql(field))
            }
            (Some(field), _) => format!("{} DESC", prompt_sort_field_sql(field)),
            (None, _) => "started_at DESC".to_string(),
        };

        let limit_clause = filter
            .limit
            .map(|l| format!(" LIMIT {l}"))
            .unwrap_or_default();

        let sql = format!(
            "SELECT id, prompt_type, user_message, project_path, project_hash,
                    started_at, ended_at, duration_seconds, session_count,
                    task_count, tasks_completed, tasks_failed,
                    total_files_changed, outcome, unexplained_count,
                    review_status, has_git_commit, size_bytes
             FROM prompts {where_clause} ORDER BY {order}{limit_clause}"
        );

        let mut stmt = self.conn.prepare(&sql)?;
        let params: Vec<&dyn rusqlite::types::ToSql> = bind_values
            .iter()
            .map(|v| v as &dyn rusqlite::types::ToSql)
            .collect();
        let rows = stmt.query_map(params.as_slice(), row_to_prompt_entry)?;

        let mut entries = Vec::new();
        for row in rows {
            entries.push(row?);
        }
        Ok(entries)
    }

    pub fn delete_prompt(&self, id: Uuid) -> Result<()> {
        self.conn
            .execute("DELETE FROM prompts WHERE id = ?1", params![id.to_string()])?;
        Ok(())
    }

    pub fn update_prompt_review_status(&self, prompt_id: Uuid, status: &str) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE prompts SET review_status = ?1 WHERE id = ?2",
            params![status, prompt_id.to_string()],
        )?;
        if changed == 0 {
            return Err(StorageError::PromptNotFound(prompt_id));
        }
        Ok(())
    }

    pub fn get_session_ids_for_prompt(&self, prompt_id: Uuid) -> Result<Vec<Uuid>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id FROM sessions WHERE prompt_id = ?1 ORDER BY started_at")?;
        let rows = stmt.query_map(params![prompt_id.to_string()], |row| {
            let id_str: String = row.get(0)?;
            Ok(id_str)
        })?;

        let mut ids = Vec::new();
        for row in rows {
            let id_str = row?;
            let id = Uuid::parse_str(&id_str).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            ids.push(id);
        }
        Ok(ids)
    }

    // ── Review batch operations ──────────────────────────────

    // SQLite row counts are bounded by table size — u32 is the API width.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "SQLite row counts bounded by table size; u32 is the API width"
    )]
    // Wire conversions into SQLite INTEGER: sizes/lengths bounded by real
    // session/run sizes (u64 byte counts, Vec lengths).
    #[allow(
        clippy::cast_possible_wrap,
        clippy::cast_possible_truncation,
        reason = "SQLite INTEGER/row-count wire width; values bounded by real data sizes"
    )]
    pub fn update_session_review_status_single(
        &self,
        session_id: Uuid,
        status: &str,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE sessions SET review_status = ?1 WHERE id = ?2",
            params![status, session_id.to_string()],
        )?;
        Ok(())
    }

    /// Test-only hook: install a trigger that aborts every `UPDATE` on the
    /// `sessions` table, simulating an index write failure. Reads and writes
    /// to other tables (e.g. the `prompts` UPDATE in a prompt review) keep
    /// working, so a test can drive the exact `update_session_review_status_single`
    /// failure path in a batch review and assert the index never silently
    /// diverges from the on-disk files.
    #[cfg(test)]
    pub fn poison_session_update_for_test(&self) {
        self.conn
            .execute_batch(
                "CREATE TRIGGER poison_session_update BEFORE UPDATE ON sessions \
                 BEGIN SELECT RAISE(ABORT, 'poisoned index write'); END;",
            )
            .expect("installing poison trigger");
    }

    pub fn update_run_review_status(&self, run_id: Uuid, status: &str) -> Result<()> {
        let changed = self.conn.execute(
            "UPDATE runs SET review_status = ?1 WHERE id = ?2",
            params![status, run_id.to_string()],
        )?;
        if changed == 0 {
            return Err(StorageError::RunNotFound(run_id));
        }
        Ok(())
    }

    // SQLite row counts are bounded by table size — u32 is the API width.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "SQLite row counts bounded by table size; u32 is the API width"
    )]
    pub fn update_all_sessions_review(&self, run_id: Uuid, status: &str) -> Result<u32> {
        let count = self.conn.execute(
            "UPDATE sessions SET review_status = ?1 WHERE run_id = ?2",
            params![status, run_id.to_string()],
        )?;
        Ok(count as u32)
    }

    // SQLite row counts are bounded by table size — u32 is the API width.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "SQLite row counts bounded by table size; u32 is the API width"
    )]
    pub fn update_passing_sessions_review(&self, run_id: Uuid, status: &str) -> Result<u32> {
        let count = self.conn.execute(
            "UPDATE sessions SET review_status = ?1 WHERE run_id = ?2 AND outcome = 'success'",
            params![status, run_id.to_string()],
        )?;
        Ok(count as u32)
    }

    // SQLite row counts are bounded by table size — u32 is the API width.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "SQLite row counts bounded by table size; u32 is the API width"
    )]
    pub fn update_failing_sessions_review(&self, run_id: Uuid, status: &str) -> Result<u32> {
        let count = self.conn.execute(
            "UPDATE sessions SET review_status = ?1
             WHERE run_id = ?2 AND outcome IN ('test_failure', 'build_failure')",
            params![status, run_id.to_string()],
        )?;
        Ok(count as u32)
    }

    pub fn get_session_ids_for_run(&self, run_id: Uuid) -> Result<Vec<Uuid>> {
        let mut stmt = self
            .conn
            .prepare("SELECT id FROM sessions WHERE run_id = ?1 ORDER BY started_at")?;
        let rows = stmt.query_map(params![run_id.to_string()], |row| {
            let id_str: String = row.get(0)?;
            Ok(id_str)
        })?;

        let mut ids = Vec::new();
        for row in rows {
            let id_str = row?;
            let id = Uuid::parse_str(&id_str).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    0,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })?;
            ids.push(id);
        }
        Ok(ids)
    }

    // ── v3 event substrate (events + log_heads mirror) ───────
    //
    // The `.gel.jsonl` files are the source of truth the hash chain
    // protects; these rows are a query convenience and the "cheap second
    // witness" of §4.1 — always rebuildable from the logs.

    /// Mirror a session's envelopes + chain head in ONE transaction —
    /// per-row autocommit means one fsync per event, which the SQ5 inline
    /// emission budget cannot afford. `INSERT OR IGNORE`: re-mirroring is a
    /// no-op (`event_id` is the primary key), so self-healing after a crash
    /// between file append and mirror is safe to run every time. §4.1: the
    /// head mirror makes rewriting the log AND the index consistently more
    /// work than casual tampering.
    // Wire conversions into SQLite INTEGER: seq bounded by real log sizes.
    #[allow(
        clippy::cast_possible_wrap,
        reason = "SQLite INTEGER wire width; values bounded by real log sizes"
    )]
    pub fn mirror_events<'a>(
        &self,
        envelopes: impl Iterator<Item = &'a gurgeh_schema::event::EventEnvelope>,
        project_hash: &str,
        head: Option<(&Uuid, u64, &str)>,
    ) -> Result<()> {
        let tx = self.conn.unchecked_transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT OR IGNORE INTO events
                    (event_id, session_uuid, project_hash, kind, seq, occurred_at, attribution, body)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            )?;
            for envelope in envelopes {
                stmt.execute(params![
                    envelope.event_id,
                    envelope.record.session.session_uuid.to_string(),
                    project_hash,
                    envelope.record.kind,
                    envelope.log.seq as i64,
                    envelope.record.occurred_at.to_rfc3339(),
                    serde_json::to_string(&envelope.record.attribution)?,
                    envelope.record.body.to_string(),
                ])?;
            }
        }
        if let Some((session_uuid, seq, entry_hash)) = head {
            tx.execute(
                "INSERT OR REPLACE INTO log_heads (session_uuid, seq, entry_hash)
                 VALUES (?1, ?2, ?3)",
                params![session_uuid.to_string(), seq as i64, entry_hash],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// The mirrored chain head for a session log, if any.
    // seq is u64 in the API, i64 in SQLite; bounded by real log sizes.
    #[allow(
        clippy::cast_sign_loss,
        reason = "log seq wire width; bounded by real log sizes"
    )]
    pub fn log_head(&self, session_uuid: &Uuid) -> Result<Option<(u64, String)>> {
        let row = self
            .conn
            .query_row(
                "SELECT seq, entry_hash FROM log_heads WHERE session_uuid = ?1",
                params![session_uuid.to_string()],
                |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, String>(1)?)),
            )
            .optional()?;
        Ok(row)
    }

    // ── Index management ─────────────────────────────────────

    pub fn clear_all(&self) -> Result<()> {
        self.conn
            .execute_batch("DELETE FROM sessions; DELETE FROM runs; DELETE FROM prompts;")?;
        Ok(())
    }

    // SQLite row counts are bounded by table size — u32 is the API width.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "SQLite row counts bounded by table size; u32 is the API width"
    )]
    pub fn session_count(&self) -> Result<u32> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM sessions", [], |row| row.get(0))?;
        Ok(count as u32)
    }

    // SQLite row counts are bounded by table size — u32 is the API width.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "SQLite row counts bounded by table size; u32 is the API width"
    )]
    pub fn run_count(&self) -> Result<u32> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM runs", [], |row| row.get(0))?;
        Ok(count as u32)
    }

    // SQLite row counts are bounded by table size — u32 is the API width.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "SQLite row counts bounded by table size; u32 is the API width"
    )]
    pub fn prompt_count(&self) -> Result<u32> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM prompts", [], |row| row.get(0))?;
        Ok(count as u32)
    }

    // ── Pending MR updates queue ──────────────────────────────

    pub fn enqueue_pending_mr_update(
        &self,
        repo_root: &str,
        branch: &str,
        backend: &str,
        description: &str,
    ) -> Result<i64> {
        let now = chrono::Utc::now().to_rfc3339();
        self.conn.execute(
            "INSERT INTO pending_mr_updates
             (repo_root, branch, forge_backend, description, created_at, attempts, status)
             VALUES (?, ?, ?, ?, ?, 0, 'pending')",
            rusqlite::params![repo_root, branch, backend, description, now],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn list_pending_mr_updates(&self, repo_root: &str) -> Result<Vec<PendingMrUpdate>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, repo_root, branch, forge_backend, description, created_at,
                    last_attempt_at, attempts, last_error, status
             FROM pending_mr_updates
             WHERE repo_root = ? AND status = 'pending'
             ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([repo_root], |row| {
            Ok(PendingMrUpdate {
                id: row.get(0)?,
                repo_root: row.get(1)?,
                branch: row.get(2)?,
                forge_backend: row.get(3)?,
                description: row.get(4)?,
                created_at: row.get(5)?,
                last_attempt_at: row.get(6)?,
                attempts: row.get(7)?,
                last_error: row.get(8)?,
                status: row.get(9)?,
            })
        })?;
        let mut out = Vec::new();
        for r in rows {
            out.push(r?);
        }
        Ok(out)
    }

    pub fn mark_pending_mr_succeeded(&self, id: i64) -> Result<()> {
        let now = chrono::Utc::now().to_rfc3339();
        self.conn.execute(
            "UPDATE pending_mr_updates
             SET status = 'succeeded', last_attempt_at = ?
             WHERE id = ?",
            rusqlite::params![now, id],
        )?;
        Ok(())
    }

    pub fn mark_pending_mr_failed_attempt(&self, id: i64, error: &str) -> Result<()> {
        let now = chrono::Utc::now().to_rfc3339();
        self.conn.execute(
            "UPDATE pending_mr_updates
             SET attempts = attempts + 1, last_attempt_at = ?, last_error = ?
             WHERE id = ?",
            rusqlite::params![now, error, id],
        )?;
        Ok(())
    }
}

// ── Helpers ──────────────────────────────────────────────────

fn row_to_session_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionIndexEntry> {
    let id_str: String = row.get(0)?;
    let run_id_str: Option<String> = row.get(1)?;
    let is_ralph: i32 = row.get(14)?;
    Ok(SessionIndexEntry {
        id: Uuid::parse_str(&id_str).unwrap_or_default(),
        run_id: run_id_str.and_then(|s| Uuid::parse_str(&s).ok()),
        source_session_id: row.get(2)?,
        project_path: row.get(3)?,
        project_hash: row.get(4)?,
        slug: row.get(5)?,
        started_at: row.get(6)?,
        ended_at: row.get(7)?,
        duration_seconds: row.get(8)?,
        message_count: row.get(9)?,
        files_changed_count: row.get(10)?,
        jj_changes_count: row.get(11)?,
        outcome: row.get(12)?,
        review_status: row.get(13)?,
        is_ralph_iteration: is_ralph != 0,
        ralph_iteration_index: row.get(15)?,
        team_role: row.get(16)?,
        size_bytes: row.get(17)?,
    })
}

fn row_to_run_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<RunIndexEntry> {
    let id_str: String = row.get(0)?;
    Ok(RunIndexEntry {
        id: Uuid::parse_str(&id_str).unwrap_or_default(),
        run_type: row.get(1)?,
        project_path: row.get(2)?,
        project_hash: row.get(3)?,
        started_at: row.get(4)?,
        ended_at: row.get(5)?,
        duration_seconds: row.get(6)?,
        session_count: row.get(7)?,
        total_files_changed: row.get(8)?,
        sessions_passed: row.get(9)?,
        sessions_failed: row.get(10)?,
        sessions_incomplete: row.get(11)?,
        outcome: row.get(12)?,
        unexplained_count: row.get(13)?,
        review_status: row.get(14)?,
        size_bytes: row.get(15)?,
    })
}

fn outcome_to_str(outcome: &SessionOutcome) -> &'static str {
    match outcome {
        SessionOutcome::Success => "success",
        SessionOutcome::TestFailure => "test_failure",
        SessionOutcome::BuildFailure => "build_failure",
        SessionOutcome::Incomplete => "incomplete",
        SessionOutcome::Unknown => "unknown",
    }
}

fn review_status_to_str(status: &ReviewStatus) -> &'static str {
    match status {
        ReviewStatus::Pending => "pending",
        ReviewStatus::InReview => "in_review",
        ReviewStatus::Approved => "approved",
        ReviewStatus::ChangesRequested => "changes_requested",
        ReviewStatus::Skipped => "skipped",
    }
}

fn run_outcome_to_str(outcome: &RunOutcome) -> &'static str {
    match outcome {
        RunOutcome::AllPassed => "all_passed",
        RunOutcome::PartialFailure { .. } => "partial_failure",
        RunOutcome::AllFailed => "all_failed",
        RunOutcome::Unknown => "unknown",
    }
}

fn run_type_to_str(run_type: &RunType) -> &'static str {
    match run_type {
        RunType::Interactive => "interactive",
        RunType::RalphLoop => "ralph_loop",
        RunType::AgentTeam => "agent_team",
        RunType::Manual => "manual",
    }
}

fn sort_field_sql(field: &RunSortField) -> &'static str {
    match field {
        RunSortField::StartedAt => "started_at",
        RunSortField::SessionCount => "session_count",
        RunSortField::FilesChanged => "total_files_changed",
        RunSortField::Duration => "duration_seconds",
    }
}

fn row_to_prompt_entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<PromptIndexEntry> {
    let id_str: String = row.get(0)?;
    let has_git: i32 = row.get(16)?;
    Ok(PromptIndexEntry {
        id: Uuid::parse_str(&id_str).unwrap_or_default(),
        prompt_type: row.get(1)?,
        user_message: row.get(2)?,
        project_path: row.get(3)?,
        project_hash: row.get(4)?,
        started_at: row.get(5)?,
        ended_at: row.get(6)?,
        duration_seconds: row.get(7)?,
        session_count: row.get(8)?,
        task_count: row.get(9)?,
        tasks_completed: row.get(10)?,
        tasks_failed: row.get(11)?,
        total_files_changed: row.get(12)?,
        outcome: row.get(13)?,
        unexplained_count: row.get(14)?,
        review_status: row.get(15)?,
        has_git_commit: has_git != 0,
        size_bytes: row.get(17)?,
    })
}

fn prompt_type_to_str(pt: &PromptType) -> &'static str {
    match pt {
        PromptType::Interactive => "interactive",
        PromptType::RalphLoop { .. } => "ralph_loop",
        PromptType::AgentTeam => "agent_team",
    }
}

fn prompt_outcome_to_str(o: &PromptOutcome) -> &'static str {
    match o {
        PromptOutcome::AllPassed => "all_passed",
        PromptOutcome::PartialFailure { .. } => "partial_failure",
        PromptOutcome::AllFailed => "all_failed",
        PromptOutcome::InProgress { .. } => "in_progress",
        PromptOutcome::Unknown => "unknown",
    }
}

fn prompt_sort_field_sql(field: &PromptSortField) -> &'static str {
    match field {
        PromptSortField::StartedAt => "started_at",
        PromptSortField::TaskCount => "task_count",
        PromptSortField::FilesChanged => "total_files_changed",
        PromptSortField::Duration => "duration_seconds",
    }
}
