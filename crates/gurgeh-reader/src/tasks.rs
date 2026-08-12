//! Task extraction from conversation messages.
//!
//! Extracts tasks from a conversation using three strategies in priority order:
//! 1. TodoWrite/TaskCreate tool calls
//! 2. Numbered plans ("1. Do X\n2. Do Y")
//! 3. Transition phrases ("Now working on...", "Moving to...", etc.)

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use gurgeh_schema::{ConversationMessage, JjChange, MessageRole, Task, TaskStatus};
use uuid::Uuid;

/// One file claimed by two or more tasks, surfaced by [`detect_task_file_overlaps`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileOverlap {
    pub path: String,
    pub task_ids: Vec<Uuid>,
}

/// Detect files claimed by more than one Task within a single Prompt.
///
/// Per the Approach B engineering review (AM-04), `gurgeh commit --per-task`
/// fails with an error when two tasks touch the same file: silent
/// last-write-wins behavior would corrupt git history.
///
/// Returns one [`FileOverlap`] per offending file (empty when no overlaps).
/// The caller decides how to surface the failure to the user.
#[allow(
    clippy::excessive_nesting,
    reason = "sequential guard chain over change files"
)]
pub fn detect_task_file_overlaps(tasks: &[Task], snapshots: &[JjChange]) -> Vec<FileOverlap> {
    // Index snapshots by change_id for O(1) lookup.
    let snap_by_id: std::collections::HashMap<&str, &JjChange> = snapshots
        .iter()
        .map(|s| (s.change_id.as_str(), s))
        .collect();

    // For each file path, accumulate the set of task ids that touch it.
    // BTreeMap → deterministic iteration order (sorted by file path) for stable output.
    let mut file_to_tasks: BTreeMap<String, Vec<Uuid>> = BTreeMap::new();

    for task in tasks {
        // Track which files this task already contributed (avoid double-adding when
        // the same task lists the same file via two of its own snapshots).
        let mut seen_files_for_this_task: std::collections::HashSet<&str> =
            std::collections::HashSet::new();

        for snap_id in &task.snapshot_ids {
            if let Some(snap) = snap_by_id.get(snap_id.as_str()) {
                for file in &snap.files {
                    if seen_files_for_this_task.insert(file.as_str()) {
                        file_to_tasks.entry(file.clone()).or_default().push(task.id);
                    }
                }
            }
        }
    }

    file_to_tasks
        .into_iter()
        .filter(|(_, ids)| ids.len() > 1)
        .map(|(path, task_ids)| FileOverlap { path, task_ids })
        .collect()
}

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

/// Order tasks chronologically for per-task git commits.
///
/// Sort key:
/// 1. Tasks with `completed_at: Some(_)` come first, ordered ascending by `completed_at`.
/// 2. Tasks with `completed_at: None` come after, ordered ascending by `started_at`.
/// 3. Tasks with both fields `None` come last, in original input order.
/// 4. Ties are broken by preserving input order (stable sort).
///
/// Used by `gurgeh commit --per-task` to determine commit sequence.
pub fn order_tasks_chronologically(tasks: &[Task]) -> Vec<&Task> {
    // Pair each task with its original index so we can rebuild a stable order.
    let mut indexed: Vec<(usize, &Task)> = tasks.iter().enumerate().collect();

    indexed.sort_by(|(ia, a), (ib, b)| {
        // Bucket: 0 = has completed_at, 1 = has only started_at, 2 = neither.
        let bucket = |t: &Task| -> u8 {
            match (t.completed_at, t.started_at) {
                (Some(_), _) => 0,
                (None, Some(_)) => 1,
                (None, None) => 2,
            }
        };

        let ba = bucket(a);
        let bb = bucket(b);
        if ba != bb {
            return ba.cmp(&bb);
        }

        // Same bucket: compare by the relevant timestamp, fall back to input order.
        let ord = match ba {
            0 => a.completed_at.cmp(&b.completed_at),
            1 => a.started_at.cmp(&b.started_at),
            _ => std::cmp::Ordering::Equal,
        };

        if ord == std::cmp::Ordering::Equal {
            ia.cmp(ib)
        } else {
            ord
        }
    });

    indexed.into_iter().map(|(_, t)| t).collect()
}

