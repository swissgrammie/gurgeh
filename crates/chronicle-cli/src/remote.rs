//! Remote-backend detection and per-repo configuration.
//!
//! Chronicle supports two forge backends:
//! - **GitLab** — Merge Requests, GitLab REST API (`chronicle-cli/src/gitlab.rs`).
//! - **GitHub** — Pull Requests, GitHub REST API (`chronicle-cli/src/github.rs`).
//!
//! The backend is determined by the repo's git remote URL when possible, with
//! per-repo overrides in `<repo_root>/.chronicle/config.toml`. For local-only
//! repos (no remote, or an unrecognized host), the CLI prompts the user once
//! and persists the choice in the config file.
//!
//! This module contains the pure detection + config helpers. The actual
//! `git remote get-url` invocation and the interactive prompt live in
//! `chronicle-cli/src/main.rs` so the detection logic stays unit-testable
//! without spawning subprocesses or stdin.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Which forge backend is in play for a given repo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RemoteBackend {
    GitHub,
    GitLab,
}

impl RemoteBackend {
    pub fn as_str(&self) -> &'static str {
        match self {
            RemoteBackend::GitHub => "github",
            RemoteBackend::GitLab => "gitlab",
        }
    }
}

/// Detect the forge backend from a git remote URL.
///
/// Recognizes:
/// - `https://github.com/owner/repo[.git]`
/// - `git@github.com:owner/repo.git`
/// - GitHub Enterprise hosts named `github.<company>.com` or `github.<company>.io`
/// - `https://gitlab.com/group/repo[.git]` (and subgroups)
/// - `git@gitlab.com:group/repo.git`
/// - Self-hosted GitLab hosts whose name starts with `gitlab.` (e.g. `gitlab.example.com`)
///
/// Returns `None` for unrecognized hosts (Bitbucket, Gitea, internal mirrors
/// that don't follow the naming convention, plain file paths, etc.). The
/// caller handles `None` by prompting the user or falling back to per-repo
/// config.
pub fn detect_backend_from_remote(url: &str) -> Option<RemoteBackend> {
    let lower = url.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }

    // SSH form: git@<host>:<path>
    // HTTPS form: https://<host>/<path>
    // Older SSH: ssh://git@<host>/<path>
    let host = extract_host(&lower)?;

    if host == "github.com" || is_github_enterprise_host(&host) {
        return Some(RemoteBackend::GitHub);
    }
    if host == "gitlab.com" || host.starts_with("gitlab.") {
        return Some(RemoteBackend::GitLab);
    }
    None
}

/// Pull the host substring from a git remote URL, lowercased.
fn extract_host(url_lower: &str) -> Option<String> {
    // HTTPS or any scheme://host/...
    if let Some(rest) = url_lower
        .strip_prefix("https://")
        .or_else(|| url_lower.strip_prefix("http://"))
        .or_else(|| url_lower.strip_prefix("ssh://git@"))
        .or_else(|| url_lower.strip_prefix("ssh://"))
    {
        let end = rest.find('/').unwrap_or(rest.len());
        let host = &rest[..end];
        // Strip an optional userinfo prefix like `git@host`.
        let host = host.rsplit('@').next().unwrap_or(host);
        if host.is_empty() {
            return None;
        }
        return Some(host.to_string());
    }

    // SSH shorthand: git@host:path (note the `:` rather than `/`).
    if let Some(after_at) = url_lower.strip_prefix("git@") {
        if let Some(colon_idx) = after_at.find(':') {
            let host = &after_at[..colon_idx];
            if !host.is_empty() {
                return Some(host.to_string());
            }
        }
    }

    None
}

/// GitHub Enterprise typically uses hosts named `github.<company>.com` or
/// `github.<company>.io` or sometimes `gh.<company>.com`. This is a heuristic;
/// the per-repo config file overrides for any case it misses.
fn is_github_enterprise_host(host: &str) -> bool {
    host.starts_with("github.") || host.starts_with("gh.")
}

// ─────────────────────────────────────────────────────────────────────────────
// Per-repo configuration at <repo_root>/.chronicle/config.toml
// ─────────────────────────────────────────────────────────────────────────────

