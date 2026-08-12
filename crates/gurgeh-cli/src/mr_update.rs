//! `gurgeh mr-update` — push the Gurgeh-rendered MR description into
//! the `GitLab` MR for the current branch.
//!
//! Sub-step 5a of Approach B in the design doc. This is the explicit-command
//! version (per Open Question 3 = explicit, not a hook). The author runs
//! `git push` first, then `gurgeh mr-update` to apply the curated intent
//! to the `GitLab` MR description.
//!
//! Composition:
//! - `gurgeh_reader::scope` — find Gurgeh-tagged commits on this branch
//! - `gurgeh_cli::review::render_mr_description` — produce the markdown body
//! - `gurgeh_cli::gitlab::GitlabClient` — fetch + patch the MR description
//!
//! No persistent queue yet (sub-step 5b). On failure, surfaces a clear error;
//! the user re-runs after fixing the issue.

const MARKER_START: &str =
    "<!-- gurgeh-start: do not edit between these markers; gurgeh will overwrite -->";
const MARKER_END: &str = "<!-- gurgeh-end -->";

/// Public re-exports of the marker strings for sibling modules
/// (`mr_init.rs`) that need to detect or insert them.
pub const MARKER_START_PUB: &str = MARKER_START;
pub const MARKER_END_PUB: &str = MARKER_END;

/// Splice a Gurgeh-rendered description block into an existing MR description,
/// preserving any author content outside the markers.
///
/// Behavior:
/// - If the existing description already contains both markers, replace the
///   content between them (keeps everything before / after intact).
/// - If the existing description is empty, return a fresh marker-bounded block.
/// - If the existing description has author content but NO markers, append the
///   marker-bounded block at the end with one blank line between.
/// - If the existing description has only the start marker (corrupted), this
///   helper returns Err so the caller can surface a clear "run gurgeh mr-init"
///   message to the user.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "find()-derived offsets and marker lengths are in-bounds by construction"
)]
pub fn splice_into_markers(existing: &str, gurgeh_block: &str) -> Result<String, MarkerError> {
    let existing_trimmed = existing.trim();

    if existing_trimmed.is_empty() {
        return Ok(format!(
            "{MARKER_START}\n\n{gurgeh_block}\n\n{MARKER_END}\n"
        ));
    }

    let has_start = existing.contains(MARKER_START);
    let has_end = existing.contains(MARKER_END);

    if has_start && !has_end {
        return Err(MarkerError::Corrupted);
    }
    if has_end && !has_start {
        return Err(MarkerError::Corrupted);
    }

    if has_start && has_end {
        // Replace the content between markers. Find positions explicitly so we
        // preserve author content exactly outside the markers.
        let start_idx = existing.find(MARKER_START).expect("checked above");
        let end_idx = existing.find(MARKER_END).expect("checked above");
        if end_idx < start_idx {
            return Err(MarkerError::Corrupted);
        }
        let before = &existing[..start_idx];
        let after = &existing[end_idx + MARKER_END.len()..];
        return Ok(format!(
            "{before}{MARKER_START}\n\n{gurgeh_block}\n\n{MARKER_END}{after}"
        ));
    }

    // No markers — append at the end with a blank line separator.
    let separator = if existing.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    };
    Ok(format!(
        "{existing}{separator}{MARKER_START}\n\n{gurgeh_block}\n\n{MARKER_END}\n"
    ))
}

/// Errors produced by [`splice_into_markers`].
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum MarkerError {
    /// The existing description has only one of the two markers; manual edit
    /// likely deleted the other. The caller should hint at `gurgeh mr-init`.
    #[error("Gurgeh markers are corrupted in the MR description (only one marker found, or end appears before start). Run `gurgeh mr-init` to re-insert markers, or fix the description manually.")]
    Corrupted,
}

/// Result of a single `gurgeh mr-update` invocation.
#[derive(Debug)]
pub enum MrUpdateOutcome {
    /// The MR/PR description was patched successfully. `forge` lets the CLI
    /// format the right label ("PR #N" for `GitHub`, "MR !N" for `GitLab`).
    Updated {
        id: u64,
        web_url: String,
        forge: crate::remote::RemoteBackend,
    },
    /// No MR/PR exists for the current branch yet. The user must create one
    /// in their forge (Gurgeh doesn't auto-create), then re-run.
    NoMrYet { branch: String },
    /// No Gurgeh-tagged commits on the current branch — there is nothing
    /// to surface in the MR description.
    NothingToUpdate,
}

impl MrUpdateOutcome {
    /// Render a forge-aware status line for the CLI.
    pub fn format_for_cli(&self) -> Vec<String> {
        use crate::remote::RemoteBackend;
        match self {
            MrUpdateOutcome::Updated { id, web_url, forge } => match forge {
                RemoteBackend::GitHub => vec![format!("Updated PR #{}", id), format!("  {}", web_url)],
                RemoteBackend::GitLab => vec![format!("Updated MR !{}", id), format!("  {}", web_url)],
            },
            MrUpdateOutcome::NoMrYet { branch } => vec![
                format!("No MR/PR exists for branch `{}` yet.", branch),
                "Create one in your forge (use `-o merge_request.create` on push for GitLab, or `gh pr create --fill` for GitHub),".to_string(),
                "then re-run `gurgeh mr-update` to populate the description.".to_string(),
            ],
            MrUpdateOutcome::NothingToUpdate => vec![
                "No Gurgeh-tagged commits on this branch.".to_string(),
                "Run `gurgeh commit --prompt <id> --per-task` first, then re-run `gurgeh mr-update`.".to_string(),
            ],
        }
    }
}

