# Chronicle v2 Implementation Plan

> **For Claude:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task.

**Goal:** Rewrite Chronicle from Run-centric to Prompt-centric architecture with inline conversation/snapshot view, git integration, and refreshed UI.

**Architecture:** Replace `Run` with `Prompt` + `Task` as the primary data model. Parse task structure from conversations. Interleave jj snapshots into conversation timeline. Add `chronicle commit` for jj→git promotion. Full UI rewrite with "what happened" dashboard and conversation-first detail view.

**Tech Stack:** Rust (existing workspace), axum, SQLite, vanilla JS (existing), chrono, uuid, serde, clap.

---

## Phase 1: Schema Changes

### Task 1: Add Prompt and Task types to chronicle-schema

**Files:**
- Modify: `crates/chronicle-schema/src/lib.rs`

**Step 1: Write failing tests for Prompt and Task types**

Add to the `#[cfg(test)] mod tests` block in `crates/chronicle-schema/src/lib.rs`:

```rust
#[test]
fn test_prompt_round_trip_serde() {
    let prompt = Prompt::new("implement user auth".to_string(), "/home/user/project".to_string());
    let json = serde_json::to_string_pretty(&prompt).expect("serialize");
    let deserialized: Prompt = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(deserialized.id, prompt.id);
    assert_eq!(deserialized.user_message, "implement user auth");
    assert_eq!(deserialized.tasks.len(), 0);
    assert_eq!(deserialized.review.status, ReviewStatus::Pending);
}

#[test]
fn test_prompt_deterministic_id() {
    let p1 = Prompt::new("do thing".to_string(), "/project".to_string());
    let p2 = Prompt::new("do thing".to_string(), "/project".to_string());
    // Prompts get random UUIDs (not deterministic like runs) since same text can be different prompts
    assert_ne!(p1.id, p2.id);
}

#[test]
fn test_task_round_trip_serde() {
    let task = Task {
        id: Uuid::new_v4(),
        prompt_id: Uuid::new_v4(),
        name: "add auth middleware".to_string(),
        status: TaskStatus::Completed,
        started_at: Some(Utc::now()),
        completed_at: Some(Utc::now()),
        snapshot_ids: vec!["abc123".to_string()],
    };
    let json = serde_json::to_string_pretty(&task).expect("serialize");
    let deserialized: Task = serde_json::from_str(&json).expect("deserialize");
    assert_eq!(deserialized.name, "add auth middleware");
    assert_eq!(deserialized.status, TaskStatus::Completed);
    assert_eq!(deserialized.snapshot_ids.len(), 1);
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
        let deserialized: TaskStatus = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(deserialized, s);
    }
}

#[test]
fn test_prompt_type_serde() {
    let types = vec![
        PromptType::Interactive,
        PromptType::RalphLoop { iteration_count: 5 },
        PromptType::AgentTeam,
    ];
    for pt in types {
        let json = serde_json::to_string(&pt).expect("serialize");
        let _deserialized: PromptType = serde_json::from_str(&json).expect("deserialize");
    }
}
```

**Step 2: Run tests to verify they fail**

Run: `cargo test --package chronicle-schema`
Expected: FAIL — `Prompt`, `Task`, `TaskStatus`, `PromptType` not defined

**Step 3: Implement Prompt, Task, TaskStatus, PromptType types**

Add these types to `crates/chronicle-schema/src/lib.rs` (above the Session section):

```rust
// ═══════════════════════════════════════════════════════════
// PROMPT — the unit of review (replaces Run)
// ═══════════════════════════════════════════════════════════

/// A Prompt is a user input that initiated agent work. The primary unit of review.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Prompt {
    pub id: Uuid,
    pub schema_version: String,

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

/// A reference to a git commit created by `chronicle commit`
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
    /// jj change_ids associated with this task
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
```

Also add `prompt_id: Option<Uuid>` field to `Session` struct (after `run_id`):

```rust
    pub prompt_id: Option<Uuid>,
```

And initialize it to `None` in `Session::new()`.

Add `task_id: Option<String>` field to `JjChange`:

```rust
    pub task_id: Option<String>,
```

**Step 4: Run tests to verify they pass**

Run: `cargo test --package chronicle-schema`
Expected: PASS

**Step 5: Commit**

```bash
jj describe -m "feat: add Prompt, Task, PromptType schema types for v2 prompt-centric model"
```

---

## Phase 2: Task Extraction from Conversations

### Task 2: Add task extraction logic to chronicle-reader

**Files:**
- Create: `crates/chronicle-reader/src/tasks.rs`
- Modify: `crates/chronicle-reader/src/lib.rs` (add `pub mod tasks;` and re-export)

**Step 1: Write failing tests for task extraction**

Create `crates/chronicle-reader/src/tasks.rs` with tests first:

