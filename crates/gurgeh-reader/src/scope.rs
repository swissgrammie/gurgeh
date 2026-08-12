//! Scope detection for Gurgeh's pre-push review surface.
//!
//! These helpers implement the design doc's "git-first" scope detection:
//! determine the upstream baseline, list unpushed commits on the current
//! branch, and parse Gurgeh trailers from those commits to discover
//! which Prompts have already been promoted.
//!
//! Each helper is a thin wrapper around `git` invocations; tests drive them
//! against real temp git repos (see the `tests` module). jj is intentionally
//! NOT consulted here — the design doc's outside-voice review concluded that
//! a git-first algorithm is correct for the shipped wedge; jj ancestry is a
//! fallback bookmarked for later iterations.

use std::collections::HashSet;
use std::process::Command;

use uuid::Uuid;

use crate::git::parse_gurgeh_trailers;

/// The environment variable the author can set to override `origin/main`
/// as the upstream baseline. Per the design doc edge cases (forked remotes,
/// renamed default branches).
pub const UPSTREAM_REF_ENV: &str = "GURGEH_UPSTREAM_REF";

/// The default upstream ref used when the env var is unset.
pub const DEFAULT_UPSTREAM_REF: &str = "origin/main";

/// Errors surfaced by scope detection. These are intentionally prescriptive:
/// the design doc says "surface a clear error" rather than silently falling
/// back when the upstream baseline cannot be determined.
#[derive(Debug, thiserror::Error)]
pub enum ScopeError {
    /// The configured upstream ref does not exist or `git merge-base` failed.
    /// The hint is the verbatim instruction to surface to the user.
    #[error("no upstream baseline available; {hint}")]
    NoUpstreamBaseline { upstream_ref: String, hint: String },

    /// `repo_path` is not inside a git repository, or git is not on the PATH.
    #[error("git not available or path is not inside a git repository: {0}")]
    GitNotAvailable(String),

    /// Any other git invocation failure.
    #[error("git command failed: {0}")]
    GitCommandFailed(String),
}

/// Read `GURGEH_UPSTREAM_REF` from the environment, falling back to
/// `origin/main` when unset or empty.
pub fn upstream_ref_from_env() -> String {
    std::env::var(UPSTREAM_REF_ENV)
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_UPSTREAM_REF.to_string())
}

/// Run a git command in `repo_path` and return stdout on success.
fn run_git(repo_path: &str, args: &[&str]) -> Result<String, ScopeError> {
    let output = Command::new("git")
        .args(args)
        .current_dir(repo_path)
        .output()
        .map_err(|e| ScopeError::GitNotAvailable(format!("{repo_path}: {e}")))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(ScopeError::GitCommandFailed(stderr.trim().to_string()));
    }

    Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Resolve the upstream baseline for the given repo.
///
/// Returns `(upstream_ref, merge_base_sha)` on success.
///
/// The algorithm: read `GURGEH_UPSTREAM_REF` (or `origin/main` default),
/// run `git merge-base @ <upstream_ref>`. On failure, return
/// `ScopeError::NoUpstreamBaseline` with a hint instructing the user how to
/// recover (run `git fetch origin` or set the env var).
pub fn resolve_upstream_baseline(repo_path: &str) -> Result<(String, String), ScopeError> {
    let upstream_ref = upstream_ref_from_env();

    let merge_base = Command::new("git")
        .args(["merge-base", "@", &upstream_ref])
        .current_dir(repo_path)
        .output()
        .map_err(|e| ScopeError::GitNotAvailable(format!("{repo_path}: {e}")))?;

    if !merge_base.status.success() {
        let hint = format!(
            "run `git fetch origin` or set {UPSTREAM_REF_ENV} to a ref that exists locally (tried `{upstream_ref}`)"
        );
        return Err(ScopeError::NoUpstreamBaseline { upstream_ref, hint });
    }

    let sha = String::from_utf8_lossy(&merge_base.stdout)
        .trim()
        .to_string();

    if sha.is_empty() {
        let hint = format!(
            "run `git fetch origin` or set {UPSTREAM_REF_ENV} (merge-base produced no output)"
        );
        return Err(ScopeError::NoUpstreamBaseline { upstream_ref, hint });
    }

    Ok((upstream_ref, sha))
}

/// Enumerate unpushed commits on the current branch as a `Vec<sha>`.
///
/// Implements `git rev-list <baseline>..HEAD` — each line is one full
/// commit SHA. Order is reverse-chronological (most recent first), matching
/// `git log` defaults; callers that need chronological order should reverse
/// the vec.
pub fn list_unpushed_commits(repo_path: &str, baseline: &str) -> Result<Vec<String>, ScopeError> {
    let range = format!("{baseline}..HEAD");
    let stdout = run_git(repo_path, &["rev-list", &range])?;
    Ok(stdout
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect())
}