/// Errors that abort `run_mr_update`.
#[derive(Debug, thiserror::Error)]
pub enum MrUpdateError {
    #[error("scope detection failed: {0}")]
    Scope(#[from] gurgeh_reader::ScopeError),

    #[error("storage error: {0}")]
    Storage(String),

    #[error("forge API error: {0}")]
    Forge(#[from] crate::forge::ForgeError),

    #[error("MR description marker error: {0}")]
    Marker(#[from] MarkerError),

    #[error("Could not determine current branch (detached HEAD?). Check out a branch and re-run.")]
    DetachedHead,

    #[error("Gurgeh-Prompt {id} on a commit but no matching prompt in storage. Run `gurgeh ingest` to refresh.")]
    PromptNotInStore { id: uuid::Uuid },
}

/// Apply the Gurgeh-rendered MR description to the `GitLab` MR for the
/// current branch.
///
/// Workflow:
/// 1. Resolve the upstream baseline (`origin/main` by default) and find
///    Gurgeh-tagged commits between baseline and `HEAD`.
/// 2. Look up each prompt in the local store and assemble the rendered
///    markdown via `review::render_mr_description`.
/// 3. Locate the `GitLab` MR for the current branch. If it doesn't exist,
///    return `NoMrYet` (the caller surfaces a friendly message; sub-step 5b
///    will add a persistent queue so the update applies on the next run).
/// 4. Fetch the existing description, splice the Gurgeh block into
///    `<!-- gurgeh-start -->` / `<!-- gurgeh-end -->` markers
///    (preserving any author content outside), PATCH back.
/// 5. On `412 ETag mismatch`, the gitlab.rs client refetches and surfaces
///    the latest description. We splice into THAT and PATCH again with no
///    `If-Match` header to win the second round.
pub async fn run_mr_update(
    repo_path: &str,
    forge: &crate::forge::Forge,
    store: &gurgeh_storage::LocalStore,
) -> Result<MrUpdateOutcome, MrUpdateError> {
    use gurgeh_reader::scope;

    // 1. Find Gurgeh-tagged prompts on this branch.
    let (_upstream, baseline) = scope::resolve_upstream_baseline(repo_path)?;
    let prompt_ids = scope::collect_promoted_prompt_ids(repo_path, &baseline)?;

    if prompt_ids.is_empty() {
        return Ok(MrUpdateOutcome::NothingToUpdate);
    }

    // 2. Pull each prompt out of storage. Order chronologically by start.
    let mut prompts = Vec::with_capacity(prompt_ids.len());
    for id in &prompt_ids {
        match store.get_prompt(*id) {
            Ok(Some(p)) => prompts.push(p),
            Ok(None) => return Err(MrUpdateError::PromptNotInStore { id: *id }),
            Err(e) => return Err(MrUpdateError::Storage(e.to_string())),
        }
    }
    prompts.sort_by_key(|p| p.started_at);

    let review_prompts: Vec<gurgeh_schema::ReviewPrompt> =
        prompts.iter().map(crate::review::project_prompt).collect();
    let gurgeh_block = crate::review::render_mr_description(&review_prompts, chrono::Utc::now());

    // 3. Locate the MR / PR via the forge.
    let branch = scope::current_branch(repo_path).ok_or(MrUpdateError::DetachedHead)?;
    let mr = forge.locate_mr_by_branch(&branch).await?;
    let Some(mr) = mr else {
        // No MR yet — queue the description so a future `--retry` (after
        // the user creates the MR in their forge) picks it up. Skip if
        // a pending entry for this branch already exists.
        enqueue_if_absent(store, repo_path, &branch, forge.kind(), &gurgeh_block);
        return Ok(MrUpdateOutcome::NoMrYet { branch });
    };

    // 4. Fetch existing description, splice, patch.
    let existing = forge.fetch_description(mr.id).await?;
    let merged = splice_into_markers(&existing.body, &gurgeh_block)?;

    match forge
        .patch_description(mr.id, &merged, existing.etag.as_deref())
        .await
    {
        Ok(()) => Ok(MrUpdateOutcome::Updated {
            id: mr.id,
            web_url: mr.web_url,
            forge: forge.kind(),
        }),
        Err(crate::forge::ForgeError::ETagMismatch { latest_body }) => {
            // 5. Concurrent edit: refetch happened inside the forge client,
            //    splice into the latest body, patch again without If-Match.
            let merged_again = splice_into_markers(&latest_body, &gurgeh_block)?;
            forge.patch_description(mr.id, &merged_again, None).await?;
            Ok(MrUpdateOutcome::Updated {
                id: mr.id,
                web_url: mr.web_url,
                forge: forge.kind(),
            })
        }
        Err(crate::forge::ForgeError::Network(msg)) => {
            // Transient: queue for retry. Don't enqueue on Unauthorized,
            // NotFound, or Marker errors — those need user action.
            enqueue_if_absent(store, repo_path, &branch, forge.kind(), &gurgeh_block);
            Err(MrUpdateError::Forge(crate::forge::ForgeError::Network(msg)))
        }
        Err(e) => Err(MrUpdateError::Forge(e)),
    }
}

// ─────────────────────────────────────────────────────────────
// --status: format the pending queue for human reading
// ─────────────────────────────────────────────────────────────

/// Render the queue as a small text table. Empty input returns a single
/// friendly line so `gurgeh mr-update --status` always says something.
// succeeded += 1 counters and the guard chain over entries are bounded by
// the queue length.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::excessive_nesting,
    reason = "queue counters bounded by entries len; sequential guard chain over retry outcomes"
)]
pub fn format_pending_queue(entries: &[gurgeh_storage::PendingMrUpdate]) -> String {
    use std::fmt::Write as _;
    if entries.is_empty() {
        return "No pending MR/PR updates queued for this repo. ✓".to_string();
    }
    let mut out = String::new();
    writeln!(
        out,
        "{} pending MR/PR update{}:",
        entries.len(),
        if entries.len() == 1 { "" } else { "s" }
    )
    .expect("writing to a String cannot fail");
    out.push('\n');
    for e in entries {
        let label = match e.forge_backend.as_str() {
            "github" => "PR",
            _ => "MR",
        };
        writeln!(out, "  {label} on branch `{}`", e.branch)
            .expect("writing to a String cannot fail");
        writeln!(out, "    created at:  {}", e.created_at)
            .expect("writing to a String cannot fail");
        if let Some(ref t) = e.last_attempt_at {
            writeln!(out, "    last try:    {} (attempt #{})", t, e.attempts)
                .expect("writing to a String cannot fail");
        }
        if let Some(ref err) = e.last_error {
            // Truncate long errors to keep the table readable. Byte-slicing at
            // 117 panics on multibyte UTF-8 (audit §3.2 R3, forge error
            // strings); floor_char_boundary keeps the cut safe.
            let truncated = if err.len() > 120 {
                format!("{}...", &err[..err.floor_char_boundary(117)])
            } else {
                err.clone()
            };
            writeln!(out, "    last error:  {truncated}").expect("writing to a String cannot fail");
        }
        out.push('\n');
    }
    out.push_str("Run `gurgeh mr-update --retry` to retry these against the forge.\n");
    out
}

// ─────────────────────────────────────────────────────────────
// --retry: drain the queue
// ─────────────────────────────────────────────────────────────

#[derive(Debug)]
pub struct RetryReport {
    pub outcomes: Vec<RetryOutcome>,
}

#[derive(Debug)]
pub struct RetryOutcome {
    pub branch: String,
    pub result: RetryResult,
}

#[derive(Debug)]
pub enum RetryResult {
    Succeeded {
        id: u64,
        web_url: String,
        forge: crate::remote::RemoteBackend,
    },
    StillNoMr,
    Failed(String),
}

impl RetryReport {
    // Outcome counters are bounded by outcomes.len().
    #[allow(
        clippy::arithmetic_side_effects,
        reason = "outcome counters bounded by outcomes.len()"
    )]
    pub fn format_for_cli(&self) -> Vec<String> {
        let mut lines = Vec::new();
        if self.outcomes.is_empty() {
            lines.push("No pending MR/PR updates to retry. ✓".to_string());
            return lines;
        }
        let mut succeeded = 0;
        let mut still_no_mr = 0;
        let mut failed = 0;
        for o in &self.outcomes {
            match &o.result {
                RetryResult::Succeeded { id, web_url, forge } => {
                    let label = match forge {
                        crate::remote::RemoteBackend::GitHub => format!("PR #{id}"),
                        crate::remote::RemoteBackend::GitLab => format!("MR !{id}"),
                    };
                    lines.push(format!(
                        "✓ {} on branch `{}` → {}",
                        label, o.branch, web_url
                    ));
                    succeeded += 1;
                }
                RetryResult::StillNoMr => {
                    lines.push(format!(
                        "… branch `{}` still has no MR/PR. Create one in your forge and re-run.",
                        o.branch
                    ));
                    still_no_mr += 1;
                }
                RetryResult::Failed(err) => {
                    lines.push(format!("✗ branch `{}` failed: {}", o.branch, err));
                    failed += 1;
                }
            }
        }
        lines.push(format!(
            "\n{succeeded} succeeded, {still_no_mr} waiting for MR/PR creation, {failed} failed."
        ));
        lines
    }
}

