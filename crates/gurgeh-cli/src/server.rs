use std::sync::{Arc, Mutex};

use axum::{
    extract::{Path, Query, Request, State},
    http::{header, StatusCode},
    middleware::{self, Next},
    response::{Html, IntoResponse, Json, Response},
    routing::{get, patch},
    Router,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use gurgeh_reader::repo_display_name;
use gurgeh_schema::{
    ExitCodeSource, ReviewCurrentResponse, ReviewScope, ReviewStatus, RunOutcome, RunType,
};
use gurgeh_storage::{
    LocalStore, PromptFilter, PromptSortField, RunFilter, RunSortField, SessionFilter,
    SessionStore, SortOrder, StorageLayout,
};

pub(crate) struct AppState {
    store: Mutex<LocalStore>,
    project_scope: Option<String>,
    /// Per-launch secret required on state-changing endpoints. The server is
    /// localhost-only, but without this any local process (or a cross-origin
    /// form POST from a malicious page) could approve/skip reviews.
    auth_token: String,
}

impl AppState {
    fn with_store<T>(
        &self,
        f: impl FnOnce(&LocalStore) -> gurgeh_storage::Result<T>,
    ) -> Result<T, (StatusCode, String)> {
        let store = self.store.lock().map_err(|e| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("Lock poisoned: {e}"),
            )
        })?;
        f(&store).map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))
    }
}

pub async fn run_server(
    addr: &str,
    project_scope: Option<String>,
    auth_token: String,
) -> Result<(), Box<dyn std::error::Error>> {
    let layout = StorageLayout::default_location().ok_or("Could not determine home directory")?;
    run_server_at_root(addr, project_scope, auth_token, layout.root()).await
}

/// Serve the dashboard over a store rooted at an explicit directory instead
/// of the default `~/.gurgeh`. Used by `gurgeh demo`, whose isolated store
/// lives under `~/.gurgeh/demo`.
pub async fn run_server_at_root(
    addr: &str,
    project_scope: Option<String>,
    auth_token: String,
    store_root: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let store = LocalStore::open(store_root)?;

    let state = Arc::new(AppState {
        store: Mutex::new(store),
        project_scope,
        auth_token,
    });

    let app = build_router(state);

    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!("Listening on {addr}");
    axum::serve(listener, app).await?;
    Ok(())
}

fn build_router(state: Arc<AppState>) -> Router {
    // State-changing endpoints sit behind the per-launch token + Origin check;
    // read-only endpoints stay open (localhost bind is their boundary).
    let mutating = Router::new()
        .route("/api/runs/{id}/review", patch(patch_run_review))
        .route(
            "/api/runs/{id}/approve-passing",
            patch(patch_approve_passing),
        )
        .route("/api/prompts/{id}/review", patch(patch_prompt_review))
        .route_layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            require_local_auth,
        ));

    Router::new()
        .route("/api/runs", get(list_runs))
        .route("/api/runs/{id}", get(get_run))
        .route("/api/runs/{id}/sessions", get(get_run_sessions))
        .route("/api/runs/{id}/diff", get(get_run_diff))
        .route("/api/runs/{id}/commits", get(get_run_commits))
        .route("/api/runs/{id}/directory-tree", get(get_run_directory_tree))
        .route("/api/runs/{id}/unexplained", get(get_run_unexplained))
        .route("/api/runs/{id}/hot-files", get(get_run_hot_files))
        .route("/api/runs/{id}/failing", get(get_run_failing))
        .route("/api/prompts", get(list_prompts))
        .route("/api/prompts/{id}", get(get_prompt))
        .route("/api/prompts/{id}/sessions", get(get_prompt_sessions))
        .route(
            "/api/prompts/{id}/conversation",
            get(get_prompt_conversation),
        )
        .route("/api/sessions/{id}", get(get_session))
        .route("/api/review/current", get(get_review_current))
        .route("/static/style.css", get(serve_css))
        .route("/static/app.js", get(serve_js))
        .merge(mutating)
        .fallback(get(serve_frontend))
        .with_state(state)
}

/// Gate for state-changing endpoints: reject non-localhost Origins outright,
/// then require the per-launch token (header `X-Gurgeh-Token` or `?token=`).
async fn require_local_auth(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    if let Some(origin) = req
        .headers()
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
    {
        let localhost = origin.starts_with("http://127.0.0.1")
            || origin.starts_with("http://localhost")
            || origin.starts_with("http://[::1]");
        if !localhost {
            return (
                StatusCode::FORBIDDEN,
                "Cross-origin requests are not allowed".to_string(),
            )
                .into_response();
        }
    }

    let header_token = req
        .headers()
        .get("x-gurgeh-token")
        .and_then(|v| v.to_str().ok());
    let query_token = req
        .uri()
        .query()
        .and_then(|q| q.split('&').find_map(|kv| kv.strip_prefix("token=")));

    if header_token.or(query_token) != Some(state.auth_token.as_str()) {
        return (
            StatusCode::UNAUTHORIZED,
            "Missing or invalid token. Open the UI via the URL gurgeh printed at startup — it carries the launch token.".to_string(),
        )
            .into_response();
    }

    next.run(req).await
}

// ─── Query params ───────────────────────────────────────────

#[derive(Deserialize, Default)]
struct RunQueryParams {
    project_path: Option<String>,
    run_type: Option<String>,
    review_status: Option<String>,
    outcome: Option<String>,
    sort_by: Option<String>,
    sort_order: Option<String>,
    limit: Option<u32>,
}

// ─── Response types ─────────────────────────────────────────

