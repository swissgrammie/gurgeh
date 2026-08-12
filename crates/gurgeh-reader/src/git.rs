//! Git integration: log reading and Gurgeh trailer parsing.

use std::process::Command;

/// Check whether git is available and `repo_path` is inside a git repository.
///
/// Runs `git rev-parse --git-dir` in the given directory and returns `true`
/// if the command exits successfully.
pub fn is_git_available(repo_path: &str) -> bool {
    Command::new("git")
        .args(["rev-parse", "--git-dir"])
        .current_dir(repo_path)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// Parse a git commit message for `Gurgeh-Prompt:` and `Gurgeh-Session:` trailers.
///
/// Returns `(prompt_id, session_id)` where each is `Some` only when the
/// corresponding trailer is found.
pub fn parse_gurgeh_trailers(message: &str) -> (Option<String>, Option<String>) {
    let mut prompt_id: Option<String> = None;
    let mut session_id: Option<String> = None;

    for line in message.lines() {
        let trimmed = line.trim();
        if let Some(value) = trimmed.strip_prefix("Gurgeh-Prompt:") {
            let value = value.trim();
            if !value.is_empty() {
                prompt_id = Some(value.to_string());
            }
        } else if let Some(value) = trimmed.strip_prefix("Gurgeh-Session:") {
            let value = value.trim();
            if !value.is_empty() {
                session_id = Some(value.to_string());
            }
        }
    }

    (prompt_id, session_id)
}

/// Build a structured commit message with a task checklist and Gurgeh trailers.
///
/// # Example output
///
/// ```text
/// feat: implement auth
///
/// Tasks:
/// - [x] add middleware
/// - [ ] write tests
///
/// Gurgeh-Prompt: abc123
/// Gurgeh-Session: def456
/// ```
pub fn build_commit_message(
    summary: &str,
    tasks: &[(String, bool)],
    prompt_id: &str,
    session_id: &str,
) -> String {
    let mut msg = String::new();

    // Subject line
    msg.push_str(summary);

    // Task checklist
    if !tasks.is_empty() {
        msg.push_str("\n\nTasks:\n");
        for (description, completed) in tasks {
            msg.push_str(if *completed { "- [x] " } else { "- [ ] " });
            msg.push_str(description);
            msg.push('\n');
        }
    }

    // Trailers (separated by a blank line from the body/subject)
    msg.push_str("\nGurgeh-Prompt: ");
    msg.push_str(prompt_id);
    msg.push_str("\nGurgeh-Session: ");
    msg.push_str(session_id);
    msg.push('\n');

    msg
}

/// Build a structured commit message for a single per-task git commit.
///
/// Used by `gurgeh commit --per-task` when a Prompt is split into N commits,
/// one per Task. The Gurgeh-Task trailer identifies which task this commit
/// represents; no task checklist is included because the commit IS one task.
///
/// # Example output
///
/// ```text
/// add login endpoints
///
/// Gurgeh-Prompt: prompt-uuid-abc
/// Gurgeh-Session: session-uuid-xyz
/// Gurgeh-Task: task-uuid-001
/// ```
pub fn build_per_task_commit_message(
    summary: &str,
    task_id: &str,
    prompt_id: &str,
    session_id: &str,
) -> String {
    let mut msg = String::new();
    msg.push_str(summary);
    msg.push_str("\n\nGurgeh-Prompt: ");
    msg.push_str(prompt_id);
    msg.push_str("\nGurgeh-Session: ");
    msg.push_str(session_id);
    msg.push_str("\nGurgeh-Task: ");
    msg.push_str(task_id);
    msg.push('\n');
    msg
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    reason = "test fixtures with known shapes — positional assertion idiom"
)]
mod tests {
    use super::*;

    #[test]
    fn parse_trailers_both_present() {
        let message = "\
feat: implement auth

Tasks:
- [x] add middleware
- [ ] write tests

Gurgeh-Prompt: abc123
Gurgeh-Session: def456
";
        let (prompt, session) = parse_gurgeh_trailers(message);
        assert_eq!(prompt.as_deref(), Some("abc123"));
        assert_eq!(session.as_deref(), Some("def456"));
    }

