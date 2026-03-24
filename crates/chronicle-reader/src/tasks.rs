//! Task extraction from conversation messages.
//!
//! Extracts tasks from a conversation using three strategies in priority order:
//! 1. TodoWrite/TaskCreate tool calls
//! 2. Numbered plans ("1. Do X\n2. Do Y")
//! 3. Transition phrases ("Now working on...", "Moving to...", etc.)

use chrono::{DateTime, Utc};
use chronicle_schema::{ConversationMessage, MessageRole, Task, TaskStatus};
use uuid::Uuid;

/// Main entry point: extract tasks from a conversation.
///
/// Tries extraction in priority order and returns the first non-empty result:
/// 1. TodoWrite/TaskCreate tool calls
/// 2. Numbered plans
/// 3. Transition phrases
pub fn extract_tasks(conversation: &[ConversationMessage], prompt_id: Uuid) -> Vec<Task> {
    if conversation.is_empty() {
        return vec![];
    }

    // Priority 1: TodoWrite / TaskCreate tool calls
    let tasks = extract_from_tool_calls(conversation, prompt_id);
    if !tasks.is_empty() {
        return tasks;
    }

    // Priority 2: Numbered plans
    let tasks = extract_from_numbered_plans(conversation, prompt_id);
    if !tasks.is_empty() {
        return tasks;
    }

    // Priority 3: Transition phrases
    extract_from_transition_phrases(conversation, prompt_id)
}

/// Assign jj change_ids to tasks by timestamp.
///
/// A snapshot belongs to whichever task started most recently before it.
pub fn correlate_snapshots_to_tasks(
    tasks: &mut [Task],
    snapshots: &[(String, DateTime<Utc>)],
) {
    if tasks.is_empty() {
        return;
    }

    for (change_id, snap_time) in snapshots {
        // Find the task that started most recently before this snapshot
        let mut best_idx: Option<usize> = None;
        let mut best_time: Option<DateTime<Utc>> = None;

        for (i, task) in tasks.iter().enumerate() {
            if let Some(started) = task.started_at {
                if started <= *snap_time {
                    match best_time {
                        None => {
                            best_idx = Some(i);
                            best_time = Some(started);
                        }
                        Some(bt) if started > bt => {
                            best_idx = Some(i);
                            best_time = Some(started);
                        }
                        _ => {}
                    }
                }
            }
        }

        if let Some(idx) = best_idx {
            tasks[idx].snapshot_ids.push(change_id.clone());
        }
    }
}

// ─── Priority 1: TodoWrite / TaskCreate tool calls ───────────────────────

