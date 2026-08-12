//! Streaming JSONL parser for Claude Code session transcripts.
//!
//! Reads `.jsonl` files line-by-line via `BufReader`, extracts conversation
//! messages, tool calls, file changes, commands, compaction events, and
//! assembles them into a `Session`.

use std::collections::HashMap;
use std::io::BufRead;
use std::path::Path;

use chrono::{DateTime, Utc};
use serde_json::Value;
use uuid::Uuid;

use gurgeh_schema::{
    AgentTeamInfo, ChangeType, CommandExecution, CompactionEvent, CompactionTrigger,
    ConversationMessage, ExitCodeSource, FileAccess, FileChange, MessageRole, Session,
    SessionOutcome, SessionSource, SourceTool, TeamRole, ToolCall,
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
    /// The timestamp was unparseable and fell back to ingest-time
    /// `Utc::now()` (audit §5.3 / itw18-h5). Any such record poisons the
    /// session's time window — jj attribution must be skipped.
    timestamp_fell_back: bool,
    uuid: String,
    #[allow(
        dead_code,
        reason = "kept for schema completeness; the v3 event log reads parent_uuid, the session view does not"
    )]
    parent_uuid: Option<String>,
    logical_parent_uuid: Option<String>,
    message: Option<Value>,
    #[allow(
        dead_code,
        reason = "kept for schema completeness; unused by the session view"
    )]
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
/// Uses `BufReader` for streaming -- never reads entire file into memory.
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

/// Parse JSONL from any `BufRead` source.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::excessive_nesting,
    reason = "line_idx+1 counters bounded by file size; sequential guard chain"
)]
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

    Ok(assemble_session(&records, project_path, &warnings))
}