```rust
//! Task extraction: parse agent conversation to identify task boundaries.
//!
//! Signal priority (strongest to weakest):
//! 1. TodoWrite/TaskCreate tool calls
//! 2. Numbered plans in assistant messages
//! 3. Transition phrases ("Now working on...", "Moving to...")
//! 4. Tool activity gaps (weakest, fallback)

use chrono::{DateTime, Utc};
use uuid::Uuid;

use chronicle_schema::{ConversationMessage, MessageRole, Task, TaskStatus, ToolCall};

/// Extract tasks from a conversation.
pub fn extract_tasks(conversation: &[ConversationMessage], prompt_id: Uuid) -> Vec<Task> {
    let mut tasks = Vec::new();

    // Priority 1: TodoWrite/TaskCreate tool calls
    tasks = extract_from_todo_tools(conversation, prompt_id);
    if !tasks.is_empty() {
        return tasks;
    }

    // Priority 2: Numbered plans
    tasks = extract_from_numbered_plans(conversation, prompt_id);
    if !tasks.is_empty() {
        return tasks;
    }

    // Priority 3: Transition phrases
    tasks = extract_from_transitions(conversation, prompt_id);

    tasks
}

fn extract_from_todo_tools(conversation: &[ConversationMessage], prompt_id: Uuid) -> Vec<Task> {
    let mut tasks = Vec::new();

    for msg in conversation {
        if msg.role != MessageRole::Assistant {
            continue;
        }
        for tc in &msg.tool_calls {
            if tc.tool_name == "TodoWrite" || tc.tool_name == "TaskCreate" {
                if let Some(todos) = parse_todo_write_input(&tc.input) {
                    for (name, status) in todos {
                        tasks.push(Task {
                            id: Uuid::new_v4(),
                            prompt_id,
                            name,
                            status,
                            started_at: Some(msg.timestamp),
                            completed_at: None,
                            snapshot_ids: vec![],
                        });
                    }
                }
            }
        }
    }

    tasks
}

fn parse_todo_write_input(input: &serde_json::Value) -> Option<Vec<(String, TaskStatus)>> {
    // TodoWrite has a "todos" array with objects like:
    // { "id": "1", "content": "task name", "status": "in_progress" | "completed" | "pending" }
    let todos = input.get("todos")?.as_array()?;
    let mut result = Vec::new();
    for todo in todos {
        let content = todo.get("content")?.as_str()?.to_string();
        let status = match todo.get("status").and_then(|s| s.as_str()) {
            Some("completed") => TaskStatus::Completed,
            Some("in_progress") => TaskStatus::InProgress,
            Some("pending") => TaskStatus::Pending,
            _ => TaskStatus::Unknown,
        };
        result.push((content, status));
    }
    Some(result)
}

fn extract_from_numbered_plans(conversation: &[ConversationMessage], prompt_id: Uuid) -> Vec<Task> {
    let mut tasks = Vec::new();

    for msg in conversation {
        if msg.role != MessageRole::Assistant {
            continue;
        }

        // Look for numbered lists: "1. Do X\n2. Do Y\n3. Do Z"
        let plan_items = parse_numbered_list(&msg.text);
        if plan_items.len() >= 2 {
            for name in plan_items {
                tasks.push(Task {
                    id: Uuid::new_v4(),
                    prompt_id,
                    name,
                    status: TaskStatus::Unknown,
                    started_at: Some(msg.timestamp),
                    completed_at: None,
                    snapshot_ids: vec![],
                });
            }
            break; // Use first plan found
        }
    }

    tasks
}

fn parse_numbered_list(text: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut expected_num = 1u32;

    for line in text.lines() {
        let trimmed = line.trim();
        // Match patterns like "1. ", "2. ", "1) ", etc.
        let prefix = format!("{}.", expected_num);
        let prefix_paren = format!("{})", expected_num);

        if trimmed.starts_with(&prefix) || trimmed.starts_with(&prefix_paren) {
            let rest = if trimmed.starts_with(&prefix) {
                trimmed[prefix.len()..].trim()
            } else {
                trimmed[prefix_paren.len()..].trim()
            };

            // Strip markdown bold markers
            let clean = rest.trim_start_matches("**").trim_end_matches("**").trim();
            if !clean.is_empty() {
                items.push(clean.to_string());
                expected_num += 1;
            }
        } else if expected_num > 2 {
            // We found a list but hit a non-matching line — stop
            break;
        }
    }

    items
}

fn extract_from_transitions(conversation: &[ConversationMessage], prompt_id: Uuid) -> Vec<Task> {
    let transition_patterns = [
        "now working on",
        "moving to",
        "next, i'll",
        "next i'll",
        "let me now",
        "starting with",
        "now i'll",
        "now let me",
    ];

    let mut tasks = Vec::new();

    for msg in conversation {
        if msg.role != MessageRole::Assistant {
            continue;
        }

        let lower = msg.text.to_lowercase();
        for pattern in &transition_patterns {
            if let Some(pos) = lower.find(pattern) {
                let after = &msg.text[pos + pattern.len()..];
                // Take until end of line or sentence
                let name: String = after
                    .chars()
                    .take_while(|c| *c != '\n' && *c != '.')
                    .collect();
                let name = name.trim().to_string();
                if name.len() > 3 && name.len() < 200 {
                    tasks.push(Task {
                        id: Uuid::new_v4(),
                        prompt_id,
                        name,
                        status: TaskStatus::Unknown,
                        started_at: Some(msg.timestamp),
                        completed_at: None,
                        snapshot_ids: vec![],
                    });
                }
                break; // One task per message
            }
        }
    }

    tasks
}

/// Correlate jj snapshots to tasks by timestamp.
/// A snapshot belongs to whichever task was most recently started before the snapshot time.
pub fn correlate_snapshots_to_tasks(
    tasks: &mut [Task],
    snapshots: &[(String, DateTime<Utc>)], // (change_id, timestamp)
) {
    if tasks.is_empty() {
        return;
    }

    // Sort tasks by started_at
    let mut task_starts: Vec<(usize, DateTime<Utc>)> = tasks
        .iter()
        .enumerate()
        .filter_map(|(i, t)| t.started_at.map(|ts| (i, ts)))
        .collect();
    task_starts.sort_by_key(|(_, ts)| *ts);

    for (change_id, snap_time) in snapshots {
        // Find the last task that started before this snapshot
        let task_idx = task_starts
            .iter()
            .rev()
            .find(|(_, ts)| ts <= snap_time)
            .map(|(i, _)| *i);

        if let Some(idx) = task_idx {
            tasks[idx].snapshot_ids.push(change_id.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    fn make_user_msg(text: &str, ts: DateTime<Utc>) -> ConversationMessage {
        ConversationMessage {
            index: 0,
            source_uuid: Uuid::new_v4().to_string(),
            role: MessageRole::User,
            timestamp: ts,
            text: text.to_string(),
            tool_calls: vec![],
            is_compact_summary: false,
        }
    }

    fn make_assistant_msg(text: &str, ts: DateTime<Utc>) -> ConversationMessage {
        ConversationMessage {
            index: 1,
            source_uuid: Uuid::new_v4().to_string(),
            role: MessageRole::Assistant,
            timestamp: ts,
            text: text.to_string(),
            tool_calls: vec![],
            is_compact_summary: false,
        }
    }

    fn make_assistant_msg_with_todo(ts: DateTime<Utc>, todos_json: serde_json::Value) -> ConversationMessage {
        ConversationMessage {
            index: 1,
            source_uuid: Uuid::new_v4().to_string(),
            role: MessageRole::Assistant,
            timestamp: ts,
            text: String::new(),
            tool_calls: vec![ToolCall {
                tool_name: "TodoWrite".to_string(),
                input: todos_json,
                result: None,
                duration_ms: None,
            }],
            is_compact_summary: false,
        }
    }

    #[test]
    fn test_extract_from_todo_tools() {
        let now = Utc::now();
        let prompt_id = Uuid::new_v4();

        let conversation = vec![
            make_user_msg("implement auth", now),
            make_assistant_msg_with_todo(now + Duration::seconds(1), serde_json::json!({
                "todos": [
                    {"id": "1", "content": "add auth middleware", "status": "completed"},
                    {"id": "2", "content": "create user model", "status": "in_progress"},
                    {"id": "3", "content": "add login endpoints", "status": "pending"},
                ]
            })),
        ];

        let tasks = extract_tasks(&conversation, prompt_id);
        assert_eq!(tasks.len(), 3);
        assert_eq!(tasks[0].name, "add auth middleware");
        assert_eq!(tasks[0].status, TaskStatus::Completed);
        assert_eq!(tasks[1].name, "create user model");
        assert_eq!(tasks[1].status, TaskStatus::InProgress);
        assert_eq!(tasks[2].name, "add login endpoints");
        assert_eq!(tasks[2].status, TaskStatus::Pending);
    }

    #[test]
    fn test_extract_from_numbered_plan() {
        let now = Utc::now();
        let prompt_id = Uuid::new_v4();

        let conversation = vec![
            make_user_msg("implement auth", now),
            make_assistant_msg(
                "I'll break this into steps:\n\n1. Add auth middleware\n2. Create user model\n3. Add login endpoints\n4. Write tests",
                now + Duration::seconds(1),
            ),
        ];

        let tasks = extract_tasks(&conversation, prompt_id);
        assert_eq!(tasks.len(), 4);
        assert_eq!(tasks[0].name, "Add auth middleware");
        assert_eq!(tasks[3].name, "Write tests");
    }

    #[test]
    fn test_extract_from_transitions() {
        let now = Utc::now();
        let prompt_id = Uuid::new_v4();

        let conversation = vec![
            make_user_msg("implement auth", now),
            make_assistant_msg("Starting with the auth middleware", now + Duration::seconds(1)),
            make_assistant_msg("Now working on the user model", now + Duration::minutes(2)),
            make_assistant_msg("Moving to the login endpoints", now + Duration::minutes(4)),
        ];

        let tasks = extract_tasks(&conversation, prompt_id);
        assert_eq!(tasks.len(), 3);
        assert_eq!(tasks[0].name, "the auth middleware");
        assert_eq!(tasks[1].name, "the user model");
        assert_eq!(tasks[2].name, "the login endpoints");
    }

    #[test]
    fn test_correlate_snapshots_to_tasks() {
        let now = Utc::now();
        let prompt_id = Uuid::new_v4();

        let mut tasks = vec![
            Task {
                id: Uuid::new_v4(),
                prompt_id,
                name: "task 1".to_string(),
                status: TaskStatus::InProgress,
                started_at: Some(now),
                completed_at: None,
                snapshot_ids: vec![],
            },
            Task {
                id: Uuid::new_v4(),
                prompt_id,
                name: "task 2".to_string(),
                status: TaskStatus::InProgress,
                started_at: Some(now + Duration::minutes(5)),
                completed_at: None,
                snapshot_ids: vec![],
            },
        ];

        let snapshots = vec![
            ("snap1".to_string(), now + Duration::minutes(2)),
            ("snap2".to_string(), now + Duration::minutes(3)),
            ("snap3".to_string(), now + Duration::minutes(7)),
        ];

        correlate_snapshots_to_tasks(&mut tasks, &snapshots);

        assert_eq!(tasks[0].snapshot_ids, vec!["snap1", "snap2"]);
        assert_eq!(tasks[1].snapshot_ids, vec!["snap3"]);
    }

    #[test]
    fn test_parse_numbered_list_basic() {
        let text = "Here's my plan:\n1. First thing\n2. Second thing\n3. Third thing\n\nLet me start.";
        let items = parse_numbered_list(text);
        assert_eq!(items, vec!["First thing", "Second thing", "Third thing"]);
    }

    #[test]
    fn test_parse_numbered_list_with_bold() {
        let text = "1. **Add middleware**\n2. **Create model**";
        let items = parse_numbered_list(text);
        assert_eq!(items, vec!["Add middleware", "Create model"]);
    }

    #[test]
    fn test_empty_conversation_returns_no_tasks() {
        let tasks = extract_tasks(&[], Uuid::new_v4());
        assert!(tasks.is_empty());
    }

    #[test]
    fn test_todo_takes_priority_over_numbered_list() {
        let now = Utc::now();
        let prompt_id = Uuid::new_v4();

        let conversation = vec![
            make_user_msg("implement auth", now),
            make_assistant_msg(
                "1. First approach\n2. Second approach",
                now + Duration::seconds(1),
            ),
            make_assistant_msg_with_todo(now + Duration::seconds(2), serde_json::json!({
                "todos": [
                    {"id": "1", "content": "real task from todo", "status": "pending"},
                ]
            })),
        ];

        let tasks = extract_tasks(&conversation, prompt_id);
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].name, "real task from todo");
    }
}
```