    #[test]
    fn parse_trailers_none_present() {
        let message = "fix: typo in readme\n\nJust a small fix.\n";
        let (prompt, session) = parse_gurgeh_trailers(message);
        assert!(prompt.is_none());
        assert!(session.is_none());
    }

    #[test]
    fn parse_trailers_only_prompt() {
        let message = "feat: something\n\nGurgeh-Prompt: only-prompt\n";
        let (prompt, session) = parse_gurgeh_trailers(message);
        assert_eq!(prompt.as_deref(), Some("only-prompt"));
        assert!(session.is_none());
    }

    #[test]
    fn parse_trailers_only_session() {
        let message = "feat: something\n\nGurgeh-Session: only-session\n";
        let (prompt, session) = parse_gurgeh_trailers(message);
        assert!(prompt.is_none());
        assert_eq!(session.as_deref(), Some("only-session"));
    }

    #[test]
    fn build_commit_message_correct_format() {
        let tasks = vec![
            ("add middleware".to_string(), true),
            ("write tests".to_string(), false),
        ];
        let msg = build_commit_message("feat: implement auth", &tasks, "abc123", "def456");

        let expected = "\
feat: implement auth

Tasks:
- [x] add middleware
- [ ] write tests

Gurgeh-Prompt: abc123
Gurgeh-Session: def456
";
        assert_eq!(msg, expected);
    }

    #[test]
    fn build_commit_message_mixed_tasks() {
        let tasks = vec![
            ("task a".to_string(), false),
            ("task b".to_string(), true),
            ("task c".to_string(), true),
            ("task d".to_string(), false),
        ];
        let msg = build_commit_message("refactor: cleanup", &tasks, "p1", "s1");

        assert!(msg.starts_with("refactor: cleanup"));
        assert!(msg.contains("- [ ] task a"));
        assert!(msg.contains("- [x] task b"));
        assert!(msg.contains("- [x] task c"));
        assert!(msg.contains("- [ ] task d"));
        assert!(msg.contains("Gurgeh-Prompt: p1"));
        assert!(msg.contains("Gurgeh-Session: s1"));
    }

    #[test]
    fn build_commit_message_no_tasks() {
        let msg = build_commit_message("fix: bug", &[], "p", "s");

        // Should not contain "Tasks:" when there are none
        assert!(!msg.contains("Tasks:"));
        assert!(msg.contains("Gurgeh-Prompt: p"));
        assert!(msg.contains("Gurgeh-Session: s"));
    }

    // ─────────────────────────────────────────────────────────────
    // Per-task commits (sub-step 0 of Approach B)
    // ─────────────────────────────────────────────────────────────

    #[test]
    fn build_per_task_commit_message_correct_format() {
        let msg = build_per_task_commit_message(
            "add login endpoints",
            "task-uuid-001",
            "prompt-uuid-abc",
            "session-uuid-xyz",
        );

        let expected = "\
add login endpoints

Gurgeh-Prompt: prompt-uuid-abc
Gurgeh-Session: session-uuid-xyz
Gurgeh-Task: task-uuid-001
";
        assert_eq!(msg, expected);
    }

    #[test]
    fn build_per_task_commit_message_does_not_include_task_checklist() {
        let msg = build_per_task_commit_message("fix: typo", "t1", "p1", "s1");
        // Per-task commits represent a single task; the trailer identifies it.
        // No "Tasks:" checklist should appear (that is for prompt-level commits).
        assert!(!msg.contains("Tasks:"));
        assert!(!msg.contains("- ["));
    }

    #[test]
    fn build_per_task_commit_message_round_trips_through_parse() {
        let msg = build_per_task_commit_message("refactor: split", "tt", "pp", "ss");
        let (prompt, session) = parse_gurgeh_trailers(&msg);
        assert_eq!(prompt.as_deref(), Some("pp"));
        assert_eq!(session.as_deref(), Some("ss"));
        // Gurgeh-Task trailer is also present and parseable by a future helper
        assert!(msg.contains("Gurgeh-Task: tt"));
    }
}