/// Read the full commit message body for `sha`.
///
/// Equivalent to `git show -s --format=%B <sha>`.
pub fn commit_message(repo_path: &str, sha: &str) -> Result<String, ScopeError> {
    run_git(repo_path, &["show", "-s", "--format=%B", sha])
}

/// Parse Gurgeh-Prompt trailers from every unpushed commit and return the
/// set of Prompt UUIDs that have already been promoted.
///
/// Uses `git_first` semantics — does NOT consult jj. If a trailer parses to
/// something that isn't a UUID (older Gurgeh versions used non-UUID ids),
/// it is silently skipped; the storage query will treat such prompts as
/// "still uncommitted," which is the safer failure mode.
#[allow(
    clippy::excessive_nesting,
    reason = "sequential guard chain over session events"
)]
pub fn collect_promoted_prompt_ids(
    repo_path: &str,
    baseline: &str,
) -> Result<HashSet<Uuid>, ScopeError> {
    let commits = list_unpushed_commits(repo_path, baseline)?;
    let mut ids = HashSet::new();
    for sha in &commits {
        let msg = commit_message(repo_path, sha)?;
        let (prompt_id, _session_id) = parse_gurgeh_trailers(&msg);
        if let Some(raw) = prompt_id {
            // The trailer can carry one or many UUIDs (per the design doc's
            // template: `Gurgeh-Prompt: uuid1, uuid2`). Split on commas
            // and try to parse each.
            for piece in raw.split(',') {
                let piece = piece.trim();
                if piece.is_empty() {
                    continue;
                }
                if let Ok(uuid) = Uuid::parse_str(piece) {
                    ids.insert(uuid);
                }
            }
        }
    }
    Ok(ids)
}

