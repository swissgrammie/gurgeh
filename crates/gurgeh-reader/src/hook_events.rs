//! Hook-event spool reading and merging into Sessions.
//!
//! `gurgeh hook-handler` (gurgeh-cli) spools raw Claude Code hook payloads to
//! `~/.gurgeh/events/<uuidv5-session-id>.jsonl`, one enveloped JSON line per
//! event. This module is the ingest-side counterpart: it reads a session's
//! spool and merges the observed-execution facts into the transcript-derived
//! `Session` (design: docs/plans/2026-07-02-hooks-capture-spike-design.md,
//! §Merge semantics).
//!
//! Principles:
//! - **Transcript = conversation truth; spool = observed-execution truth.**
//!   Where they disagree, observed wins (`ExitCodeSource::Observed` overwrites
//!   an inferred exit code even when the values differ).
//! - Corrupt spool lines and unmatched events are counted, never dropped and
//!   never an error — capture must not be able to break ingest.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use gurgeh_schema::{ExitCodeSource, Session};

/// One enveloped hook event, as written by the spool writer:
/// `{"received_at": <RFC3339>, "hook_event": <event>, "payload": <verbatim>}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookEvent {
    pub received_at: DateTime<Utc>,
    /// The wire name — the spool JSON format documents `hook_event` as the
    /// key (see the struct doc); rename the format first, then the field.
    #[allow(
        clippy::struct_field_names,
        reason = "wire name in the spool JSON format"
    )]
    pub hook_event: String,
    pub payload: Value,
}

/// The result of reading a spool file: parsed events plus the count of lines
/// that could not be parsed (skipped, never fatal).
#[derive(Debug, Default)]
pub struct SpoolRead {
    /// The spool file this was read from (recorded in the merge summary).
    pub path: PathBuf,
    pub events: Vec<HookEvent>,
    pub corrupt_lines: usize,
}

/// What `merge_hook_events` did: `matched` / `unmatched` count the
/// correlation-eligible events (`PostToolUse` / `PostToolUseFailure`);
/// `corrupt_lines` is carried through from the spool read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MergeReport {
    pub matched: usize,
    pub unmatched: usize,
    pub corrupt_lines: usize,
}

/// Read a session's spool file. A missing file is an empty spool; corrupt
/// lines are skipped and counted. Never errors.
// counters below are bounded by spool line count.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "bounded line counters over the spool file"
)]
pub fn read_spool(path: &Path) -> SpoolRead {
    let mut spool = SpoolRead {
        path: path.to_path_buf(),
        ..SpoolRead::default()
    };
    let Ok(contents) = std::fs::read_to_string(path) else {
        return spool; // missing/unreadable file = empty spool, never an error
    };
    for line in contents.lines() {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<HookEvent>(line) {
            Ok(event) => spool.events.push(event),
            Err(_) => spool.corrupt_lines += 1,
        }
    }
    spool
}

/// Merge spooled hook events into a transcript-derived session.
///
/// Correlation runs per event, in confidence order (design §Merge semantics):
/// 1. `tool_use_id` from the payload (both `tool_use_id` and `toolUseId`
///    spellings — the empirical spike confirms which one is real) against the
///    ids the transcript parser retained.
/// 2. Fallback: `(tool_name, tool_input.command, occurrence-order)` — the Nth
///    spool event with a given key matches the Nth transcript entry with it.
///
/// On a match for Bash the observed exit code (see [`apply_observed_output`]
/// for how it is extracted from real payloads) OVERWRITES any inferred exit
/// code (even on disagreement — the hook saw the real execution);
/// `stderr`/`duration_ms` only fill in blanks. `PostToolUseFailure` marks the
/// matching `ToolCall.failed`. Everything else is counted only.
// conversation/commands indexing below: every index comes from a Matcher
// scan over the very same vectors (enumerate over conversation/commands), so
// the hits are in-bounds by construction.
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    reason = "matcher-derived indices over the same conversation/commands vectors — in-bounds by construction; bounded counters"
)]
pub fn merge_hook_events(session: &mut Session, spool: &SpoolRead) -> MergeReport {
    let mut counts: HashMap<String, u64> = HashMap::new();
    let mut matched = 0usize;
    let mut unmatched = 0usize;
    let mut observed_applied = false;

    // ONE matcher for both event types: PostToolUse and PostToolUseFailure
    // must consume occurrence slots from the same state, or a failure event
    // for the 2nd occurrence of a repeated command lands on the 1st.
    let mut correlator = Matcher::new(session);

    for event in &spool.events {
        *counts.entry(event.hook_event.clone()).or_insert(0) += 1;

        // Lifecycle events (session-start, user-prompt-submit, stop,
        // session-end, ...) have no transcript counterpart to correlate; they
        // appear in the per-event counts only. Correlation-eligible events:
        let kind = normalize_event_name(&event.hook_event);
        if !matches!(kind.as_str(), "posttooluse" | "posttoolusefailure") {
            continue;
        }
        match correlator.correlate(&event.payload) {
            Some(hit) => {
                if kind == "posttoolusefailure" {
                    session.conversation[hit.msg].tool_calls[hit.tool_call].failed = Some(true);
                }
                // Either event type may carry observed execution facts for a
                // Bash command (a failed command still has a real exit code).
                if let Some(cmd_idx) = hit.command {
                    observed_applied |= apply_observed_output(
                        &mut session.commands[cmd_idx],
                        &event.payload,
                        kind == "posttoolusefailure",
                    );
                }
                matched += 1;
            }
            None => unmatched += 1,
        }
    }

    // Observed exit codes may change what the session outcome should be —
    // the merge owns keeping session.outcome consistent, not its callers.
    if observed_applied {
        session.outcome = crate::jsonl::derive_session_outcome(&session.commands);
    }

    let summary = serde_json::json!({
        "counts": counts,
        "spool_path": spool.path.to_string_lossy(),
        "matched": matched,
        "unmatched": unmatched,
        "corrupt_lines": spool.corrupt_lines,
    });
    match session.source_meta.as_object_mut() {
        Some(meta) => {
            meta.insert("hook_events_summary".to_string(), summary);
        }
        None => {
            session.source_meta = serde_json::json!({ "hook_events_summary": summary });
        }
    }

    MergeReport {
        matched,
        unmatched,
        corrupt_lines: spool.corrupt_lines,
    }
}

