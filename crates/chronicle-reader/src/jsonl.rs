//! Streaming JSONL parser for Claude Code session transcripts.
//!
//! Reads `.jsonl` files line-by-line via BufReader, extracts conversation
//! messages, tool calls, file changes, commands, compaction events, and
//! assembles them into a `Session`.

use std::collections::HashMap;
use std::io::BufRead;
use std::path::Path;

use chrono::{DateTime, Utc};
use serde_json::Value;
use uuid::Uuid;

use chronicle_schema::{
    AgentTeamInfo, ChangeType, CommandExecution, CompactionEvent, CompactionTrigger,
    ConversationMessage, FileAccess, FileChange, MessageRole, Session, SessionOutcome,
    SessionSource, SourceTool, TeamRole, ToolCall,
};

use crate::error::{ReaderError, Result};

// ─────────────────────────────────────────────────────────────
// Raw record types from JSONL
// ─────────────────────────────────────────────────────────────

/// A single parsed JSONL record.
#[derive(Debug)]
struct RawRecord {
    record_type: String,
    subtype: Option<String>,
    session_id: String,
    timestamp: DateTime<Utc>,
    uuid: String,
    #[allow(dead_code)]
    parent_uuid: Option<String>,
    logical_parent_uuid: Option<String>,
    message: Option<Value>,
    #[allow(dead_code)]
    content: Option<String>,
    is_compact_summary: bool,
    cwd: Option<String>,
    slug: Option<String>,
    compact_metadata: Option<Value>,
}

// ─────────────────────────────────────────────────────────────
// Parsing pipeline
// ─────────────────────────────────────────────────────────────

/// Parse a JSONL file into a Session.
///
/// Uses BufReader for streaming -- never reads entire file into memory.
pub fn parse_jsonl_file(path: &Path, project_path: &str) -> Result<Session> {
    let file = std::fs::File::open(path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ReaderError::FileNotFound(path.display().to_string())
        } else {
            ReaderError::Io(e)
        }
    })?;
    let reader = std::io::BufReader::new(file);
    parse_jsonl_reader(reader, project_path)
}

/// Parse JSONL from any BufRead source.
pub fn parse_jsonl_reader<R: BufRead>(reader: R, project_path: &str) -> Result<Session> {
    let mut records = Vec::new();
    let mut warnings = Vec::new();

    for (line_idx, line_result) in reader.lines().enumerate() {
        let line = line_result?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        match parse_raw_record(trimmed, line_idx + 1) {
            Ok(record) => records.push(record),
            Err(e) => {
                warnings.push(format!("Line {}: {}", line_idx + 1, e));
            }
        }
    }

    if records.is_empty() {
        let mut session = Session::new(String::new(), project_path.to_string());
        session.outcome = SessionOutcome::Unknown;
        return Ok(session);
    }

    assemble_session(&records, project_path, &warnings)
}

fn parse_raw_record(line: &str, line_num: usize) -> Result<RawRecord> {
    let v: Value =
        serde_json::from_str(line).map_err(|e| ReaderError::JsonParse { line: line_num, source: e })?;

    let record_type = v
        .get("type")
        .and_then(|t| t.as_str())
        .ok_or_else(|| ReaderError::MissingField {
            line: line_num,
            field: "type".to_string(),
        })?
        .to_string();

    // Skip record types that don't carry conversation data or timestamps
    if matches!(
        record_type.as_str(),
        "progress" | "file-history-snapshot" | "last-prompt"
    ) {
        return Err(ReaderError::MissingField {
            line: line_num,
            field: "__skip_non_conversation__".to_string(),
        });
    }

    let session_id = v
        .get("sessionId")
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_string();

    let timestamp = v
        .get("timestamp")
        .and_then(|t| t.as_str())
        .and_then(|t| t.parse::<DateTime<Utc>>().ok())
        .unwrap_or_else(Utc::now);

    let uuid = v
        .get("uuid")
        .and_then(|u| u.as_str())
        .unwrap_or("")
        .to_string();

    let parent_uuid = v
        .get("parentUuid")
        .and_then(|p| p.as_str())
        .map(|s| s.to_string());

    let logical_parent_uuid = v
        .get("logicalParentUuid")
        .and_then(|p| p.as_str())
        .map(|s| s.to_string());

    let message = v.get("message").cloned();

    let subtype = v
        .get("subtype")
        .and_then(|s| s.as_str())
        .map(|s| s.to_string());

    let content = v
        .get("content")
        .and_then(|c| c.as_str())
        .map(|s| s.to_string());

    let is_compact_summary = v
        .get("isCompactSummary")
        .and_then(|b| b.as_bool())
        .unwrap_or(false);

    let cwd = v
        .get("cwd")
        .and_then(|c| c.as_str())
        .map(|s| s.to_string());

    let slug = v
        .get("slug")
        .and_then(|s| s.as_str())
        .map(|s| s.to_string());

    let compact_metadata = v.get("compactMetadata").cloned();

    Ok(RawRecord {
        record_type,
        subtype,
        session_id,
        timestamp,
        uuid,
        parent_uuid,
        logical_parent_uuid,
        message,
        content,
        is_compact_summary,
        cwd,
        slug,
        compact_metadata,
    })
}

// ─────────────────────────────────────────────────────────────
// Session assembly
// ─────────────────────────────────────────────────────────────