/// Assign jj `change_ids` to tasks by timestamp.
///
/// A snapshot belongs to whichever task started most recently before it.
#[allow(
    clippy::excessive_nesting,
    clippy::indexing_slicing,
    reason = "sequential guard chain over snapshots and tasks; best_idx derives from position() over the same tasks vec"
)]
pub fn correlate_snapshots_to_tasks(tasks: &mut [Task], snapshots: &[(String, DateTime<Utc>)]) {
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

#[allow(
    clippy::excessive_nesting,
    clippy::indexing_slicing,
    reason = "sequential guard chain over tool inputs; indices derive from the same conversation"
)]
fn extract_from_tool_calls(conversation: &[ConversationMessage], prompt_id: Uuid) -> Vec<Task> {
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

                        let status = match todo.get("status").and_then(|v| v.as_str()).unwrap_or("")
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

fn extract_from_numbered_plans(conversation: &[ConversationMessage], prompt_id: Uuid) -> Vec<Task> {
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
        let Some(rest) = strip_number_prefix(trimmed) else {
            continue;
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
        s.get(2..s.len().saturating_sub(2)).unwrap_or(s)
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

#[allow(
    clippy::excessive_nesting,
    reason = "sequential guard chain over message texts"
)]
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
    let byte_offset = s_chars.next().map_or(s.len(), |(i, _)| i);
    Some(&s[byte_offset..])
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    reason = "test fixtures with known shapes — positional/counter assertion idiom (same shape as the tests/*.rs per-file allows, report §4.1 item 4)"
)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use gurgeh_schema::{ConversationMessage, MessageRole, ToolCall};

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
            failed: None,
            tool_use_id: None,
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
        let text =
            "Here's my plan:\n1. Parse the input files\n2. Transform the data\n3. Write the output";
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
        let conversation = vec![make_assistant_msg(
            "Next, I'll implement the parser.",
            ts(3000),
        )];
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
            failed: None,
            tool_use_id: None,
        };

        let conversation = vec![
            make_msg_with_tool_calls(ts(1000), vec![tool_call]),
            make_assistant_msg("Plan:\n1. From numbered list\n2. Another item", ts(2000)),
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
            failed: None,
            tool_use_id: None,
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

    // ─────────────────────────────────────────────────────────────
    // order_tasks_chronologically (sub-step 0 of Approach B per-task)
    // ─────────────────────────────────────────────────────────────

    fn make_task(name: &str, started: Option<i64>, completed: Option<i64>) -> Task {
        Task {
            id: Uuid::new_v4(),
            prompt_id: Uuid::new_v4(),
            name: name.to_string(),
            status: TaskStatus::Completed,
            started_at: started.map(ts),
            completed_at: completed.map(ts),
            snapshot_ids: vec![],
        }
    }

    #[test]
    fn order_tasks_by_completed_at_ascending() {
        let tasks = vec![
            make_task("third", Some(0), Some(3000)),
            make_task("first", Some(0), Some(1000)),
            make_task("second", Some(0), Some(2000)),
        ];
        let ordered = order_tasks_chronologically(&tasks);
        let names: Vec<&str> = ordered.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["first", "second", "third"]);
    }

    #[test]
    fn order_tasks_with_none_completed_at_go_to_end() {
        let tasks = vec![
            make_task("incomplete", Some(500), None),
            make_task("done-second", Some(0), Some(2000)),
            make_task("done-first", Some(0), Some(1000)),
        ];
        let ordered = order_tasks_chronologically(&tasks);
        let names: Vec<&str> = ordered.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["done-first", "done-second", "incomplete"]);
    }

    #[test]
    fn order_tasks_none_completed_ordered_by_started_at() {
        let tasks = vec![
            make_task("nc-late", Some(2000), None),
            make_task("nc-early", Some(1000), None),
            make_task("nc-middle", Some(1500), None),
        ];
        let ordered = order_tasks_chronologically(&tasks);
        let names: Vec<&str> = ordered.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["nc-early", "nc-middle", "nc-late"]);
    }

    #[test]
    fn order_tasks_tied_completed_at_preserves_input_order() {
        // Two tasks with identical completed_at — input order wins (stable sort).
        let tasks = vec![
            make_task("a-tied", Some(0), Some(1000)),
            make_task("b-tied", Some(0), Some(1000)),
            make_task("c-tied", Some(0), Some(1000)),
        ];
        let ordered = order_tasks_chronologically(&tasks);
        let names: Vec<&str> = ordered.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["a-tied", "b-tied", "c-tied"]);
    }

    #[test]
    fn order_tasks_empty_input_returns_empty() {
        let tasks: Vec<Task> = vec![];
        let ordered = order_tasks_chronologically(&tasks);
        assert!(ordered.is_empty());
    }

    #[test]
    fn order_tasks_no_started_at_or_completed_at_at_input_order_at_end() {
        let tasks = vec![
            make_task("done", Some(0), Some(500)),
            make_task("orphan-a", None, None),
            make_task("orphan-b", None, None),
        ];
        let ordered = order_tasks_chronologically(&tasks);
        let names: Vec<&str> = ordered.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, vec!["done", "orphan-a", "orphan-b"]);
    }

    // ─────────────────────────────────────────────────────────────
    // detect_task_file_overlaps (sub-step 0 of Approach B per-task)
    //
    // Per eng-review AM-04, behavior on overlap is fail-with-error.
    // This helper returns the overlap data; the caller decides to abort.
    // ─────────────────────────────────────────────────────────────

    use gurgeh_schema::JjChange;

    fn make_snapshot(change_id: &str, task_id: Option<&str>, files: &[&str]) -> JjChange {
        JjChange {
            change_id: change_id.to_string(),
            commit_id: format!("commit-{change_id}"),
            description: String::new(),
            timestamp: ts(0),
            files: files.iter().map(std::string::ToString::to_string).collect(),
            lines_added: 0,
            lines_removed: 0,
            attributed_session_id: None,
            task_id: task_id.map(std::string::ToString::to_string),
            repo_root: None,
        }
    }

    fn make_task_with_snapshots(name: &str, snap_ids: &[&str]) -> Task {
        Task {
            id: Uuid::new_v4(),
            prompt_id: Uuid::new_v4(),
            name: name.to_string(),
            status: TaskStatus::Completed,
            started_at: Some(ts(0)),
            completed_at: Some(ts(1000)),
            snapshot_ids: snap_ids
                .iter()
                .map(std::string::ToString::to_string)
                .collect(),
        }
    }

    #[test]
    fn detect_overlaps_disjoint_files_returns_none() {
        let tasks = vec![
            make_task_with_snapshots("t1", &["s1"]),
            make_task_with_snapshots("t2", &["s2"]),
        ];
        let snapshots = vec![
            make_snapshot("s1", None, &["a.rs"]),
            make_snapshot("s2", None, &["b.rs"]),
        ];
        let overlaps = detect_task_file_overlaps(&tasks, &snapshots);
        assert!(overlaps.is_empty());
    }

    #[test]
    fn detect_overlaps_two_tasks_share_a_file() {
        let t1 = make_task_with_snapshots("t1", &["s1"]);
        let t2 = make_task_with_snapshots("t2", &["s2"]);
        let t1_id = t1.id;
        let t2_id = t2.id;
        let tasks = vec![t1, t2];
        let snapshots = vec![
            make_snapshot("s1", None, &["shared.rs", "only-1.rs"]),
            make_snapshot("s2", None, &["shared.rs", "only-2.rs"]),
        ];
        let overlaps = detect_task_file_overlaps(&tasks, &snapshots);
        assert_eq!(overlaps.len(), 1);
        let o = &overlaps[0];
        assert_eq!(o.path, "shared.rs");
        // Both task IDs present (order not guaranteed but both must appear)
        assert!(o.task_ids.contains(&t1_id));
        assert!(o.task_ids.contains(&t2_id));
    }

    #[test]
    fn detect_overlaps_three_tasks_two_overlap() {
        let t1 = make_task_with_snapshots("t1", &["s1"]);
        let t2 = make_task_with_snapshots("t2", &["s2"]);
        let t3 = make_task_with_snapshots("t3", &["s3"]);
        let tasks = vec![t1, t2, t3];
        let snapshots = vec![
            make_snapshot("s1", None, &["common.rs"]),
            make_snapshot("s2", None, &["common.rs"]),
            make_snapshot("s3", None, &["isolated.rs"]),
        ];
        let overlaps = detect_task_file_overlaps(&tasks, &snapshots);
        assert_eq!(overlaps.len(), 1);
        assert_eq!(overlaps[0].path, "common.rs");
        assert_eq!(overlaps[0].task_ids.len(), 2);
    }

    #[test]
    fn detect_overlaps_one_task_multiple_snapshots_same_file_is_not_overlap() {
        let tasks = vec![make_task_with_snapshots("t1", &["s1", "s2"])];
        let snapshots = vec![
            make_snapshot("s1", None, &["file.rs"]),
            make_snapshot("s2", None, &["file.rs"]), // same task touched same file twice — fine
        ];
        let overlaps = detect_task_file_overlaps(&tasks, &snapshots);
        assert!(overlaps.is_empty());
    }

    #[test]
    fn detect_overlaps_empty_inputs() {
        let overlaps = detect_task_file_overlaps(&[], &[]);
        assert!(overlaps.is_empty());
    }

    #[test]
    fn detect_overlaps_snapshot_not_claimed_by_any_task_is_ignored() {
        // A snapshot exists but no task lists it in its snapshot_ids.
        // The overlap check only considers task-claimed snapshots; orphans don't trigger.
        let tasks = vec![make_task_with_snapshots("t1", &["s1"])];
        let snapshots = vec![
            make_snapshot("s1", None, &["a.rs"]),
            make_snapshot("orphan", None, &["a.rs"]), // not in t1.snapshot_ids
        ];
        let overlaps = detect_task_file_overlaps(&tasks, &snapshots);
        assert!(overlaps.is_empty());
    }
}
