# Session Schema

> The canonical data format for Gurgeh Sessions, Runs, Prompts, and Tasks.

## Overview

Gurgeh has four core units:

- **Session** — one Claude Code conversation (one JSONL file). The raw material.
- **Run** — a group of related Sessions (v1, retained for backward compatibility).
- **Prompt** — a user message that initiated agent work. The primary unit of review (v2).
- **Task** — a logical unit of work within a Prompt, extracted from the conversation.

A Ralph loop produces many Sessions (one per iteration). An Agent Team produces N+1 Sessions (lead + teammates). A single interactive session maps to one Prompt. **The reviewer works with Prompts, not individual Sessions.**

### v1 → v2 migration

In v1, Run was the unit of review. In v2, Prompt replaces Run. Both are produced during ingest for backward compatibility. The web UI uses Prompts; the CLI `list` command still shows Runs.

## Dependencies

None. This is the dependency root.

## Crate

`crates/gurgeh-schema`

## Rust Structures

```rust
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

// ═══════════════════════════════════════════════════════════
// RUN — the unit of review
// ═══════════════════════════════════════════════════════════

/// A Run is a group of related Sessions that form one reviewable unit.
/// Ralph loop → one Run per loop execution.
/// Agent Team → one Run per team invocation.
/// Interactive → one Run per session.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Run {
    pub id: Uuid,
    pub schema_version: String,   // "1.0.0"

    pub run_type: RunType,

    /// The project this run belongs to.
    pub project_path: String,
    pub repo_root: Option<String>,
    pub branch: Option<String>,

    /// Time range spanning all sessions in the run.
    pub started_at: DateTime<Utc>,
    pub ended_at: DateTime<Utc>,
    pub duration_seconds: u64,

    /// Session IDs in this run, ordered chronologically.
    pub session_ids: Vec<Uuid>,

    /// Aggregate stats across all sessions.
    pub stats: RunStats,

    /// Aggregate outcome.
    pub outcome: RunOutcome,

    /// Aggregate file changes across all sessions (deduplicated).
    /// A file touched in sessions 3 and 17 appears once with touch_count=2.
    pub files_changed: Vec<AggregateFileChange>,

    /// Files changed but never discussed in ANY session's conversation.
    pub unexplained_files: Vec<String>,

    /// For Ralph runs: the prompt content (PROMPT.md) driving all iterations.
    pub ralph_prompt: Option<String>,

    /// For team runs: team structure.
    pub team_info: Option<RunTeamInfo>,

    /// Review state for the run as a whole.
    pub review: ReviewState,

    // --- AI-generated (v2, null in SLC) ---
    pub intent: Option<ExtractedIntent>,
    pub triage_score: Option<TriageScore>,
    pub summary: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunType {
    /// A single interactive Claude Code session.
    Interactive,
    /// Multiple iterations of a Ralph loop (`while :; do ... done`).
    RalphLoop,
    /// A Claude Code Agent Team run (lead + teammates).
    AgentTeam,
    /// Manually grouped by the user.
    Manual,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunOutcome {
    /// All sessions passed (or the single session passed).
    AllPassed,
    /// Some sessions failed.
    PartialFailure { passed: u32, failed: u32 },
    /// All sessions failed.
    AllFailed,
    /// Can't determine (no test commands found).
    Unknown,
}

/// A file changed across the run, possibly by multiple sessions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AggregateFileChange {
    pub path: String,
    pub change_type: ChangeType,
    /// How many sessions touched this file.
    pub touch_count: u32,
    /// Which session IDs touched this file.
    pub session_ids: Vec<Uuid>,
    pub total_lines_added: u32,
    pub total_lines_removed: u32,
    /// Was this file discussed in any session's conversation?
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
// PROMPT — the unit of review (v2, replaces Run)
// ═══════════════════════════════════════════════════════════

/// A Prompt is a user input that initiated agent work.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Prompt {
    pub id: Uuid,
    pub schema_version: String,   // "2.0.0"

    pub user_message: String,
    pub prompt_type: PromptType,

    pub project_path: String,
    pub repo_root: Option<String>,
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

/// A reference to a git commit created by `gurgeh commit`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitCommitRef {
    pub sha: String,
    pub message: String,
    pub created_at: DateTime<Utc>,
}

// ═══════════════════════════════════════════════════════════
// TASK — a logical unit of work within a Prompt
// ═══════════════════════════════════════════════════════════

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: Uuid,
    pub prompt_id: Uuid,
    pub name: String,
    pub status: TaskStatus,
    pub started_at: Option<DateTime<Utc>>,
    pub completed_at: Option<DateTime<Utc>>,
    /// jj change_ids associated with this task.
    pub snapshot_ids: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Pending, InProgress, Completed, Failed, Unknown,
}

// ═══════════════════════════════════════════════════════════
// SESSION — the raw material
// ═══════════════════════════════════════════════════════════

/// A Gurgeh Session — one Claude Code conversation.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    pub id: Uuid,
    pub schema_version: String,   // "1.0.0"

    /// Source session ID from Claude Code JSONL.
    pub source_session_id: String,
    pub source: SessionSource,

    /// Human-readable name from Claude Code's slug field.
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

    /// jj changes created during this session by the hooks.
    pub jj_changes: Vec<JjChange>,

    /// Session continuation (compaction across files).
    pub parent_session_id: Option<Uuid>,
    pub child_session_ids: Vec<Uuid>,

    /// Which Run this session belongs to (v1).
    pub run_id: Option<Uuid>,

    /// Which Prompt this session belongs to (v2).
    pub prompt_id: Option<Uuid>,

    pub is_ralph_iteration: bool,

    /// Iteration number within a Ralph run (0-indexed). None if not Ralph.
    pub ralph_iteration_index: Option<u32>,

    pub team: Option<AgentTeamInfo>,
    pub compactions: Vec<CompactionEvent>,

    /// Outcome of this session, derived from last command's exit code.
    pub outcome: SessionOutcome,

    // --- AI-generated (v2, null in SLC) ---
    pub intent: Option<ExtractedIntent>,
    pub triage_score: Option<TriageScore>,
    pub summary: Option<String>,

    pub review: ReviewState,
    pub token_usage: Option<TokenUsage>,

    #[serde(default)]
    pub source_meta: serde_json::Value,
}

/// Outcome of a session, derived from the last test/build command.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum SessionOutcome {
    /// Last test/build command exited 0.
    Success,
    /// Last test command exited non-zero.
    TestFailure,
    /// Last cargo build/clippy exited non-zero.
    BuildFailure,
    /// Agent exited without running tests or build.
    Incomplete,
    /// Couldn't determine.
    Unknown,
}

impl Default for SessionOutcome {
    fn default() -> Self { Self::Unknown }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionSource {
    pub tool: SourceTool,
    pub version: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SourceTool {
    ClaudeCode, Cursor, Windsurf, Copilot, Other,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageRole { User, Assistant, System }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCall {
    pub tool_name: String,
    pub input: serde_json::Value,
    pub result: Option<String>,
    pub duration_ms: Option<u64>,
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
pub enum ChangeType { Created, Modified, Deleted, Renamed }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffHunk {
    pub path: String,
    pub diff: String,
    pub source: DiffSource,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DiffSource { Jj, Git, Tool }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct JjChange {
    pub change_id: String,
    pub commit_id: String,
    pub description: String,
    pub timestamp: DateTime<Utc>,
    pub files: Vec<String>,
    pub lines_added: u32,
    pub lines_removed: u32,
    pub attributed_session_id: Option<Uuid>,
    /// Which Task this snapshot belongs to (correlated by timestamp).
    #[serde(default)]
    pub task_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommandExecution {
    pub command: String,
    pub exit_code: Option<i32>,
    pub stdout: Option<String>,
    pub stderr: Option<String>,
    pub timestamp: DateTime<Utc>,
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionEvent {
    pub timestamp: DateTime<Utc>,
    pub trigger: CompactionTrigger,
    pub pre_tokens: Option<u64>,
    pub last_message_uuid: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompactionTrigger { Auto, Manual }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentTeamInfo {
    pub role: TeamRole,
    pub lead_session_id: Uuid,
    pub teammate_session_ids: Vec<Uuid>,
    pub spawn_prompt: Option<String>,
    pub file_ownership: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TeamRole { Lead, Teammate }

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
    Pending, InReview, Approved, ChangesRequested, Skipped,
}

impl Default for ReviewState {
    fn default() -> Self {
        Self { status: ReviewStatus::Pending, assignee: None, comments: vec![], completed_at: None }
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
```

