// rust-quality-kit enforcement allow (reason per the kit's anti-Goodhart
// lock): missing_errors_doc/missing_panics_doc — internal crate
// (publish=false); error paths are typed thiserror enums and the merkle/event
// hashing is total by construction.
#![allow(
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::multiple_crate_versions,
    reason = "supply-chain: remaining duplicates are semver-pinned host pairs — hashbrown 0.16.1 (indexmap 2.13 <- h2 <- hyper <- axum/reqwest) vs 0.17.1 (hashlink 0.12.1 <- rusqlite 0.40), getrandom 0.2.17 (ring) vs 0.4.2 (uuid/tempfile) — not dedupable without breaking pinned constraints; hashbrown 0.15.5 + foldhash 0.1.5 are wasm32-wasip2-target-only via getrandom's wasip2 dep chain; windows-sys/targets are windows-only lockfile entries; winnow/toml and hashbrown 0.14 were deduped via cargo update (rusqlite 0.40, toml 1.1); internal crate (publish=false): typed error enums + total functions; advisory warn lints"
)]

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub mod event;

// ═══════════════════════════════════════════════════════════
// RUN — the unit of review
// ═══════════════════════════════════════════════════════════

/// A Run is a group of related Sessions that form one reviewable unit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    pub id: Uuid,
    pub schema_version: String,

    /// The wire name in persisted JSON (sessions are stored as-is);
    /// renaming would churn stored data for a cosmetic lint.
    #[allow(
        clippy::struct_field_names,
        reason = "serialized wire name in persisted JSON"
    )]
    pub run_type: RunType,

    pub project_path: String,
    pub repo_root: Option<String>,
    pub branch: Option<String>,

    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub duration_seconds: u64,

    pub session_ids: Vec<Uuid>,
    pub stats: RunStats,
    pub outcome: RunOutcome,

    pub files_changed: Vec<AggregateFileChange>,
    pub unexplained_files: Vec<String>,

    pub ralph_prompt: Option<String>,
    pub team_info: Option<RunTeamInfo>,

    pub review: ReviewState,

    // AI-generated (v2, null in SLC)
    pub intent: Option<ExtractedIntent>,
    pub triage_score: Option<TriageScore>,
    pub summary: Option<String>,
}

