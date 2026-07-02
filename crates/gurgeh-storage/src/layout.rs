use std::path::{Path, PathBuf};

/// Manages the storage directory layout under ~/.gurgeh/.
#[derive(Debug, Clone)]
pub struct StorageLayout {
    root: PathBuf,
}

impl StorageLayout {
    /// Create a layout rooted at the given directory (typically ~/.gurgeh/).
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Create a layout at the default ~/.gurgeh/ path.
    pub fn default_location() -> Option<Self> {
        dirs_home().map(|h| Self::new(h.join(".gurgeh")))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    // ── Directories ──────────────────────────────────────────

    pub fn sessions_dir(&self) -> PathBuf {
        self.root.join("sessions")
    }

    pub fn runs_dir(&self) -> PathBuf {
        self.root.join("runs")
    }

    pub fn prompts_dir(&self) -> PathBuf {
        self.root.join("prompts")
    }

    pub fn project_sessions_dir(&self, project_hash: &str) -> PathBuf {
        self.sessions_dir().join(project_hash)
    }

    pub fn project_runs_dir(&self, project_hash: &str) -> PathBuf {
        self.runs_dir().join(project_hash)
    }

    pub fn prompt_dir(&self, project_hash: &str) -> PathBuf {
        self.prompts_dir().join(project_hash)
    }

    // ── Files ────────────────────────────────────────────────

    pub fn session_path(&self, project_hash: &str, session_id: &uuid::Uuid) -> PathBuf {
        self.project_sessions_dir(project_hash)
            .join(format!("{}.json", session_id))
    }

    pub fn run_path(&self, project_hash: &str, run_id: &uuid::Uuid) -> PathBuf {
        self.project_runs_dir(project_hash)
            .join(format!("{}.json", run_id))
    }

    pub fn prompt_path(&self, project_hash: &str, prompt_id: &uuid::Uuid) -> PathBuf {
        self.prompt_dir(project_hash)
            .join(format!("{}.json", prompt_id))
    }

    pub fn index_db_path(&self) -> PathBuf {
        self.root.join("index.db")
    }

    /// Advisory lock file serializing a project's regroup+save+prune critical
    /// section across processes (concurrent Stop hooks). See ingest.
    pub fn ingest_lock_path(&self, project_hash: &str) -> PathBuf {
        self.root.join("locks").join(format!("{project_hash}.lock"))
    }

    // ── Temp files for atomic writes ─────────────────────────

    pub fn session_tmp_path(&self, project_hash: &str, session_id: &uuid::Uuid) -> PathBuf {
        self.project_sessions_dir(project_hash)
            .join(format!("{}.json.tmp", session_id))
    }

    pub fn run_tmp_path(&self, project_hash: &str, run_id: &uuid::Uuid) -> PathBuf {
        self.project_runs_dir(project_hash)
            .join(format!("{}.json.tmp", run_id))
    }

    pub fn prompt_tmp_path(&self, project_hash: &str, prompt_id: &uuid::Uuid) -> PathBuf {
        self.prompt_dir(project_hash)
            .join(format!("{}.json.tmp", prompt_id))
    }
}

/// Compute the directory hash used by Gurgeh's own storage layer
/// (`~/.gurgeh/{sessions,runs,prompts}/<hash>/`). Strips the leading
/// hyphen for aesthetics. NOT used for finding Claude Code's project
/// dirs — see [`claude_project_dir_name`] for that.
pub fn project_hash(project_path: &str) -> String {
    project_path
        .replace(['/', ' '], "-")
        .trim_start_matches('-')
        .to_string()
}

/// Compute the project directory name Claude Code uses under
/// `~/.claude/projects/`: EVERY non-alphanumeric character becomes `-`
/// (so `_`, `.`, and spaces all encode as `-`), and the leading hyphen
/// from the root `/` is PRESERVED (e.g., `/Users/x/repo` →
/// `-Users-x-repo`, not `Users-x-repo`).
///
/// Empirically verified against Claude Code 2.1.198: the CI canary's
/// `/home/runner/work/_temp/gurgeh-canary/project` lives at
/// `-home-runner-work--temp-gurgeh-canary-project` — a `/`-and-space-only
/// encoder kept the `_` and looked up a directory that doesn't exist.
///
/// This is the encoder to use when looking up Claude Code's data;
/// `project_hash` (Gurgeh's own storage key) is the wrong one and
/// silently returns a path that doesn't exist.
pub fn claude_project_dir_name(project_path: &str) -> String {
    project_path
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn dirs_home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_project_hash() {
        assert_eq!(project_hash("/home/user/project"), "home-user-project");
        assert_eq!(
            project_hash("/Users/example/code/gurgeh"),
            "Users-example-code-gurgeh"
        );
        // Spaces are encoded as hyphens, matching Claude Code's encoding
        assert_eq!(
            project_hash("/Users/example/Downloads/gurgeh 4"),
            "Users-example-Downloads-gurgeh-4"
        );
    }

    #[test]
    fn test_layout_paths() {
        let layout = StorageLayout::new("/tmp/test-gurgeh");
        assert_eq!(
            layout.sessions_dir(),
            PathBuf::from("/tmp/test-gurgeh/sessions")
        );
        assert_eq!(layout.runs_dir(), PathBuf::from("/tmp/test-gurgeh/runs"));
        assert_eq!(
            layout.index_db_path(),
            PathBuf::from("/tmp/test-gurgeh/index.db")
        );

        let hash = "home-user-project";
        let id = uuid::Uuid::new_v4();
        assert_eq!(
            layout.session_path(hash, &id),
            PathBuf::from(format!("/tmp/test-gurgeh/sessions/{}/{}.json", hash, id))
        );
    }
}
