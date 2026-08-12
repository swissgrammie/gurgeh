//! `GitLab` API client for the `gurgeh mr-update` flow.
//!
//! This module provides a small, hand-written `reqwest`-based wrapper around
//! the four `GitLab` REST endpoints Gurgeh needs to populate a Merge
//! Request's description with intent provenance:
//!
//! 1. Locate an open MR by source branch.
//! 2. Fetch an MR's description (with `ETag` for optimistic concurrency).
//! 3. PATCH an MR's description, optionally with `If-Match` for ETag-aware
//!    concurrent edit handling.
//! 4. (Pure helper) Best-effort parse a numeric project id from a `git remote`
//!    URL.
//!
//! ## Auth + identity contract
//!
//! All configuration comes from environment variables — never persisted to
//! disk and never logged:
//!
//! - `GURGEH_GITLAB_URL` — base URL, e.g. `https://gitlab.com` or
//!   `https://gitlab.example.com`.
//! - `GURGEH_GITLAB_TOKEN` — per-user Personal Access Token (PAT).
//! - `GURGEH_GITLAB_PROJECT_ID` — numeric project id; required.
//!
//! The env var is the source of truth for the project id;
//! [`parse_project_id_from_remote`] is a best-effort convenience that returns
//! `None` for the common case (self-hosted, subgroup, SSH remotes) because the
//! numeric id cannot be derived from a URL alone.
//!
//! This module is intentionally standalone: sub-step 5 of the design (push
//! flow integration) is a separate change that consumes this client.

use serde::Deserialize;

/// Errors produced by the `GitLab` client.
///
/// Variants are designed to give callers actionable next steps without
/// leaking the PAT or other sensitive request details.
#[derive(thiserror::Error, Debug)]
pub enum GitlabError {
    /// The token was rejected by `GitLab`.
    ///
    /// The wedge's design is "do not queue on auth errors": auth is the
    /// actor's problem, not the network's.
    #[error("GitLab token expired or invalid; refresh GURGEH_GITLAB_TOKEN and retry")]
    Unauthorized,

    /// The targeted resource (project, MR, etc.) was not found.
    #[error("GitLab resource not found: {0}")]
    NotFound(String),

    /// The MR description was modified concurrently. The caller should
    /// replace its marker block in [`Self::ETagMismatch::latest_description`]
    /// and retry once.
    #[error("MR description was modified concurrently; refetch and retry once")]
    ETagMismatch {
        /// The latest description as fetched from `GitLab` on the conflict
        /// response, so the caller can rebuild its marker block without a
        /// second round-trip.
        latest_description: String,
    },

    /// Any transport / 5xx / decode error. Treated as retryable by the
    /// queue in sub-step 5.
    #[error("GitLab network error: {0}")]
    Network(String),

    /// A required environment variable was missing when constructing a
    /// client via [`GitlabClient::from_env`].
    #[error("Required env var not set: {var_name}. Set it in your shell rc.")]
    ConfigMissing { var_name: String },

    /// Catch-all for unexpected `GitLab` responses (4xx other than 401/404/412).
    #[error("GitLab API error: {0}")]
    Other(String),
}

/// A `GitLab` merge request, decoded from the JSON returned by
/// `GET /projects/:id/merge_requests`.
///
/// This is a deliberately small subset of `GitLab`'s MR shape — only the
/// fields Gurgeh needs. Additional fields are ignored on decode.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct MergeRequest {
    /// Project-scoped MR id (the user-visible "!123" number).
    pub iid: u64,
    /// MR title.
    pub title: String,
    /// MR state (`opened`, `closed`, `merged`).
    pub state: String,
    /// Source branch the MR is built from.
    pub source_branch: String,
    /// Target branch the MR will merge into.
    pub target_branch: String,
    /// Web UI URL — used when surfacing the MR back to the engineer.
    pub web_url: String,
}

/// The MR description as Gurgeh needs to round-trip it.
///
/// `etag` is captured from the response headers (when present) so callers
/// can pass it back to [`GitlabClient::patch_mr_description`] for optimistic
/// concurrency control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MrDescription {
    /// MR description body.
    pub description: String,
    /// `ETag` (or weak `ETag`) from the GET response, if `GitLab` sent one.
    pub etag: Option<String>,
}

