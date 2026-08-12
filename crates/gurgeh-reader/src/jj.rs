//! jj (Jujutsu) reader: extract commits, diffs, and attribution from jj history.
//!
//! - Per-session: extract JjChange structs for the session's time range.
//! - Per-run: compute aggregate diff from run start to run end.
//! - Agent Team attribution: match changed files to teammate file ownership globs.
//! - Graceful degradation when jj is not available.

use std::process::Command;

use chrono::{DateTime, Utc};
use globset::{Glob, GlobSet, GlobSetBuilder};
use uuid::Uuid;

use gurgeh_schema::{DiffHunk, DiffSource, JjChange, RunTeamInfo, Session};

use crate::error::{ReaderError, Result};

// ─────────────────────────────────────────────────────────────
// jj availability check
// ─────────────────────────────────────────────────────────────

/// Outcome of probing jj for a project directory.
///
/// Carried through ingest results so the CLI (and later the dashboard/API)
/// can name the degradation instead of silently dropping snapshot detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JjStatus {
    /// The jj binary runs and `repo_path` is inside a jj workspace.
    Available,
    /// The jj binary could not be spawned (not installed / not on PATH).
    BinaryMissing,
    /// jj runs, but `repo_path` is not inside a jj workspace (e.g. a
    /// git-only repo without `jj git init --colocate`).
    NotAJjRepo,
}

impl JjStatus {
    /// True only when snapshot-level jj detail can be extracted.
    pub fn is_available(self) -> bool {
        self == JjStatus::Available
    }
}

/// Probe jj for `repo_path`, distinguishing a missing binary from a
/// directory that simply isn't a jj workspace.
pub fn jj_status(repo_path: &str) -> JjStatus {
    // A nonexistent dir makes `Command::current_dir` fail with NotFound —
    // indistinguishable from a missing binary — so rule it out first.
    if !std::path::Path::new(repo_path).is_dir() {
        return JjStatus::NotAJjRepo;
    }
    match Command::new("jj")
        .args(["log", "--no-graph", "-r", "@", "--limit", "1"])
        .current_dir(repo_path)
        .output()
    {
        Ok(o) if o.status.success() => JjStatus::Available,
        // jj ran but errored: it exists, this just isn't a jj workspace
        // (or the workspace is broken — either way, no snapshot detail).
        Ok(_) => JjStatus::NotAJjRepo,
        // Spawn failure: the binary itself is missing/unrunnable.
        Err(_) => JjStatus::BinaryMissing,
    }
}

/// Check if jj is available and the cwd is a jj repo.
pub fn is_jj_available(repo_path: &str) -> bool {
    jj_status(repo_path).is_available()
}

// ─────────────────────────────────────────────────────────────
// Per-session: extract JjChanges
// ─────────────────────────────────────────────────────────────

/// Extract jj changes within a session's time range.
// Bounded chrono arithmetic: window widening by 1s cannot overflow.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "bounded chrono window widening (1s)"
)]
pub fn extract_session_changes(
    repo_path: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<Vec<JjChange>> {
    if !is_jj_available(repo_path) {
        return Ok(Vec::new());
    }

    // jj's revset date parser rejects fractional seconds (chrono's default
    // to_rfc3339 output ⇒ "Invalid date pattern" on every query — silently
    // eaten by the graceful-degradation path). Truncate to whole seconds:
    // floor the start, ceil the end so the window never narrows.
    let start_str = start.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
    let end_str =
        (end + chrono::Duration::seconds(1)).to_rfc3339_opts(chrono::SecondsFormat::Secs, true);

    let revset =
        format!("committer_date(after:\"{start_str}\") & committer_date(before:\"{end_str}\")");

    let template = r#"change_id ++ "\t" ++ commit_id ++ "\t" ++ description.first_line() ++ "\t" ++ committer.timestamp() ++ "\n""#;

    let output = run_jj_command(
        repo_path,
        &["log", "--no-graph", "-T", template, "-r", &revset],
    )?;

    let mut changes = Vec::new();
    for line in output.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        if let Some(change) = parse_jj_log_line(line, repo_path)? {
            changes.push(change);
        }
    }

    Ok(changes)
}

/// Parse a jj template timestamp. jj emits "2026-07-14 11:04:22.000 +02:00";
/// RFC3339 is accepted too, defensively. `None` = unparseable.
fn parse_jj_timestamp(s: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .ok()
        .or_else(|| chrono::DateTime::parse_from_str(s, "%Y-%m-%d %H:%M:%S%.3f %z").ok())
        .map(|dt| dt.with_timezone(&Utc))
}

/// Parse a single line from jj log output.
fn parse_jj_log_line(line: &str, repo_path: &str) -> Result<Option<JjChange>> {
    let parts = line.splitn(4, '\t').collect::<Vec<_>>();
    let [change_id, commit_id, description, timestamp, ..] = parts.as_slice() else {
        return Ok(None);
    };

    let change_id = change_id.to_string();
    let commit_id = commit_id.to_string();
    let description = description.to_string();
    let timestamp = parse_jj_timestamp(timestamp).unwrap_or_else(Utc::now);

    // Get diff for this change
    let (files, lines_added, lines_removed) = extract_change_diff(repo_path, &change_id)?;

    Ok(Some(JjChange {
        change_id,
        commit_id,
        description,
        timestamp,
        files,
        lines_added,
        lines_removed,
        attributed_session_id: None,
        task_id: None,
        repo_root: None,
    }))
}

