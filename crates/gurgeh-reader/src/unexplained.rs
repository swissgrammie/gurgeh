//! Unexplained-change detection shared by runs and prompts (ITW-18).
//!
//! Two tiers, per the approved `BUSINESS_PLAN` §9 gate-#3 definition
//! ("unexplained = VCS-diff files minus transcript-visible changes"):
//!
//! - **VCS tier** — when jj snapshots exist for the session set, the VCS
//!   diff is the baseline. A change the reviewer can see in the transcript
//!   (an Edit/Write call, a bash-extracted file op) is explained by
//!   construction; a VCS change with *no* transcript trace and no prose
//!   mention is the headline flag.
//! - **Transcript tier** (degraded, no VCS data) — best-effort: transcript
//!   -extracted changes whose file was never mentioned in prose or targeted
//!   by a non-mutating tool call. Scoped to the repo: writes to /tmp,
//!   `~/.gstack` state, memory dirs and other out-of-repo locations are not
//!   code-review material and never flag.

use gurgeh_schema::Session;

/// Compute the unexplained-file list for a group of sessions (one run or
/// one prompt). `fallback_root` is the group's project path — used to
/// resolve relative paths and as the repo scope when the sessions carry no
/// discovered `repo_roots`.
pub fn unexplained_files_for(sessions: &[&Session], fallback_root: &str) -> Vec<String> {
    let has_vcs = sessions.iter().any(|s| !s.jj_changes.is_empty());
    if has_vcs {
        vcs_tier(sessions, fallback_root)
    } else {
        transcript_tier(sessions, fallback_root)
    }
}

/// VCS tier: jj-diff files minus transcript-visible minus prose-mentioned.
#[allow(
    clippy::excessive_nesting,
    reason = "sequential guard chain over vcs files"
)]
fn vcs_tier(sessions: &[&Session], fallback_root: &str) -> Vec<String> {
    let transcript_visible: Vec<String> = sessions
        .iter()
        .flat_map(|s| s.files_changed.iter())
        .map(|f| absolutize(&f.path, fallback_root))
        .collect();
    let haystack: String = sessions
        .iter()
        .map(|s| crate::jsonl::discussed_haystack(s))
        .collect::<Vec<_>>()
        .join("\n");

    let mut out: Vec<String> = Vec::new();
    for s in sessions {
        for change in &s.jj_changes {
            let root = change
                .repo_root
                .as_deref()
                .unwrap_or(fallback_root)
                .trim_end_matches('/');
            for rel in &change.files {
                let abs = format!("{root}/{rel}");
                let visible = transcript_visible
                    .iter()
                    .any(|t| t == &abs || t.ends_with(&format!("/{rel}")));
                if visible || crate::jsonl::text_mentions_path(&haystack, rel) || out.contains(&abs)
                {
                    continue;
                }
                out.push(abs);
            }
        }
    }
    out.sort();
    out
}

/// Transcript tier: changed-and-never-discussed files, repo-scoped.
fn transcript_tier(sessions: &[&Session], fallback_root: &str) -> Vec<String> {
    let mut roots: Vec<String> = sessions
        .iter()
        .flat_map(|s| s.repo_roots.iter().cloned())
        .collect();
    if roots.is_empty() {
        roots.push(fallback_root.to_string());
    }

    // Aggregate semantics: discussed in ANY member session explains the file
    // for the whole group.
    let discussed: Vec<&str> = sessions
        .iter()
        .flat_map(|s| s.files_changed.iter())
        .filter(|f| f.discussed_in_conversation == Some(true))
        .map(|f| f.path.as_str())
        .collect();

    let mut out: Vec<String> = Vec::new();
    for s in sessions {
        for f in &s.files_changed {
            if f.discussed_in_conversation != Some(false) || discussed.contains(&f.path.as_str()) {
                continue;
            }
            let abs = absolutize(&f.path, fallback_root);
            let in_repo = roots
                .iter()
                .any(|r| abs.starts_with(&format!("{}/", r.trim_end_matches('/'))));
            if in_repo && !out.contains(&f.path) {
                out.push(f.path.clone());
            }
        }
    }
    out
}

fn absolutize(path: &str, root: &str) -> String {
    if path.starts_with('/') {
        path.to_string()
    } else {
        format!("{}/{}", root.trim_end_matches('/'), path)
    }
}
