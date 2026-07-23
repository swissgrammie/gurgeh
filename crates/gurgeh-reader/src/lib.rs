//! Gurgeh reader: JSONL parser, jj integration, and run grouping.
//!
//! This crate reads Claude Code JSONL session transcripts and jj history,
//! assembles them into Sessions, and groups Sessions into Runs.

pub mod error;
pub mod event_capture;
pub mod git;
pub mod hook_events;
pub mod jj;
pub mod jsonl;
pub mod prompts;
pub mod redaction;
pub mod runs;
pub mod scope;
pub mod tasks;
pub mod unexplained;
pub mod workspace;

// Re-exports for convenience
pub use error::{ReaderError, Result};
pub use git::{
    build_commit_message, build_per_task_commit_message, is_git_available, parse_gurgeh_trailers,
};
pub use hook_events::{merge_hook_events, read_spool, HookEvent, MergeReport, SpoolRead};
pub use jj::{
    aggregate_multi_root_diff, aggregate_run_diff, attribute_team_changes, extract_session_changes,
    group_changes_by_root, is_jj_available, jj_status, merge_jj_into_sessions, per_commit_diffs,
    per_commit_diffs_multi_root, CommitDiff, JjStatus,
};
pub use jsonl::{
    check_specs_for_files, extract_spec_references, parse_jsonl_file, parse_jsonl_reader,
    read_sessions_index,
};
pub use prompts::group_sessions_into_prompts;
pub use runs::group_sessions_into_runs;
pub use scope::{
    collect_promoted_prompt_ids, current_branch, list_unpushed_commits, repo_root,
    resolve_upstream_baseline, upstream_ref_from_env, ScopeError, DEFAULT_UPSTREAM_REF,
    UPSTREAM_REF_ENV,
};
pub use unexplained::unexplained_files_for;

pub use tasks::{
    correlate_snapshots_to_tasks, detect_task_file_overlaps, extract_tasks,
    order_tasks_chronologically, FileOverlap,
};
pub use workspace::{discover_repo_roots, repo_display_name};
