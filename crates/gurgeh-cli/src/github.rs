//! `GitHub` REST API client for Gurgeh's mr-update flow (PRs).
//!
//! Mirrors `gurgeh-cli/src/gitlab.rs` structure. Four endpoints:
//! - `locate_pr_by_branch(head_branch)` — find an open PR by its source branch.
//! - `fetch_pr_description(number)` — fetch a PR's body + `ETag`.
//! - `patch_pr_description(number, body, expected_etag)` — update a PR body
//!   with optional conditional-update via `If-Match`.
//! - `parse_owner_repo_from_remote(url)` — pure URL parsing helper.
//!
//! Auth: `GITHUB_TOKEN` env var with a fine-grained or classic PAT carrying
//! `pull_request:write` scope (or repo for classic). API base URL is
//! `https://api.github.com` by default; set `GURGEH_GITHUB_API_URL` for
//! `GitHub` Enterprise (e.g. `https://github.example.com/api/v3`).
//!
//! Tokens are read once from env at client-construction time; never logged,
//! never persisted to disk.

use reqwest::header::{HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION, USER_AGENT};
use serde::Deserialize;

/// Errors produced by the `GitHub` client.
#[derive(Debug, thiserror::Error)]
pub enum GithubError {
    #[error("GitHub token expired or invalid; refresh GITHUB_TOKEN and retry")]
    Unauthorized,
    #[error("GitHub resource not found: {0}")]
    NotFound(String),
    #[error("PR body was modified concurrently; refetch and retry once")]
    ETagMismatch { latest_body: String },
    #[error("GitHub network error: {0}")]
    Network(String),
    #[error("Required env var not set: {var_name}. Set it in your shell rc.")]
    ConfigMissing { var_name: String },
    #[error("GitHub API error: {0}")]
    Other(String),
}

#[derive(Debug, Clone, Deserialize)]
pub struct PullRequest {
    pub number: u64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub state: String,
    pub head: PullRequestRef,
    pub base: PullRequestRef,
    #[serde(default)]
    pub html_url: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PullRequestRef {
    #[serde(rename = "ref")]
    pub ref_: String,
}

#[derive(Debug, Clone)]
pub struct PrDescription {
    pub body: String,
    pub etag: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct PullRequestBodyOnly {
    #[serde(default)]
    body: Option<String>,
}

const DEFAULT_API_BASE: &str = "https://api.github.com";
const USER_AGENT_VALUE: &str = "gurgeh-cli";

#[derive(Debug)]
pub struct GithubClient {
    base_url: String,
    #[allow(
        dead_code,
        reason = "used in async paths; suppresses a spurious dead_code lint"
    )]
    token: String,
    owner: String,
    repo: String,
    http: reqwest::Client,
}

impl GithubClient {
    /// Construct from environment variables.
    ///
    /// Required:
    /// - `GITHUB_TOKEN` — personal access token.
    /// - `GURGEH_GITHUB_OWNER` — repo owner (e.g. `heirloom`).
    /// - `GURGEH_GITHUB_REPO` — repo name (e.g. `gurgeh`).
    ///
    /// Optional:
    /// - `GURGEH_GITHUB_API_URL` — override default `https://api.github.com`
    ///   for `GitHub` Enterprise.
    pub fn from_env() -> Result<Self, GithubError> {
        fn env(name: &str) -> Result<String, GithubError> {
            std::env::var(name)
                .ok()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| GithubError::ConfigMissing {
                    var_name: name.to_string(),
                })
        }

