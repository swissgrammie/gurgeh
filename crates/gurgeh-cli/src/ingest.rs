use std::path::Path;

use gurgeh_reader::{
    group_sessions_into_prompts, group_sessions_into_runs, merge_jj_into_sessions, parse_jsonl_file,
};
use gurgeh_storage::{LocalStore, SessionStore};

pub struct IngestResult {
    pub sessions: u32,
    pub runs: u32,
    pub prompts: u32,
    pub unexplained: u32,
}

/// Ingest all JSONL files from a Claude Code project directory.
pub fn ingest_project(
    store: &LocalStore,
    project_path: &str,
    project_dir: &Path,
) -> Result<IngestResult, Box<dyn std::error::Error>> {
    let mut sessions = Vec::new();

    // Find all .jsonl files
    let jsonl_files = find_jsonl_files(project_dir)?;
    if jsonl_files.is_empty() {
        return Ok(IngestResult {
            sessions: 0,
            runs: 0,
            prompts: 0,
            unexplained: 0,
        });
    }

    // Parse each JSONL file into a Session
    for path in &jsonl_files {
        match parse_jsonl_file(path, project_path) {
            Ok(session) => {
                if !session.source_session_id.is_empty() {
                    sessions.push(session);
                }
            }
            Err(e) => {
                eprintln!("  Warning: skipping {}: {}", path.display(), e);
            }
        }
    }

    if sessions.is_empty() {
        return Ok(IngestResult {
            sessions: 0,
            runs: 0,
            prompts: 0,
            unexplained: 0,
        });
    }

    // Sort by start time
    sessions.sort_by_key(|s| s.started_at);

    // Merge jj changes into sessions (extracts commits from jj history)
    merge_jj_into_sessions(&mut sessions, project_path);

    // Group into runs
    let runs = group_sessions_into_runs(&mut sessions, project_path);

    // v2: Also create prompts
    let prompts = group_sessions_into_prompts(&mut sessions, project_path);

    let session_count = sessions.len() as u32;
    let run_count = runs.len() as u32;
    let prompt_count = prompts.len() as u32;
    let unexplained_count: u32 = runs.iter().map(|r| r.unexplained_files.len() as u32).sum();

    // Store sessions and runs
    for session in &sessions {
        store.save_session(session)?;
    }
    for run in &runs {
        store.save_run(run)?;
    }
    for prompt in &prompts {
        store.save_prompt(prompt)?;
    }

    Ok(IngestResult {
        sessions: session_count,
        runs: run_count,
        prompts: prompt_count,
        unexplained: unexplained_count,
    })
}

fn find_jsonl_files(dir: &Path) -> Result<Vec<std::path::PathBuf>, Box<dyn std::error::Error>> {
    let mut files = Vec::new();
    if !dir.exists() {
        return Ok(files);
    }

    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}
