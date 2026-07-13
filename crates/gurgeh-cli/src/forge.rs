//! Unified API surface over the GitLab and GitHub clients.
//!
//! `mr_update.rs` calls into `Forge` rather than the specific clients so
//! the orchestration logic is identical regardless of which forge a given
//! repo points at. The selection happens at construction time
//! (`Forge::from_repo` reads `.gurgeh/config.toml` + the git remote).

use crate::github::{GithubClient, GithubError};
use crate::gitlab::{GitlabClient, GitlabError};

/// One open merge request / pull request, slimmed for the mr-update flow.
///
/// `id` is `iid` for GitLab and `number` for GitHub — both happen to be u64
/// and the API endpoints accept either under those names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForgeMergeRequest {
    pub id: u64,
    pub web_url: String,
}

/// One MR/PR description body + (optional) ETag for concurrent-edit detection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForgeDescription {
    pub body: String,
    pub etag: Option<String>,
}

/// Unified error type. Maps both backends' error variants into one shape
/// so callers don't have to know which forge they're talking to.
#[derive(Debug, thiserror::Error)]
pub enum ForgeError {
    #[error("token expired or invalid; refresh your env var and retry")]
    Unauthorized,
    #[error("resource not found: {0}")]
    NotFound(String),
    #[error("description was modified concurrently; refetch and retry once")]
    ETagMismatch { latest_body: String },
    #[error("network error: {0}")]
    Network(String),
    #[error("required env var not set: {var_name}")]
    ConfigMissing { var_name: String },
    #[error("forge error: {0}")]
    Other(String),
}

impl From<GitlabError> for ForgeError {
    fn from(e: GitlabError) -> Self {
        match e {
            GitlabError::Unauthorized => ForgeError::Unauthorized,
            GitlabError::NotFound(s) => ForgeError::NotFound(s),
            GitlabError::ETagMismatch { latest_description } => ForgeError::ETagMismatch {
                latest_body: latest_description,
            },
            GitlabError::Network(s) => ForgeError::Network(s),
            GitlabError::ConfigMissing { var_name } => ForgeError::ConfigMissing { var_name },
            GitlabError::Other(s) => ForgeError::Other(s),
        }
    }
}

impl From<GithubError> for ForgeError {
    fn from(e: GithubError) -> Self {
        match e {
            GithubError::Unauthorized => ForgeError::Unauthorized,
            GithubError::NotFound(s) => ForgeError::NotFound(s),
            GithubError::ETagMismatch { latest_body } => ForgeError::ETagMismatch { latest_body },
            GithubError::Network(s) => ForgeError::Network(s),
            GithubError::ConfigMissing { var_name } => ForgeError::ConfigMissing { var_name },
            GithubError::Other(s) => ForgeError::Other(s),
        }
    }
}

/// The forge backend in play for a `gurgeh mr-update` invocation.
///
/// Built from environment variables matching the backend selected via
/// `gurgeh_cli::remote::resolve_backend_for`. mr_update.rs doesn't care
/// which variant it gets — it calls the unified methods below.
#[derive(Debug)]
pub enum Forge {
    GitHub(GithubClient),
    GitLab(GitlabClient),
}

impl Forge {
    /// Construct a GitLab forge from env vars.
    pub fn gitlab_from_env() -> Result<Self, ForgeError> {
        Ok(Forge::GitLab(GitlabClient::from_env()?))
    }

    /// Construct a GitHub forge from env vars.
    pub fn github_from_env() -> Result<Self, ForgeError> {
        Ok(Forge::GitHub(GithubClient::from_env()?))
    }

    /// Which backend this forge speaks. Used by the CLI to format
    /// output ("PR #N" for GitHub, "MR !N" for GitLab) and to tag
    /// queue entries with the right backend.
    pub fn kind(&self) -> crate::remote::RemoteBackend {
        match self {
            Forge::GitHub(_) => crate::remote::RemoteBackend::GitHub,
            Forge::GitLab(_) => crate::remote::RemoteBackend::GitLab,
        }
    }

    /// Locate an open MR/PR by its source branch.
    pub async fn locate_mr_by_branch(
        &self,
        branch: &str,
    ) -> Result<Option<ForgeMergeRequest>, ForgeError> {
        match self {
            Forge::GitLab(c) => {
                let mr = c.locate_mr_by_branch(branch).await?;
                Ok(mr.map(|m| ForgeMergeRequest {
                    id: m.iid,
                    web_url: m.web_url,
                }))
            }
            Forge::GitHub(c) => {
                let pr = c.locate_pr_by_branch(branch).await?;
                Ok(pr.map(|p| ForgeMergeRequest {
                    id: p.number,
                    web_url: p.html_url,
                }))
            }
        }
    }

    /// Fetch a description (body + ETag).
    pub async fn fetch_description(&self, id: u64) -> Result<ForgeDescription, ForgeError> {
        match self {
            Forge::GitLab(c) => {
                let d = c.fetch_mr_description(id).await?;
                Ok(ForgeDescription {
                    body: d.description,
                    etag: d.etag,
                })
            }
            Forge::GitHub(c) => {
                let d = c.fetch_pr_description(id).await?;
                Ok(ForgeDescription {
                    body: d.body,
                    etag: d.etag,
                })
            }
        }
    }