#[derive(Serialize)]
struct RunListEntry {
    id: String,
    run_type: String,
    project_path: String,
    started_at: String,
    ended_at: String,
    duration_seconds: i64,
    session_count: i64,
    total_files_changed: i64,
    sessions_passed: i64,
    sessions_failed: i64,
    sessions_incomplete: i64,
    outcome: String,
    unexplained_count: i64,
    review_status: String,
}

#[derive(Serialize)]
struct SessionListEntry {
    id: String,
    run_id: Option<String>,
    source_session_id: String,
    slug: Option<String>,
    started_at: String,
    ended_at: String,
    duration_seconds: i64,
    message_count: i64,
    files_changed_count: i64,
    outcome: String,
    review_status: String,
    is_ralph_iteration: bool,
    ralph_iteration_index: Option<i64>,
    team_role: Option<String>,
}

#[derive(Serialize)]
struct DirectoryEntry {
    directory: String,
    files: Vec<FileEntry>,
    total_lines_added: u32,
    total_lines_removed: u32,
}

#[derive(Serialize)]
struct FileEntry {
    path: String,
    change_type: String,
    touch_count: u32,
    lines_added: u32,
    lines_removed: u32,
    discussed: Option<bool>,
}

#[derive(Serialize)]
struct DiffEntry {
    path: String,
    diff: String,
    source: String,
    /// Repo directory name for multi-repo prompts (ITW-63); None = the
    /// single root every pre-workspace client assumes.
    #[serde(skip_serializing_if = "Option::is_none")]
    repo: Option<String>,
}

#[derive(Deserialize)]
struct ReviewPatch {
    action: String,
    reviewer: Option<String>,
}

#[derive(Serialize)]
struct ReviewResult {
    status: String,
    count: Option<u32>,
}

#[derive(Deserialize, Default)]
struct PromptQueryParams {
    project_path: Option<String>,
    prompt_type: Option<String>,
    review_status: Option<String>,
    outcome: Option<String>,
    sort_by: Option<String>,
    sort_order: Option<String>,
    limit: Option<u32>,
}

#[derive(Serialize)]
struct PromptListEntry {
    id: String,
    prompt_type: String,
    user_message: String,
    project_path: String,
    started_at: String,
    ended_at: String,
    duration_seconds: i64,
    session_count: i64,
    task_count: i64,
    tasks_completed: i64,
    tasks_failed: i64,
    total_files_changed: i64,
    outcome: String,
    unexplained_count: i64,
    review_status: String,
    has_git_commit: bool,
}

#[derive(Serialize)]
#[serde(tag = "type")]
enum TimelineEntry {
    #[serde(rename = "message")]
    Message {
        role: String,
        text: String,
        timestamp: String,
        tool_calls: Vec<serde_json::Value>,
        is_compact_summary: bool,
    },
    #[serde(rename = "snapshot")]
    Snapshot {
        change_id: String,
        description: String,
        files: Vec<String>,
        lines_added: u32,
        lines_removed: u32,
        timestamp: String,
        task_name: Option<String>,
        /// Repo directory name; only set for multi-repo prompts (ITW-63) so
        /// single-repo timelines render without grouping chrome.
        #[serde(skip_serializing_if = "Option::is_none")]
        repo: Option<String>,
    },
    #[serde(rename = "git_commit")]
    GitCommit {
        sha: String,
        message: String,
        timestamp: String,
    },
}

type ApiResult<T> = Result<Json<T>, (StatusCode, String)>;

// uuid::Error is formatted only; by-value keeps `map_err(bad_uuid)` clean.
#[allow(
    clippy::needless_pass_by_value,
    reason = "tiny error type; by-value keeps map_err(bad_uuid) concise"
)]
fn bad_uuid(e: uuid::Error) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, format!("Invalid UUID: {e}"))
}

fn not_found(what: &str) -> (StatusCode, String) {
    (StatusCode::NOT_FOUND, format!("{what} not found"))
}

fn to_session_list_entry(e: gurgeh_storage::SessionIndexEntry) -> SessionListEntry {
    SessionListEntry {
        id: e.id.to_string(),
        run_id: e.run_id.map(|id| id.to_string()),
        source_session_id: e.source_session_id,
        slug: e.slug,
        started_at: e.started_at,
        ended_at: e.ended_at,
        duration_seconds: e.duration_seconds,
        message_count: e.message_count,
        files_changed_count: e.files_changed_count,
        outcome: e.outcome,
        review_status: e.review_status,
        is_ralph_iteration: e.is_ralph_iteration,
        ralph_iteration_index: e.ralph_iteration_index,
        team_role: e.team_role,
    }
}

fn to_file_entry(f: &gurgeh_schema::AggregateFileChange) -> FileEntry {
    FileEntry {
        path: f.path.clone(),
        change_type: format!("{:?}", f.change_type).to_lowercase(),
        touch_count: f.touch_count,
        lines_added: f.total_lines_added,
        lines_removed: f.total_lines_removed,
        discussed: f.discussed_in_conversation,
    }
}

// ─── Handlers ───────────────────────────────────────────────