/// Hand-written `reqwest` wrapper for the four `GitLab` endpoints Gurgeh
/// uses.
///
/// Construct via [`GitlabClient::from_env`] in production code, or
/// [`GitlabClient::new`] in tests (e.g. pointed at a `wiremock::MockServer`).
#[derive(Debug, Clone)]
pub struct GitlabClient {
    base_url: String,
    token: String,
    project_id: u64,
    http: reqwest::Client,
}

impl GitlabClient {
    /// Build a client from the three Gurgeh `GitLab` env vars. Returns
    /// [`GitlabError::ConfigMissing`] for the first one that is unset.
    ///
    /// This wrapper is intentionally thin: the real validation work lives in
    /// [`Self::from_config`] which is unit-tested without env-var mutation.
    pub fn from_env() -> Result<Self, GitlabError> {
        let base_url = read_env("GURGEH_GITLAB_URL")?;
        let token = read_env("GURGEH_GITLAB_TOKEN")?;
        let project_id_str = read_env("GURGEH_GITLAB_PROJECT_ID")?;
        let project_id = project_id_str.parse::<u64>().map_err(|e| {
            GitlabError::Other(format!(
                "GURGEH_GITLAB_PROJECT_ID must be a positive integer; got {project_id_str:?} ({e})"
            ))
        })?;
        Self::new(&base_url, token, project_id)
    }

    /// Construct a client from explicit values. Used by tests to point at a
    /// mock server, and by [`Self::from_env`] after env-var resolution.
    pub fn new(base_url: &str, token: String, project_id: u64) -> Result<Self, GitlabError> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("gurgeh/", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| GitlabError::Network(format!("failed to build http client: {e}")))?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            token,
            project_id,
            http,
        })
    }

    /// Locate the first open MR whose source branch matches `source_branch`.
    ///
    /// Returns `Ok(None)` when the branch has no open MR yet — this is the
    /// "MR doesn't exist yet" path the queue in sub-step 5 will use to defer
    /// the description update; it is **not** an error.
    pub async fn locate_mr_by_branch(
        &self,
        source_branch: &str,
    ) -> Result<Option<MergeRequest>, GitlabError> {
        let url = format!(
            "{}/api/v4/projects/{}/merge_requests",
            self.base_url, self.project_id
        );
        let resp = self
            .http
            .get(&url)
            .bearer_auth(&self.token)
            .query(&[("source_branch", source_branch), ("state", "opened")])
            .send()
            .await
            .map_err(|e| network_err(&e))?;

        let status = resp.status();
        if status.is_success() {
            let mrs: Vec<MergeRequest> = resp.json().await.map_err(|e| network_err(&e))?;
            return Ok(mrs.into_iter().next());
        }
        Err(map_status(
            status,
            format!("project {} merge_requests list", self.project_id),
            resp,
        )
        .await)
    }

    /// Fetch an MR's description plus its `ETag` (when present).
    pub async fn fetch_mr_description(&self, iid: u64) -> Result<MrDescription, GitlabError> {
        let url = format!(
            "{}/api/v4/projects/{}/merge_requests/{}",
            self.base_url, self.project_id, iid
        );
        let resp = self
            .http
            .get(&url)
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|e| network_err(&e))?;

        let status = resp.status();
        if status.is_success() {
            let etag = resp
                .headers()
                .get(reqwest::header::ETAG)
                .and_then(|v| v.to_str().ok())
                .map(std::string::ToString::to_string);
            let body: MrShowResponse = resp.json().await.map_err(|e| network_err(&e))?;
            return Ok(MrDescription {
                description: body.description.unwrap_or_default(),
                etag,
            });
        }
        Err(map_status(status, format!("MR !{iid}"), resp).await)
    }

    /// PATCH an MR's description, optionally with an `If-Match` header for
    /// ETag-aware concurrency.
    ///
    /// On a 412 from the server, this method fetches the latest description
    /// and returns it inside [`GitlabError::ETagMismatch`] so the caller can
    /// rebuild only its marker block and retry exactly once.
    pub async fn patch_mr_description(
        &self,
        iid: u64,
        new_description: &str,
        expected_etag: Option<&str>,
    ) -> Result<(), GitlabError> {
        let url = format!(
            "{}/api/v4/projects/{}/merge_requests/{}",
            self.base_url, self.project_id, iid
        );
        let body = serde_json::json!({ "description": new_description });
        let mut req = self.http.put(&url).bearer_auth(&self.token).json(&body);
        if let Some(etag) = expected_etag {
            req = req.header(reqwest::header::IF_MATCH, etag);
        }
        let resp = req.send().await.map_err(|e| network_err(&e))?;
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        if status.as_u16() == 412 {
            // Race against a concurrent edit. Fetch the latest body so the
            // caller can rebuild its marker block and retry once.
            let latest = self.fetch_mr_description(iid).await?;
            return Err(GitlabError::ETagMismatch {
                latest_description: latest.description,
            });
        }
        Err(map_status(status, format!("MR !{iid} update"), resp).await)
    }
}