## Key Crate Dependencies

```toml
[dependencies]
serde = { version = "1", features = ["derive"] }
serde_json = "1"
chrono = { version = "0.4", features = ["serde"] }
uuid = { version = "1", features = ["v4", "serde"] }
```

## Prompt Detection Logic (v2)

The reader groups Sessions into Prompts (see `crates/gurgeh-reader/src/prompts.rs`):

1. **Ralph detection:** Sessions with `is_ralph_iteration=true`, same first user message, consecutive timestamps (gap < 10 min). → `PromptType::RalphLoop { iteration_count }`.
2. **Agent Team detection:** Sessions with matching `AgentTeamInfo` (shared lead_session_id). → `PromptType::AgentTeam`.
3. **Interactive (default):** Any session not grouped above. → `PromptType::Interactive`, one session per prompt.

After grouping, the reader extracts Tasks from the conversation (see `crates/gurgeh-reader/src/tasks.rs`):

1. **TodoWrite/TaskCreate tool calls** — Strongest signal. Each todo item = a Task.
2. **Numbered plans** — "1. Do X\n2. Do Y" in assistant messages.
3. **Transition phrases** — "Now working on...", "Moving to..." mark task boundaries.

jj snapshots are correlated to Tasks by timestamp: a snapshot belongs to whichever Task was most recently started before the snapshot occurred.