async fn list_runs(
    State(state): State<Arc<AppState>>,
    Query(params): Query<RunQueryParams>,
) -> ApiResult<Vec<RunListEntry>> {
    let project_path = params.project_path.or_else(|| state.project_scope.clone());

    let filter = RunFilter {
        project_path,
        run_type: params.run_type.and_then(|s| parse_run_type(&s)),
        review_status: params.review_status.and_then(|s| parse_review_status(&s)),
        outcome: params.outcome.and_then(|s| parse_run_outcome(&s)),
        sort_by: params.sort_by.as_deref().map(parse_sort_field),
        sort_order: params.sort_order.as_deref().map(parse_sort_order),
        limit: params.limit,
        ..Default::default()
    };

    let entries = state.with_store(|s| s.list_runs(filter))?;

    let result: Vec<RunListEntry> = entries
        .into_iter()
        .map(|e| RunListEntry {
            id: e.id.to_string(),
            run_type: e.run_type,
            project_path: e.project_path,
            started_at: e.started_at,
            ended_at: e.ended_at,
            duration_seconds: e.duration_seconds,
            session_count: e.session_count,
            total_files_changed: e.total_files_changed,
            sessions_passed: e.sessions_passed,
            sessions_failed: e.sessions_failed,
            sessions_incomplete: e.sessions_incomplete,
            outcome: e.outcome,
            unexplained_count: e.unexplained_count,
            review_status: e.review_status,
        })
        .collect();

    Ok(Json(result))
}

async fn get_run(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<serde_json::Value> {
    let uuid = Uuid::parse_str(&id).map_err(bad_uuid)?;
    let run = state
        .with_store(|s| s.get_run(uuid))?
        .ok_or_else(|| not_found("Run"))?;
    let json = serde_json::to_value(&run)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json))
}

async fn get_run_sessions(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Vec<SessionListEntry>> {
    let uuid = Uuid::parse_str(&id).map_err(bad_uuid)?;
    let filter = SessionFilter {
        run_id: Some(uuid),
        ..Default::default()
    };
    let entries = state.with_store(|s| s.list_sessions(filter))?;
    Ok(Json(
        entries.into_iter().map(to_session_list_entry).collect(),
    ))
}

async fn get_run_diff(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Vec<DiffEntry>> {
    let uuid = Uuid::parse_str(&id).map_err(bad_uuid)?;
    let run = state
        .with_store(|s| s.get_run(uuid))?
        .ok_or_else(|| not_found("Run"))?;

    // Collect all jj changes from sessions in this run
    let sessions = state.with_store(|s| s.get_run_sessions(run.id))?;
    let all_changes: Vec<gurgeh_schema::JjChange> = sessions
        .iter()
        .flat_map(|s| s.jj_changes.iter().cloned())
        .collect();

    let repo_path = run
        .repo_root
        .clone()
        .unwrap_or_else(|| run.project_path.clone());
    // Multi-root aware (ITW-63): aggregate per repo group; single-root runs
    // serialize exactly as before (no `repo` key). `jj diff` shells out per
    // root, so run it on a blocking thread to avoid stalling tokio workers.
    let groups = tokio::task::spawn_blocking(move || {
        gurgeh_reader::aggregate_multi_root_diff(&repo_path, &all_changes)
    })
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("jj diff task failed: {e}"),
        )
    })?;
    let multi = groups.len() > 1;
    let result: Vec<DiffEntry> = groups
        .into_iter()
        .flat_map(|(root, hunks)| {
            let repo = multi.then(|| repo_display_name(&root).to_string());
            hunks.into_iter().map(move |h| DiffEntry {
                path: h.path,
                diff: h.diff,
                source: format!("{:?}", h.source).to_lowercase(),
                repo: repo.clone(),
            })
        })
        .collect();

    Ok(Json(result))
}

async fn get_run_commits(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Vec<serde_json::Value>> {
    let uuid = Uuid::parse_str(&id).map_err(bad_uuid)?;
    let run = state
        .with_store(|s| s.get_run(uuid))?
        .ok_or_else(|| not_found("Run"))?;

    let sessions = state.with_store(|s| s.get_run_sessions(run.id))?;
    let all_changes: Vec<gurgeh_schema::JjChange> = sessions
        .iter()
        .flat_map(|s| s.jj_changes.iter().cloned())
        .collect();

    let repo_path = run
        .repo_root
        .clone()
        .unwrap_or_else(|| run.project_path.clone());
    // Multi-root aware (ITW-63): per-commit diffs resolve against each
    // commit's own repo, tagged for the client. These shell out to `jj` per
    // commit, so run them on a blocking thread.
    let commits = tokio::task::spawn_blocking(move || {
        gurgeh_reader::per_commit_diffs_multi_root(&repo_path, &all_changes)
    })
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("jj commits task failed: {e}"),
        )
    })?;

    let result: Vec<serde_json::Value> = commits
        .into_iter()
        .map(|c| {
            let hunks: Vec<serde_json::Value> = c
                .hunks
                .into_iter()
                .map(|h| {
                    serde_json::json!({
                        "path": h.path,
                        "diff": h.diff,
                    })
                })
                .collect();
            serde_json::json!({
                "change_id": c.change_id,
                "commit_id": c.commit_id,
                "description": c.description,
                "timestamp": c.timestamp.to_rfc3339(),
                "files": c.files,
                "lines_added": c.lines_added,
                "lines_removed": c.lines_removed,
                "hunks": hunks,
                "repo": c.repo_root.as_deref().map(repo_display_name),
                "repo_root": c.repo_root,
            })
        })
        .collect();

    Ok(Json(result))
}

