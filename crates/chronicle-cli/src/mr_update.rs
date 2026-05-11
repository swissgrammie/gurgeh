//! `chronicle mr-update` — push the Chronicle-rendered MR description into
//! the GitLab MR for the current branch.
//!
//! Sub-step 5a of Approach B in the design doc. This is the explicit-command
//! version (per Open Question 3 = explicit, not a hook). The author runs
//! `git push` first, then `chronicle mr-update` to apply the curated intent
//! to the GitLab MR description.
//!
//! Composition:
//! - `chronicle_reader::scope` — find Chronicle-tagged commits on this branch
//! - `chronicle_cli::review::render_mr_description` — produce the markdown body
//! - `chronicle_cli::gitlab::GitlabClient` — fetch + patch the MR description
//!
//! No persistent queue yet (sub-step 5b). On failure, surfaces a clear error;
//! the user re-runs after fixing the issue.

const MARKER_START: &str = "<!-- chronicle-start: do not edit between these markers; chronicle will overwrite -->";
const MARKER_END: &str = "<!-- chronicle-end -->";

/// Splice a Chronicle-rendered description block into an existing MR description,
/// preserving any author content outside the markers.
///
/// Behavior:
/// - If the existing description already contains both markers, replace the
///   content between them (keeps everything before / after intact).
/// - If the existing description is empty, return a fresh marker-bounded block.
/// - If the existing description has author content but NO markers, append the
///   marker-bounded block at the end with one blank line between.
/// - If the existing description has only the start marker (corrupted), this
///   helper returns Err so the caller can surface a clear "run chronicle mr-init"
///   message to the user.
pub fn splice_into_markers(
    existing: &str,
    chronicle_block: &str,
) -> Result<String, MarkerError> {
    let existing_trimmed = existing.trim();

    if existing_trimmed.is_empty() {
        return Ok(format!(
            "{}\n\n{}\n\n{}\n",
            MARKER_START, chronicle_block, MARKER_END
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
            "{}{}\n\n{}\n\n{}{}",
            before, MARKER_START, chronicle_block, MARKER_END, after
        ));
    }

    // No markers — append at the end with a blank line separator.
    let separator = if existing.ends_with('\n') { "\n" } else { "\n\n" };
    Ok(format!(
        "{}{}{}\n\n{}\n\n{}\n",
        existing, separator, MARKER_START, chronicle_block, MARKER_END
    ))
}

/// Errors produced by [`splice_into_markers`].
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum MarkerError {
    /// The existing description has only one of the two markers; manual edit
    /// likely deleted the other. The caller should hint at `chronicle mr-init`.
    #[error("Chronicle markers are corrupted in the MR description (only one marker found, or end appears before start). Run `chronicle mr-init` to re-insert markers, or fix the description manually.")]
    Corrupted,
}

/// Result of a single `chronicle mr-update` invocation.
#[derive(Debug)]
pub enum MrUpdateOutcome {
    /// The MR description was patched successfully.
    Updated { iid: u64, web_url: String },
    /// No MR exists for the current branch yet. The user must create the MR
    /// in GitLab manually (Chronicle doesn't auto-create), then re-run.
    NoMrYet { branch: String },
    /// No Chronicle-tagged commits on the current branch — there is nothing
    /// to surface in the MR description.
    NothingToUpdate,
}

