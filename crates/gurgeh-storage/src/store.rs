use std::fs;
use std::path::Path;

use chrono::Utc;
use uuid::Uuid;

use gurgeh_schema::{Prompt, ReviewStatus, Run, Session};

use crate::error::{Result, StorageError};
use crate::filter::{PromptFilter, RunFilter, SessionFilter};
use crate::index::{
    PendingMrUpdate, PromptIndexEntry, RunIndexEntry, SessionIndexEntry, SqliteIndex,
};
use crate::layout::{project_hash, StorageLayout};

/// The `SessionStore` trait: CRUD for sessions and runs, batch review, index rebuild.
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
    fn skip_run(&self, run_id: Uuid, reviewer: &str) -> Result<()>;
    fn flag_failing_sessions(&self, run_id: Uuid, reviewer: &str) -> Result<u32>;

    // Index
    fn rebuild_index(&self) -> Result<(u32, u32)>;
}

/// Idempotent delete: a missing file (or any removal error) is not fatal —
/// pruning stale groupings after a re-ingest must tolerate repeats.
fn best_effort_remove(path: &std::path::Path) {
    match std::fs::remove_file(path) {
        Ok(()) | Err(_) => {}
    }
}

/// Local filesystem + `SQLite` implementation of `SessionStore`.
#[derive(Debug)]
pub struct LocalStore {
    layout: StorageLayout,
    index: SqliteIndex,
}

impl LocalStore {
    /// Open or create a store at the given root directory.
    pub fn open(root: impl Into<std::path::PathBuf>) -> Result<Self> {
        let layout = StorageLayout::new(root);
        ensure_dirs(&layout)?;
        let index = SqliteIndex::open(&layout.index_db_path())?;
        Ok(Self { layout, index })
    }

    /// Open with an in-memory index (for testing). Files still go to disk.
    pub fn open_with_memory_index(root: impl Into<std::path::PathBuf>) -> Result<Self> {
        let layout = StorageLayout::new(root);
        ensure_dirs(&layout)?;
        let index = SqliteIndex::open_in_memory()?;
        Ok(Self { layout, index })
    }

    pub fn layout(&self) -> &StorageLayout {
        &self.layout
    }

    /// Test-only hook: make the next session-status index write fail so a
    /// review propagates the error instead of silently diverging from disk.
    /// See `SqliteIndex::poison_session_update_for_test`.
    #[cfg(test)]
    pub fn poison_session_update_for_test(&self) {
        self.index.poison_session_update_for_test();
    }

    // ── v3 event log (design §4, §6.1) ───────────────────────

    /// Append already-redacted v3 event records to their sessions'
    /// append-only logs, deduplicated on `event_id` (§4.2: re-ingest is a
    /// no-op), hash-chained (§4.1), with rows + chain heads mirrored into
    /// index.db. Callers serialize per project via the ingest lock.
    pub fn append_events(
        &self,
        records: &[gurgeh_schema::event::EventRecord],
    ) -> Result<crate::event_log::AppendReport> {
        crate::event_log::append_events(&self.layout, &self.index, records)
    }

    /// The mirrored chain head for a session log (§4.1's second witness);
    /// `None` when no events were ever logged for the session.
    pub fn event_log_head(&self, session_uuid: &Uuid) -> Result<Option<(u64, String)>> {
        self.index.log_head(session_uuid)
    }

    // ── Atomic write helpers ─────────────────────────────────

    fn atomic_write_json(tmp_path: &Path, final_path: &Path, data: &[u8]) -> Result<u64> {
        // Ensure parent directory exists
        if let Some(parent) = final_path.parent() {
            fs::create_dir_all(parent).map_err(|e| StorageError::DirectoryCreation {
                path: parent.to_path_buf(),
                source: e,
            })?;
        }

        // Write to tmp file
        fs::write(tmp_path, data).map_err(|e| StorageError::io(tmp_path, e))?;

        // Atomic rename
        fs::rename(tmp_path, final_path).map_err(|e| StorageError::AtomicRename {
            from: tmp_path.to_path_buf(),
            to: final_path.to_path_buf(),
            source: e,
        })?;

        Ok(data.len() as u64)
    }