/// Extract diff info for a specific change.
#[allow(
    clippy::excessive_nesting,
    clippy::arithmetic_side_effects,
    reason = "sequential guard chain over diff lines; +/- counters bounded by diff size"
)]
fn extract_change_diff(repo_path: &str, change_id: &str) -> Result<(Vec<String>, u32, u32)> {
    let output = run_jj_command(repo_path, &["diff", "-r", change_id, "--git"])?;

    let mut files = Vec::new();
    let mut lines_added: u32 = 0;
    let mut lines_removed: u32 = 0;

    for line in output.lines() {
        if let Some(path) = line.strip_prefix("diff --git a/") {
            // "diff --git a/foo b/foo" → extract "foo"
            if let Some(b_idx) = path.find(" b/") {
                let file = &path[..b_idx];
                if !files.contains(&file.to_string()) {
                    files.push(file.to_string());
                }
            }
        } else if line.starts_with('+') && !line.starts_with("+++") {
            lines_added += 1;
        } else if line.starts_with('-') && !line.starts_with("---") {
            lines_removed += 1;
        }
    }

    Ok((files, lines_added, lines_removed))
}

// ─────────────────────────────────────────────────────────────
// Per-run: aggregate diff
// ─────────────────────────────────────────────────────────────

/// Compute the aggregate diff for a run (from first change before run start to last change).
pub fn aggregate_run_diff(repo_path: &str, all_changes: &[JjChange]) -> Result<Vec<DiffHunk>> {
    if all_changes.is_empty() || !is_jj_available(repo_path) {
        return Ok(Vec::new());
    }

    // Range by topology, not timestamps: jj/git timestamps are second-
    // precision, so same-second commits tie and a timestamp sort can pick an
    // inverted (empty) range. roots()/heads() of the change set are exact.
    // In jj, the parent operator is `-`, not `~`.
    let set = all_changes
        .iter()
        .map(|c| c.change_id.as_str())
        .collect::<Vec<_>>()
        .join("|");
    let from_rev = format!("roots({set})-");
    let to_rev = format!("heads({set})");

    let output = run_jj_command(
        repo_path,
        &["diff", "--from", &from_rev, "--to", &to_rev, "--git"],
    )?;

    Ok(parse_git_diff_into_hunks(&output))
}

/// Group changes by the repo they came from (multi-repo workspace sessions,
/// ITW-63): tagged changes bucket under their `repo_root`, legacy/untagged
/// ones under `fallback_root` (the prompt/run `repo_root`). Groups are sorted
/// by root for stable section ordering; order within a group is preserved.
pub fn group_changes_by_root(
    fallback_root: &str,
    changes: &[JjChange],
) -> Vec<(String, Vec<JjChange>)> {
    let mut map: std::collections::BTreeMap<String, Vec<JjChange>> =
        std::collections::BTreeMap::new();
    for change in changes {
        let root = change
            .repo_root
            .clone()
            .unwrap_or_else(|| fallback_root.to_string());
        map.entry(root).or_default().push(change.clone());
    }
    map.into_iter().collect()
}

/// Multi-root aggregate diff: one `aggregate_run_diff` per repo group. Roots
/// without jj (or with nothing to show) are skipped — degradation stays
/// per-root, never all-or-nothing.
pub fn aggregate_multi_root_diff(
    fallback_root: &str,
    changes: &[JjChange],
) -> Vec<(String, Vec<DiffHunk>)> {
    group_changes_by_root(fallback_root, changes)
        .into_iter()
        .filter_map(|(root, group)| match aggregate_run_diff(&root, &group) {
            Ok(hunks) if !hunks.is_empty() => Some((root, hunks)),
            _ => None,
        })
        .collect()
}

/// Multi-root per-commit diffs: one `per_commit_diffs` per repo group, each
/// commit tagged with its root, merged back into one timestamp-sorted list.
pub fn per_commit_diffs_multi_root(fallback_root: &str, changes: &[JjChange]) -> Vec<CommitDiff> {
    let mut commits: Vec<CommitDiff> = Vec::new();
    for (root, group) in group_changes_by_root(fallback_root, changes) {
        let mut root_commits = per_commit_diffs(&root, &group);
        for commit in &mut root_commits {
            commit.repo_root = Some(root.clone());
        }
        commits.extend(root_commits);
    }
    commits.sort_by_key(|c| c.timestamp);
    commits
}

/// Compute per-commit diffs for a set of jj changes.
/// Returns a vec of (JjChange metadata, hunks) tuples, one per commit.
pub fn per_commit_diffs(repo_path: &str, all_changes: &[JjChange]) -> Vec<CommitDiff> {
    if all_changes.is_empty() || !is_jj_available(repo_path) {
        return Vec::new();
    }

    let mut sorted: Vec<&JjChange> = all_changes.iter().collect();
    sorted.sort_by_key(|c| c.timestamp);

    let mut results = Vec::new();
    for change in &sorted {
        let output = run_jj_command(repo_path, &["diff", "-r", &change.change_id, "--git"])
            .unwrap_or_default();
        let hunks = parse_git_diff_into_hunks(&output);

        results.push(CommitDiff {
            change_id: change.change_id.clone(),
            commit_id: change.commit_id.clone(),
            description: change.description.clone(),
            timestamp: change.timestamp,
            files: change.files.clone(),
            lines_added: change.lines_added,
            lines_removed: change.lines_removed,
            hunks,
            repo_root: None,
        });
    }

    results
}