**Step 2: Add module declaration**

In `crates/chronicle-reader/src/lib.rs`, add:

```rust
pub mod tasks;
```

And add re-exports:

```rust
pub use tasks::{extract_tasks, correlate_snapshots_to_tasks};
```

**Step 3: Run tests to verify they pass**

Run: `cargo test --package chronicle-reader -- tasks`
Expected: PASS

**Step 4: Commit**

```bash
jj describe -m "feat: add task extraction from conversations (TodoWrite, numbered plans, transitions)"
```

---

### Task 3: Add Prompt grouping logic (replaces run grouping)

**Files:**
- Create: `crates/chronicle-reader/src/prompts.rs`
- Modify: `crates/chronicle-reader/src/lib.rs`

**Step 1: Write failing tests**

Create `crates/chronicle-reader/src/prompts.rs`. This module groups Sessions into Prompts (replacing the Run grouping in `runs.rs`). The key difference: a Prompt is identified by the first user message, and tasks are extracted from the conversation.

```rust
//! Prompt grouping: group parsed Sessions into Prompts.
//!
//! A Prompt is created from the first user message in a session.
//! Ralph loops: consecutive sessions with same first user message, gap < 10 min.
//! Agent Teams: sessions sharing a lead_session_id.
//! Interactive: fallback, one session per prompt.

use std::collections::HashMap;
use chrono::Duration;
use uuid::Uuid;

use chronicle_schema::{
    AggregateFileChange, ChangeType, MessageRole, Prompt, PromptOutcome, PromptStats,
    PromptType, Session, SessionOutcome, Task,
};

use crate::tasks::{extract_tasks, correlate_snapshots_to_tasks};

/// Group sessions into Prompts (the v2 replacement for Runs).
pub fn group_sessions_into_prompts(sessions: &mut [Session], project_path: &str) -> Vec<Prompt> {
    let mut prompts = Vec::new();
    let mut grouped_ids: std::collections::HashSet<Uuid> = std::collections::HashSet::new();

    // Phase 1: Ralph loop detection
    let ralph_prompts = detect_ralph_prompts(sessions);
    for p in ralph_prompts {
        for &sid in &p.session_ids {
            grouped_ids.insert(sid);
        }
        prompts.push(p);
    }

    // Phase 2: Agent Team detection
    let team_prompts = detect_team_prompts(sessions, &grouped_ids);
    for p in team_prompts {
        for &sid in &p.session_ids {
            grouped_ids.insert(sid);
        }
        prompts.push(p);
    }

    // Phase 3: Interactive fallback
    for session in sessions.iter() {
        if grouped_ids.contains(&session.id) {
            continue;
        }
        let prompt = create_interactive_prompt(session, project_path);
        prompts.push(prompt);
    }

    // Assign prompt_id back to sessions
    for prompt in &prompts {
        for session in sessions.iter_mut() {
            if prompt.session_ids.contains(&session.id) {
                session.prompt_id = Some(prompt.id);
            }
        }
    }

    prompts
}

fn get_first_user_text(session: &Session) -> String {
    session
        .conversation
        .iter()
        .find(|m| m.role == MessageRole::User && !m.is_compact_summary)
        .map(|m| m.text.clone())
        .unwrap_or_default()
}

fn detect_ralph_prompts(sessions: &mut [Session]) -> Vec<Prompt> {
    let mut ralph_sessions: Vec<usize> = sessions
        .iter()
        .enumerate()
        .filter(|(_, s)| s.is_ralph_iteration)
        .map(|(i, _)| i)
        .collect();

    if ralph_sessions.is_empty() {
        return Vec::new();
    }

    ralph_sessions.sort_by_key(|&i| sessions[i].started_at);

    let mut prompts = Vec::new();
    let mut current_group: Vec<usize> = vec![ralph_sessions[0]];

    for &idx in &ralph_sessions[1..] {
        let prev_idx = *current_group.last().unwrap();
        let prev = &sessions[prev_idx];
        let curr = &sessions[idx];

        let gap = curr.started_at.signed_duration_since(prev.ended_at);
        let same_prompt = get_first_user_text(prev) == get_first_user_text(curr);

        if gap < Duration::minutes(10) && same_prompt {
            current_group.push(idx);
        } else {
            prompts.push(finalize_ralph_prompt(&current_group, sessions));
            current_group = vec![idx];
        }
    }

    if !current_group.is_empty() {
        prompts.push(finalize_ralph_prompt(&current_group, sessions));
    }

    prompts
}

fn finalize_ralph_prompt(group_indices: &[usize], sessions: &mut [Session]) -> Prompt {
    let project_path = sessions[group_indices[0]].project_path.clone();
    let user_msg = get_first_user_text(&sessions[group_indices[0]]);

    let mut prompt = Prompt::new(user_msg, project_path);
    prompt.prompt_type = PromptType::RalphLoop {
        iteration_count: group_indices.len() as u32,
    };

    for (i, &idx) in group_indices.iter().enumerate() {
        sessions[idx].ralph_iteration_index = Some(i as u32);
    }

    let session_ids: Vec<Uuid> = group_indices.iter().map(|&i| sessions[i].id).collect();
    let session_refs: Vec<&Session> = group_indices.iter().map(|&i| &sessions[i]).collect();
    populate_prompt(&mut prompt, &session_ids, &session_refs);
    prompt
}

fn detect_team_prompts(
    sessions: &[Session],
    already_grouped: &std::collections::HashSet<Uuid>,
) -> Vec<Prompt> {
    let mut lead_groups: HashMap<Uuid, Vec<usize>> = HashMap::new();

    for (i, session) in sessions.iter().enumerate() {
        if already_grouped.contains(&session.id) {
            continue;
        }
        if let Some(ref team) = session.team {
            let lead_id = if team.role == chronicle_schema::TeamRole::Lead {
                session.id
            } else {
                team.lead_session_id
            };
            lead_groups.entry(lead_id).or_default().push(i);
        }
    }

    let mut prompts = Vec::new();
    for (_lead_id, indices) in lead_groups {
        let project_path = sessions[indices[0]].project_path.clone();
        let user_msg = get_first_user_text(&sessions[indices[0]]);
        let mut prompt = Prompt::new(user_msg, project_path);
        prompt.prompt_type = PromptType::AgentTeam;

        let session_ids: Vec<Uuid> = indices.iter().map(|&i| sessions[i].id).collect();
        let session_refs: Vec<&Session> = indices.iter().map(|&i| &sessions[i]).collect();
        populate_prompt(&mut prompt, &session_ids, &session_refs);
        prompts.push(prompt);
    }

    prompts
}

fn create_interactive_prompt(session: &Session, _project_path: &str) -> Prompt {
    let user_msg = get_first_user_text(session);
    let mut prompt = Prompt::new(user_msg, session.project_path.clone());
    populate_prompt(&mut prompt, &[session.id], &[session]);
    prompt
}

fn populate_prompt(prompt: &mut Prompt, session_ids: &[Uuid], sessions: &[&Session]) {
    prompt.session_ids = session_ids.to_vec();

    if let Some(first) = sessions.first() {
        prompt.started_at = first.started_at;
        prompt.repo_root = first.repo_root.clone();
        prompt.branch = first.branch.clone();
    }
    if let Some(last) = sessions.last() {
        prompt.ended_at = last.ended_at;
    }

    for s in sessions {
        if s.started_at < prompt.started_at {
            prompt.started_at = s.started_at;
        }
        if s.ended_at > prompt.ended_at {
            prompt.ended_at = s.ended_at;
        }
    }

    let duration = prompt.ended_at.signed_duration_since(prompt.started_at);
    prompt.duration_seconds = duration.num_seconds().unsigned_abs();

    // Extract tasks from the first session's conversation
    // (for Ralph loops, all sessions have the same prompt)
    if let Some(first) = sessions.first() {
        let mut tasks = extract_tasks(&first.conversation, prompt.id);

        // Collect all jj snapshots with timestamps
        let snapshots: Vec<(String, chrono::DateTime<chrono::Utc>)> = sessions
            .iter()
            .flat_map(|s| {
                s.jj_changes
                    .iter()
                    .map(|c| (c.change_id.clone(), c.timestamp))
            })
            .collect();

        correlate_snapshots_to_tasks(&mut tasks, &snapshots);

        // Collect all jj snapshots
        prompt.jj_snapshots = sessions
            .iter()
            .flat_map(|s| s.jj_changes.iter().cloned())
            .collect();

        prompt.tasks = tasks;
    }

    // Stats
    prompt.stats = compute_prompt_stats(sessions, &prompt.tasks);
    prompt.outcome = compute_prompt_outcome(sessions);
    prompt.files_changed = compute_aggregate_files(sessions);
    prompt.unexplained_files = prompt
        .files_changed
        .iter()
        .filter(|f| f.discussed_in_conversation == Some(false))
        .map(|f| f.path.clone())
        .collect();
}

fn compute_prompt_stats(sessions: &[&Session], tasks: &[Task]) -> PromptStats {
    let mut stats = PromptStats {
        session_count: sessions.len() as u32,
        task_count: tasks.len() as u32,
        tasks_completed: tasks
            .iter()
            .filter(|t| t.status == chronicle_schema::TaskStatus::Completed)
            .count() as u32,
        tasks_failed: tasks
            .iter()
            .filter(|t| t.status == chronicle_schema::TaskStatus::Failed)
            .count() as u32,
        ..Default::default()
    };

    for s in sessions {
        stats.total_files_changed += s.files_changed.len() as u32;
        stats.total_lines_added += s.files_changed.iter().map(|f| f.lines_added).sum::<u32>();
        stats.total_lines_removed += s.files_changed.iter().map(|f| f.lines_removed).sum::<u32>();
        stats.total_jj_snapshots += s.jj_changes.len() as u32;
        stats.total_commands += s.commands.len() as u32;

        if let Some(ref tokens) = s.token_usage {
            stats.total_tokens_in += tokens.input_tokens;
            stats.total_tokens_out += tokens.output_tokens;
        }
    }

    stats
}

fn compute_prompt_outcome(sessions: &[&Session]) -> PromptOutcome {
    let passed = sessions
        .iter()
        .filter(|s| s.outcome == SessionOutcome::Success)
        .count() as u32;
    let failed = sessions
        .iter()
        .filter(|s| {
            matches!(
                s.outcome,
                SessionOutcome::TestFailure | SessionOutcome::BuildFailure
            )
        })
        .count() as u32;

    if passed > 0 && failed == 0 {
        PromptOutcome::AllPassed
    } else if passed > 0 && failed > 0 {
        PromptOutcome::PartialFailure { passed, failed }
    } else if failed > 0 {
        PromptOutcome::AllFailed
    } else {
        PromptOutcome::Unknown
    }
}

fn compute_aggregate_files(sessions: &[&Session]) -> Vec<AggregateFileChange> {
    let mut map: HashMap<String, AggregateFileChange> = HashMap::new();

    for session in sessions {
        for fc in &session.files_changed {
            let entry = map
                .entry(fc.path.clone())
                .or_insert_with(|| AggregateFileChange {
                    path: fc.path.clone(),
                    change_type: fc.change_type.clone(),
                    touch_count: 0,
                    session_ids: Vec::new(),
                    total_lines_added: 0,
                    total_lines_removed: 0,
                    discussed_in_conversation: None,
                });

            entry.touch_count += 1;
            entry.session_ids.push(session.id);
            entry.total_lines_added += fc.lines_added;
            entry.total_lines_removed += fc.lines_removed;

            if fc.change_type == ChangeType::Created {
                entry.change_type = ChangeType::Created;
            }
            if fc.discussed_in_conversation == Some(true) {
                entry.discussed_in_conversation = Some(true);
            } else if entry.discussed_in_conversation.is_none() {
                entry.discussed_in_conversation = fc.discussed_in_conversation;
            }
        }
    }

    map.into_values().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, Utc};
    use chronicle_schema::{ConversationMessage, FileChange};

    fn make_session_with_prompt(prompt_text: &str, started_at: chrono::DateTime<Utc>) -> Session {
        let mut s = Session::new(Uuid::new_v4().to_string(), "/project".to_string());
        s.id = Uuid::new_v4();
        s.started_at = started_at;
        s.ended_at = started_at + Duration::minutes(5);
        s.duration_seconds = 300;
        s.outcome = SessionOutcome::Success;
        s.conversation.push(ConversationMessage {
            index: 0,
            source_uuid: "u1".to_string(),
            role: MessageRole::User,
            timestamp: started_at,
            text: prompt_text.to_string(),
            tool_calls: vec![],
            is_compact_summary: false,
        });
        s
    }

    #[test]
    fn test_interactive_prompt_creation() {
        let now = Utc::now();
        let mut sessions = vec![make_session_with_prompt("implement auth", now)];
        let prompts = group_sessions_into_prompts(&mut sessions, "/project");

        assert_eq!(prompts.len(), 1);
        assert_eq!(prompts[0].user_message, "implement auth");
        assert!(matches!(prompts[0].prompt_type, PromptType::Interactive));
        assert_eq!(prompts[0].session_ids.len(), 1);
    }

    #[test]
    fn test_ralph_prompt_grouping() {
        let now = Utc::now();
        let prompt = "fix all warnings";

        let mut sessions: Vec<Session> = (0..5)
            .map(|i| {
                let mut s = make_session_with_prompt(prompt, now + Duration::minutes(i * 5));
                s.is_ralph_iteration = true;
                s
            })
            .collect();

        let prompts = group_sessions_into_prompts(&mut sessions, "/project");

        let ralph: Vec<&Prompt> = prompts
            .iter()
            .filter(|p| matches!(p.prompt_type, PromptType::RalphLoop { .. }))
            .collect();
        assert_eq!(ralph.len(), 1);
        assert_eq!(ralph[0].session_ids.len(), 5);
        assert_eq!(ralph[0].user_message, prompt);

        if let PromptType::RalphLoop { iteration_count } = ralph[0].prompt_type {
            assert_eq!(iteration_count, 5);
        } else {
            panic!("expected RalphLoop");
        }
    }

    #[test]
    fn test_prompt_id_assigned_to_sessions() {
        let now = Utc::now();
        let mut sessions = vec![make_session_with_prompt("do thing", now)];
        let prompts = group_sessions_into_prompts(&mut sessions, "/project");

        assert_eq!(sessions[0].prompt_id, Some(prompts[0].id));
    }
}
```

