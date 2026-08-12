//! `gurgeh mr-init` — re-insert Gurgeh markers into a MR/PR
//! description that has lost them (typically because an author manually
//! deleted the `<!-- gurgeh-start -->` / `<!-- gurgeh-end -->` lines
//! while editing in the forge UI).
//!
//! This is the recovery command paired with `splice_into_markers`'s
//! `MarkerError::Corrupted` error message ("Run `gurgeh mr-init` to
//! re-insert markers"). It does NOT push intent content — just the empty
//! marker pair — so the next `gurgeh mr-update` can splice the
//! Gurgeh block back in cleanly.

use crate::forge::Forge;
use crate::mr_update::MARKER_END_PUB as MARKER_END;
use crate::mr_update::MARKER_START_PUB as MARKER_START;

/// Outcome of an `mr-init` invocation.
#[derive(Debug, PartialEq, Eq)]
pub enum MrInitOutcome {
    /// Inserted markers into a description that didn't have them.
    Inserted {
        id: u64,
        web_url: String,
        forge: crate::remote::RemoteBackend,
    },
    /// Markers were already present and well-formed; no change made.
    AlreadyPresent {
        id: u64,
        web_url: String,
        forge: crate::remote::RemoteBackend,
    },
    /// No MR/PR exists for the current branch yet.
    NoMrYet { branch: String },
}

