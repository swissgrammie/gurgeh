use std::process::Command;

use chrono::Utc;
use uuid::Uuid;

use chronicle_schema::{GitCommitRef, TaskStatus};

use crate::open_store;

pub fn cmd_commit(
    prompt_id_str: &str,
    _per_task: bool,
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

    // 5. Build task list
    let tasks: Vec<(String, bool)> = prompt
        .tasks
        .iter()
        .map(|t| (t.name.clone(), t.status == TaskStatus::Completed))
        .collect();

    // 6. Build the commit message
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