**Step 2: Add module and re-exports**

In `crates/chronicle-reader/src/lib.rs`, add:

```rust
pub mod prompts;
pub use prompts::group_sessions_into_prompts;
```

**Step 3: Run tests**

Run: `cargo test --package chronicle-reader -- prompts`
Expected: PASS

**Step 4: Commit**

```bash
jj describe -m "feat: add prompt grouping (Ralph, AgentTeam, Interactive) replacing run grouping"
```

---

## Phase 3: Storage Updates

### Task 4: Add Prompt storage and SQLite tables

**Files:**
- Modify: `crates/chronicle-storage/src/index.rs` — add `prompts` and `tasks` tables
- Modify: `crates/chronicle-storage/src/store.rs` — add `save_prompt`, `get_prompt`, etc.
- Modify: `crates/chronicle-storage/src/filter.rs` — add `PromptFilter`
- Modify: `crates/chronicle-storage/src/layout.rs` — add `prompt_path` methods
- Modify: `crates/chronicle-storage/src/lib.rs` — add re-exports

**Step 1: Write failing test for prompt storage**

Add to `crates/chronicle-storage/src/lib.rs` tests:

```rust
#[test]
fn test_save_and_get_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let store = LocalStore::open(dir.path()).unwrap();

    let prompt = chronicle_schema::Prompt::new(
        "implement auth".to_string(),
        "/home/user/project".to_string(),
    );
    store.save_prompt(&prompt).unwrap();

    let retrieved = store.get_prompt(prompt.id).unwrap().unwrap();
    assert_eq!(retrieved.id, prompt.id);
    assert_eq!(retrieved.user_message, "implement auth");
}

#[test]
fn test_list_prompts_by_project() {
    let dir = tempfile::tempdir().unwrap();
    let store = LocalStore::open(dir.path()).unwrap();

    let p1 = chronicle_schema::Prompt::new("task 1".to_string(), "/project/a".to_string());
    let p2 = chronicle_schema::Prompt::new("task 2".to_string(), "/project/a".to_string());
    let p3 = chronicle_schema::Prompt::new("task 3".to_string(), "/project/b".to_string());
    store.save_prompt(&p1).unwrap();
    store.save_prompt(&p2).unwrap();
    store.save_prompt(&p3).unwrap();

    let filter = PromptFilter {
        project_path: Some("/project/a".to_string()),
        ..Default::default()
    };
    let results = store.list_prompts(filter).unwrap();
    assert_eq!(results.len(), 2);
}
```