// ── payload field access (tolerant of spelling variants) ───────────

/// `tool_use_id` from a hook payload — both `snake_case` and camelCase are
/// accepted (the Agent SDK documents camelCase; shell-hook docs are silent,
/// the Task-7 spike settles it empirically).
fn payload_tool_use_id(payload: &Value) -> Option<&str> {
    payload
        .get("tool_use_id")
        .or_else(|| payload.get("toolUseId"))
        .and_then(Value::as_str)
}

fn payload_tool_name(payload: &Value) -> Option<&str> {
    payload
        .get("tool_name")
        .or_else(|| payload.get("toolName"))
        .and_then(Value::as_str)
}

fn payload_command(payload: &Value) -> Option<&str> {
    payload
        .get("tool_input")
        .or_else(|| payload.get("toolInput"))
        .and_then(|input| input.get("command"))
        .and_then(Value::as_str)
}

/// `tool_output` (design-doc name) or `tool_response` (hooks-doc name).
fn payload_tool_output(payload: &Value) -> Option<&Value> {
    payload
        .get("tool_output")
        .or_else(|| payload.get("tool_response"))
}

/// Write the observed execution facts onto a matched Bash command. The
/// observed exit code is authoritative: it overwrites an inferred one even
/// when they disagree. `stderr`/`duration_ms` only fill in blanks (the
/// transcript may legitimately hold richer text). Returns whether an
/// observed exit code was applied (the caller re-derives the session
/// outcome when any was).
///
/// Exit-code extraction, in order (real shapes per the Task-7 empirical
/// addendum in the design doc — Claude Code 2.1.198 never sends a numeric
/// `exit_code` field):
/// 1. Explicit `exit_code`/`exitCode` inside `tool_output`/`tool_response`
///    (the shape the docs described; kept in case a version ships it).
/// 2. Failure event: parse `error: "Exit code N"` — nonzero Bash exits fire
///    `PostToolUseFailure` with the code embedded in that string. Skipped when
///    `is_interrupt` is true (a user interrupt is not a command exit).
/// 3. Success event: a `tool_response` object with `interrupted != true` on
///    the `PostToolUse` channel IS the observation of exit 0.
fn apply_observed_output(
    cmd: &mut gurgeh_schema::CommandExecution,
    payload: &Value,
    is_failure_event: bool,
) -> bool {
    let output = payload_tool_output(payload);

    let explicit = output.and_then(|o| {
        o.get("exit_code")
            .or_else(|| o.get("exitCode"))
            .and_then(Value::as_i64)
    });
    let exit_code = explicit.or_else(|| {
        if is_failure_event {
            if payload.get("is_interrupt").and_then(Value::as_bool) == Some(true) {
                return None;
            }
            payload
                .get("error")
                .and_then(Value::as_str)
                .and_then(parse_exit_code_error)
        } else {
            // A tool_response on the success channel that wasn't interrupted
            // means the command completed with exit 0.
            let interrupted = output
                .and_then(|o| o.get("interrupted"))
                .and_then(Value::as_bool)
                .unwrap_or(false);
            (output.is_some() && !interrupted).then_some(0)
        }
    });

    let applied = if let Some(code) = exit_code {
        cmd.exit_code = Some(i32::try_from(code).unwrap_or(i32::MAX));
        cmd.exit_code_source = Some(ExitCodeSource::Observed);
        true
    } else {
        false
    };
    if cmd.stderr.is_none() {
        if let Some(stderr) = output.and_then(|o| o.get("stderr")).and_then(Value::as_str) {
            cmd.stderr = Some(stderr.to_string());
        }
    }
    if cmd.duration_ms.is_none() {
        // Real payloads carry duration_ms at the top level; the documented
        // shape had it inside the output object. Accept both.
        cmd.duration_ms = output
            .and_then(|o| o.get("duration_ms").or_else(|| o.get("durationMs")))
            .or_else(|| {
                payload
                    .get("duration_ms")
                    .or_else(|| payload.get("durationMs"))
            })
            .and_then(Value::as_u64);
    }
    applied
}

/// Parse Claude Code's `PostToolUseFailure` `error` string for a Bash exit
/// code. Observed shape (2.1.198): exactly `"Exit code 1"`. Tolerates
/// trailing text after the number, nothing before the prefix.
fn parse_exit_code_error(error: &str) -> Option<i64> {
    let rest = error.strip_prefix("Exit code ")?;
    let digits: &str = rest
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_end_matches(|c: char| !c.is_ascii_digit());
    digits.parse::<i64>().ok()
}

// ── correlation ─────────────────────────────────────────────────────

/// A matched transcript tool call: its position in the conversation, plus
/// the index of the corresponding `session.commands` entry when the call is
/// a Bash command.
#[derive(Clone, Copy)]
struct MatchHit {
    /// Position of the conversation message holding the tool call.
    msg: usize,
    /// Position of the tool call within that message.
    tool_call: usize,
    /// Index of the matching `session.commands` entry (Bash calls only).
    command: Option<usize>,
}

/// Matches hook events to transcript tool calls. A single instance serves
/// `PostToolUse` AND `PostToolUseFailure` so both consume occurrence slots from
/// the same `used` state — independent counters would let a failure event
/// for the 2nd occurrence of a repeated command mark the 1st occurrence.
struct Matcher {
    /// `tool_use_id` → flat index (pass 1).
    by_id: HashMap<String, usize>,
    /// (hit, `tool_name`, input command) per flat index, transcript order.
    entries: Vec<(MatchHit, String, Option<String>)>,
    used: Vec<bool>,
}