async fn get_run_directory_tree(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Vec<DirectoryEntry>> {
    let uuid = Uuid::parse_str(&id).map_err(bad_uuid)?;
    let run = state
        .with_store(|s| s.get_run(uuid))?
        .ok_or_else(|| not_found("Run"))?;

    let mut dirs: std::collections::BTreeMap<String, Vec<FileEntry>> =
        std::collections::BTreeMap::new();

    for f in &run.files_changed {
        let dir = std::path::Path::new(&f.path)
            .parent()
            .map_or_else(|| ".".to_string(), |p| p.to_string_lossy().to_string());
        dirs.entry(dir).or_default().push(to_file_entry(f));
    }

    let result: Vec<DirectoryEntry> = dirs
        .into_iter()
        .map(|(dir, files)| {
            let total_added: u32 = files.iter().map(|f| f.lines_added).sum();
            let total_removed: u32 = files.iter().map(|f| f.lines_removed).sum();
            DirectoryEntry {
                directory: dir,
                files,
                total_lines_added: total_added,
                total_lines_removed: total_removed,
            }
        })
        .collect();

    Ok(Json(result))
}

async fn get_run_unexplained(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Vec<FileEntry>> {
    let uuid = Uuid::parse_str(&id).map_err(bad_uuid)?;
    let run = state
        .with_store(|s| s.get_run(uuid))?
        .ok_or_else(|| not_found("Run"))?;

    let unexplained: Vec<FileEntry> = run
        .files_changed
        .iter()
        .filter(|f| f.discussed_in_conversation == Some(false))
        .map(to_file_entry)
        .collect();

    Ok(Json(unexplained))
}

async fn get_run_hot_files(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Vec<FileEntry>> {
    let uuid = Uuid::parse_str(&id).map_err(bad_uuid)?;
    let run = state
        .with_store(|s| s.get_run(uuid))?
        .ok_or_else(|| not_found("Run"))?;

    let hot: Vec<FileEntry> = run
        .files_changed
        .iter()
        .filter(|f| f.touch_count >= 3)
        .map(to_file_entry)
        .collect();

    Ok(Json(hot))
}

async fn get_run_failing(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Vec<SessionListEntry>> {
    let uuid = Uuid::parse_str(&id).map_err(bad_uuid)?;
    let filter = SessionFilter {
        run_id: Some(uuid),
        ..Default::default()
    };
    let entries = state.with_store(|s| s.list_sessions(filter))?;

    let failing: Vec<SessionListEntry> = entries
        .into_iter()
        .filter(|e| e.outcome == "test_failure" || e.outcome == "build_failure")
        .map(to_session_list_entry)
        .collect();

    Ok(Json(failing))
}

async fn patch_run_review(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<ReviewPatch>,
) -> ApiResult<ReviewResult> {
    let uuid = Uuid::parse_str(&id).map_err(bad_uuid)?;
    let reviewer = body.reviewer.as_deref().unwrap_or("anonymous");

    match body.action.as_str() {
        "approve" => {
            state.with_store(|s| s.approve_run(uuid, reviewer))?;
            Ok(Json(ReviewResult {
                status: "approved".to_string(),
                count: None,
            }))
        }
        "skip" => {
            state.with_store(|s| s.skip_run(uuid, reviewer))?;
            Ok(Json(ReviewResult {
                status: "skipped".to_string(),
                count: None,
            }))
        }
        "flag" => {
            let count = state.with_store(|s| s.flag_failing_sessions(uuid, reviewer))?;
            Ok(Json(ReviewResult {
                status: "changes_requested".to_string(),
                count: Some(count),
            }))
        }
        _ => Err((
            StatusCode::BAD_REQUEST,
            format!(
                "Unknown action: {}. Use approve, skip, or flag.",
                body.action
            ),
        )),
    }
}

async fn patch_approve_passing(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<ReviewPatch>,
) -> ApiResult<ReviewResult> {
    let uuid = Uuid::parse_str(&id).map_err(bad_uuid)?;
    let reviewer = body.reviewer.as_deref().unwrap_or("anonymous");

    let count = state.with_store(|s| s.approve_passing_sessions(uuid, reviewer))?;

    Ok(Json(ReviewResult {
        status: "approved_passing".to_string(),
        count: Some(count),
    }))
}

// ─── Prompt Handlers ────────────────────────────────────────

async fn list_prompts(
    State(state): State<Arc<AppState>>,
    Query(params): Query<PromptQueryParams>,
) -> ApiResult<Vec<PromptListEntry>> {
    let project_path = params.project_path.or_else(|| state.project_scope.clone());

    let filter = PromptFilter {
        project_path,
        prompt_type: params.prompt_type,
        review_status: params.review_status.and_then(|s| parse_review_status(&s)),
        outcome: params.outcome,
        sort_by: params.sort_by.as_deref().map(parse_prompt_sort_field),
        sort_order: params.sort_order.as_deref().map(parse_sort_order),
        limit: params.limit,
    };

    let entries = state.with_store(|s| s.list_prompts(&filter))?;

    let result: Vec<PromptListEntry> = entries
        .into_iter()
        .map(|e| PromptListEntry {
            id: e.id.to_string(),
            prompt_type: e.prompt_type,
            user_message: e.user_message,
            project_path: e.project_path,
            started_at: e.started_at,
            ended_at: e.ended_at,
            duration_seconds: e.duration_seconds,
            session_count: e.session_count,
            task_count: e.task_count,
            tasks_completed: e.tasks_completed,
            tasks_failed: e.tasks_failed,
            total_files_changed: e.total_files_changed,
            outcome: e.outcome,
            unexplained_count: e.unexplained_count,
            review_status: e.review_status,
            has_git_commit: e.has_git_commit,
        })
        .collect();

    Ok(Json(result))
}

async fn get_prompt(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<serde_json::Value> {
    let uuid = Uuid::parse_str(&id).map_err(bad_uuid)?;
    let prompt = state
        .with_store(|s| s.get_prompt(uuid))?
        .ok_or_else(|| not_found("Prompt"))?;
    let json = serde_json::to_value(&prompt)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json))
}

async fn get_prompt_sessions(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Vec<serde_json::Value>> {
    let uuid = Uuid::parse_str(&id).map_err(bad_uuid)?;
    let sessions = state.with_store(|s| s.get_prompt_sessions(&uuid))?;
    let entries: Vec<serde_json::Value> = sessions
        .iter()
        .map(|s| {
            serde_json::json!({
                "id": s.id.to_string(),
                "source_session_id": s.source_session_id,
                "slug": s.slug,
                "started_at": s.started_at.to_rfc3339(),
                "ended_at": s.ended_at.to_rfc3339(),
                "duration_seconds": s.duration_seconds,
                "message_count": s.conversation.len(),
                "files_changed_count": s.files_changed.len(),
                "outcome": format!("{:?}", s.outcome).to_lowercase(),
                "review_status": format!("{:?}", s.review.status).to_lowercase(),
                // The dashboard labels the degraded tier from this: no jj
                // snapshots were attributed because the transcript's
                // timestamps were unreadable (audit §5.3 / itw18-h5).
                "timestamps_fell_back": s.timestamps_fell_back,
            })
        })
        .collect();
    Ok(Json(entries))
}

#[allow(
    clippy::excessive_nesting,
    reason = "sequential guard chain over conversation messages and tool calls"
)]
async fn get_prompt_conversation(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<Vec<TimelineEntry>> {
    let uuid = Uuid::parse_str(&id).map_err(bad_uuid)?;
    let prompt = state
        .with_store(|s| s.get_prompt(uuid))?
        .ok_or_else(|| not_found("Prompt"))?;

    // Load all sessions for this prompt
    let sessions = state.with_store(|s| s.get_prompt_sessions(&uuid))?;

    // Collect all conversation messages from all sessions with timestamps
    let mut timeline: Vec<(chrono::DateTime<chrono::Utc>, TimelineEntry)> = Vec::new();

    for session in &sessions {
        // Observed outcomes live on Session.commands (hook-spool merge),
        // correlated to tool calls by tool_use_id — join them so the UI can
        // show the observed exit code on the tool row itself.
        let exit_by_tool_use: std::collections::HashMap<
            &str,
            (Option<i32>, Option<ExitCodeSource>),
        > = session
            .commands
            .iter()
            .filter_map(|c| {
                c.tool_use_id
                    .as_deref()
                    .map(|id| (id, (c.exit_code, c.exit_code_source)))
            })
            .collect();

        for msg in &session.conversation {
            let tool_calls: Vec<serde_json::Value> = msg
                .tool_calls
                .iter()
                .map(|tc| {
                    let mut v = serde_json::to_value(tc).unwrap_or(serde_json::Value::Null);
                    if let (Some(obj), Some(tool_use_id)) =
                        (v.as_object_mut(), tc.tool_use_id.as_deref())
                    {
                        if let Some((exit_code, source)) = exit_by_tool_use.get(tool_use_id) {
                            obj.insert("exit_code".into(), serde_json::json!(exit_code));
                            obj.insert("exit_code_source".into(), serde_json::json!(source));
                        }
                    }
                    v
                })
                .collect();

            timeline.push((
                msg.timestamp,
                TimelineEntry::Message {
                    role: format!("{:?}", msg.role).to_lowercase(),
                    text: msg.text.clone(),
                    timestamp: msg.timestamp.to_rfc3339(),
                    tool_calls,
                    is_compact_summary: msg.is_compact_summary,
                },
            ));
        }
    }

    // Collect all jj_snapshots from the prompt
    for snapshot in &prompt.jj_snapshots {
        // Find matching task name by checking task.snapshot_ids
        let task_name = prompt
            .tasks
            .iter()
            .find(|t| t.snapshot_ids.contains(&snapshot.change_id))
            .map(|t| t.name.clone());

        timeline.push((
            snapshot.timestamp,
            TimelineEntry::Snapshot {
                change_id: snapshot.change_id.clone(),
                description: snapshot.description.clone(),
                files: snapshot.files.clone(),
                lines_added: snapshot.lines_added,
                lines_removed: snapshot.lines_removed,
                timestamp: snapshot.timestamp.to_rfc3339(),
                task_name,
                repo: (prompt.repo_roots.len() > 1)
                    .then(|| {
                        snapshot
                            .repo_root
                            .as_deref()
                            .or(prompt.repo_root.as_deref())
                            .map(|r| repo_display_name(r).to_string())
                    })
                    .flatten(),
            },
        ));
    }

    // If prompt has a git_commit, add it as a GitCommit entry
    if let Some(ref gc) = prompt.git_commit {
        timeline.push((
            gc.created_at,
            TimelineEntry::GitCommit {
                sha: gc.sha.clone(),
                message: gc.message.clone(),
                timestamp: gc.created_at.to_rfc3339(),
            },
        ));
    }

    // Sort everything by timestamp
    timeline.sort_by_key(|(ts, _)| *ts);

    let result: Vec<TimelineEntry> = timeline.into_iter().map(|(_, entry)| entry).collect();
    Ok(Json(result))
}

async fn patch_prompt_review(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Json(body): Json<ReviewPatch>,
) -> ApiResult<ReviewResult> {
    let uuid = Uuid::parse_str(&id).map_err(bad_uuid)?;
    let reviewer = body.reviewer.as_deref().unwrap_or("anonymous");

    match body.action.as_str() {
        "approve" => {
            state.with_store(|s| s.approve_prompt(uuid, reviewer))?;
            Ok(Json(ReviewResult {
                status: "approved".to_string(),
                count: None,
            }))
        }
        "skip" => {
            state.with_store(|s| s.skip_prompt(uuid, reviewer))?;
            Ok(Json(ReviewResult {
                status: "skipped".to_string(),
                count: None,
            }))
        }
        _ => Err((
            StatusCode::BAD_REQUEST,
            format!("Unknown action: {}. Use approve or skip.", body.action),
        )),
    }
}

async fn get_session(
    State(state): State<Arc<AppState>>,
    Path(id): Path<String>,
) -> ApiResult<serde_json::Value> {
    let uuid = Uuid::parse_str(&id).map_err(bad_uuid)?;
    let session = state
        .with_store(|s| s.get_session(uuid))?
        .ok_or_else(|| not_found("Session"))?;
    let json = serde_json::to_value(&session)
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(json))
}

async fn serve_frontend() -> impl IntoResponse {
    Html(gurgeh_app::INDEX_HTML)
}

/// `GET /api/review/current` — real implementation backed by
/// `crate::review::build_review_current_response`.
///
/// Behaviour:
///   * Resolves the repo path from the project scope passed to the server.
///     If unset (the `--all` case), falls back to the cwd.
///   * On success: returns the populated `ReviewCurrentResponse`.
///   * On any error during scope detection (no upstream baseline, git not
///     installed, storage failure, etc.) the error is logged to stderr and
///     a placeholder empty response is returned so the UI can render an
///     empty state instead of breaking. A future iteration may swap this
///     for a 5xx with structured error payload — for the wedge the empty
///     response is the friendlier failure mode.
pub(crate) async fn get_review_current(
    State(state): State<Arc<AppState>>,
) -> Json<ReviewCurrentResponse> {
    // build_review_current_response takes the store mutex and runs up to
    // four git subprocesses (upstream baseline, branch, unpushed commits,
    // promoted ids). Run it on a blocking thread so a slow git call can't
    // stall a tokio worker; the store lock is taken inside the closure.
    Json(
        tokio::task::spawn_blocking(move || build_review_current_or_placeholder(state.as_ref()))
            .await
            .unwrap_or_else(|_| placeholder_review_response()),
    )
}

#[allow(
    clippy::excessive_nesting,
    reason = "sequential guard chain over repo path, lock, and review build"
)]
fn build_review_current_or_placeholder(state: &AppState) -> ReviewCurrentResponse {
    let Some(repo_path) = resolve_review_repo_path(state) else {
        eprintln!(
            "gurgeh review: could not determine repo path (no project scope, cwd unavailable)"
        );
        return placeholder_review_response();
    };

    let Ok(store) = state.store.lock() else {
        eprintln!("gurgeh review: store mutex poisoned; returning placeholder");
        return placeholder_review_response();
    };

    match crate::review::build_review_current_response(&repo_path, &store) {
        Ok(resp) => resp,
        Err(e) => {
            // Log and degrade gracefully. The frontend (Lane A) will render
            // a friendly empty state when prompts is empty.
            eprintln!("gurgeh review: build_review_current_response failed: {e}");
            placeholder_review_response()
        }
    }
}