**Step 2: Run tests to verify they fail**

Run: `cargo test --package chronicle-storage`
Expected: FAIL — `save_prompt`, `get_prompt`, `list_prompts`, `PromptFilter` not defined

**Step 3: Implement storage changes**

This involves:

1. **`layout.rs`** — Add `prompt_path()` and `prompt_tmp_path()` methods following the same pattern as `session_path()` and `run_path()`. Prompts stored at `{root}/prompts/{project_hash}/{prompt_id}.json`.

2. **`filter.rs`** — Add `PromptFilter` struct:
```rust
#[derive(Debug, Default)]
pub struct PromptFilter {
    pub project_path: Option<String>,
    pub prompt_type: Option<String>,
    pub review_status: Option<chronicle_schema::ReviewStatus>,
    pub outcome: Option<String>,
    pub sort_by: Option<PromptSortField>,
    pub sort_order: Option<SortOrder>,
    pub limit: Option<u32>,
}

#[derive(Debug)]
pub enum PromptSortField {
    StartedAt,
    TaskCount,
    FilesChanged,
    Duration,
}
```

With `to_sql()` method matching the pattern of `RunFilter::to_sql()`.

3. **`index.rs`** — Add `prompts` and `tasks` tables to `init_schema()`:
```sql
CREATE TABLE IF NOT EXISTS prompts (
    id TEXT PRIMARY KEY,
    prompt_type TEXT NOT NULL,
    user_message TEXT NOT NULL,
    project_path TEXT NOT NULL,
    project_hash TEXT NOT NULL,
    started_at TEXT NOT NULL,
    ended_at TEXT NOT NULL,
    duration_seconds INTEGER NOT NULL,
    session_count INTEGER NOT NULL,
    task_count INTEGER NOT NULL,
    tasks_completed INTEGER NOT NULL DEFAULT 0,
    tasks_failed INTEGER NOT NULL DEFAULT 0,
    total_files_changed INTEGER NOT NULL,
    outcome TEXT NOT NULL DEFAULT 'unknown',
    unexplained_count INTEGER NOT NULL DEFAULT 0,
    review_status TEXT NOT NULL DEFAULT 'pending',
    has_git_commit INTEGER NOT NULL DEFAULT 0,
    size_bytes INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS tasks (
    id TEXT PRIMARY KEY,
    prompt_id TEXT NOT NULL,
    name TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'unknown',
    started_at TEXT,
    completed_at TEXT,
    snapshot_count INTEGER NOT NULL DEFAULT 0,
    FOREIGN KEY (prompt_id) REFERENCES prompts(id)
);

CREATE INDEX IF NOT EXISTS idx_prompts_project ON prompts(project_path);
CREATE INDEX IF NOT EXISTS idx_prompts_started ON prompts(started_at);
CREATE INDEX IF NOT EXISTS idx_prompts_review ON prompts(review_status);
CREATE INDEX IF NOT EXISTS idx_tasks_prompt ON tasks(prompt_id);
```