        let token = env("GITHUB_TOKEN")?;
        let owner = env("GURGEH_GITHUB_OWNER")?;
        let repo = env("GURGEH_GITHUB_REPO")?;
        let base_url = std::env::var("GURGEH_GITHUB_API_URL")
            .ok()
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| DEFAULT_API_BASE.to_string());

        Ok(Self::new(&base_url, token, owner, repo))
    }

    pub fn new(base_url: &str, token: String, owner: String, repo: String) -> Self {
        let normalized = base_url.trim_end_matches('/').to_string();
        Self {
            base_url: normalized,
            token,
            owner,
            repo,
            http: reqwest::Client::new(),
        }
    }

    fn headers(&self) -> Result<HeaderMap, GithubError> {
        let mut h = HeaderMap::new();
        h.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&format!("Bearer {}", self.token))
                .map_err(|e| GithubError::Other(format!("bad token header: {e}")))?,
        );
        h.insert(
            ACCEPT,
            HeaderValue::from_static("application/vnd.github+json"),
        );
        h.insert(USER_AGENT, HeaderValue::from_static(USER_AGENT_VALUE));
        h.insert(
            "X-GitHub-Api-Version",
            HeaderValue::from_static("2022-11-28"),
        );
        Ok(h)
    }

    /// Locate an open PR by its source (head) branch.
    pub async fn locate_pr_by_branch(
        &self,
        head_branch: &str,
    ) -> Result<Option<PullRequest>, GithubError> {
        // GitHub's `head` filter expects `<owner>:<branch>` for cross-repo PRs.
        let head_filter = format!("{}:{}", self.owner, head_branch);
        let url = format!("{}/repos/{}/{}/pulls", self.base_url, self.owner, self.repo);
        let resp = self
            .http
            .get(&url)
            .query(&[("head", head_filter.as_str()), ("state", "open")])
            .headers(self.headers()?)
            .send()
            .await
            .map_err(|e| GithubError::Network(e.to_string()))?;

        let status = resp.status();
        if status.as_u16() == 401 {
            return Err(GithubError::Unauthorized);
        }
        if status.as_u16() == 404 {
            return Err(GithubError::NotFound(format!(
                "{}/{}",
                self.owner, self.repo
            )));
        }
        if status.is_server_error() {
            return Err(GithubError::Network(format!("GitHub {}", status.as_u16())));
        }
        if !status.is_success() {
            return Err(GithubError::Other(format!(
                "unexpected status {}",
                status.as_u16()
            )));
        }

        let prs: Vec<PullRequest> = resp
            .json()
            .await
            .map_err(|e| GithubError::Other(format!("parse: {e}")))?;
        Ok(prs.into_iter().next())
    }

    pub async fn fetch_pr_description(&self, number: u64) -> Result<PrDescription, GithubError> {
        let url = format!(
            "{}/repos/{}/{}/pulls/{}",
            self.base_url, self.owner, self.repo, number
        );
        let resp = self
            .http
            .get(&url)
            .headers(self.headers()?)
            .send()
            .await
            .map_err(|e| GithubError::Network(e.to_string()))?;

        let status = resp.status();
        if status.as_u16() == 401 {
            return Err(GithubError::Unauthorized);
        }
        if status.as_u16() == 404 {
            return Err(GithubError::NotFound(format!("PR #{number}")));
        }
        if !status.is_success() {
            return Err(GithubError::Other(format!(
                "unexpected status {}",
                status.as_u16()
            )));
        }

        let etag = resp
            .headers()
            .get("etag")
            .and_then(|v| v.to_str().ok())
            .map(std::string::ToString::to_string);

        let body_only: PullRequestBodyOnly = resp
            .json()
            .await
            .map_err(|e| GithubError::Other(format!("parse: {e}")))?;

        Ok(PrDescription {
            body: body_only.body.unwrap_or_default(),
            etag,
        })
    }

    pub async fn patch_pr_description(
        &self,
        number: u64,
        new_body: &str,
        expected_etag: Option<&str>,
    ) -> Result<(), GithubError> {
        let url = format!(
            "{}/repos/{}/{}/pulls/{}",
            self.base_url, self.owner, self.repo, number
        );
        let mut headers = self.headers()?;
        if let Some(tag) = expected_etag {
            headers.insert(
                "If-Match",
                HeaderValue::from_str(tag)
                    .map_err(|e| GithubError::Other(format!("bad etag header: {e}")))?,
            );
        }

        let resp = self
            .http
            .patch(&url)
            .headers(headers)
            .json(&serde_json::json!({ "body": new_body }))
            .send()
            .await
            .map_err(|e| GithubError::Network(e.to_string()))?;

        let status = resp.status();
        if status.as_u16() == 401 {
            return Err(GithubError::Unauthorized);
        }
        if status.as_u16() == 412 {
            // ETag mismatch — refetch and surface the latest body so the
            // caller can rebuild + retry once.
            let latest = self.fetch_pr_description(number).await?;
            return Err(GithubError::ETagMismatch {
                latest_body: latest.body,
            });
        }
        if status.is_server_error() {
            return Err(GithubError::Network(format!("GitHub {}", status.as_u16())));
        }
        if !status.is_success() {
            return Err(GithubError::Other(format!(
                "unexpected status {}",
                status.as_u16()
            )));
        }
        Ok(())
    }
}