/// Determine the repo path to scope review against. Prefers the explicit
/// `project_scope` set when the server was started by `gurgeh review`;
/// otherwise falls back to the process cwd.
fn resolve_review_repo_path(state: &AppState) -> Option<String> {
    if let Some(p) = state.project_scope.as_ref() {
        return Some(p.clone());
    }
    std::env::current_dir()
        .ok()
        .map(|p| p.to_string_lossy().to_string())
}

fn placeholder_review_response() -> ReviewCurrentResponse {
    ReviewCurrentResponse {
        scope: default_empty_review_scope(),
        prompts: vec![],
        proposed_mr_description: String::new(),
    }
}

/// Sensible defaults for `ReviewScope` when there is no real scope to report
/// (placeholder + empty cases). Pulled out so test assertions can pin the
/// defaults exactly once.
pub fn default_empty_review_scope() -> ReviewScope {
    ReviewScope {
        repo_root: String::new(),
        current_branch: None,
        upstream_ref: "origin/main".to_string(),
        unpushed_commits: 0,
        generated_at: chrono::Utc::now(),
    }
}

async fn serve_css() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/css"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        gurgeh_app::STYLE_CSS,
    )
}

async fn serve_js() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "application/javascript"),
            (header::CACHE_CONTROL, "no-cache"),
        ],
        gurgeh_app::APP_JS,
    )
}