fn assemble_session(
    records: &[RawRecord],
    project_path: &str,
    _warnings: &[String],
) -> Result<Session> {
    // Determine the source session ID (most common sessionId field)
    let session_id = detect_session_id(records);
    let mut session = Session::new(session_id.clone(), project_path.to_string());

    // Extract slug and repo_root
    for rec in records {
        if rec.record_type == "system" {
            if rec.subtype.is_none() {
                if let Some(ref s) = rec.slug {
                    session.slug = Some(s.clone());
                }
            }
        }
        // Use cwd from first record that has it (most records carry cwd)
        if session.repo_root.is_none() {
            if let Some(ref c) = rec.cwd {
                session.repo_root = Some(c.clone());
            }
        }
        // Also check for slug on any record (some JSONL formats vary)
        if session.slug.is_none() {
            if let Some(ref s) = rec.slug {
                session.slug = Some(s.clone());
            }
        }
    }

    // Detect continuation (session ID mismatch)
    let has_continuation = records
        .iter()
        .any(|r| !r.session_id.is_empty() && r.session_id != session_id);

    if has_continuation {
        // The first session ID that differs is the parent
        for rec in records {
            if !rec.session_id.is_empty() && rec.session_id != session_id {
                // Try to parse as UUID for parent_session_id
                if let Ok(parent_uuid) = Uuid::parse_str(&rec.session_id) {
                    session.parent_session_id = Some(parent_uuid);
                }
                break;
            }
        }
    }

    // Time range
    if let Some(first) = records.first() {
        session.started_at = first.timestamp;
    }
    if let Some(last) = records.last() {
        session.ended_at = last.timestamp;
    }
    let duration = session.ended_at.signed_duration_since(session.started_at);
    session.duration_seconds = duration.num_seconds().unsigned_abs();

    // Build conversation messages and extract tool calls
    let mut messages = Vec::new();
    let mut all_tool_calls: Vec<ToolCall> = Vec::new();
    let mut tool_results: HashMap<String, String> = HashMap::new();
    let mut commands: Vec<CommandExecution> = Vec::new();
    let mut files_read_map: HashMap<String, (u32, DateTime<Utc>)> = HashMap::new();
    let mut files_changed_map: HashMap<String, FileChange> = HashMap::new();
    let mut compactions: Vec<CompactionEvent> = Vec::new();
    let mut msg_index: usize = 0;

    for rec in records {
        match rec.record_type.as_str() {
            "system" => {
                if rec.subtype.as_deref() == Some("compact_boundary") {
                    let trigger = rec
                        .compact_metadata
                        .as_ref()
                        .and_then(|m| m.get("trigger"))
                        .and_then(|t| t.as_str())
                        .map(|t| match t {
                            "manual" => CompactionTrigger::Manual,
                            _ => CompactionTrigger::Auto,
                        })
                        .unwrap_or(CompactionTrigger::Auto);

                    let pre_tokens = rec
                        .compact_metadata
                        .as_ref()
                        .and_then(|m| m.get("preTokens"))
                        .and_then(|t| t.as_u64());

                    let last_msg_uuid = rec
                        .logical_parent_uuid
                        .clone()
                        .unwrap_or_default();

                    compactions.push(CompactionEvent {
                        timestamp: rec.timestamp,
                        trigger,
                        pre_tokens,
                        last_message_uuid: last_msg_uuid,
                    });
                }
            }
            "user" | "assistant" => {
                let role = if rec.record_type == "user" {
                    MessageRole::User
                } else {
                    MessageRole::Assistant
                };

                let (text, tool_calls_in_msg) =
                    extract_message_content(rec.message.as_ref(), &rec.record_type);

                // Collect tool results for pairing
                if let Some(ref msg) = rec.message {
                    if let Some(content) = msg.get("content") {
                        collect_tool_results(content, &mut tool_results);
                    }
                }

                // Process tool calls
                let mut paired_tool_calls = Vec::new();
                for tc in &tool_calls_in_msg {
                    let tool_id = tc
                        .input
                        .get("__tool_use_id__")
                        .and_then(|id| id.as_str())
                        .unwrap_or("")
                        .to_string();

                    let result = tool_results.get(&tool_id).cloned();

                    let mut clean_input = tc.input.clone();
                    if let Some(obj) = clean_input.as_object_mut() {
                        obj.remove("__tool_use_id__");
                    }

                    let paired = ToolCall {
                        tool_name: tc.tool_name.clone(),
                        input: clean_input.clone(),
                        result: result.clone(),
                        duration_ms: tc.duration_ms,
                    };

                    // Extract file accesses
                    extract_file_access(
                        &paired.tool_name,
                        &clean_input,
                        rec.timestamp,
                        &mut files_read_map,
                    );

                    // Extract file changes
                    extract_file_change(&paired.tool_name, &clean_input, &mut files_changed_map);

                    // Extract commands
                    if let Some(cmd) =
                        extract_command(&paired.tool_name, &clean_input, &result, rec.timestamp)
                    {
                        commands.push(cmd);
                    }

                    paired_tool_calls.push(paired);
                }

                all_tool_calls.extend(paired_tool_calls.clone());

                let msg = ConversationMessage {
                    index: msg_index,
                    source_uuid: rec.uuid.clone(),
                    role,
                    timestamp: rec.timestamp,
                    text,
                    tool_calls: paired_tool_calls,
                    is_compact_summary: rec.is_compact_summary,
                };
                messages.push(msg);
                msg_index += 1;
            }
            _ => {} // skip other types
        }
    }

    session.conversation = messages;
    session.compactions = compactions;
    session.commands = commands.clone();

    // Build files_read
    session.files_read = files_read_map
        .into_iter()
        .map(|(path, (count, first))| FileAccess {
            path,
            read_count: count,
            first_read_at: first,
        })
        .collect();

    // Build files_changed
    session.files_changed = files_changed_map.into_values().collect();

    // Detect Ralph iteration
    session.is_ralph_iteration = detect_ralph_iteration(&session);

    // Detect Agent Team
    session.team = detect_agent_team(&session);

    // Derive outcome
    session.outcome = derive_session_outcome(&commands);

    // Mark files as discussed/unexplained
    mark_discussed_files(&mut session);

    session.source = SessionSource {
        tool: SourceTool::ClaudeCode,
        version: None,
    };

    Ok(session)
}