impl Matcher {
    // Deep guard chain over transcript entries; counters bounded by the
    // transcript size. Early-return refactor would obscure the pairing logic.
    #[allow(
        clippy::excessive_nesting,
        clippy::arithmetic_side_effects,
        reason = "sequential guard chain over transcript entries; bounded counters"
    )]
    fn new(session: &Session) -> Self {
        // The parser emits one CommandExecution per Bash tool call, in
        // encounter order: the Kth Bash call with a `command` input pairs
        // with commands[K]. Ids double-check that pairing where present;
        // a text mismatch drops the pairing rather than guessing.
        let cmd_by_id: HashMap<&str, usize> = session
            .commands
            .iter()
            .enumerate()
            .filter_map(|(i, c)| c.tool_use_id.as_deref().map(|id| (id, i)))
            .collect();

        let mut by_id = HashMap::new();
        let mut entries: Vec<(MatchHit, String, Option<String>)> = Vec::new();
        let mut next_positional_cmd = 0usize;
        for (msg_idx, msg) in session.conversation.iter().enumerate() {
            for (tc_idx, tc) in msg.tool_calls.iter().enumerate() {
                let command = tc
                    .input
                    .get("command")
                    .and_then(Value::as_str)
                    .map(str::to_string);

                let command_idx = if is_bash(&tc.tool_name) && command.is_some() {
                    let positional = next_positional_cmd;
                    next_positional_cmd += 1;
                    match tc
                        .tool_use_id
                        .as_deref()
                        .and_then(|id| cmd_by_id.get(id).copied())
                    {
                        // An id match IS the identity; texts may legitimately
                        // differ in how the parser recorded the command.
                        Some(idx) => Some(idx),
                        // Positional pairing is a heuristic — require the
                        // texts to agree rather than guess.
                        None => Some(positional).filter(|&i| {
                            session
                                .commands
                                .get(i)
                                .is_some_and(|c| Some(&c.command) == command.as_ref())
                        }),
                    }
                } else {
                    None
                };

                if let Some(id) = &tc.tool_use_id {
                    by_id.insert(id.clone(), entries.len());
                }
                entries.push((
                    MatchHit {
                        msg: msg_idx,
                        tool_call: tc_idx,
                        command: command_idx,
                    },
                    tc.tool_name.clone(),
                    command,
                ));
            }
        }
        let used = vec![false; entries.len()];
        Self {
            by_id,
            entries,
            used,
        }
    }

    /// Correlate one spool event to a transcript entry. `flat` indices used
    /// below come from the `by_id` map (built over self.entries) or from
    /// `position()` over self.entries itself — in-bounds by construction.
    #[allow(
        clippy::indexing_slicing,
        clippy::excessive_nesting,
        clippy::arithmetic_side_effects,
        reason = "flat indices derive from by_id/position() over the same entries vec; sequential guard chain; bounded counters"
    )]
    fn correlate(&mut self, payload: &Value) -> Option<MatchHit> {
        // Pass 1: tool_use_id.
        if let Some(id) = payload_tool_use_id(payload) {
            if let Some(&flat) = self.by_id.get(id) {
                if !self.used[flat] {
                    self.used[flat] = true;
                    return Some(self.entries[flat].0);
                }
            }
            // An explicit id that matches nothing must not fuzzy-match: the
            // hook named a call this transcript doesn't have.
            return None;
        }
        // Pass 2: (tool_name, command-text, occurrence-order) — the full
        // design key. Command-text equality is strict in both directions: a
        // Bash event whose payload lost tool_input has no command key and
        // must stay unmatched rather than attach to an arbitrary command.
        // (Tools without a command input have None on both sides.)
        let wanted_tool = payload_tool_name(payload)?;
        let wanted_command = payload_command(payload);
        let flat = self.entries.iter().enumerate().position(|(i, entry)| {
            !self.used[i]
                && tool_names_match(&entry.1, wanted_tool)
                && entry.2.as_deref() == wanted_command
        })?;
        self.used[flat] = true;
        Some(self.entries[flat].0)
    }
}

/// Mirror of `extract_command`'s tool-name predicate (jsonl.rs): the parser
/// emits `CommandExecution`s for exactly these two spellings, so positional
/// command pairing must count exactly the same calls.
fn is_bash(tool_name: &str) -> bool {
    tool_name == "Bash" || tool_name == "bash"
}

/// Tool names match exactly, except the two accepted Bash spellings are one
/// equivalence class (the transcript may record either; hook payloads carry
/// the canonical name).
fn tool_names_match(a: &str, b: &str) -> bool {
    a == b || (is_bash(a) && is_bash(b))
}

/// "`PostToolUse`", "post-tool-use", "`post_tool_use`" → "posttooluse".
pub(crate) fn normalize_event_name(name: &str) -> String {
    name.chars()
        .filter(|c| *c != '-' && *c != '_')
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

#[cfg(test)]
// Test fixtures build known-shape sessions and assert on them with
// positional access — the integration-test idiom (same shape as the
// tests/*.rs per-file allows, report §4.1 item 4).
#[allow(
    clippy::indexing_slicing,
    reason = "test fixtures with known shapes — positional assertion idiom"
)]
mod tests {
    use super::*;
    use crate::jsonl::derive_session_outcome;
    use chrono::Utc;
    use gurgeh_schema::{
        CommandExecution, ConversationMessage, MessageRole, SessionOutcome, ToolCall,
    };
    use std::io::Write;

    // ── builders ────────────────────────────────────────────────────

    fn bash_command(
        command: &str,
        inferred_exit: Option<i32>,
        tool_use_id: Option<&str>,
    ) -> CommandExecution {
        CommandExecution {
            command: command.to_string(),
            exit_code: inferred_exit,
            stdout: None,
            stderr: None,
            timestamp: Utc::now(),
            duration_ms: None,
            exit_code_source: inferred_exit.map(|_| ExitCodeSource::Inferred),
            tool_use_id: tool_use_id.map(str::to_string),
        }
    }

    fn bash_call(command: &str, tool_use_id: Option<&str>) -> ToolCall {
        ToolCall {
            tool_name: "Bash".to_string(),
            input: serde_json::json!({"command": command}),
            result: None,
            duration_ms: None,
            failed: None,
            tool_use_id: tool_use_id.map(str::to_string),
        }
    }

    fn session_with(commands: Vec<CommandExecution>, tool_calls: Vec<ToolCall>) -> Session {
        let mut s = Session::new("src-session".to_string(), "/proj".to_string());
        s.conversation = vec![ConversationMessage {
            index: 0,
            source_uuid: "u1".to_string(),
            role: MessageRole::Assistant,
            timestamp: Utc::now(),
            text: String::new(),
            tool_calls,
            is_compact_summary: false,
        }];
        s.commands = commands;
        s
    }

