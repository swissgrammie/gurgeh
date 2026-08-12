//! Pre-push review orchestration: scope detection + storage queries +
//! MR description rendering.
//!
//! This module is the integration point between:
//!   * `gurgeh_reader::scope` — git-first scope detection (which Prompts
//!     are still uncommitted on the current branch).
//!   * `gurgeh_storage::LocalStore` — Prompt persistence.
//!   * `gurgeh_schema::ReviewCurrentResponse` — the API contract that
//!     `GET /api/review/current` returns.
//!
//! The function `build_review_current_response` is the single entry point
//! the server hits.

use std::collections::HashSet;

use chrono::Utc;
use uuid::Uuid;

use gurgeh_reader::scope::{
    self, collect_promoted_prompt_ids, current_branch, list_unpushed_commits,
    resolve_upstream_baseline,
};
use gurgeh_schema::{
    Prompt, ReviewCurrentResponse, ReviewFile, ReviewPrompt, ReviewScope, ReviewTask,
};
use gurgeh_storage::{LocalStore, PromptFilter};

/// Errors surfaced when building the review response. Mostly thin wrappers
/// around scope and storage errors plus a couple of contract-level cases.
#[derive(Debug, thiserror::Error)]
pub enum ReviewError {
    #[error("{0}")]
    Scope(#[from] scope::ScopeError),

    #[error("storage error: {0}")]
    Storage(#[from] gurgeh_storage::StorageError),

    #[error("{0}")]
    Other(String),
}

/// Build the full `ReviewCurrentResponse` for `repo_path`.
///
/// Algorithm (mirrors the design doc's "Scope detection" section verbatim):
///   1. Resolve the upstream baseline (`origin/main` by default, overridable
///      via `GURGEH_UPSTREAM_REF`).
///   2. Enumerate unpushed commits on the current branch.
///   3. Parse `Gurgeh-Prompt` trailers from those commits — that is the
///      set of "already-promoted" Prompts.
///   4. Query storage for all Prompts whose `project_path` matches this
///      repo, MINUS the promoted set.
///   5. Order the remainder chronologically and project to `ReviewPrompt`.
///   6. Render the MR description from the template.
///
/// # Edge cases (documented at the call site too)
///   * AM-05/AM-07 — manual changes in the working tree without any agent
///     context are NOT surfaced as `ReviewPrompt` entries today; the contract
///     has no `manual_files` field. The empty-state UI handles "no agent
///     work" correctly. A follow-up iteration may extend the contract.
///   * AM-06 — no Gurgeh data ingested for this repo → empty `prompts`
///     vec + empty MR description. The frontend renders the friendly empty
///     state.
///   * AM-09 — stale `origin/main` → `ReviewError::Scope(NoUpstreamBaseline)`
///     bubbles up; the server logs it and falls back to the placeholder so
///     the UI can render an error banner.
#[allow(
    clippy::cast_possible_truncation,
    reason = "counts bounded by real store sizes"
)]
pub fn build_review_current_response(
    repo_path: &str,
    store: &LocalStore,
) -> Result<ReviewCurrentResponse, ReviewError> {
    // 1. Upstream baseline + branch metadata.
    let (upstream_ref, baseline_sha) = resolve_upstream_baseline(repo_path)?;
    let branch = current_branch(repo_path);

    // 2. Unpushed commits.
    let unpushed = list_unpushed_commits(repo_path, &baseline_sha)?;

    // 3. Set of Prompt UUIDs already promoted to git commits on this branch.
    let promoted: HashSet<Uuid> = collect_promoted_prompt_ids(repo_path, &baseline_sha)?;

    // 4. Query storage for Prompts in this repo and subtract the promoted set.
    //
    // Note: `PromptFilter::project_path` matches Prompt.project_path
    // exactly. The author runs `gurgeh review` from the repo root, so
    // most Prompts will have `project_path == repo_path`. Prompts ingested
    // from a different cwd inside the same repo will be filtered later by
    // their stored `repo_root`.
    let filter = PromptFilter {
        project_path: Some(repo_path.to_string()),
        ..Default::default()
    };
    let entries = store.list_prompts(&filter)?;

    let mut review_prompts: Vec<ReviewPrompt> = Vec::new();
    for entry in entries {
        if promoted.contains(&entry.id) {
            continue;
        }
        let Some(prompt) = store.get_prompt(entry.id)? else {
            // Index references a missing on-disk prompt — skip rather than
            // surface a 500 to the UI.
            continue;
        };
        // The prompt has already been promoted in storage too: skip.
        if prompt.git_commit.is_some() && promoted.contains(&prompt.id) {
            continue;
        }
        review_prompts.push(project_prompt(&prompt));
    }

    // 6. Chronological order by started_at.
    review_prompts.sort_by_key(|p| p.started_at);

    // 7. Render the MR description (markdown). This is the body that goes
    //    BETWEEN the `<!-- gurgeh-start -->` markers when sub-step 5
    //    composes the full MR description; the markers themselves are NOT
    //    included here.
    let proposed_mr_description = if review_prompts.is_empty() {
        String::new()
    } else {
        render_mr_description(&review_prompts, Utc::now())
    };

    let scope_meta = ReviewScope {
        repo_root: repo_path.to_string(),
        current_branch: branch,
        upstream_ref,
        unpushed_commits: unpushed.len() as u32,
        generated_at: Utc::now(),
    };

    Ok(ReviewCurrentResponse {
        scope: scope_meta,
        prompts: review_prompts,
        proposed_mr_description,
    })
}