/// Errors that abort `run_mr_update`.
#[derive(Debug, thiserror::Error)]
pub enum MrUpdateError {
    #[error("scope detection failed: {0}")]
    Scope(#[from] chronicle_reader::ScopeError),

    #[error("storage error: {0}")]
    Storage(String),

    #[error("forge API error: {0}")]
    Forge(#[from] crate::forge::ForgeError),

    #[error("MR description marker error: {0}")]
    Marker(#[from] MarkerError),

    #[error(
        "Could not determine current branch (detached HEAD?). Check out a branch and re-run."
    )]
    DetachedHead,

    #[error("Chronicle-Prompt {id} on a commit but no matching prompt in storage. Run `chronicle ingest` to refresh.")]
    PromptNotInStore { id: uuid::Uuid },
}

/// Apply the Chronicle-rendered MR description to the GitLab MR for the
/// current branch.
///
/// Workflow:
/// 1. Resolve the upstream baseline (`origin/main` by default) and find
///    Chronicle-tagged commits between baseline and `HEAD`.
/// 2. Look up each prompt in the local store and assemble the rendered
///    markdown via `review::render_mr_description`.
/// 3. Locate the GitLab MR for the current branch. If it doesn't exist,
///    return `NoMrYet` (the caller surfaces a friendly message; sub-step 5b
///    will add a persistent queue so the update applies on the next run).
/// 4. Fetch the existing description, splice the Chronicle block into
///    `<!-- chronicle-start -->` / `<!-- chronicle-end -->` markers
///    (preserving any author content outside), PATCH back.
/// 5. On `412 ETag mismatch`, the gitlab.rs client refetches and surfaces
///    the latest description. We splice into THAT and PATCH again with no
///    `If-Match` header to win the second round.
pub async fn run_mr_update(
    repo_path: &str,
    forge: &crate::forge::Forge,
    store: &chronicle_storage::LocalStore,
) -> Result<MrUpdateOutcome, MrUpdateError> {
    use chronicle_reader::scope;

    // 1. Find Chronicle-tagged prompts on this branch.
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

    let review_prompts: Vec<chronicle_schema::ReviewPrompt> = prompts
        .iter()
        .map(crate::review::project_prompt)
        .collect();
    let chronicle_block =
        crate::review::render_mr_description(&review_prompts, chrono::Utc::now());

    // 3. Locate the MR / PR via the forge.
    let branch = scope::current_branch(repo_path).ok_or(MrUpdateError::DetachedHead)?;
    let mr = forge.locate_mr_by_branch(&branch).await?;
    let mr = match mr {
        Some(mr) => mr,
        None => return Ok(MrUpdateOutcome::NoMrYet { branch }),
    };

    // 4. Fetch existing description, splice, patch.
    let existing = forge.fetch_description(mr.id).await?;
    let merged = splice_into_markers(&existing.body, &chronicle_block)?;

    match forge
        .patch_description(mr.id, &merged, existing.etag.as_deref())
        .await
    {
        Ok(()) => Ok(MrUpdateOutcome::Updated {
            iid: mr.id,
            web_url: mr.web_url,
        }),
        Err(crate::forge::ForgeError::ETagMismatch { latest_body }) => {
            // 5. Concurrent edit: refetch happened inside the forge client,
            //    splice into the latest body, patch again without If-Match.
            let merged_again = splice_into_markers(&latest_body, &chronicle_block)?;
            forge.patch_description(mr.id, &merged_again, None).await?;
            Ok(MrUpdateOutcome::Updated {
                iid: mr.id,
                web_url: mr.web_url,
            })
        }
        Err(e) => Err(MrUpdateError::Forge(e)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block() -> &'static str {
        "## Intent (Chronicle)\n\nbody here\n"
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
            "Author intro paragraph.\n\n{}\n\nstale chronicle content\n\n{}\n\nAuthor outro paragraph.",
            MARKER_START, MARKER_END
        );
        let result = splice_into_markers(&existing, block()).unwrap();
        // Author content preserved
        assert!(result.contains("Author intro paragraph."));
        assert!(result.contains("Author outro paragraph."));
        // New chronicle content present
        assert!(result.contains("body here"));
        // Stale chronicle content gone
        assert!(!result.contains("stale chronicle content"));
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
        let existing = format!("Author content.\n\n{}\n\nstale", MARKER_START);
        let err = splice_into_markers(&existing, block()).unwrap_err();
        assert_eq!(err, MarkerError::Corrupted);
    }

    #[test]
    fn splice_with_only_end_marker_returns_corrupted_error() {
        let existing = format!("Author content.\n\nstale\n\n{}", MARKER_END);
        let err = splice_into_markers(&existing, block()).unwrap_err();
        assert_eq!(err, MarkerError::Corrupted);
    }

    #[test]
    fn splice_with_end_before_start_returns_corrupted_error() {
        let existing = format!("{}\n\nbody\n\n{}", MARKER_END, MARKER_START);
        let err = splice_into_markers(&existing, block()).unwrap_err();
        assert_eq!(err, MarkerError::Corrupted);
    }

    #[test]
    fn splice_is_idempotent_on_repeated_calls() {
        // Running splice twice with the same chronicle block produces the same result.
        let first = splice_into_markers("Author intro.", block()).unwrap();
        let second = splice_into_markers(&first, block()).unwrap();
        assert_eq!(first, second);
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

    use std::path::Path;
    use std::process::Command;
    use chrono::{TimeZone, Utc};
    use chronicle_schema::{
        AggregateFileChange, ChangeType, JjChange, Prompt, PromptOutcome, PromptStats,
        PromptType, ReviewState, Task, TaskStatus,
    };
    use chronicle_storage::LocalStore;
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
        assert!(status.success(), "git {:?} failed in {:?}", args, repo);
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
        run_git(path, &["config", "user.email", "test@chronicle.local"]);
        run_git(path, &["config", "user.name", "Chronicle Test"]);
        run_git(path, &["config", "commit.gpgsign", "false"]);
        run_git(path, &["commit", "--allow-empty", "-q", "-m", "initial"]);
        let head = head_sha(path);
        run_git(path, &["update-ref", "refs/remotes/origin/main", &head]);
        run_git(path, &["checkout", "-q", "-b", branch]);
        dir
    }

    fn commit_with_chronicle_trailer(repo: &Path, summary: &str, prompt_id: Uuid) {
        let session_id = Uuid::new_v4();
        let msg = format!(
            "{}\n\nChronicle-Prompt: {}\nChronicle-Session: {}\n",
            summary, prompt_id, session_id
        );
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
        GitlabClient::new(server.uri(), "test-token-glpat".to_string(), 42).expect("client")
    }

    fn make_gitlab_forge(server: &MockServer) -> crate::forge::Forge {
        crate::forge::Forge::GitLab(make_gitlab_client(server))
    }

    // ─────────── tests ───────────

    #[tokio::test]
    async fn mr_update_with_no_chronicle_commits_returns_nothing_to_update() {
        // Branch exists but has no commits with Chronicle-Prompt trailers.
        let repo = init_git_repo_with_branch("feat/no-chronicle");
        let (_store_dir, store) = make_store();
        let server = MockServer::start().await;
        let client = make_gitlab_forge(&server);

        let outcome = run_mr_update(repo.path().to_str().unwrap(), &client, &store)
            .await
            .expect("run_mr_update should succeed");

        assert!(
            matches!(outcome, MrUpdateOutcome::NothingToUpdate),
            "expected NothingToUpdate, got {:?}",
            outcome
        );
    }

    #[tokio::test]
    async fn mr_update_with_no_existing_mr_returns_no_mr_yet() {
        // Branch has a Chronicle-tagged commit but GitLab returns empty MR list.
        let repo = init_git_repo_with_branch("feat/orphan-branch");
        let (_store_dir, store) = make_store();

        let prompt = make_prompt(repo.path().to_str().unwrap(), "implement thing");
        let prompt_id = prompt.id;
        store.save_prompt(&prompt).expect("save prompt");

        commit_with_chronicle_trailer(repo.path(), "feat: thing", prompt_id);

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
            other => panic!("expected NoMrYet, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn mr_update_happy_path_patches_description_and_returns_iid() {
        let repo = init_git_repo_with_branch("feat/happy");
        let (_store_dir, store) = make_store();

        let prompt = make_prompt(repo.path().to_str().unwrap(), "implement happy path");
        let prompt_id = prompt.id;
        store.save_prompt(&prompt).expect("save prompt");

        commit_with_chronicle_trailer(repo.path(), "feat: happy", prompt_id);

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
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"description":"updated"}"#))
            .mount(&server)
            .await;

        let client = make_gitlab_forge(&server);
        let outcome = run_mr_update(repo.path().to_str().unwrap(), &client, &store)
            .await
            .expect("run_mr_update should succeed");

        match outcome {
            MrUpdateOutcome::Updated { iid, web_url } => {
                assert_eq!(iid, 7);
                assert!(web_url.contains("merge_requests/7"));
            }
            other => panic!("expected Updated, got {:?}", other),
        }
    }

    #[tokio::test]
    async fn mr_update_returns_marker_corrupted_when_remote_has_only_start_marker() {
        let repo = init_git_repo_with_branch("feat/corrupt");
        let (_store_dir, store) = make_store();

        let prompt = make_prompt(repo.path().to_str().unwrap(), "test corrupt markers");
        let prompt_id = prompt.id;
        store.save_prompt(&prompt).expect("save prompt");

        commit_with_chronicle_trailer(repo.path(), "feat: corrupt", prompt_id);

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
            "Author intro.\n\n{}\n\nstale chronicle content with no end marker",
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
            other => panic!("expected Marker(Corrupted), got {:?}", other),
        }
    }
}