    fn post_tool_use(payload: Value) -> HookEvent {
        HookEvent {
            received_at: Utc::now(),
            hook_event: "post-tool-use".to_string(),
            payload,
        }
    }

    fn spool_of(events: Vec<HookEvent>) -> SpoolRead {
        SpoolRead {
            path: PathBuf::from("/tmp/spool/test.jsonl"),
            events,
            corrupt_lines: 0,
        }
    }

    // ── read_spool ──────────────────────────────────────────────────

    #[test]
    fn read_spool_missing_file_is_empty_not_error() {
        let spool = read_spool(Path::new("/definitely/not/here/x.jsonl"));
        assert!(spool.events.is_empty());
        assert_eq!(spool.corrupt_lines, 0);
    }

    #[test]
    fn read_spool_parses_envelopes_and_skips_corrupt_lines() {
        let tmp = tempfile::TempDir::new().unwrap();
        let path = tmp.path().join("s.jsonl");
        let mut f = std::fs::File::create(&path).unwrap();
        writeln!(
            f,
            r#"{{"received_at":"2026-07-02T10:00:00Z","hook_event":"session-start","payload":{{"session_id":"a"}}}}"#
        )
        .unwrap();
        writeln!(f, "this is not json").unwrap();
        // missing hook_event field → corrupt
        writeln!(
            f,
            r#"{{"received_at":"2026-07-02T10:00:01Z","payload":{{}}}}"#
        )
        .unwrap();
        writeln!(
            f,
            r#"{{"received_at":"2026-07-02T10:00:02Z","hook_event":"post-tool-use","payload":{{"tool_name":"Bash"}}}}"#
        )
        .unwrap();

        let spool = read_spool(&path);

        assert_eq!(spool.events.len(), 2, "two intact envelopes");
        assert_eq!(
            spool.corrupt_lines, 2,
            "garbage + missing-field lines counted"
        );
        assert_eq!(spool.events[0].hook_event, "session-start");
        assert_eq!(spool.events[1].payload["tool_name"], "Bash");
        assert_eq!(
            spool.events[0].received_at,
            "2026-07-02T10:00:00Z".parse::<DateTime<Utc>>().unwrap()
        );
        assert_eq!(spool.path, path);
    }

    // ── correlation pass 1: tool_use_id ─────────────────────────────

    #[test]
    fn merge_matches_by_tool_use_id_not_order() {
        // Events arrive in REVERSE order of the transcript commands; id-based
        // matching must still hit the right ones.
        let mut session = session_with(
            vec![
                bash_command("cargo test", None, Some("toolu_1")),
                bash_command("cargo test", None, Some("toolu_2")),
            ],
            vec![
                bash_call("cargo test", Some("toolu_1")),
                bash_call("cargo test", Some("toolu_2")),
            ],
        );
        let spool = spool_of(vec![
            post_tool_use(serde_json::json!({
                "tool_use_id": "toolu_2",
                "tool_name": "Bash",
                "tool_input": {"command": "cargo test"},
                "tool_output": {"exit_code": 1}
            })),
            post_tool_use(serde_json::json!({
                // camelCase spelling must be accepted too
                "toolUseId": "toolu_1",
                "tool_name": "Bash",
                "tool_input": {"command": "cargo test"},
                "tool_output": {"exit_code": 0}
            })),
        ]);

        let report = merge_hook_events(&mut session, &spool);

        assert_eq!(report.matched, 2);
        assert_eq!(report.unmatched, 0);
        assert_eq!(session.commands[0].exit_code, Some(0), "toolu_1 got 0");
        assert_eq!(session.commands[1].exit_code, Some(1), "toolu_2 got 1");
        assert_eq!(
            session.commands[0].exit_code_source,
            Some(ExitCodeSource::Observed)
        );
        assert_eq!(
            session.commands[1].exit_code_source,
            Some(ExitCodeSource::Observed)
        );
    }

    // ── correlation pass 2: (tool_name, command, occurrence order) ──

    #[test]
    fn merge_fallback_matches_by_command_occurrence_order() {
        // Legacy session: no tool_use_ids anywhere; events carry none either.
        // Nth spool event with command X ↔ Nth transcript command X.
        let mut session = session_with(
            vec![
                bash_command("cargo test", None, None),
                bash_command("ls", None, None),
                bash_command("cargo test", None, None),
            ],
            vec![
                bash_call("cargo test", None),
                bash_call("ls", None),
                bash_call("cargo test", None),
            ],
        );
        let spool = spool_of(vec![
            post_tool_use(serde_json::json!({
                "tool_name": "Bash",
                "tool_input": {"command": "cargo test"},
                "tool_output": {"exit_code": 0}
            })),
            post_tool_use(serde_json::json!({
                "tool_name": "Bash",
                "tool_input": {"command": "cargo test"},
                "tool_output": {"exit_code": 101}
            })),
        ]);

        let report = merge_hook_events(&mut session, &spool);

        assert_eq!(report.matched, 2);
        assert_eq!(session.commands[0].exit_code, Some(0), "1st cargo test");
        assert_eq!(session.commands[1].exit_code, None, "ls untouched");
        assert_eq!(session.commands[2].exit_code, Some(101), "2nd cargo test");
    }

    // ── observed beats inferred, even on disagreement ───────────────

    #[test]
    fn observed_exit_code_overwrites_disagreeing_inferred_one() {
        // The transcript text looked like success (inferred 0); the hook saw 1.
        let mut session = session_with(
            vec![bash_command("cargo test", Some(0), Some("toolu_x"))],
            vec![bash_call("cargo test", Some("toolu_x"))],
        );
        assert_eq!(
            session.commands[0].exit_code_source,
            Some(ExitCodeSource::Inferred)
        );
        let spool = spool_of(vec![post_tool_use(serde_json::json!({
            "tool_use_id": "toolu_x",
            "tool_name": "Bash",
            "tool_input": {"command": "cargo test"},
            "tool_output": {"exit_code": 1}
        }))]);

        merge_hook_events(&mut session, &spool);

        assert_eq!(session.commands[0].exit_code, Some(1), "observed wins");
        assert_eq!(
            session.commands[0].exit_code_source,
            Some(ExitCodeSource::Observed)
        );
    }