fn extract_from_tool_calls(
    conversation: &[ConversationMessage],
    prompt_id: Uuid,
) -> Vec<Task> {
    let mut tasks = Vec::new();

    for msg in conversation {
        for tc in &msg.tool_calls {
            if tc.tool_name == "TodoWrite" || tc.tool_name == "TaskCreate" {
                if let Some(todos) = tc.input.get("todos").and_then(|v| v.as_array()) {
                    for todo in todos {
                        let name = todo
                            .get("content")
                            .and_then(|v| v.as_str())
                            .unwrap_or("Unnamed task")
                            .to_string();

                        let status = match todo
                            .get("status")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                        {
                            "completed" => TaskStatus::Completed,
                            "in_progress" | "in-progress" => TaskStatus::InProgress,
                            "pending" => TaskStatus::Pending,
                            "failed" => TaskStatus::Failed,
                            _ => TaskStatus::Unknown,
                        };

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

// ─── Priority 2: Numbered plans ─────────────────────────────────────────

fn extract_from_numbered_plans(
    conversation: &[ConversationMessage],
    prompt_id: Uuid,
) -> Vec<Task> {
    for msg in conversation {
        if msg.role != MessageRole::Assistant {
            continue;
        }

        let items = parse_numbered_list(&msg.text);
        if items.len() >= 2 {
            return items
                .into_iter()
                .map(|name| Task {
                    id: Uuid::new_v4(),
                    prompt_id,
                    name,
                    status: TaskStatus::Pending,
                    started_at: Some(msg.timestamp),
                    completed_at: None,
                    snapshot_ids: vec![],
                })
                .collect();
        }
    }

    vec![]
}

/// Parse numbered list items from text. Handles:
/// - "1. Do something"
/// - "1. **Do something**"
fn parse_numbered_list(text: &str) -> Vec<String> {
    let mut items = Vec::new();

    for line in text.lines() {
        let trimmed = line.trim();

        // Check if line starts with a number followed by . or )
        let rest = match strip_number_prefix(trimmed) {
            Some(r) => r,
            None => continue,
        };

        // Strip bold markers
        let clean = strip_bold_markers(rest.trim());
        let clean = clean.trim();

        if !clean.is_empty() {
            items.push(clean.to_string());
        }
    }

    items
}

/// If the line starts with "N." or "N)" where N is one or more digits,
/// return the rest of the line after the prefix.
fn strip_number_prefix(s: &str) -> Option<&str> {
    let mut chars = s.chars();
    // Must start with a digit
    let first = chars.next()?;
    if !first.is_ascii_digit() {
        return None;
    }

    // Consume remaining digits
    let mut rest = chars.as_str();
    while rest.starts_with(|c: char| c.is_ascii_digit()) {
        rest = &rest[1..];
    }

    // Must be followed by '.' or ')'
    if rest.starts_with('.') || rest.starts_with(')') {
        Some(&rest[1..])
    } else {
        None
    }
}

/// Strip surrounding ** bold markers from text.
fn strip_bold_markers(s: &str) -> &str {
    if s.starts_with("**") && s.ends_with("**") && s.len() > 4 {
        &s[2..s.len() - 2]
    } else {
        s
    }
}

// ─── Priority 3: Transition phrases ─────────────────────────────────────

const TRANSITION_PREFIXES: &[&str] = &[
    "Now working on",
    "Moving to",
    "Starting with",
    "Next, I'll",
    "Next I'll",
    "Now I'll",
    "Let me start with",
    "Let me move on to",
];

fn extract_from_transition_phrases(
    conversation: &[ConversationMessage],
    prompt_id: Uuid,
) -> Vec<Task> {
    let mut tasks = Vec::new();

    for msg in conversation {
        if msg.role != MessageRole::Assistant {
            continue;
        }

        for line in msg.text.lines() {
            let trimmed = line.trim();
            for prefix in TRANSITION_PREFIXES {
                if let Some(rest) = strip_prefix_case_insensitive(trimmed, prefix) {
                    let name = rest.trim().trim_end_matches('.').trim().to_string();
                    if !name.is_empty() {
                        tasks.push(Task {
                            id: Uuid::new_v4(),
                            prompt_id,
                            name,
                            status: TaskStatus::InProgress,
                            started_at: Some(msg.timestamp),
                            completed_at: None,
                            snapshot_ids: vec![],
                        });
                    }
                    break; // Only match one prefix per line
                }
            }
        }
    }

    tasks
}

fn strip_prefix_case_insensitive<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    // Compare char-by-char to handle multi-byte characters safely
    let mut s_chars = s.char_indices();
    for p_char in prefix.chars() {
        match s_chars.next() {
            Some((_, s_char)) if s_char.to_lowercase().eq(p_char.to_lowercase()) => {}
            _ => return None,
        }
    }
    // Get the byte offset after consuming prefix chars
    let byte_offset = s_chars.next().map(|(i, _)| i).unwrap_or(s.len());
    Some(&s[byte_offset..])
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use chronicle_schema::{ConversationMessage, MessageRole, ToolCall};

    fn make_assistant_msg(text: &str, ts: DateTime<Utc>) -> ConversationMessage {
        ConversationMessage {
            index: 0,
            source_uuid: Uuid::new_v4().to_string(),
            role: MessageRole::Assistant,
            timestamp: ts,
            text: text.to_string(),
            tool_calls: vec![],
            is_compact_summary: false,
        }
    }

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

    fn make_msg_with_tool_calls(
        ts: DateTime<Utc>,
        tool_calls: Vec<ToolCall>,
    ) -> ConversationMessage {
        ConversationMessage {
            index: 0,
            source_uuid: Uuid::new_v4().to_string(),
            role: MessageRole::Assistant,
            timestamp: ts,
            text: String::new(),
            tool_calls,
            is_compact_summary: false,
        }
    }

    fn ts(secs: i64) -> DateTime<Utc> {
        Utc.timestamp_opt(secs, 0).unwrap()
    }

    fn prompt_id() -> Uuid {
        Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap()
    }

    // ── Empty conversation ──

    #[test]
    fn test_empty_conversation_returns_empty() {
        let tasks = extract_tasks(&[], prompt_id());
        assert!(tasks.is_empty());
    }

    // ── TodoWrite extraction ──

    #[test]
    fn test_todowrite_extraction_three_statuses() {
        let tool_call = ToolCall {
            tool_name: "TodoWrite".to_string(),
            input: serde_json::json!({
                "todos": [
                    {"id": "1", "content": "Set up database", "status": "completed"},
                    {"id": "2", "content": "Write API endpoints", "status": "in_progress"},
                    {"id": "3", "content": "Add tests", "status": "pending"}
                ]
            }),
            result: None,
            duration_ms: None,
        };

        let conversation = vec![make_msg_with_tool_calls(ts(1000), vec![tool_call])];
        let tasks = extract_tasks(&conversation, prompt_id());

        assert_eq!(tasks.len(), 3);
        assert_eq!(tasks[0].name, "Set up database");
        assert_eq!(tasks[0].status, TaskStatus::Completed);
        assert_eq!(tasks[1].name, "Write API endpoints");
        assert_eq!(tasks[1].status, TaskStatus::InProgress);
        assert_eq!(tasks[2].name, "Add tests");
        assert_eq!(tasks[2].status, TaskStatus::Pending);

        // All should have the correct prompt_id
        for task in &tasks {
            assert_eq!(task.prompt_id, prompt_id());
            assert_eq!(task.started_at, Some(ts(1000)));
        }
    }

    // ── Numbered plan extraction ──

    #[test]
    fn test_numbered_plan_extraction() {
        let text = "Here's my plan:\n1. Parse the input files\n2. Transform the data\n3. Write the output";
        let conversation = vec![make_assistant_msg(text, ts(2000))];
        let tasks = extract_tasks(&conversation, prompt_id());

        assert_eq!(tasks.len(), 3);
        assert_eq!(tasks[0].name, "Parse the input files");
        assert_eq!(tasks[1].name, "Transform the data");
        assert_eq!(tasks[2].name, "Write the output");

        for task in &tasks {
            assert_eq!(task.status, TaskStatus::Pending);
            assert_eq!(task.prompt_id, prompt_id());
        }
    }

    #[test]
    fn test_numbered_plan_with_bold_markers() {
        let text = "My plan:\n1. **Set up project structure**\n2. **Implement core logic**\n3. **Add tests**";
        let conversation = vec![make_assistant_msg(text, ts(2000))];
        let tasks = extract_tasks(&conversation, prompt_id());

        assert_eq!(tasks.len(), 3);
        assert_eq!(tasks[0].name, "Set up project structure");
        assert_eq!(tasks[1].name, "Implement core logic");
        assert_eq!(tasks[2].name, "Add tests");
    }

    // ── Transition phrase extraction ──

    #[test]
    fn test_transition_phrase_extraction() {
        let conversation = vec![
            make_assistant_msg("Now working on the database layer.", ts(3000)),
            make_assistant_msg("Moving to the API endpoints.", ts(4000)),
            make_assistant_msg("Starting with the test suite.", ts(5000)),
        ];
        let tasks = extract_tasks(&conversation, prompt_id());

        assert_eq!(tasks.len(), 3);
        assert_eq!(tasks[0].name, "the database layer");
        assert_eq!(tasks[1].name, "the API endpoints");
        assert_eq!(tasks[2].name, "the test suite");

        for task in &tasks {
            assert_eq!(task.status, TaskStatus::InProgress);
        }
        assert_eq!(tasks[0].started_at, Some(ts(3000)));
        assert_eq!(tasks[1].started_at, Some(ts(4000)));
        assert_eq!(tasks[2].started_at, Some(ts(5000)));
    }

    #[test]
    fn test_transition_next_ill() {
        let conversation = vec![
            make_assistant_msg("Next, I'll implement the parser.", ts(3000)),
        ];
        let tasks = extract_tasks(&conversation, prompt_id());

        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].name, "implement the parser");
    }

    // ── Priority: TodoWrite beats numbered list ──

    #[test]
    fn test_todowrite_takes_priority_over_numbered_list() {
        let tool_call = ToolCall {
            tool_name: "TodoWrite".to_string(),
            input: serde_json::json!({
                "todos": [
                    {"id": "1", "content": "From tool call", "status": "pending"}
                ]
            }),
            result: None,
            duration_ms: None,
        };

        let conversation = vec![
            make_msg_with_tool_calls(ts(1000), vec![tool_call]),
            make_assistant_msg(
                "Plan:\n1. From numbered list\n2. Another item",
                ts(2000),
            ),
        ];

        let tasks = extract_tasks(&conversation, prompt_id());
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].name, "From tool call");
    }

    // ── Snapshot-to-task correlation ──

    #[test]
    fn test_correlate_snapshots_to_tasks() {
        let pid = prompt_id();
        let mut tasks = vec![
            Task {
                id: Uuid::new_v4(),
                prompt_id: pid,
                name: "Task A".to_string(),
                status: TaskStatus::InProgress,
                started_at: Some(ts(1000)),
                completed_at: None,
                snapshot_ids: vec![],
            },
            Task {
                id: Uuid::new_v4(),
                prompt_id: pid,
                name: "Task B".to_string(),
                status: TaskStatus::InProgress,
                started_at: Some(ts(3000)),
                completed_at: None,
                snapshot_ids: vec![],
            },
            Task {
                id: Uuid::new_v4(),
                prompt_id: pid,
                name: "Task C".to_string(),
                status: TaskStatus::InProgress,
                started_at: Some(ts(5000)),
                completed_at: None,
                snapshot_ids: vec![],
            },
        ];

        let snapshots = vec![
            ("snap-1".to_string(), ts(1500)), // After Task A, before Task B
            ("snap-2".to_string(), ts(2000)), // After Task A, before Task B
            ("snap-3".to_string(), ts(3500)), // After Task B, before Task C
            ("snap-4".to_string(), ts(6000)), // After Task C
        ];

        correlate_snapshots_to_tasks(&mut tasks, &snapshots);

        assert_eq!(tasks[0].snapshot_ids, vec!["snap-1", "snap-2"]);
        assert_eq!(tasks[1].snapshot_ids, vec!["snap-3"]);
        assert_eq!(tasks[2].snapshot_ids, vec!["snap-4"]);
    }

    #[test]
    fn test_correlate_snapshots_empty_tasks() {
        let mut tasks: Vec<Task> = vec![];
        let snapshots = vec![("snap-1".to_string(), ts(1000))];
        correlate_snapshots_to_tasks(&mut tasks, &snapshots);
        // Should not panic
    }

    #[test]
    fn test_correlate_snapshots_before_all_tasks() {
        let pid = prompt_id();
        let mut tasks = vec![Task {
            id: Uuid::new_v4(),
            prompt_id: pid,
            name: "Task A".to_string(),
            status: TaskStatus::InProgress,
            started_at: Some(ts(5000)),
            completed_at: None,
            snapshot_ids: vec![],
        }];

        let snapshots = vec![("snap-early".to_string(), ts(1000))];
        correlate_snapshots_to_tasks(&mut tasks, &snapshots);

        // Snapshot is before Task A started, so not assigned
        assert!(tasks[0].snapshot_ids.is_empty());
    }

    // ── User messages should not produce numbered plan tasks ──

    #[test]
    fn test_user_numbered_list_not_extracted() {
        let conversation = vec![make_user_msg(
            "Please do:\n1. Fix the bug\n2. Add tests\n3. Update docs",
            ts(1000),
        )];
        let tasks = extract_tasks(&conversation, prompt_id());
        assert!(tasks.is_empty());
    }

    // ── TaskCreate tool name also works ──

    #[test]
    fn test_task_create_tool_name() {
        let tool_call = ToolCall {
            tool_name: "TaskCreate".to_string(),
            input: serde_json::json!({
                "todos": [
                    {"id": "1", "content": "Via TaskCreate", "status": "completed"}
                ]
            }),
            result: None,
            duration_ms: None,
        };

        let conversation = vec![make_msg_with_tool_calls(ts(1000), vec![tool_call])];
        let tasks = extract_tasks(&conversation, prompt_id());

        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].name, "Via TaskCreate");
        assert_eq!(tasks[0].status, TaskStatus::Completed);
    }

    // ── Single numbered item is not enough for a plan ──

    #[test]
    fn test_single_numbered_item_not_a_plan() {
        let conversation = vec![make_assistant_msg("1. Just one thing", ts(1000))];
        let tasks = extract_tasks(&conversation, prompt_id());
        // Single item is not treated as a plan (need >= 2)
        assert!(tasks.is_empty());
    }

    // ── Snapshot at exact task start time ──

    #[test]
    fn test_correlate_snapshot_at_exact_start_time() {
        let pid = prompt_id();
        let mut tasks = vec![Task {
            id: Uuid::new_v4(),
            prompt_id: pid,
            name: "Task A".to_string(),
            status: TaskStatus::InProgress,
            started_at: Some(ts(1000)),
            completed_at: None,
            snapshot_ids: vec![],
        }];

        let snapshots = vec![("snap-exact".to_string(), ts(1000))];
        correlate_snapshots_to_tasks(&mut tasks, &snapshots);

        // Snapshot at exact start time should be assigned (started <= snap_time)
        assert_eq!(tasks[0].snapshot_ids, vec!["snap-exact"]);
    }
}