fn parse_raw_record(line: &str, line_num: usize) -> Result<RawRecord> {
    let v: Value = serde_json::from_str(line).map_err(|e| ReaderError::JsonParse {
        line: line_num,
        source: e,
    })?;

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
        "progress"
            | "file-history-snapshot"
            | "last-prompt"
            | "mode"
            | "ai-title"
            | "permission-mode"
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

    // Timestamp-fallback guard (audit §5.3): a missing/unparseable
    // timestamp falls back to `Utc::now()` so the record is still usable —
    // but the fabricated time must be remembered, because a session window
    // built from it would make `merge_jj_into_sessions` attribute unrelated
    // jj commits (bogus VCS-baseline unexplained-changes flags).
    let (timestamp, timestamp_fell_back) = match v
        .get("timestamp")
        .and_then(|t| t.as_str())
        .and_then(|t| t.parse::<DateTime<Utc>>().ok())
    {
        Some(ts) => (ts, false),
        None => (Utc::now(), true),
    };

    let uuid = v
        .get("uuid")
        .and_then(|u| u.as_str())
        .unwrap_or("")
        .to_string();

    let parent_uuid = v
        .get("parentUuid")
        .and_then(|p| p.as_str())
        .map(std::string::ToString::to_string);

    let logical_parent_uuid = v
        .get("logicalParentUuid")
        .and_then(|p| p.as_str())
        .map(std::string::ToString::to_string);

    let message = v.get("message").cloned();

    let subtype = v
        .get("subtype")
        .and_then(|s| s.as_str())
        .map(std::string::ToString::to_string);

    let content = v
        .get("content")
        .and_then(|c| c.as_str())
        .map(std::string::ToString::to_string);

    let is_compact_summary = v
        .get("isCompactSummary")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false);

    let cwd = v
        .get("cwd")
        .and_then(|c| c.as_str())
        .map(std::string::ToString::to_string);

    let slug = v
        .get("slug")
        .and_then(|s| s.as_str())
        .map(std::string::ToString::to_string);

    let compact_metadata = v.get("compactMetadata").cloned();

    Ok(RawRecord {
        record_type,
        subtype,
        session_id,
        timestamp,
        timestamp_fell_back,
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

#[allow(
    clippy::arithmetic_side_effects,
    clippy::excessive_nesting,
    clippy::too_many_lines,
    reason = "msg_index counter; sequential guard chain; one assembly pass over record kinds"
)]
fn assemble_session(records: &[RawRecord], project_path: &str, _warnings: &[String]) -> Session {
    // Determine the source session ID (most common sessionId field)
    let session_id = detect_session_id(records);
    let mut session = Session::new(session_id.clone(), project_path.to_string());

    // Merged denylist (defaults + this project's `.gurgeh/redaction.toml`)
    // for ingest-time minimization — built once per session parse.
    let deny_list = &crate::redaction::deny_list_for_project(project_path);

    // Extract slug and repo_root
    for rec in records {
        if rec.record_type == "system" && rec.subtype.is_none() {
            if let Some(ref s) = rec.slug {
                session.slug = Some(s.clone());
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

    // Timestamp-fallback guard (audit §5.3 / itw18-h5): any record whose
    // timestamp fell back to ingest-time `Utc::now()` makes the session's
    // time range fabricated — `merge_jj_into_sessions` skips such sessions
    // so the VCS-baseline unexplained-changes lane is never built on
    // garbage windows.
    session.timestamps_fell_back = records.iter().any(|r| r.timestamp_fell_back);

    // Build conversation messages and extract tool calls
    let mut messages = Vec::new();
    let mut all_tool_calls: Vec<ToolCall> = Vec::new();
    // Pre-pass: collect ALL tool_results before building messages. Results
    // arrive in the record AFTER their tool_use — same-pass collection
    // would pair almost nothing.
    let mut tool_results: HashMap<String, String> = HashMap::new();
    for rec in records {
        if matches!(rec.record_type.as_str(), "user" | "assistant") {
            if let Some(ref msg) = rec.message {
                if let Some(content) = msg.get("content") {
                    collect_tool_results(content, &mut tool_results);
                }
            }
        }
    }
    let mut commands: Vec<CommandExecution> = Vec::new();
    let mut files_read_map: HashMap<String, (u32, DateTime<Utc>)> = HashMap::new();
    let mut files_changed_map: HashMap<String, FileChange> = HashMap::new();
    let mut compactions: Vec<CompactionEvent> = Vec::new();
    let mut msg_index: usize = 0;

    for rec in records {
        match rec.record_type.as_str() {
            // Collapsed into a match guard (clippy collapsible_match, 1.95):
            // the remaining arms can't match "system" and the wildcard arm is
            // a no-op, so a failed guard falls through exactly like the old
            // inner `if` did.
            "system" if rec.subtype.as_deref() == Some("compact_boundary") => {
                let trigger = rec
                    .compact_metadata
                    .as_ref()
                    .and_then(|m| m.get("trigger"))
                    .and_then(|t| t.as_str())
                    .map_or(CompactionTrigger::Auto, |t| match t {
                        "manual" => CompactionTrigger::Manual,
                        _ => CompactionTrigger::Auto,
                    });

                let pre_tokens = rec
                    .compact_metadata
                    .as_ref()
                    .and_then(|m| m.get("preTokens"))
                    .and_then(serde_json::Value::as_u64);

                let last_msg_uuid = rec.logical_parent_uuid.clone().unwrap_or_default();

                compactions.push(CompactionEvent {
                    timestamp: rec.timestamp,
                    trigger,
                    pre_tokens,
                    last_message_uuid: last_msg_uuid,
                });
            }
            "user" | "assistant" => {
                let role = if rec.record_type == "user" {
                    MessageRole::User
                } else {
                    MessageRole::Assistant
                };

                let (text, tool_calls_in_msg) =
                    extract_message_content(rec.message.as_ref(), &rec.record_type);

                // Process tool calls (results were collected in the pre-pass)
                let mut paired_tool_calls = Vec::new();
                for tc in &tool_calls_in_msg {
                    let mut result = tc
                        .tool_use_id
                        .as_ref()
                        .and_then(|id| tool_results.get(id))
                        .cloned();

                    // Ingest-time minimization (redaction design §2a/RQ2):
                    // denylisted file bodies never reach ~/.gurgeh, even on
                    // retroactive ingest. Same matcher as capture.
                    let mut input = tc.input.clone();
                    crate::redaction::scrub_tool_call(
                        deny_list,
                        &tc.tool_name,
                        &mut input,
                        &mut result,
                    );

                    let paired = ToolCall {
                        tool_name: tc.tool_name.clone(),
                        input,
                        result: result.clone(),
                        duration_ms: tc.duration_ms,
                        failed: tc.failed,
                        tool_use_id: tc.tool_use_id.clone(),
                    };

                    // Extract file accesses
                    extract_file_access(
                        &paired.tool_name,
                        &paired.input,
                        rec.timestamp,
                        &mut files_read_map,
                    );

                    // Extract file changes
                    extract_file_change(&paired.tool_name, &paired.input, &mut files_changed_map);

                    // Extract commands
                    if let Some(cmd) = extract_command(
                        &paired.tool_name,
                        &paired.input,
                        result.as_deref(),
                        rec.timestamp,
                        paired.tool_use_id.clone(),
                    ) {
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
    session.commands.clone_from(&commands);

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

    session
}

/// Detect the primary session ID (most frequent sessionId across records).
#[allow(clippy::arithmetic_side_effects, reason = "bounded occurrence counter")]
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

#[allow(
    clippy::excessive_nesting,
    reason = "sequential guard chain; early-return refactor would obscure the record-type dispatch"
)]
fn extract_message_content(message: Option<&Value>, _record_type: &str) -> (String, Vec<ToolCall>) {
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
                    Some("tool_use") => {
                        let tool_name = block
                            .get("name")
                            .and_then(|n| n.as_str())
                            .unwrap_or("unknown")
                            .to_string();
                        let input = block
                            .get("input")
                            .cloned()
                            .unwrap_or(Value::Object(serde_json::Map::new()));

                        // Keep the tool_use id: it pairs results here and
                        // correlates hook-event spool entries at merge time.
                        let tool_use_id = block
                            .get("id")
                            .and_then(|id| id.as_str())
                            .filter(|id| !id.is_empty())
                            .map(str::to_string);

                        tool_calls.push(ToolCall {
                            tool_name,
                            input,
                            result: None,
                            duration_ms: None,
                            failed: None,
                            tool_use_id,
                        });
                    }
                    // Results are collected separately for pairing, and
                    // thinking blocks are skipped — no-ops.
                    _ => {}
                }
            }

            (text_parts.join("\n"), tool_calls)
        }
        _ => (String::new(), Vec::new()),
    }
}

/// Collect `tool_result` blocks from content for later pairing.
#[allow(
    clippy::excessive_nesting,
    reason = "sequential guard chain over JSON shapes"
)]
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

