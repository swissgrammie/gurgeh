use std::path::{Path, PathBuf};

/// Manages the storage directory layout under ~/.chronicle/.
#[derive(Debug, Clone)]
pub struct StorageLayout {
    root: PathBuf,
}

impl StorageLayout {
    /// Create a layout rooted at the given directory (typically ~/.chronicle/).
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Create a layout at the default ~/.chronicle/ path.
    pub fn default_location() -> Option<Self> {
        dirs_home().map(|h| Self::new(h.join(".chronicle")))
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

/// Compute the directory hash used by Chronicle's own storage layer
/// (`~/.chronicle/{sessions,runs,prompts}/<hash>/`). Strips the leading
/// hyphen for aesthetics. NOT used for finding Claude Code's project
/// dirs — see [`claude_project_dir_name`] for that.
pub fn project_hash(project_path: &str) -> String {
    project_path
        .replace('/', "-")
        .replace(' ', "-")
        .trim_start_matches('-')
        .to_string()
}

/// Compute the project directory name Claude Code uses under
/// `~/.claude/projects/`. Same `/`-and-space-to-`-` substitution as
/// [`project_hash`], but PRESERVES the leading hyphen because that's
/// how Claude Code names its directories (e.g.,
/// `/Users/x/repo` → `-Users-x-repo`, not `Users-x-repo`).
///
/// This is the encoder to use when looking up Claude Code's data;
/// `project_hash` is the wrong one and silently returns a path that
/// doesn't exist.
pub fn claude_project_dir_name(project_path: &str) -> String {
    project_path.replace('/', "-").replace(' ', "-")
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
        assert_eq!(project_hash("/Users/example/code/chronicle"), "Users-example-code-chronicle");
        // Spaces are encoded as hyphens, matching Claude Code's encoding
        assert_eq!(
            project_hash("/Users/example/Downloads/chronicle 4"),
            "Users-example-Downloads-chronicle-4"
        );
    }

    #[test]
    fn test_layout_paths() {
        let layout = StorageLayout::new("/tmp/test-chronicle");
        assert_eq!(layout.sessions_dir(), PathBuf::from("/tmp/test-chronicle/sessions"));
        assert_eq!(layout.runs_dir(), PathBuf::from("/tmp/test-chronicle/runs"));
        assert_eq!(layout.index_db_path(), PathBuf::from("/tmp/test-chronicle/index.db"));

        let hash = "home-user-project";
        let id = uuid::Uuid::new_v4();
        assert_eq!(
            layout.session_path(hash, &id),
            PathBuf::from(format!("/tmp/test-chronicle/sessions/{}/{}.json", hash, id))
        );
    }
}