    fn read_session_file(&self, project_hash: &str, id: Uuid) -> Result<Option<Session>> {
        let path = self.layout.session_path(project_hash, &id);
        if !path.exists() {
            return Ok(None);
        }
        let data = fs::read(&path).map_err(|e| StorageError::io(&path, e))?;
        let session: Session = serde_json::from_slice(&data)?;
        Ok(Some(session))
    }

    fn read_run_file(&self, project_hash: &str, id: Uuid) -> Result<Option<Run>> {
        let path = self.layout.run_path(project_hash, &id);
        if !path.exists() {
            return Ok(None);
        }
        let data = fs::read(&path).map_err(|e| StorageError::io(&path, e))?;
        let run: Run = serde_json::from_slice(&data)?;
        Ok(Some(run))
    }

    /// Update review state in a session JSON file on disk.
    fn update_session_review_on_disk(
        &self,
        session_id: &Uuid,
        project_hash: &str,
        status: &ReviewStatus,
        reviewer: &str,
    ) -> Result<()> {
        let path = self.layout.session_path(project_hash, session_id);
        if !path.exists() {
            return Ok(()); // File might not exist yet during index-only ops
        }
        let data = fs::read(&path).map_err(|e| StorageError::io(&path, e))?;
        let mut session: Session = serde_json::from_slice(&data)?;
        session.review.status = status.clone();
        if session.review.assignee.is_none() {
            session.review.assignee = Some(reviewer.to_string());
        }
        if *status == ReviewStatus::Approved || *status == ReviewStatus::Skipped {
            session.review.completed_at = Some(Utc::now());
        }

        let json = serde_json::to_vec_pretty(&session)?;
        let tmp = self.layout.session_tmp_path(project_hash, session_id);
        LocalStore::atomic_write_json(&tmp, &path, &json)?;
        Ok(())
    }

    /// Update review state in a run JSON file on disk.
    fn update_run_review_on_disk(
        &self,
        run_id: &Uuid,
        project_hash: &str,
        status: &ReviewStatus,
        reviewer: &str,
    ) -> Result<()> {
        let path = self.layout.run_path(project_hash, run_id);
        if !path.exists() {
            return Ok(());
        }
        let data = fs::read(&path).map_err(|e| StorageError::io(&path, e))?;
        let mut run: Run = serde_json::from_slice(&data)?;
        run.review.status = status.clone();
        if run.review.assignee.is_none() {
            run.review.assignee = Some(reviewer.to_string());
        }
        if *status == ReviewStatus::Approved || *status == ReviewStatus::Skipped {
            run.review.completed_at = Some(Utc::now());
        }

        let json = serde_json::to_vec_pretty(&run)?;
        let tmp = self.layout.run_tmp_path(project_hash, run_id);
        LocalStore::atomic_write_json(&tmp, &path, &json)?;
        Ok(())
    }

    /// Look up the `project_hash` for a run from the index.
    fn run_project_hash(&self, run_id: Uuid) -> Result<String> {
        let entry = self
            .index
            .get_run_entry(run_id)?
            .ok_or(StorageError::RunNotFound(run_id))?;
        Ok(entry.project_hash)
    }

    fn read_prompt_file(&self, project_hash: &str, id: Uuid) -> Result<Option<Prompt>> {
        let path = self.layout.prompt_path(project_hash, &id);
        if !path.exists() {
            return Ok(None);
        }
        let data = fs::read(&path).map_err(|e| StorageError::io(&path, e))?;
        let prompt: Prompt = serde_json::from_slice(&data)?;
        Ok(Some(prompt))
    }

    /// Look up the `project_hash` for a prompt from the index.
    fn prompt_project_hash(&self, prompt_id: &Uuid) -> Result<String> {
        let entry = self
            .index
            .get_prompt_entry(*prompt_id)?
            .ok_or(StorageError::PromptNotFound(*prompt_id))?;
        Ok(entry.project_hash)
    }