#[allow(
    clippy::arithmetic_side_effects,
    reason = "bounded line-count math on parsed strings"
)]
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
            let entry = map.entry(path.to_string()).or_insert((0, timestamp));
            entry.0 += 1;
            if timestamp < entry.1 {
                entry.1 = timestamp;
            }
        }
    }
}

#[allow(
    clippy::arithmetic_side_effects,
    clippy::cast_possible_truncation,
    reason = "u32 line counts from bounded strings; += accumulation cannot overflow a real transcript"
)]
fn extract_file_change(tool_name: &str, input: &Value, map: &mut HashMap<String, FileChange>) {
    match tool_name {
        "Write" | "write" => {
            if let Some(path) = input
                .get("file_path")
                .or_else(|| input.get("path"))
                .and_then(|p| p.as_str())
            {
                let content = input.get("content").and_then(|c| c.as_str()).unwrap_or("");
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

/// A whitespace-split bash token is only a plausible file path if it
/// survives this filter. Real-session audit (ITW-18) showed the naive
/// extraction flooding `files_changed` with unexpanded `$VAR`s, quoted
/// operands, comparison tokens (`=60%`, `1MiB`), globs, and `/dev` sinks.
/// Trailing command punctuation is stripped first: `> /tmp/x.log; echo`
/// targets `/tmp/x.log`, not `x.log;`.
fn sanitize_bash_path_token(tok: &str) -> Option<String> {
    let t = tok.trim_end_matches([';', ',']);
    if t.is_empty() || t.starts_with('-') {
        return None;
    }
    if t.contains([
        '$', '`', '"', '\'', '*', '?', '[', ']', '{', '}', '<', '>', '|', '&', '=', '(', ')',
    ]) {
        return None;
    }
    if t.starts_with("/dev/") {
        return None;
    }
    // Path-shaped only: a bare word ("Available", "1MiB") is a shell operand,
    // not a file the agent changed.
    if !t.contains('/') && !t.contains('.') {
        return None;
    }
    Some(t.to_string())
}

/// Extract file operations from bash commands (heuristic).
/// Covers: rm, mv, cp, touch, sed -i, and output redirects (> / >>).
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::excessive_nesting,
    reason = "token indices from find()/guarded scans over the command string; sequential guard chain"
)]
fn extract_bash_file_ops(cmd: &str, map: &mut HashMap<String, FileChange>) {
    let parts: Vec<&str> = cmd.split_whitespace().collect();
    if parts.is_empty() {
        return;
    }

    let mut insert = |path: &str, change_type: ChangeType, previous: Option<String>| {
        let Some(path) = sanitize_bash_path_token(path) else {
            return;
        };
        let previous = previous.and_then(|p| sanitize_bash_path_token(&p));
        map.entry(path.clone()).or_insert_with(|| FileChange {
            path,
            change_type,
            previous_path: previous,
            lines_added: 0,
            lines_removed: 0,
            discussed_in_conversation: None,
        });
    };

    match parts[0] {
        "rm" => {
            for p in &parts[1..] {
                if !p.starts_with('-') {
                    insert(p, ChangeType::Deleted, None);
                }
            }
        }
        "mv" if parts.len() >= 3 => {
            let from = parts[parts.len() - 2];
            let to = parts[parts.len() - 1];
            if !from.starts_with('-') && !to.starts_with('-') {
                insert(to, ChangeType::Renamed, Some(from.to_string()));
            }
        }
        "cp" if parts.len() >= 3 => {
            let to = parts[parts.len() - 1];
            if !to.starts_with('-') {
                insert(to, ChangeType::Created, None);
            }
        }
        "touch" => {
            for p in &parts[1..] {
                if !p.starts_with('-') {
                    insert(p, ChangeType::Created, None);
                }
            }
        }
        "sed" if parts.iter().any(|p| p.starts_with("-i")) => {
            // In-place edit: the file operand is conventionally last.
            if let Some(file) = parts.last().filter(|p| !p.starts_with('-')) {
                insert(file, ChangeType::Modified, None);
            }
        }
        _ => {}
    }

    // Output redirects apply to any command: `... > file` / `... >> file`.
    for window in parts.windows(2) {
        if window[0] == ">" || window[0] == ">>" {
            let target = window[1];
            if !target.starts_with('-') {
                let ct = if window[0] == ">" {
                    ChangeType::Created
                } else {
                    ChangeType::Modified
                };
                insert(target, ct, None);
            }
        }
    }
    // Attached form: `...command >file` / `>>file`.
    for p in &parts {
        if let Some(target) = p.strip_prefix(">>").or_else(|| p.strip_prefix('>')) {
            if !target.is_empty() && !target.starts_with('-') && !target.starts_with('>') {
                insert(target, ChangeType::Modified, None);
            }
        }
    }
}

// ─────────────────────────────────────────────────────────────
// Command extraction
// ─────────────────────────────────────────────────────────────

fn extract_command(
    tool_name: &str,
    input: &Value,
    result: Option<&str>,
    timestamp: DateTime<Utc>,
    tool_use_id: Option<String>,
) -> Option<CommandExecution> {
    if tool_name != "Bash" && tool_name != "bash" {
        return None;
    }

    let command = input.get("command").and_then(|c| c.as_str())?;

    // Try to parse exit code from result
    let exit_code = parse_exit_code_from_result(result);

    Some(CommandExecution {
        command: command.to_string(),
        exit_code,
        stdout: result.map(std::string::ToString::to_string),
        stderr: None,
        timestamp,
        duration_ms: None,
        exit_code_source: exit_code.map(|_| ExitCodeSource::Inferred),
        tool_use_id,
    })
}

/// Try to infer exit code from result text.
///
/// Failure patterns are checked FIRST: real failure output almost always also
/// contains success substrings (cargo prints "FAILED. 5 passed; 2 failed"), so
/// checking success first mislabels failing runs as green. A "failed" mention
/// with a zero count ("0 failed") is not a failure signal. Ambiguous output is
/// `None` (Unknown) — never assumed success.
fn parse_exit_code_from_result(result: Option<&str>) -> Option<i32> {
    let result = result?;
    let lower = result.to_lowercase();

    if lower.contains("error[")
        || lower.contains("error:")
        || lower.contains("test result: failed")
        || has_nonzero_failed_mention(&lower)
    {
        return Some(1);
    }

    if lower.contains("test result: ok")
        || lower.contains("passed")
        || lower.contains("no warnings")
    {
        return Some(0);
    }

    None
}

/// True if the text mentions "failed" in a way that indicates real failures:
/// either a preceding count greater than zero ("2 failed") or no count at all
/// ("test result: FAILED."). "0 failed" does not count.
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "bounded scan counters/indices over the lowered message"
)]
fn has_nonzero_failed_mention(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let mut search_from = 0;
    while let Some(rel) = lower[search_from..].find("failed") {
        let idx = search_from + rel;
        // Walk back over whitespace to the preceding token, then collect digits.
        let mut end = idx;
        while end > 0 && bytes[end - 1].is_ascii_whitespace() {
            end -= 1;
        }
        let mut start = end;
        while start > 0 && bytes[start - 1].is_ascii_digit() {
            start -= 1;
        }
        if start == end {
            // No numeric count before "failed" (e.g. "test result: failed.")
            return true;
        }
        if lower[start..end].parse::<u64>().map_or(true, |n| n > 0) {
            return true;
        }
        search_from = idx + "failed".len();
    }
    false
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

#[allow(
    clippy::arithmetic_side_effects,
    clippy::excessive_nesting,
    reason = "bounded counters; sequential guard chain"
)]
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