/// Project a stored `Prompt` to the slim `ReviewPrompt` shape that the UI
/// consumes.
///
/// `tasks[i].files` is computed by intersecting `task.snapshot_ids` with
/// `prompt.jj_snapshots` and unioning their `files`. The prompt-level
/// `files: Vec<ReviewFile>` is the union across tasks, with per-file line
/// counts taken from `prompt.files_changed` when available (it is the
/// authoritative source — populated by `gurgeh ingest`).
#[allow(
    clippy::excessive_nesting,
    clippy::cast_possible_truncation,
    reason = "sequential guard chain over prompt fields; counts bounded by real data"
)]
pub fn project_prompt(prompt: &Prompt) -> ReviewPrompt {
    let tasks: Vec<ReviewTask> = prompt
        .tasks
        .iter()
        .map(|t| {
            let snap_ids: HashSet<&str> = t
                .snapshot_ids
                .iter()
                .map(std::string::String::as_str)
                .collect();
            let mut files: HashSet<String> = HashSet::new();
            for snap in &prompt.jj_snapshots {
                if snap_ids.contains(snap.change_id.as_str()) {
                    for f in &snap.files {
                        files.insert(f.clone());
                    }
                }
            }
            let mut files: Vec<String> = files.into_iter().collect();
            files.sort();
            ReviewTask {
                id: t.id,
                name: t.name.clone(),
                status: t.status.clone(),
                started_at: t.started_at,
                completed_at: t.completed_at,
                snapshot_count: t.snapshot_ids.len() as u32,
                files,
            }
        })
        .collect();

    let files: Vec<ReviewFile> = prompt
        .files_changed
        .iter()
        .map(|fc| ReviewFile {
            path: fc.path.clone(),
            lines_added: fc.total_lines_added,
            lines_removed: fc.total_lines_removed,
            // Per the design doc: `rationale` is best-effort. Extracting
            // it from agent narrative is polish, not a wedge requirement.
            rationale: None,
        })
        .collect();

    ReviewPrompt {
        id: prompt.id,
        user_message: prompt.user_message.clone(),
        started_at: prompt.started_at,
        ended_at: prompt.ended_at,
        session_ids: prompt.session_ids.clone(),
        tasks,
        files,
    }
}

/// Render the MR description body from the design doc's template.
///
/// The result is the markdown that lives between `<!-- gurgeh-start -->`
/// and `<!-- gurgeh-end -->` markers. The markers themselves are added
/// by sub-step 5 (push flow integration) — not here.
///
/// Per the design doc, when there are multiple Prompts on one branch, each
/// gets its own section in chronological order, and the `Gurgeh-Prompt`
/// trailer carries the comma-joined list.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "render counters (i+1, prompts.len()) bounded by the prompt list"
)]
pub fn render_mr_description(
    prompts: &[ReviewPrompt],
    generated_at: chrono::DateTime<Utc>,
) -> String {
    // EGRESS CHOKE POINT (redaction design §2b): everything rendered here
    // reaches the forge — directly or later via the retry queue, which
    // persists this string verbatim. Redacting at render time covers both.
    gurgeh_reader::redaction::redact_for_egress(&render_mr_description_raw(prompts, generated_at))
        .text
}