    /// Update review state in a prompt JSON file on disk.
    fn update_prompt_review_on_disk(
        &self,
        prompt_id: &Uuid,
        project_hash: &str,
        status: &ReviewStatus,
        reviewer: &str,
    ) -> Result<()> {
        let path = self.layout.prompt_path(project_hash, prompt_id);
        if !path.exists() {
            return Ok(());
        }
        let data = fs::read(&path).map_err(|e| StorageError::io(&path, e))?;
        let mut prompt: Prompt = serde_json::from_slice(&data)?;
        prompt.review.status = status.clone();
        if prompt.review.assignee.is_none() {
            prompt.review.assignee = Some(reviewer.to_string());
        }
        if *status == ReviewStatus::Approved || *status == ReviewStatus::Skipped {
            prompt.review.completed_at = Some(Utc::now());
        }

        let json = serde_json::to_vec_pretty(&prompt)?;
        let tmp = self.layout.prompt_tmp_path(project_hash, prompt_id);
        LocalStore::atomic_write_json(&tmp, &path, &json)?;
        Ok(())
    }

    // ── Prompt operations ────────────────────────────────────

    pub fn save_prompt(&self, prompt: &Prompt) -> Result<()> {
        let ph = project_hash(&prompt.project_path);
        // Re-ingest must never clobber review decisions: review state only
        // changes through the review APIs, so a previously stored state always
        // wins over the freshly parsed default.
        let mut prompt = prompt.clone();
        if let Some(existing) = self.read_prompt_file(&ph, prompt.id)? {
            prompt.review = existing.review;
        }
        let json = serde_json::to_vec_pretty(&prompt)?;
        let tmp = self.layout.prompt_tmp_path(&ph, &prompt.id);
        let final_path = self.layout.prompt_path(&ph, &prompt.id);
        let size = LocalStore::atomic_write_json(&tmp, &final_path, &json)?;
        self.index.upsert_prompt(&prompt, &ph, size)?;
        Ok(())
    }

    pub fn get_prompt(&self, id: Uuid) -> Result<Option<Prompt>> {
        let Some(entry) = self.index.get_prompt_entry(id)? else {
            return Ok(None);
        };
        self.read_prompt_file(&entry.project_hash, id)
    }

    /// Delete a run's JSON file and index row. Idempotent: a missing file or
    /// row is not an error — pruning stale groupings after a re-ingest must
    /// tolerate repeats.
    pub fn delete_run(&self, project_path: &str, id: Uuid) -> Result<()> {
        let ph = project_hash(project_path);
        // Idempotent delete: a missing file (or any removal error) is not
        // fatal — pruning stale groupings after a re-ingest must tolerate
        // repeats.
        best_effort_remove(&self.layout.run_path(&ph, &id));
        self.index.delete_run(id)?;
        Ok(())
    }

    /// Delete a prompt's JSON file and index row. Idempotent (see
    /// [`Self::delete_run`]).
    pub fn delete_prompt(&self, project_path: &str, id: Uuid) -> Result<()> {
        let ph = project_hash(project_path);
        // Idempotent delete: a missing file (or any removal error) is not
        // fatal — pruning stale groupings after a re-ingest must tolerate
        // repeats.
        best_effort_remove(&self.layout.prompt_path(&ph, &id));
        self.index.delete_prompt(id)?;
        Ok(())
    }

    pub fn list_prompts(&self, filter: &PromptFilter) -> Result<Vec<PromptIndexEntry>> {
        self.index.list_prompts(filter)
    }

    pub fn get_prompt_sessions(&self, prompt_id: &Uuid) -> Result<Vec<Session>> {
        let entry = self
            .index
            .get_prompt_entry(*prompt_id)?
            .ok_or(StorageError::PromptNotFound(*prompt_id))?;

        let session_ids = self.index.get_session_ids_for_prompt(*prompt_id)?;
        let mut sessions = Vec::new();
        for sid in session_ids {
            if let Some(s) = self.read_session_file(&entry.project_hash, sid)? {
                sessions.push(s);
            }
        }
        Ok(sessions)
    }

    pub fn approve_prompt(&self, id: Uuid, reviewer: &str) -> Result<()> {
        let ph = self.prompt_project_hash(&id)?;

        self.index.update_prompt_review_status(id, "approved")?;

        self.update_prompt_review_on_disk(&id, &ph, &ReviewStatus::Approved, reviewer)?;

        // Also approve all sessions belonging to this prompt
        let session_ids = self.index.get_session_ids_for_prompt(id)?;
        for sid in session_ids {
            self.index
                .update_session_review_status_single(sid, "approved")?;
            self.update_session_review_on_disk(&sid, &ph, &ReviewStatus::Approved, reviewer)?;
        }
        Ok(())
    }

