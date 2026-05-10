use std::collections::{BTreeSet, HashMap};
use std::process::Command;

use chrono::Utc;
use uuid::Uuid;

use chronicle_schema::{GitCommitRef, JjChange, Prompt, TaskStatus};

use crate::open_store;

pub fn cmd_commit(
    prompt_id_str: &str,
    per_task: bool,
    custom_message: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    // 1. Parse the prompt UUID
    let prompt_id =
        Uuid::parse_str(prompt_id_str).map_err(|_| format!("Invalid UUID: {}", prompt_id_str))?;

    // 2. Open the store, load the prompt
    let store = open_store()?;
    let mut prompt = store
        .get_prompt(prompt_id)?
        .ok_or_else(|| format!("Prompt not found: {}", prompt_id_str))?;

    // 3. Get the repo path
    let repo_path = prompt
        .repo_root
        .clone()
        .unwrap_or_else(|| prompt.project_path.clone());

    // 4. Check that git is available
    if !chronicle_reader::is_git_available(&repo_path) {
        return Err(format!(
            "git is not available or {} is not inside a git repository",
            repo_path
        )
        .into());
    }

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
        println!("Created {} per-task commits.", count);
        println!("Latest: {}", last_sha);
        println!("Prompt {} linked to the most recent commit.", prompt_id);
        return Ok(());
    }

    // 6. Single-commit path (default).
    let tasks: Vec<(String, bool)> = prompt
        .tasks
        .iter()
        .map(|t| (t.name.clone(), t.status == TaskStatus::Completed))
        .collect();

    let summary = match custom_message {
        Some(msg) => msg.to_string(),
        None => {
            let msg = &prompt.user_message;
            if msg.len() > 72 {
                format!("{}...", &msg[..69])
            } else {
                msg.clone()
            }
        }
    };

    let first_session_id = prompt
        .session_ids
        .first()
        .map(|id| id.to_string())
        .unwrap_or_default();

    let commit_message = chronicle_reader::build_commit_message(
        &summary,
        &tasks,
        &prompt.id.to_string(),
        &first_session_id,
    );

    // 7. Create the git commit
    let add_status = Command::new("git")
        .args(["add", "-A"])
        .current_dir(&repo_path)
        .status()?;

    if !add_status.success() {
        return Err("git add -A failed".into());
    }

    let commit_output = Command::new("git")
        .args(["commit", "--allow-empty", "-m", &commit_message])
        .current_dir(&repo_path)
        .output()?;

    if !commit_output.status.success() {
        let stderr = String::from_utf8_lossy(&commit_output.stderr);
        let stdout = String::from_utf8_lossy(&commit_output.stdout);
        return Err(format!(
            "git commit failed:\n{}\n{}",
            stdout.trim(),
            stderr.trim()
        )
        .into());
    }

    // Get the commit SHA
    let sha_output = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(&repo_path)
        .output()?;

    if !sha_output.status.success() {
        return Err("Failed to get commit SHA via git rev-parse HEAD".into());
    }

    let sha = String::from_utf8_lossy(&sha_output.stdout).trim().to_string();

    // 8. Update the prompt's git_commit field in storage
    prompt.git_commit = Some(GitCommitRef {
        sha: sha.clone(),
        message: commit_message.clone(),
        created_at: Utc::now(),
    });

    store.save_prompt(&prompt)?;

    // 9. Print success message
    println!("Committed: {}", sha);
    println!("Prompt {} linked to git commit.", prompt_id);

    Ok(())
}