Add `PromptIndexEntry` struct, `upsert_prompt()`, `list_prompts()`, `get_prompt_entry()`, `delete_prompt()` methods following the same patterns as the Run index methods.

4. **`store.rs`** — Add `save_prompt()`, `get_prompt()`, `list_prompts()`, `get_prompt_sessions()` methods. Follow the same atomic-write pattern as `save_run()`:
   - Write JSON to tmp file
   - Rename to final path
   - Upsert index entry
   Also add review batch operations for prompts: `approve_prompt()`, `skip_prompt()`, etc.

5. **`lib.rs`** — Add re-exports for `PromptFilter`, `PromptSortField`, `PromptIndexEntry`.

**Step 4: Run tests**

Run: `cargo test --package chronicle-storage`
Expected: PASS

**Step 5: Commit**

```bash
jj describe -m "feat: add prompt storage, SQLite index, and filter support"
```

---

## Phase 4: Git Integration

### Task 5: Add git log reading to chronicle-reader

**Files:**
- Create: `crates/chronicle-reader/src/git.rs`
- Modify: `crates/chronicle-reader/src/lib.rs`

**Step 1: Write tests and implement git reader**

Create `crates/chronicle-reader/src/git.rs`:

```rust
//! Git integration: read git log, parse Chronicle trailers, correlate to conversations.

use std::process::Command;
use chrono::{DateTime, Utc};
use chronicle_schema::GitCommitRef;

pub fn is_git_available(repo_path: &str) -> bool {
    Command::new("git")
        .args(["rev-parse", "--git-dir"])
        .current_dir(repo_path)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Parse Chronicle trailers from a git commit message.
/// Returns (prompt_id, session_id) if found.
pub fn parse_chronicle_trailers(message: &str) -> (Option<String>, Option<String>) {
    let mut prompt_id = None;
    let mut session_id = None;

    for line in message.lines() {
        let trimmed = line.trim();
        if let Some(value) = trimmed.strip_prefix("Chronicle-Prompt:") {
            prompt_id = Some(value.trim().to_string());
        } else if let Some(value) = trimmed.strip_prefix("Chronicle-Session:") {
            session_id = Some(value.trim().to_string());
        }
    }

    (prompt_id, session_id)
}

/// Build a structured commit message for chronicle commit.
pub fn build_commit_message(
    summary: &str,
    tasks: &[(String, bool)], // (name, completed)
    prompt_id: &str,
    session_id: &str,
) -> String {
    let mut msg = summary.to_string();
    msg.push_str("\n\nTasks:\n");
    for (name, completed) in tasks {
        let check = if *completed { "x" } else { " " };
        msg.push_str(&format!("- [{}] {}\n", check, name));
    }
    msg.push_str(&format!("\nChronicle-Prompt: {}", prompt_id));
    msg.push_str(&format!("\nChronicle-Session: {}", session_id));
    msg
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_chronicle_trailers() {
        let msg = "feat: implement auth\n\nTasks:\n- [x] add middleware\n\nChronicle-Prompt: abc123\nChronicle-Session: def456";
        let (prompt_id, session_id) = parse_chronicle_trailers(msg);
        assert_eq!(prompt_id.as_deref(), Some("abc123"));
        assert_eq!(session_id.as_deref(), Some("def456"));
    }

    #[test]
    fn test_parse_no_trailers() {
        let msg = "fix: some bug\n\nJust a regular commit.";
        let (prompt_id, session_id) = parse_chronicle_trailers(msg);
        assert!(prompt_id.is_none());
        assert!(session_id.is_none());
    }

    #[test]
    fn test_build_commit_message() {
        let msg = build_commit_message(
            "feat: implement auth",
            &[
                ("add middleware".to_string(), true),
                ("write tests".to_string(), false),
            ],
            "abc123",
            "def456",
        );
        assert!(msg.contains("feat: implement auth"));
        assert!(msg.contains("- [x] add middleware"));
        assert!(msg.contains("- [ ] write tests"));
        assert!(msg.contains("Chronicle-Prompt: abc123"));
        assert!(msg.contains("Chronicle-Session: def456"));
    }
}
```