    #[test]
    fn merge_fills_stderr_and_duration_only_when_none() {
        let mut session = session_with(
            vec![bash_command("false", None, Some("toolu_a")), {
                let mut c = bash_command("true", None, Some("toolu_b"));
                c.stderr = Some("pre-existing".to_string());
                c
            }],
            vec![
                bash_call("false", Some("toolu_a")),
                bash_call("true", Some("toolu_b")),
            ],
        );
        let spool = spool_of(vec![
            post_tool_use(serde_json::json!({
                "tool_use_id": "toolu_a",
                "tool_name": "Bash",
                "tool_input": {"command": "false"},
                "tool_output": {"exit_code": 1, "stderr": "boom", "duration_ms": 42}
            })),
            post_tool_use(serde_json::json!({
                "tool_use_id": "toolu_b",
                "tool_name": "Bash",
                "tool_input": {"command": "true"},
                "tool_output": {"exit_code": 0, "stderr": "hook-stderr"}
            })),
        ]);

        merge_hook_events(&mut session, &spool);

        assert_eq!(session.commands[0].stderr.as_deref(), Some("boom"));
        assert_eq!(session.commands[0].duration_ms, Some(42));
        assert_eq!(
            session.commands[1].stderr.as_deref(),
            Some("pre-existing"),
            "existing stderr is never overwritten"
        );
    }

    // ── PostToolUseFailure marks the ToolCall failed ────────────────

    #[test]
    fn post_tool_use_failure_marks_matching_tool_call_failed() {
        let mut session = session_with(
            vec![],
            vec![
                ToolCall {
                    tool_name: "Edit".to_string(),
                    input: serde_json::json!({"file_path": "/a.rs"}),
                    result: None,
                    duration_ms: None,
                    failed: None,
                    tool_use_id: Some("toolu_edit".to_string()),
                },
                bash_call("echo ok", Some("toolu_ok")),
            ],
        );
        let spool = spool_of(vec![HookEvent {
            received_at: Utc::now(),
            hook_event: "post-tool-use-failure".to_string(),
            payload: serde_json::json!({
                "tool_use_id": "toolu_edit",
                "tool_name": "Edit"
            }),
        }]);

        let report = merge_hook_events(&mut session, &spool);

        assert_eq!(report.matched, 1);
        let calls = &session.conversation[0].tool_calls;
        assert_eq!(calls[0].failed, Some(true), "failed Edit is marked");
        assert_eq!(calls[1].failed, None, "other calls untouched");
    }

    #[test]
    fn post_tool_use_failure_fallback_matches_by_tool_name_order() {
        let mut session = session_with(
            vec![],
            vec![
                ToolCall {
                    tool_name: "Write".to_string(),
                    input: serde_json::json!({"file_path": "/a"}),
                    result: None,
                    duration_ms: None,
                    failed: None,
                    tool_use_id: None,
                },
                ToolCall {
                    tool_name: "Write".to_string(),
                    input: serde_json::json!({"file_path": "/b"}),
                    result: None,
                    duration_ms: None,
                    failed: None,
                    tool_use_id: None,
                },
            ],
        );
        // Two failure events, no ids → first hits first Write, second hits second.
        let failure = |_: usize| HookEvent {
            received_at: Utc::now(),
            hook_event: "PostToolUseFailure".to_string(), // PascalCase accepted too
            payload: serde_json::json!({"tool_name": "Write"}),
        };
        let spool = spool_of(vec![failure(0), failure(1)]);

        let report = merge_hook_events(&mut session, &spool);

        assert_eq!(report.matched, 2);
        let calls = &session.conversation[0].tool_calls;
        assert_eq!(calls[0].failed, Some(true));
        assert_eq!(calls[1].failed, Some(true));
    }

    // ── unmatched: counted, never dropped, never an error ───────────

    #[test]
    fn unmatched_events_are_counted_and_session_untouched() {
        let mut session = session_with(
            vec![bash_command("cargo test", Some(0), None)],
            vec![bash_call("cargo test", None)],
        );
        let spool = spool_of(vec![post_tool_use(serde_json::json!({
            "tool_use_id": "toolu_nope",
            "tool_name": "Bash",
            "tool_input": {"command": "rm -rf /never-ran"},
            "tool_output": {"exit_code": 7}
        }))]);

        let report = merge_hook_events(&mut session, &spool);

        assert_eq!(report.matched, 0);
        assert_eq!(report.unmatched, 1);
        assert_eq!(session.commands[0].exit_code, Some(0), "nothing mutated");
        assert_eq!(
            session.commands[0].exit_code_source,
            Some(ExitCodeSource::Inferred)
        );
    }

    // ── source_meta summary ─────────────────────────────────────────

    #[test]
    fn summary_written_to_source_meta() {
        let mut session = session_with(
            vec![bash_command("cargo test", None, Some("toolu_1"))],
            vec![bash_call("cargo test", Some("toolu_1"))],
        );
        let lifecycle = |event: &str| HookEvent {
            received_at: Utc::now(),
            hook_event: event.to_string(),
            payload: serde_json::json!({"session_id": "abc"}),
        };
        let mut spool = spool_of(vec![
            lifecycle("session-start"),
            lifecycle("user-prompt-submit"),
            post_tool_use(serde_json::json!({
                "tool_use_id": "toolu_1",
                "tool_name": "Bash",
                "tool_input": {"command": "cargo test"},
                "tool_output": {"exit_code": 0}
            })),
            post_tool_use(serde_json::json!({
                "tool_name": "Bash",
                "tool_input": {"command": "not-in-transcript"},
                "tool_output": {"exit_code": 3}
            })),
            lifecycle("stop"),
        ]);
        spool.corrupt_lines = 1;

        let report = merge_hook_events(&mut session, &spool);

        assert_eq!(
            report,
            MergeReport {
                matched: 1,
                unmatched: 1,
                corrupt_lines: 1
            }
        );
        let summary = &session.source_meta["hook_events_summary"];
        assert_eq!(summary["counts"]["session-start"], 1);
        assert_eq!(summary["counts"]["user-prompt-submit"], 1);
        assert_eq!(summary["counts"]["post-tool-use"], 2);
        assert_eq!(summary["counts"]["stop"], 1);
        assert_eq!(summary["spool_path"], "/tmp/spool/test.jsonl");
        assert_eq!(summary["matched"], 1);
        assert_eq!(summary["unmatched"], 1);
    }

