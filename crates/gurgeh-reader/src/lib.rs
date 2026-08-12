//! Gurgeh reader: JSONL parser, jj integration, and run grouping.
//!
//! This crate reads Claude Code JSONL session transcripts and jj history,
//! assembles them into Sessions, and groups Sessions into Runs.

// rust-quality-kit enforcement allows (all with reasons, per the kit's
// anti-Goodhart lock):
// - expect_used: every expect() here is an invariant assertion with a
//   why-impossible message ("hardcoded regex is valid", "object literal") —
//   the exact idiom the kit sanctions (audit §3: compliant); unwrap_used
//   stays deny.
// - missing_errors_doc/missing_panics_doc: internal crate (publish=false);
//   every error path is a typed thiserror enum and panic paths are named in
//   the fn docs; the kit ships these as advisory warns and the audit
//   verified compliance.
#![allow(
    clippy::expect_used,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::multiple_crate_versions,
    reason = "internal crate: why-impossible expects (audit §3 compliant) and typed-error APIs; unwrap_used stays deny; supply-chain: remaining duplicates are semver-pinned host pairs — hashbrown 0.16.1 (indexmap 2.13 <- h2 <- hyper <- axum/reqwest) vs 0.17.1 (hashlink 0.12.1 <- rusqlite 0.40), getrandom 0.2.17 (ring) vs 0.4.2 (uuid/tempfile) — not dedupable without breaking pinned constraints; hashbrown 0.15.5 + foldhash 0.1.5 are wasm32-wasip2-target-only via getrandom's wasip2 dep chain; windows-sys/targets are windows-only lockfile entries; winnow/toml and hashbrown 0.14 were deduped via cargo update (rusqlite 0.40, toml 1.1)"
)]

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
