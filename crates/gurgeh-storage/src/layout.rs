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

    /// Create a layout at the default location: `$GURGEH_HOME` verbatim when
    /// set (escape hatch, Decision #21), otherwise `$HOME/.gurgeh`.
    pub fn default_location() -> Option<Self> {
        if let Some(root) = std::env::var_os("GURGEH_HOME").filter(|v| !v.is_empty()) {
            return Some(Self::new(PathBuf::from(root)));
        }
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
            .join(format!("{session_id}.json"))
    }

    pub fn run_path(&self, project_hash: &str, run_id: &uuid::Uuid) -> PathBuf {
        self.project_runs_dir(project_hash)
            .join(format!("{run_id}.json"))
    }

    pub fn prompt_path(&self, project_hash: &str, prompt_id: &uuid::Uuid) -> PathBuf {
        self.prompt_dir(project_hash)
            .join(format!("{prompt_id}.json"))
    }

    pub fn index_db_path(&self) -> PathBuf {
        self.root.join("index.db")
    }

    // ── v3 event log (design §6.1) ───────────────────────────

    pub fn log_dir(&self) -> PathBuf {
        self.root.join("log")
    }

    pub fn project_log_dir(&self, project_hash: &str) -> PathBuf {
        self.log_dir().join(project_hash)
    }

    /// Canonical v3 event log for one session: one `EventEnvelope` per line,
    /// `O_APPEND`, never rewritten, never pruned.
    pub fn session_log_path(&self, project_hash: &str, session_uuid: &uuid::Uuid) -> PathBuf {
        self.project_log_dir(project_hash)
            .join(format!("{session_uuid}.gel.jsonl"))
    }

    /// Advisory lock file serializing a project's regroup+save+prune critical
    /// section across processes (concurrent Stop hooks). See ingest.
    pub fn ingest_lock_path(&self, project_hash: &str) -> PathBuf {
        self.root.join("locks").join(format!("{project_hash}.lock"))
    }

    pub fn teams_dir(&self) -> PathBuf {
        self.root.join("teams")
    }

    pub fn team_dir(&self, team: &str) -> PathBuf {
        self.teams_dir().join(team)
    }

    pub fn team_config_path(&self, team: &str) -> PathBuf {
        self.team_dir(team).join("team.json")
    }

    pub fn team_invites_path(&self, team: &str) -> PathBuf {
        self.team_dir(team).join("invites.json")
    }

    pub fn team_feed_dir(&self, team: &str) -> PathBuf {
        self.team_dir(team).join("feed")
    }

    pub fn team_peer_dir(&self, team: &str, device: &str) -> PathBuf {
        self.team_dir(team).join("peers").join(device)
    }

    pub fn team_blobs_dir(&self, team: &str) -> PathBuf {
        self.team_dir(team).join("blobs")
    }

    pub fn team_pending_dir(&self, team: &str) -> PathBuf {
        self.team_dir(team).join("pending")
    }

    pub fn team_quarantine_dir(&self, team: &str) -> PathBuf {
        self.team_dir(team).join("quarantine")
    }

    pub fn team_outbox_dir(&self, team: &str) -> PathBuf {
        self.team_dir(team).join("outbox")
    }

    // ── Temp files for atomic writes ─────────────────────────

    pub fn session_tmp_path(&self, project_hash: &str, session_id: &uuid::Uuid) -> PathBuf {
        self.project_sessions_dir(project_hash)
            .join(format!("{session_id}.json.tmp"))
    }

    pub fn run_tmp_path(&self, project_hash: &str, run_id: &uuid::Uuid) -> PathBuf {
        self.project_runs_dir(project_hash)
            .join(format!("{run_id}.json.tmp"))
    }

    pub fn prompt_tmp_path(&self, project_hash: &str, prompt_id: &uuid::Uuid) -> PathBuf {
        self.prompt_dir(project_hash)
            .join(format!("{prompt_id}.json.tmp"))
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
    #[test]
    fn approved_logbook_layout_keeps_feed_outbox_and_quarantine_separate() {
        let layout = super::StorageLayout::new("/g");
        assert_eq!(
            layout.team_feed_dir("0123456789abcdef"),
            std::path::PathBuf::from("/g/teams/0123456789abcdef/feed")
        );
        assert_eq!(
            layout.team_outbox_dir("0123456789abcdef"),
            std::path::PathBuf::from("/g/teams/0123456789abcdef/outbox")
        );
        assert_eq!(
            layout.team_quarantine_dir("0123456789abcdef"),
            std::path::PathBuf::from("/g/teams/0123456789abcdef/quarantine")
        );
        assert_eq!(
            layout.team_peer_dir("0123456789abcdef", "ed25519-device"),
            std::path::PathBuf::from("/g/teams/0123456789abcdef/peers/ed25519-device")
        );
    }
    use super::*;

    /// Env mutation is process-global; serialize the tests that touch it.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn default_location_honors_gurgeh_home_override() {
        let _guard = ENV_LOCK.lock().unwrap();
        std::env::set_var("GURGEH_HOME", "/tmp/custom-gurgeh-root");
        let layout = StorageLayout::default_location().expect("layout with GURGEH_HOME set");
        std::env::remove_var("GURGEH_HOME");
        assert_eq!(
            layout.root(),
            Path::new("/tmp/custom-gurgeh-root"),
            "GURGEH_HOME must redirect the storage root verbatim (no .gurgeh suffix)"
        );
    }

    #[test]
    fn default_location_ignores_empty_gurgeh_home() {
        let _guard = ENV_LOCK.lock().unwrap();
        let orig_home = std::env::var_os("HOME");
        std::env::set_var("GURGEH_HOME", "");
        std::env::set_var("HOME", "/tmp/home-fallback");
        let layout = StorageLayout::default_location();
        std::env::remove_var("GURGEH_HOME");
        match orig_home {
            Some(h) => std::env::set_var("HOME", h),
            None => std::env::remove_var("HOME"),
        }
        assert_eq!(
            layout.expect("layout via HOME fallback").root(),
            Path::new("/tmp/home-fallback/.gurgeh"),
            "empty GURGEH_HOME falls back to HOME/.gurgeh"
        );
    }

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
            PathBuf::from(format!("/tmp/test-gurgeh/sessions/{hash}/{id}.json"))
        );
    }
}