    #[test]
    fn summary_preserves_other_source_meta_keys() {
        let mut session = session_with(vec![], vec![]);
        session.source_meta = serde_json::json!({"existing": "kept"});

        merge_hook_events(&mut session, &spool_of(vec![]));

        assert_eq!(session.source_meta["existing"], "kept");
        assert!(session.source_meta["hook_events_summary"].is_object());
    }

    // ── mixed event types over repeated identical commands ──────────
    // The failure mode: if PostToolUse and PostToolUseFailure consume
    // occurrence slots from INDEPENDENT counters, the failure event for the
    // 2nd occurrence of a repeated command lands on the 1st occurrence's
    // ToolCall (and vice versa for exit codes). One shared consumption state
    // must cover both event types.

    #[test]
    fn mixed_success_then_failure_on_identical_commands_lands_on_right_calls() {
        // Two identical `cargo test` calls: #1 succeeded, #2 failed.
        // Spool order mirrors execution: PostToolUse(#1), PostToolUseFailure(#2).
        let mut session = session_with(
            vec![
                bash_command("cargo test", None, None),
                bash_command("cargo test", None, None),
            ],
            vec![bash_call("cargo test", None), bash_call("cargo test", None)],
        );
        let spool = spool_of(vec![
            post_tool_use(serde_json::json!({
                "tool_name": "Bash",
                "tool_input": {"command": "cargo test"},
                "tool_output": {"exit_code": 0}
            })),
            HookEvent {
                received_at: Utc::now(),
                hook_event: "post-tool-use-failure".to_string(),
                payload: serde_json::json!({
                    "tool_name": "Bash",
                    "tool_input": {"command": "cargo test"},
                    "tool_output": {"exit_code": 101}
                }),
            },
        ]);

        let report = merge_hook_events(&mut session, &spool);

        assert_eq!(report.matched, 2);
        let calls = &session.conversation[0].tool_calls;
        assert_eq!(
            calls[0].failed, None,
            "the SUCCEEDED call must not be marked"
        );
        assert_eq!(calls[1].failed, Some(true), "the FAILED call is the second");
        assert_eq!(session.commands[0].exit_code, Some(0));
        assert_eq!(
            session.commands[1].exit_code,
            Some(101),
            "failure event's observed exit code lands on the second command"
        );
    }

    #[test]
    fn mixed_failure_then_success_on_identical_commands_lands_on_right_calls() {
        // Reverse order: #1 failed, #2 succeeded.
        let mut session = session_with(
            vec![
                bash_command("cargo test", None, None),
                bash_command("cargo test", None, None),
            ],
            vec![bash_call("cargo test", None), bash_call("cargo test", None)],
        );
        let spool = spool_of(vec![
            HookEvent {
                received_at: Utc::now(),
                hook_event: "post-tool-use-failure".to_string(),
                payload: serde_json::json!({
                    "tool_name": "Bash",
                    "tool_input": {"command": "cargo test"},
                    "tool_output": {"exit_code": 1}
                }),
            },
            post_tool_use(serde_json::json!({
                "tool_name": "Bash",
                "tool_input": {"command": "cargo test"},
                "tool_output": {"exit_code": 0}
            })),
        ]);

        let report = merge_hook_events(&mut session, &spool);

        assert_eq!(report.matched, 2);
        let calls = &session.conversation[0].tool_calls;
        assert_eq!(calls[0].failed, Some(true), "the FAILED call is the first");
        assert_eq!(calls[1].failed, None);
        assert_eq!(
            session.commands[0].exit_code,
            Some(1),
            "observed exit code from the failure event lands on the FIRST command"
        );
        assert_eq!(session.commands[1].exit_code, Some(0));
    }

    // ── lowercase "bash" — the parser accepts both spellings ────────
    // extract_command (jsonl.rs) emits CommandExecutions for tool_name
    // "Bash" AND "bash"; the matcher's positional pairing must mirror that
    // predicate or a lowercase call desyncs the index and its observed
    // facts land on the wrong command (or nowhere).

    #[test]
    fn lowercase_bash_calls_pair_positionally_and_receive_observed_facts() {
        // Transcript: lowercase "bash" call first, canonical "Bash" second,
        // identical command text — commands[0] belongs to the lowercase call.
        let mut session = session_with(
            vec![
                bash_command("cargo test", None, None),
                bash_command("cargo test", None, None),
            ],
            vec![
                {
                    let mut c = bash_call("cargo test", None);
                    c.tool_name = "bash".to_string();
                    c
                },
                bash_call("cargo test", None),
            ],
        );
        let spool = spool_of(vec![
            post_tool_use(serde_json::json!({
                "tool_name": "bash",
                "tool_input": {"command": "cargo test"},
                "tool_output": {"exit_code": 7}
            })),
            post_tool_use(serde_json::json!({
                "tool_name": "Bash",
                "tool_input": {"command": "cargo test"},
                "tool_output": {"exit_code": 0}
            })),
        ]);

        let report = merge_hook_events(&mut session, &spool);

        assert_eq!(report.matched, 2);
        assert_eq!(
            session.commands[0].exit_code,
            Some(7),
            "lowercase call's command gets ITS observed code"
        );
        assert_eq!(session.commands[1].exit_code, Some(0));
    }

    #[test]
    fn bash_spellings_are_equivalent_in_fallback_tool_name_matching() {
        // Payload says canonical "Bash"; transcript recorded lowercase "bash".
        let mut session = session_with(
            vec![bash_command("make", None, None)],
            vec![{
                let mut c = bash_call("make", None);
                c.tool_name = "bash".to_string();
                c
            }],
        );
        let spool = spool_of(vec![post_tool_use(serde_json::json!({
            "tool_name": "Bash",
            "tool_input": {"command": "make"},
            "tool_output": {"exit_code": 3}
        }))]);

        let report = merge_hook_events(&mut session, &spool);

        assert_eq!(report.matched, 1);
        assert_eq!(session.commands[0].exit_code, Some(3));
        assert_eq!(
            session.commands[0].exit_code_source,
            Some(ExitCodeSource::Observed)
        );
    }

