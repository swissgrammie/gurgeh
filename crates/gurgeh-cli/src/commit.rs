use std::collections::{BTreeSet, HashMap};
use std::process::Command;

use chrono::Utc;
use uuid::Uuid;

use gurgeh_schema::{GitCommitRef, JjChange, Prompt, TaskStatus};

use crate::open_store;

/// First 69 bytes of a user/LLM commit message, cut at a char boundary, with
/// "..." appended (the 72-byte commit-message summary). Byte-slicing at 69
/// panics on multibyte UTF-8 — e.g. 35 Cyrillic chars + "abc" is 73 bytes
/// with byte 69 mid-char (audit §3.2 R1). `floor_char_boundary` keeps the
/// cut safe.
fn truncate_commit_summary(msg: &str) -> String {
    let end = msg.floor_char_boundary(69);
    format!("{}...", &msg[..end])
}

/// Where the repo stands right now — appended to every git failure so the
/// user sees the state they're debugging, not just the failing command
/// (Decision #20: problem + cause + fix).
fn git_context(repo_path: &str) -> String {
    let branch = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(repo_path)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map_or_else(
            || "(unknown)".to_string(),
            |o| String::from_utf8_lossy(&o.stdout).trim().to_string(),
        );
    let status = Command::new("git")
        .args(["status", "--porcelain"])
        .current_dir(repo_path)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim_end().to_string())
        .unwrap_or_default();
    let changes = if status.is_empty() {
        "working tree clean".to_string()
    } else {
        // Cap the listing — a 500-file tree shouldn't bury the error.
        let mut lines: Vec<&str> = status.lines().take(10).collect();
        let total = status.lines().count();
        if total > lines.len() {
            lines.push("…");
        }
        format!("{} pending change(s):\n  {}", total, lines.join("\n  "))
    };
    format!("repo state: branch {branch}, {changes}")
}

/// Run a git command, turning any failure into an error that names the
/// step, surfaces git's own stderr, and describes the repo state.
fn run_git_checked(
    args: &[&str],
    repo_path: &str,
    what: &str,
) -> Result<std::process::Output, Box<dyn std::error::Error>> {
    let output = Command::new("git")
        .args(args)
        .current_dir(repo_path)
        .output()?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        return Err(format!(
            "{what} failed (git {}).\nstderr: {}\n{}{}",
            args.join(" "),
            stderr.trim(),
            if stdout.trim().is_empty() {
                String::new()
            } else {
                format!("stdout: {}\n", stdout.trim())
            },
            git_context(repo_path)
        )
        .into());
    }
    Ok(output)
}

/// Resolve the single git repo a prompt can be committed in.
///
/// Phase-1 scope (ITW-64): actions are single-repo. A prompt whose changes
/// span several repos refuses with the repo names — never `git add -A` in
/// the wrong root. A workspace prompt whose changes all landed in ONE clone
/// commits there, even though the session cwd (the workspace dir) isn't a
/// repo.
fn resolve_commit_repo(prompt: &gurgeh_schema::Prompt) -> Result<String, String> {
    if prompt.repo_roots.len() > 1 {
        let names: Vec<&str> = prompt
            .repo_roots
            .iter()
            .map(|r| gurgeh_reader::repo_display_name(r))
            .collect();
        return Err(format!(
            "this prompt changed {} repos ({}) — gurgeh commit is single-repo for now. \
             Commit each repo separately (git/jj inside the repo); per-repo `gurgeh commit` \
             is planned.",
            names.len(),
            names.join(", ")
        ));
    }

    let base = prompt
        .repo_root
        .clone()
        .unwrap_or_else(|| prompt.project_path.clone());
    if gurgeh_reader::is_git_available(&base) {
        return Ok(base);
    }
    // Workspace session, exactly one repo touched: unambiguous.
    if let [only] = prompt.repo_roots.as_slice() {
        if gurgeh_reader::is_git_available(only) {
            return Ok(only.clone());
        }
    }
    Err(format!(
        "git is not available or {base} is not inside a git repository"
    ))
}