// ─── Parse helpers ──────────────────────────────────────────

fn parse_run_type(s: &str) -> Option<RunType> {
    match s {
        "interactive" => Some(RunType::Interactive),
        "ralph_loop" => Some(RunType::RalphLoop),
        "agent_team" => Some(RunType::AgentTeam),
        "manual" => Some(RunType::Manual),
        _ => None,
    }
}

fn parse_review_status(s: &str) -> Option<ReviewStatus> {
    match s {
        "pending" => Some(ReviewStatus::Pending),
        "in_review" => Some(ReviewStatus::InReview),
        "approved" => Some(ReviewStatus::Approved),
        "changes_requested" => Some(ReviewStatus::ChangesRequested),
        "skipped" => Some(ReviewStatus::Skipped),
        _ => None,
    }
}

fn parse_run_outcome(s: &str) -> Option<RunOutcome> {
    match s {
        "all_passed" => Some(RunOutcome::AllPassed),
        "all_failed" => Some(RunOutcome::AllFailed),
        "partial_failure" => Some(RunOutcome::PartialFailure {
            passed: 0,
            failed: 0,
        }),
        "unknown" => Some(RunOutcome::Unknown),
        _ => None,
    }
}

fn parse_sort_field(s: &str) -> RunSortField {
    match s {
        "session_count" | "sessions" => RunSortField::SessionCount,
        "files_changed" | "files" => RunSortField::FilesChanged,
        "duration" => RunSortField::Duration,
        _ => RunSortField::StartedAt,
    }
}