/// Detect the primary session ID (most frequent sessionId across records).
fn detect_session_id(records: &[RawRecord]) -> String {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for rec in records {
        if !rec.session_id.is_empty() {
            *counts.entry(&rec.session_id).or_insert(0) += 1;
        }
    }
    counts
        .into_iter()
        .max_by_key(|(_, c)| *c)
        .map(|(id, _)| id.to_string())
        .unwrap_or_default()
}

// ─────────────────────────────────────────────────────────────
// Message content extraction
// ─────────────────────────────────────────────────────────────

fn extract_message_content(
    message: Option<&Value>,
    _record_type: &str,
) -> (String, Vec<ToolCall>) {
    let Some(msg) = message else {
        return (String::new(), Vec::new());
    };

    let content = msg.get("content");
    let Some(content) = content else {
        return (String::new(), Vec::new());
    };

    match content {
        // User content may be a plain string
        Value::String(s) => (s.clone(), Vec::new()),
        // Or an array of blocks
        Value::Array(blocks) => {
            let mut text_parts = Vec::new();
            let mut tool_calls = Vec::new();

            for block in blocks {
                match block.get("type").and_then(|t| t.as_str()) {
                    Some("text") => {
                        if let Some(t) = block.get("text").and_then(|t| t.as_str()) {
                            text_parts.push(t.to_string());
                        }
                    }
                    Some("thinking") => {
                        // Skip thinking blocks for conversation text
                    }
                    Some("tool_use") => {
                        let tool_name = block
                            .get("name")
                            .and_then(|n| n.as_str())
                            .unwrap_or("unknown")
                            .to_string();
                        let mut input = block
                            .get("input")
                            .cloned()
                            .unwrap_or(Value::Object(Default::default()));

                        // Store the tool_use_id for pairing
                        let tool_id = block
                            .get("id")
                            .and_then(|id| id.as_str())
                            .unwrap_or("")
                            .to_string();
                        if let Some(obj) = input.as_object_mut() {
                            obj.insert(
                                "__tool_use_id__".to_string(),
                                Value::String(tool_id),
                            );
                        }

                        tool_calls.push(ToolCall {
                            tool_name,
                            input,
                            result: None,
                            duration_ms: None,
                        });
                    }
                    Some("tool_result") => {
                        // Results are collected separately for pairing
                    }
                    _ => {}
                }
            }

            (text_parts.join("\n"), tool_calls)
        }
        _ => (String::new(), Vec::new()),
    }
}

/// Collect tool_result blocks from content for later pairing.
fn collect_tool_results(content: &Value, results: &mut HashMap<String, String>) {
    if let Value::Array(blocks) = content {
        for block in blocks {
            if block.get("type").and_then(|t| t.as_str()) == Some("tool_result") {
                let tool_use_id = block
                    .get("tool_use_id")
                    .and_then(|id| id.as_str())
                    .unwrap_or("")
                    .to_string();
                let result_content = block
                    .get("content")
                    .map(|c| match c {
                        Value::String(s) => s.clone(),
                        other => other.to_string(),
                    })
                    .unwrap_or_default();
                if !tool_use_id.is_empty() {
                    results.insert(tool_use_id, result_content);
                }
            }
        }
    }
}

// ─────────────────────────────────────────────────────────────
// File access / change extraction
// ─────────────────────────────────────────────────────────────

fn extract_file_access(
    tool_name: &str,
    input: &Value,
    timestamp: DateTime<Utc>,
    map: &mut HashMap<String, (u32, DateTime<Utc>)>,
) {
    if tool_name == "Read" || tool_name == "read" || tool_name == "View" {
        if let Some(path) = input
            .get("file_path")
            .or_else(|| input.get("path"))
            .and_then(|p| p.as_str())
        {
            let entry = map
                .entry(path.to_string())
                .or_insert((0, timestamp));
            entry.0 += 1;
            if timestamp < entry.1 {
                entry.1 = timestamp;
            }
        }
    }
}