/// Read an env var, returning [`GitlabError::ConfigMissing`] if unset or empty.
fn read_env(name: &str) -> Result<String, GitlabError> {
    match std::env::var(name) {
        Ok(v) if !v.is_empty() => Ok(v),
        _ => Err(GitlabError::ConfigMissing {
            var_name: name.to_string(),
        }),
    }
}

/// Convert a non-success response status to a typed `GitlabError`.
async fn map_status(
    status: reqwest::StatusCode,
    context: String,
    resp: reqwest::Response,
) -> GitlabError {
    match status.as_u16() {
        401 => GitlabError::Unauthorized,
        404 => GitlabError::NotFound(context),
        500..=599 => {
            let body = resp.text().await.unwrap_or_default();
            GitlabError::Network(format!(
                "GitLab returned {} for {}: {}",
                status,
                context,
                truncate(&body, 200)
            ))
        }
        _ => {
            let body = resp.text().await.unwrap_or_default();
            GitlabError::Other(format!(
                "GitLab returned {} for {}: {}",
                status,
                context,
                truncate(&body, 200)
            ))
        }
    }
}

/// Map a transport-level `reqwest::Error` to a Gurgeh network error.
fn network_err(e: &reqwest::Error) -> GitlabError {
    GitlabError::Network(e.to_string())
}

// idx+marker.len() derives from find() — in-bounds by construction.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "find()-derived slice offsets are in-bounds by construction"
)]
fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        // Cut at the nearest char boundary at or below `max`: byte-slicing
        // at `max` panics on multibyte UTF-8 — 67 CJK chars is 201 bytes
        // with byte 200 mid-char (audit §3.2 R2, GitLab API error bodies).
        format!("{}...", &s[..s.floor_char_boundary(max)])
    }
}

/// Internal response shape for `GET /merge_requests/:iid`. The full `GitLab`
/// payload has many more fields; we only need `description`.
#[derive(Deserialize)]
struct MrShowResponse {
    description: Option<String>,
}