    /// PATCH the description back to the forge.
    ///
    /// On `ETagMismatch`, the underlying client has already refetched and
    /// surfaces the latest body in the error so the caller can splice + retry.
    pub async fn patch_description(
        &self,
        id: u64,
        new_body: &str,
        expected_etag: Option<&str>,
    ) -> Result<(), ForgeError> {
        // Belt-and-braces backstop (redaction design §2b): the body was
        // redacted at render time; nothing token-bearing may reach a forge.
        // Debug-only — the render-time choke point is the real guarantee.
        debug_assert!(
            {
                let sweep = gurgeh_reader::redaction::redact_for_egress(new_body);
                sweep.findings.is_empty()
            },
            "unredacted content reached Forge::patch_description — a caller \
             bypassed render_mr_description's egress choke point"
        );
        match self {
            Forge::GitLab(c) => Ok(c.patch_mr_description(id, new_body, expected_etag).await?),
            Forge::GitHub(c) => Ok(c.patch_pr_description(id, new_body, expected_etag).await?),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path, path_regex, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    // ─── error conversion ────────────────────────────────────

    #[test]
    fn gitlab_unauthorized_maps_to_forge_unauthorized() {
        let f: ForgeError = GitlabError::Unauthorized.into();
        assert!(matches!(f, ForgeError::Unauthorized));
    }

    #[test]
    fn github_unauthorized_maps_to_forge_unauthorized() {
        let f: ForgeError = GithubError::Unauthorized.into();
        assert!(matches!(f, ForgeError::Unauthorized));
    }

    #[test]
    fn gitlab_etag_mismatch_carries_latest_body() {
        let f: ForgeError = GitlabError::ETagMismatch {
            latest_description: "from-gitlab".to_string(),
        }
        .into();
        match f {
            ForgeError::ETagMismatch { latest_body } => assert_eq!(latest_body, "from-gitlab"),
            other => panic!("expected ETagMismatch, got {:?}", other),
        }
    }

    #[test]
    fn github_etag_mismatch_carries_latest_body() {
        let f: ForgeError = GithubError::ETagMismatch {
            latest_body: "from-github".to_string(),
        }
        .into();
        match f {
            ForgeError::ETagMismatch { latest_body } => assert_eq!(latest_body, "from-github"),
            other => panic!("expected ETagMismatch, got {:?}", other),
        }
    }

    // ─── Forge dispatch (smoke tests) ───────────────────────

    #[tokio::test]
    async fn forge_gitlab_locate_dispatches_to_gitlab_client() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path_regex(r"^/api/v4/projects/42/merge_requests$"))
            .and(query_param("source_branch", "feat/x"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"[{"iid":11,"title":"a","state":"opened","source_branch":"feat/x","target_branch":"main","web_url":"https://gitlab.example/-/merge_requests/11"}]"#,
            ))
            .mount(&server)
            .await;

        let client = GitlabClient::new(server.uri(), "t".to_string(), 42).unwrap();
        let forge = Forge::GitLab(client);

        let mr = forge.locate_mr_by_branch("feat/x").await.unwrap().unwrap();
        assert_eq!(mr.id, 11);
        assert!(mr.web_url.contains("/merge_requests/11"));
    }

    #[tokio::test]
    async fn forge_github_locate_dispatches_to_github_client() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/h/c/pulls"))
            .and(query_param("head", "h:feat/x"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"[{"number":7,"title":"a","state":"open","head":{"ref":"feat/x"},"base":{"ref":"main"},"html_url":"https://github.com/h/c/pull/7"}]"#,
            ))
            .mount(&server)
            .await;

        let client = GithubClient::new(
            server.uri(),
            "t".to_string(),
            "h".to_string(),
            "c".to_string(),
        )
        .unwrap();
        let forge = Forge::GitHub(client);

        let mr = forge.locate_mr_by_branch("feat/x").await.unwrap().unwrap();
        assert_eq!(mr.id, 7);
        assert!(mr.web_url.contains("/pull/7"));
    }

    #[tokio::test]
    async fn forge_github_fetch_then_patch_round_trip() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/h/c/pulls/7"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("ETag", "W/\"e1\"")
                    .set_body_string(r#"{"body":"old"}"#),
            )
            .mount(&server)
            .await;
        Mock::given(method("PATCH"))
            .and(path("/repos/h/c/pulls/7"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"body":"new"}"#))
            .mount(&server)
            .await;

        let client = GithubClient::new(
            server.uri(),
            "t".to_string(),
            "h".to_string(),
            "c".to_string(),
        )
        .unwrap();
        let forge = Forge::GitHub(client);

        let desc = forge.fetch_description(7).await.unwrap();
        assert_eq!(desc.body, "old");
        assert_eq!(desc.etag.as_deref(), Some("W/\"e1\""));

        forge
            .patch_description(7, "new", desc.etag.as_deref())
            .await
            .unwrap();
    }
}