fn extract_file_change(
    tool_name: &str,
    input: &Value,
    map: &mut HashMap<String, FileChange>,
) {
    match tool_name {
        "Write" | "write" => {
            if let Some(path) = input
                .get("file_path")
                .or_else(|| input.get("path"))
                .and_then(|p| p.as_str())
            {
                let content = input
                    .get("content")
                    .and_then(|c| c.as_str())
                    .unwrap_or("");
                let lines = content.lines().count() as u32;

                let entry = map.entry(path.to_string()).or_insert_with(|| FileChange {
                    path: path.to_string(),
                    change_type: ChangeType::Created,
                    previous_path: None,
                    lines_added: 0,
                    lines_removed: 0,
                    discussed_in_conversation: None,
                });
                entry.lines_added += lines;
            }
        }
        "Edit" | "edit" => {
            if let Some(path) = input
                .get("file_path")
                .or_else(|| input.get("path"))
                .and_then(|p| p.as_str())
            {
                let old_str = input
                    .get("old_str")
                    .or_else(|| input.get("old_string"))
                    .and_then(|s| s.as_str())
                    .unwrap_or("");
                let new_str = input
                    .get("new_str")
                    .or_else(|| input.get("new_string"))
                    .and_then(|s| s.as_str())
                    .unwrap_or("");

                let removed = old_str.lines().count() as u32;
                let added = new_str.lines().count() as u32;

                let entry = map.entry(path.to_string()).or_insert_with(|| FileChange {
                    path: path.to_string(),
                    change_type: ChangeType::Modified,
                    previous_path: None,
                    lines_added: 0,
                    lines_removed: 0,
                    discussed_in_conversation: None,
                });
                entry.lines_added += added;
                entry.lines_removed += removed;
                // If we previously saw a Write (Created), keep it as Created
                // Otherwise it's a modification
            }
        }
        "Bash" | "bash" => {
            // Heuristic: detect file operations from bash commands
            if let Some(cmd) = input.get("command").and_then(|c| c.as_str()) {
                extract_bash_file_ops(cmd, map);
            }
        }
        _ => {}
    }
}

/// Extract file operations from bash commands (heuristic).
fn extract_bash_file_ops(cmd: &str, map: &mut HashMap<String, FileChange>) {
    // Detect: mkdir -p, touch, rm, mv, cp
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    if parts.is_empty() {
        return;
    }

    match parts[0] {
        "rm" | "rm -f" | "rm -rf" => {
            for p in &parts[1..] {
                if !p.starts_with('-') {
                    map.entry(p.to_string()).or_insert_with(|| FileChange {
                        path: p.to_string(),
                        change_type: ChangeType::Deleted,
                        previous_path: None,
                        lines_added: 0,
                        lines_removed: 0,
                        discussed_in_conversation: None,
                    });
                }
            }
        }
        "mv" if parts.len() >= 3 => {
            let from = parts[parts.len() - 2];
            let to = parts[parts.len() - 1];
            if !from.starts_with('-') && !to.starts_with('-') {
                map.entry(to.to_string()).or_insert_with(|| FileChange {
                    path: to.to_string(),
                    change_type: ChangeType::Renamed,
                    previous_path: Some(from.to_string()),
                    lines_added: 0,
                    lines_removed: 0,
                    discussed_in_conversation: None,
                });
            }
        }
        _ => {}
    }
}

// ─────────────────────────────────────────────────────────────
// Command extraction
// ─────────────────────────────────────────────────────────────

fn extract_command(
    tool_name: &str,
    input: &Value,
    result: &Option<String>,
    timestamp: DateTime<Utc>,
) -> Option<CommandExecution> {
    if tool_name != "Bash" && tool_name != "bash" {
        return None;
    }

    let command = input.get("command").and_then(|c| c.as_str())?;

    // Try to parse exit code from result
    let exit_code = parse_exit_code_from_result(result.as_deref());

    Some(CommandExecution {
        command: command.to_string(),
        exit_code,
        stdout: result.clone(),
        stderr: None,
        timestamp,
        duration_ms: None,
    })
}

/// Try to infer exit code from result text.
/// Heuristic: "test result: ok" → 0, "error" patterns → 1.
/// If the result contains explicit exit code info, use that.
fn parse_exit_code_from_result(result: Option<&str>) -> Option<i32> {
    let result = result?;
    let lower = result.to_lowercase();

    // Common patterns indicating success
    if lower.contains("test result: ok")
        || lower.contains("passed")
        || lower.contains("no warnings")
        || lower.contains("clippy: no warnings")
    {
        return Some(0);
    }

    // Common patterns indicating failure
    if lower.contains("error[")
        || lower.contains("failed")
        || lower.contains("test result: failed")
        || lower.contains("error:")
    {
        return Some(1);
    }

    None
}

// ─────────────────────────────────────────────────────────────
// Ralph iteration detection
// ─────────────────────────────────────────────────────────────

fn detect_ralph_iteration(session: &Session) -> bool {
    // Check first user message for Ralph loop patterns
    let first_user_msg = session
        .conversation
        .iter()
        .find(|m| m.role == MessageRole::User && !m.is_compact_summary);

    let Some(msg) = first_user_msg else {
        return false;
    };

    let text = &msg.text;

    // Pattern 1: Contains PROMPT.md-style content with loop instructions
    if text.contains("Ralph Loop Prompt")
        || text.contains("ralph loop")
        || text.contains("ralph_loop")
    {
        return true;
    }

    // Pattern 2: Structured prompt with numbered steps including "exit"
    // (typical Ralph pattern: read, implement, test, commit, exit)
    if text.contains("Pick FIRST [ ] task")
        || text.contains("pick first [ ] task")
        || text.contains("Commit and exit")
    {
        return true;
    }

    // Pattern 3: claude -p invocation
    if text.contains("claude -p") || text.contains("claude --print") {
        return true;
    }

    false
}

// ─────────────────────────────────────────────────────────────
// Agent Team detection
// ─────────────────────────────────────────────────────────────