pub fn cmd_commit(
    prompt_id_str: &str,
    per_task: bool,
    custom_message: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. Parse the prompt UUID
    let prompt_id = Uuid::parse_str(prompt_id_str)
        .map_err(|e| format!("Invalid UUID {prompt_id_str:?}: {e}"))?;

    // 2. Open the store, load the prompt
    let store = open_store()?;
    let mut prompt = store
        .get_prompt(prompt_id)?
        .ok_or_else(|| format!("Prompt not found: {prompt_id_str}"))?;

    // 3+4. Resolve the one repo this prompt can be committed in (multi-repo
    // prompts refuse with the repo names — ITW-64 guard rails).
    let repo_path = resolve_commit_repo(&prompt)?;

    // 5. Branch: per-task commits or single prompt commit
    if per_task {
        let commits = perform_per_task_commits(&prompt, &repo_path)?;
        if commits.is_empty() {
            return Err("No per-task commits were created (no tasks had associated files). Run without --per-task.".into());
        }
        let last = commits.last().expect("non-empty by check above").clone();
        let last_sha = last.sha.clone();
        let count = commits.len();
        prompt.git_commit = Some(last);
        store.save_prompt(&prompt)?;
        println!("Created {count} per-task commits.");
        println!("Latest: {last_sha}");
        println!("Prompt {prompt_id} linked to the most recent commit.");
        return Ok(());
    }

    // 6. Single-commit path (default).
    let tasks: Vec<(String, bool)> = prompt
        .tasks
        .iter()
        .map(|t| (t.name.clone(), t.status == TaskStatus::Completed))
        .collect();

    let summary = if let Some(msg) = custom_message {
        msg.to_string()
    } else {
        let msg = &prompt.user_message;
        if msg.len() > 72 {
            truncate_commit_summary(msg)
        } else {
            msg.clone()
        }
    };

    let first_session_id = prompt
        .session_ids
        .first()
        .map(std::string::ToString::to_string)
        .unwrap_or_default();

    let commit_message = gurgeh_reader::build_commit_message(
        &summary,
        &tasks,
        &prompt.id.to_string(),
        &first_session_id,
    );

    // 7. Create the git commit
    run_git_checked(
        &["add", "-A"],
        &repo_path,
        "staging the working tree (git add -A)",
    )?;

    run_git_checked(
        &["commit", "--allow-empty", "-m", &commit_message],
        &repo_path,
        "creating the commit",
    )?;

    // Get the commit SHA
    let sha_output = run_git_checked(
        &["rev-parse", "HEAD"],
        &repo_path,
        "reading the new commit SHA",
    )?;

    let sha = String::from_utf8_lossy(&sha_output.stdout)
        .trim()
        .to_string();

    // 8. Update the prompt's git_commit field in storage
    prompt.git_commit = Some(GitCommitRef {
        sha: sha.clone(),
        message: commit_message,
        created_at: Utc::now(),
    });

    store.save_prompt(&prompt)?;

    // 9. Print success message
    println!("Committed: {sha}");
    println!("Prompt {prompt_id} linked to git commit.");

    Ok(())
}