/// Promote jj snapshots into N git commits, one per Task in the Prompt.
///
/// This is the implementation of `chronicle commit --per-task`. Tasks are
/// ordered chronologically by `Task.completed_at`. Each commit's message
/// uses [`chronicle_reader::build_per_task_commit_message`] with a
/// `Chronicle-Task` trailer identifying the task.
///
/// Files are staged per-task (only the files associated with that task's
/// snapshots), giving a git history that mirrors the agent's task progression.
///
/// Per the engineering review (AM-04), this function returns an error if any
/// two tasks claim the same file: silent last-write-wins behavior would
/// corrupt the per-task git history. The caller (or the user) decides how to
/// resolve overlap (typically: re-run without `--per-task`).
pub fn perform_per_task_commits(
    prompt: &Prompt,
    repo_path: &str,
) -> Result<Vec<GitCommitRef>, Box<dyn std::error::Error>> {
    if prompt.tasks.is_empty() {
        return Err(
            "Prompt has no tasks; cannot use --per-task. Run without --per-task.".into(),
        );
    }

    // Fail-with-error on overlapping files (AM-04 decision in eng review).
    let overlaps =
        chronicle_reader::detect_task_file_overlaps(&prompt.tasks, &prompt.jj_snapshots);
    if !overlaps.is_empty() {
        let lines: Vec<String> = overlaps
            .iter()
            .map(|o| {
                format!(
                    "  - {} claimed by {} tasks",
                    o.path,
                    o.task_ids.len()
                )
            })
            .collect();
        return Err(format!(
            "Cannot use --per-task: the following file(s) are claimed by multiple tasks:\n{}\n\nRe-run `chronicle commit` without --per-task, or have the agent split the work so tasks do not share files.",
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
    let ordered = chronicle_reader::order_tasks_chronologically(&prompt.tasks);

    let prompt_id = prompt.id.to_string();
    let first_session_id = prompt
        .session_ids
        .first()
        .map(|id| id.to_string())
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
        let reset_status = Command::new("git")
            .args(["reset", "-q", "--mixed", "HEAD"])
            .current_dir(repo_path)
            .status()?;
        if !reset_status.success() {
            return Err("git reset failed (cannot prepare per-task staging)".into());
        }

        // Stage only this task's files. `git add -- <paths>` stages adds,
        // modifications, and deletions for the listed paths.
        let files_vec: Vec<String> = files.iter().cloned().collect();
        let mut add_args: Vec<&str> = vec!["add", "--"];
        for f in &files_vec {
            add_args.push(f.as_str());
        }
        let add_status = Command::new("git")
            .args(&add_args)
            .current_dir(repo_path)
            .status()?;
        if !add_status.success() {
            return Err(
                format!("git add failed for task {}", task.name).into(),
            );
        }

        // Per-task commit message with Chronicle-Task trailer.
        let message = chronicle_reader::build_per_task_commit_message(
            &task.name,
            &task.id.to_string(),
            &prompt_id,
            &first_session_id,
        );

        // Commit. --allow-empty handles the case where the staged files are
        // already at their HEAD state (e.g., a task that "completed" but didn't
        // actually modify the file).
        let commit_output = Command::new("git")
            .args(["commit", "--allow-empty", "-m", &message])
            .current_dir(repo_path)
            .output()?;
        if !commit_output.status.success() {
            let stderr = String::from_utf8_lossy(&commit_output.stderr);
            let stdout = String::from_utf8_lossy(&commit_output.stdout);
            return Err(format!(
                "git commit failed for task {}:\n{}\n{}",
                task.name,
                stdout.trim(),
                stderr.trim()
            )
            .into());
        }

        // Capture the SHA.
        let sha_output = Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(repo_path)
            .output()?;
        if !sha_output.status.success() {
            return Err("Failed to get SHA via git rev-parse HEAD".into());
        }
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
mod tests {
    use super::*;
    use chrono::TimeZone;
    use chronicle_schema::{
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
        run_git(path, &["config", "user.email", "test@chronicle.local"]);
        run_git(path, &["config", "user.name", "Chronicle Test"]);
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
        assert!(status.success(), "git {:?} failed in {:?}", args, repo);
    }

    fn write_file(repo: &Path, name: &str, contents: &str) {
        fs::write(repo.join(name), contents).expect("write file");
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
            commit_id: format!("commit-{}", change_id),
            description: String::new(),
            timestamp: ts(0),
            files: files.iter().map(|s| s.to_string()).collect(),
            lines_added: 1,
            lines_removed: 0,
            attributed_session_id: None,
            task_id: None,
        }
    }

    fn read_log_messages(repo: &Path, count: usize) -> Vec<String> {
        // %B = full message body, separated by NUL for safe parsing.
        let output = Command::new("git")
            .args(&[
                "log",
                "-z",
                &format!("-{}", count),
                "--format=%B",
            ])
            .current_dir(repo)
            .output()
            .expect("git log");
        let raw = String::from_utf8_lossy(&output.stdout).to_string();
        raw.split('\0')
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .collect()
    }

    // ─────────────────────────────────────────────────────────────
    // AM-03: Mandatory regression tests for chronicle commit --per-task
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

        let commits = perform_per_task_commits(&prompt, path_str)
            .expect("per-task commits should succeed");

        assert_eq!(commits.len(), 3, "expected 3 commits, got {}", commits.len());
    }

    /// AM-03 #2: Each commit has the correct Chronicle-Task trailer.
    #[test]
    fn per_task_each_commit_has_chronicle_task_trailer() {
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
            newest.contains(&format!("Chronicle-Task: {}", id_b)),
            "newest commit should be task_b; got: {}",
            newest
        );
        assert!(
            older.contains(&format!("Chronicle-Task: {}", id_a)),
            "older commit should be task_a; got: {}",
            older
        );

        // Each commit also has the prompt-level trailers.
        for msg in &messages {
            assert!(msg.contains("Chronicle-Prompt: "), "missing prompt trailer");
            assert!(msg.contains("Chronicle-Session: "), "missing session trailer");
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

        assert!(messages[0].contains(&format!("Chronicle-Task: {}", id_late)));
        assert!(messages[1].contains(&format!("Chronicle-Task: {}", id_middle)));
        assert!(messages[2].contains(&format!("Chronicle-Task: {}", id_early)));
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
        prompt.tasks = vec![
            task("task a", 1000, "s-a"),
            task("task b", 2000, "s-b"),
        ];
        // Both tasks claim the same file via their snapshots.
        prompt.jj_snapshots = vec![
            snap("s-a", &["shared.rs"]),
            snap("s-b", &["shared.rs"]),
        ];

        let result = perform_per_task_commits(&prompt, path_str);
        assert!(result.is_err(), "overlap must fail-with-error, not silently succeed");

        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("shared.rs"),
            "error must name the offending file; got: {}",
            err_msg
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
}