    pub fn skip_prompt(&self, id: Uuid, reviewer: &str) -> Result<()> {
        let ph = self.prompt_project_hash(&id)?;

        self.index.update_prompt_review_status(id, "skipped")?;

        self.update_prompt_review_on_disk(&id, &ph, &ReviewStatus::Skipped, reviewer)?;

        // Also skip all sessions belonging to this prompt
        let session_ids = self.index.get_session_ids_for_prompt(id)?;
        for sid in session_ids {
            self.index
                .update_session_review_status_single(sid, "skipped")?;
            self.update_session_review_on_disk(&sid, &ph, &ReviewStatus::Skipped, reviewer)?;
        }
        Ok(())
    }

    // ──────────────────────────────────────────────────────────
    // Pending MR updates queue (Approach B sub-step 5b)
    //
    // SQLite-backed queue for `gurgeh mr-update` so transient failures
    // (GitLab/GitHub unreachable, MR doesn't exist yet) survive process
    // restarts. The queue is per-repo (rows tagged with repo_root).
    // ──────────────────────────────────────────────────────────

    pub fn enqueue_pending_mr_update(
        &self,
        repo_root: &str,
        branch: &str,
        backend: &str,
        description: &str,
    ) -> Result<i64> {
        self.index
            .enqueue_pending_mr_update(repo_root, branch, backend, description)
    }

    pub fn list_pending_mr_updates(&self, repo_root: &str) -> Result<Vec<PendingMrUpdate>> {
        self.index.list_pending_mr_updates(repo_root)
    }

    pub fn mark_pending_mr_succeeded(&self, id: i64) -> Result<()> {
        self.index.mark_pending_mr_succeeded(id)
    }

    pub fn mark_pending_mr_failed_attempt(&self, id: i64, error: &str) -> Result<()> {
        self.index.mark_pending_mr_failed_attempt(id, error)
    }
}

impl SessionStore for LocalStore {
    fn save_session(&self, session: &Session) -> Result<()> {
        let ph = project_hash(&session.project_path);
        // Preserve review decisions across re-ingest (see save_prompt).
        let mut session = session.clone();
        if let Some(existing) = self.read_session_file(&ph, session.id)? {
            session.review = existing.review;
        }
        let json = serde_json::to_vec_pretty(&session)?;
        let tmp = self.layout.session_tmp_path(&ph, &session.id);
        let final_path = self.layout.session_path(&ph, &session.id);
        let size = LocalStore::atomic_write_json(&tmp, &final_path, &json)?;
        self.index.upsert_session(&session, &ph, size)?;
        Ok(())
    }

    fn get_session(&self, id: Uuid) -> Result<Option<Session>> {
        // Look up project_hash from the index
        let Some(entry) = self.index.get_session_entry(id)? else {
            return Ok(None);
        };
        self.read_session_file(&entry.project_hash, id)
    }

    fn list_sessions(&self, filter: SessionFilter) -> Result<Vec<SessionIndexEntry>> {
        self.index.list_sessions(&filter)
    }

    fn save_run(&self, run: &Run) -> Result<()> {
        let ph = project_hash(&run.project_path);
        // Preserve review decisions across re-ingest (see save_prompt).
        let mut run = run.clone();
        if let Some(existing) = self.read_run_file(&ph, run.id)? {
            run.review = existing.review;
        }
        let json = serde_json::to_vec_pretty(&run)?;
        let tmp = self.layout.run_tmp_path(&ph, &run.id);
        let final_path = self.layout.run_path(&ph, &run.id);
        let size = LocalStore::atomic_write_json(&tmp, &final_path, &json)?;
        self.index.upsert_run(&run, &ph, size)?;
        Ok(())
    }

    fn get_run(&self, id: Uuid) -> Result<Option<Run>> {
        let Some(entry) = self.index.get_run_entry(id)? else {
            return Ok(None);
        };
        self.read_run_file(&entry.project_hash, id)
    }