/// A single jj commit with its diff hunks.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CommitDiff {
    pub change_id: String,
    pub commit_id: String,
    pub description: String,
    pub timestamp: DateTime<Utc>,
    pub files: Vec<String>,
    pub lines_added: u32,
    pub lines_removed: u32,
    pub hunks: Vec<DiffHunk>,
    /// Repo this commit belongs to (multi-repo workspace sessions, ITW-63).
    /// `None` = single-root capture via [`per_commit_diffs`].
    pub repo_root: Option<String>,
}

/// Parse a git-format diff into `DiffHunk` structs.
fn parse_git_diff_into_hunks(diff_output: &str) -> Vec<DiffHunk> {
    let mut hunks = Vec::new();
    let mut current_path = String::new();
    let mut current_diff = String::new();

    for line in diff_output.lines() {
        if line.starts_with("diff --git") {
            // Save previous hunk
            if !current_path.is_empty() {
                hunks.push(DiffHunk {
                    path: current_path.clone(),
                    diff: current_diff.clone(),
                    source: DiffSource::Jj,
                });
            }

            // Extract path from "diff --git a/path b/path"
            current_path = line
                .strip_prefix("diff --git a/")
                .and_then(|rest| rest.find(" b/").map(|i| rest[..i].to_string()))
                .unwrap_or_default();
            current_diff = String::new();
            current_diff.push_str(line);
            current_diff.push('\n');
        } else {
            current_diff.push_str(line);
            current_diff.push('\n');
        }
    }

    // Save last hunk
    if !current_path.is_empty() {
        hunks.push(DiffHunk {
            path: current_path,
            diff: current_diff,
            source: DiffSource::Jj,
        });
    }

    hunks
}

// ─────────────────────────────────────────────────────────────
// Agent Team attribution
// ─────────────────────────────────────────────────────────────

/// Attribute jj changes to team members based on file ownership globs.
#[allow(
    clippy::excessive_nesting,
    reason = "sequential guard chain over change files and owner matchers"
)]
pub fn attribute_team_changes(
    changes: &mut [JjChange],
    team_info: &RunTeamInfo,
    sessions: &[Session],
) {
    // Build glob matchers for each teammate
    let mut matchers: Vec<(Uuid, GlobSet)> = Vec::new();

    for teammate in &team_info.teammates {
        if let Some(ref pattern) = teammate.file_ownership {
            if let Ok(glob) = Glob::new(pattern) {
                let mut builder = GlobSetBuilder::new();
                builder.add(glob);
                if let Ok(set) = builder.build() {
                    matchers.push((teammate.session_id, set));
                }
            }
        }
    }

    for change in changes.iter_mut() {
        if change.files.is_empty() {
            continue;
        }

        let mut matched_owners: std::collections::HashSet<Uuid> = std::collections::HashSet::new();

        for file in &change.files {
            for (session_id, glob_set) in &matchers {
                if glob_set.is_match(file) {
                    matched_owners.insert(*session_id);
                }
            }
        }

        change.attributed_session_id = match matched_owners.iter().next() {
            Some(owner) if matched_owners.len() == 1 => Some(*owner),
            None => {
                // Fallback: attribute to lead
                Some(team_info.lead_session_id)
            }
            Some(_) => {
                // Multiple owners: try description-based fallback, else lead
                Some(fallback_attribution(change, sessions, team_info))
            }
        };
    }
}

/// Fallback attribution: match commit description or timestamp proximity.
// Timestamp-window arithmetic is bounded chrono math.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "bounded chrono window math (midpoint/distance)"
)]
fn fallback_attribution(change: &JjChange, sessions: &[Session], team_info: &RunTeamInfo) -> Uuid {
    // Check commit description for file paths matching ownership
    let desc_lower = change.description.to_lowercase();

    for teammate in &team_info.teammates {
        if let Some(ref ownership) = teammate.file_ownership {
            // If the ownership pattern prefix appears in description
            let prefix = ownership.trim_end_matches("/**").trim_end_matches("/*");
            if desc_lower.contains(&prefix.to_lowercase()) {
                return teammate.session_id;
            }
        }
    }

    // Timestamp proximity: find the session whose active window is closest
    let mut best: Option<(Uuid, i64)> = None;
    for session in sessions {
        if session.started_at <= change.timestamp && change.timestamp <= session.ended_at {
            let mid = session.started_at + (session.ended_at - session.started_at) / 2;
            let distance = (change.timestamp - mid).num_seconds().abs();
            if best.is_none_or(|(_, best_distance)| distance < best_distance) {
                best = Some((session.id, distance));
            }
        }
    }

    if let Some((sid, _)) = best {
        return sid;
    }

    // Truly ambiguous: attribute to lead
    team_info.lead_session_id
}