fn detect_agent_team(session: &Session) -> Option<AgentTeamInfo> {
    // Look for team coordination tool calls
    for msg in &session.conversation {
        for tc in &msg.tool_calls {
            if tc.tool_name.contains("spawn_teammate")
                || tc.tool_name.contains("team_coordinate")
                || tc.tool_name.contains("dispatch")
            {
                // This is a lead session
                return Some(AgentTeamInfo {
                    role: TeamRole::Lead,
                    lead_session_id: session.id,
                    teammate_session_ids: Vec::new(),
                    spawn_prompt: None,
                    file_ownership: None,
                });
            }
        }
    }

    // Check first user message for teammate patterns
    let first_msg = session
        .conversation
        .iter()
        .find(|m| m.role == MessageRole::User);

    if let Some(msg) = first_msg {
        if msg.text.contains("Your file ownership:")
            || msg.text.contains("file_ownership")
            || msg.text.contains("You are a teammate")
        {
            // Extract file ownership pattern if present
            let ownership = extract_file_ownership(&msg.text);
            return Some(AgentTeamInfo {
                role: TeamRole::Teammate,
                lead_session_id: Uuid::nil(), // Will be resolved during run grouping
                teammate_session_ids: Vec::new(),
                spawn_prompt: Some(msg.text.clone()),
                file_ownership: ownership,
            });
        }
    }

    None
}

fn extract_file_ownership(text: &str) -> Option<String> {
    // Look for patterns like "file_ownership: crates/reader/**" or "Your file ownership: crates/reader/**"
    for line in text.lines() {
        let lower = line.to_lowercase();
        if lower.contains("file ownership") || lower.contains("file_ownership") {
            // Extract the glob pattern after the colon
            if let Some(idx) = line.find(':') {
                let pattern = line[idx + 1..].trim();
                if !pattern.is_empty() {
                    return Some(pattern.to_string());
                }
            }
        }
    }
    None
}

// ─────────────────────────────────────────────────────────────
// Session outcome derivation
// ─────────────────────────────────────────────────────────────

/// Test/build command patterns for outcome detection.
const TEST_PATTERNS: &[&str] = &[
    "cargo test",
    "npm test",
    "pytest",
    "go test",
    "jest",
    "mocha",
    "vitest",
    "make test",
    "rspec",
];

const BUILD_PATTERNS: &[&str] = &[
    "cargo build",
    "cargo clippy",
    "npm run build",
    "go build",
    "make build",
    "gcc",
    "g++",
    "rustc",
    "tsc",
];

/// Derive SessionOutcome from the last test/build command exit code.
pub fn derive_session_outcome(commands: &[CommandExecution]) -> SessionOutcome {
    if commands.is_empty() {
        return SessionOutcome::Incomplete;
    }

    // Find last test command
    let last_test = commands
        .iter()
        .rev()
        .find(|c| is_test_command(&c.command));

    if let Some(cmd) = last_test {
        return match cmd.exit_code {
            Some(0) => SessionOutcome::Success,
            Some(_) => SessionOutcome::TestFailure,
            None => SessionOutcome::Unknown,
        };
    }

    // Find last build command
    let last_build = commands
        .iter()
        .rev()
        .find(|c| is_build_command(&c.command));

    if let Some(cmd) = last_build {
        return match cmd.exit_code {
            Some(0) => SessionOutcome::Success,
            Some(_) => SessionOutcome::BuildFailure,
            None => SessionOutcome::Unknown,
        };
    }

    SessionOutcome::Incomplete
}

fn is_test_command(cmd: &str) -> bool {
    let lower = cmd.to_lowercase();
    TEST_PATTERNS.iter().any(|p| lower.contains(p))
}

fn is_build_command(cmd: &str) -> bool {
    let lower = cmd.to_lowercase();
    BUILD_PATTERNS.iter().any(|p| lower.contains(p))
}

// ─────────────────────────────────────────────────────────────
// Unexplained change detection
// ─────────────────────────────────────────────────────────────

/// Mark files_changed with discussed_in_conversation based on
/// conversation text, referenced spec files, and the implementation plan.
fn mark_discussed_files(session: &mut Session) {
    // Collect all conversation text
    let conversation_text: String = session
        .conversation
        .iter()
        .map(|m| m.text.as_str())
        .collect::<Vec<_>>()
        .join("\n");

    // Also check tool call inputs/results for file path mentions
    let mut tool_text = String::new();
    for msg in &session.conversation {
        for tc in &msg.tool_calls {
            if let Some(path) = tc.input.get("file_path").and_then(|p| p.as_str()) {
                tool_text.push_str(path);
                tool_text.push('\n');
            }
            if let Some(ref result) = tc.result {
                tool_text.push_str(result);
                tool_text.push('\n');
            }
        }
    }

    let combined_text = format!("{}\n{}", conversation_text, tool_text);

    for file_change in &mut session.files_changed {
        let path = &file_change.path;
        let filename = Path::new(path)
            .file_name()
            .and_then(|f| f.to_str())
            .unwrap_or(path);
        let parent_dir = Path::new(path)
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|f| f.to_str())
            .unwrap_or("");

        let discussed = combined_text.contains(path)
            || combined_text.contains(filename)
            || (!parent_dir.is_empty() && combined_text.contains(parent_dir));

        file_change.discussed_in_conversation = Some(discussed);
    }
}

/// Enhanced unexplained detection: also check referenced spec files.
/// Call this after initial parsing to layer in spec-based detection.
pub fn check_specs_for_files(
    session: &mut Session,
    spec_contents: &HashMap<String, String>,
) {
    for file_change in &mut session.files_changed {
        if file_change.discussed_in_conversation == Some(true) {
            continue; // Already explained
        }

        let path = &file_change.path;
        let filename = Path::new(path)
            .file_name()
            .and_then(|f| f.to_str())
            .unwrap_or(path);
        let filestem = Path::new(path)
            .file_stem()
            .and_then(|f| f.to_str())
            .unwrap_or(filename);
        let parent_dir = Path::new(path)
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|f| f.to_str())
            .unwrap_or("");

        for spec_text in spec_contents.values() {
            if spec_text.contains(path)
                || spec_text.contains(filename)
                || spec_text.contains(filestem)
                || (!parent_dir.is_empty() && spec_text.contains(parent_dir))
            {
                file_change.discussed_in_conversation = Some(true);
                break;
            }
        }
    }
}