**Step 2: Add module**

In `crates/chronicle-reader/src/lib.rs`:
```rust
pub mod git;
pub use git::{is_git_available, parse_chronicle_trailers, build_commit_message};
```

**Step 3: Run tests**

Run: `cargo test --package chronicle-reader -- git`
Expected: PASS

**Step 4: Commit**

```bash
jj describe -m "feat: add git integration (trailer parsing, commit message builder)"
```

---

### Task 6: Add `chronicle commit` CLI command

**Files:**
- Modify: `crates/chronicle-cli/src/main.rs` — add Commit subcommand
- Create: `crates/chronicle-cli/src/commit.rs` — implementation

**Step 1: Add Commit variant to Commands enum**

In `crates/chronicle-cli/src/main.rs`, add to `Commands`:

```rust
/// Promote jj snapshots to a git commit
Commit {
    /// Prompt UUID to commit
    #[arg(long)]
    prompt: String,
    /// Create one git commit per task instead of one for the whole prompt
    #[arg(long)]
    per_task: bool,
    /// Custom commit message (auto-generated if omitted)
    #[arg(long, short)]
    message: Option<String>,
},
```

**Step 2: Implement commit logic**

Create `crates/chronicle-cli/src/commit.rs` that:
1. Loads the prompt from storage
2. Collects all jj change_ids from the prompt's snapshots
3. Runs `jj squash` or `jj fold` to combine changes (or per-task if `--per-task`)
4. Creates a git commit via `git commit` with the structured message from `build_commit_message()`
5. Updates the prompt's `git_commit` field in storage

This is the most jj-specific part — implementation depends on exact jj workflow. The core message generation is already testable via `build_commit_message()`.

**Step 3: Run existing tests to ensure no breakage**

Run: `cargo test --workspace`
Expected: PASS

**Step 4: Commit**

```bash
jj describe -m "feat: add chronicle commit command for jj→git promotion"
```

---

## Phase 5: Update Ingest Pipeline

### Task 7: Update ingest to produce Prompts alongside Runs

**Files:**
- Modify: `crates/chronicle-cli/src/ingest.rs`

**Step 1: Update `ingest_project` to also create Prompts**

Keep the existing Run creation for backward compatibility, but also generate Prompts:

```rust
// After existing run grouping:
let runs = group_sessions_into_runs(&mut sessions, project_path);

// Also create prompts (v2)
let prompts = chronicle_reader::group_sessions_into_prompts(&mut sessions, project_path);

// Store prompts
for prompt in &prompts {
    store.save_prompt(prompt)?;
}
```

Update `IngestResult` to include `prompts: u32`.

**Step 2: Run tests**

Run: `cargo test --workspace`
Expected: PASS

**Step 3: Commit**

```bash
jj describe -m "feat: ingest now produces both Runs (v1 compat) and Prompts (v2)"
```

---

## Phase 6: API Updates

### Task 8: Add Prompt API endpoints