    // ── degraded payloads must not attach to arbitrary commands ─────

    #[test]
    fn bash_event_without_tool_input_is_unmatched_not_arbitrarily_attached() {
        // Design: the fallback key is (tool_name, command-text, order). A
        // Bash event whose payload lost tool_input has no command-text key —
        // it must count as unmatched, not attach its exit code to whichever
        // Bash command happens to be first.
        let mut session = session_with(
            vec![bash_command("cargo test", Some(0), None)],
            vec![bash_call("cargo test", None)],
        );
        let spool = spool_of(vec![post_tool_use(serde_json::json!({
            "tool_name": "Bash",
            "tool_output": {"exit_code": 9}
        }))]);

        let report = merge_hook_events(&mut session, &spool);

        assert_eq!(report.matched, 0);
        assert_eq!(report.unmatched, 1);
        assert_eq!(
            session.commands[0].exit_code,
            Some(0),
            "no arbitrary attachment"
        );
        assert_eq!(
            session.commands[0].exit_code_source,
            Some(ExitCodeSource::Inferred)
        );
    }

    // ── outcome is re-derived by the merge itself ───────────────────

    #[test]
    fn merge_rederives_session_outcome_from_observed_codes() {
        // No manual derive step after the merge: merge_hook_events itself
        // must leave session.outcome consistent with the corrected codes.
        let mut cmd = bash_command("cargo test --workspace", Some(0), Some("toolu_t"));
        cmd.stdout = Some("test result: ok. 339 passed".into());
        let mut session = session_with(vec![cmd], vec![bash_call("cargo test", Some("toolu_t"))]);
        session.outcome = derive_session_outcome(&session.commands);
        assert_eq!(session.outcome, SessionOutcome::Success, "precondition");

        let spool = spool_of(vec![post_tool_use(serde_json::json!({
            "tool_use_id": "toolu_t",
            "tool_name": "Bash",
            "tool_input": {"command": "cargo test --workspace"},
            "tool_output": {"exit_code": 1}
        }))]);
        merge_hook_events(&mut session, &spool);

        assert_eq!(
            session.outcome,
            SessionOutcome::TestFailure,
            "merge must re-derive outcome; no caller-side derive step"
        );
    }

    // ── the correctness-gate failure mode, now solved with authority ─

    #[test]
    fn observed_exit_one_derives_test_failure_despite_success_looking_stdout() {
        // Session's last test command PRINTED success-looking text (so the
        // text-inference lane says exit 0), but the hook observed exit 1.
        // derive_session_outcome needs no change: it consumes the corrected code.
        let mut cmd = bash_command("cargo test --workspace", Some(0), Some("toolu_t"));
        cmd.stdout = Some("test result: ok. 339 passed; harness wrapper exited abnormally".into());
        let mut session = session_with(vec![cmd], vec![bash_call("cargo test", Some("toolu_t"))]);
        assert_eq!(
            derive_session_outcome(&session.commands),
            SessionOutcome::Success,
            "precondition: text-inference alone mislabels this session green"
        );

        let spool = spool_of(vec![post_tool_use(serde_json::json!({
            "tool_use_id": "toolu_t",
            "tool_name": "Bash",
            "tool_input": {"command": "cargo test --workspace"},
            "tool_output": {"exit_code": 1, "stdout": "test result: ok. 339 passed"}
        }))]);
        merge_hook_events(&mut session, &spool);
        session.outcome = derive_session_outcome(&session.commands);

        assert_eq!(session.outcome, SessionOutcome::TestFailure);
    }

    // ── end-to-end: real spool file + transcript-parsed session ─────

    #[test]
    fn spool_file_written_by_capture_merges_into_parsed_session() {
        // Session parsed from the repo fixture (Bash call toolu_bash_001,
        // "cargo test" with success-looking output) + a spool file in the
        // exact envelope shape the Task-2 writer produces.
        let manifest_dir = env!("CARGO_MANIFEST_DIR");
        let fixture = std::path::PathBuf::from(manifest_dir)
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join("test-data")
            .join("jsonl")
            .join("sample-session-basic.jsonl");
        let mut session = crate::jsonl::parse_jsonl_file(&fixture, "/home/user/project").unwrap();

        let tmp = tempfile::TempDir::new().unwrap();
        let spool_path = tmp.path().join(format!("{}.jsonl", session.id));
        std::fs::write(
            &spool_path,
            format!(
                "{}\n",
                serde_json::json!({
                    "received_at": "2026-07-02T10:00:00Z",
                    "hook_event": "post-tool-use",
                    "payload": {
                        "session_id": session.source_session_id,
                        "cwd": "/home/user/project",
                        "hook_event_name": "PostToolUse",
                        "tool_use_id": "toolu_bash_001",
                        "tool_name": "Bash",
                        "tool_input": {"command": "cargo test"},
                        "tool_output": {"exit_code": 2, "stdout": "", "stderr": "error: linker failed"}
                    }
                })
            ),
        )
        .unwrap();

        let spool = read_spool(&spool_path);
        let report = merge_hook_events(&mut session, &spool);

        assert_eq!(report.matched, 1);
        assert_eq!(report.corrupt_lines, 0);
        let cmd = session
            .commands
            .iter()
            .find(|c| c.tool_use_id.as_deref() == Some("toolu_bash_001"))
            .expect("fixture bash command present");
        assert_eq!(cmd.exit_code, Some(2));
        assert_eq!(cmd.exit_code_source, Some(ExitCodeSource::Observed));
        assert_eq!(cmd.stderr.as_deref(), Some("error: linker failed"));
    }

    // ── real payload shapes (empirical spike, Claude Code 2.1.198) ──
    //
    // The Task-7 spike found the real payloads differ from the docs the
    // design was written against:
    // - Successful Bash PostToolUse carries `tool_response` with NO
    //   exit_code at all ({interrupted, isImage, noOutputExpected, stdout,
    //   stderr}) — success on the PostToolUse channel IS the observation
    //   of exit 0.
    // - A nonzero Bash exit fires PostToolUseFailure instead, with the code
    //   embedded in an `error` STRING ("Exit code 1") and no tool_response.
    // - `duration_ms` lives at the payload top level, not inside the output.