/// Extract spec file references from conversation text.
/// Looks for patterns like "/specs/something.md" or "Read spec: /specs/..."
pub fn extract_spec_references(session: &Session) -> Vec<String> {
    let mut refs = Vec::new();
    for msg in &session.conversation {
        // Check message text
        extract_spec_paths_from_text(&msg.text, &mut refs);

        // Check tool call file paths
        for tc in &msg.tool_calls {
            if let Some(path) = tc.input.get("file_path").and_then(|p| p.as_str()) {
                if (path.contains("/specs/") || path.ends_with(".md"))
                    && !refs.contains(&path.to_string())
                {
                    refs.push(path.to_string());
                }
            }
        }
    }
    refs
}

fn extract_spec_paths_from_text(text: &str, refs: &mut Vec<String>) {
    // Match /specs/*.md patterns
    for word in text.split_whitespace() {
        let clean = word.trim_matches(|c: char| c == '(' || c == ')' || c == '"' || c == '\'');
        if clean.contains("/specs/") && clean.ends_with(".md")
            && !refs.contains(&clean.to_string())
        {
            refs.push(clean.to_string());
        }
    }
}

// ─────────────────────────────────────────────────────────────
// Sessions index reading
// ─────────────────────────────────────────────────────────────

/// Read sessions-index.json metadata.
pub fn read_sessions_index(
    index_path: &Path,
) -> Result<HashMap<String, SessionIndexEntry>> {
    let content = std::fs::read_to_string(index_path).map_err(|e| {
        if e.kind() == std::io::ErrorKind::NotFound {
            ReaderError::FileNotFound(index_path.display().to_string())
        } else {
            ReaderError::Io(e)
        }
    })?;

    let entries: Vec<SessionIndexEntry> =
        serde_json::from_str(&content).map_err(|e| ReaderError::IndexParseError(e.to_string()))?;

    let mut map = HashMap::new();
    for entry in entries {
        map.insert(entry.session_id.clone(), entry);
    }
    Ok(map)
}

/// An entry from sessions-index.json.
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionIndexEntry {
    pub session_id: String,
    #[serde(default)]
    pub slug: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub project_path: Option<String>,
}