## Run Detection Logic (v1)

The reader (see /specs/capture-jsonl-reader.md) groups Sessions into Runs:

1. **Ralph detection:** Sessions with `is_ralph_iteration=true`, same project, consecutive timestamps (gap < 10 min between end of one and start of next), same PROMPT.md content in the first message. → `RunType::RalphLoop`.
2. **Agent Team detection:** Sessions with matching `AgentTeamInfo` (shared lead_session_id). → `RunType::AgentTeam`.
3. **Interactive (default):** Any session not grouped above. → `RunType::Interactive`, one session per run.
4. **Manual:** User explicitly groups sessions into a run via CLI.

## Session Outcome Detection

The reader derives `SessionOutcome` from commands:

1. Find the last `CommandExecution` whose command matches `cargo test`, `npm test`, `pytest`, etc.
2. If found and exit_code == 0 → `Success`.
3. If found and exit_code != 0 → `TestFailure`.
4. If no test command found, check for `cargo build` / `cargo clippy`. Same logic → `BuildFailure` on non-zero.
5. If no relevant commands → `Incomplete`.
6. If commands exist but can't parse → `Unknown`.

## Acceptance Criteria

1. Session round-trips through serde with all fields preserved.
2. Run round-trips through serde.
3. A Ralph run with 80 sessions has correct stats (aggregated from all sessions).
4. A team run correctly links lead and teammates.
5. SessionOutcome is correctly derived from command exit codes.
6. AggregateFileChange.touch_count accurately counts cross-session file touches.
7. RunOutcome is AllPassed only if all session outcomes are Success.

## Test Scenarios

1. Minimal session + run of one.
2. Ralph run: 10 sessions, 8 success, 2 failure → RunOutcome::PartialFailure.
3. Team run: lead + 3 teammates, each with file_ownership.
4. Cross-session file overlap: file touched in sessions 3, 7, 12 → touch_count=3.
5. Aggregate unexplained changes across sessions.
6. SessionOutcome: last command is `cargo test` exit 0 → Success.
7. SessionOutcome: last command is `cargo test` exit 1 → TestFailure.
8. SessionOutcome: no commands → Incomplete.