// out.len()-2 truncation and i+1 counters are bounded by the rendered
// content and prompt list.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "render counters bounded by the prompt list and rendered content"
)]
fn render_mr_description_raw(
    prompts: &[ReviewPrompt],
    generated_at: chrono::DateTime<Utc>,
) -> String {
    use std::fmt::Write as _;

    let mut out = String::new();
    out.push_str("## Intent (Gurgeh)\n\n");

    if prompts.is_empty() {
        out.push_str("_No prompts in scope._\n");
        return out;
    }

    // Original prompt(s) — verbatim, blockquoted.
    out.push_str("**Original prompt(s):**\n");
    for p in prompts {
        for line in p.user_message.lines() {
            writeln!(&mut out, "> {line}").expect("writing to a String cannot fail");
        }
        out.push_str(">\n");
    }
    // Trim trailing blockquote separator.
    if out.ends_with(">\n") {
        out.truncate(out.len() - 2);
        out.push('\n');
    }
    out.push('\n');

    // One section per prompt with its tasks + files.
    for (i, p) in prompts.iter().enumerate() {
        if prompts.len() > 1 {
            writeln!(&mut out, "### Prompt {} of {}\n", i + 1, prompts.len())
                .expect("writing to a String cannot fail");
        }

        if !p.tasks.is_empty() {
            out.push_str("**Tasks completed:**\n");
            for t in &p.tasks {
                let mark = match t.status {
                    gurgeh_schema::TaskStatus::Completed => "x",
                    _ => " ",
                };
                let suffix = match t.status {
                    gurgeh_schema::TaskStatus::Completed => String::new(),
                    gurgeh_schema::TaskStatus::Failed => " (failed)".to_string(),
                    gurgeh_schema::TaskStatus::InProgress => " (in progress)".to_string(),
                    gurgeh_schema::TaskStatus::Pending => " (pending)".to_string(),
                    gurgeh_schema::TaskStatus::Unknown => " (unknown)".to_string(),
                };
                writeln!(&mut out, "- [{mark}] {}{suffix}", t.name)
                    .expect("writing to a String cannot fail");
            }
            out.push('\n');
        }

        if !p.files.is_empty() {
            let total_added: u32 = p.files.iter().map(|f| f.lines_added).sum();
            let total_removed: u32 = p.files.iter().map(|f| f.lines_removed).sum();
            writeln!(
                &mut out,
                "**Files changed:** {} files, {} lines added, {} lines removed",
                p.files.len(),
                total_added,
                total_removed
            )
            .expect("writing to a String cannot fail");
            for f in &p.files {
                match &f.rationale {
                    Some(r) => writeln!(&mut out, "- `{}` — {}", f.path, r)
                        .expect("writing to a String cannot fail"),
                    None => writeln!(&mut out, "- `{}`", f.path)
                        .expect("writing to a String cannot fail"),
                }
            }
            out.push('\n');
        }
    }

    // Trailers — comma-joined Prompt UUIDs, first session as a representative
    // session UUID. Per the design doc:
    //
    //   Gurgeh-Prompt: {prompt_uuid_1}, {prompt_uuid_2}
    //   Gurgeh-Session: {session_uuid}
    //   Gurgeh-Generated-At: {ISO 8601 timestamp}
    let prompt_ids = prompts
        .iter()
        .map(|p| p.id.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let session_id = prompts
        .iter()
        .flat_map(|p| p.session_ids.iter())
        .next()
        .map(std::string::ToString::to_string)
        .unwrap_or_default();

    writeln!(&mut out, "Gurgeh-Prompt: {prompt_ids}").expect("writing to a String cannot fail");
    writeln!(&mut out, "Gurgeh-Session: {session_id}").expect("writing to a String cannot fail");
    writeln!(
        &mut out,
        "Gurgeh-Generated-At: {}",
        generated_at.to_rfc3339()
    )
    .expect("writing to a String cannot fail");

    out
}

#[cfg(test)]
#[allow(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    reason = "test fixtures with known shapes — positional/counter assertion idiom (same shape as the tests/*.rs per-file allows, report §4.1 item 4)"
)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::path::Path;
    use std::process::Command;
    use tempfile::TempDir;

    use gurgeh_schema::{
        AggregateFileChange, ChangeType, JjChange, Prompt, PromptOutcome, PromptStats, PromptType,
        ReviewState, Task, TaskStatus,
    };
    use gurgeh_storage::LocalStore;

    // ─────────────────────────────────────────────────────────────
    // Test helpers (same temp-git-repo pattern as commit.rs).
    // ─────────────────────────────────────────────────────────────

    fn ts(secs: i64) -> chrono::DateTime<Utc> {
        chrono::Utc.timestamp_opt(secs, 0).unwrap()
    }

    fn run_git(repo: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(repo)
            .status()
            .expect("git must run");
        assert!(status.success(), "git {args:?} failed in {repo:?}");
    }

    /// Initialize a temp git repo with `origin/main` pointing at the
    /// initial commit (so `git merge-base` succeeds).
    fn init_git_repo_with_origin() -> TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path();
        run_git(path, &["init", "-q", "-b", "main"]);
        run_git(path, &["config", "user.email", "test@gurgeh.local"]);
        run_git(path, &["config", "user.name", "Gurgeh Test"]);
        run_git(path, &["config", "commit.gpgsign", "false"]);
        run_git(path, &["commit", "--allow-empty", "-q", "-m", "initial"]);
        let head = head_sha(path);
        run_git(path, &["update-ref", "refs/remotes/origin/main", &head]);
        dir
    }

    fn head_sha(repo: &Path) -> String {
        String::from_utf8_lossy(
            &Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(repo)
                .output()
                .expect("rev-parse")
                .stdout,
        )
        .trim()
        .to_string()
    }

    fn commit_with_message(repo: &Path, msg: &str) -> String {
        run_git(repo, &["commit", "--allow-empty", "-q", "-m", msg]);
        head_sha(repo)
    }

    /// Build a synthetic prompt with the given message, tasks, and snapshots.
    fn make_prompt(
        project_path: &str,
        user_message: &str,
        started_at: chrono::DateTime<Utc>,
    ) -> Prompt {
        Prompt {
            id: Uuid::new_v4(),
            schema_version: "2.0.0".to_string(),
            user_message: user_message.to_string(),
            prompt_type: PromptType::Interactive,
            project_path: project_path.to_string(),
            repo_root: Some(project_path.to_string()),
            repo_roots: vec![],
            branch: None,
            started_at,
            ended_at: started_at,
            duration_seconds: 0,
            session_ids: vec![Uuid::new_v4()],
            tasks: vec![],
            jj_snapshots: vec![],
            git_commit: None,
            stats: PromptStats::default(),
            outcome: PromptOutcome::Unknown,
            files_changed: vec![],
            unexplained_files: vec![],
            review: ReviewState::default(),
        }
    }

    fn task(name: &str, completed_secs: i64, snap_id: &str) -> Task {
        Task {
            id: Uuid::new_v4(),
            prompt_id: Uuid::new_v4(),
            name: name.to_string(),
            status: TaskStatus::Completed,
            started_at: Some(ts(completed_secs - 10)),
            completed_at: Some(ts(completed_secs)),
            snapshot_ids: vec![snap_id.to_string()],
        }
    }

    fn snap(change_id: &str, files: &[&str]) -> JjChange {
        JjChange {
            change_id: change_id.to_string(),
            commit_id: format!("commit-{change_id}"),
            description: String::new(),
            timestamp: ts(0),
            files: files.iter().map(std::string::ToString::to_string).collect(),
            lines_added: 1,
            lines_removed: 0,
            attributed_session_id: None,
            task_id: None,
            repo_root: None,
        }
    }

    fn file_change(path: &str, added: u32, removed: u32) -> AggregateFileChange {
        AggregateFileChange {
            path: path.to_string(),
            change_type: ChangeType::Modified,
            touch_count: 1,
            session_ids: vec![],
            total_lines_added: added,
            total_lines_removed: removed,
            discussed_in_conversation: None,
        }
    }

    /// Open an in-memory store rooted at a temp dir.
    fn make_store() -> (TempDir, LocalStore) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = LocalStore::open_with_memory_index(dir.path()).expect("open store");
        (dir, store)
    }

    // Tests own GURGEH_UPSTREAM_REF; serialize across this module.
    static ENV_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());

    // ─────────────────────────────────────────────────────────────
    // AM-09 — stale origin/main surfaces a clear error.
    // ─────────────────────────────────────────────────────────────

    #[test]
    fn am09_stale_origin_main_surfaces_clear_error() {
        let _g = ENV_MUTEX.lock().unwrap();
        std::env::remove_var(scope::UPSTREAM_REF_ENV);

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path();
        // Init repo without origin/main.
        run_git(path, &["init", "-q", "-b", "main"]);
        run_git(path, &["config", "user.email", "test@gurgeh.local"]);
        run_git(path, &["config", "user.name", "Gurgeh Test"]);
        run_git(path, &["config", "commit.gpgsign", "false"]);
        run_git(path, &["commit", "--allow-empty", "-q", "-m", "initial"]);

        let (_store_dir, store) = make_store();
        let err = build_review_current_response(path.to_str().unwrap(), &store)
            .expect_err("must fail without origin/main");
        match err {
            ReviewError::Scope(scope::ScopeError::NoUpstreamBaseline { hint, .. }) => {
                assert!(
                    hint.contains("git fetch origin"),
                    "hint must include `git fetch origin`, got: {hint}"
                );
            }
            other => panic!("wrong error variant: {other:?}"),
        }
    }

    // ─────────────────────────────────────────────────────────────
    // AM-06 — no Gurgeh data → empty response (friendly state).
    // ─────────────────────────────────────────────────────────────

    #[test]
    fn am06_empty_when_no_prompts_ingested() {
        let _g = ENV_MUTEX.lock().unwrap();
        std::env::remove_var(scope::UPSTREAM_REF_ENV);

        let dir = init_git_repo_with_origin();
        let (_sd, store) = make_store();

        let resp = build_review_current_response(dir.path().to_str().unwrap(), &store)
            .expect("scope must work without prompts");
        assert!(resp.prompts.is_empty());
        assert!(resp.proposed_mr_description.is_empty());
        assert_eq!(resp.scope.upstream_ref, "origin/main");
    }

    // ─────────────────────────────────────────────────────────────
    // AM-10 — fork remote / env override.
    // ─────────────────────────────────────────────────────────────

    #[test]
    fn am10_env_override_resolves_alternate_upstream() {
        let _g = ENV_MUTEX.lock().unwrap();

        // Build a repo whose only ref is upstream/main; origin/main absent.
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path();
        run_git(path, &["init", "-q", "-b", "main"]);
        run_git(path, &["config", "user.email", "test@gurgeh.local"]);
        run_git(path, &["config", "user.name", "Gurgeh Test"]);
        run_git(path, &["config", "commit.gpgsign", "false"]);
        run_git(path, &["commit", "--allow-empty", "-q", "-m", "initial"]);
        let head = head_sha(path);
        run_git(path, &["update-ref", "refs/remotes/upstream/main", &head]);

        std::env::set_var(scope::UPSTREAM_REF_ENV, "upstream/main");
        let (_sd, store) = make_store();
        let resp = build_review_current_response(path.to_str().unwrap(), &store)
            .expect("env override must work");
        assert_eq!(resp.scope.upstream_ref, "upstream/main");
        std::env::remove_var(scope::UPSTREAM_REF_ENV);
    }

    // ─────────────────────────────────────────────────────────────
    // AM-01 — single-prompt branch, no agent multi-task.
    // ─────────────────────────────────────────────────────────────

    #[test]
    fn am01_single_prompt_single_task_round_trip() {
        let _g = ENV_MUTEX.lock().unwrap();
        std::env::remove_var(scope::UPSTREAM_REF_ENV);

        let repo = init_git_repo_with_origin();
        let repo_path_buf = std::fs::canonicalize(repo.path()).unwrap();
        let repo_path = repo_path_buf.to_str().unwrap();

        let (_sd, store) = make_store();

        // Build a prompt with one task and one snapshot referenced by the task.
        let mut p = make_prompt(repo_path, "fix the login bug", ts(100));
        p.tasks = vec![task("patch login flow", 110, "snap-1")];
        p.jj_snapshots = vec![snap("snap-1", &["src/auth.rs"])];
        p.files_changed = vec![file_change("src/auth.rs", 12, 3)];
        store.save_prompt(&p).expect("save prompt");

        let resp = build_review_current_response(repo_path, &store).expect("response");
        assert_eq!(resp.prompts.len(), 1, "single uncommitted prompt expected");
        let rp = &resp.prompts[0];
        assert_eq!(rp.user_message, "fix the login bug");
        assert_eq!(rp.tasks.len(), 1);
        assert_eq!(rp.tasks[0].name, "patch login flow");
        assert_eq!(rp.tasks[0].files, vec!["src/auth.rs".to_string()]);
        assert_eq!(rp.tasks[0].snapshot_count, 1);
        assert_eq!(rp.files.len(), 1);
        assert_eq!(rp.files[0].lines_added, 12);
        assert_eq!(rp.files[0].lines_removed, 3);

        // MR description is non-empty and includes the prompt verbatim.
        assert!(resp.proposed_mr_description.contains("> fix the login bug"));
        assert!(resp.proposed_mr_description.contains("patch login flow"));
        assert!(resp.proposed_mr_description.contains("src/auth.rs"));
        assert!(resp.proposed_mr_description.contains("Gurgeh-Prompt:"));
        assert!(resp.proposed_mr_description.contains("Gurgeh-Session:"));
        assert!(resp
            .proposed_mr_description
            .contains("Gurgeh-Generated-At:"));
        // Sub-step 5 will wrap with markers; this layer must NOT include them.
        assert!(!resp
            .proposed_mr_description
            .contains("<!-- gurgeh-start -->"));
        assert!(!resp.proposed_mr_description.contains("<!-- gurgeh-end -->"));
    }

    // ─────────────────────────────────────────────────────────────
    // AM-02 — multi-prompt on one branch, chronological + grouped.
    // ─────────────────────────────────────────────────────────────

    #[test]
    fn am02_multi_prompt_branch_chronological_and_grouped() {
        let _g = ENV_MUTEX.lock().unwrap();
        std::env::remove_var(scope::UPSTREAM_REF_ENV);

        let repo = init_git_repo_with_origin();
        let repo_path_buf = std::fs::canonicalize(repo.path()).unwrap();
        let repo_path = repo_path_buf.to_str().unwrap();
        let (_sd, store) = make_store();

        // Save two prompts, intentionally inserted in reverse chronological
        // order to verify the response sorts by started_at.
        let mut p_late = make_prompt(repo_path, "add the metrics endpoint", ts(2000));
        p_late.tasks = vec![task("wire up metrics", 2010, "snap-late")];
        p_late.jj_snapshots = vec![snap("snap-late", &["src/metrics.rs"])];
        p_late.files_changed = vec![file_change("src/metrics.rs", 80, 0)];
        store.save_prompt(&p_late).expect("save late");

        let mut p_early = make_prompt(repo_path, "refactor token store", ts(1000));
        p_early.tasks = vec![task("split token module", 1010, "snap-early")];
        p_early.jj_snapshots = vec![snap("snap-early", &["src/token.rs"])];
        p_early.files_changed = vec![file_change("src/token.rs", 30, 12)];
        store.save_prompt(&p_early).expect("save early");

        let resp = build_review_current_response(repo_path, &store).expect("response");
        assert_eq!(resp.prompts.len(), 2);
        assert_eq!(resp.prompts[0].user_message, "refactor token store");
        assert_eq!(resp.prompts[1].user_message, "add the metrics endpoint");

        let mr = &resp.proposed_mr_description;
        // Both prompts surfaced in order in the description.
        let early_idx = mr.find("refactor token store").expect("early in mr");
        let late_idx = mr.find("add the metrics endpoint").expect("late in mr");
        assert!(early_idx < late_idx, "prompts must render chronologically");
        // Multi-prompt: section headings present.
        assert!(mr.contains("### Prompt 1 of 2"));
        assert!(mr.contains("### Prompt 2 of 2"));
        // Comma-joined trailer.
        assert!(
            mr.contains(", "),
            "multi-prompt trailer must be comma-joined"
        );
    }

    // ─────────────────────────────────────────────────────────────
    // AM-08 — rebased branch: trailers on new SHAs still detect promotion.
    // ─────────────────────────────────────────────────────────────

    #[test]
    fn am08_rebased_branch_promotion_set_correctly_filters() {
        let _g = ENV_MUTEX.lock().unwrap();
        std::env::remove_var(scope::UPSTREAM_REF_ENV);

        let repo = init_git_repo_with_origin();
        let repo_path_buf = std::fs::canonicalize(repo.path()).unwrap();
        let repo_path = repo_path_buf.to_str().unwrap();
        let (_sd, store) = make_store();

        // A prompt that has been promoted to a git commit on this branch.
        let mut promoted = make_prompt(repo_path, "ship feature X", ts(500));
        promoted.tasks = vec![task("write feature X", 510, "snap-x")];
        promoted.jj_snapshots = vec![snap("snap-x", &["src/x.rs"])];
        promoted.files_changed = vec![file_change("src/x.rs", 5, 1)];
        store.save_prompt(&promoted).expect("save promoted");

        // A prompt that has NOT been promoted — must surface in the response.
        let mut pending = make_prompt(repo_path, "add tests for X", ts(600));
        pending.tasks = vec![task("write tests", 610, "snap-tests")];
        pending.jj_snapshots = vec![snap("snap-tests", &["tests/x_test.rs"])];
        pending.files_changed = vec![file_change("tests/x_test.rs", 40, 0)];
        store.save_prompt(&pending).expect("save pending");

        // Promote `promoted` by making a real git commit whose message
        // carries the Gurgeh-Prompt trailer.
        let msg = format!(
            "feat: ship feature X\n\nGurgeh-Prompt: {}\nGurgeh-Session: {}\n",
            promoted.id, promoted.session_ids[0]
        );
        commit_with_message(repo.path(), &msg);

        // First call: sees only the pending prompt.
        let before = build_review_current_response(repo_path, &store).expect("before");
        assert_eq!(before.prompts.len(), 1);
        assert_eq!(before.prompts[0].user_message, "add tests for X");

        // Now amend the commit (changes the SHA — simulates a rebase), then
        // re-run; the trailer is still parsed off the new SHA.
        run_git(
            repo.path(),
            &["commit", "--amend", "--no-edit", "--allow-empty"],
        );

        let after = build_review_current_response(repo_path, &store).expect("after");
        assert_eq!(
            after.prompts.len(),
            1,
            "rebase must not surface promoted prompt again"
        );
        assert_eq!(after.prompts[0].user_message, "add tests for X");
    }

    // ─────────────────────────────────────────────────────────────
    // Multi-task prompt: per-task `files` lists are populated correctly.
    // ─────────────────────────────────────────────────────────────

    #[test]
    fn multi_task_prompt_per_task_files_match_snapshots() {
        let _g = ENV_MUTEX.lock().unwrap();
        std::env::remove_var(scope::UPSTREAM_REF_ENV);

        let repo = init_git_repo_with_origin();
        let repo_path_buf = std::fs::canonicalize(repo.path()).unwrap();
        let repo_path = repo_path_buf.to_str().unwrap();
        let (_sd, store) = make_store();

        let mut p = make_prompt(repo_path, "two tasks", ts(100));
        p.tasks = vec![
            task("task one", 110, "snap-a"),
            task("task two", 120, "snap-b"),
        ];
        p.jj_snapshots = vec![
            snap("snap-a", &["a.rs", "shared.rs"]),
            snap("snap-b", &["b.rs", "shared.rs"]),
        ];
        p.files_changed = vec![
            file_change("a.rs", 5, 0),
            file_change("b.rs", 7, 0),
            file_change("shared.rs", 2, 1),
        ];
        store.save_prompt(&p).expect("save");

        let resp = build_review_current_response(repo_path, &store).expect("resp");
        assert_eq!(resp.prompts.len(), 1);
        let rp = &resp.prompts[0];
        assert_eq!(rp.tasks.len(), 2);
        assert_eq!(
            rp.tasks[0].files,
            vec!["a.rs".to_string(), "shared.rs".to_string()]
        );
        assert_eq!(
            rp.tasks[1].files,
            vec!["b.rs".to_string(), "shared.rs".to_string()]
        );
        // Prompt-level files unioned, with line counts from files_changed.
        assert_eq!(rp.files.len(), 3);
    }

    // ─────────────────────────────────────────────────────────────
    // Prompts from a different repo are NOT surfaced (project_path filter).
    // ─────────────────────────────────────────────────────────────

    #[test]
    fn prompts_from_other_project_are_filtered_out() {
        let _g = ENV_MUTEX.lock().unwrap();
        std::env::remove_var(scope::UPSTREAM_REF_ENV);

        let repo = init_git_repo_with_origin();
        let repo_path_buf = std::fs::canonicalize(repo.path()).unwrap();
        let repo_path = repo_path_buf.to_str().unwrap();
        let (_sd, store) = make_store();

        let p_here = make_prompt(repo_path, "here", ts(100));
        store.save_prompt(&p_here).expect("save here");

        let p_other = make_prompt("/some/other/repo", "elsewhere", ts(200));
        store.save_prompt(&p_other).expect("save other");

        let resp = build_review_current_response(repo_path, &store).expect("resp");
        assert_eq!(resp.prompts.len(), 1);
        assert_eq!(resp.prompts[0].user_message, "here");
    }

    // ─────────────────────────────────────────────────────────────
    // render_mr_description — direct unit tests.
    // ─────────────────────────────────────────────────────────────

    // ── Egress guarantee (redaction design §5 test 2): NOTHING
    //    token-bearing leaves via the rendered description. ──

    #[test]
    fn render_mr_description_redacts_secrets_from_every_field() {
        let p = ReviewPrompt {
            id: Uuid::new_v4(),
            user_message:
                "fix auth — here's my log: curl -H \"Authorization: Bearer ghp_aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789\""
                    .to_string(),
            started_at: ts(0),
            ended_at: ts(0),
            session_ids: vec![Uuid::new_v4()],
            tasks: vec![gurgeh_schema::ReviewTask {
                id: Uuid::new_v4(),
                name: "rotate STRIPE_SECRET_KEY=sk_live_aBcDeFgHiJkLmNoPqRsT0123".to_string(),
                status: gurgeh_schema::TaskStatus::Completed,
                started_at: None,
                completed_at: None,
                snapshot_count: 0,
                files: vec![],
            }],
            files: vec![gurgeh_schema::ReviewFile {
                path: "src/auth.rs".to_string(),
                lines_added: 1,
                lines_removed: 0,
                rationale: Some(
                    "swapped the hardcoded key AKIAIOSFODNN7EXAMPLE for env lookup".to_string(),
                ),
            }],
        };

        let mr = render_mr_description(&[p], Utc::now());

        for secret in [
            "ghp_aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789",
            "sk_live_aBcDeFgHiJkLmNoPqRsT0123",
            "AKIAIOSFODNN7EXAMPLE",
        ] {
            assert!(
                !mr.contains(secret),
                "secret must not survive egress render: {mr}"
            );
        }
        assert!(
            mr.contains("[REDACTED:"),
            "redactions are visible, never silent: {mr}"
        );
        // The description still carries its intent content.
        assert!(mr.contains("fix auth"), "prompt text survives: {mr}");
        assert!(mr.contains("src/auth.rs"), "file paths survive: {mr}");
    }

    #[test]
    fn render_mr_description_empty_input() {
        let mr = render_mr_description(&[], Utc::now());
        assert!(mr.contains("No prompts in scope"));
    }

    #[test]
    fn render_mr_description_does_not_include_gurgeh_markers() {
        let p = ReviewPrompt {
            id: Uuid::new_v4(),
            user_message: "hi".to_string(),
            started_at: ts(0),
            ended_at: ts(0),
            session_ids: vec![Uuid::new_v4()],
            tasks: vec![],
            files: vec![],
        };
        let mr = render_mr_description(&[p], Utc::now());
        assert!(!mr.contains("<!-- gurgeh-start -->"));
        assert!(!mr.contains("<!-- gurgeh-end -->"));
    }

    #[test]
    fn render_mr_description_trailers_present() {
        let pid = Uuid::new_v4();
        let sid = Uuid::new_v4();
        let p = ReviewPrompt {
            id: pid,
            user_message: "hi".to_string(),
            started_at: ts(0),
            ended_at: ts(0),
            session_ids: vec![sid],
            tasks: vec![],
            files: vec![],
        };
        let mr = render_mr_description(&[p], Utc::now());
        assert!(mr.contains(&format!("Gurgeh-Prompt: {pid}")));
        assert!(mr.contains(&format!("Gurgeh-Session: {sid}")));
        assert!(mr.contains("Gurgeh-Generated-At:"));
    }
}