/// Derive `SessionOutcome` from the last test/build command exit code.
pub fn derive_session_outcome(commands: &[CommandExecution]) -> SessionOutcome {
    if commands.is_empty() {
        return SessionOutcome::Incomplete;
    }

    // Find last test command
    let last_test = commands.iter().rev().find(|c| is_test_command(&c.command));

    if let Some(cmd) = last_test {
        return match cmd.exit_code {
            Some(0) => SessionOutcome::Success,
            Some(_) => SessionOutcome::TestFailure,
            None => SessionOutcome::Unknown,
        };
    }

    // Find last build command
    let last_build = commands.iter().rev().find(|c| is_build_command(&c.command));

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

/// Mark `files_changed` with `discussed_in_conversation`.
///
/// "Discussed" means the file was mentioned in the conversation prose or was
/// the explicit target of a NON-mutating tool call (Read/Grep/...). A mutating
/// call (Edit/Write/Bash) must never explain the very file it changed — that
/// would make the unexplained-changes flag self-defeating. Matching is
/// path-suffix aware: a fully-qualified mention of a *different* file with the
/// same name does not count, and substrings inside longer tokens don't count.
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "bounded counters over session fields"
)]
fn mark_discussed_files(session: &mut Session) {
    let haystack = discussed_haystack(session);
    for file_change in &mut session.files_changed {
        file_change.discussed_in_conversation =
            Some(text_mentions_path(&haystack, &file_change.path));
    }
}

/// The text a reviewer can attribute changes to: conversation prose plus the
/// explicit targets of NON-mutating tool calls (Read/Grep/...). A mutating
/// call (Edit/Write/Bash) must never explain the very file it changed — that
/// would make the unexplained-changes flag self-defeating.
pub(crate) fn discussed_haystack(session: &Session) -> String {
    let mut haystack = String::new();
    for m in &session.conversation {
        haystack.push_str(&m.text);
        haystack.push('\n');
    }
    for msg in &session.conversation {
        for tc in &msg.tool_calls {
            let mutating = matches!(
                tc.tool_name.as_str(),
                "Write" | "write" | "Edit" | "edit" | "Bash" | "bash"
            );
            if mutating {
                continue;
            }
            if let Some(path) = tc.input.get("file_path").and_then(|p| p.as_str()) {
                haystack.push_str(path);
                haystack.push('\n');
            }
        }
    }
    haystack
}