// ─────────────────────────────────────────────────────────────
// Merge with JSONL data
// ─────────────────────────────────────────────────────────────

/// Merge jj changes into sessions (by time range), multi-root aware
/// (ITW-62): each session's repo roots are discovered from its changed
/// files (plus the project cwd), the window query runs once per root, and
/// every extracted change is tagged with the root it came from.
///
/// Returns the aggregate [`JjStatus`] across all probed roots so callers can
/// report the degradation instead of silently losing snapshot detail
/// (`BinaryMissing` > `NotAJjRepo` > `Available` — any missing binary wins;
/// any non-jj root still deserves the colocate nudge). When nothing is
/// discovered the probe falls back to the project path, exactly the legacy
/// single-root behavior.
#[allow(
    clippy::excessive_nesting,
    clippy::arithmetic_side_effects,
    reason = "sequential guard chain over changes and sessions; bounded chrono window math"
)]
pub fn merge_jj_into_sessions(sessions: &mut [Session], repo_path: &str) -> JjStatus {
    // Roots repeat across sessions of one project; probe each root once.
    let mut status_cache: std::collections::HashMap<String, JjStatus> =
        std::collections::HashMap::new();
    let probe = |root: &str, cache: &mut std::collections::HashMap<String, JjStatus>| {
        *cache
            .entry(root.to_string())
            .or_insert_with(|| jj_status(root))
    };

    for session in sessions.iter_mut() {
        // Timestamp-fallback guard (audit §5.3 / itw18-h5): when any record's
        // timestamp was unparseable and fell back to ingest-time `Utc::now()`,
        // the session's time window is fabricated — matching jj commits
        // against it would attribute gurgeh's own ingest probe amending `@`
        // and any concurrent human work (the itw18 jdk17 case). Such sessions
        // get no jj extraction: no jj_changes, no repo_roots, and therefore
        // never enter the VCS-baseline unexplained-changes lane.
        if session.timestamps_fell_back {
            continue;
        }
        let files: Vec<String> = session
            .files_changed
            .iter()
            .map(|f| f.path.clone())
            .collect();
        let roots = crate::workspace::discover_repo_roots(repo_path, &files);

        // Grace period past ended_at: uncommitted work only becomes a jj
        // snapshot when ingest's own probe amends @ — always AFTER the turn
        // ended (Stop-hook spawn latency). A strict window would miss every
        // working-copy change of a hook-captured turn. 60s is far above hook
        // latency while staying well under human turnaround between prompts.
        let window_end = session.ended_at + chrono::Duration::seconds(60);

        let mut changes: Vec<JjChange> = Vec::new();
        for root in &roots {
            if !probe(root, &mut status_cache).is_available() {
                continue;
            }
            if let Ok(mut root_changes) =
                extract_session_changes(root, session.started_at, window_end)
            {
                for change in &mut root_changes {
                    change.repo_root = Some(root.clone());
                }
                changes.extend(root_changes);
            } else {
                // Graceful degradation: this root contributes nothing.
            }
        }
        changes.sort_by_key(|c| c.timestamp);
        session.jj_changes = changes;
        session.repo_roots = roots;
    }

    if status_cache.is_empty() {
        // No repo found near the cwd or any changed file (or no sessions):
        // probe the project path so the degradation is named the same way it
        // always was for a repo-less project.
        return jj_status(repo_path);
    }
    let statuses: Vec<JjStatus> = status_cache.into_values().collect();
    if statuses.contains(&JjStatus::BinaryMissing) {
        JjStatus::BinaryMissing
    } else if statuses.contains(&JjStatus::NotAJjRepo) {
        JjStatus::NotAJjRepo
    } else {
        JjStatus::Available
    }
}

// ─────────────────────────────────────────────────────────────
// jj command runner
// ─────────────────────────────────────────────────────────────

fn run_jj_command(repo_path: &str, args: &[&str]) -> Result<String> {
    let output = Command::new("jj")
        .args(args)
        .current_dir(repo_path)
        .output()
        .map_err(|e| ReaderError::JjNotAvailable(e.to_string()))?;

    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).to_string();
        return Err(ReaderError::JjCommandFailed(stderr));
    }

    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

// ─────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────

#[cfg(test)]
// Skip-notices ("jj binary not installed") are deliberately printed to
// stderr so a skipped test is visible in CI logs; test fixtures use
// positional/counter idioms.
#[allow(
    clippy::print_stderr,
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    reason = "test skip notices for machines without jj; test fixtures with known shapes"
)]
mod tests {
    use super::*;
    use gurgeh_schema::{RunTeamInfo, TeammateInfo};

    #[test]
    fn test_parse_git_diff_into_hunks() {
        let diff = r"diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -1,3 +1,5 @@
+use serde;
 pub fn main() {}
-// old comment
+// new comment
+// extra line
diff --git a/src/new.rs b/src/new.rs
new file mode 100644
--- /dev/null
+++ b/src/new.rs
@@ -0,0 +1,3 @@
+pub fn new_fn() {}
";

        let hunks = parse_git_diff_into_hunks(diff);
        assert_eq!(hunks.len(), 2);
        assert_eq!(hunks[0].path, "src/lib.rs");
        assert_eq!(hunks[1].path, "src/new.rs");
        assert_eq!(hunks[0].source, DiffSource::Jj);
    }