impl Run {
    pub fn new(run_type: RunType, project_path: String) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4(),
            schema_version: "1.0.0".to_string(),
            run_type,
            project_path,
            repo_root: None,
            branch: None,
            started_at: now,
            ended_at: now,
            duration_seconds: 0,
            session_ids: vec![],
            stats: RunStats::default(),
            outcome: RunOutcome::Unknown,
            files_changed: vec![],
            unexplained_files: vec![],
            ralph_prompt: None,
            team_info: None,
            review: ReviewState::default(),
            intent: None,
            triage_score: None,
            summary: None,
        }
    }

    /// Derive a deterministic run ID from its constituent session IDs.
    /// Sorting ensures the same set of sessions always produces the same run ID.
    pub fn deterministic_id(session_ids: &[Uuid]) -> Uuid {
        let mut sorted: Vec<Uuid> = session_ids.to_vec();
        sorted.sort();
        let combined: String = sorted
            .iter()
            .map(std::string::ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        Uuid::new_v5(&GURGEH_NS, format!("run:{combined}").as_bytes())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RunType {
    Interactive,
    RalphLoop,
    AgentTeam,
    Manual,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RunStats {
    pub session_count: u32,
    pub total_files_changed: u32,
    pub total_lines_added: u32,
    pub total_lines_removed: u32,
    pub total_jj_commits: u32,
    pub total_commands: u32,
    pub sessions_passed: u32,
    pub sessions_failed: u32,
    pub sessions_incomplete: u32,
    pub total_tokens_in: u64,
    pub total_tokens_out: u64,
    pub compaction_count: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    AllPassed,
    PartialFailure { passed: u32, failed: u32 },
    AllFailed,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AggregateFileChange {
    pub path: String,
    pub change_type: ChangeType,
    pub touch_count: u32,
    pub session_ids: Vec<Uuid>,
    pub total_lines_added: u32,
    pub total_lines_removed: u32,
    pub discussed_in_conversation: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunTeamInfo {
    pub lead_session_id: Uuid,
    pub teammates: Vec<TeammateInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeammateInfo {
    pub session_id: Uuid,
    pub spawn_prompt: Option<String>,
    pub file_ownership: Option<String>,
}

// ═══════════════════════════════════════════════════════════
// SESSION — the raw material
// ═══════════════════════════════════════════════════════════

/// A Gurgeh Session — one Claude Code conversation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: Uuid,
    pub schema_version: String,

    pub source_session_id: String,
    pub source: SessionSource,

    pub slug: Option<String>,

    pub project_path: String,
    pub repo_root: Option<String>,
    /// All repo roots discovered from this session's changed files (multi-repo
    /// workspace sessions, ITW-62). Sorted + deduped. Empty = legacy data or
    /// nothing discovered (fall back to `repo_root`).
    #[serde(default)]
    pub repo_roots: Vec<String>,
    pub branch: Option<String>,

    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub duration_seconds: u64,
    /// At least one record's timestamp was unparseable and fell back to
    /// ingest-time `Utc::now()` (jsonl.rs parse). Session windows built from
    /// fabricated times are meaningless — `merge_jj_into_sessions` skips
    /// such sessions to avoid bogus VCS-baseline unexplained-changes flags
    /// (audit §5.3 / itw18-h5).
    #[serde(default)]
    pub timestamps_fell_back: bool,

    pub conversation: Vec<ConversationMessage>,
    pub files_read: Vec<FileAccess>,
    pub files_changed: Vec<FileChange>,
    pub diffs: Vec<DiffHunk>,
    pub commands: Vec<CommandExecution>,

    pub jj_changes: Vec<JjChange>,

    pub parent_session_id: Option<Uuid>,
    pub child_session_ids: Vec<Uuid>,

    pub run_id: Option<Uuid>,
    pub prompt_id: Option<Uuid>,

    pub is_ralph_iteration: bool,
    pub ralph_iteration_index: Option<u32>,

    pub team: Option<AgentTeamInfo>,
    pub compactions: Vec<CompactionEvent>,

    pub outcome: SessionOutcome,

    // AI-generated (v2, null in SLC)
    pub intent: Option<ExtractedIntent>,
    pub triage_score: Option<TriageScore>,
    pub summary: Option<String>,

    pub review: ReviewState,
    pub token_usage: Option<TokenUsage>,

    #[serde(default)]
    pub source_meta: serde_json::Value,
}

/// Namespace UUID for Gurgeh deterministic IDs (randomly generated, fixed).
const GURGEH_NS: Uuid = Uuid::from_bytes([
    0x7a, 0x3b, 0xc1, 0x0e, 0x4f, 0x2d, 0x4a, 0x8b, 0x9c, 0x1d, 0x5e, 0x6f, 0x7a, 0x8b, 0x9c, 0x0d,
]);

impl Session {
    pub fn new(source_session_id: String, project_path: String) -> Self {
        let now = Utc::now();
        let id = Uuid::new_v5(
            &GURGEH_NS,
            format!("session:{project_path}:{source_session_id}").as_bytes(),
        );
        Self {
            id,
            schema_version: "1.0.0".to_string(),
            source_session_id,
            source: SessionSource {
                tool: SourceTool::ClaudeCode,
                version: None,
            },
            slug: None,
            project_path,
            repo_root: None,
            repo_roots: vec![],
            branch: None,
            started_at: now,
            ended_at: now,
            duration_seconds: 0,
            timestamps_fell_back: false,
            conversation: vec![],
            files_read: vec![],
            files_changed: vec![],
            diffs: vec![],
            commands: vec![],
            jj_changes: vec![],
            parent_session_id: None,
            child_session_ids: vec![],
            run_id: None,
            prompt_id: None,
            is_ralph_iteration: false,
            ralph_iteration_index: None,
            team: None,
            compactions: vec![],
            outcome: SessionOutcome::default(),
            intent: None,
            triage_score: None,
            summary: None,
            review: ReviewState::default(),
            token_usage: None,
            source_meta: serde_json::Value::Null,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SessionOutcome {
    Success,
    TestFailure,
    BuildFailure,
    Incomplete,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSource {
    pub tool: SourceTool,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum SourceTool {
    ClaudeCode,
    Cursor,
    Windsurf,
    Copilot,
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConversationMessage {
    pub index: usize,
    pub source_uuid: String,
    pub role: MessageRole,
    pub timestamp: DateTime<Utc>,
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub is_compact_summary: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole {
    User,
    Assistant,
    System,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub tool_name: String,
    pub input: serde_json::Value,
    pub result: Option<String>,
    pub duration_ms: Option<u64>,
    /// Set to `Some(true)` when a `PostToolUseFailure` hook event matched this call.
    /// `None` = no failure information (pre-hooks data or no event captured).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<bool>,
    /// The transcript's `tool_use` block id (e.g. `toolu_...`). Used to correlate
    /// hook-event spool entries to this call. `None` = legacy data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileAccess {
    pub path: String,
    pub read_count: u32,
    pub first_read_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileChange {
    pub path: String,
    pub change_type: ChangeType,
    pub previous_path: Option<String>,
    pub lines_added: u32,
    pub lines_removed: u32,
    pub discussed_in_conversation: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum ChangeType {
    Created,
    Modified,
    Deleted,
    Renamed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffHunk {
    pub path: String,
    pub diff: String,
    pub source: DiffSource,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum DiffSource {
    Jj,
    Git,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JjChange {
    pub change_id: String,
    pub commit_id: String,
    pub description: String,
    pub timestamp: DateTime<Utc>,
    pub files: Vec<String>,
    pub lines_added: u32,
    pub lines_removed: u32,
    /// Which session this commit is attributed to. None if ambiguous.
    pub attributed_session_id: Option<Uuid>,
    /// Which task this snapshot belongs to. None if not yet assigned.
    #[serde(default)]
    pub task_id: Option<String>,
    /// Repo root this change was extracted from (multi-repo workspace
    /// sessions, ITW-62). `None` = legacy data or single-root capture;
    /// readers fall back to the owning session/prompt `repo_root`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo_root: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandExecution {
    pub command: String,
    pub exit_code: Option<i32>,
    pub stdout: Option<String>,
    pub stderr: Option<String>,
    pub timestamp: DateTime<Utc>,
    pub duration_ms: Option<u64>,
    /// How `exit_code` was determined. `None` = legacy data predating attribution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code_source: Option<ExitCodeSource>,
    /// The transcript's `tool_use` block id of the Bash call this command came
    /// from. Used to correlate hook-event spool entries. `None` = legacy data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
}

/// Provenance of a `CommandExecution::exit_code` value.
///
/// `Inferred` = parsed/guessed from transcript text; `Observed` = reported by a
/// Claude Code hook event (authoritative — observed overwrites inferred on merge).
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ExitCodeSource {
    Inferred,
    Observed,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionEvent {
    pub timestamp: DateTime<Utc>,
    pub trigger: CompactionTrigger,
    pub pre_tokens: Option<u64>,
    pub last_message_uuid: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum CompactionTrigger {
    Auto,
    Manual,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentTeamInfo {
    pub role: TeamRole,
    pub lead_session_id: Uuid,
    pub teammate_session_ids: Vec<Uuid>,
    pub spawn_prompt: Option<String>,
    pub file_ownership: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum TeamRole {
    Lead,
    Teammate,
}

// ═══════════════════════════════════════════════════════════
// PROMPT — the v2 primary unit of review
// ═══════════════════════════════════════════════════════════

/// A Prompt is the v2 replacement for Run as the primary unit of review.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Prompt {
    pub id: Uuid,
    pub schema_version: String,

    pub user_message: String,
    /// The wire name in persisted JSON (prompts are stored as-is).
    #[allow(
        clippy::struct_field_names,
        reason = "serialized wire name in persisted JSON"
    )]
    pub prompt_type: PromptType,

    pub project_path: String,
    pub repo_root: Option<String>,
    /// Union of member sessions' discovered repo roots (multi-repo workspace
    /// sessions, ITW-62). Sorted + deduped. Empty = legacy data or nothing
    /// discovered (fall back to `repo_root`).
    #[serde(default)]
    pub repo_roots: Vec<String>,
    pub branch: Option<String>,

    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub duration_seconds: u64,

    pub session_ids: Vec<Uuid>,
    pub tasks: Vec<Task>,
    pub jj_snapshots: Vec<JjChange>,
    pub git_commit: Option<GitCommitRef>,

    pub stats: PromptStats,
    pub outcome: PromptOutcome,

    pub files_changed: Vec<AggregateFileChange>,
    pub unexplained_files: Vec<String>,

    pub review: ReviewState,
}

impl Prompt {
    pub fn new(user_message: String, project_path: String) -> Self {
        let now = Utc::now();
        Self {
            id: Uuid::new_v4(),
            schema_version: "2.0.0".to_string(),
            user_message,
            prompt_type: PromptType::Interactive,
            project_path,
            repo_root: None,
            repo_roots: vec![],
            branch: None,
            started_at: now,
            ended_at: now,
            duration_seconds: 0,
            session_ids: vec![],
            tasks: vec![],
            jj_snapshots: vec![],
            git_commit: None,
            stats: PromptStats::default(),
            outcome: PromptOutcome::Unknown,
            files_changed: vec![],
            unexplained_files: vec![],
            review: ReviewState::default(),
        }
    }

    /// Derive a deterministic prompt ID from its constituent session IDs.
    /// Session IDs are themselves deterministic (v5 over transcripts), so the
    /// same ingested sessions always yield the same prompt ID — re-ingesting
    /// must never mint new prompts. The "prompt:" prefix keeps this from
    /// colliding with `Run::deterministic_id` over the same session set.
    pub fn deterministic_id(session_ids: &[Uuid]) -> Uuid {
        let mut sorted: Vec<Uuid> = session_ids.to_vec();
        sorted.sort();
        let combined: String = sorted
            .iter()
            .map(std::string::ToString::to_string)
            .collect::<Vec<_>>()
            .join(",");
        Uuid::new_v5(&GURGEH_NS, format!("prompt:{combined}").as_bytes())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PromptType {
    Interactive,
    RalphLoop { iteration_count: u32 },
    AgentTeam,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum PromptOutcome {
    AllPassed,
    PartialFailure { passed: u32, failed: u32 },
    AllFailed,
    InProgress { completed: u32, total: u32 },
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PromptStats {
    pub session_count: u32,
    pub task_count: u32,
    pub tasks_completed: u32,
    pub tasks_failed: u32,
    pub total_files_changed: u32,
    pub total_lines_added: u32,
    pub total_lines_removed: u32,
    pub total_jj_snapshots: u32,
    pub total_commands: u32,
    pub total_tokens_in: u64,
    pub total_tokens_out: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitCommitRef {
    pub sha: String,
    pub message: String,
    pub created_at: DateTime<Utc>,
}

// ═══════════════════════════════════════════════════════════
// TASK — sub-unit of a Prompt
// ═══════════════════════════════════════════════════════════

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: Uuid,
    pub prompt_id: Uuid,
    pub name: String,
    pub status: TaskStatus,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub snapshot_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending,
    InProgress,
    Completed,
    Failed,
    Unknown,
}

// ═══════════════════════════════════════════════════════════
// REVIEW API CONTRACT — sub-step 1 of Approach B
//
// Response shape for `GET /api/review/current`. Pinned by serde tests in
// gurgeh-schema before any UI work because the server, the reader, and the
// frontend all depend on this shape.
// ═══════════════════════════════════════════════════════════

/// Full response body for `GET /api/review/current`.
///
/// Returned by the gurgeh-cli web server when the author runs
/// `gurgeh review`. Contains everything needed to render the pre-push
/// review UI: the prompts the agent has worked on since the last git
/// commit, the tasks within each, the files those tasks touched, and a
/// pre-rendered MR description preview the author can edit before
/// running `gurgeh commit`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReviewCurrentResponse {
    pub scope: ReviewScope,
    pub prompts: Vec<ReviewPrompt>,
    /// Markdown rendered from the MR description template, ready to
    /// be inserted between the `<!-- gurgeh-start -->` markers in
    /// the `GitLab` MR description. The author may edit before commit.
    pub proposed_mr_description: String,
}

/// Metadata describing what "current" means for this review surface.
///
/// Per the design doc's git-first scope detection: anchored on the merge-base
/// against the upstream baseline (`origin/main` by default, overridable via
/// `GURGEH_UPSTREAM_REF`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReviewScope {
    pub repo_root: String,
    pub current_branch: Option<String>,
    pub upstream_ref: String,
    pub unpushed_commits: u32,
    pub generated_at: DateTime<Utc>,
}

/// One Prompt's worth of agent work, slimmed for the review UI.
///
/// This is a projection of `Prompt` — only the fields the UI needs.
/// Keeping a separate type prevents wire-format drift when storage adds
/// internal fields that aren't user-facing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReviewPrompt {
    pub id: Uuid,
    pub user_message: String,
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub session_ids: Vec<Uuid>,
    pub tasks: Vec<ReviewTask>,
    pub files: Vec<ReviewFile>,
}

/// One Task within a `ReviewPrompt`, with the files it specifically touched.
///
/// `files` is the per-task file list (computed from the task's snapshot
/// associations) — distinct from `ReviewPrompt.files` which is the whole
/// prompt's union.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReviewTask {
    pub id: Uuid,
    pub name: String,
    pub status: TaskStatus,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    pub snapshot_count: u32,
    pub files: Vec<String>,
}

/// One changed file in the review scope.
///
/// `rationale` is best-effort: extracted from the agent's narrative when
/// available, `None` when the file changed without a clear reason in the
/// conversation (typical for purely-mechanical edits).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ReviewFile {
    pub path: String,
    pub lines_added: u32,
    pub lines_removed: u32,
    pub rationale: Option<String>,
}

// --- AI-generated (v2) ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtractedIntent {
    pub goal: String,
    pub constraints: Vec<String>,
    pub clarifications: Vec<Clarification>,
    pub confidence: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Clarification {
    pub question: String,
    pub answer: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TriageScore {
    pub priority: u8,
    pub risk: u8,
    pub novelty: u8,
    pub coverage: u8,
    pub reasoning: String,
    pub needs_human_review: bool,
}

// --- Review ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewState {
    pub status: ReviewStatus,
    pub assignee: Option<String>,
    pub comments: Vec<ReviewComment>,
    pub completed_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    Pending,
    InReview,
    Approved,
    ChangesRequested,
    Skipped,
}

impl Default for ReviewState {
    fn default() -> Self {
        Self {
            status: ReviewStatus::Pending,
            assignee: None,
            comments: vec![],
            completed_at: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReviewComment {
    pub id: Uuid,
    pub author: String,
    pub text: String,
    pub timestamp: DateTime<Utc>,
    pub anchor: Option<CommentAnchor>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommentAnchor {
    pub path: String,
    pub start_line: u32,
    pub end_line: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub estimated_cost_usd: Option<f64>,
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    reason = "test fixtures with known shapes — serde_json field access idiom"
)]
mod tests {
    use super::*;

    fn make_minimal_session() -> Session {
        Session::new(
            "test-session-001".to_string(),
            "/home/user/project".to_string(),
        )
    }

    fn make_full_session() -> Session {
        let now = Utc::now();
        let mut session = Session::new(
            "full-session-001".to_string(),
            "/home/user/project".to_string(),
        );
        session.slug = Some("implement-auth".to_string());
        session.repo_root = Some("/home/user/project".to_string());
        session.branch = Some("main".to_string());
        session.duration_seconds = 300;
        session.conversation = vec![ConversationMessage {
            index: 0,
            source_uuid: "msg-001".to_string(),
            role: MessageRole::User,
            timestamp: now,
            text: "Add authentication".to_string(),
            tool_calls: vec![],
            is_compact_summary: false,
        }];
        session.files_changed = vec![FileChange {
            path: "src/auth.rs".to_string(),
            change_type: ChangeType::Created,
            previous_path: None,
            lines_added: 50,
            lines_removed: 0,
            discussed_in_conversation: Some(true),
        }];
        session.commands = vec![CommandExecution {
            command: "cargo test".to_string(),
            exit_code: Some(0),
            stdout: Some("test result: ok".to_string()),
            stderr: None,
            timestamp: now,
            duration_ms: Some(1500),
            exit_code_source: None,
            tool_use_id: None,
        }];
        session.outcome = SessionOutcome::Success;
        session.token_usage = Some(TokenUsage {
            input_tokens: 5000,
            output_tokens: 2000,
            estimated_cost_usd: Some(0.03),
        });
        session
    }

    fn make_minimal_run() -> Run {
        Run::new(RunType::Interactive, "/home/user/project".to_string())
    }

    #[test]
    fn test_command_execution_exit_code_source_round_trips() {
        let cmd = CommandExecution {
            command: "cargo test".to_string(),
            exit_code: Some(1),
            stdout: None,
            stderr: Some("test failed".to_string()),
            timestamp: Utc::now(),
            duration_ms: Some(42),
            exit_code_source: Some(ExitCodeSource::Observed),
            tool_use_id: None,
        };
        let json = serde_json::to_string(&cmd).unwrap();
        let back: CommandExecution = serde_json::from_str(&json).unwrap();
        assert_eq!(back.exit_code_source, Some(ExitCodeSource::Observed));
        assert_eq!(back.exit_code, Some(1));

        let inferred = CommandExecution {
            exit_code_source: Some(ExitCodeSource::Inferred),
            ..cmd
        };
        let json = serde_json::to_string(&inferred).unwrap();
        let back: CommandExecution = serde_json::from_str(&json).unwrap();
        assert_eq!(back.exit_code_source, Some(ExitCodeSource::Inferred));
    }

    #[test]
    fn test_command_execution_none_exit_code_source_omitted_from_json() {
        let cmd = CommandExecution {
            command: "ls".to_string(),
            exit_code: Some(0),
            stdout: None,
            stderr: None,
            timestamp: Utc::now(),
            duration_ms: None,
            exit_code_source: None,
            tool_use_id: None,
        };
        let json = serde_json::to_string(&cmd).unwrap();
        assert!(
            !json.contains("exit_code_source"),
            "None must be skipped when serializing, got: {json}"
        );
    }

    #[test]
    fn test_command_execution_deserializes_legacy_json_without_exit_code_source() {
        // Pre-existing stored JSON has no exit_code_source field — must load as None.
        let legacy = r#"{
            "command": "cargo build",
            "exit_code": 0,
            "stdout": "ok",
            "stderr": null,
            "timestamp": "2026-01-15T10:30:00Z",
            "duration_ms": 900
        }"#;
        let cmd: CommandExecution = serde_json::from_str(legacy).unwrap();
        assert_eq!(cmd.exit_code_source, None);
        assert_eq!(cmd.command, "cargo build");
        assert_eq!(cmd.exit_code, Some(0));
    }

    #[test]
    fn test_tool_call_failed_round_trips() {
        let call = ToolCall {
            tool_name: "Bash".to_string(),
            input: serde_json::json!({"command": "false"}),
            result: None,
            duration_ms: Some(10),
            failed: Some(true),
            tool_use_id: None,
        };
        let json = serde_json::to_string(&call).unwrap();
        let back: ToolCall = serde_json::from_str(&json).unwrap();
        assert_eq!(back.failed, Some(true));
        assert_eq!(back.tool_name, "Bash");
    }

    #[test]
    fn test_tool_call_none_failed_omitted_from_json() {
        let call = ToolCall {
            tool_name: "Read".to_string(),
            input: serde_json::json!({"file_path": "/tmp/x"}),
            result: Some("contents".to_string()),
            duration_ms: None,
            failed: None,
            tool_use_id: None,
        };
        let json = serde_json::to_string(&call).unwrap();
        assert!(
            !json.contains("failed"),
            "None must be skipped when serializing, got: {json}"
        );
    }

    #[test]
    fn test_tool_call_deserializes_legacy_json_without_failed() {
        // Pre-existing stored JSON has no failed field — must load as None.
        let legacy = r#"{
            "tool_name": "Bash",
            "input": {"command": "echo hi"},
            "result": "hi",
            "duration_ms": 5
        }"#;
        let call: ToolCall = serde_json::from_str(legacy).unwrap();
        assert_eq!(call.failed, None);
        assert_eq!(call.tool_name, "Bash");
    }

    #[test]
    fn test_tool_call_tool_use_id_round_trips_and_legacy_loads_none() {
        let call = ToolCall {
            tool_name: "Bash".to_string(),
            input: serde_json::json!({"command": "false"}),
            result: None,
            duration_ms: None,
            failed: None,
            tool_use_id: Some("toolu_abc123".to_string()),
        };
        let json = serde_json::to_string(&call).unwrap();
        let back: ToolCall = serde_json::from_str(&json).unwrap();
        assert_eq!(back.tool_use_id.as_deref(), Some("toolu_abc123"));

        // None is omitted from JSON entirely.
        let bare = ToolCall {
            tool_use_id: None,
            ..call
        };
        let json = serde_json::to_string(&bare).unwrap();
        assert!(
            !json.contains("tool_use_id"),
            "None must be skipped when serializing, got: {json}"
        );

        // Pre-existing stored JSON has no tool_use_id field — must load as None.
        let legacy = r#"{
            "tool_name": "Bash",
            "input": {"command": "echo hi"},
            "result": "hi",
            "duration_ms": 5
        }"#;
        let call: ToolCall = serde_json::from_str(legacy).unwrap();
        assert_eq!(call.tool_use_id, None);
    }

    #[test]
    fn test_command_execution_tool_use_id_round_trips_and_legacy_loads_none() {
        let cmd = CommandExecution {
            command: "cargo test".to_string(),
            exit_code: Some(0),
            stdout: None,
            stderr: None,
            timestamp: Utc::now(),
            duration_ms: None,
            exit_code_source: None,
            tool_use_id: Some("toolu_xyz".to_string()),
        };
        let json = serde_json::to_string(&cmd).unwrap();
        let back: CommandExecution = serde_json::from_str(&json).unwrap();
        assert_eq!(back.tool_use_id.as_deref(), Some("toolu_xyz"));

        let bare = CommandExecution {
            tool_use_id: None,
            ..cmd
        };
        let json = serde_json::to_string(&bare).unwrap();
        assert!(
            !json.contains("tool_use_id"),
            "None must be skipped when serializing, got: {json}"
        );

        // Pre-existing stored JSON has no tool_use_id field — must load as None.
        let legacy = r#"{
            "command": "cargo build",
            "exit_code": 0,
            "stdout": "ok",
            "stderr": null,
            "timestamp": "2026-07-01T10:00:00Z",
            "duration_ms": 900
        }"#;
        let cmd: CommandExecution = serde_json::from_str(legacy).unwrap();
        assert_eq!(cmd.tool_use_id, None);
    }

    #[test]
    fn test_session_id_deterministic() {
        let s1 = Session::new("session-abc".to_string(), "/project".to_string());
        let s2 = Session::new("session-abc".to_string(), "/project".to_string());
        assert_eq!(s1.id, s2.id, "same inputs must produce same session id");
    }

    #[test]
    fn test_session_id_differs_for_different_inputs() {
        let s1 = Session::new("session-abc".to_string(), "/project".to_string());
        let s2 = Session::new("session-xyz".to_string(), "/project".to_string());
        assert_ne!(s1.id, s2.id);

        let s3 = Session::new("session-abc".to_string(), "/other".to_string());
        assert_ne!(s1.id, s3.id);
    }

    #[test]
    fn test_run_deterministic_id() {
        let id_a = Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap();
        let id_b = Uuid::parse_str("00000000-0000-0000-0000-000000000002").unwrap();

        let rid1 = Run::deterministic_id(&[id_a, id_b]);
        let rid2 = Run::deterministic_id(&[id_a, id_b]);
        assert_eq!(rid1, rid2, "same session ids must produce same run id");

        // Order shouldn't matter
        let rid3 = Run::deterministic_id(&[id_b, id_a]);
        assert_eq!(rid1, rid3, "order of session ids must not matter");
    }

    #[test]
    fn test_session_id_is_uuid_v5() {
        let s = Session::new("test-session".to_string(), "/project".to_string());
        assert_eq!(
            s.id.get_version().unwrap(),
            uuid::Version::Sha1,
            "session ID must be a v5 (SHA-1) UUID"
        );
    }

    #[test]
    fn test_run_deterministic_id_is_uuid_v5() {
        let id_a = Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap();
        let rid = Run::deterministic_id(&[id_a]);
        assert_eq!(
            rid.get_version().unwrap(),
            uuid::Version::Sha1,
            "run deterministic ID must be a v5 (SHA-1) UUID"
        );
    }

    #[test]
    fn test_run_deterministic_id_differs() {
        let id_a = Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap();
        let id_b = Uuid::parse_str("00000000-0000-0000-0000-000000000002").unwrap();
        let id_c = Uuid::parse_str("00000000-0000-0000-0000-000000000003").unwrap();

        let rid1 = Run::deterministic_id(&[id_a, id_b]);
        let rid2 = Run::deterministic_id(&[id_a, id_c]);
        assert_ne!(rid1, rid2);
    }

    #[test]
    fn test_prompt_deterministic_id_stable_and_order_independent() {
        let id_a = Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap();
        let id_b = Uuid::parse_str("00000000-0000-0000-0000-000000000002").unwrap();

        let pid1 = Prompt::deterministic_id(&[id_a, id_b]);
        let pid2 = Prompt::deterministic_id(&[id_b, id_a]);
        assert_eq!(
            pid1, pid2,
            "same session set must produce same prompt id regardless of order"
        );
        assert_eq!(pid1.get_version().unwrap(), uuid::Version::Sha1);
    }

    #[test]
    fn test_prompt_deterministic_id_differs_from_run_id_for_same_sessions() {
        // A Prompt and a Run over the same session set must not collide.
        let id_a = Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap();
        assert_ne!(
            Prompt::deterministic_id(&[id_a]),
            Run::deterministic_id(&[id_a])
        );
    }

    #[test]
    fn test_minimal_session() {
        let session = make_minimal_session();
        assert_eq!(session.schema_version, "1.0.0");
        assert_eq!(session.source_session_id, "test-session-001");
        assert_eq!(session.project_path, "/home/user/project");
        assert_eq!(session.outcome, SessionOutcome::Unknown);
        assert_eq!(session.review.status, ReviewStatus::Pending);
        assert!(session.conversation.is_empty());
        assert!(session.files_changed.is_empty());
        assert!(session.intent.is_none());
        assert!(session.triage_score.is_none());
        assert!(session.summary.is_none());
    }

    #[test]
    fn test_full_session() {
        let session = make_full_session();
        assert_eq!(session.slug.as_deref(), Some("implement-auth"));
        assert_eq!(session.outcome, SessionOutcome::Success);
        assert_eq!(session.conversation.len(), 1);
        assert_eq!(session.files_changed.len(), 1);
        assert_eq!(session.files_changed[0].lines_added, 50);
        assert!(session.token_usage.is_some());
    }

    #[test]
    fn test_minimal_run() {
        let run = make_minimal_run();
        assert_eq!(run.schema_version, "1.0.0");
        assert_eq!(run.run_type, RunType::Interactive);
        assert_eq!(run.outcome, RunOutcome::Unknown);
        assert_eq!(run.review.status, ReviewStatus::Pending);
        assert!(run.session_ids.is_empty());
        assert!(run.intent.is_none());
    }

    #[test]
    fn test_session_round_trip_serde() {
        let session = make_full_session();
        let json = serde_json::to_string_pretty(&session).expect("serialize");
        let deserialized: Session = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(deserialized.id, session.id);
        assert_eq!(deserialized.source_session_id, session.source_session_id);
        assert_eq!(deserialized.outcome, session.outcome);
        assert_eq!(deserialized.slug, session.slug);
        assert_eq!(
            deserialized.files_changed.len(),
            session.files_changed.len()
        );
        assert_eq!(deserialized.conversation.len(), session.conversation.len());
    }

    #[test]
    fn test_run_round_trip_serde() {
        let mut run = make_minimal_run();
        run.session_ids = vec![Uuid::new_v4(), Uuid::new_v4()];
        run.stats.session_count = 2;
        run.outcome = RunOutcome::PartialFailure {
            passed: 1,
            failed: 1,
        };
        let json = serde_json::to_string_pretty(&run).expect("serialize");
        let deserialized: Run = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(deserialized.id, run.id);
        assert_eq!(deserialized.session_ids.len(), 2);
        assert_eq!(
            deserialized.outcome,
            RunOutcome::PartialFailure {
                passed: 1,
                failed: 1
            }
        );
    }

    #[test]
    fn test_all_optional_none() {
        let session = make_minimal_session();
        assert!(session.slug.is_none());
        assert!(session.repo_root.is_none());
        assert!(session.branch.is_none());
        assert!(session.parent_session_id.is_none());
        assert!(session.run_id.is_none());
        assert!(session.ralph_iteration_index.is_none());
        assert!(session.team.is_none());
        assert!(session.intent.is_none());
        assert!(session.triage_score.is_none());
        assert!(session.summary.is_none());
        assert!(session.token_usage.is_none());

        // Verify it serializes/deserializes with all Nones
        let json = serde_json::to_string(&session).expect("serialize");
        let _: Session = serde_json::from_str(&json).expect("deserialize");
    }

    #[test]
    fn test_default_review_state() {
        let review = ReviewState::default();
        assert_eq!(review.status, ReviewStatus::Pending);
        assert!(review.assignee.is_none());
        assert!(review.comments.is_empty());
        assert!(review.completed_at.is_none());
    }

    #[test]
    fn test_default_session_outcome() {
        let outcome = SessionOutcome::default();
        assert_eq!(outcome, SessionOutcome::Unknown);
    }

    #[test]
    fn test_run_type_serde() {
        let types = vec![
            RunType::Interactive,
            RunType::RalphLoop,
            RunType::AgentTeam,
            RunType::Manual,
        ];
        for rt in types {
            let json = serde_json::to_string(&rt).expect("serialize");
            let deserialized: RunType = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(deserialized, rt);
        }
    }

    #[test]
    fn test_session_outcome_serde() {
        let outcomes = vec![
            SessionOutcome::Success,
            SessionOutcome::TestFailure,
            SessionOutcome::BuildFailure,
            SessionOutcome::Incomplete,
            SessionOutcome::Unknown,
        ];
        for o in outcomes {
            let json = serde_json::to_string(&o).expect("serialize");
            let deserialized: SessionOutcome = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(deserialized, o);
        }
    }

    #[test]
    fn test_run_outcome_serde() {
        let outcomes = vec![
            RunOutcome::AllPassed,
            RunOutcome::PartialFailure {
                passed: 8,
                failed: 2,
            },
            RunOutcome::AllFailed,
            RunOutcome::Unknown,
        ];
        for o in outcomes {
            let json = serde_json::to_string(&o).expect("serialize");
            let deserialized: RunOutcome = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(deserialized, o);
        }
    }

    #[test]
    fn test_ralph_run_with_sessions() {
        let mut run = Run::new(RunType::RalphLoop, "/home/user/project".to_string());
        run.ralph_prompt = Some("Fix all clippy warnings".to_string());

        // Simulate 10 sessions: 8 pass, 2 fail
        let session_ids: Vec<Uuid> = (0..10).map(|_| Uuid::new_v4()).collect();
        run.session_ids = session_ids;
        run.stats = RunStats {
            session_count: 10,
            total_files_changed: 25,
            total_lines_added: 500,
            total_lines_removed: 200,
            total_jj_commits: 30,
            total_commands: 20,
            sessions_passed: 8,
            sessions_failed: 2,
            sessions_incomplete: 0,
            total_tokens_in: 50000,
            total_tokens_out: 20000,
            compaction_count: 3,
        };
        run.outcome = RunOutcome::PartialFailure {
            passed: 8,
            failed: 2,
        };

        let json = serde_json::to_string_pretty(&run).expect("serialize");
        let deserialized: Run = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(deserialized.session_ids.len(), 10);
        assert_eq!(deserialized.stats.sessions_passed, 8);
        assert_eq!(deserialized.stats.sessions_failed, 2);
        assert_eq!(
            deserialized.ralph_prompt.as_deref(),
            Some("Fix all clippy warnings")
        );
    }

    #[test]
    fn test_team_run() {
        let lead_id = Uuid::new_v4();
        let t1_id = Uuid::new_v4();
        let t2_id = Uuid::new_v4();
        let t3_id = Uuid::new_v4();

        let mut run = Run::new(RunType::AgentTeam, "/home/user/project".to_string());
        run.session_ids = vec![lead_id, t1_id, t2_id, t3_id];
        run.team_info = Some(RunTeamInfo {
            lead_session_id: lead_id,
            teammates: vec![
                TeammateInfo {
                    session_id: t1_id,
                    spawn_prompt: Some("Handle frontend".to_string()),
                    file_ownership: Some("src/frontend/**".to_string()),
                },
                TeammateInfo {
                    session_id: t2_id,
                    spawn_prompt: Some("Handle backend".to_string()),
                    file_ownership: Some("src/backend/**".to_string()),
                },
                TeammateInfo {
                    session_id: t3_id,
                    spawn_prompt: Some("Handle tests".to_string()),
                    file_ownership: Some("tests/**".to_string()),
                },
            ],
        });

        let json = serde_json::to_string_pretty(&run).expect("serialize");
        let deserialized: Run = serde_json::from_str(&json).expect("deserialize");
        let team = deserialized.team_info.expect("team_info");
        assert_eq!(team.lead_session_id, lead_id);
        assert_eq!(team.teammates.len(), 3);
        assert_eq!(
            team.teammates[0].file_ownership.as_deref(),
            Some("src/frontend/**")
        );
    }

    #[test]
    fn test_aggregate_file_change() {
        let s1 = Uuid::new_v4();
        let s2 = Uuid::new_v4();
        let s3 = Uuid::new_v4();

        let afc = AggregateFileChange {
            path: "src/lib.rs".to_string(),
            change_type: ChangeType::Modified,
            touch_count: 3,
            session_ids: vec![s1, s2, s3],
            total_lines_added: 100,
            total_lines_removed: 30,
            discussed_in_conversation: Some(true),
        };

        let json = serde_json::to_string(&afc).expect("serialize");
        let deserialized: AggregateFileChange = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(deserialized.touch_count, 3);
        assert_eq!(deserialized.session_ids.len(), 3);
    }

    #[test]
    fn test_change_type_serde() {
        let types = vec![
            ChangeType::Created,
            ChangeType::Modified,
            ChangeType::Deleted,
            ChangeType::Renamed,
        ];
        for ct in types {
            let json = serde_json::to_string(&ct).expect("serialize");
            let deserialized: ChangeType = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(deserialized, ct);
        }
    }

    #[test]
    fn test_source_tool_kebab_case() {
        let json = serde_json::to_string(&SourceTool::ClaudeCode).unwrap();
        assert_eq!(json, r#""claude-code""#);

        let deserialized: SourceTool = serde_json::from_str(r#""claude-code""#).unwrap();
        assert_eq!(deserialized, SourceTool::ClaudeCode);
    }

    // ── Data contract tests for Overview/Timeline frontend gaps ──

    #[test]
    fn test_run_stats_serializes_jj_commits_field() {
        // The Overview sparkline needs total_jj_commits from RunStats
        let stats = RunStats {
            total_jj_commits: 42,
            ..Default::default()
        };
        let json = serde_json::to_value(&stats).unwrap();
        assert_eq!(json["total_jj_commits"], 42);
    }

    #[test]
    fn test_jj_change_serializes_fields_for_timeline() {
        // Timeline cards need: description, lines_added, lines_removed, timestamp, files
        let change = JjChange {
            change_id: "abc12345".to_string(),
            commit_id: "def67890".to_string(),
            description: "impl: src/reader/jsonl.rs".to_string(),
            timestamp: Utc::now(),
            files: vec!["src/reader/jsonl.rs".to_string()],
            lines_added: 150,
            lines_removed: 20,
            attributed_session_id: None,
            task_id: None,
            repo_root: None,
        };
        let json = serde_json::to_value(&change).unwrap();
        assert_eq!(json["description"], "impl: src/reader/jsonl.rs");
        assert_eq!(json["lines_added"], 150);
        assert_eq!(json["lines_removed"], 20);
        assert!(json["timestamp"].is_string());
        assert_eq!(json["files"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn test_aggregate_file_change_serializes_discussed_field() {
        // Unexplained files linking needs discussed_in_conversation
        let fc = AggregateFileChange {
            path: "src/mystery.rs".to_string(),
            change_type: ChangeType::Modified,
            touch_count: 1,
            session_ids: vec![],
            total_lines_added: 10,
            total_lines_removed: 5,
            discussed_in_conversation: Some(false),
        };
        let json = serde_json::to_value(&fc).unwrap();
        assert_eq!(json["discussed_in_conversation"], false);
    }

    #[test]
    fn test_run_serializes_unexplained_files() {
        // Overview unexplained banner needs run.unexplained_files as string array
        let mut run = make_minimal_run();
        run.unexplained_files = vec!["foo.rs".to_string(), "bar.rs".to_string()];
        let json = serde_json::to_value(&run).unwrap();
        let arr = json["unexplained_files"].as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0], "foo.rs");
    }

    // ── v2 Prompt/Task type tests ──

    fn make_minimal_prompt() -> Prompt {
        Prompt::new(
            "Add authentication".to_string(),
            "/home/user/project".to_string(),
        )
    }

    #[test]
    fn test_prompt_new_has_v4_uuid() {
        let p = make_minimal_prompt();
        assert_eq!(
            p.id.get_version().unwrap(),
            uuid::Version::Random,
            "Prompt ID must be a v4 (random) UUID"
        );
    }

    #[test]
    fn test_prompt_new_defaults() {
        let p = make_minimal_prompt();
        assert_eq!(p.schema_version, "2.0.0");
        assert_eq!(p.user_message, "Add authentication");
        assert_eq!(p.project_path, "/home/user/project");
        assert_eq!(p.prompt_type, PromptType::Interactive);
        assert!(p.repo_root.is_none());
        assert!(p.branch.is_none());
        assert!(p.session_ids.is_empty());
        assert!(p.tasks.is_empty());
        assert!(p.jj_snapshots.is_empty());
        assert!(p.git_commit.is_none());
        assert_eq!(p.outcome, PromptOutcome::Unknown);
        assert_eq!(p.review.status, ReviewStatus::Pending);
        assert!(p.files_changed.is_empty());
        assert!(p.unexplained_files.is_empty());
        assert_eq!(p.duration_seconds, 0);
    }

    #[test]
    fn test_prompt_ids_are_unique() {
        let p1 = make_minimal_prompt();
        let p2 = make_minimal_prompt();
        assert_ne!(p1.id, p2.id, "each Prompt should get a unique random ID");
    }

    #[test]
    fn test_prompt_round_trip_serde() {
        let mut p = make_minimal_prompt();
        p.repo_root = Some("/home/user/project".to_string());
        p.branch = Some("main".to_string());
        p.session_ids = vec![Uuid::new_v4()];
        p.tasks = vec![Task {
            id: Uuid::new_v4(),
            prompt_id: p.id,
            name: "Run tests".to_string(),
            status: TaskStatus::Completed,
            started_at: Some(Utc::now()),
            completed_at: Some(Utc::now()),
            snapshot_ids: vec!["snap-1".to_string()],
        }];
        p.stats.task_count = 1;
        p.stats.tasks_completed = 1;
        p.outcome = PromptOutcome::AllPassed;
        p.git_commit = Some(GitCommitRef {
            sha: "abc123".to_string(),
            message: "feat: auth".to_string(),
            created_at: Utc::now(),
        });

        let json = serde_json::to_string_pretty(&p).expect("serialize");
        let d: Prompt = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(d.id, p.id);
        assert_eq!(d.user_message, "Add authentication");
        assert_eq!(d.tasks.len(), 1);
        assert_eq!(d.tasks[0].status, TaskStatus::Completed);
        assert_eq!(d.outcome, PromptOutcome::AllPassed);
        assert!(d.git_commit.is_some());
    }

    #[test]
    fn test_prompt_type_serde() {
        let types = vec![
            (PromptType::Interactive, r#""interactive""#),
            (
                PromptType::RalphLoop { iteration_count: 5 },
                r#"{"ralph_loop":{"iteration_count":5}}"#,
            ),
            (PromptType::AgentTeam, r#""agent_team""#),
        ];
        for (pt, expected) in &types {
            let json = serde_json::to_string(pt).expect("serialize");
            assert_eq!(&json, expected);
            let d: PromptType = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(d, *pt);
        }
    }

    #[test]
    fn test_prompt_outcome_serde() {
        let outcomes = vec![
            PromptOutcome::AllPassed,
            PromptOutcome::PartialFailure {
                passed: 3,
                failed: 1,
            },
            PromptOutcome::AllFailed,
            PromptOutcome::InProgress {
                completed: 2,
                total: 5,
            },
            PromptOutcome::Unknown,
        ];
        for o in outcomes {
            let json = serde_json::to_string(&o).expect("serialize");
            let d: PromptOutcome = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(d, o);
        }
    }

    #[test]
    fn test_task_status_serde() {
        let statuses = vec![
            TaskStatus::Pending,
            TaskStatus::InProgress,
            TaskStatus::Completed,
            TaskStatus::Failed,
            TaskStatus::Unknown,
        ];
        for s in statuses {
            let json = serde_json::to_string(&s).expect("serialize");
            let d: TaskStatus = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(d, s);
        }
    }

    #[test]
    fn test_prompt_stats_default() {
        let stats = PromptStats::default();
        assert_eq!(stats.session_count, 0);
        assert_eq!(stats.task_count, 0);
        assert_eq!(stats.tasks_completed, 0);
        assert_eq!(stats.tasks_failed, 0);
        assert_eq!(stats.total_files_changed, 0);
        assert_eq!(stats.total_lines_added, 0);
        assert_eq!(stats.total_lines_removed, 0);
        assert_eq!(stats.total_jj_snapshots, 0);
        assert_eq!(stats.total_commands, 0);
        assert_eq!(stats.total_tokens_in, 0);
        assert_eq!(stats.total_tokens_out, 0);
    }

    #[test]
    fn test_session_has_prompt_id_field() {
        let s = make_minimal_session();
        assert!(s.prompt_id.is_none());
    }

    #[test]
    fn test_jj_change_task_id_default() {
        // Existing JjChange JSON without task_id should deserialize with task_id = None
        let json = r#"{
            "change_id": "abc",
            "commit_id": "def",
            "description": "test",
            "timestamp": "2025-01-01T00:00:00Z",
            "files": [],
            "lines_added": 0,
            "lines_removed": 0,
            "attributed_session_id": null
        }"#;
        let change: JjChange = serde_json::from_str(json).expect("deserialize");
        assert!(change.task_id.is_none());
    }

    #[test]
    fn test_git_commit_ref_round_trip() {
        let gcr = GitCommitRef {
            sha: "abc123def456".to_string(),
            message: "feat: add auth module".to_string(),
            created_at: Utc::now(),
        };
        let json = serde_json::to_string(&gcr).expect("serialize");
        let d: GitCommitRef = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(d.sha, "abc123def456");
        assert_eq!(d.message, "feat: add auth module");
    }

    #[test]
    fn test_run_stats_serializes_pass_fail_counts() {
        // Outcome bar clickable segments need sessions_passed/failed/incomplete
        let stats = RunStats {
            sessions_passed: 73,
            sessions_failed: 5,
            sessions_incomplete: 2,
            ..Default::default()
        };
        let json = serde_json::to_value(&stats).unwrap();
        assert_eq!(json["sessions_passed"], 73);
        assert_eq!(json["sessions_failed"], 5);
        assert_eq!(json["sessions_incomplete"], 2);
    }

    // ─────────────────────────────────────────────────────────────
    // ReviewCurrentResponse — sub-step 1 of Approach B
    //
    // The API contract for `GET /api/review/current`. Pinned by these tests
    // before any UI work because three callers (server, reader, frontend)
    // all depend on the shape.
    // ─────────────────────────────────────────────────────────────

    fn make_review_response_fixture() -> ReviewCurrentResponse {
        let prompt_id = Uuid::new_v4();
        let task_id = Uuid::new_v4();
        let session_id = Uuid::new_v4();
        ReviewCurrentResponse {
            scope: ReviewScope {
                repo_root: "/home/user/gurgeh".to_string(),
                current_branch: Some("feat/per-task".to_string()),
                upstream_ref: "origin/main".to_string(),
                unpushed_commits: 2,
                generated_at: Utc::now(),
            },
            prompts: vec![ReviewPrompt {
                id: prompt_id,
                user_message: "implement gurgeh commit --per-task".to_string(),
                started_at: Utc::now(),
                ended_at: Utc::now(),
                session_ids: vec![session_id],
                tasks: vec![ReviewTask {
                    id: task_id,
                    name: "add helper".to_string(),
                    status: TaskStatus::Completed,
                    started_at: Some(Utc::now()),
                    completed_at: Some(Utc::now()),
                    snapshot_count: 2,
                    files: vec!["crates/gurgeh-reader/src/git.rs".to_string()],
                }],
                files: vec![ReviewFile {
                    path: "crates/gurgeh-reader/src/git.rs".to_string(),
                    lines_added: 24,
                    lines_removed: 0,
                    rationale: Some("add build_per_task_commit_message helper".to_string()),
                }],
            }],
            proposed_mr_description: "## Intent (Gurgeh)\n\n...".to_string(),
        }
    }

    #[test]
    fn review_current_response_round_trips_through_serde() {
        let resp = make_review_response_fixture();
        let json = serde_json::to_string(&resp).expect("serialize");
        let parsed: ReviewCurrentResponse = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(parsed, resp);
    }

    #[test]
    fn review_current_response_empty_scope_serializes() {
        let resp = ReviewCurrentResponse {
            scope: ReviewScope {
                repo_root: "/empty".to_string(),
                current_branch: None,
                upstream_ref: "origin/main".to_string(),
                unpushed_commits: 0,
                generated_at: Utc::now(),
            },
            prompts: vec![],
            proposed_mr_description: String::new(),
        };
        let json = serde_json::to_value(&resp).unwrap();
        assert_eq!(json["prompts"].as_array().unwrap().len(), 0);
        assert_eq!(json["proposed_mr_description"], "");
        assert_eq!(json["scope"]["unpushed_commits"], 0);
    }

    #[test]
    fn review_current_response_uses_snake_case_field_names() {
        // The frontend (gurgeh-app/static/app.js) and downstream tooling read
        // the JSON directly. Pin the field names here so a casual rename in Rust
        // doesn't silently break the wire contract.
        let resp = make_review_response_fixture();
        let json = serde_json::to_value(&resp).unwrap();

        // Top-level
        assert!(json.get("scope").is_some());
        assert!(json.get("prompts").is_some());
        assert!(json.get("proposed_mr_description").is_some());

        // ReviewScope
        let scope = &json["scope"];
        for field in [
            "repo_root",
            "current_branch",
            "upstream_ref",
            "unpushed_commits",
            "generated_at",
        ] {
            assert!(scope.get(field).is_some(), "scope missing {field}");
        }

        // ReviewPrompt[0]
        let p = &json["prompts"][0];
        for field in [
            "id",
            "user_message",
            "started_at",
            "ended_at",
            "session_ids",
            "tasks",
            "files",
        ] {
            assert!(p.get(field).is_some(), "prompt missing {field}");
        }

        // ReviewTask[0]
        let t = &p["tasks"][0];
        for field in [
            "id",
            "name",
            "status",
            "started_at",
            "completed_at",
            "snapshot_count",
            "files",
        ] {
            assert!(t.get(field).is_some(), "task missing {field}");
        }

        // ReviewFile[0]
        let f = &p["files"][0];
        for field in ["path", "lines_added", "lines_removed", "rationale"] {
            assert!(f.get(field).is_some(), "file missing {field}");
        }
    }

    #[test]
    fn review_task_none_timestamps_serialize_as_null() {
        let task = ReviewTask {
            id: Uuid::new_v4(),
            name: "in-flight".to_string(),
            status: TaskStatus::InProgress,
            started_at: None,
            completed_at: None,
            snapshot_count: 0,
            files: vec![],
        };
        let json = serde_json::to_value(&task).unwrap();
        // Match existing Task schema convention: Option fields serialize as null.
        assert!(json["started_at"].is_null());
        assert!(json["completed_at"].is_null());
    }

    #[test]
    fn review_file_none_rationale_serializes_as_null() {
        let f = ReviewFile {
            path: "manual.rs".to_string(),
            lines_added: 1,
            lines_removed: 1,
            rationale: None,
        };
        let json = serde_json::to_value(&f).unwrap();
        assert!(json["rationale"].is_null());
    }

    // ── multi-repo workspace sessions (ITW-62): additive schema fields ──

    #[test]
    fn legacy_jj_change_without_repo_root_deserializes_as_none() {
        // Stored data predating multi-root capture has no repo_root key; it
        // must load unchanged (None = "the owning session's repo_root").
        let json = r#"{
            "change_id": "abc",
            "commit_id": "def",
            "description": "x",
            "timestamp": "2026-03-15T10:00:00Z",
            "files": ["src/lib.rs"],
            "lines_added": 1,
            "lines_removed": 0,
            "attributed_session_id": null
        }"#;
        let c: JjChange = serde_json::from_str(json).expect("legacy JjChange loads");
        assert_eq!(c.repo_root, None);
    }

    #[test]
    fn jj_change_repo_root_roundtrips() {
        let mut c: JjChange = serde_json::from_str(
            r#"{
            "change_id": "abc",
            "commit_id": "def",
            "description": "x",
            "timestamp": "2026-03-15T10:00:00Z",
            "files": [],
            "lines_added": 0,
            "lines_removed": 0,
            "attributed_session_id": null
        }"#,
        )
        .unwrap();
        c.repo_root = Some("/ws/repo-a".to_string());
        let json = serde_json::to_string(&c).unwrap();
        let back: JjChange = serde_json::from_str(&json).unwrap();
        assert_eq!(back.repo_root.as_deref(), Some("/ws/repo-a"));
    }

    #[test]
    fn legacy_session_and_prompt_without_repo_roots_deserialize_empty() {
        // Additive multi-root field: absent key → empty vec, no migration.
        let session = Session::new("s".to_string(), "/ws".to_string());
        let mut v = serde_json::to_value(&session).unwrap();
        v.as_object_mut().unwrap().remove("repo_roots");
        let back: Session = serde_json::from_value(v).expect("legacy Session loads");
        assert!(back.repo_roots.is_empty());

        let prompt = Prompt::new("do it".to_string(), "/ws".to_string());
        let mut v = serde_json::to_value(&prompt).unwrap();
        v.as_object_mut().unwrap().remove("repo_roots");
        let back: Prompt = serde_json::from_value(v).expect("legacy Prompt loads");
        assert!(back.repo_roots.is_empty());
    }

    #[test]
    fn review_current_response_tolerates_extra_unknown_fields() {
        // Forward compatibility: a future server returning an extra key should
        // not break older clients deserializing.
        let json = r#"{
          "scope": {
            "repo_root": "/x",
            "current_branch": null,
            "upstream_ref": "origin/main",
            "unpushed_commits": 0,
            "generated_at": "2026-05-10T10:00:00Z",
            "future_field_added_by_server": "ignored"
          },
          "prompts": [],
          "proposed_mr_description": "",
          "future_top_level_field": [1, 2, 3]
        }"#;
        let parsed: ReviewCurrentResponse =
            serde_json::from_str(json).expect("should tolerate unknown fields");
        assert_eq!(parsed.scope.repo_root, "/x");
        assert_eq!(parsed.prompts.len(), 0);
    }
}