/// Parse `<owner>/<repo>` out of a GitHub-shaped remote URL. Returns `None`
/// for unrecognized inputs. Pure function — no I/O.
// find()-derived indices are in-bounds by construction (colon_idx+1,
// slash+1 always < len) — the audit §1.4 verified this class.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "find()-derived slice offsets are in-bounds by construction"
)]
pub fn parse_owner_repo_from_remote(remote_url: &str) -> Option<(String, String)> {
    let trimmed = remote_url.trim();
    if trimmed.is_empty() {
        return None;
    }

    // SSH form: git@host:owner/repo[.git]
    if let Some(after_at) = trimmed.strip_prefix("git@") {
        if let Some(colon_idx) = after_at.find(':') {
            let path = &after_at[colon_idx + 1..];
            return split_owner_repo(path);
        }
    }

    // HTTPS form (and ssh://) — pull out the path after the host.
    for prefix in ["https://", "http://", "ssh://"] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            if let Some(slash) = rest.find('/') {
                let path = &rest[slash + 1..];
                return split_owner_repo(path);
            }
        }
    }
    None
}

fn split_owner_repo(path: &str) -> Option<(String, String)> {
    let cleaned = path.trim_end_matches('/').trim_end_matches(".git");
    let mut parts = cleaned.splitn(2, '/');
    let owner = parts.next()?.to_string();
    let repo = parts.next()?.to_string();
    if owner.is_empty() || repo.is_empty() || repo.contains('/') {
        // Multi-segment paths (GitLab subgroups) aren't valid for GitHub.
        return None;
    }
    Some((owner, repo))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn make_client(server: &MockServer) -> GithubClient {
        GithubClient::new(
            &server.uri(),
            "test-token-ghp".to_string(),
            "heirloom".to_string(),
            "gurgeh".to_string(),
        )
    }

    // ─── parse_owner_repo_from_remote ─────────────────────────

    #[test]
    fn parse_owner_repo_https() {
        assert_eq!(
            parse_owner_repo_from_remote("https://github.com/heirloom/gurgeh.git"),
            Some(("heirloom".to_string(), "gurgeh".to_string()))
        );
        assert_eq!(
            parse_owner_repo_from_remote("https://github.com/heirloom/gurgeh"),
            Some(("heirloom".to_string(), "gurgeh".to_string()))
        );
    }

    #[test]
    fn parse_owner_repo_ssh() {
        assert_eq!(
            parse_owner_repo_from_remote("git@github.com:heirloom/gurgeh.git"),
            Some(("heirloom".to_string(), "gurgeh".to_string()))
        );
    }

    #[test]
    fn parse_owner_repo_enterprise() {
        assert_eq!(
            parse_owner_repo_from_remote("https://github.example.com/heirloom/gurgeh.git"),
            Some(("heirloom".to_string(), "gurgeh".to_string()))
        );
    }

    #[test]
    fn parse_owner_repo_rejects_subgroup_paths() {
        // GitHub doesn't have subgroups; a multi-segment path is GitLab.
        assert_eq!(
            parse_owner_repo_from_remote("git@gitlab.com:group/sub/repo.git"),
            None
        );
    }

    #[test]
    fn parse_owner_repo_handles_malformed() {
        assert_eq!(parse_owner_repo_from_remote(""), None);
        assert_eq!(parse_owner_repo_from_remote("git@:"), None);
        assert_eq!(parse_owner_repo_from_remote("not-a-url"), None);
    }

    // ─── from_env ──────────────────────────────────────────────

    use std::sync::Mutex;
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct EnvGuard {
        original: Vec<(String, Option<String>)>,
    }

    impl EnvGuard {
        fn set(vars: &[(&str, Option<&str>)]) -> Self {
            let original: Vec<(String, Option<String>)> = vars
                .iter()
                .map(|(k, _)| (k.to_string(), std::env::var(k).ok()))
                .collect();
            for (k, v) in vars {
                match v {
                    Some(val) => std::env::set_var(k, val),
                    None => std::env::remove_var(k),
                }
            }
            Self { original }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            for (k, v) in &self.original {
                match v {
                    Some(val) => std::env::set_var(k, val),
                    None => std::env::remove_var(k),
                }
            }
        }
    }

    #[test]
    fn from_env_happy_path() {
        let _lock = ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _g = EnvGuard::set(&[
            ("GITHUB_TOKEN", Some("ghp_xxxx")),
            ("GURGEH_GITHUB_OWNER", Some("heirloom")),
            ("GURGEH_GITHUB_REPO", Some("gurgeh")),
            ("GURGEH_GITHUB_API_URL", None),
        ]);
        let client = GithubClient::from_env().expect("from_env should succeed");
        assert_eq!(client.owner, "heirloom");
        assert_eq!(client.repo, "gurgeh");
        assert_eq!(client.base_url, "https://api.github.com");
    }

    #[test]
    fn from_env_uses_custom_api_url() {
        let _lock = ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _g = EnvGuard::set(&[
            ("GITHUB_TOKEN", Some("ghp_xxxx")),
            ("GURGEH_GITHUB_OWNER", Some("heirloom")),
            ("GURGEH_GITHUB_REPO", Some("gurgeh")),
            (
                "GURGEH_GITHUB_API_URL",
                Some("https://github.example.com/api/v3"),
            ),
        ]);
        let client = GithubClient::from_env().unwrap();
        assert_eq!(client.base_url, "https://github.example.com/api/v3");
    }

    #[test]
    fn from_env_missing_token_errs() {
        let _lock = ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _g = EnvGuard::set(&[
            ("GITHUB_TOKEN", None),
            ("GURGEH_GITHUB_OWNER", Some("heirloom")),
            ("GURGEH_GITHUB_REPO", Some("gurgeh")),
        ]);
        let err = GithubClient::from_env().unwrap_err();
        match err {
            GithubError::ConfigMissing { var_name } => {
                assert_eq!(var_name, "GITHUB_TOKEN");
            }
            other => panic!("expected ConfigMissing(GITHUB_TOKEN), got {other:?}"),
        }
    }

    // ─── locate_pr_by_branch ──────────────────────────────────

    #[tokio::test]
    async fn locate_pr_happy_returns_first() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/heirloom/gurgeh/pulls"))
            .and(query_param("head", "heirloom:feat/x"))
            .and(query_param("state", "open"))
            .and(header("Authorization", "Bearer test-token-ghp"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"[{"number":3,"title":"feat","state":"open","head":{"ref":"feat/x"},"base":{"ref":"main"},"html_url":"https://github.com/h/c/pull/3"}]"#,
            ))
            .mount(&server)
            .await;

        let client = make_client(&server);
        let pr = client.locate_pr_by_branch("feat/x").await.unwrap().unwrap();
        assert_eq!(pr.number, 3);
        assert_eq!(pr.head.ref_, "feat/x");
    }

    #[tokio::test]
    async fn locate_pr_empty_returns_none() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/heirloom/gurgeh/pulls"))
            .respond_with(ResponseTemplate::new(200).set_body_string("[]"))
            .mount(&server)
            .await;
        let client = make_client(&server);
        assert!(client
            .locate_pr_by_branch("feat/x")
            .await
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn locate_pr_unauthorized() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/heirloom/gurgeh/pulls"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;
        let client = make_client(&server);
        let err = client.locate_pr_by_branch("x").await.unwrap_err();
        assert!(matches!(err, GithubError::Unauthorized));
    }

    #[tokio::test]
    async fn locate_pr_5xx_is_network() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/heirloom/gurgeh/pulls"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        let client = make_client(&server);
        let err = client.locate_pr_by_branch("x").await.unwrap_err();
        assert!(matches!(err, GithubError::Network(_)));
    }

    // ─── fetch_pr_description ─────────────────────────────────

    #[tokio::test]
    async fn fetch_pr_description_captures_etag() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/heirloom/gurgeh/pulls/3"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("ETag", "W/\"abc\"")
                    .set_body_string(r#"{"body":"hello"}"#),
            )
            .mount(&server)
            .await;
        let client = make_client(&server);
        let desc = client.fetch_pr_description(3).await.unwrap();
        assert_eq!(desc.body, "hello");
        assert_eq!(desc.etag.as_deref(), Some("W/\"abc\""));
    }

    #[tokio::test]
    async fn fetch_pr_description_null_body_becomes_empty_string() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/heirloom/gurgeh/pulls/3"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"body":null}"#))
            .mount(&server)
            .await;
        let client = make_client(&server);
        let desc = client.fetch_pr_description(3).await.unwrap();
        assert_eq!(desc.body, "");
    }

    #[tokio::test]
    async fn fetch_pr_description_not_found() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/heirloom/gurgeh/pulls/999"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let client = make_client(&server);
        let err = client.fetch_pr_description(999).await.unwrap_err();
        assert!(matches!(err, GithubError::NotFound(_)));
    }

    // ─── patch_pr_description ─────────────────────────────────

    #[tokio::test]
    async fn patch_pr_description_happy_no_etag() {
        let server = MockServer::start().await;
        Mock::given(method("PATCH"))
            .and(path("/repos/heirloom/gurgeh/pulls/3"))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"body":"new"}"#))
            .mount(&server)
            .await;
        let client = make_client(&server);
        client.patch_pr_description(3, "new", None).await.unwrap();
    }

    #[tokio::test]
    async fn patch_pr_description_sends_if_match_when_etag_provided() {
        let server = MockServer::start().await;
        Mock::given(method("PATCH"))
            .and(path("/repos/heirloom/gurgeh/pulls/3"))
            .and(header("If-Match", "W/\"abc\""))
            .respond_with(ResponseTemplate::new(200).set_body_string(r#"{"body":"new"}"#))
            .mount(&server)
            .await;
        let client = make_client(&server);
        client
            .patch_pr_description(3, "new", Some("W/\"abc\""))
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn patch_pr_description_412_refetches_and_returns_etag_mismatch() {
        let server = MockServer::start().await;
        // First the PATCH returns 412
        Mock::given(method("PATCH"))
            .and(path("/repos/heirloom/gurgeh/pulls/3"))
            .respond_with(ResponseTemplate::new(412))
            .mount(&server)
            .await;
        // Then the client refetches via GET
        Mock::given(method("GET"))
            .and(path("/repos/heirloom/gurgeh/pulls/3"))
            .respond_with(
                ResponseTemplate::new(200).set_body_string(r#"{"body":"latest-from-server"}"#),
            )
            .mount(&server)
            .await;
        let client = make_client(&server);
        let err = client
            .patch_pr_description(3, "new", Some("W/\"old\""))
            .await
            .unwrap_err();
        match err {
            GithubError::ETagMismatch { latest_body } => {
                assert_eq!(latest_body, "latest-from-server");
            }
            other => panic!("expected ETagMismatch, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn patch_pr_description_401_is_unauthorized() {
        let server = MockServer::start().await;
        Mock::given(method("PATCH"))
            .and(path("/repos/heirloom/gurgeh/pulls/3"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;
        let client = make_client(&server);
        let err = client
            .patch_pr_description(3, "new", None)
            .await
            .unwrap_err();
        assert!(matches!(err, GithubError::Unauthorized));
    }

    #[tokio::test]
    async fn patch_pr_description_5xx_is_network() {
        let server = MockServer::start().await;
        Mock::given(method("PATCH"))
            .and(path("/repos/heirloom/gurgeh/pulls/3"))
            .respond_with(ResponseTemplate::new(503))
            .mount(&server)
            .await;
        let client = make_client(&server);
        let err = client
            .patch_pr_description(3, "new", None)
            .await
            .unwrap_err();
        assert!(matches!(err, GithubError::Network(_)));
    }
}