impl MrInitOutcome {
    pub fn format_for_cli(&self) -> Vec<String> {
        use crate::remote::RemoteBackend;
        let label = |forge: &RemoteBackend, id: u64| match forge {
            RemoteBackend::GitHub => format!("PR #{id}"),
            RemoteBackend::GitLab => format!("MR !{id}"),
        };
        match self {
            MrInitOutcome::Inserted { id, web_url, forge } => vec![
                format!("Inserted Gurgeh markers into {}", label(forge, *id)),
                format!("  {}", web_url),
                "Next: run `gurgeh pr` to populate the section.".to_string(),
            ],
            MrInitOutcome::AlreadyPresent { id, web_url, forge } => vec![
                format!("Gurgeh markers already present in {}", label(forge, *id)),
                format!("  {}", web_url),
                "No change made. If you intended to refresh the content, run `gurgeh pr`."
                    .to_string(),
            ],
            MrInitOutcome::NoMrYet { branch } => vec![
                format!("No MR/PR exists for branch `{}` yet.", branch),
                "Create one in your forge, then run `gurgeh pr --init`.".to_string(),
            ],
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MrInitError {
    #[error("forge API error: {0}")]
    Forge(#[from] crate::forge::ForgeError),
    #[error("could not determine current branch (detached HEAD?)")]
    DetachedHead,
}

/// Locate the current branch's MR/PR, fetch its description, and ensure
/// Gurgeh markers are present.
///
/// Idempotent: if both markers are already present, returns `AlreadyPresent`
/// without modifying the description.
pub async fn run_mr_init(repo_path: &str, forge: &Forge) -> Result<MrInitOutcome, MrInitError> {
    let branch =
        gurgeh_reader::scope::current_branch(repo_path).ok_or(MrInitError::DetachedHead)?;

    let Some(mr) = forge.locate_mr_by_branch(&branch).await? else {
        return Ok(MrInitOutcome::NoMrYet { branch });
    };

    let existing = forge.fetch_description(mr.id).await?;
    let has_start = existing.body.contains(MARKER_START);
    let has_end = existing.body.contains(MARKER_END);

    if has_start && has_end {
        return Ok(MrInitOutcome::AlreadyPresent {
            id: mr.id,
            web_url: mr.web_url,
            forge: forge.kind(),
        });
    }

    // Insert empty markers. If the description already has only one marker,
    // we strip it and re-insert both so the result is well-formed.
    let stripped: String = existing
        .body
        .lines()
        .filter(|l| !l.trim().starts_with(MARKER_START) && !l.trim().starts_with(MARKER_END))
        .collect::<Vec<&str>>()
        .join("\n");

    let separator = if stripped.trim().is_empty() {
        ""
    } else if stripped.ends_with('\n') {
        "\n"
    } else {
        "\n\n"
    };

    let new_body = format!("{stripped}{separator}{MARKER_START}\n\n{MARKER_END}\n");

    forge
        .patch_description(mr.id, &new_body, existing.etag.as_deref())
        .await?;

    Ok(MrInitOutcome::Inserted {
        id: mr.id,
        web_url: mr.web_url,
        forge: forge.kind(),
    })
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    reason = "test fixtures with known shapes — positional/counter assertion idiom (same shape as the tests/*.rs per-file allows, report §4.1 item 4)"
)]
mod tests {
    use super::*;
    use crate::forge::Forge;
    use crate::gitlab::GitlabClient;
    use std::path::Path;
    use std::process::Command;
    use tempfile::TempDir;
    use wiremock::matchers::{method, path_regex, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn run_git(repo: &Path, args: &[&str]) {
        Command::new("git")
            .args(args)
            .current_dir(repo)
            .status()
            .unwrap();
    }

    fn init_repo_with_branch(branch: &str) -> TempDir {
        let dir = tempfile::tempdir().unwrap();
        run_git(dir.path(), &["init", "-q", "-b", "main"]);
        run_git(dir.path(), &["config", "user.email", "t@t"]);
        run_git(dir.path(), &["config", "user.name", "T"]);
        run_git(dir.path(), &["commit", "--allow-empty", "-q", "-m", "i"]);
        run_git(dir.path(), &["checkout", "-q", "-b", branch]);
        dir
    }

    fn make_gitlab_forge(server: &MockServer) -> Forge {
        Forge::GitLab(GitlabClient::new(&server.uri(), "t".to_string(), 42).unwrap())
    }

    // ─── output formatting ───

    #[test]
    fn outcome_inserted_github_label() {
        let out = MrInitOutcome::Inserted {
            id: 4,
            web_url: "https://github.com/h/c/pull/4".to_string(),
            forge: crate::remote::RemoteBackend::GitHub,
        };
        let lines = out.format_for_cli();
        assert!(lines[0].contains("Inserted Gurgeh markers into PR #4"));
    }

    #[test]
    fn outcome_inserted_gitlab_label() {
        let out = MrInitOutcome::Inserted {
            id: 12,
            web_url: "https://gitlab.example/g/r/-/merge_requests/12".to_string(),
            forge: crate::remote::RemoteBackend::GitLab,
        };
        let lines = out.format_for_cli();
        assert!(lines[0].contains("Inserted Gurgeh markers into MR !12"));
    }

    // ─── run_mr_init via wiremock ───

    #[tokio::test]
    async fn mr_init_no_mr_returns_no_mr_yet() {
        let repo = init_repo_with_branch("feat/empty");
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests$"))
            .and(query_param("source_branch", "feat/empty"))
            .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
            .mount(&server)
            .await;

        let forge = make_gitlab_forge(&server);
        let out = run_mr_init(repo.path().to_str().unwrap(), &forge)
            .await
            .unwrap();
        assert!(matches!(out, MrInitOutcome::NoMrYet { branch } if branch == "feat/empty"));
    }

    #[tokio::test]
    async fn mr_init_inserts_markers_into_clean_description() {
        let repo = init_repo_with_branch("feat/init");
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests$"))
            .and(query_param("source_branch", "feat/init"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"[{"iid":8,"title":"x","state":"opened","source_branch":"feat/init","target_branch":"main","web_url":"https://gitlab.example/-/merge_requests/8"}]"#,
            ))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests/8$"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_string(r#"{"description":"Author intro paragraph."}"#),
            )
            .mount(&server)
            .await;
        Mock::given(method("PUT"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests/8$"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"description":"ok"}"#))
            .mount(&server)
            .await;

        let forge = make_gitlab_forge(&server);
        let out = run_mr_init(repo.path().to_str().unwrap(), &forge)
            .await
            .unwrap();
        match out {
            MrInitOutcome::Inserted { id, .. } => assert_eq!(id, 8),
            other => panic!("expected Inserted, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn mr_init_with_existing_markers_returns_already_present() {
        let repo = init_repo_with_branch("feat/already");
        let server = MockServer::start().await;

        let existing =
            format!(r#"{{"description":"Author\n\n{MARKER_START}\n\nbody\n\n{MARKER_END}\n"}}"#);
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests$"))
            .and(query_param("source_branch", "feat/already"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"[{"iid":5,"title":"x","state":"opened","source_branch":"feat/already","target_branch":"main","web_url":"https://gitlab.example/-/merge_requests/5"}]"#,
            ))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests/5$"))
            .respond_with(ResponseTemplate::new(200).set_body_string(existing))
            .mount(&server)
            .await;
        // No PATCH mock — if we PATCH, the test should fail (already-present
        // path must NOT modify).

        let forge = make_gitlab_forge(&server);
        let out = run_mr_init(repo.path().to_str().unwrap(), &forge)
            .await
            .unwrap();
        assert!(matches!(out, MrInitOutcome::AlreadyPresent { id: 5, .. }));
    }
}