fn parse_sort_order(s: &str) -> SortOrder {
    match s {
        "asc" => SortOrder::Asc,
        _ => SortOrder::Desc,
    }
}

fn parse_prompt_sort_field(s: &str) -> PromptSortField {
    match s {
        "task_count" | "tasks" => PromptSortField::TaskCount,
        "files_changed" | "files" => PromptSortField::FilesChanged,
        "duration" => PromptSortField::Duration,
        _ => PromptSortField::StartedAt,
    }
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    reason = "test fixtures with known shapes — positional/counter assertion idiom (same shape as the tests/*.rs per-file allows, report §4.1 item 4)"
)]
mod tests {
    use super::*;
    use gurgeh_schema::ReviewCurrentResponse;

    fn make_test_state(project_scope: Option<String>) -> Arc<AppState> {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = LocalStore::open_with_memory_index(dir.path()).expect("open store");
        // Leak the tempdir to keep its files alive for the duration of the test;
        // tests are short-lived and the OS reclaims on process exit.
        let _ = Box::leak(Box::new(dir));
        Arc::new(AppState {
            store: Mutex::new(store),
            project_scope,
            auth_token: "test-token".to_string(),
        })
    }

    /// Driving the handler against a non-git `project_scope` must NOT panic;
    /// the error path falls back to the empty-placeholder response so the
    /// UI can render a friendly state.
    #[tokio::test]
    async fn get_review_current_falls_back_to_placeholder_on_error() {
        // Point project_scope at a guaranteed-non-git path.
        let state = make_test_state(Some("/__gurgeh_does_not_exist__".to_string()));
        let Json(resp): Json<ReviewCurrentResponse> = get_review_current(State(state)).await;

        assert!(resp.prompts.is_empty(), "fallback must have empty prompts");
        assert!(
            resp.proposed_mr_description.is_empty(),
            "fallback must have empty MR description"
        );
        assert_eq!(resp.scope.upstream_ref, "origin/main");
        assert_eq!(resp.scope.unpushed_commits, 0);
    }

    #[tokio::test]
    async fn get_review_current_response_serializes_to_json() {
        // Round-trip through serde to confirm the response is valid JSON
        // matching the contract, even on the fallback path.
        let state = make_test_state(Some("/__gurgeh_does_not_exist__".to_string()));
        let Json(resp): Json<ReviewCurrentResponse> = get_review_current(State(state)).await;
        let json = serde_json::to_string(&resp).expect("serialize");
        let parsed: ReviewCurrentResponse = serde_json::from_str(&json).expect("round-trip parse");
        assert_eq!(parsed, resp);

        // Verify the JSON object has the contract's top-level keys.
        let value: serde_json::Value = serde_json::from_str(&json).expect("parse as Value");
        assert!(value.get("scope").is_some());
        assert!(value.get("prompts").is_some());
        assert!(value.get("proposed_mr_description").is_some());
    }

    /// The timestamp-fallback guard costs a session its jj snapshots, so the
    /// dashboard needs to be able to say so. Both session-carrying endpoints
    /// must report the fact rather than just showing an empty snapshot list.
    #[tokio::test]
    async fn session_endpoints_report_the_timestamp_fallback_guard() {
        let state = make_test_state(None);

        let mut session = gurgeh_schema::Session::new("src-1".to_string(), "/proj".to_string());
        session.timestamps_fell_back = true;
        let mut prompt = gurgeh_schema::Prompt::new("do a thing".to_string(), "/proj".to_string());
        prompt.session_ids = vec![session.id];
        session.prompt_id = Some(prompt.id);
        let (session_id, prompt_id) = (session.id, prompt.id);
        state
            .with_store(|s| {
                s.save_session(&session)?;
                s.save_prompt(&prompt)
            })
            .expect("seed store");

        let Json(one) = get_session(State(Arc::clone(&state)), Path(session_id.to_string()))
            .await
            .expect("session must be found");
        assert_eq!(
            one.get("timestamps_fell_back"),
            Some(&serde_json::Value::Bool(true)),
            "GET /api/sessions/{{id}} must carry the guard flag"
        );

        let Json(listed) = get_prompt_sessions(State(state), Path(prompt_id.to_string()))
            .await
            .expect("prompt sessions must be found");
        assert_eq!(listed.len(), 1);
        assert_eq!(
            listed[0].get("timestamps_fell_back"),
            Some(&serde_json::Value::Bool(true)),
            "GET /api/prompts/{{id}}/sessions must carry the guard flag"
        );
    }

    // ── Local auth: per-launch token + Origin check (CG4) ──

    async fn patch_status(router: axum::Router, uri: &str, headers: &[(&str, &str)]) -> StatusCode {
        use tower::ServiceExt;
        let mut req = axum::http::Request::builder().method("PATCH").uri(uri);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let req = req
            .header("content-type", "application/json")
            .body(axum::body::Body::from(
                r#"{"action":"approve","reviewer":"t"}"#,
            ))
            .unwrap();
        router.oneshot(req).await.unwrap().status()
    }