    fn list_runs(&self, filter: RunFilter) -> Result<Vec<RunIndexEntry>> {
        self.index.list_runs(&filter)
    }

    fn get_run_sessions(&self, run_id: Uuid) -> Result<Vec<Session>> {
        let entry = self
            .index
            .get_run_entry(run_id)?
            .ok_or(StorageError::RunNotFound(run_id))?;

        let session_ids = self.index.get_session_ids_for_run(run_id)?;
        let mut sessions = Vec::new();
        for sid in session_ids {
            if let Some(s) = self.read_session_file(&entry.project_hash, sid)? {
                sessions.push(s);
            }
        }
        Ok(sessions)
    }

    fn approve_run(&self, run_id: Uuid, reviewer: &str) -> Result<()> {
        let ph = self.run_project_hash(run_id)?;

        // Update index: run + all sessions
        self.index.update_run_review_status(run_id, "approved")?;
        self.index.update_all_sessions_review(run_id, "approved")?;

        // Update JSON files on disk
        self.update_run_review_on_disk(&run_id, &ph, &ReviewStatus::Approved, reviewer)?;
        let session_ids = self.index.get_session_ids_for_run(run_id)?;
        for sid in session_ids {
            self.update_session_review_on_disk(&sid, &ph, &ReviewStatus::Approved, reviewer)?;
        }
        Ok(())
    }

    fn approve_passing_sessions(&self, run_id: Uuid, reviewer: &str) -> Result<u32> {
        let ph = self.run_project_hash(run_id)?;

        // Update index
        let count = self
            .index
            .update_passing_sessions_review(run_id, "approved")?;

        // Update JSON files for passing sessions
        let filter = SessionFilter {
            run_id: Some(run_id),
            ..Default::default()
        };
        let entries = self.index.list_sessions(&filter)?;
        for entry in &entries {
            if entry.outcome == "success" && entry.review_status == "approved" {
                self.update_session_review_on_disk(
                    &entry.id,
                    &ph,
                    &ReviewStatus::Approved,
                    reviewer,
                )?;
            }
        }

        Ok(count)
    }

    fn skip_run(&self, run_id: Uuid, reviewer: &str) -> Result<()> {
        let ph = self.run_project_hash(run_id)?;

        self.index.update_run_review_status(run_id, "skipped")?;
        self.index.update_all_sessions_review(run_id, "skipped")?;

        self.update_run_review_on_disk(&run_id, &ph, &ReviewStatus::Skipped, reviewer)?;
        let session_ids = self.index.get_session_ids_for_run(run_id)?;
        for sid in session_ids {
            self.update_session_review_on_disk(&sid, &ph, &ReviewStatus::Skipped, reviewer)?;
        }
        Ok(())
    }

    fn flag_failing_sessions(&self, run_id: Uuid, reviewer: &str) -> Result<u32> {
        let ph = self.run_project_hash(run_id)?;

        let count = self
            .index
            .update_failing_sessions_review(run_id, "changes_requested")?;

        // Update JSON files for failing sessions
        let filter = SessionFilter {
            run_id: Some(run_id),
            ..Default::default()
        };
        let entries = self.index.list_sessions(&filter)?;
        for entry in &entries {
            if (entry.outcome == "test_failure" || entry.outcome == "build_failure")
                && entry.review_status == "changes_requested"
            {
                self.update_session_review_on_disk(
                    &entry.id,
                    &ph,
                    &ReviewStatus::ChangesRequested,
                    reviewer,
                )?;
            }
        }

        Ok(count)
    }