/// Drain the pending MR-update queue for `repo_path` against `forge`.
///
/// For each pending entry whose branch is found on the forge, this fetches
/// the current description, splices the queued Gurgeh block in via
/// `splice_into_markers`, and `PATCHes` back. On success the row is removed
/// from the pending list. On failure the attempt count is incremented and
/// the row stays pending.
#[allow(
    clippy::excessive_nesting,
    reason = "sequential guard chain over queued entries and retry outcomes"
)]
pub async fn retry_pending(
    repo_path: &str,
    forge: &crate::forge::Forge,
    store: &gurgeh_storage::LocalStore,
) -> Result<RetryReport, MrUpdateError> {
    let pending = store
        .list_pending_mr_updates(repo_path)
        .map_err(|e| MrUpdateError::Storage(e.to_string()))?;

    let mut outcomes = Vec::with_capacity(pending.len());
    for entry in pending {
        // Only retry entries that match the forge we have configured. If
        // someone enqueued a `gitlab` row but we're now configured for
        // `github` (or vice versa), skip it — that's the user's mistake to
        // fix via `.gurgeh/config.toml`.
        if entry.forge_backend != forge.kind().as_str() {
            outcomes.push(RetryOutcome {
                branch: entry.branch.clone(),
                result: RetryResult::Failed(format!(
                    "queued for `{}` backend but this repo is now configured for `{}`",
                    entry.forge_backend,
                    forge.kind().as_str()
                )),
            });
            if let Err(err) =
                store.mark_pending_mr_failed_attempt(entry.id, "forge backend mismatch")
            {
                // Best-effort bookkeeping: must not mask the backend error.
                eprintln!("note: failed to record retry failure: {err}");
            }
            continue;
        }

        match retry_single_entry(&entry, forge).await {
            Ok(result) => {
                if matches!(result, RetryResult::Succeeded { .. }) {
                    if let Err(err) = store.mark_pending_mr_succeeded(entry.id) {
                        eprintln!("note: failed to record MR success: {err}");
                    }
                } else if matches!(result, RetryResult::StillNoMr) {
                    if let Err(err) =
                        store.mark_pending_mr_failed_attempt(entry.id, "still no MR for branch")
                    {
                        eprintln!("note: failed to record retry failure: {err}");
                    }
                }
                outcomes.push(RetryOutcome {
                    branch: entry.branch.clone(),
                    result,
                });
            }
            Err(e) => {
                let msg = e.to_string();
                if let Err(err) = store.mark_pending_mr_failed_attempt(entry.id, &msg) {
                    eprintln!("note: failed to record retry failure: {err}");
                }
                outcomes.push(RetryOutcome {
                    branch: entry.branch.clone(),
                    result: RetryResult::Failed(msg),
                });
            }
        }
    }

    Ok(RetryReport { outcomes })
}