    #[test]
    fn test_team_attribution_single_owner() {
        let t1_id = Uuid::new_v4();
        let t2_id = Uuid::new_v4();
        let lead_id = Uuid::new_v4();

        let team_info = RunTeamInfo {
            lead_session_id: lead_id,
            teammates: vec![
                TeammateInfo {
                    session_id: t1_id,
                    spawn_prompt: None,
                    file_ownership: Some("crates/reader/**".to_string()),
                },
                TeammateInfo {
                    session_id: t2_id,
                    spawn_prompt: None,
                    file_ownership: Some("crates/storage/**".to_string()),
                },
            ],
        };

        let mut changes = vec![JjChange {
            change_id: "abc".to_string(),
            commit_id: "def".to_string(),
            description: "impl: reader changes".to_string(),
            timestamp: Utc::now(),
            files: vec!["crates/reader/src/jsonl.rs".to_string()],
            lines_added: 10,
            lines_removed: 5,
            attributed_session_id: None,
            task_id: None,
            repo_root: None,
        }];

        attribute_team_changes(&mut changes, &team_info, &[]);
        assert_eq!(
            changes[0].attributed_session_id,
            Some(t1_id),
            "should attribute to teammate who owns crates/reader/**"
        );
    }

    #[test]
    fn test_team_attribution_ambiguous_goes_to_lead() {
        let t1_id = Uuid::new_v4();
        let t2_id = Uuid::new_v4();
        let lead_id = Uuid::new_v4();

        let team_info = RunTeamInfo {
            lead_session_id: lead_id,
            teammates: vec![
                TeammateInfo {
                    session_id: t1_id,
                    spawn_prompt: None,
                    file_ownership: Some("crates/reader/**".to_string()),
                },
                TeammateInfo {
                    session_id: t2_id,
                    spawn_prompt: None,
                    file_ownership: Some("crates/storage/**".to_string()),
                },
            ],
        };

        let mut changes = vec![JjChange {
            change_id: "abc".to_string(),
            commit_id: "def".to_string(),
            description: "fix: integration".to_string(),
            timestamp: Utc::now(),
            files: vec![
                "crates/reader/src/lib.rs".to_string(),
                "crates/storage/src/lib.rs".to_string(),
            ],
            lines_added: 5,
            lines_removed: 3,
            attributed_session_id: None,
            task_id: None,
            repo_root: None,
        }];

        attribute_team_changes(&mut changes, &team_info, &[]);
        assert_eq!(
            changes[0].attributed_session_id,
            Some(lead_id),
            "ambiguous ownership should go to lead"
        );
    }

    #[test]
    fn test_team_attribution_no_ownership_goes_to_lead() {
        let lead_id = Uuid::new_v4();

        let team_info = RunTeamInfo {
            lead_session_id: lead_id,
            teammates: vec![TeammateInfo {
                session_id: Uuid::new_v4(),
                spawn_prompt: None,
                file_ownership: Some("crates/reader/**".to_string()),
            }],
        };

        let mut changes = vec![JjChange {
            change_id: "abc".to_string(),
            commit_id: "def".to_string(),
            description: "fix: README".to_string(),
            timestamp: Utc::now(),
            files: vec!["README.md".to_string()],
            lines_added: 2,
            lines_removed: 1,
            attributed_session_id: None,
            task_id: None,
            repo_root: None,
        }];

        attribute_team_changes(&mut changes, &team_info, &[]);
        assert_eq!(
            changes[0].attributed_session_id,
            Some(lead_id),
            "unowned file should go to lead"
        );
    }

    #[test]
    fn test_graceful_degradation_no_jj() {
        // is_jj_available on a nonexistent path should return false
        assert!(!is_jj_available("/nonexistent/path/that/does/not/exist"));
    }

    // ── JjStatus probe (jj-less golden path) ─────────────────────────

    #[test]
    fn jj_status_nonexistent_dir_is_not_a_jj_repo() {
        // A directory that doesn't exist can't be a jj workspace; it must not
        // be misreported as "binary missing" (spawn errors with NotFound for
        // both a missing binary and a missing cwd).
        assert_eq!(
            jj_status("/nonexistent/path/that/does/not/exist"),
            JjStatus::NotAJjRepo
        );
    }

    #[test]
    fn jj_status_plain_dir_is_never_available() {
        // A fresh temp dir is not a jj workspace. Depending on whether the
        // machine running the tests has jj installed, the probe reports
        // NotAJjRepo or BinaryMissing — never Available.
        let dir = tempfile::TempDir::new().unwrap();
        let status = jj_status(dir.path().to_str().unwrap());
        assert_ne!(status, JjStatus::Available);
        assert!(!status.is_available());
    }

    #[test]
    fn jj_status_available_in_a_real_jj_workspace() {
        // Skip (not fail) on machines without the jj binary.
        let probe = Command::new("jj").arg("--version").output();
        if !probe.is_ok_and(|o| o.status.success()) {
            eprintln!("skipping: jj binary not installed");
            return;
        }
        let dir = tempfile::TempDir::new().unwrap();
        let init = Command::new("jj")
            .args(["git", "init"])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert!(init.status.success(), "jj git init failed");
        let status = jj_status(dir.path().to_str().unwrap());
        assert_eq!(status, JjStatus::Available);
        assert!(status.is_available());
    }

