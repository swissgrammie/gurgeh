# Session Storage

> Local storage for Sessions and Runs.

## Crate

`crates/chronicle-storage`

## Dependencies

- /specs/session-schema.md

## Storage Layout

```
~/.chronicle/
  sessions/
    {project-hash}/
      {session-id}.json
  runs/
    {project-hash}/
      {run-id}.json
  index.db                       # SQLite index for both sessions and runs
  config.toml
  jj-snapshots/
    {session-id}.txt
```

## SQLite Index

```sql
CREATE TABLE sessions (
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
  size_bytes INTEGER NOT NULL,
  FOREIGN KEY (run_id) REFERENCES runs(id)
);

CREATE TABLE runs (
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

CREATE INDEX idx_sessions_run ON sessions(run_id);
CREATE INDEX idx_sessions_project ON sessions(project_path);
CREATE INDEX idx_runs_project ON runs(project_path);
CREATE INDEX idx_runs_started ON runs(started_at);
CREATE INDEX idx_runs_review ON runs(review_status);
```

## Operations

```rust
pub trait SessionStore {
    // Sessions
    fn save_session(&self, session: &Session) -> Result<()>;
    fn get_session(&self, id: Uuid) -> Result<Option<Session>>;
    fn list_sessions(&self, filter: SessionFilter) -> Result<Vec<SessionIndexEntry>>;

    // Runs
    fn save_run(&self, run: &Run) -> Result<()>;
    fn get_run(&self, id: Uuid) -> Result<Option<Run>>;
    fn list_runs(&self, filter: RunFilter) -> Result<Vec<RunIndexEntry>>;
    fn get_run_sessions(&self, run_id: Uuid) -> Result<Vec<Session>>;

    // Batch review
    fn approve_run(&self, run_id: Uuid, reviewer: &str) -> Result<()>;
    fn approve_passing_sessions(&self, run_id: Uuid, reviewer: &str) -> Result<u32>;

    // Index
    fn rebuild_index(&self) -> Result<(u32, u32)>;  // (sessions, runs)
}

pub struct RunFilter {
    pub project_path: Option<String>,
    pub run_type: Option<RunType>,
    pub review_status: Option<ReviewStatus>,
    pub outcome: Option<RunOutcome>,
    pub after: Option<DateTime<Utc>>,
    pub before: Option<DateTime<Utc>>,
    pub limit: Option<u32>,
    pub sort_by: Option<RunSortField>,
    pub sort_order: Option<SortOrder>,
}

pub enum RunSortField {
    StartedAt, SessionCount, FilesChanged, Duration,
}
```

## Batch Review

`approve_run`: Sets the run's review.status to Approved AND all its sessions' review.status to Approved.

`approve_passing_sessions`: Approves only sessions with `outcome == Success`. Returns the count approved. Sessions with other outcomes remain Pending.

## Acceptance Criteria

1. Save + retrieve a Run with 40 sessions.
2. list_runs filtered by project and outcome.
3. approve_run updates run + all sessions atomically.
4. approve_passing_sessions approves 38 of 40 (2 failed) → returns 38.
5. rebuild_index from files produces correct session and run counts.