/// Path-suffix-aware mention check.
///
/// An occurrence of the file's name in `text` counts only if (a) it sits at
/// the end of its surrounding path-like token (so "config.rs" inside
/// "reconfig.rsync" doesn't count), and (b) the token's path components are a
/// mutual suffix of the target path's components (so "crates/x/src/lib.rs"
/// doesn't explain "y/src/lib.rs", while a bare "lib.rs" explains either).
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "indices derive from find() plus guarded while loops (tok_start>0, tok_end<len); audit §1.4 verified this class safe"
)]
pub(crate) fn text_mentions_path(text: &str, path: &str) -> bool {
    let filename = Path::new(path)
        .file_name()
        .and_then(|f| f.to_str())
        .unwrap_or(path);
    if filename.is_empty() {
        return false;
    }
    let path_components: Vec<&str> = path.split('/').filter(|c| !c.is_empty()).collect();
    let bytes = text.as_bytes();
    let is_path_char = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-');

    let mut from = 0;
    while let Some(rel) = text[from..].find(filename) {
        let idx = from + rel;
        let end = idx + filename.len();

        let mut tok_start = idx;
        while tok_start > 0 && is_path_char(bytes[tok_start - 1]) {
            tok_start -= 1;
        }
        let mut tok_end = end;
        while tok_end < bytes.len() && is_path_char(bytes[tok_end]) {
            tok_end += 1;
        }

        // The filename must terminate its token; otherwise this is a substring
        // of a longer name (e.g. "config.rs" inside "reconfig.rsync").
        if tok_end == end {
            let token = &text[tok_start..tok_end];
            let tok_components: Vec<&str> = token.split('/').filter(|c| !c.is_empty()).collect();
            let k = tok_components.len().min(path_components.len());
            if k > 0
                && tok_components[tok_components.len() - k..]
                    == path_components[path_components.len() - k..]
            {
                return true;
            }
        }
        from = end;
    }

    // Humans discuss files by stem ("Created SearchBar component" explains
    // SearchBar.tsx). A stem mention counts only when the surrounding token is
    // exactly the stem — "SearchBarContainer" is not a mention of SearchBar.
    let stem = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    if stem.len() >= 3 && stem != filename {
        let mut from = 0;
        while let Some(rel) = text[from..].find(stem) {
            let idx = from + rel;
            let end = idx + stem.len();
            let boundary_before = idx == 0 || !is_path_char(bytes[idx - 1]);
            let boundary_after = end == bytes.len() || !is_path_char(bytes[end]);
            if boundary_before && boundary_after {
                return true;
            }
            from = end;
        }
    }
    false
}