/// Best-effort parse of a numeric `GitLab` project id from a `git remote` URL.
///
/// This is intentionally limited: `GitLab`'s numeric project id is **not**
/// derivable from `https://host/group/repo.git` or `git@host:group/repo.git`
/// without an API round-trip (the URL carries the path-encoded "group/repo"
/// slug, not the integer id). Gurgeh's contract is therefore that
/// `GURGEH_GITLAB_PROJECT_ID` is the source of truth; this helper exists
/// only for forward compatibility with future URL shapes that *do* embed the
/// numeric id (e.g. `gitlab.com/-/projects/12345`) or for internal mirrors
/// that reference the id directly.
///
/// Returns `None` for:
/// - `https://gitlab.com/group/repo.git` (path slug, not numeric)
/// - `git@gitlab.com:group/repo.git`     (path slug, not numeric)
/// - any malformed input
///
/// Callers MUST prefer `GURGEH_GITLAB_PROJECT_ID` when set; this function
/// is best-effort by design.
// idx+marker.len() derives from find() — in-bounds by construction; the
// guard chain over URL forms is sequential.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::excessive_nesting,
    reason = "find()-derived slice offsets are in-bounds by construction; sequential guard chain over URL forms"
)]
pub fn parse_project_id_from_remote(remote_url: &str) -> Option<u64> {
    let trimmed = remote_url.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Form: gitlab.com/-/projects/<id> or gitlab.com/api/v4/projects/<id>
    // Surface this if anyone ever wires it; otherwise return None.
    for marker in &["/-/projects/", "/api/v4/projects/"] {
        if let Some(idx) = trimmed.find(marker) {
            let rest = &trimmed[idx + marker.len()..];
            let id_str: String = rest.chars().take_while(char::is_ascii_digit).collect();
            if !id_str.is_empty() {
                if let Ok(id) = id_str.parse::<u64>() {
                    return Some(id);
                }
            }
        }
    }

    // For all other shapes (HTTPS slug, SSH slug, subgroups, malformed), the
    // env var is the source of truth. Return None and let the caller fall
    // back to GURGEH_GITLAB_PROJECT_ID.
    None
}