**Files:**
- Modify: `crates/chronicle-cli/src/server.rs`

**Step 1: Add prompt endpoints alongside existing run endpoints**

Add these routes:

```rust
.route("/api/prompts", get(list_prompts))
.route("/api/prompts/{id}", get(get_prompt))
.route("/api/prompts/{id}/sessions", get(get_prompt_sessions))
.route("/api/prompts/{id}/conversation", get(get_prompt_conversation))
.route("/api/prompts/{id}/review", patch(patch_prompt_review))
```

The key new endpoint is `/api/prompts/{id}/conversation` which returns the conversation messages interleaved with jj snapshot markers in chronological order:

```rust
#[derive(Serialize)]
#[serde(tag = "type")]
enum TimelineEntry {
    #[serde(rename = "message")]
    Message {
        role: String,
        text: String,
        timestamp: String,
        tool_calls: Vec<serde_json::Value>,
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
    },
    #[serde(rename = "git_commit")]
    GitCommit {
        sha: String,
        message: String,
        timestamp: String,
    },
}
```

The handler collects all conversation messages and snapshots, sorts by timestamp, and returns the interleaved timeline.

**Step 2: Run tests**

Run: `cargo test --workspace`
Expected: PASS

**Step 3: Commit**

```bash
jj describe -m "feat: add /api/prompts endpoints with interleaved conversation timeline"
```

---

## Phase 7: UI Rewrite

### Task 9: Dashboard landing page ("What happened")

**Files:**
- Modify: `crates/chronicle-app/static/app.js`
- Modify: `crates/chronicle-app/static/style.css`
- Modify: `crates/chronicle-app/static/index.html`

**Step 1: Replace run list page with dashboard**

The dashboard fetches `/api/prompts` and groups by project_path. Shows:
- Time since last visit (stored in localStorage)
- Per-project section with prompt cards
- Each card: user_message, task count/status, outcome badge, time ago, [review] link

Key JavaScript structure:
```javascript
async function renderDashboard() {
    const prompts = await fetch('/api/prompts').then(r => r.json());
    const byProject = groupBy(prompts, 'project_path');
    // Render grouped cards
}
```

Keep keyboard navigation (j/k, Enter, Escape).

**Step 2: Test manually**

Run: `cargo run --package chronicle-cli -- serve --no-open`
Open: http://localhost:3000
Verify: Dashboard shows prompts grouped by project

**Step 3: Commit**

```bash
jj describe -m "ui: replace run list with prompt-centric dashboard"
```

---

### Task 10: Conversation view with inline snapshots

**Files:**
- Modify: `crates/chronicle-app/static/app.js`
- Modify: `crates/chronicle-app/static/style.css`

**Step 1: Implement conversation detail page**

Route: `#/prompts/{id}`

Fetches `/api/prompts/{id}/conversation` and renders the interleaved timeline:
- User messages: light background, left-aligned
- Assistant messages: slightly different background, shows tool calls inline
- jj snapshot markers: horizontal rule with summary (files, +/- lines), expandable diff
- git commit markers: bolder horizontal rule with commit info
- Task sidebar: collapsible list of tasks with status icons, click to jump

CSS for snapshot markers:
```css
.snapshot-marker {
    display: flex;
    align-items: center;
    padding: 8px 16px;
    margin: 8px 0;
    background: var(--surface-2);
    border-left: 3px solid var(--accent);
    border-radius: 4px;
    font-family: monospace;
    font-size: 0.85em;
    cursor: pointer;
}

.git-commit-marker {
    display: flex;
    align-items: center;
    padding: 12px 16px;
    margin: 12px 0;
    background: var(--surface-3);
    border-left: 4px solid var(--green);
    border-radius: 4px;
    font-weight: 600;
}
```

Expandable diff within snapshot markers — when clicked, fetches diff for that specific change_id.

**Step 2: Test manually**

Open a prompt detail view and verify conversation renders with inline snapshots.

**Step 3: Commit**

```bash
jj describe -m "ui: conversation view with inline jj snapshots and git commits"
```

---

### Task 11: Visual design refresh

**Files:**
- Modify: `crates/chronicle-app/static/style.css`
- Modify: `crates/chronicle-app/static/index.html`

**Step 1: Refresh the visual design**

Use the `frontend-design` skill to review and improve the CSS. Key changes:
- Better typography hierarchy
- Improved color palette (maintain dark mode)
- Better spacing and card designs
- Polish the snapshot/commit markers
- Ensure the conversation view is the hero screen

**Step 2: Test manually**

Visual review in browser.

**Step 3: Commit**

```bash
jj describe -m "ui: visual design refresh with improved typography, spacing, and cards"
```

---

## Phase 8: Cleanup

### Task 12: Update CLI help and README

**Files:**
- Modify: `crates/chronicle-cli/src/main.rs` — update command descriptions
- Modify: `CLAUDE.md` — update project structure notes

**Step 1: Update descriptions to reflect prompt-centric model**

Update the `about` strings in clap derives to mention prompts.

**Step 2: Commit**

```bash
jj describe -m "docs: update CLI help text and CLAUDE.md for v2 prompt-centric model"
```

---

### Task 13: Run full test suite and fix any issues

**Step 1: Run all tests**

Run: `cargo test --workspace`
Expected: PASS (or fix any failures)

**Step 2: Run clippy**

Run: `cargo clippy --workspace`
Fix any warnings.

**Step 3: Final commit**

```bash
jj describe -m "chore: fix clippy warnings and ensure full test suite passes"
```

---

## Execution Order Summary

| Task | Description | Depends On |
|------|-------------|------------|
| 1 | Schema: Prompt + Task types | — |
| 2 | Reader: Task extraction | 1 |
| 3 | Reader: Prompt grouping | 1, 2 |
| 4 | Storage: Prompt tables + CRUD | 1 |
| 5 | Reader: Git integration | 1 |
| 6 | CLI: `chronicle commit` | 4, 5 |
| 7 | Ingest: Produce Prompts | 3, 4 |
| 8 | API: Prompt endpoints | 4, 7 |
| 9 | UI: Dashboard | 8 |
| 10 | UI: Conversation view | 8 |
| 11 | UI: Visual refresh | 9, 10 |
| 12 | Docs: Update help text | all |
| 13 | QA: Full test suite | all |

**Parallelizable:** Tasks 2+4+5 can run in parallel (all depend only on Task 1).