// ─────────────────────────────────────────────────────────────
// Tests
// ─────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn test_data_path(filename: &str) -> std::path::PathBuf {
        let manifest_dir = env!("CARGO_MANIFEST_DIR");
        std::path::PathBuf::from(manifest_dir)
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("test-data")
            .join("jsonl")
            .join(filename)
    }

    #[test]
    fn test_parse_basic_session() {
        let path = test_data_path("sample-session-basic.jsonl");
        let session = parse_jsonl_file(&path, "/home/user/chronicle").unwrap();

        assert_eq!(
            session.source_session_id,
            "a1b2c3d4-5678-9abc-def0-111111111111"
        );
        assert_eq!(session.slug.as_deref(), Some("bold-purple-falcon"));
        assert!(!session.conversation.is_empty());
        assert!(session.started_at < session.ended_at);
        assert!(!session.is_ralph_iteration);
    }

    #[test]
    fn test_parse_tool_calls_extracted() {
        let path = test_data_path("sample-session-basic.jsonl");
        let session = parse_jsonl_file(&path, "/home/user/project").unwrap();

        // Should have extracted Read, Write, Edit, Bash tool calls
        let all_tools: Vec<&str> = session
            .conversation
            .iter()
            .flat_map(|m| m.tool_calls.iter())
            .map(|tc| tc.tool_name.as_str())
            .collect();

        assert!(all_tools.contains(&"Read"), "should have Read tool call");
        assert!(all_tools.contains(&"Write"), "should have Write tool call");
        assert!(all_tools.contains(&"Edit"), "should have Edit tool call");
        assert!(all_tools.contains(&"Bash"), "should have Bash tool call");
    }

    #[test]
    fn test_parse_file_changes() {
        let path = test_data_path("sample-session-basic.jsonl");
        let session = parse_jsonl_file(&path, "/home/user/project").unwrap();

        // Write to SearchBar.tsx → Created
        let created = session
            .files_changed
            .iter()
            .find(|f| f.path.contains("SearchBar"));
        assert!(created.is_some(), "should have SearchBar file change");
        assert_eq!(created.unwrap().change_type, ChangeType::Created);

        // Edit to SessionList.tsx → Modified
        let modified = session
            .files_changed
            .iter()
            .find(|f| f.path.contains("SessionList"));
        assert!(modified.is_some(), "should have SessionList file change");
        assert_eq!(modified.unwrap().change_type, ChangeType::Modified);
    }

    #[test]
    fn test_parse_file_reads() {
        let path = test_data_path("sample-session-basic.jsonl");
        let session = parse_jsonl_file(&path, "/home/user/project").unwrap();

        assert!(
            !session.files_read.is_empty(),
            "should have file reads"
        );
        let read = session
            .files_read
            .iter()
            .find(|f| f.path.contains("SessionList"));
        assert!(read.is_some(), "should have read SessionList.tsx");
    }

    #[test]
    fn test_parse_commands() {
        let path = test_data_path("sample-session-basic.jsonl");
        let session = parse_jsonl_file(&path, "/home/user/project").unwrap();

        assert!(!session.commands.is_empty(), "should have commands");
        let cargo_test = session
            .commands
            .iter()
            .find(|c| c.command.contains("cargo test"));
        assert!(cargo_test.is_some(), "should have cargo test command");
    }

    #[test]
    fn test_parse_compaction() {
        let path = test_data_path("sample-session-with-compaction.jsonl");
        let session = parse_jsonl_file(&path, "/home/user/project").unwrap();

        assert!(
            !session.compactions.is_empty(),
            "should have compaction events"
        );
        assert_eq!(session.compactions[0].trigger, CompactionTrigger::Auto);
        assert_eq!(session.compactions[0].pre_tokens, Some(167219));
    }

    #[test]
    fn test_parse_ralph_iteration() {
        let path = test_data_path("sample-ralph-iteration.jsonl");
        let session = parse_jsonl_file(&path, "/home/user/project").unwrap();

        assert!(session.is_ralph_iteration, "should detect Ralph iteration");
    }

    #[test]
    fn test_session_outcome_success() {
        let path = test_data_path("sample-session-basic.jsonl");
        let session = parse_jsonl_file(&path, "/home/user/project").unwrap();

        assert_eq!(
            session.outcome,
            SessionOutcome::Success,
            "session ending with passing cargo test should be Success"
        );
    }

    #[test]
    fn test_session_outcome_from_commands() {
        // Test: cargo test exit 0 → Success
        let commands = vec![CommandExecution {
            command: "cargo test".to_string(),
            exit_code: Some(0),
            stdout: None,
            stderr: None,
            timestamp: Utc::now(),
            duration_ms: None,
        }];
        assert_eq!(derive_session_outcome(&commands), SessionOutcome::Success);

        // Test: cargo test exit 1 → TestFailure
        let commands = vec![CommandExecution {
            command: "cargo test".to_string(),
            exit_code: Some(1),
            stdout: None,
            stderr: None,
            timestamp: Utc::now(),
            duration_ms: None,
        }];
        assert_eq!(
            derive_session_outcome(&commands),
            SessionOutcome::TestFailure
        );

        // Test: cargo build exit 1 → BuildFailure
        let commands = vec![CommandExecution {
            command: "cargo build".to_string(),
            exit_code: Some(1),
            stdout: None,
            stderr: None,
            timestamp: Utc::now(),
            duration_ms: None,
        }];
        assert_eq!(
            derive_session_outcome(&commands),
            SessionOutcome::BuildFailure
        );

        // Test: no commands → Incomplete
        assert_eq!(
            derive_session_outcome(&[]),
            SessionOutcome::Incomplete
        );

        // Test: non-test commands → Incomplete
        let commands = vec![CommandExecution {
            command: "ls -la".to_string(),
            exit_code: Some(0),
            stdout: None,
            stderr: None,
            timestamp: Utc::now(),
            duration_ms: None,
        }];
        assert_eq!(
            derive_session_outcome(&commands),
            SessionOutcome::Incomplete
        );
    }

    #[test]
    fn test_malformed_line_skipped() {
        let input = r#"{"type":"user","sessionId":"test-001","timestamp":"2026-03-15T10:00:00.000Z","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"Hello"}}
THIS IS NOT JSON
{"type":"assistant","sessionId":"test-001","timestamp":"2026-03-15T10:00:05.000Z","uuid":"a1","parentUuid":"u1","message":{"role":"assistant","content":[{"type":"text","text":"Hi!"}]}}"#;

        let cursor = Cursor::new(input.as_bytes());
        let session = parse_jsonl_reader(cursor, "/test").unwrap();

        // Should have parsed 2 records (skipping the malformed line)
        assert_eq!(session.conversation.len(), 2);
    }

    #[test]
    fn test_empty_file() {
        let cursor = Cursor::new(b"" as &[u8]);
        let session = parse_jsonl_reader(cursor, "/test").unwrap();
        assert_eq!(session.outcome, SessionOutcome::Unknown);
        assert!(session.conversation.is_empty());
    }

    #[test]
    fn test_user_content_string_vs_array() {
        // String content
        let input = r#"{"type":"user","sessionId":"t1","timestamp":"2026-03-15T10:00:00.000Z","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"Hello world"}}"#;
        let cursor = Cursor::new(input.as_bytes());
        let session = parse_jsonl_reader(cursor, "/test").unwrap();
        assert_eq!(session.conversation[0].text, "Hello world");

        // Array content
        let input = r#"{"type":"user","sessionId":"t1","timestamp":"2026-03-15T10:00:00.000Z","uuid":"u1","parentUuid":null,"message":{"role":"user","content":[{"type":"text","text":"Hello from array"}]}}"#;
        let cursor = Cursor::new(input.as_bytes());
        let session = parse_jsonl_reader(cursor, "/test").unwrap();
        assert_eq!(session.conversation[0].text, "Hello from array");
    }

    #[test]
    fn test_discussed_files_detection() {
        // The basic session mentions SearchBar in conversation
        let path = test_data_path("sample-session-basic.jsonl");
        let session = parse_jsonl_file(&path, "/home/user/project").unwrap();

        // SearchBar should be discussed (mentioned in tool calls and text)
        let searchbar = session
            .files_changed
            .iter()
            .find(|f| f.path.contains("SearchBar"));
        if let Some(fc) = searchbar {
            assert_eq!(
                fc.discussed_in_conversation,
                Some(true),
                "SearchBar should be discussed"
            );
        }
    }

    #[test]
    fn test_spec_reference_extraction() {
        let mut session = Session::new("test".to_string(), "/test".to_string());
        session.conversation.push(ConversationMessage {
            index: 0,
            source_uuid: "u1".to_string(),
            role: MessageRole::User,
            timestamp: Utc::now(),
            text: "Read spec: /specs/capture-jsonl-reader.md and implement".to_string(),
            tool_calls: vec![],
            is_compact_summary: false,
        });

        let refs = extract_spec_references(&session);
        assert!(refs.contains(&"/specs/capture-jsonl-reader.md".to_string()));
    }

    #[test]
    fn test_spec_aware_unexplained() {
        let mut session = Session::new("test".to_string(), "/test".to_string());
        session.files_changed.push(FileChange {
            path: "src/rusqlite_wrapper.rs".to_string(),
            change_type: ChangeType::Created,
            previous_path: None,
            lines_added: 10,
            lines_removed: 0,
            discussed_in_conversation: Some(false), // Not in conversation
        });

        let mut specs = HashMap::new();
        specs.insert(
            "/specs/session-storage.md".to_string(),
            "Use rusqlite for the SQLite layer. The rusqlite_wrapper module handles connections."
                .to_string(),
        );

        check_specs_for_files(&mut session, &specs);

        assert_eq!(
            session.files_changed[0].discussed_in_conversation,
            Some(true),
            "File mentioned in spec should be marked as discussed"
        );
    }

    #[test]
    fn test_continuation_detection() {
        let input = r#"{"type":"user","sessionId":"old-session-id","timestamp":"2026-03-15T10:00:00.000Z","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"continuing..."}}
{"type":"assistant","sessionId":"a1b2c3d4-5678-9abc-def0-111111111111","timestamp":"2026-03-15T10:00:05.000Z","uuid":"a1","parentUuid":"u1","message":{"role":"assistant","content":[{"type":"text","text":"OK"}]}}
{"type":"assistant","sessionId":"a1b2c3d4-5678-9abc-def0-111111111111","timestamp":"2026-03-15T10:00:10.000Z","uuid":"a2","parentUuid":"a1","message":{"role":"assistant","content":[{"type":"text","text":"Done"}]}}"#;

        let cursor = Cursor::new(input.as_bytes());
        let session = parse_jsonl_reader(cursor, "/test").unwrap();

        // The session ID should be the most common one
        assert_eq!(
            session.source_session_id,
            "a1b2c3d4-5678-9abc-def0-111111111111"
        );
        // Should detect the old session as a parent (if parseable as UUID)
        // old-session-id isn't a UUID, so parent_session_id remains None
        // but the continuation was detected
    }

    #[test]
    fn test_parse_produces_deterministic_session_id() {
        let input = r#"{"type":"user","sessionId":"sess-abc-123","timestamp":"2026-03-15T10:00:00.000Z","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"Hello"}}
{"type":"assistant","sessionId":"sess-abc-123","timestamp":"2026-03-15T10:00:05.000Z","uuid":"a1","parentUuid":"u1","message":{"role":"assistant","content":[{"type":"text","text":"Hi!"}]}}"#;

        let cursor1 = Cursor::new(input.as_bytes());
        let session1 = parse_jsonl_reader(cursor1, "/my/project").unwrap();

        let cursor2 = Cursor::new(input.as_bytes());
        let session2 = parse_jsonl_reader(cursor2, "/my/project").unwrap();

        assert_eq!(
            session1.id, session2.id,
            "parsing the same JSONL twice must produce the same session ID"
        );
        assert_eq!(session1.source_session_id, "sess-abc-123");
    }

    #[test]
    fn test_parse_different_sessions_get_different_ids() {
        let input_a = r#"{"type":"user","sessionId":"sess-aaa","timestamp":"2026-03-15T10:00:00.000Z","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"Hello"}}
{"type":"assistant","sessionId":"sess-aaa","timestamp":"2026-03-15T10:00:05.000Z","uuid":"a1","parentUuid":"u1","message":{"role":"assistant","content":[{"type":"text","text":"Hi!"}]}}"#;

        let input_b = r#"{"type":"user","sessionId":"sess-bbb","timestamp":"2026-03-15T10:00:00.000Z","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"Hello"}}
{"type":"assistant","sessionId":"sess-bbb","timestamp":"2026-03-15T10:00:05.000Z","uuid":"a1","parentUuid":"u1","message":{"role":"assistant","content":[{"type":"text","text":"Hi!"}]}}"#;

        let sa = parse_jsonl_reader(Cursor::new(input_a.as_bytes()), "/project").unwrap();
        let sb = parse_jsonl_reader(Cursor::new(input_b.as_bytes()), "/project").unwrap();

        assert_ne!(sa.id, sb.id, "different source sessions must produce different IDs");
    }

    #[test]
    fn test_progress_records_skipped() {
        let input = r#"{"type":"user","sessionId":"t1","timestamp":"2026-03-15T10:00:00.000Z","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"Hi"}}
{"type":"progress","sessionId":"t1","timestamp":"2026-03-15T10:00:02.000Z","uuid":"p1","content":"thinking..."}
{"type":"assistant","sessionId":"t1","timestamp":"2026-03-15T10:00:05.000Z","uuid":"a1","parentUuid":"u1","message":{"role":"assistant","content":[{"type":"text","text":"Hello!"}]}}"#;

        let cursor = Cursor::new(input.as_bytes());
        let session = parse_jsonl_reader(cursor, "/test").unwrap();

        // Should have 2 conversation messages (user + assistant), no progress
        assert_eq!(session.conversation.len(), 2);
    }
}