/// Return the current branch name, or `None` for detached HEAD.
pub fn current_branch(repo_path: &str) -> Option<String> {
    let output = Command::new("git")
        .args(["symbolic-ref", "--short", "HEAD"])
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

/// Return the absolute path to the repo's top-level directory, or `None` if
/// the path is not inside a git repo.
pub fn repo_root(repo_path: &str) -> Option<String> {
    let output = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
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

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    reason = "test fixtures with known shapes — positional/counter assertion idiom (same shape as the tests/*.rs per-file allows, report §4.1 item 4)"
)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::process::Command;
    use tempfile::TempDir;

    // ─────────────────────────────────────────────────────────────
    // Test helpers — same pattern as crates/gurgeh-cli/src/commit.rs
    // ─────────────────────────────────────────────────────────────

    fn run(repo: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(repo)
            .status()
            .expect("git should run");
        assert!(status.success(), "git {args:?} failed in {repo:?}");
    }

    fn init_repo() -> TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path();
        run(path, &["init", "-q", "-b", "main"]);
        run(path, &["config", "user.email", "test@gurgeh.local"]);
        run(path, &["config", "user.name", "Gurgeh Test"]);
        run(path, &["config", "commit.gpgsign", "false"]);
        run(path, &["commit", "--allow-empty", "-q", "-m", "initial"]);
        dir
    }

    /// Init a repo with a fake `origin/main` ref pointing at the initial commit.
    /// Cheaper than running an actual git remote clone.
    fn init_repo_with_origin_main() -> TempDir {
        let dir = init_repo();
        let path = dir.path();
        // Seed a synthetic refs/remotes/origin/main pointing at HEAD.
        let head_sha = String::from_utf8_lossy(
            &Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(path)
                .output()
                .expect("rev-parse")
                .stdout,
        )
        .trim()
        .to_string();
        run(path, &["update-ref", "refs/remotes/origin/main", &head_sha]);
        dir
    }

    fn commit_with_message(repo: &Path, msg: &str) -> String {
        run(repo, &["commit", "--allow-empty", "-q", "-m", msg]);
        String::from_utf8_lossy(
            &Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(repo)
                .output()
                .expect("rev-parse")
                .stdout,
        )
        .trim()
        .to_string()
    }

    // ─────────────────────────────────────────────────────────────
    // upstream_ref_from_env
    // ─────────────────────────────────────────────────────────────

    /// Test moves env var; serialize via a process-local mutex to avoid
    /// races with sibling env-touching tests in this module.
    static ENV_MUTEX: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn upstream_ref_default_is_origin_main() {
        let _g = ENV_MUTEX.lock().unwrap();
        std::env::remove_var(UPSTREAM_REF_ENV);
        assert_eq!(upstream_ref_from_env(), "origin/main");
    }

    #[test]
    fn upstream_ref_env_override() {
        let _g = ENV_MUTEX.lock().unwrap();
        std::env::set_var(UPSTREAM_REF_ENV, "upstream/develop");
        assert_eq!(upstream_ref_from_env(), "upstream/develop");
        std::env::remove_var(UPSTREAM_REF_ENV);
    }

    #[test]
    fn upstream_ref_empty_env_falls_back_to_default() {
        let _g = ENV_MUTEX.lock().unwrap();
        std::env::set_var(UPSTREAM_REF_ENV, "  ");
        assert_eq!(upstream_ref_from_env(), "origin/main");
        std::env::remove_var(UPSTREAM_REF_ENV);
    }

    // ─────────────────────────────────────────────────────────────
    // resolve_upstream_baseline
    // ─────────────────────────────────────────────────────────────

    #[test]
    fn resolve_upstream_baseline_succeeds_when_origin_main_present() {
        let _g = ENV_MUTEX.lock().unwrap();
        std::env::remove_var(UPSTREAM_REF_ENV);
        let dir = init_repo_with_origin_main();
        let path = dir.path().to_str().unwrap();
        let (upstream, sha) = resolve_upstream_baseline(path).expect("baseline");
        assert_eq!(upstream, "origin/main");
        assert_eq!(sha.len(), 40, "merge-base should return a full SHA");
    }

    /// AM-09: stale or missing origin/main → clear, prescriptive error.
    #[test]
    fn resolve_upstream_baseline_errors_when_origin_main_missing() {
        let _g = ENV_MUTEX.lock().unwrap();
        std::env::remove_var(UPSTREAM_REF_ENV);
        let dir = init_repo();
        let path = dir.path().to_str().unwrap();
        let err = resolve_upstream_baseline(path).expect_err("must fail without origin/main");
        match err {
            ScopeError::NoUpstreamBaseline { upstream_ref, hint } => {
                assert_eq!(upstream_ref, "origin/main");
                assert!(
                    hint.contains("git fetch origin") || hint.contains(UPSTREAM_REF_ENV),
                    "hint must be prescriptive, got: {hint}"
                );
            }
            other => panic!("wrong error variant: {other:?}"),
        }
    }

    /// AM-10: `GURGEH_UPSTREAM_REF` env var override is honored.
    #[test]
    fn resolve_upstream_baseline_honors_env_override() {
        let _g = ENV_MUTEX.lock().unwrap();
        let dir = init_repo();
        let path = dir.path();

        // Make a different ref (refs/remotes/upstream/main) point at HEAD.
        let head_sha = String::from_utf8_lossy(
            &Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(path)
                .output()
                .expect("rev-parse")
                .stdout,
        )
        .trim()
        .to_string();
        run(
            path,
            &["update-ref", "refs/remotes/upstream/main", &head_sha],
        );

        std::env::set_var(UPSTREAM_REF_ENV, "upstream/main");
        let (upstream, sha) =
            resolve_upstream_baseline(path.to_str().unwrap()).expect("env override must work");
        assert_eq!(upstream, "upstream/main");
        assert_eq!(sha, head_sha);
        std::env::remove_var(UPSTREAM_REF_ENV);
    }

    // ─────────────────────────────────────────────────────────────
    // list_unpushed_commits
    // ─────────────────────────────────────────────────────────────

    #[test]
    fn list_unpushed_commits_empty_when_no_extra_commits() {
        let dir = init_repo_with_origin_main();
        let path = dir.path().to_str().unwrap();
        let baseline = String::from_utf8_lossy(
            &Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(path)
                .output()
                .expect("rev-parse")
                .stdout,
        )
        .trim()
        .to_string();
        let commits = list_unpushed_commits(path, &baseline).expect("list");
        assert!(commits.is_empty());
    }

    #[test]
    fn list_unpushed_commits_returns_branch_only_commits() {
        let dir = init_repo_with_origin_main();
        let path = dir.path();
        let baseline = String::from_utf8_lossy(
            &Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(path)
                .output()
                .expect("rev-parse")
                .stdout,
        )
        .trim()
        .to_string();
        let sha1 = commit_with_message(path, "first unpushed");
        let sha2 = commit_with_message(path, "second unpushed");
        let commits = list_unpushed_commits(path.to_str().unwrap(), &baseline).expect("list");
        assert_eq!(commits.len(), 2);
        // rev-list defaults to most-recent-first.
        assert_eq!(commits[0], sha2);
        assert_eq!(commits[1], sha1);
    }

    // ─────────────────────────────────────────────────────────────
    // commit_message + collect_promoted_prompt_ids
    // ─────────────────────────────────────────────────────────────

    #[test]
    fn commit_message_returns_full_body() {
        let dir = init_repo_with_origin_main();
        let path = dir.path();
        let body = "feat: do thing\n\nMore detail.\n\nGurgeh-Prompt: 11111111-1111-1111-1111-111111111111\n";
        let sha = commit_with_message(path, body);
        let got = commit_message(path.to_str().unwrap(), &sha).expect("show");
        assert!(got.contains("feat: do thing"));
        assert!(got.contains("Gurgeh-Prompt: 11111111-1111-1111-1111-111111111111"));
    }

    /// AM-08: rebased branch — SHAs change; trailer parsing on new SHAs still
    /// reconstructs the Prompt set.
    #[test]
    fn collect_promoted_prompt_ids_survives_rebase() {
        let dir = init_repo_with_origin_main();
        let path = dir.path();
        let baseline = String::from_utf8_lossy(
            &Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(path)
                .output()
                .expect("rev-parse")
                .stdout,
        )
        .trim()
        .to_string();

        let prompt_a = "11111111-1111-1111-1111-111111111111";
        let prompt_b = "22222222-2222-2222-2222-222222222222";

        commit_with_message(
            path,
            &format!("feat A\n\nGurgeh-Prompt: {prompt_a}\nGurgeh-Session: aaa\n"),
        );
        commit_with_message(
            path,
            &format!("feat B\n\nGurgeh-Prompt: {prompt_b}\nGurgeh-Session: bbb\n"),
        );

        let before =
            collect_promoted_prompt_ids(path.to_str().unwrap(), &baseline).expect("before");
        assert_eq!(before.len(), 2);

        // Rebase the two commits to themselves (no-op rebase that rewrites
        // SHAs because of timestamps). We approximate this by amending the
        // top commit, which is enough to change its SHA.
        run(path, &["commit", "--amend", "--no-edit", "--allow-empty"]);

        let after = collect_promoted_prompt_ids(path.to_str().unwrap(), &baseline).expect("after");
        // The set is keyed on the trailer values, NOT the SHAs, so it must
        // still contain both prompt UUIDs.
        assert_eq!(after.len(), 2);
        assert!(after.contains(&Uuid::parse_str(prompt_a).unwrap()));
        assert!(after.contains(&Uuid::parse_str(prompt_b).unwrap()));
    }

    #[test]
    fn collect_promoted_prompt_ids_handles_multi_uuid_trailer() {
        let dir = init_repo_with_origin_main();
        let path = dir.path();
        let baseline = String::from_utf8_lossy(
            &Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(path)
                .output()
                .expect("rev-parse")
                .stdout,
        )
        .trim()
        .to_string();
        let a = "11111111-1111-1111-1111-111111111111";
        let b = "22222222-2222-2222-2222-222222222222";
        commit_with_message(
            path,
            &format!("feat: combo\n\nGurgeh-Prompt: {a}, {b}\nGurgeh-Session: s\n"),
        );
        let ids = collect_promoted_prompt_ids(path.to_str().unwrap(), &baseline).expect("collect");
        assert_eq!(ids.len(), 2);
        assert!(ids.contains(&Uuid::parse_str(a).unwrap()));
        assert!(ids.contains(&Uuid::parse_str(b).unwrap()));
    }

    #[test]
    fn collect_promoted_prompt_ids_skips_non_uuid_trailer_values() {
        let dir = init_repo_with_origin_main();
        let path = dir.path();
        let baseline = String::from_utf8_lossy(
            &Command::new("git")
                .args(["rev-parse", "HEAD"])
                .current_dir(path)
                .output()
                .expect("rev-parse")
                .stdout,
        )
        .trim()
        .to_string();
        commit_with_message(
            path,
            "feat: legacy\n\nGurgeh-Prompt: not-a-uuid\nGurgeh-Session: s\n",
        );
        let ids = collect_promoted_prompt_ids(path.to_str().unwrap(), &baseline).expect("collect");
        assert!(ids.is_empty());
    }

    #[test]
    fn current_branch_returns_main_after_init() {
        let dir = init_repo();
        let path = dir.path().to_str().unwrap();
        let branch = current_branch(path).expect("branch present");
        assert_eq!(branch, "main");
    }

    #[test]
    fn repo_root_returns_top_level() {
        let dir = init_repo();
        let path = dir.path();
        let canonical = std::fs::canonicalize(path).expect("canonical");
        let canonical_str = canonical.to_string_lossy().to_string();
        let root = repo_root(path.to_str().unwrap()).expect("root");
        // Compare via canonicalize because git also canonicalizes (resolves
        // /private/var ↔ /var on macOS, /tmp symlinks, etc.).
        let resolved = std::fs::canonicalize(&root)
            .expect("canon root")
            .to_string_lossy()
            .to_string();
        assert_eq!(resolved, canonical_str);
    }
}