async fn retry_single_entry(
    entry: &gurgeh_storage::PendingMrUpdate,
    forge: &crate::forge::Forge,
) -> Result<RetryResult, MrUpdateError> {
    let mr = forge.locate_mr_by_branch(&entry.branch).await?;
    let Some(mr) = mr else {
        return Ok(RetryResult::StillNoMr);
    };
    let existing = forge.fetch_description(mr.id).await?;
    let merged = splice_into_markers(&existing.body, &entry.description)?;
    forge
        .patch_description(mr.id, &merged, existing.etag.as_deref())
        .await?;
    Ok(RetryResult::Succeeded {
        id: mr.id,
        web_url: mr.web_url,
        forge: forge.kind(),
    })
}

/// Enqueue a pending MR update unless one already exists for this
/// (`repo_root`, branch) pair. Best-effort — errors are swallowed because
/// queue persistence is a convenience, not a correctness boundary.
fn enqueue_if_absent(
    store: &gurgeh_storage::LocalStore,
    repo_path: &str,
    branch: &str,
    forge: crate::remote::RemoteBackend,
    description: &str,
) {
    let Ok(existing) = store.list_pending_mr_updates(repo_path) else {
        return;
    };
    if existing.iter().any(|p| p.branch == branch) {
        return;
    }
    if let Err(err) =
        store.enqueue_pending_mr_update(repo_path, branch, forge.as_str(), description)
    {
        // Best-effort (fn doc): queue persistence is a convenience, not a
        // correctness boundary.
        eprintln!("note: could not enqueue pending MR update: {err}");
    }
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    reason = "test fixtures with known shapes — positional/counter assertion idiom (same shape as the tests/*.rs per-file allows, report §4.1 item 4)"
)]
mod tests {
    use super::*;