    #[test]
    fn merge_jj_into_sessions_returns_the_probe_status() {
        // The merge is the single jj touchpoint on both ingest paths; it must
        // report what it found so ingest can carry the degradation honestly.
        let dir = tempfile::TempDir::new().unwrap();
        let status = merge_jj_into_sessions(&mut [], dir.path().to_str().unwrap());
        assert_ne!(status, JjStatus::Available);
    }

    #[test]
    fn merge_jj_skips_sessions_with_fallback_timestamps() {
        // The itw18-h5 regression the audit calls for (audit §5.3): a
        // transcript whose timestamps fell back to ingest-time `Utc::now()`
        // (the jdk17 case) got a ~2ms window + 60s grace that matched
        // gurgeh's own ingest probe amending `@` — a bogus VCS attribution
        // and false unexplained-changes flags. Sessions whose timestamps fell
        // back must never run jj window extraction.
        if !jj_binary_present() {
            eprintln!("skipping: jj binary not installed");
            return;
        }
        let dir = tempfile::TempDir::new().unwrap();
        init_jj_repo_with_commit(dir.path(), "a.txt");

        let root = dir.path().to_str().unwrap();
        let mut session = workspace_session(root, &[&dir.path().join("a.txt")]);
        // The parser sets this when any record's timestamp was unparseable
        // (jsonl.rs); the merge must honor it.
        session.timestamps_fell_back = true;

        let status = merge_jj_into_sessions(std::slice::from_mut(&mut session), root);

        assert!(
            status.is_available(),
            "the jj probe still reports the repo truth"
        );
        assert!(
            session.jj_changes.is_empty(),
            "fallback-timestamp session must not get jj attribution"
        );
        assert!(
            session.repo_roots.is_empty(),
            "no repo roots discovered for a fallback-timestamp session"
        );
    }

    #[test]
    fn merge_jj_still_attributed_when_timestamps_are_real() {
        // Guard sanity: a normal session in the same repo still gets its jj
        // changes — the guard must not disable the feature wholesale.
        if !jj_binary_present() {
            eprintln!("skipping: jj binary not installed");
            return;
        }
        let dir = tempfile::TempDir::new().unwrap();
        init_jj_repo_with_commit(dir.path(), "a.txt");

        let root = dir.path().to_str().unwrap();
        let mut session = workspace_session(root, &[&dir.path().join("a.txt")]);
        session.timestamps_fell_back = false;

        let status = merge_jj_into_sessions(std::slice::from_mut(&mut session), root);
        assert!(status.is_available());
        assert!(
            !session.jj_changes.is_empty(),
            "real-timestamp sessions keep jj attribution"
        );
    }

    // ── multi-repo workspace sessions (ITW-62) ───────────────────────

