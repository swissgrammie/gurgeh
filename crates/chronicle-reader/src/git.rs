//! Git integration: log reading and Chronicle trailer parsing.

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
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Parse a git commit message for `Chronicle-Prompt:` and `Chronicle-Session:` trailers.
///
/// Returns `(prompt_id, session_id)` where each is `Some` only when the
/// corresponding trailer is found.
pub fn parse_chronicle_trailers(message: &str) -> (Option<String>, Option<String>) {
    let mut prompt_id: Option<String> = None;
    let mut session_id: Option<String> = None;

    for line in message.lines() {
        let trimmed = line.trim();
        if let Some(value) = trimmed.strip_prefix("Chronicle-Prompt:") {
            let value = value.trim();
            if !value.is_empty() {
                prompt_id = Some(value.to_string());
            }
        } else if let Some(value) = trimmed.strip_prefix("Chronicle-Session:") {
            let value = value.trim();
            if !value.is_empty() {
                session_id = Some(value.to_string());
            }
        }
    }

    (prompt_id, session_id)
}

/// Build a structured commit message with a task checklist and Chronicle trailers.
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
/// Chronicle-Prompt: abc123
/// Chronicle-Session: def456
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
            if *completed {
                msg.push_str(&format!("- [x] {description}\n"));
            } else {
                msg.push_str(&format!("- [ ] {description}\n"));
            }
        }
    }

    // Trailers (separated by a blank line from the body/subject)
    msg.push_str(&format!(
        "\nChronicle-Prompt: {prompt_id}\nChronicle-Session: {session_id}\n"
    ));

    msg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_trailers_both_present() {
        let message = "\
feat: implement auth

Tasks:
- [x] add middleware
- [ ] write tests

Chronicle-Prompt: abc123
Chronicle-Session: def456
";
        let (prompt, session) = parse_chronicle_trailers(message);
        assert_eq!(prompt.as_deref(), Some("abc123"));
        assert_eq!(session.as_deref(), Some("def456"));
    }

    #[test]
    fn parse_trailers_none_present() {
        let message = "fix: typo in readme\n\nJust a small fix.\n";
        let (prompt, session) = parse_chronicle_trailers(message);
        assert!(prompt.is_none());
        assert!(session.is_none());
    }

    #[test]
    fn parse_trailers_only_prompt() {
        let message = "feat: something\n\nChronicle-Prompt: only-prompt\n";
        let (prompt, session) = parse_chronicle_trailers(message);
        assert_eq!(prompt.as_deref(), Some("only-prompt"));
        assert!(session.is_none());
    }

    #[test]
    fn parse_trailers_only_session() {
        let message = "feat: something\n\nChronicle-Session: only-session\n";
        let (prompt, session) = parse_chronicle_trailers(message);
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

Chronicle-Prompt: abc123
Chronicle-Session: def456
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
        assert!(msg.contains("Chronicle-Prompt: p1"));
        assert!(msg.contains("Chronicle-Session: s1"));
    }

    #[test]
    fn build_commit_message_no_tasks() {
        let msg = build_commit_message("fix: bug", &[], "p", "s");

        // Should not contain "Tasks:" when there are none
        assert!(!msg.contains("Tasks:"));
        assert!(msg.contains("Chronicle-Prompt: p"));
        assert!(msg.contains("Chronicle-Session: s"));
    }
}