    fn block() -> &'static str {
        "## Intent (Gurgeh)\n\nbody here\n"
    }

    #[test]
    fn splice_into_empty_description_returns_marker_bounded_block() {
        let result = splice_into_markers("", block()).unwrap();
        assert!(result.contains(MARKER_START));
        assert!(result.contains(MARKER_END));
        assert!(result.contains("body here"));
    }

    #[test]
    fn splice_into_whitespace_only_description_treated_as_empty() {
        let result = splice_into_markers("   \n\n  ", block()).unwrap();
        assert!(result.contains(MARKER_START));
        assert!(result.contains("body here"));
    }

    #[test]
    fn splice_into_existing_with_markers_replaces_only_between_them() {
        let existing = format!(
            "Author intro paragraph.\n\n{MARKER_START}\n\nstale gurgeh content\n\n{MARKER_END}\n\nAuthor outro paragraph."
        );
        let result = splice_into_markers(&existing, block()).unwrap();
        // Author content preserved
        assert!(result.contains("Author intro paragraph."));
        assert!(result.contains("Author outro paragraph."));
        // New gurgeh content present
        assert!(result.contains("body here"));
        // Stale gurgeh content gone
        assert!(!result.contains("stale gurgeh content"));
        // Both markers still present, exactly once each
        assert_eq!(result.matches(MARKER_START).count(), 1);
        assert_eq!(result.matches(MARKER_END).count(), 1);
    }

    #[test]
    fn splice_appends_to_existing_description_without_markers() {
        let existing = "Authored description.\nWith two lines.";
        let result = splice_into_markers(existing, block()).unwrap();
        // Author content preserved at the start
        assert!(result.starts_with("Authored description.\nWith two lines."));
        // Markers + block appended after
        assert!(result.contains(MARKER_START));
        assert!(result.contains(MARKER_END));
        assert!(result.contains("body here"));
    }

    #[test]
    fn splice_with_only_start_marker_returns_corrupted_error() {
        let existing = format!("Author content.\n\n{MARKER_START}\n\nstale");
        let err = splice_into_markers(&existing, block()).unwrap_err();
        assert_eq!(err, MarkerError::Corrupted);
    }

    #[test]
    fn splice_with_only_end_marker_returns_corrupted_error() {
        let existing = format!("Author content.\n\nstale\n\n{MARKER_END}");
        let err = splice_into_markers(&existing, block()).unwrap_err();
        assert_eq!(err, MarkerError::Corrupted);
    }

    #[test]
    fn splice_with_end_before_start_returns_corrupted_error() {
        let existing = format!("{MARKER_END}\n\nbody\n\n{MARKER_START}");
        let err = splice_into_markers(&existing, block()).unwrap_err();
        assert_eq!(err, MarkerError::Corrupted);
    }

    #[test]
    fn splice_is_idempotent_on_repeated_calls() {
        // Running splice twice with the same gurgeh block produces the same result.
        let first = splice_into_markers("Author intro.", block()).unwrap();
        let second = splice_into_markers(&first, block()).unwrap();
        assert_eq!(first, second);
    }

    // ─────────── MrUpdateOutcome::format_for_cli ───────────

    #[test]
    fn outcome_format_updated_github_says_pr_hash() {
        let out = MrUpdateOutcome::Updated {
            id: 17,
            web_url: "https://github.com/h/c/pull/17".to_string(),
            forge: crate::remote::RemoteBackend::GitHub,
        };
        let lines = out.format_for_cli();
        assert_eq!(lines[0], "Updated PR #17");
        assert!(lines[1].contains("github.com"));
    }

    #[test]
    fn outcome_format_updated_gitlab_says_mr_bang() {
        let out = MrUpdateOutcome::Updated {
            id: 42,
            web_url: "https://gitlab.example/g/r/-/merge_requests/42".to_string(),
            forge: crate::remote::RemoteBackend::GitLab,
        };
        let lines = out.format_for_cli();
        assert_eq!(lines[0], "Updated MR !42");
        assert!(lines[1].contains("merge_requests/42"));
    }

    #[test]
    fn outcome_format_no_mr_yet_is_friendly() {
        let out = MrUpdateOutcome::NoMrYet {
            branch: "feat/x".to_string(),
        };
        let lines = out.format_for_cli();
        assert!(lines[0].contains("feat/x"));
        // Should mention both forges' creation paths in the helpful prose.
        let all = lines.join("\n");
        assert!(all.contains("merge_request.create"));
        assert!(all.contains("gh pr create"));
    }

    #[test]
    fn outcome_format_nothing_to_update_points_at_gurgeh_commit() {
        let out = MrUpdateOutcome::NothingToUpdate;
        let lines = out.format_for_cli();
        let all = lines.join("\n");
        assert!(all.contains("gurgeh commit"));
    }

    // ─────────────────────────────────────────────────────────────
    // run_mr_update orchestration tests (sub-step 5a)
    //
    // Composes scope.rs + storage + gitlab.rs. Tests use a temp git repo
    // (same pattern as review.rs / commit.rs) plus wiremock for the GitLab
    // side. The function under test is the testable orchestration; the CLI
    // entry point is a thin wrapper that constructs the client + store from
    // env / disk.
    // ─────────────────────────────────────────────────────────────

    use chrono::{TimeZone, Utc};
    use gurgeh_schema::{
        AggregateFileChange, ChangeType, JjChange, Prompt, PromptOutcome, PromptStats, PromptType,
        ReviewState, Task, TaskStatus,
    };
    use gurgeh_storage::LocalStore;
    use std::path::Path;
    use std::process::Command;
    use tempfile::TempDir;
    use uuid::Uuid;
    use wiremock::matchers::{method, path_regex, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use crate::gitlab::GitlabClient;

    // ─────────── git helpers (same shape as review.rs tests) ───────────

    fn run_git(repo: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(repo)
            .status()
            .expect("git must run");
        assert!(status.success(), "git {args:?} failed in {repo:?}");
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

    fn init_git_repo_with_branch(branch: &str) -> TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path();
        run_git(path, &["init", "-q", "-b", "main"]);
        run_git(path, &["config", "user.email", "test@gurgeh.local"]);
        run_git(path, &["config", "user.name", "Gurgeh Test"]);
        run_git(path, &["config", "commit.gpgsign", "false"]);
        run_git(path, &["commit", "--allow-empty", "-q", "-m", "initial"]);
        let head = head_sha(path);
        run_git(path, &["update-ref", "refs/remotes/origin/main", &head]);
        run_git(path, &["checkout", "-q", "-b", branch]);
        dir
    }

    fn commit_with_gurgeh_trailer(repo: &Path, summary: &str, prompt_id: Uuid) {
        let session_id = Uuid::new_v4();
        let msg =
            format!("{summary}\n\nGurgeh-Prompt: {prompt_id}\nGurgeh-Session: {session_id}\n");
        run_git(repo, &["commit", "--allow-empty", "-q", "-m", &msg]);
    }

    // ─────────── store helpers ───────────

    fn make_store() -> (TempDir, LocalStore) {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = LocalStore::open_with_memory_index(dir.path()).expect("open store");
        (dir, store)
    }

    fn make_prompt(project_path: &str, user_message: &str) -> Prompt {
        Prompt {
            id: Uuid::new_v4(),
            schema_version: "2.0.0".to_string(),
            user_message: user_message.to_string(),
            prompt_type: PromptType::Interactive,
            project_path: project_path.to_string(),
            repo_root: Some(project_path.to_string()),
            repo_roots: vec![],
            branch: None,
            started_at: Utc.timestamp_opt(1000, 0).unwrap(),
            ended_at: Utc.timestamp_opt(1100, 0).unwrap(),
            duration_seconds: 100,
            session_ids: vec![Uuid::new_v4()],
            tasks: vec![Task {
                id: Uuid::new_v4(),
                prompt_id: Uuid::new_v4(),
                name: "task one".to_string(),
                status: TaskStatus::Completed,
                started_at: Some(Utc.timestamp_opt(1000, 0).unwrap()),
                completed_at: Some(Utc.timestamp_opt(1100, 0).unwrap()),
                snapshot_ids: vec!["s1".to_string()],
            }],
            jj_snapshots: vec![JjChange {
                change_id: "s1".to_string(),
                commit_id: "commit-s1".to_string(),
                description: String::new(),
                timestamp: Utc.timestamp_opt(1100, 0).unwrap(),
                files: vec!["src/lib.rs".to_string()],
                lines_added: 1,
                lines_removed: 0,
                attributed_session_id: None,
                task_id: None,
                repo_root: None,
            }],
            git_commit: None,
            stats: PromptStats::default(),
            outcome: PromptOutcome::AllPassed,
            files_changed: vec![AggregateFileChange {
                path: "src/lib.rs".to_string(),
                change_type: ChangeType::Modified,
                touch_count: 1,
                session_ids: vec![],
                total_lines_added: 1,
                total_lines_removed: 0,
                discussed_in_conversation: None,
            }],
            unexplained_files: vec![],
            review: ReviewState::default(),
        }
    }

    fn make_gitlab_client(server: &MockServer) -> GitlabClient {
        GitlabClient::new(&server.uri(), "test-token-glpat".to_string(), 42).expect("client")
    }

    fn make_gitlab_forge(server: &MockServer) -> crate::forge::Forge {
        crate::forge::Forge::GitLab(make_gitlab_client(server))
    }

    // ─────────── tests ───────────

    #[tokio::test]
    async fn mr_update_with_no_gurgeh_commits_returns_nothing_to_update() {
        // Branch exists but has no commits with Gurgeh-Prompt trailers.
        let repo = init_git_repo_with_branch("feat/no-gurgeh");
        let (_store_dir, store) = make_store();
        let server = MockServer::start().await;
        let client = make_gitlab_forge(&server);

        let outcome = run_mr_update(repo.path().to_str().unwrap(), &client, &store)
            .await
            .expect("run_mr_update should succeed");

        assert!(
            matches!(outcome, MrUpdateOutcome::NothingToUpdate),
            "expected NothingToUpdate, got {outcome:?}"
        );
    }

    #[tokio::test]
    async fn mr_update_with_no_existing_mr_returns_no_mr_yet() {
        // Branch has a Gurgeh-tagged commit but GitLab returns empty MR list.
        let repo = init_git_repo_with_branch("feat/orphan-branch");
        let (_store_dir, store) = make_store();

        let prompt = make_prompt(repo.path().to_str().unwrap(), "implement thing");
        let prompt_id = prompt.id;
        store.save_prompt(&prompt).expect("save prompt");

        commit_with_gurgeh_trailer(repo.path(), "feat: thing", prompt_id);

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests$"))
            .and(query_param("source_branch", "feat/orphan-branch"))
            .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
            .mount(&server)
            .await;

        let client = make_gitlab_forge(&server);
        let outcome = run_mr_update(repo.path().to_str().unwrap(), &client, &store)
            .await
            .expect("run_mr_update should succeed");

        match outcome {
            MrUpdateOutcome::NoMrYet { branch } => {
                assert_eq!(branch, "feat/orphan-branch");
            }
            other => panic!("expected NoMrYet, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn mr_update_happy_path_patches_description_and_returns_iid() {
        let repo = init_git_repo_with_branch("feat/happy");
        let (_store_dir, store) = make_store();

        let prompt = make_prompt(repo.path().to_str().unwrap(), "implement happy path");
        let prompt_id = prompt.id;
        store.save_prompt(&prompt).expect("save prompt");

        commit_with_gurgeh_trailer(repo.path(), "feat: happy", prompt_id);

        let server = MockServer::start().await;

        // 1. locate_mr_by_branch returns one MR
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests$"))
            .and(query_param("source_branch", "feat/happy"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"[{"iid":7,"title":"Happy MR","state":"opened","source_branch":"feat/happy","target_branch":"main","web_url":"https://gitlab.example/foo/bar/-/merge_requests/7"}]"#,
            ))
            .mount(&server)
            .await;

        // 2. fetch_mr_description returns existing (empty) description
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests/7$"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("ETag", "etag-abc")
                    .set_body_string(r#"{"description":""}"#),
            )
            .mount(&server)
            .await;

        // 3. patch_mr_description responds 200 OK
        Mock::given(method("PUT"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests/7$"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(r#"{"description":"updated"}"#),
            )
            .mount(&server)
            .await;

        let client = make_gitlab_forge(&server);
        let outcome = run_mr_update(repo.path().to_str().unwrap(), &client, &store)
            .await
            .expect("run_mr_update should succeed");

        match outcome {
            MrUpdateOutcome::Updated { id, web_url, forge } => {
                assert_eq!(id, 7);
                assert!(web_url.contains("merge_requests/7"));
                assert_eq!(forge, crate::remote::RemoteBackend::GitLab);
            }
            other => panic!("expected Updated, got {other:?}"),
        }
    }

    // ─── Polish 5: format_pending_queue ──────────────────────

    #[test]
    fn format_pending_queue_empty_is_friendly() {
        let s = format_pending_queue(&[]);
        assert!(s.contains("No pending"));
        assert!(s.contains("✓"));
    }

    #[test]
    fn format_pending_queue_one_entry_shows_branch_and_label() {
        let e = gurgeh_storage::PendingMrUpdate {
            id: 1,
            repo_root: "/x".to_string(),
            branch: "feat/y".to_string(),
            forge_backend: "github".to_string(),
            description: "body".to_string(),
            created_at: "2026-05-11T10:00:00Z".to_string(),
            last_attempt_at: None,
            attempts: 0,
            last_error: None,
            status: "pending".to_string(),
        };
        let s = format_pending_queue(&[e]);
        assert!(s.contains("1 pending"));
        assert!(s.contains("PR on branch `feat/y`"));
        assert!(s.contains("--retry"));
    }

    #[test]
    fn format_pending_queue_with_failed_attempts_shows_count_and_truncated_error() {
        let e = gurgeh_storage::PendingMrUpdate {
            id: 1,
            repo_root: "/x".to_string(),
            branch: "feat/y".to_string(),
            forge_backend: "gitlab".to_string(),
            description: "body".to_string(),
            created_at: "2026-05-11T10:00:00Z".to_string(),
            last_attempt_at: Some("2026-05-11T11:00:00Z".to_string()),
            attempts: 3,
            last_error: Some("x".repeat(200)),
            status: "pending".to_string(),
        };
        let s = format_pending_queue(&[e]);
        assert!(s.contains("attempt #3"));
        assert!(s.contains("MR on branch `feat/y`"));
        // Truncated to 120 chars + "..." (so 123 max in the error line).
        let error_line = s.lines().find(|l| l.contains("last error:")).unwrap();
        assert!(error_line.contains("..."));
    }

    // ─────────────────────────────────────────────────────────────
    // Byte-slice panic fix (audit §3.2 R3)
    // ─────────────────────────────────────────────────────────────

    #[test]
    fn format_pending_queue_truncates_multibyte_error_without_panicking() {
        // The audit's suggested repro for the 117-byte cut: 101 Cyrillic
        // "Ж" (2 bytes each = 202 bytes) — byte 117 is mid-char.
        // `&err[..117]` panicked; floor_char_boundary must not.
        let long_err = "Ж".repeat(101);
        let e = gurgeh_storage::PendingMrUpdate {
            id: 1,
            repo_root: "/x".to_string(),
            branch: "feat/y".to_string(),
            forge_backend: "github".to_string(),
            description: "body".to_string(),
            created_at: "2026-05-11T10:00:00Z".to_string(),
            last_attempt_at: None,
            attempts: 1,
            last_error: Some(long_err.clone()),
            status: "pending".to_string(),
        };

        let s = format_pending_queue(&[e]);

        // No panic above; verify sensible truncation of the error line.
        let error_line = s.lines().find(|l| l.contains("last error:")).unwrap();
        assert!(error_line.contains("..."), "got: {error_line:?}");
        let body = error_line
            .trim_start_matches("    last error:  ")
            .trim_end_matches("...");
        assert!(body.len() <= 117, "body {} bytes", body.len());
        assert!(
            long_err.starts_with(body),
            "body must be a prefix of the original error"
        );
        assert!(
            long_err.is_char_boundary(body.len()),
            "cut must land on a char boundary of the original error"
        );
    }

    // ─── Polish 6: retry_pending ──────────────────────────────

    #[tokio::test]
    async fn retry_pending_empty_queue_returns_empty_report() {
        let repo = init_git_repo_with_branch("feat/no-queue");
        let (_dir, store) = make_store();
        let server = MockServer::start().await;
        let forge = make_gitlab_forge(&server);
        let report = retry_pending(repo.path().to_str().unwrap(), &forge, &store)
            .await
            .unwrap();
        assert!(report.outcomes.is_empty());
        let lines = report.format_for_cli();
        assert!(lines[0].contains("No pending"));
    }

    #[tokio::test]
    async fn retry_pending_drains_queue_on_success() {
        let repo = init_git_repo_with_branch("feat/will-succeed");
        let (_dir, store) = make_store();
        let repo_path = repo.path().to_str().unwrap();

        // Pre-enqueue a pending update as though a previous mr-update had
        // hit NoMrYet.
        store
            .enqueue_pending_mr_update(
                repo_path,
                "feat/will-succeed",
                "gitlab",
                "queued gurgeh block",
            )
            .unwrap();

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests$"))
            .and(query_param("source_branch", "feat/will-succeed"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"[{"iid":21,"title":"x","state":"opened","source_branch":"feat/will-succeed","target_branch":"main","web_url":"https://gitlab.example/-/merge_requests/21"}]"#,
            ))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests/21$"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"description":""}"#))
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests/21$"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"description":"ok"}"#))
            .mount(&server)
            .await;

        let forge = make_gitlab_forge(&server);
        let report = retry_pending(repo_path, &forge, &store).await.unwrap();
        assert_eq!(report.outcomes.len(), 1);
        match &report.outcomes[0].result {
            RetryResult::Succeeded { id, .. } => assert_eq!(*id, 21),
            other => panic!("expected Succeeded, got {other:?}"),
        }
        // Queue is now empty.
        let pending = store.list_pending_mr_updates(repo_path).unwrap();
        assert!(pending.is_empty());
    }

    #[tokio::test]
    async fn retry_pending_still_no_mr_increments_attempts_keeps_pending() {
        let repo = init_git_repo_with_branch("feat/still-no-mr");
        let (_dir, store) = make_store();
        let repo_path = repo.path().to_str().unwrap();

        store
            .enqueue_pending_mr_update(repo_path, "feat/still-no-mr", "gitlab", "body")
            .unwrap();

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests$"))
            .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
            .mount(&server)
            .await;

        let forge = make_gitlab_forge(&server);
        let report = retry_pending(repo_path, &forge, &store).await.unwrap();
        assert!(matches!(report.outcomes[0].result, RetryResult::StillNoMr));

        // Entry still pending, attempt count incremented.
        let pending = store.list_pending_mr_updates(repo_path).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].attempts, 1);
        assert!(pending[0].last_error.is_some());
    }

    #[tokio::test]
    async fn retry_pending_backend_mismatch_fails_loudly() {
        let repo = init_git_repo_with_branch("feat/wrong-backend");
        let (_dir, store) = make_store();
        let repo_path = repo.path().to_str().unwrap();

        // Queued for github but we're going to retry with a gitlab forge.
        store
            .enqueue_pending_mr_update(repo_path, "feat/wrong-backend", "github", "body")
            .unwrap();

        let server = MockServer::start().await;
        let forge = make_gitlab_forge(&server);
        let report = retry_pending(repo_path, &forge, &store).await.unwrap();
        match &report.outcomes[0].result {
            RetryResult::Failed(msg) => {
                assert!(msg.contains("backend"));
            }
            other => panic!("expected Failed(backend), got {other:?}"),
        }
    }

    // ─── Polish 4: auto-enqueue on failure ──────────────────

    #[tokio::test]
    async fn mr_update_no_mr_enqueues_pending_for_retry() {
        let repo = init_git_repo_with_branch("feat/enqueue-test");
        let (_store_dir, store) = make_store();

        let prompt = make_prompt(repo.path().to_str().unwrap(), "implement thing");
        let prompt_id = prompt.id;
        store.save_prompt(&prompt).expect("save");
        commit_with_gurgeh_trailer(repo.path(), "feat: thing", prompt_id);

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests$"))
            .and(query_param("source_branch", "feat/enqueue-test"))
            .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
            .mount(&server)
            .await;

        let forge = make_gitlab_forge(&server);
        let outcome = run_mr_update(repo.path().to_str().unwrap(), &forge, &store)
            .await
            .unwrap();
        assert!(matches!(outcome, MrUpdateOutcome::NoMrYet { .. }));

        let pending = store
            .list_pending_mr_updates(repo.path().to_str().unwrap())
            .unwrap();
        assert_eq!(pending.len(), 1, "NoMrYet must enqueue for later --retry");
        assert_eq!(pending[0].branch, "feat/enqueue-test");
        assert_eq!(pending[0].forge_backend, "gitlab");
    }

    #[tokio::test]
    async fn mr_update_no_mr_twice_does_not_create_duplicate_pending_entries() {
        // Running `gurgeh mr-update` twice on a branch with no MR yet
        // should leave exactly one pending entry, not two.
        let repo = init_git_repo_with_branch("feat/dedupe-test");
        let (_store_dir, store) = make_store();

        let prompt = make_prompt(repo.path().to_str().unwrap(), "thing");
        let prompt_id = prompt.id;
        store.save_prompt(&prompt).unwrap();
        commit_with_gurgeh_trailer(repo.path(), "feat: thing", prompt_id);

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests$"))
            .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
            .mount(&server)
            .await;

        let forge = make_gitlab_forge(&server);
        let _ = run_mr_update(repo.path().to_str().unwrap(), &forge, &store)
            .await
            .unwrap();
        let _ = run_mr_update(repo.path().to_str().unwrap(), &forge, &store)
            .await
            .unwrap();

        let pending = store
            .list_pending_mr_updates(repo.path().to_str().unwrap())
            .unwrap();
        assert_eq!(pending.len(), 1, "dedupe must skip second enqueue");
    }

    #[tokio::test]
    async fn mr_update_marker_corrupted_does_not_enqueue() {
        // Marker errors require user action (run `gurgeh mr-init`),
        // so they MUST NOT enqueue — that would create false positives in
        // --status and trigger pointless retries.
        let repo = init_git_repo_with_branch("feat/no-enqueue-on-corrupt");
        let (_store_dir, store) = make_store();

        let prompt = make_prompt(repo.path().to_str().unwrap(), "thing");
        let prompt_id = prompt.id;
        store.save_prompt(&prompt).unwrap();
        commit_with_gurgeh_trailer(repo.path(), "feat: thing", prompt_id);

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests$"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"[{"iid":4,"title":"x","state":"opened","source_branch":"feat/no-enqueue-on-corrupt","target_branch":"main","web_url":"https://gitlab.example/-/merge_requests/4"}]"#,
            ))
            .mount(&server)
            .await;
        let corrupted = format!("intro\n\n{}\n\nstale (no end marker)", super::MARKER_START);
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests/4$"))
            .respond_with(ResponseTemplate::new(200).set_body_string(format!(
                r#"{{"description":"{}"}}"#,
                corrupted.replace('\n', "\\n").replace('"', "\\\"")
            )))
            .mount(&server)
            .await;

        let forge = make_gitlab_forge(&server);
        let result = run_mr_update(repo.path().to_str().unwrap(), &forge, &store).await;
        assert!(matches!(
            result,
            Err(MrUpdateError::Marker(MarkerError::Corrupted))
        ));

        let pending = store
            .list_pending_mr_updates(repo.path().to_str().unwrap())
            .unwrap();
        assert!(
            pending.is_empty(),
            "Marker errors must NOT enqueue (user action required)"
        );
    }

    #[tokio::test]
    async fn mr_update_returns_marker_corrupted_when_remote_has_only_start_marker() {
        let repo = init_git_repo_with_branch("feat/corrupt");
        let (_store_dir, store) = make_store();

        let prompt = make_prompt(repo.path().to_str().unwrap(), "test corrupt markers");
        let prompt_id = prompt.id;
        store.save_prompt(&prompt).expect("save prompt");

        commit_with_gurgeh_trailer(repo.path(), "feat: corrupt", prompt_id);

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests$"))
            .and(query_param("source_branch", "feat/corrupt"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"[{"iid":9,"title":"X","state":"opened","source_branch":"feat/corrupt","target_branch":"main","web_url":"https://gitlab.example/x/9"}]"#,
            ))
            .mount(&server)
            .await;

        // Existing description has only the START marker (corrupted).
        let corrupted = format!(
            "Author intro.\n\n{}\n\nstale gurgeh content with no end marker",
            super::MARKER_START
        );
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests/9$"))
            .respond_with(ResponseTemplate::new(200).set_body_string(format!(
                r#"{{"description":"{}"}}"#,
                corrupted.replace('\n', "\\n").replace('"', "\\\"")
            )))
            .mount(&server)
            .await;

        let client = make_gitlab_forge(&server);
        let result = run_mr_update(repo.path().to_str().unwrap(), &client, &store).await;

        match result {
            Err(MrUpdateError::Marker(MarkerError::Corrupted)) => {} // expected
            other => panic!("expected Marker(Corrupted), got {other:?}"),
        }
    }
}