    #[test]
    fn real_success_payload_without_exit_code_observes_zero() {
        let mut session = session_with(
            vec![bash_command(
                "echo hello && exit 0",
                None,
                Some("toolu_real_ok"),
            )],
            vec![bash_call("echo hello && exit 0", Some("toolu_real_ok"))],
        );
        let spool = spool_of(vec![post_tool_use(serde_json::json!({
            "session_id": "586597ea",
            "cwd": "/scratch",
            "hook_event_name": "PostToolUse",
            "tool_name": "Bash",
            "tool_use_id": "toolu_real_ok",
            "tool_input": {"command": "echo hello && exit 0", "description": "Echo"},
            "tool_response": {
                "interrupted": false,
                "isImage": false,
                "noOutputExpected": false,
                "stderr": "",
                "stdout": "hello"
            },
            "duration_ms": 21,
            "permission_mode": "default"
        }))]);

        let report = merge_hook_events(&mut session, &spool);

        assert_eq!(report.matched, 1);
        let cmd = &session.commands[0];
        assert_eq!(
            cmd.exit_code,
            Some(0),
            "PostToolUse success channel = observed exit 0"
        );
        assert_eq!(cmd.exit_code_source, Some(ExitCodeSource::Observed));
        assert_eq!(cmd.duration_ms, Some(21), "top-level duration_ms merged");
    }

    #[test]
    fn real_failure_payload_parses_exit_code_from_error_string() {
        let mut session = session_with(
            vec![bash_command("false", Some(0), Some("toolu_real_fail"))],
            vec![bash_call("false", Some("toolu_real_fail"))],
        );
        let spool = spool_of(vec![HookEvent {
            received_at: Utc::now(),
            hook_event: "post-tool-use-failure".to_string(),
            payload: serde_json::json!({
                "session_id": "586597ea",
                "cwd": "/scratch",
                "hook_event_name": "PostToolUseFailure",
                "tool_name": "Bash",
                "tool_use_id": "toolu_real_fail",
                "tool_input": {"command": "false", "description": "Run false"},
                "error": "Exit code 1",
                "is_interrupt": false,
                "duration_ms": 36
            }),
        }]);

        let report = merge_hook_events(&mut session, &spool);

        assert_eq!(report.matched, 1);
        let cmd = &session.commands[0];
        assert_eq!(
            cmd.exit_code,
            Some(1),
            "exit code parsed out of the error string, overwriting inferred 0"
        );
        assert_eq!(cmd.exit_code_source, Some(ExitCodeSource::Observed));
        assert_eq!(cmd.duration_ms, Some(36));
        assert_eq!(
            session.conversation[0].tool_calls[0].failed,
            Some(true),
            "failure event still marks the tool call failed"
        );
    }

    #[test]
    fn interrupted_success_payload_does_not_claim_exit_zero() {
        let mut session = session_with(
            vec![bash_command("sleep 999", None, Some("toolu_intr"))],
            vec![bash_call("sleep 999", Some("toolu_intr"))],
        );
        let spool = spool_of(vec![post_tool_use(serde_json::json!({
            "tool_name": "Bash",
            "tool_use_id": "toolu_intr",
            "tool_input": {"command": "sleep 999"},
            "tool_response": {"interrupted": true, "stdout": "", "stderr": ""}
        }))]);

        merge_hook_events(&mut session, &spool);

        assert_eq!(
            session.commands[0].exit_code, None,
            "an interrupted call has no known exit code"
        );
        assert_eq!(session.commands[0].exit_code_source, None);
    }

    #[test]
    fn failure_error_without_exit_code_pattern_sets_no_code() {
        let mut session = session_with(
            vec![bash_command("weird", None, Some("toolu_weird"))],
            vec![bash_call("weird", Some("toolu_weird"))],
        );
        let spool = spool_of(vec![HookEvent {
            received_at: Utc::now(),
            hook_event: "post-tool-use-failure".to_string(),
            payload: serde_json::json!({
                "tool_name": "Bash",
                "tool_use_id": "toolu_weird",
                "tool_input": {"command": "weird"},
                "error": "Command timed out",
                "is_interrupt": false
            }),
        }]);

        merge_hook_events(&mut session, &spool);

        assert_eq!(session.commands[0].exit_code, None);
        assert_eq!(session.commands[0].exit_code_source, None);
        assert_eq!(
            session.conversation[0].tool_calls[0].failed,
            Some(true),
            "still marked failed even without a parseable code"
        );
    }

    #[test]
    fn interrupt_failure_sets_no_exit_code() {
        let mut session = session_with(
            vec![bash_command("sleep 999", None, Some("toolu_kill"))],
            vec![bash_call("sleep 999", Some("toolu_kill"))],
        );
        let spool = spool_of(vec![HookEvent {
            received_at: Utc::now(),
            hook_event: "post-tool-use-failure".to_string(),
            payload: serde_json::json!({
                "tool_name": "Bash",
                "tool_use_id": "toolu_kill",
                "tool_input": {"command": "sleep 999"},
                "error": "Exit code 130",
                "is_interrupt": true
            }),
        }]);

        merge_hook_events(&mut session, &spool);

        assert_eq!(
            session.commands[0].exit_code, None,
            "user interrupt is not an observed command exit"
        );
    }

    #[test]
    fn explicit_exit_code_still_beats_success_channel_inference() {
        // If a future Claude Code version puts exit_code back into the
        // output object, the explicit value must win over channel inference.
        let mut session = session_with(
            vec![bash_command("mystery", None, Some("toolu_exp"))],
            vec![bash_call("mystery", Some("toolu_exp"))],
        );
        let spool = spool_of(vec![post_tool_use(serde_json::json!({
            "tool_name": "Bash",
            "tool_use_id": "toolu_exp",
            "tool_input": {"command": "mystery"},
            "tool_response": {"exit_code": 7, "interrupted": false, "stdout": "", "stderr": ""}
        }))]);

        merge_hook_events(&mut session, &spool);

        assert_eq!(session.commands[0].exit_code, Some(7));
        assert_eq!(
            session.commands[0].exit_code_source,
            Some(ExitCodeSource::Observed)
        );
    }
}