/// Enhanced unexplained detection: also check referenced spec files.
/// Call this after initial parsing to layer in spec-based detection.
pub fn check_specs_for_files<S: std::hash::BuildHasher>(
    session: &mut Session,
    spec_contents: &std::collections::HashMap<String, String, S>,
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
#[allow(
    clippy::excessive_nesting,
    reason = "sequential guard chain over JSON shapes"
)]
pub fn extract_spec_references(session: &Session) -> Vec<String> {
    let mut refs = Vec::new();
    for msg in &session.conversation {
        // Check message text
        extract_spec_paths_from_text(&msg.text, &mut refs);

        // Check tool call file paths
        for tc in &msg.tool_calls {
            if let Some(path) = tc.input.get("file_path").and_then(|p| p.as_str()) {
                if (path.contains("/specs/") || path.to_ascii_lowercase().ends_with(".md"))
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
        if clean.contains("/specs/")
            && clean.to_ascii_lowercase().ends_with(".md")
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
pub fn read_sessions_index(index_path: &Path) -> Result<HashMap<String, SessionIndexEntry>> {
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
#[allow(
    clippy::indexing_slicing,
    reason = "test fixtures with known shapes — positional assertion idiom"
)]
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
        let session = parse_jsonl_file(&path, "/home/user/gurgeh").unwrap();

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
    fn test_parse_retains_tool_use_ids_for_hook_correlation() {
        let path = test_data_path("sample-session-basic.jsonl");
        let session = parse_jsonl_file(&path, "/home/user/project").unwrap();

        // Every tool call keeps its transcript tool_use id...
        let bash_call = session
            .conversation
            .iter()
            .flat_map(|m| m.tool_calls.iter())
            .find(|tc| tc.tool_name == "Bash")
            .expect("fixture has a Bash tool call");
        assert_eq!(bash_call.tool_use_id.as_deref(), Some("toolu_bash_001"));

        // ...WITHOUT leaking the internal pairing marker into the input.
        for tc in session
            .conversation
            .iter()
            .flat_map(|m| m.tool_calls.iter())
        {
            assert!(
                tc.input.get("__tool_use_id__").is_none(),
                "internal pairing marker must not appear in stored input: {:?}",
                tc.input
            );
        }

        // CommandExecutions carry the id of the Bash call they came from.
        let cmd = session
            .commands
            .iter()
            .find(|c| c.command.contains("cargo test"))
            .expect("fixture has a cargo test command");
        assert_eq!(cmd.tool_use_id.as_deref(), Some("toolu_bash_001"));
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

        assert!(!session.files_read.is_empty(), "should have file reads");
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
        assert_eq!(session.compactions[0].pre_tokens, Some(167_219));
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
            exit_code_source: None,
            tool_use_id: None,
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
            exit_code_source: None,
            tool_use_id: None,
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
            exit_code_source: None,
            tool_use_id: None,
        }];
        assert_eq!(
            derive_session_outcome(&commands),
            SessionOutcome::BuildFailure
        );

        // Test: no commands → Incomplete
        assert_eq!(derive_session_outcome(&[]), SessionOutcome::Incomplete);

        // Test: non-test commands → Incomplete
        let commands = vec![CommandExecution {
            command: "ls -la".to_string(),
            exit_code: Some(0),
            stdout: None,
            stderr: None,
            timestamp: Utc::now(),
            duration_ms: None,
            exit_code_source: None,
            tool_use_id: None,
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

    // ─────────────────────────────────────────────────────────────
    // Timestamp-fallback guard (audit §5.3 / itw18-h5)
    // ─────────────────────────────────────────────────────────────

    #[test]
    fn test_unparseable_timestamp_sets_fallback_guard_flag() {
        // itw18-h5: a transcript (the jdk17 case) parsed with no usable
        // timestamps; started_at/ended_at fell back to ingest-time now() — a
        // ~2ms window + 60s grace that matched gurgeh's own ingest probe
        // amending `@`, a bogus VCS attribution. The session must carry the
        // fallback fact so merge_jj_into_sessions skips jj window extraction.
        let input = r#"{"type":"user","sessionId":"t1","timestamp":"NOT-A-DATE","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"hi"}}
{"type":"assistant","sessionId":"t1","timestamp":"2026-03-15T10:00:05.000Z","uuid":"a1","parentUuid":"u1","message":{"role":"assistant","content":"hello"}}"#;
        let cursor = Cursor::new(input.as_bytes());
        let session = parse_jsonl_reader(cursor, "/test").unwrap();
        assert!(
            session.timestamps_fell_back,
            "any unparseable record timestamp must set the guard flag"
        );
    }

    #[test]
    fn test_missing_timestamp_field_sets_fallback_guard_flag() {
        // Same guard when the field is absent entirely (not just unparseable).
        let input = r#"{"type":"user","sessionId":"t1","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"hi"}}"#;
        let cursor = Cursor::new(input.as_bytes());
        let session = parse_jsonl_reader(cursor, "/test").unwrap();
        assert!(session.timestamps_fell_back);
    }

    #[test]
    fn test_parseable_timestamps_do_not_set_fallback_guard_flag() {
        let input = r#"{"type":"user","sessionId":"t1","timestamp":"2026-03-15T10:00:00.000Z","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"hi"}}
{"type":"assistant","sessionId":"t1","timestamp":"2026-03-15T10:00:05.000Z","uuid":"a1","parentUuid":"u1","message":{"role":"assistant","content":"hello"}}"#;
        let cursor = Cursor::new(input.as_bytes());
        let session = parse_jsonl_reader(cursor, "/test").unwrap();
        assert!(
            !session.timestamps_fell_back,
            "fully parseable timestamps must leave the guard flag clear"
        );
        assert!(session.started_at < session.ended_at);
    }

    #[test]
    fn test_timestampless_metadata_records_do_not_set_fallback_guard_flag() {
        // Claude Code emits `mode`, `ai-title` and `permission-mode` records
        // with no `timestamp` field at all — routinely as the FIRST line of a
        // transcript. They carry no conversation data, so they are skipped at
        // parse time; treating them as fallbacks would switch off jj
        // attribution (and the VCS-baseline tier) for ordinary sessions.
        let input = r#"{"type":"mode","mode":"normal","sessionId":"t1"}
{"type":"permission-mode","mode":"acceptEdits","sessionId":"t1"}
{"type":"user","sessionId":"t1","timestamp":"2026-03-15T10:00:00.000Z","uuid":"u1","parentUuid":null,"message":{"role":"user","content":"hi"}}
{"type":"ai-title","title":"Some title","sessionId":"t1"}
{"type":"assistant","sessionId":"t1","timestamp":"2026-03-15T10:00:05.000Z","uuid":"a1","parentUuid":"u1","message":{"role":"assistant","content":"hello"}}"#;
        let cursor = Cursor::new(input.as_bytes());
        let session = parse_jsonl_reader(cursor, "/test").unwrap();

        assert!(
            !session.timestamps_fell_back,
            "timestamp-less metadata records must not trip the fallback guard"
        );
        assert_eq!(session.conversation.len(), 2);
        assert_eq!(
            session.started_at,
            "2026-03-15T10:00:00.000Z".parse::<DateTime<Utc>>().unwrap(),
            "started_at must come from the first real record, not now()"
        );
        assert_eq!(
            session.ended_at,
            "2026-03-15T10:00:05.000Z".parse::<DateTime<Utc>>().unwrap()
        );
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

        assert_ne!(
            sa.id, sb.id,
            "different source sessions must produce different IDs"
        );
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

    // ── Unexplained-changes semantics (correctness gate CG3) ──

    fn session_with_change(prose: &str, tool_calls: Vec<ToolCall>, changed_path: &str) -> Session {
        let mut s = Session::new("t".to_string(), "/project".to_string());
        s.conversation.push(ConversationMessage {
            index: 0,
            source_uuid: "u1".to_string(),
            role: MessageRole::User,
            timestamp: Utc::now(),
            text: prose.to_string(),
            tool_calls,
            is_compact_summary: false,
        });
        s.files_changed.push(FileChange {
            path: changed_path.to_string(),
            change_type: ChangeType::Modified,
            previous_path: None,
            lines_added: 1,
            lines_removed: 0,
            discussed_in_conversation: None,
        });
        s
    }

    #[test]
    fn test_edit_tool_call_does_not_explain_its_own_file() {
        // The deck's demo case: .env modified, never mentioned in conversation.
        // The Edit call that changed it must not mark it "discussed".
        let edit_call = ToolCall {
            tool_name: "Edit".to_string(),
            input: serde_json::json!({"file_path": ".env", "old_string": "A=1", "new_string": "A=2"}),
            result: Some("File .env updated successfully".to_string()),
            duration_ms: None,
            failed: None,
            tool_use_id: None,
        };
        let mut s = session_with_change("Refactor auth to JWT, use RS256", vec![edit_call], ".env");
        mark_discussed_files(&mut s);
        assert_eq!(
            s.files_changed[0].discussed_in_conversation,
            Some(false),
            ".env was never mentioned in conversation — its own Edit call must not explain it"
        );
    }

    #[test]
    fn test_prose_mention_explains_file() {
        let mut s = session_with_change("Please update .env with the new key", vec![], ".env");
        mark_discussed_files(&mut s);
        assert_eq!(s.files_changed[0].discussed_in_conversation, Some(true));
    }

    #[test]
    fn test_read_tool_on_file_explains_it() {
        // A file the agent explicitly Read (non-mutating tool) is visible/attributable.
        let read_call = ToolCall {
            tool_name: "Read".to_string(),
            input: serde_json::json!({"file_path": "src/config.rs"}),
            result: Some("(file contents)".to_string()),
            duration_ms: None,
            failed: None,
            tool_use_id: None,
        };
        let mut s = session_with_change("Fix startup", vec![read_call], "src/config.rs");
        mark_discussed_files(&mut s);
        assert_eq!(s.files_changed[0].discussed_in_conversation, Some(true));
    }

    #[test]
    fn test_filename_substring_does_not_false_explain() {
        // "reconfig.rsync" contains "config.rs" as a substring — not a mention.
        let mut s = session_with_change("Set up reconfig.rsync mirroring", vec![], "config.rs");
        mark_discussed_files(&mut s);
        assert_eq!(
            s.files_changed[0].discussed_in_conversation,
            Some(false),
            "substring inside another token must not count as a mention"
        );
    }

    #[test]
    fn test_path_suffix_mismatch_does_not_explain_different_file_same_name() {
        // Conversation mentions crates/x/src/lib.rs; the changed file is y/src/lib.rs.
        let mut s = session_with_change(
            "Edit crates/x/src/lib.rs to add the export",
            vec![],
            "y/src/lib.rs",
        );
        mark_discussed_files(&mut s);
        assert_eq!(
            s.files_changed[0].discussed_in_conversation,
            Some(false),
            "a fully-qualified mention of a DIFFERENT lib.rs must not explain this one"
        );
    }

    #[test]
    fn test_bare_filename_mention_explains_file() {
        let mut s = session_with_change(
            "Now update lib.rs with the new module",
            vec![],
            "y/src/lib.rs",
        );
        mark_discussed_files(&mut s);
        assert_eq!(s.files_changed[0].discussed_in_conversation, Some(true));
    }

    #[test]
    fn test_parent_dir_name_alone_does_not_explain() {
        // "src" appearing in prose must not explain every file under src/.
        let mut s =
            session_with_change("The src layout looks fine", vec![], "src/secret_helper.rs");
        mark_discussed_files(&mut s);
        assert_eq!(s.files_changed[0].discussed_in_conversation, Some(false));
    }

    #[test]
    fn test_stem_mention_in_prose_explains_file() {
        // "Created SearchBar component" explains SearchBar.tsx — humans discuss
        // files by stem, not extension.
        let mut s = session_with_change(
            "Done. Created SearchBar component, integrated into SessionList.",
            vec![],
            "src/components/SearchBar.tsx",
        );
        mark_discussed_files(&mut s);
        assert_eq!(s.files_changed[0].discussed_in_conversation, Some(true));
    }

    #[test]
    fn test_stem_inside_longer_identifier_does_not_explain() {
        let mut s = session_with_change(
            "Renamed SearchBarContainer for clarity",
            vec![],
            "src/components/SearchBar.tsx",
        );
        mark_discussed_files(&mut s);
        assert_eq!(
            s.files_changed[0].discussed_in_conversation,
            Some(false),
            "stem inside a longer identifier is not a mention of this file"
        );
    }

    #[test]
    fn test_bash_sed_inplace_detected_as_file_change() {
        let mut map = HashMap::new();
        extract_bash_file_ops("sed -i '' s/a/b/ src/config.rs", &mut map);
        assert!(
            map.contains_key("src/config.rs"),
            "sed -i must register a modification"
        );
        assert_eq!(map["src/config.rs"].change_type, ChangeType::Modified);
    }

    #[test]
    fn test_bash_redirect_detected_as_file_change() {
        let mut map = HashMap::new();
        extract_bash_file_ops("echo hello > out.txt", &mut map);
        assert!(
            map.contains_key("out.txt"),
            "output redirect must register a change"
        );
        let mut map2 = HashMap::new();
        extract_bash_file_ops("cargo test >> logs/test.log", &mut map2);
        assert!(map2.contains_key("logs/test.log"));
    }

    #[test]
    fn test_bash_cp_and_touch_detected() {
        let mut map = HashMap::new();
        extract_bash_file_ops("cp template.toml config.toml", &mut map);
        assert!(map.contains_key("config.toml"), "cp target must register");
        let mut map2 = HashMap::new();
        extract_bash_file_ops("touch marker.txt", &mut map2);
        assert!(map2.contains_key("marker.txt"), "touch must register");
    }

    #[test]
    fn test_bash_rm_with_flags_detected() {
        let mut map = HashMap::new();
        extract_bash_file_ops("rm -rf build/ cache.db", &mut map);
        assert!(
            map.contains_key("cache.db"),
            "rm -rf targets must register as deletions"
        );
        assert_eq!(map["cache.db"].change_type, ChangeType::Deleted);
    }

    #[test]
    fn test_bash_extraction_rejects_shell_garbage_tokens() {
        // Every one of these is a real token the ITW-18 audit found flag-
        // flooding real prompts: unexpanded variables, quoted operands,
        // comparison tokens, /dev sinks, globs, and bare words are not files.
        let mut map = HashMap::new();
        extract_bash_file_ops(r#"gen-report > "$OUT_FILE""#, &mut map);
        extract_bash_file_ops("run 2>&1 > $LOG", &mut map);
        extract_bash_file_ops("cmd > /dev/null", &mut map);
        extract_bash_file_ops("cmd > /dev/null; echo done", &mut map);
        extract_bash_file_ops("ls > ni-*.png", &mut map);
        extract_bash_file_ops("check --min >=60%", &mut map);
        extract_bash_file_ops("filter --limit >1MiB", &mut map);
        extract_bash_file_ops(r#"[ "$s" > Available ]"#, &mut map);
        extract_bash_file_ops(r#"touch "$MARKER""#, &mut map);
        extract_bash_file_ops("rm -f $TMPFILE", &mut map);
        assert!(
            map.is_empty(),
            "shell-syntax tokens must not register as file changes, got: {:?}",
            map.keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_bash_redirect_target_survives_trailing_semicolon() {
        // `> /tmp/x.log; echo done` writes /tmp/x.log — the shell separator
        // glued to the token must not corrupt the captured path.
        let mut map = HashMap::new();
        extract_bash_file_ops("cargo test > /tmp/out.txt; echo done", &mut map);
        assert!(
            map.contains_key("/tmp/out.txt"),
            "trailing semicolon must be stripped from the redirect target, got: {:?}",
            map.keys().collect::<Vec<_>>()
        );
    }

    #[test]
    fn test_cargo_failure_output_with_passed_substring_is_failure() {
        // Real cargo failure output always contains "passed" — must not parse as success.
        let result =
            "test result: FAILED. 5 passed; 2 failed; 0 ignored; 0 measured; 0 filtered out";
        assert_eq!(parse_exit_code_from_result(Some(result)), Some(1));
    }

    #[test]
    fn test_pytest_failure_summary_is_failure() {
        let result = "==== 2 failed, 17 passed in 3.21s ====";
        assert_eq!(parse_exit_code_from_result(Some(result)), Some(1));
    }

    #[test]
    fn test_pure_success_output_is_success() {
        let result = "test result: ok. 292 passed; 0 failed; 0 ignored";
        assert_eq!(parse_exit_code_from_result(Some(result)), Some(0));
    }

    #[test]
    fn test_jest_all_passing_is_success() {
        let result = "Tests: 42 passed, 42 total\nSnapshots: 0 total";
        assert_eq!(parse_exit_code_from_result(Some(result)), Some(0));
    }

    #[test]
    fn test_ambiguous_output_is_unknown_not_success() {
        // Neither clear success nor clear failure → None (Unknown), never Success.
        let result = "Compiling gurgeh-reader v0.1.0\nwarning: unused variable `x`";
        assert_eq!(parse_exit_code_from_result(Some(result)), None);
    }

    #[test]
    fn test_zero_failed_count_is_not_failure() {
        // "0 failed" contains the substring "failed" — must not parse as failure.
        let result = "test result: ok. 10 passed; 0 failed; 0 ignored; finished in 0.02s";
        assert_eq!(parse_exit_code_from_result(Some(result)), Some(0));
    }
}
