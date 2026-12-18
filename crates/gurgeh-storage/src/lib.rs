// rust-quality-kit enforcement allow (reason per the kit's anti-Goodhart
// lock): missing_errors_doc/missing_panics_doc — internal crate
// (publish=false); every error path is a typed thiserror enum; the kit
// ships these as advisory warns and the audit verified compliance (§3).
#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::multiple_crate_versions,
    reason = "internal crate (publish=false): typed thiserror enums document the error paths; advisory warn lints; supply-chain: remaining duplicates are semver-pinned host pairs — hashbrown 0.16.1 (indexmap 2.13 <- h2 <- hyper <- axum/reqwest) vs 0.17.1 (hashlink 0.12.1 <- rusqlite 0.40), getrandom 0.2.17 (ring) vs 0.4.2 (uuid/tempfile) — not dedupable without breaking pinned constraints; hashbrown 0.15.5 + foldhash 0.1.5 are wasm32-wasip2-target-only via getrandom's wasip2 dep chain; windows-sys/targets are windows-only lockfile entries; winnow/toml and hashbrown 0.14 were deduped via cargo update (rusqlite 0.40, toml 1.1)"
)]

pub mod error;
pub mod event_log;
pub mod filter;
pub mod index;
pub mod layout;
pub mod store;
pub mod team_store;

pub use error::{Result, StorageError};
pub use filter::{
    PromptFilter, PromptSortField, RunFilter, RunSortField, SessionFilter, SortOrder,
};
pub use index::{PendingMrUpdate, PromptIndexEntry, RunIndexEntry, SessionIndexEntry, SqliteIndex};
pub use layout::{claude_project_dir_name, project_hash, StorageLayout};
pub use store::{LocalStore, SessionStore};

#[cfg(test)]
#[allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation,
    reason = "test fixtures with known shapes — positional/counter assertion idiom (same shape as the tests/*.rs per-file allows, report §4.1 item 4)"
)]
mod tests {
    use super::*;
    use gurgeh_schema::*;
    use uuid::Uuid;

    fn make_session(project_path: &str, outcome: SessionOutcome) -> Session {
        let mut s = Session::new(format!("src-{}", Uuid::new_v4()), project_path.to_string());
        s.outcome = outcome;
        s
    }

    fn make_run(project_path: &str, run_type: RunType, sessions: &[&Session]) -> Run {
        let mut run = Run::new(run_type, project_path.to_string());
        run.session_ids = sessions.iter().map(|s| s.id).collect();
        run.stats.session_count = sessions.len() as u32;

        let mut passed = 0u32;
        let mut failed = 0u32;
        let mut incomplete = 0u32;
        for s in sessions {
            match s.outcome {
                SessionOutcome::Success => passed += 1,
                SessionOutcome::TestFailure | SessionOutcome::BuildFailure => failed += 1,
                SessionOutcome::Incomplete => incomplete += 1,
                SessionOutcome::Unknown => {}
            }
        }
        run.stats.sessions_passed = passed;
        run.stats.sessions_failed = failed;
        run.stats.sessions_incomplete = incomplete;
        run.stats.total_files_changed = 10;

        if failed == 0 && passed > 0 {
            run.outcome = RunOutcome::AllPassed;
        } else if passed == 0 && failed > 0 {
            run.outcome = RunOutcome::AllFailed;
        } else if passed > 0 && failed > 0 {
            run.outcome = RunOutcome::PartialFailure { passed, failed };
        }

        if let Some(first) = sessions.first() {
            run.started_at = first.started_at;
        }
        if let Some(last) = sessions.last() {
            run.ended_at = last.ended_at;
        }

        run
    }

    // ── Basic CRUD ───────────────────────────────────────────

    #[test]
    fn test_delete_run_removes_file_and_index_row_idempotently() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();
        let session = make_session("/home/user/project", SessionOutcome::Success);
        let run = make_run("/home/user/project", RunType::Interactive, &[&session]);
        store.save_session(&session).unwrap();
        store.save_run(&run).unwrap();
        assert!(store.get_run(run.id).unwrap().is_some());