    #[tokio::test]
    async fn patch_review_without_token_is_unauthorized() {
        let state = make_test_state(None);
        let router = build_router(state);
        let id = Uuid::new_v4();
        let status = patch_status(router, &format!("/api/prompts/{id}/review"), &[]).await;
        assert_eq!(
            status,
            StatusCode::UNAUTHORIZED,
            "state-changing endpoints must reject requests without the launch token"
        );
    }

    #[tokio::test]
    async fn patch_review_with_token_passes_auth() {
        let state = make_test_state(None);
        let token = state.auth_token.clone();
        let router = build_router(state);
        let id = Uuid::new_v4();
        let status = patch_status(
            router,
            &format!("/api/prompts/{id}/review"),
            &[("x-gurgeh-token", token.as_str())],
        )
        .await;
        assert_ne!(
            status,
            StatusCode::UNAUTHORIZED,
            "valid token must pass auth"
        );
        assert_ne!(status, StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn patch_review_with_cross_origin_is_forbidden() {
        let state = make_test_state(None);
        let token = state.auth_token.clone();
        let router = build_router(state);
        let id = Uuid::new_v4();
        let status = patch_status(
            router,
            &format!("/api/runs/{id}/review"),
            &[
                ("x-gurgeh-token", token.as_str()),
                ("origin", "https://evil.example"),
            ],
        )
        .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "cross-origin requests to mutating endpoints must be rejected even with a token"
        );
    }

    #[tokio::test]
    async fn patch_review_with_localhost_origin_and_token_is_allowed() {
        let state = make_test_state(None);
        let token = state.auth_token.clone();
        let router = build_router(state);
        let id = Uuid::new_v4();
        let status = patch_status(
            router,
            &format!("/api/prompts/{id}/review"),
            &[
                ("x-gurgeh-token", token.as_str()),
                ("origin", "http://127.0.0.1:3000"),
            ],
        )
        .await;
        assert_ne!(status, StatusCode::FORBIDDEN);
        assert_ne!(status, StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn get_endpoints_do_not_require_token() {
        use tower::ServiceExt;
        let state = make_test_state(None);
        let router = build_router(state);
        let req = axum::http::Request::builder()
            .method("GET")
            .uri("/api/prompts")
            .body(axum::body::Body::empty())
            .unwrap();
        let status = router.oneshot(req).await.unwrap().status();
        assert_eq!(status, StatusCode::OK, "read-only endpoints stay tokenless");
    }

    // ── conversation endpoint: observed exit codes on tool calls ──

    /// The observed-vs-narrated UI needs the observed exit code ON the tool
    /// call it belongs to. The data lives on `Session.commands` (merged from
    /// the hook spool, correlated by `tool_use_id`); the conversation endpoint
    /// must join it onto the serialized `tool_calls`. Uses the demo store's
    /// caught-failure fixture: pytest stdout says "12 passed", observed exit 1.
    #[tokio::test]
    async fn conversation_tool_calls_carry_observed_exit_codes() {
        use tower::ServiceExt;
        let home = tempfile::tempdir().expect("tempdir");
        let root = crate::demo::demo_root(home.path());
        crate::demo::prepare_demo_store(&root).expect("prepare demo store");
        let store = LocalStore::open(&root).expect("open demo store");

        let caught = store
            .list_prompts(&gurgeh_storage::PromptFilter::default())
            .expect("list prompts")
            .into_iter()
            .find(|p| p.user_message.contains("webhook signature"))
            .expect("caught-failure prompt present in demo store");

        let state = Arc::new(AppState {
            store: Mutex::new(store),
            project_scope: None,
            auth_token: "test-token".to_string(),
        });
        let router = build_router(state);
        let req = axum::http::Request::builder()
            .method("GET")
            .uri(format!("/api/prompts/{}/conversation", caught.id))
            .body(axum::body::Body::empty())
            .unwrap();
        let resp = router.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let entries: serde_json::Value = serde_json::from_slice(&bytes).unwrap();

        let pytest_tc = entries
            .as_array()
            .expect("timeline is an array")
            .iter()
            .filter(|e| e["type"] == "message")
            .flat_map(|e| e["tool_calls"].as_array().cloned().unwrap_or_default())
            .find(|tc| {
                tc["input"]["command"]
                    .as_str()
                    .is_some_and(|c| c.starts_with("pytest"))
            })
            .expect("pytest tool call in conversation");

        assert_eq!(
            pytest_tc["exit_code"], 1,
            "observed exit code joined onto the tool call: {pytest_tc}"
        );
        assert_eq!(
            pytest_tc["exit_code_source"], "observed",
            "exit code attributed as observed, not inferred"
        );
        assert_eq!(
            pytest_tc["failed"], true,
            "hook-merge failure flag serialized on the tool call"
        );
    }

    #[test]
    fn review_scope_default_helper_returns_sensible_defaults() {
        let scope = default_empty_review_scope();
        assert_eq!(scope.upstream_ref, "origin/main");
        assert_eq!(scope.unpushed_commits, 0);
        assert!(scope.repo_root.is_empty());
        assert!(scope.current_branch.is_none());
    }

    #[test]
    fn placeholder_response_matches_contract_defaults() {
        let resp = placeholder_review_response();
        assert!(resp.prompts.is_empty());
        assert!(resp.proposed_mr_description.is_empty());
        assert_eq!(resp.scope.upstream_ref, "origin/main");
    }
}