    // One scan pass over the store's JSON files; deep per-file guard chain;
    // counters bounded by file counts.
    #[allow(
        clippy::too_many_lines,
        clippy::excessive_nesting,
        clippy::arithmetic_side_effects,
        reason = "one scan pass over store JSON files; guard chain per file; bounded counters"
    )]
    fn rebuild_index(&self) -> Result<(u32, u32)> {
        self.index.clear_all()?;

        let mut session_count = 0u32;
        let mut run_count = 0u32;

        // Scan prompts directory
        let prompts_dir = self.layout.prompts_dir();
        if prompts_dir.exists() {
            for project_entry in
                fs::read_dir(&prompts_dir).map_err(|e| StorageError::io(&prompts_dir, e))?
            {
                let project_entry = project_entry.map_err(|e| StorageError::io(&prompts_dir, e))?;
                let project_hash_name = project_entry.file_name().to_string_lossy().to_string();

                if !project_entry
                    .file_type()
                    .map_err(|e| StorageError::io(&prompts_dir, e))?
                    .is_dir()
                {
                    continue;
                }

                let project_dir = project_entry.path();
                for file_entry in
                    fs::read_dir(&project_dir).map_err(|e| StorageError::io(&project_dir, e))?
                {
                    let file_entry = file_entry.map_err(|e| StorageError::io(&project_dir, e))?;
                    let path = file_entry.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("json") {
                        continue;
                    }

                    let data = fs::read(&path).map_err(|e| StorageError::io(&path, e))?;
                    let size = data.len() as u64;
                    if let Ok(prompt) = serde_json::from_slice::<Prompt>(&data) {
                        self.index
                            .upsert_prompt(&prompt, &project_hash_name, size)?;
                    } // else: skip invalid files
                }
            }
        }

        // Scan runs directory
        let runs_dir = self.layout.runs_dir();
        if runs_dir.exists() {
            for project_entry in
                fs::read_dir(&runs_dir).map_err(|e| StorageError::io(&runs_dir, e))?
            {
                let project_entry = project_entry.map_err(|e| StorageError::io(&runs_dir, e))?;
                let project_hash_name = project_entry.file_name().to_string_lossy().to_string();

                if !project_entry
                    .file_type()
                    .map_err(|e| StorageError::io(&runs_dir, e))?
                    .is_dir()
                {
                    continue;
                }

                let project_dir = project_entry.path();
                for file_entry in
                    fs::read_dir(&project_dir).map_err(|e| StorageError::io(&project_dir, e))?
                {
                    let file_entry = file_entry.map_err(|e| StorageError::io(&project_dir, e))?;
                    let path = file_entry.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("json") {
                        continue;
                    }

                    let data = fs::read(&path).map_err(|e| StorageError::io(&path, e))?;
                    let size = data.len() as u64;
                    if let Ok(run) = serde_json::from_slice::<Run>(&data) {
                        self.index.upsert_run(&run, &project_hash_name, size)?;
                        run_count += 1;
                    } // else: skip invalid files
                }
            }
        }

        // Scan sessions directory
        let sessions_dir = self.layout.sessions_dir();
        if sessions_dir.exists() {
            for project_entry in
                fs::read_dir(&sessions_dir).map_err(|e| StorageError::io(&sessions_dir, e))?
            {
                let project_entry =
                    project_entry.map_err(|e| StorageError::io(&sessions_dir, e))?;
                let project_hash_name = project_entry.file_name().to_string_lossy().to_string();

                if !project_entry
                    .file_type()
                    .map_err(|e| StorageError::io(&sessions_dir, e))?
                    .is_dir()
                {
                    continue;
                }

                let project_dir = project_entry.path();
                for file_entry in
                    fs::read_dir(&project_dir).map_err(|e| StorageError::io(&project_dir, e))?
                {
                    let file_entry = file_entry.map_err(|e| StorageError::io(&project_dir, e))?;
                    let path = file_entry.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("json") {
                        continue;
                    }

                    let data = fs::read(&path).map_err(|e| StorageError::io(&path, e))?;
                    let size = data.len() as u64;
                    if let Ok(session) = serde_json::from_slice::<Session>(&data) {
                        self.index
                            .upsert_session(&session, &project_hash_name, size)?;
                        session_count += 1;
                    } // else: skip invalid files
                }
            }
        }

        Ok((session_count, run_count))
    }
}

fn ensure_dirs(layout: &StorageLayout) -> Result<()> {
    for dir in [
        layout.root(),
        &layout.sessions_dir(),
        &layout.runs_dir(),
        &layout.prompts_dir(),
    ] {
        fs::create_dir_all(dir).map_err(|e| StorageError::DirectoryCreation {
            path: dir.to_path_buf(),
            source: e,
        })?;
    }
    Ok(())
}