        store.delete_run("/home/user/project", run.id).unwrap();

        assert!(store.get_run(run.id).unwrap().is_none(), "index row gone");
        assert!(
            store.list_runs(RunFilter::default()).unwrap().is_empty(),
            "not listed"
        );
        // Idempotent: deleting an already-deleted (or never-saved) id is Ok —
        // pruning stale groupings must tolerate repeats.
        store.delete_run("/home/user/project", run.id).unwrap();
        store
            .delete_run("/home/user/project", Uuid::new_v4())
            .unwrap();
    }

    #[test]
    fn test_delete_prompt_removes_file_and_index_row_idempotently() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();
        let session = make_session("/home/user/project", SessionOutcome::Success);
        let prompt = make_prompt("/home/user/project", vec![session.id]);
        store.save_session(&session).unwrap();
        store.save_prompt(&prompt).unwrap();
        assert!(store.get_prompt(prompt.id).unwrap().is_some());

        store
            .delete_prompt("/home/user/project", prompt.id)
            .unwrap();

        assert!(
            store.get_prompt(prompt.id).unwrap().is_none(),
            "index row gone"
        );
        assert!(
            store
                .list_prompts(&PromptFilter::default())
                .unwrap()
                .is_empty(),
            "not listed"
        );
        store
            .delete_prompt("/home/user/project", prompt.id)
            .unwrap();
        store
            .delete_prompt("/home/user/project", Uuid::new_v4())
            .unwrap();
    }

    #[test]
    fn test_save_and_get_session() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let session = make_session("/home/user/project", SessionOutcome::Success);
        store.save_session(&session).unwrap();

        let retrieved = store.get_session(session.id).unwrap().unwrap();
        assert_eq!(retrieved.id, session.id);
        assert_eq!(retrieved.source_session_id, session.source_session_id);
        assert_eq!(retrieved.outcome, SessionOutcome::Success);
    }

    #[test]
    fn test_save_and_get_run() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let s1 = make_session("/home/user/project", SessionOutcome::Success);
        let run = make_run("/home/user/project", RunType::Interactive, &[&s1]);

        store.save_session(&s1).unwrap();
        store.save_run(&run).unwrap();

        let retrieved = store.get_run(run.id).unwrap().unwrap();
        assert_eq!(retrieved.id, run.id);
        assert_eq!(retrieved.session_ids.len(), 1);
    }

    #[test]
    fn test_get_nonexistent_session() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let result = store.get_session(Uuid::new_v4()).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn test_get_nonexistent_run() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let result = store.get_run(Uuid::new_v4()).unwrap();
        assert!(result.is_none());
    }

    // ── Run with 40 sessions ─────────────────────────────────

    #[test]
    fn test_run_with_40_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let project = "/home/user/bigproject";
        let mut sessions: Vec<Session> = Vec::new();

        // 38 pass, 2 fail
        for i in 0..40 {
            let outcome = if i < 38 {
                SessionOutcome::Success
            } else {
                SessionOutcome::TestFailure
            };
            let mut s = make_session(project, outcome);
            s.is_ralph_iteration = true;
            s.ralph_iteration_index = Some(i);
            sessions.push(s);
        }

        let session_refs: Vec<&Session> = sessions.iter().collect();
        let mut run = make_run(project, RunType::RalphLoop, &session_refs);
        run.ralph_prompt = Some("Fix all warnings".to_string());

        // Save all sessions with run_id set
        for s in &mut sessions {
            s.run_id = Some(run.id);
            store.save_session(s).unwrap();
        }
        store.save_run(&run).unwrap();

        // Verify retrieval
        let retrieved_run = store.get_run(run.id).unwrap().unwrap();
        assert_eq!(retrieved_run.session_ids.len(), 40);
        assert_eq!(retrieved_run.stats.sessions_passed, 38);
        assert_eq!(retrieved_run.stats.sessions_failed, 2);

        // Verify get_run_sessions
        let run_sessions = store.get_run_sessions(run.id).unwrap();
        assert_eq!(run_sessions.len(), 40);
    }

    // ── Filters ──────────────────────────────────────────────

    #[test]
    fn test_list_runs_by_project_and_outcome() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let project = "/home/user/myproject";
        let s1 = make_session(project, SessionOutcome::Success);
        let s2 = make_session(project, SessionOutcome::TestFailure);
        let s3 = make_session("/other/project", SessionOutcome::Success);

        let run1 = make_run(project, RunType::Interactive, &[&s1]);
        let run2 = make_run(project, RunType::Interactive, &[&s2]);
        let run3 = make_run("/other/project", RunType::Interactive, &[&s3]);

        store.save_session(&s1).unwrap();
        store.save_session(&s2).unwrap();
        store.save_session(&s3).unwrap();
        store.save_run(&run1).unwrap();
        store.save_run(&run2).unwrap();
        store.save_run(&run3).unwrap();

        // Filter by project
        let filter = RunFilter {
            project_path: Some(project.to_string()),
            ..Default::default()
        };
        let results = store.list_runs(filter).unwrap();
        assert_eq!(results.len(), 2);

        // Filter by outcome
        let filter = RunFilter {
            outcome: Some(RunOutcome::AllPassed),
            ..Default::default()
        };
        let results = store.list_runs(filter).unwrap();
        assert_eq!(results.len(), 2); // run1 and run3 both all_passed
    }

    #[test]
    fn test_list_sessions_by_run() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let project = "/home/user/project";
        let mut s1 = make_session(project, SessionOutcome::Success);
        let mut s2 = make_session(project, SessionOutcome::Success);

        let run = make_run(project, RunType::RalphLoop, &[&s1, &s2]);
        s1.run_id = Some(run.id);
        s2.run_id = Some(run.id);

        store.save_session(&s1).unwrap();
        store.save_session(&s2).unwrap();
        store.save_run(&run).unwrap();

        let filter = SessionFilter {
            run_id: Some(run.id),
            ..Default::default()
        };
        let results = store.list_sessions(filter).unwrap();
        assert_eq!(results.len(), 2);
    }

    // ── Batch review ─────────────────────────────────────────

    #[test]
    fn test_approve_run() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let project = "/home/user/project";
        let mut s1 = make_session(project, SessionOutcome::Success);
        let mut s2 = make_session(project, SessionOutcome::TestFailure);

        let run = make_run(project, RunType::RalphLoop, &[&s1, &s2]);
        s1.run_id = Some(run.id);
        s2.run_id = Some(run.id);

        store.save_session(&s1).unwrap();
        store.save_session(&s2).unwrap();
        store.save_run(&run).unwrap();

        store.approve_run(run.id, "graham").unwrap();

        // Verify index updated
        let run_entry = store.list_runs(RunFilter::default()).unwrap();
        assert_eq!(run_entry[0].review_status, "approved");

        let session_entries = store
            .list_sessions(SessionFilter {
                run_id: Some(run.id),
                ..Default::default()
            })
            .unwrap();
        for entry in &session_entries {
            assert_eq!(entry.review_status, "approved");
        }

        // Verify JSON files updated
        let retrieved_run = store.get_run(run.id).unwrap().unwrap();
        assert_eq!(retrieved_run.review.status, ReviewStatus::Approved);

        let retrieved_s1 = store.get_session(s1.id).unwrap().unwrap();
        assert_eq!(retrieved_s1.review.status, ReviewStatus::Approved);
    }

    #[test]
    fn test_approve_passing_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let project = "/home/user/project";

        // 38 pass, 2 fail
        let mut sessions: Vec<Session> = Vec::new();
        for i in 0..40 {
            let outcome = if i < 38 {
                SessionOutcome::Success
            } else {
                SessionOutcome::TestFailure
            };
            sessions.push(make_session(project, outcome));
        }

        let session_refs: Vec<&Session> = sessions.iter().collect();
        let run = make_run(project, RunType::RalphLoop, &session_refs);

        for s in &mut sessions {
            s.run_id = Some(run.id);
            store.save_session(s).unwrap();
        }
        store.save_run(&run).unwrap();

        let count = store.approve_passing_sessions(run.id, "graham").unwrap();
        assert_eq!(count, 38);

        // Verify: passing sessions approved, failing still pending
        let all = store
            .list_sessions(SessionFilter {
                run_id: Some(run.id),
                ..Default::default()
            })
            .unwrap();

        let approved_count = all.iter().filter(|e| e.review_status == "approved").count();
        let pending_count = all.iter().filter(|e| e.review_status == "pending").count();
        assert_eq!(approved_count, 38);
        assert_eq!(pending_count, 2);
    }

    #[test]
    fn test_skip_run() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let project = "/home/user/project";
        let mut s1 = make_session(project, SessionOutcome::Success);
        let run = make_run(project, RunType::Interactive, &[&s1]);
        s1.run_id = Some(run.id);

        store.save_session(&s1).unwrap();
        store.save_run(&run).unwrap();

        store.skip_run(run.id, "graham").unwrap();

        let run_entry = store.list_runs(RunFilter::default()).unwrap();
        assert_eq!(run_entry[0].review_status, "skipped");
    }

    #[test]
    fn test_approve_prompt_propagates_index_failure_keeps_disk_consistent() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let mut session = make_session("/home/user/project", SessionOutcome::Success);
        let prompt = make_prompt("/home/user/project", vec![session.id]);
        session.prompt_id = Some(prompt.id);
        store.save_session(&session).unwrap();
        store.save_prompt(&prompt).unwrap();

        // Make the session-status index write fail. The prompt write is
        // unaffected, so the failure lands on exactly the
        // `update_session_review_status_single` call inside approve_prompt.
        store.poison_session_update_for_test();

        // approve_prompt must surface the index failure instead of silently
        // swallowing it with `let _ =`.
        assert!(
            store.approve_prompt(prompt.id, "graham").is_err(),
            "index write failure must propagate out of approve_prompt"
        );

        // ...and the on-disk session file must NOT have been flipped to
        // Approved. Under the old `let _ =` the disk update right below the
        // swallowed index write ran anyway, leaving the SQLite index at
        // "pending" while the file said "approved" — a silent divergence.
        // Now both agree (still pending).
        let stored = store.get_session(session.id).unwrap().unwrap();
        assert_eq!(
            stored.review.status,
            ReviewStatus::Pending,
            "on-disk session must not diverge from the failed index update"
        );
    }

    #[test]
    fn test_flag_failing_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let project = "/home/user/project";
        let mut s1 = make_session(project, SessionOutcome::Success);
        let mut s2 = make_session(project, SessionOutcome::TestFailure);
        let mut s3 = make_session(project, SessionOutcome::BuildFailure);

        let run = make_run(project, RunType::RalphLoop, &[&s1, &s2, &s3]);
        s1.run_id = Some(run.id);
        s2.run_id = Some(run.id);
        s3.run_id = Some(run.id);

        store.save_session(&s1).unwrap();
        store.save_session(&s2).unwrap();
        store.save_session(&s3).unwrap();
        store.save_run(&run).unwrap();

        let count = store.flag_failing_sessions(run.id, "graham").unwrap();
        assert_eq!(count, 2);

        let all = store
            .list_sessions(SessionFilter {
                run_id: Some(run.id),
                ..Default::default()
            })
            .unwrap();

        let flagged = all
            .iter()
            .filter(|e| e.review_status == "changes_requested")
            .count();
        assert_eq!(flagged, 2);
    }

    // ── Rebuild index ────────────────────────────────────────

    #[test]
    fn test_rebuild_index() {
        let dir = tempfile::tempdir().unwrap();

        // First, write some data
        {
            let store = LocalStore::open(dir.path()).unwrap();
            let project = "/home/user/project";

            let mut s1 = make_session(project, SessionOutcome::Success);
            let mut s2 = make_session(project, SessionOutcome::TestFailure);
            let run = make_run(project, RunType::RalphLoop, &[&s1, &s2]);
            s1.run_id = Some(run.id);
            s2.run_id = Some(run.id);

            store.save_session(&s1).unwrap();
            store.save_session(&s2).unwrap();
            store.save_run(&run).unwrap();
        }

        // Open a fresh store and rebuild
        {
            let store = LocalStore::open(dir.path()).unwrap();
            let (sessions, runs) = store.rebuild_index().unwrap();
            assert_eq!(sessions, 2);
            assert_eq!(runs, 1);

            // Verify index is usable
            let all_runs = store.list_runs(RunFilter::default()).unwrap();
            assert_eq!(all_runs.len(), 1);
            let all_sessions = store.list_sessions(SessionFilter::default()).unwrap();
            assert_eq!(all_sessions.len(), 2);
        }
    }

    // ── Atomic writes ────────────────────────────────────────

    #[test]
    fn test_atomic_write_no_tmp_leftover() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let session = make_session("/home/user/project", SessionOutcome::Success);
        store.save_session(&session).unwrap();

        let ph = project_hash(&session.project_path);
        let tmp_path = store.layout().session_tmp_path(&ph, &session.id);
        assert!(!tmp_path.exists(), "tmp file should not remain after save");

        let final_path = store.layout().session_path(&ph, &session.id);
        assert!(final_path.exists(), "final JSON file should exist");
    }

    // ── Sort and limit ───────────────────────────────────────

    #[test]
    fn test_list_runs_with_sort_and_limit() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let project = "/home/user/project";
        for _ in 0..5 {
            let s = make_session(project, SessionOutcome::Success);
            let run = make_run(project, RunType::Interactive, &[&s]);
            store.save_session(&s).unwrap();
            store.save_run(&run).unwrap();
        }

        let filter = RunFilter {
            limit: Some(3),
            sort_by: Some(RunSortField::StartedAt),
            sort_order: Some(SortOrder::Desc),
            ..Default::default()
        };
        let results = store.list_runs(filter).unwrap();
        assert_eq!(results.len(), 3);
    }

    // ── Idempotent ingest ─────────────────────────────────────

    #[test]
    fn test_save_session_twice_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let session = make_session("/home/user/project", SessionOutcome::Success);
        store.save_session(&session).unwrap();
        store.save_session(&session).unwrap(); // second save

        let all = store.list_sessions(SessionFilter::default()).unwrap();
        assert_eq!(
            all.len(),
            1,
            "saving the same session twice must not create duplicates"
        );
        assert_eq!(all[0].id, session.id);
    }

    #[test]
    fn test_save_run_twice_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let s1 = make_session("/home/user/project", SessionOutcome::Success);
        let run = make_run("/home/user/project", RunType::Interactive, &[&s1]);

        store.save_session(&s1).unwrap();
        store.save_run(&run).unwrap();
        store.save_run(&run).unwrap(); // second save

        let all = store.list_runs(RunFilter::default()).unwrap();
        assert_eq!(
            all.len(),
            1,
            "saving the same run twice must not create duplicates"
        );
        assert_eq!(all[0].id, run.id);
    }

    // ── Re-ingest preserves review state (idempotency gate) ──

    fn make_prompt(project_path: &str, session_ids: Vec<Uuid>) -> Prompt {
        let mut p = Prompt::new("Fix the warnings".to_string(), project_path.to_string());
        p.id = Prompt::deterministic_id(&session_ids);
        p.session_ids = session_ids;
        p
    }

    #[test]
    fn test_reingest_preserves_prompt_review_state() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let session = make_session("/home/user/project", SessionOutcome::Success);
        store.save_session(&session).unwrap();

        let prompt = make_prompt("/home/user/project", vec![session.id]);
        store.save_prompt(&prompt).unwrap();
        store.approve_prompt(prompt.id, "graham").unwrap();

        // Simulate re-ingest: a freshly parsed prompt has the same deterministic
        // id but a default (Pending) review state.
        let fresh = make_prompt("/home/user/project", vec![session.id]);
        assert_eq!(fresh.id, prompt.id);
        assert_eq!(fresh.review.status, ReviewStatus::Pending);
        store.save_prompt(&fresh).unwrap();

        let stored = store.get_prompt(prompt.id).unwrap().unwrap();
        assert_eq!(
            stored.review.status,
            ReviewStatus::Approved,
            "re-ingest must never reset an approved prompt to pending"
        );
        assert_eq!(stored.review.assignee.as_deref(), Some("graham"));

        let entries = store.list_prompts(&PromptFilter::default()).unwrap();
        assert_eq!(entries.len(), 1, "re-ingest must not duplicate prompts");
        assert_eq!(
            entries[0].review_status, "approved",
            "index must keep approved status"
        );
    }

    #[test]
    fn test_reingest_preserves_session_and_run_review_state() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let project = "/home/user/project";
        let mut s1 = make_session(project, SessionOutcome::Success);
        let run = make_run(project, RunType::Interactive, &[&s1]);
        s1.run_id = Some(run.id);

        store.save_session(&s1).unwrap();
        store.save_run(&run).unwrap();
        store.approve_run(run.id, "graham").unwrap();

        // Re-ingest: same deterministic ids, default review states.
        store.save_session(&s1).unwrap();
        store.save_run(&run).unwrap();

        let stored_run = store.get_run(run.id).unwrap().unwrap();
        assert_eq!(stored_run.review.status, ReviewStatus::Approved);
        let stored_session = store.get_session(s1.id).unwrap().unwrap();
        assert_eq!(stored_session.review.status, ReviewStatus::Approved);

        let run_entries = store.list_runs(RunFilter::default()).unwrap();
        assert_eq!(run_entries[0].review_status, "approved");
        let session_entries = store.list_sessions(SessionFilter::default()).unwrap();
        assert_eq!(session_entries[0].review_status, "approved");
    }

    // ── Project hash ─────────────────────────────────────────

    #[test]
    fn test_project_hash_encoding() {
        assert_eq!(project_hash("/home/user/project"), "home-user-project");
        assert_eq!(
            project_hash("/Users/example/code/gurgeh"),
            "Users-example-code-gurgeh"
        );
    }

    // ── Pending MR updates queue (Approach B sub-step 5b) ───

    #[test]
    fn pending_mr_enqueue_then_list_returns_one_entry() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let id = store
            .enqueue_pending_mr_update("/repos/x", "feat/y", "gitlab", "body content")
            .unwrap();
        assert!(id > 0);

        let pending = store.list_pending_mr_updates("/repos/x").unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].branch, "feat/y");
        assert_eq!(pending[0].forge_backend, "gitlab");
        assert_eq!(pending[0].description, "body content");
        assert_eq!(pending[0].attempts, 0);
        assert_eq!(pending[0].status, "pending");
        assert!(pending[0].last_attempt_at.is_none());
        assert!(pending[0].last_error.is_none());
    }

    #[test]
    fn pending_mr_list_scopes_by_repo_root() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        store
            .enqueue_pending_mr_update("/repos/a", "feat/x", "github", "a body")
            .unwrap();
        store
            .enqueue_pending_mr_update("/repos/b", "feat/y", "gitlab", "b body")
            .unwrap();

        let a = store.list_pending_mr_updates("/repos/a").unwrap();
        let b = store.list_pending_mr_updates("/repos/b").unwrap();
        assert_eq!(a.len(), 1);
        assert_eq!(b.len(), 1);
        assert_eq!(a[0].forge_backend, "github");
        assert_eq!(b[0].forge_backend, "gitlab");
    }

    #[test]
    fn pending_mr_mark_succeeded_removes_from_pending_list() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let id = store
            .enqueue_pending_mr_update("/repos/x", "feat/y", "gitlab", "body")
            .unwrap();
        store.mark_pending_mr_succeeded(id).unwrap();

        let pending = store.list_pending_mr_updates("/repos/x").unwrap();
        assert!(
            pending.is_empty(),
            "succeeded entries must not appear in pending list"
        );
    }

    #[test]
    fn pending_mr_failed_attempt_increments_counter_and_records_error() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let id = store
            .enqueue_pending_mr_update("/repos/x", "feat/y", "gitlab", "body")
            .unwrap();
        store
            .mark_pending_mr_failed_attempt(id, "GitLab 503")
            .unwrap();
        store
            .mark_pending_mr_failed_attempt(id, "GitLab 504")
            .unwrap();

        let pending = store.list_pending_mr_updates("/repos/x").unwrap();
        assert_eq!(pending.len(), 1, "still pending");
        assert_eq!(pending[0].attempts, 2);
        assert_eq!(pending[0].last_error.as_deref(), Some("GitLab 504"));
        assert!(pending[0].last_attempt_at.is_some());
    }

    #[test]
    // Sync test: the sleep guarantees distinct created_at timestamps. The
    // disallowed-methods ban targets async code; the kit's clippy.toml
    // reason sanctions sync-context sleeps explicitly.
    #[allow(
        clippy::disallowed_methods,
        reason = "sync test; 2ms sleep guarantees distinct created_at timestamps"
    )]
    fn pending_mr_list_orders_chronologically_by_created_at() {
        let dir = tempfile::tempdir().unwrap();
        let store = LocalStore::open(dir.path()).unwrap();

        let id_first = store
            .enqueue_pending_mr_update("/repos/x", "feat/a", "gitlab", "first")
            .unwrap();
        // Sleep one millisecond to guarantee a different created_at timestamp.
        std::thread::sleep(std::time::Duration::from_millis(2));
        let id_second = store
            .enqueue_pending_mr_update("/repos/x", "feat/b", "gitlab", "second")
            .unwrap();

        let pending = store.list_pending_mr_updates("/repos/x").unwrap();
        assert_eq!(pending.len(), 2);
        assert_eq!(pending[0].id, id_first);
        assert_eq!(pending[1].id, id_second);
    }

    #[test]
    fn test_claude_project_dir_name_keeps_leading_hyphen() {
        // This MUST match Claude Code's actual on-disk encoding under
        // ~/.claude/projects/. Bug we hit before: project_hash strips the
        // leading hyphen, so the cwd-specific `gurgeh ingest` lookup
        // missed Claude Code's actual directory by exactly one character.
        assert_eq!(
            claude_project_dir_name("/Users/example/code/gurgeh"),
            "-Users-example-code-gurgeh"
        );
        assert_eq!(
            claude_project_dir_name("/Users/example/Downloads/gurgeh 4"),
            "-Users-example-Downloads-gurgeh-4"
        );
    }

    #[test]
    fn test_claude_project_dir_name_encodes_all_non_alphanumerics() {
        // Claude Code replaces EVERY non-alphanumeric character with `-`,
        // not just `/` and space. Empirical evidence:
        //   - CI canary (ubuntu, Claude Code 2.1.198):
        //     /home/runner/work/_temp/gurgeh-canary/project
        //       -> -home-runner-work--temp-gurgeh-canary-project
        //     (the old /-and-space-only encoder kept `_` and looked up a
        //     directory that doesn't exist -> `gurgeh ingest` silently
        //     found zero sessions)
        //   - local ~/.claude/projects: .../agentic/heirloom_src/vscode
        //       -> ...-agentic-heirloom-src-vscode
        assert_eq!(
            claude_project_dir_name("/home/runner/work/_temp/gurgeh-canary/project"),
            "-home-runner-work--temp-gurgeh-canary-project"
        );
        assert_eq!(
            claude_project_dir_name("/Users/example/proj"),
            "-Users-example-cunningham-proj"
        );
        assert_eq!(claude_project_dir_name("/srv/a_b.c d/e"), "-srv-a-b-c-d-e");
    }
}