/// On-disk shape for `<repo_root>/.chronicle/config.toml`.
///
/// Minimal for now — just the backend choice. Future iterations may add
/// upstream-ref overrides, project-id overrides, custom marker strings, etc.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoConfig {
    pub remote: RemoteSection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSection {
    pub backend: RemoteBackend,
}

/// Errors from config read/write.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("could not read .chronicle/config.toml: {0}")]
    Read(#[from] std::io::Error),
    #[error("could not parse .chronicle/config.toml: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("could not serialize .chronicle/config.toml: {0}")]
    Serialize(#[from] toml::ser::Error),
}

/// Errors from `resolve_backend_for` / `resolve_backend`.
#[derive(Debug, thiserror::Error)]
pub enum ResolveError {
    #[error("backend is ambiguous: {0}")]
    Ambiguous(AmbiguousReason),
    #[error("config error: {0}")]
    Config(#[from] ConfigError),
}

/// Why the backend couldn't be determined automatically — informs the
/// interactive prompt the CLI shows the user.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AmbiguousReason {
    #[error("repo has no `origin` remote configured")]
    NoRemote,
    #[error("repo's `origin` remote ({url}) is not a recognized GitHub or GitLab host")]
    UnrecognizedRemote { url: String },
}

/// Path to a repo's Chronicle config file (`<repo_root>/.chronicle/config.toml`).
pub fn repo_config_path(repo_root: &str) -> PathBuf {
    PathBuf::from(repo_root).join(".chronicle").join("config.toml")
}

/// Read the per-repo config. Returns `Ok(None)` when the file doesn't exist
/// (the common case for repos that haven't been configured yet).
pub fn read_repo_config(repo_root: &str) -> Result<Option<RepoConfig>, ConfigError> {
    let path = repo_config_path(repo_root);
    if !path.exists() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(&path)?;
    let cfg: RepoConfig = toml::from_str(&raw)?;
    Ok(Some(cfg))
}

/// Read `origin`'s remote URL via `git remote get-url origin`, or `None` if
/// the command fails (no remote configured, git not available, etc.).
pub fn read_origin_remote(repo_path: &str) -> Option<String> {
    let output = std::process::Command::new("git")
        .args(["remote", "get-url", "origin"])
        .current_dir(repo_path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// Resolve the backend for `repo_root` by reading `.chronicle/config.toml`
/// first, then falling back to parsing `origin`'s remote URL.
///
/// Returns `ResolveError::Ambiguous` when neither path produces a backend
/// (no config, no remote, or unrecognized remote). The caller is expected
/// to prompt the user and call `write_repo_config` to persist the answer.
pub fn resolve_backend(repo_path: &str) -> Result<RemoteBackend, ResolveError> {
    let remote = read_origin_remote(repo_path);
    resolve_backend_for(repo_path, remote.as_deref())
}

/// Resolve which backend to use, given a repo root and an optional remote URL.
///
/// Priority:
/// 1. `<repo_root>/.chronicle/config.toml` — if present and valid, wins.
/// 2. The supplied `remote_url`, if it matches a recognized forge.
/// 3. Otherwise [`ResolveError::Ambiguous`] with a reason that drives the
///    interactive prompt in the CLI.
///
/// This is the pure version (takes the remote URL as input); the CLI wrapper
/// `resolve_backend` calls `git remote get-url origin` to get it.
pub fn resolve_backend_for(
    repo_root: &str,
    remote_url: Option<&str>,
) -> Result<RemoteBackend, ResolveError> {
    // 1. Config wins.
    if let Some(cfg) = read_repo_config(repo_root)? {
        return Ok(cfg.remote.backend);
    }

    // 2. Try the remote URL.
    match remote_url {
        Some(url) => {
            if let Some(backend) = detect_backend_from_remote(url) {
                return Ok(backend);
            }
            Err(ResolveError::Ambiguous(AmbiguousReason::UnrecognizedRemote {
                url: url.to_string(),
            }))
        }
        None => Err(ResolveError::Ambiguous(AmbiguousReason::NoRemote)),
    }
}

/// Write the per-repo config, creating `<repo_root>/.chronicle/` if needed.
/// Overwrites any existing file at the path.
pub fn write_repo_config(repo_root: &str, backend: RemoteBackend) -> Result<(), ConfigError> {
    let path = repo_config_path(repo_root);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let cfg = RepoConfig {
        remote: RemoteSection { backend },
    };
    let raw = toml::to_string_pretty(&cfg)?;
    std::fs::write(&path, raw)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // ─── detect_backend_from_remote ────────────────────────────

    #[test]
    fn detect_github_https() {
        assert_eq!(
            detect_backend_from_remote("https://github.com/owner/repo.git"),
            Some(RemoteBackend::GitHub)
        );
        assert_eq!(
            detect_backend_from_remote("https://github.com/owner/repo"),
            Some(RemoteBackend::GitHub)
        );
    }

    #[test]
    fn detect_github_ssh() {
        assert_eq!(
            detect_backend_from_remote("git@github.com:owner/repo.git"),
            Some(RemoteBackend::GitHub)
        );
    }

    #[test]
    fn detect_github_enterprise() {
        assert_eq!(
            detect_backend_from_remote("https://github.example.com/owner/repo.git"),
            Some(RemoteBackend::GitHub)
        );
        assert_eq!(
            detect_backend_from_remote("git@github.example.com:owner/repo.git"),
            Some(RemoteBackend::GitHub)
        );
    }

    #[test]
    fn detect_gitlab_https() {
        assert_eq!(
            detect_backend_from_remote("https://gitlab.com/group/repo.git"),
            Some(RemoteBackend::GitLab)
        );
        assert_eq!(
            detect_backend_from_remote("https://gitlab.com/group/sub/repo.git"),
            Some(RemoteBackend::GitLab)
        );
    }

    #[test]
    fn detect_gitlab_ssh() {
        assert_eq!(
            detect_backend_from_remote("git@gitlab.com:group/repo.git"),
            Some(RemoteBackend::GitLab)
        );
        assert_eq!(
            detect_backend_from_remote("git@gitlab.example.com:group/sub/repo.git"),
            Some(RemoteBackend::GitLab)
        );
    }

    #[test]
    fn detect_gitlab_self_hosted_https() {
        assert_eq!(
            detect_backend_from_remote("https://gitlab.example.com/group/repo.git"),
            Some(RemoteBackend::GitLab)
        );
    }

    #[test]
    fn detect_unknown_returns_none() {
        // Bitbucket, Gitea, plain file paths, etc.
        assert_eq!(
            detect_backend_from_remote("git@bitbucket.org:owner/repo.git"),
            None
        );
        assert_eq!(
            detect_backend_from_remote("https://gitea.example.com/owner/repo.git"),
            None
        );
        assert_eq!(
            detect_backend_from_remote("/Users/me/local-only-repo.git"),
            None
        );
        assert_eq!(detect_backend_from_remote(""), None);
        assert_eq!(detect_backend_from_remote("   "), None);
    }

    #[test]
    fn detect_case_insensitive() {
        // git remote URLs are sometimes uppercased by Windows tooling.
        assert_eq!(
            detect_backend_from_remote("https://GitHub.com/owner/repo"),
            Some(RemoteBackend::GitHub)
        );
        assert_eq!(
            detect_backend_from_remote("GIT@gitlab.example.com:group/repo.git"),
            Some(RemoteBackend::GitLab)
        );
    }

    #[test]
    fn detect_malformed_returns_none_not_panic() {
        // Defensive: parser must never panic on weird input.
        assert_eq!(detect_backend_from_remote("git@:bad"), None);
        assert_eq!(detect_backend_from_remote("://"), None);
        assert_eq!(detect_backend_from_remote("ssh://"), None);
    }

    // ─── repo_config_path ──────────────────────────────────────

    #[test]
    fn repo_config_path_joins_dot_chronicle_subdir() {
        let p = repo_config_path("/Users/me/repo");
        assert!(p.ends_with(".chronicle/config.toml"));
        assert!(p.to_string_lossy().contains("/Users/me/repo/.chronicle/"));
    }

    // ─── read_repo_config + write_repo_config (round-trip on disk) ───

    #[test]
    fn read_returns_none_when_no_config_file() {
        let dir = tempfile::tempdir().unwrap();
        let result = read_repo_config(dir.path().to_str().unwrap()).unwrap();
        assert!(result.is_none());
    }

    #[test]
    fn write_then_read_round_trips_gitlab_backend() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        write_repo_config(root, RemoteBackend::GitLab).unwrap();
        let cfg = read_repo_config(root).unwrap().expect("config should exist");
        assert_eq!(cfg.remote.backend, RemoteBackend::GitLab);
    }

    #[test]
    fn write_then_read_round_trips_github_backend() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        write_repo_config(root, RemoteBackend::GitHub).unwrap();
        let cfg = read_repo_config(root).unwrap().expect("config should exist");
        assert_eq!(cfg.remote.backend, RemoteBackend::GitHub);
    }

    #[test]
    fn write_creates_dot_chronicle_directory_if_missing() {
        let dir = tempfile::tempdir().unwrap();
        let dot_chronicle = dir.path().join(".chronicle");
        assert!(!dot_chronicle.exists());
        write_repo_config(dir.path().to_str().unwrap(), RemoteBackend::GitHub).unwrap();
        assert!(dot_chronicle.exists());
        assert!(dot_chronicle.join("config.toml").exists());
    }

    #[test]
    fn write_overwrites_existing_config() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        write_repo_config(root, RemoteBackend::GitHub).unwrap();
        write_repo_config(root, RemoteBackend::GitLab).unwrap();
        let cfg = read_repo_config(root).unwrap().unwrap();
        assert_eq!(cfg.remote.backend, RemoteBackend::GitLab);
    }

    #[test]
    fn read_malformed_config_returns_parse_error() {
        let dir = tempfile::tempdir().unwrap();
        let dot = dir.path().join(".chronicle");
        std::fs::create_dir_all(&dot).unwrap();
        std::fs::write(dot.join("config.toml"), "this is not [valid toml").unwrap();
        let err = read_repo_config(dir.path().to_str().unwrap()).unwrap_err();
        assert!(matches!(err, ConfigError::Parse(_)));
    }

    #[test]
    fn config_file_contents_use_human_readable_toml() {
        // Generated config should be readable by a human (lowercase backend
        // name, no surprising serialization).
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        write_repo_config(root, RemoteBackend::GitLab).unwrap();
        let raw = std::fs::read_to_string(repo_config_path(root)).unwrap();
        assert!(raw.contains("[remote]"));
        assert!(raw.contains("backend = \"gitlab\""));
    }

    // ─── resolve_backend_for (pure: config + optional remote URL) ───

    #[test]
    fn resolve_returns_config_backend_when_present() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        write_repo_config(root, RemoteBackend::GitHub).unwrap();
        // Even with a GitLab-looking remote URL, the config wins.
        let result = resolve_backend_for(root, Some("https://gitlab.com/g/r.git")).unwrap();
        assert_eq!(result, RemoteBackend::GitHub);
    }

    #[test]
    fn resolve_falls_back_to_remote_when_no_config() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        let result =
            resolve_backend_for(root, Some("https://github.com/owner/repo.git")).unwrap();
        assert_eq!(result, RemoteBackend::GitHub);
    }

    #[test]
    fn resolve_unrecognized_remote_returns_ambiguous_unrecognized() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        let err = resolve_backend_for(root, Some("git@bitbucket.org:o/r.git")).unwrap_err();
        match err {
            ResolveError::Ambiguous(AmbiguousReason::UnrecognizedRemote { url }) => {
                assert!(url.contains("bitbucket"));
            }
            other => panic!("expected Ambiguous(UnrecognizedRemote), got {:?}", other),
        }
    }

    #[test]
    fn resolve_no_remote_returns_ambiguous_no_remote() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        let err = resolve_backend_for(root, None).unwrap_err();
        assert!(matches!(
            err,
            ResolveError::Ambiguous(AmbiguousReason::NoRemote)
        ));
    }

    #[test]
    fn resolve_malformed_config_propagates_config_error() {
        let dir = tempfile::tempdir().unwrap();
        let dot = dir.path().join(".chronicle");
        std::fs::create_dir_all(&dot).unwrap();
        std::fs::write(dot.join("config.toml"), "[not valid").unwrap();
        let err =
            resolve_backend_for(dir.path().to_str().unwrap(), Some("https://github.com/o/r"))
                .unwrap_err();
        assert!(matches!(err, ResolveError::Config(_)));
    }
}