/// Promote jj snapshots into N git commits, one per Task in the Prompt.
///
/// This is the implementation of `gurgeh commit --per-task`. Tasks are
/// ordered chronologically by `Task.completed_at`. Each commit's message
/// uses [`gurgeh_reader::build_per_task_commit_message`] with a
/// `Gurgeh-Task` trailer identifying the task.
///
/// Files are staged per-task (only the files associated with that task's
/// snapshots), giving a git history that mirrors the agent's task progression.
///
/// Per the engineering review (AM-04), this function returns an error if any
/// two tasks claim the same file: silent last-write-wins behavior would
/// corrupt the per-task git history. The caller (or the user) decides how to
/// resolve overlap (typically: re-run without `--per-task`).
#[allow(
    clippy::excessive_nesting,
    reason = "sequential guard chain over tasks and git steps"
)]
pub fn perform_per_task_commits(
    prompt: &Prompt,
    repo_path: &str,
) -> Result<Vec<GitCommitRef>, Box<dyn std::error::Error>> {
    if prompt.tasks.is_empty() {
        return Err("Prompt has no tasks; cannot use --per-task. Run without --per-task.".into());
    }

    // Fail-with-error on overlapping files (AM-04 decision in eng review).
    let overlaps = gurgeh_reader::detect_task_file_overlaps(&prompt.tasks, &prompt.jj_snapshots);
    if !overlaps.is_empty() {
        let lines: Vec<String> = overlaps
            .iter()
            .map(|o| format!("  - {} claimed by {} tasks", o.path, o.task_ids.len()))
            .collect();
        return Err(format!(
            "Cannot use --per-task: the following file(s) are claimed by multiple tasks:\n{}\n\nRe-run `gurgeh commit` without --per-task, or have the agent split the work so tasks do not share files.",
            lines.join("\n")
        )
        .into());
    }

    // Index snapshots by change_id for file lookup.
    let snap_by_id: HashMap<&str, &JjChange> = prompt
        .jj_snapshots
        .iter()
        .map(|s| (s.change_id.as_str(), s))
        .collect();

    // Sort tasks chronologically; the helper preserves input order on ties.
    let ordered = gurgeh_reader::order_tasks_chronologically(&prompt.tasks);

    let prompt_id = prompt.id.to_string();
    let first_session_id = prompt
        .session_ids
        .first()
        .map(std::string::ToString::to_string)
        .unwrap_or_default();

    let mut commits = Vec::new();
    for task in ordered {
        // Union of files across this task's snapshots; deterministic ordering for
        // stable test assertions and a stable staged-file order.
        let mut files: BTreeSet<String> = BTreeSet::new();
        for snap_id in &task.snapshot_ids {
            if let Some(snap) = snap_by_id.get(snap_id.as_str()) {
                for f in &snap.files {
                    files.insert(f.clone());
                }
            }
        }
        if files.is_empty() {
            // Task with no associated files; skip rather than create an empty commit.
            continue;
        }

        // Reset the index so we can stage exactly this task's files.
        // --mixed leaves the working tree alone; only the index is reset.
        run_git_checked(
            &["reset", "-q", "--mixed", "HEAD"],
            repo_path,
            "preparing per-task staging",
        )?;

        // Stage only this task's files. `git add -- <paths>` stages adds,
        // modifications, and deletions for the listed paths.
        let files_vec: Vec<String> = files.iter().cloned().collect();
        let mut add_args: Vec<&str> = vec!["add", "--"];
        for f in &files_vec {
            add_args.push(f.as_str());
        }
        run_git_checked(
            &add_args,
            repo_path,
            &format!("staging files for task {}", task.name),
        )?;

        // Per-task commit message with Gurgeh-Task trailer.
        let message = gurgeh_reader::build_per_task_commit_message(
            &task.name,
            &task.id.to_string(),
            &prompt_id,
            &first_session_id,
        );

        // Commit. --allow-empty handles the case where the staged files are
        // already at their HEAD state (e.g., a task that "completed" but didn't
        // actually modify the file).
        run_git_checked(
            &["commit", "--allow-empty", "-m", &message],
            repo_path,
            &format!("creating the commit for task {}", task.name),
        )?;

        // Capture the SHA.
        let sha_output = run_git_checked(
            &["rev-parse", "HEAD"],
            repo_path,
            "reading the per-task commit SHA",
        )?;
        let sha = String::from_utf8_lossy(&sha_output.stdout)
            .trim()
            .to_string();

        commits.push(GitCommitRef {
            sha,
            message,
            created_at: Utc::now(),
        });
    }

    if commits.is_empty() {
        return Err(
            "No per-task commits were created (every task had empty snapshot_ids). Run without --per-task.".into(),
        );
    }

    Ok(commits)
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
    use gurgeh_schema::{
        AggregateFileChange, JjChange, Prompt, PromptOutcome, PromptStats, PromptType, ReviewState,
        Task, TaskStatus,
    };
    use std::fs;
    use std::path::Path;
    use tempfile::TempDir;

    // ─────────────────────────────────────────────────────────────
    // Fixtures
    // ─────────────────────────────────────────────────────────────

    fn ts(secs: i64) -> chrono::DateTime<chrono::Utc> {
        chrono::Utc.timestamp_opt(secs, 0).unwrap()
    }

    fn init_git_repo() -> TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path();

        run_git(path, &["init", "-q"]);
        run_git(path, &["config", "user.email", "test@gurgeh.local"]);
        run_git(path, &["config", "user.name", "Gurgeh Test"]);
        run_git(path, &["config", "commit.gpgsign", "false"]);
        // Initial commit so HEAD exists and per-task commits have a parent.
        run_git(path, &["commit", "--allow-empty", "-q", "-m", "initial"]);

        dir
    }

    fn run_git(repo: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(repo)
            .status()
            .expect("git command should run");
        assert!(status.success(), "git {args:?} failed in {repo:?}");
    }

    fn write_file(repo: &Path, name: &str, contents: &str) {
        fs::write(repo.join(name), contents).expect("write file");
    }

    // ─────────────────────────────────────────────────────────────
    // Error bar (Decision #20): git failures carry stderr + repo state
    // ─────────────────────────────────────────────────────────────

    #[cfg(unix)]
    #[test]
    fn per_task_git_failure_includes_stderr_and_repo_state() {
        use std::os::unix::fs::PermissionsExt;

        let repo = init_git_repo();
        write_file(repo.path(), "a.txt", "task file");
        let mut prompt = make_prompt(repo.path().to_str().unwrap());
        prompt.tasks = vec![task("task-a", 1000, "s1")];
        prompt.jj_snapshots = vec![snap("s1", &["a.txt"])];

        // Make .git read-only: index writes fail, so `git reset`/`git add`
        // fail with a real stderr — the error must surface it plus where
        // the repo stands, not a bare "git reset failed".
        let git_dir = repo.path().join(".git");
        let mut perms = fs::metadata(&git_dir).unwrap().permissions();
        perms.set_mode(0o555);
        fs::set_permissions(&git_dir, perms).unwrap();

        let err = perform_per_task_commits(&prompt, repo.path().to_str().unwrap())
            .expect_err("git failure must error");
        let msg = err.to_string();

        // Restore so TempDir can clean up.
        let mut perms = fs::metadata(&git_dir).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&git_dir, perms).unwrap();

        assert!(msg.contains("git "), "names the failing git step: {msg}");
        assert!(
            msg.contains("stderr")
                || msg.to_lowercase().contains("permission")
                || msg.to_lowercase().contains("unable"),
            "surfaces git's actual stderr: {msg}"
        );
        assert!(
            msg.contains("repo state") || msg.contains("branch"),
            "includes where the repo stands: {msg}"
        );
    }

    #[test]
    fn git_context_names_branch_and_cleanliness() {
        let repo = init_git_repo();
        write_file(repo.path(), "dirty.txt", "uncommitted");
        let ctx = git_context(repo.path().to_str().unwrap());
        assert!(
            ctx.contains("branch"),
            "context names the current branch: {ctx}"
        );
        assert!(
            ctx.contains("dirty.txt"),
            "context shows pending working-tree changes: {ctx}"
        );
    }

    fn make_prompt(repo_path: &str) -> Prompt {
        let now = Utc::now();
        Prompt {
            id: Uuid::new_v4(),
            schema_version: "2.0.0".to_string(),
            user_message: "implement the thing".to_string(),
            prompt_type: PromptType::Interactive,
            project_path: repo_path.to_string(),
            repo_root: Some(repo_path.to_string()),
            repo_roots: vec![],
            branch: None,
            started_at: now,
            ended_at: now,
            duration_seconds: 0,
            session_ids: vec![Uuid::new_v4()],
            tasks: vec![],
            jj_snapshots: vec![],
            git_commit: None,
            stats: PromptStats::default(),
            outcome: PromptOutcome::Unknown,
            files_changed: vec![] as Vec<AggregateFileChange>,
            unexplained_files: vec![],
            review: ReviewState::default(),
        }
    }

    // ── multi-repo guard rails (ITW-64) ─────────────────────────────

    #[test]
    fn commit_repo_refuses_multi_repo_prompt_naming_the_repos() {
        let ws = tempfile::TempDir::new().unwrap();
        let mut prompt = make_prompt(ws.path().to_str().unwrap());
        prompt.repo_roots = vec![
            ws.path().join("repo-a").to_str().unwrap().to_string(),
            ws.path().join("repo-b").to_str().unwrap().to_string(),
        ];

        let err = resolve_commit_repo(&prompt).unwrap_err();

        assert!(err.contains("repo-a"), "names the repos touched: {err}");
        assert!(err.contains("repo-b"), "names the repos touched: {err}");
        assert!(
            err.contains("single-repo"),
            "explains the phase-1 limitation: {err}"
        );
    }

    #[test]
    fn commit_repo_uses_the_single_discovered_root_for_workspace_prompts() {
        // Session started in a plain workspace dir but every change landed in
        // ONE clone: committing there is unambiguous.
        let ws = tempfile::TempDir::new().unwrap();
        let repo = init_git_repo();
        let mut prompt = make_prompt(ws.path().to_str().unwrap());
        prompt.repo_roots = vec![repo.path().to_str().unwrap().to_string()];

        let resolved = resolve_commit_repo(&prompt).unwrap();

        assert_eq!(resolved, repo.path().to_str().unwrap());
    }

    #[test]
    fn commit_repo_keeps_the_legacy_single_repo_path() {
        let repo = init_git_repo();
        let prompt = make_prompt(repo.path().to_str().unwrap());
        let resolved = resolve_commit_repo(&prompt).unwrap();
        assert_eq!(resolved, repo.path().to_str().unwrap());
    }

    #[test]
    fn commit_repo_errors_when_nothing_is_a_git_repo() {
        let ws = tempfile::TempDir::new().unwrap();
        let prompt = make_prompt(ws.path().to_str().unwrap());
        let err = resolve_commit_repo(&prompt).unwrap_err();
        assert!(
            err.contains("not inside a git repository"),
            "names the failure: {err}"
        );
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

    fn read_log_messages(repo: &Path, count: usize) -> Vec<String> {
        // %B = full message body, separated by NUL for safe parsing.
        let output = Command::new("git")
            .args(["log", "-z", &format!("-{count}"), "--format=%B"])
            .current_dir(repo)
            .output()
            .expect("git log");
        let raw = String::from_utf8_lossy(&output.stdout).to_string();
        raw.split('\0')
            .filter(|s| !s.is_empty())
            .map(std::string::ToString::to_string)
            .collect()
    }

    // ─────────────────────────────────────────────────────────────
    // AM-03: Mandatory regression tests for gurgeh commit --per-task
    // ─────────────────────────────────────────────────────────────

    /// AM-03 #1: Multi-task prompt with N tasks produces N git commits.
    #[test]
    fn per_task_three_tasks_produces_three_commits() {
        let repo = init_git_repo();
        let path = repo.path();
        let path_str = path.to_str().unwrap();

        // Working tree has files for each task.
        write_file(path, "first.rs", "// task one\n");
        write_file(path, "second.rs", "// task two\n");
        write_file(path, "third.rs", "// task three\n");

        let mut prompt = make_prompt(path_str);
        prompt.tasks = vec![
            task("task one", 1000, "s1"),
            task("task two", 2000, "s2"),
            task("task three", 3000, "s3"),
        ];
        prompt.tasks[0].snapshot_ids = vec!["s1".to_string()];
        prompt.tasks[1].snapshot_ids = vec!["s2".to_string()];
        prompt.tasks[2].snapshot_ids = vec!["s3".to_string()];
        prompt.jj_snapshots = vec![
            snap("s1", &["first.rs"]),
            snap("s2", &["second.rs"]),
            snap("s3", &["third.rs"]),
        ];

        let commits =
            perform_per_task_commits(&prompt, path_str).expect("per-task commits should succeed");

        assert_eq!(
            commits.len(),
            3,
            "expected 3 commits, got {}",
            commits.len()
        );
    }

    /// AM-03 #2: Each commit has the correct Gurgeh-Task trailer.
    #[test]
    fn per_task_each_commit_has_gurgeh_task_trailer() {
        let repo = init_git_repo();
        let path = repo.path();
        let path_str = path.to_str().unwrap();

        write_file(path, "a.rs", "a\n");
        write_file(path, "b.rs", "b\n");

        let mut prompt = make_prompt(path_str);
        let t_a = task("task a", 1000, "sa");
        let t_b = task("task b", 2000, "sb");
        let id_a = t_a.id;
        let id_b = t_b.id;
        prompt.tasks = vec![t_a, t_b];
        prompt.jj_snapshots = vec![snap("sa", &["a.rs"]), snap("sb", &["b.rs"])];

        let _ =
            perform_per_task_commits(&prompt, path_str).expect("per-task commits should succeed");

        // Newest commits first in git log; we expect last commit = task b, before that = task a, before that = initial.
        let messages = read_log_messages(path, 2);
        assert_eq!(messages.len(), 2, "expected 2 per-task commits in log");

        let newest = &messages[0];
        let older = &messages[1];

        // The newest commit was task b.
        assert!(
            newest.contains(&format!("Gurgeh-Task: {id_b}")),
            "newest commit should be task_b; got: {newest}"
        );
        assert!(
            older.contains(&format!("Gurgeh-Task: {id_a}")),
            "older commit should be task_a; got: {older}"
        );

        // Each commit also has the prompt-level trailers.
        for msg in &messages {
            assert!(msg.contains("Gurgeh-Prompt: "), "missing prompt trailer");
            assert!(msg.contains("Gurgeh-Session: "), "missing session trailer");
        }
    }

    /// AM-03 #3: Commits ordered chronologically by task completion time.
    #[test]
    fn per_task_commits_ordered_chronologically() {
        let repo = init_git_repo();
        let path = repo.path();
        let path_str = path.to_str().unwrap();

        write_file(path, "early.rs", "e\n");
        write_file(path, "middle.rs", "m\n");
        write_file(path, "late.rs", "l\n");

        // Tasks added to vec in REVERSE chronological order to verify the helper
        // doesn't just preserve input order — it must sort by completed_at.
        let mut prompt = make_prompt(path_str);
        let t_late = task("late task", 3000, "s-late");
        let t_early = task("early task", 1000, "s-early");
        let t_middle = task("middle task", 2000, "s-middle");
        let id_early = t_early.id;
        let id_middle = t_middle.id;
        let id_late = t_late.id;
        prompt.tasks = vec![t_late, t_early, t_middle];
        prompt.jj_snapshots = vec![
            snap("s-late", &["late.rs"]),
            snap("s-early", &["early.rs"]),
            snap("s-middle", &["middle.rs"]),
        ];

        let _ =
            perform_per_task_commits(&prompt, path_str).expect("per-task commits should succeed");

        // git log shows newest first. We expect (newest → oldest): late, middle, early.
        let messages = read_log_messages(path, 3);
        assert_eq!(messages.len(), 3);

        assert!(messages[0].contains(&format!("Gurgeh-Task: {id_late}")));
        assert!(messages[1].contains(&format!("Gurgeh-Task: {id_middle}")));
        assert!(messages[2].contains(&format!("Gurgeh-Task: {id_early}")));
    }

    /// AM-03 #4 / AM-04: Tasks with overlapping files fail with a clear error
    /// (per the eng review's fail-with-error decision; no silent corruption).
    #[test]
    fn per_task_overlapping_files_fails_with_clear_error() {
        let repo = init_git_repo();
        let path = repo.path();
        let path_str = path.to_str().unwrap();

        write_file(path, "shared.rs", "shared\n");

        let mut prompt = make_prompt(path_str);
        prompt.tasks = vec![task("task a", 1000, "s-a"), task("task b", 2000, "s-b")];
        // Both tasks claim the same file via their snapshots.
        prompt.jj_snapshots = vec![snap("s-a", &["shared.rs"]), snap("s-b", &["shared.rs"])];

        let result = perform_per_task_commits(&prompt, path_str);
        assert!(
            result.is_err(),
            "overlap must fail-with-error, not silently succeed"
        );

        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("shared.rs"),
            "error must name the offending file; got: {err_msg}"
        );
        // Ensure no commits were created (no partial corruption of git history).
        let messages = read_log_messages(path, 5);
        // Only the initial commit should exist.
        assert_eq!(
            messages.len(),
            1,
            "no per-task commits should be created when overlap is detected"
        );
        assert!(messages[0].starts_with("initial"));
    }

    // ─────────────────────────────────────────────────────────────
    // Byte-slice panic fix (audit §3.2 R1)
    // ─────────────────────────────────────────────────────────────

    #[test]
    fn commit_summary_truncation_survives_multibyte_utf8() {
        // The audit's confirmed repro: 35 Cyrillic "Ж" (2 bytes each = 70
        // bytes) + "abc" = 73 bytes, with byte 69 landing mid-character.
        // `&msg[..69]` panicked; floor_char_boundary must not.
        let msg = format!("{}abc", "Ж".repeat(35));
        assert_eq!(msg.len(), 73, "repro precondition");
        assert!(msg.len() > 72, "must exercise the truncation branch");

        let out = truncate_commit_summary(&msg);

        // No panic above; now verify sensible truncation: "..." appended to
        // a char-boundary prefix of the original, never exceeding 69 bytes.
        assert!(out.ends_with("..."), "got: {out:?}");
        let body = &out[..out.len() - 3];
        assert!(body.len() <= 69, "body {} bytes", body.len());
        assert!(
            msg.starts_with(body),
            "body must be a prefix of the message"
        );
        assert!(
            msg.is_char_boundary(body.len()),
            "cut must land on a char boundary of the original message"
        );
    }

    #[test]
    fn commit_summary_truncation_cuts_mid_ascii_still_works() {
        // The ASCII case keeps its exact old behavior: 73 ASCII bytes cut at
        // byte 69.
        let msg = "x".repeat(73);
        assert!(msg.len() > 72);
        let out = truncate_commit_summary(&msg);
        assert!(out.ends_with("..."));
        assert_eq!(out.len(), 72); // 69 + "..."
    }

    #[test]
    fn commit_summary_truncation_survives_emoji() {
        // The audit's second R1 repro: 19 emoji = 76 bytes, byte 69 mid-emoji
        // (4-byte chars). Must not panic.
        let msg = "🚀".repeat(19);
        assert_eq!(msg.len(), 76);
        assert!(msg.len() > 72);

        let out = truncate_commit_summary(&msg);
        assert!(out.ends_with("..."));
        let body = &out[..out.len() - 3];
        assert!(body.len() <= 69, "body {} bytes", body.len());
        assert!(msg.starts_with(body));
        assert!(msg.is_char_boundary(body.len()));
    }
}