    /// `jj git init` + one committed file, identity supplied via env so the
    /// test never depends on the machine's jj config.
    fn init_jj_repo_with_commit(root: &std::path::Path, filename: &str) {
        std::fs::create_dir_all(root).unwrap();
        let jj = |args: &[&str]| {
            let out = Command::new("jj")
                .args(args)
                .env("JJ_USER", "test")
                .env("JJ_EMAIL", "test@example.com")
                .current_dir(root)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "jj {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        jj(&["git", "init"]);
        std::fs::write(root.join(filename), "workspace test content\n").unwrap();
        jj(&["commit", "-m", &format!("edit {filename}")]);
    }

    fn jj_binary_present() -> bool {
        Command::new("jj")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    }

    fn workspace_session(project_path: &str, touched: &[&std::path::Path]) -> Session {
        let mut session = Session::new("ws-session".to_string(), project_path.to_string());
        session.started_at = Utc::now() - chrono::Duration::hours(1);
        session.ended_at = Utc::now() + chrono::Duration::hours(1);
        session.files_changed = touched
            .iter()
            .map(|p| gurgeh_schema::FileChange {
                path: p.to_str().unwrap().to_string(),
                change_type: gurgeh_schema::ChangeType::Modified,
                previous_path: None,
                lines_added: 1,
                lines_removed: 0,
                discussed_in_conversation: None,
            })
            .collect();
        session
    }

    #[test]
    fn merge_tags_changes_with_their_repo_roots_across_a_workspace() {
        // The heirloomx shape: session cwd is a plain workspace directory,
        // Write/Edit changes land in two jj-colocated clones inside it. The
        // merge must find BOTH repos' commits and tag each change with the
        // repo it came from.
        if !jj_binary_present() {
            eprintln!("skipping: jj binary not installed");
            return;
        }
        let ws = tempfile::TempDir::new().unwrap();
        let repo_a = ws.path().join("repo-a");
        let repo_b = ws.path().join("repo-b");
        init_jj_repo_with_commit(&repo_a, "a.txt");
        init_jj_repo_with_commit(&repo_b, "b.txt");

        let ws_path = ws.path().to_str().unwrap();
        let mut session =
            workspace_session(ws_path, &[&repo_a.join("a.txt"), &repo_b.join("b.txt")]);

        let status = merge_jj_into_sessions(std::slice::from_mut(&mut session), ws_path);

        assert_eq!(status, JjStatus::Available, "all touched roots have jj");
        assert_eq!(
            session.repo_roots,
            vec![
                repo_a.to_str().unwrap().to_string(),
                repo_b.to_str().unwrap().to_string()
            ],
            "both roots discovered, sorted"
        );
        let roots_seen: std::collections::HashSet<Option<&str>> = session
            .jj_changes
            .iter()
            .map(|c| c.repo_root.as_deref())
            .collect();
        assert!(
            roots_seen.contains(&repo_a.to_str()),
            "changes from repo-a tagged with its root; got {roots_seen:?}"
        );
        assert!(
            roots_seen.contains(&repo_b.to_str()),
            "changes from repo-b tagged with its root; got {roots_seen:?}"
        );
        assert!(
            session.jj_changes.iter().all(|c| c.repo_root.is_some()),
            "multi-root capture never emits untagged changes"
        );
    }

    #[test]
    fn merge_catches_snapshots_landing_just_after_session_end() {
        // The Stop-hook race: uncommitted work is snapshotted into @ when
        // ingest's own jj probe runs — always AFTER the session's ended_at
        // (hook spawn latency). A strict window misses every working-copy
        // change of a hook-captured turn; the grace period closes it.
        if !jj_binary_present() {
            eprintln!("skipping: jj binary not installed");
            return;
        }
        let ws = tempfile::TempDir::new().unwrap();
        let repo = ws.path().join("repo-late");
        // The commit's committer date is NOW…
        init_jj_repo_with_commit(&repo, "late.txt");
        let ws_path = ws.path().to_str().unwrap();
        let mut session = workspace_session(ws_path, &[&repo.join("late.txt")]);
        // …but the session ended 30 seconds AGO (hook fired, ingest is now).
        session.started_at = Utc::now() - chrono::Duration::hours(1);
        session.ended_at = Utc::now() - chrono::Duration::seconds(30);

        merge_jj_into_sessions(std::slice::from_mut(&mut session), ws_path);

        assert!(
            session
                .jj_changes
                .iter()
                .any(|c| c.repo_root.as_deref() == repo.to_str()),
            "snapshot landing within the post-session grace window is captured; got {:?}",
            session.jj_changes
        );
    }

    #[test]
    fn merge_reports_colocation_gap_while_capturing_available_roots() {
        // One clone is jj-colocated, the other is git-only: the jj repo's
        // changes are still captured, and the returned status names the gap
        // (NotAJjRepo) so the colocate nudge fires.
        if !jj_binary_present() {
            eprintln!("skipping: jj binary not installed");
            return;
        }
        let ws = tempfile::TempDir::new().unwrap();
        let repo_a = ws.path().join("colocated");
        init_jj_repo_with_commit(&repo_a, "a.txt");
        let repo_b = ws.path().join("git-only");
        std::fs::create_dir_all(repo_b.join(".git")).unwrap();
        std::fs::write(repo_b.join("b.txt"), "x\n").unwrap();

        let ws_path = ws.path().to_str().unwrap();
        let mut session =
            workspace_session(ws_path, &[&repo_a.join("a.txt"), &repo_b.join("b.txt")]);

        let status = merge_jj_into_sessions(std::slice::from_mut(&mut session), ws_path);

        assert_eq!(
            status,
            JjStatus::NotAJjRepo,
            "a git-only root is an honest colocation gap"
        );
        assert!(
            session
                .jj_changes
                .iter()
                .any(|c| c.repo_root.as_deref() == repo_a.to_str()),
            "the colocated repo's changes are captured despite the gap"
        );
        assert_eq!(
            session.repo_roots.len(),
            2,
            "both roots recorded even when one lacks jj"
        );
    }

    fn mk_change(change_id: &str, root: Option<&str>, seconds: i64) -> JjChange {
        JjChange {
            change_id: change_id.to_string(),
            commit_id: format!("{change_id}-commit"),
            description: "x".to_string(),
            timestamp: Utc::now() + chrono::Duration::seconds(seconds),
            files: vec![],
            lines_added: 0,
            lines_removed: 0,
            attributed_session_id: None,
            task_id: None,
            repo_root: root.map(str::to_string),
        }
    }

    #[test]
    fn group_changes_by_root_buckets_tagged_and_falls_back_untagged() {
        // Legacy (untagged) changes belong to the fallback root; tagged ones
        // to their own repo. Groups come back sorted by root for stable
        // section ordering.
        let changes = vec![
            mk_change("c1", Some("/ws/repo-b"), 0),
            mk_change("c2", None, 1),
            mk_change("c3", Some("/ws/repo-a"), 2),
            mk_change("c4", Some("/ws/repo-b"), 3),
        ];
        let groups = group_changes_by_root("/legacy", &changes);
        let roots: Vec<&str> = groups.iter().map(|(r, _)| r.as_str()).collect();
        assert_eq!(roots, vec!["/legacy", "/ws/repo-a", "/ws/repo-b"]);
        let b = &groups[2].1;
        let b_ids: Vec<&str> = b.iter().map(|c| c.change_id.as_str()).collect();
        assert_eq!(b_ids, vec!["c1", "c4"], "order within a group preserved");
        assert_eq!(groups[0].1[0].change_id, "c2", "untagged → fallback root");
    }

    #[test]
    fn aggregate_multi_root_diff_returns_hunks_per_repo() {
        // End-to-end over a real workspace: capture tags the changes, then
        // the multi-root aggregate produces one hunk set per repo, keyed by
        // the root — the shape `gurgeh diff`/the dashboard section by.
        if !jj_binary_present() {
            eprintln!("skipping: jj binary not installed");
            return;
        }
        let ws = tempfile::TempDir::new().unwrap();
        let repo_a = ws.path().join("repo-a");
        let repo_b = ws.path().join("repo-b");
        init_jj_repo_with_commit(&repo_a, "a.txt");
        init_jj_repo_with_commit(&repo_b, "b.txt");
        let ws_path = ws.path().to_str().unwrap();
        let mut session =
            workspace_session(ws_path, &[&repo_a.join("a.txt"), &repo_b.join("b.txt")]);
        merge_jj_into_sessions(std::slice::from_mut(&mut session), ws_path);

        let groups = aggregate_multi_root_diff(ws_path, &session.jj_changes);

        assert_eq!(groups.len(), 2, "one diff group per repo");
        let by_root: std::collections::HashMap<&str, &Vec<DiffHunk>> =
            groups.iter().map(|(r, h)| (r.as_str(), h)).collect();
        let a_hunks = by_root[repo_a.to_str().unwrap()];
        assert!(
            a_hunks.iter().any(|h| h.path == "a.txt"),
            "repo-a group diffs repo-a's file: {a_hunks:?}"
        );
        let b_hunks = by_root[repo_b.to_str().unwrap()];
        assert!(
            b_hunks.iter().any(|h| h.path == "b.txt"),
            "repo-b group diffs repo-b's file: {b_hunks:?}"
        );
    }

    #[test]
    fn per_commit_diffs_multi_root_tags_and_sorts_across_repos() {
        if !jj_binary_present() {
            eprintln!("skipping: jj binary not installed");
            return;
        }
        let ws = tempfile::TempDir::new().unwrap();
        let repo_a = ws.path().join("repo-a");
        let repo_b = ws.path().join("repo-b");
        init_jj_repo_with_commit(&repo_a, "a.txt");
        init_jj_repo_with_commit(&repo_b, "b.txt");
        let ws_path = ws.path().to_str().unwrap();
        let mut session =
            workspace_session(ws_path, &[&repo_a.join("a.txt"), &repo_b.join("b.txt")]);
        merge_jj_into_sessions(std::slice::from_mut(&mut session), ws_path);

        let commits = per_commit_diffs_multi_root(ws_path, &session.jj_changes);

        assert!(
            commits.len() >= 2,
            "commits from both repos present: {}",
            commits.len()
        );
        let roots: std::collections::HashSet<Option<&str>> =
            commits.iter().map(|c| c.repo_root.as_deref()).collect();
        assert!(roots.contains(&repo_a.to_str()));
        assert!(roots.contains(&repo_b.to_str()));
        assert!(
            commits.windows(2).all(|w| w[0].timestamp <= w[1].timestamp),
            "merged commit list sorted by timestamp"
        );
    }

    #[test]
    fn parses_jj_log_timestamp_format() {
        // jj templates emit "2026-07-14 11:04:22.000 +02:00" — not RFC3339.
        // Parsing must not silently fall back to `now`, or timeline order and
        // aggregate ranges go wrong.
        let parsed = parse_jj_timestamp("2026-07-14 11:04:22.000 +02:00").expect("parses");
        assert_eq!(parsed.to_rfc3339(), "2026-07-14T09:04:22+00:00");
        // RFC3339 input still accepted (defensive: jj may change templates).
        assert!(parse_jj_timestamp("2026-07-14T09:04:22Z").is_some());
        assert!(parse_jj_timestamp("not a date").is_none());
    }

    #[test]
    fn test_extract_changes_no_jj() {
        // Should return empty vec, not error
        let result = extract_session_changes("/nonexistent/path", Utc::now(), Utc::now());
        assert!(result.is_ok());
        assert!(result.unwrap().is_empty());
    }

    #[test]
    fn test_aggregate_run_diff_empty() {
        let result = aggregate_run_diff("/nonexistent", &[]);
        assert!(result.is_ok());
        assert!(result.unwrap().is_empty());
    }

    #[test]
    fn test_fallback_attribution_by_description() {
        let t1_id = Uuid::new_v4();
        let lead_id = Uuid::new_v4();

        let team_info = RunTeamInfo {
            lead_session_id: lead_id,
            teammates: vec![TeammateInfo {
                session_id: t1_id,
                spawn_prompt: None,
                file_ownership: Some("crates/reader/**".to_string()),
            }],
        };

        // Change description mentions "crates/reader"
        let change = JjChange {
            change_id: "abc".to_string(),
            commit_id: "def".to_string(),
            description: "impl: crates/reader refactor".to_string(),
            timestamp: Utc::now(),
            files: vec!["some/unmatched/file.rs".to_string()],
            lines_added: 5,
            lines_removed: 3,
            attributed_session_id: None,
            task_id: None,
            repo_root: None,
        };

        let result = fallback_attribution(&change, &[], &team_info);
        assert_eq!(result, t1_id);
    }
}