// ─────────────────────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use wiremock::matchers::{header, method, path, query_param};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    // env-var manipulation must be serialized: cargo runs unit tests in
    // parallel by default and `std::env::set_var` mutates a process-global.
    static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// RAII guard that restores prior env-var state when dropped, even on
    /// panic. Tests that mutate env vars MUST hold `ENV_LOCK` for the full
    /// lifetime of any `EnvGuard`s they create.
    struct EnvGuard {
        key: &'static str,
        previous: Option<String>,
    }

    impl EnvGuard {
        fn set(key: &'static str, value: &str) -> Self {
            let previous = std::env::var(key).ok();
            std::env::set_var(key, value);
            Self { key, previous }
        }

        fn unset(key: &'static str) -> Self {
            let previous = std::env::var(key).ok();
            std::env::remove_var(key);
            Self { key, previous }
        }
    }

    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match &self.previous {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }

    fn make_client(base_url: &str) -> GitlabClient {
        GitlabClient::new(base_url, "test-token".to_string(), 42)
            .expect("client construction must succeed")
    }

    // ────────────────────────────────────────────────────────────
    // parse_project_id_from_remote — pure URL parser
    // ────────────────────────────────────────────────────────────

    #[test]
    fn parse_project_id_https_slug_returns_none() {
        // HTTPS slug carries the path, not the numeric id.
        assert_eq!(
            parse_project_id_from_remote("https://gitlab.com/group/repo.git"),
            None
        );
        assert_eq!(
            parse_project_id_from_remote("https://gitlab.com/group/repo"),
            None
        );
    }

    #[test]
    fn parse_project_id_ssh_slug_returns_none() {
        assert_eq!(
            parse_project_id_from_remote("git@gitlab.com:group/repo.git"),
            None
        );
        assert_eq!(
            parse_project_id_from_remote("git@gitlab.example.com:group/sub/repo.git"),
            None
        );
    }

    #[test]
    fn parse_project_id_subgroup_returns_none() {
        // Self-hosted, subgroup. URL alone cannot give the numeric id.
        assert_eq!(
            parse_project_id_from_remote("https://gitlab.example.com/team/sub/repo.git"),
            None
        );
    }

    #[test]
    fn parse_project_id_malformed_returns_none() {
        assert_eq!(parse_project_id_from_remote(""), None);
        assert_eq!(parse_project_id_from_remote("not-a-url"), None);
        assert_eq!(parse_project_id_from_remote("ftp://nope"), None);
    }

    #[test]
    fn parse_project_id_recognises_explicit_numeric_id_form() {
        // Forward-compat: if the URL ever does carry a numeric id, return it.
        assert_eq!(
            parse_project_id_from_remote("https://gitlab.com/-/projects/12345"),
            Some(12345)
        );
        assert_eq!(
            parse_project_id_from_remote(
                "https://gitlab.example.com/api/v4/projects/9001/merge_requests"
            ),
            Some(9001)
        );
    }

    #[test]
    fn parse_project_id_explicit_numeric_id_with_trailing_garbage() {
        // Stops at the first non-digit so callers don't see "12345abc" coerced.
        assert_eq!(
            parse_project_id_from_remote("https://gitlab.com/-/projects/12345-foo"),
            Some(12345)
        );
        assert_eq!(
            parse_project_id_from_remote("https://gitlab.com/-/projects/abc"),
            None
        );
    }

    // ────────────────────────────────────────────────────────────
    // from_env — config plumbing (serialized via ENV_LOCK)
    // ────────────────────────────────────────────────────────────

    #[test]
    fn from_env_missing_url_returns_config_missing() {
        let _g = ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _u = EnvGuard::unset("GURGEH_GITLAB_URL");
        let _t = EnvGuard::set("GURGEH_GITLAB_TOKEN", "tok");
        let _p = EnvGuard::set("GURGEH_GITLAB_PROJECT_ID", "1");

        match GitlabClient::from_env() {
            Err(GitlabError::ConfigMissing { var_name }) => {
                assert_eq!(var_name, "GURGEH_GITLAB_URL");
            }
            other => panic!("expected ConfigMissing(GURGEH_GITLAB_URL), got {other:?}"),
        }
    }

    #[test]
    fn from_env_missing_token_returns_config_missing() {
        let _g = ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _u = EnvGuard::set("GURGEH_GITLAB_URL", "https://gitlab.example.com");
        let _t = EnvGuard::unset("GURGEH_GITLAB_TOKEN");
        let _p = EnvGuard::set("GURGEH_GITLAB_PROJECT_ID", "1");

        match GitlabClient::from_env() {
            Err(GitlabError::ConfigMissing { var_name }) => {
                assert_eq!(var_name, "GURGEH_GITLAB_TOKEN");
            }
            other => panic!("expected ConfigMissing(GURGEH_GITLAB_TOKEN), got {other:?}"),
        }
    }

    #[test]
    fn from_env_missing_project_id_returns_config_missing() {
        let _g = ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _u = EnvGuard::set("GURGEH_GITLAB_URL", "https://gitlab.example.com");
        let _t = EnvGuard::set("GURGEH_GITLAB_TOKEN", "tok");
        let _p = EnvGuard::unset("GURGEH_GITLAB_PROJECT_ID");

        match GitlabClient::from_env() {
            Err(GitlabError::ConfigMissing { var_name }) => {
                assert_eq!(var_name, "GURGEH_GITLAB_PROJECT_ID");
            }
            other => panic!("expected ConfigMissing(GURGEH_GITLAB_PROJECT_ID), got {other:?}"),
        }
    }

    #[test]
    fn from_env_non_numeric_project_id_returns_other() {
        let _g = ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _u = EnvGuard::set("GURGEH_GITLAB_URL", "https://gitlab.example.com");
        let _t = EnvGuard::set("GURGEH_GITLAB_TOKEN", "tok");
        let _p = EnvGuard::set("GURGEH_GITLAB_PROJECT_ID", "not-a-number");

        match GitlabClient::from_env() {
            Err(GitlabError::Other(msg)) => {
                assert!(
                    msg.contains("GURGEH_GITLAB_PROJECT_ID"),
                    "error must name the offending var; got: {msg}"
                );
            }
            other => panic!("expected Other, got {other:?}"),
        }
    }

    #[test]
    fn from_env_happy_path_constructs_client() {
        let _g = ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let _u = EnvGuard::set("GURGEH_GITLAB_URL", "https://gitlab.example.com/");
        let _t = EnvGuard::set("GURGEH_GITLAB_TOKEN", "tok");
        let _p = EnvGuard::set("GURGEH_GITLAB_PROJECT_ID", "42");

        let client = GitlabClient::from_env().expect("happy path must succeed");
        // Trailing slash must be normalised away so URL composition is clean.
        assert_eq!(client.base_url, "https://gitlab.example.com");
        assert_eq!(client.project_id, 42);
    }

    // ────────────────────────────────────────────────────────────
    // locate_mr_by_branch
    // ────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn locate_mr_by_branch_returns_first_match() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v4/projects/42/merge_requests"))
            .and(query_param("source_branch", "feature/x"))
            .and(query_param("state", "opened"))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([
                {
                    "iid": 7,
                    "title": "Add x",
                    "state": "opened",
                    "source_branch": "feature/x",
                    "target_branch": "main",
                    "web_url": "https://gitlab.example.com/g/r/-/merge_requests/7"
                }
            ])))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        let mr = client
            .locate_mr_by_branch("feature/x")
            .await
            .expect("ok response")
            .expect("MR should be found");
        assert_eq!(mr.iid, 7);
        assert_eq!(mr.source_branch, "feature/x");
        assert_eq!(mr.target_branch, "main");
    }

    #[tokio::test]
    async fn locate_mr_by_branch_empty_array_returns_none() {
        // AM-11 path: branch has no open MR yet → Ok(None), NOT an error.
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v4/projects/42/merge_requests"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!([])))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        let result = client.locate_mr_by_branch("feature/y").await.expect("ok");
        assert!(
            result.is_none(),
            "empty array must map to None, not an error"
        );
    }

    #[tokio::test]
    async fn locate_mr_by_branch_401_returns_unauthorized() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v4/projects/42/merge_requests"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        match client.locate_mr_by_branch("any").await {
            Err(GitlabError::Unauthorized) => {}
            other => panic!("expected Unauthorized, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn locate_mr_by_branch_404_returns_not_found() {
        // AM-24: project id mismatch → 404 from GitLab.
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v4/projects/42/merge_requests"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        match client.locate_mr_by_branch("any").await {
            Err(GitlabError::NotFound(ctx)) => {
                assert!(
                    ctx.contains("42"),
                    "context must reference the project id; got: {ctx}"
                );
            }
            other => panic!("expected NotFound, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn locate_mr_by_branch_5xx_returns_network() {
        // AM-16: 5xx is retryable; the queue in sub-step 5 will redrive.
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v4/projects/42/merge_requests"))
            .respond_with(ResponseTemplate::new(503).set_body_string("upstream busy"))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        match client.locate_mr_by_branch("any").await {
            Err(GitlabError::Network(msg)) => {
                assert!(
                    msg.contains("503"),
                    "network error must include status code; got: {msg}"
                );
            }
            other => panic!("expected Network, got {other:?}"),
        }
    }

    // ────────────────────────────────────────────────────────────
    // fetch_mr_description
    // ────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn fetch_mr_description_happy_path_captures_etag() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v4/projects/42/merge_requests/7"))
            .and(header("authorization", "Bearer test-token"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("ETag", "W/\"abc123\"")
                    .set_body_json(serde_json::json!({
                        "iid": 7,
                        "description": "Existing body"
                    })),
            )
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        let mr = client.fetch_mr_description(7).await.expect("ok");
        assert_eq!(mr.description, "Existing body");
        assert_eq!(mr.etag.as_deref(), Some("W/\"abc123\""));
    }

    #[tokio::test]
    async fn fetch_mr_description_handles_null_description() {
        // GitLab returns description: null for empty descriptions; we map to "".
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v4/projects/42/merge_requests/7"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "iid": 7,
                "description": null
            })))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        let mr = client.fetch_mr_description(7).await.expect("ok");
        assert_eq!(mr.description, "");
        assert!(mr.etag.is_none());
    }

    #[tokio::test]
    async fn fetch_mr_description_401_returns_unauthorized() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v4/projects/42/merge_requests/7"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        match client.fetch_mr_description(7).await {
            Err(GitlabError::Unauthorized) => {}
            other => panic!("expected Unauthorized, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn fetch_mr_description_404_returns_not_found() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/api/v4/projects/42/merge_requests/9999"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        match client.fetch_mr_description(9999).await {
            Err(GitlabError::NotFound(ctx)) => {
                assert!(ctx.contains("9999"), "context must mention the MR iid");
            }
            other => panic!("expected NotFound, got {other:?}"),
        }
    }

    // ────────────────────────────────────────────────────────────
    // patch_mr_description
    // ────────────────────────────────────────────────────────────

    #[tokio::test]
    async fn patch_mr_description_happy_path_no_etag() {
        let server = MockServer::start().await;
        Mock::given(method("PUT"))
            .and(path("/api/v4/projects/42/merge_requests/7"))
            .and(header("authorization", "Bearer test-token"))
            .and(header("content-type", "application/json"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "iid": 7,
                "description": "new body"
            })))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        client
            .patch_mr_description(7, "new body", None)
            .await
            .expect("ok");
    }

    #[tokio::test]
    async fn patch_mr_description_passes_if_match_when_etag_provided() {
        // AM-20 happy path: the ETag is forwarded so GitLab can detect concurrent edits.
        let server = MockServer::start().await;
        Mock::given(method("PUT"))
            .and(path("/api/v4/projects/42/merge_requests/7"))
            .and(header("if-match", "W/\"abc123\""))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "iid": 7,
                "description": "new body"
            })))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        client
            .patch_mr_description(7, "new body", Some("W/\"abc123\""))
            .await
            .expect("ok");
    }

    #[tokio::test]
    async fn patch_mr_description_412_returns_etag_mismatch_with_latest() {
        // AM-20 conflict path. PUT returns 412; client refetches and returns
        // the fresh description so the caller can rebuild its marker block.
        let server = MockServer::start().await;
        Mock::given(method("PUT"))
            .and(path("/api/v4/projects/42/merge_requests/7"))
            .respond_with(ResponseTemplate::new(412))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/api/v4/projects/42/merge_requests/7"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "iid": 7,
                "description": "freshly edited by someone else"
            })))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        match client
            .patch_mr_description(7, "stale body", Some("W/\"old\""))
            .await
        {
            Err(GitlabError::ETagMismatch { latest_description }) => {
                assert_eq!(latest_description, "freshly edited by someone else");
            }
            other => panic!("expected ETagMismatch, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn patch_mr_description_401_returns_unauthorized() {
        let server = MockServer::start().await;
        Mock::given(method("PUT"))
            .and(path("/api/v4/projects/42/merge_requests/7"))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        match client.patch_mr_description(7, "x", None).await {
            Err(GitlabError::Unauthorized) => {}
            other => panic!("expected Unauthorized, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn patch_mr_description_5xx_returns_network() {
        let server = MockServer::start().await;
        Mock::given(method("PUT"))
            .and(path("/api/v4/projects/42/merge_requests/7"))
            .respond_with(ResponseTemplate::new(502))
            .mount(&server)
            .await;

        let client = make_client(&server.uri());
        match client.patch_mr_description(7, "x", None).await {
            Err(GitlabError::Network(msg)) => {
                assert!(msg.contains("502"), "must include status code; got: {msg}");
            }
            other => panic!("expected Network, got {other:?}"),
        }
    }

    // ─────────────────────────────────────────────────────────────
    // truncate — byte-slice panic fix (audit §3.2 R2)
    // ─────────────────────────────────────────────────────────────

    #[test]
    fn truncate_survives_multibyte_utf8_at_the_cut_point() {
        // The audit's confirmed repro: 67 CJK chars (3 bytes each = 201
        // bytes) truncated at max=200 — byte 200 is mid-char. `&s[..200]`
        // panicked while FORMATTING the forge error; floor_char_boundary
        // must not.
        let s = "日".repeat(67);
        assert_eq!(s.len(), 201, "repro precondition");

        let out = truncate(&s, 200);

        // No panic above; verify sensible truncation: "..." appended to a
        // char-boundary prefix of the original, never exceeding 200 bytes.
        assert!(out.ends_with("..."), "got: {out:?}");
        let body = &out[..out.len() - 3];
        assert!(body.len() <= 200, "body {} bytes", body.len());
        assert!(s.starts_with(body), "body must be a prefix of the original");
        assert!(
            s.is_char_boundary(body.len()),
            "cut must land on a char boundary of the original string"
        );
    }

    #[test]
    fn truncate_short_input_is_unchanged() {
        let s = "short";
        assert_eq!(truncate(s, 200), s);
    }
}
