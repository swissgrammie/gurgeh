//! JSONL transcript adapter → derived v3 events (ITW-28, design §2.1).
//!
//! The fallback path: when hooks never fired, the transcript alone yields
//! the same event stream — honestly labeled `inferred`. When hooks DID
//! fire, observed events win: a command whose exit code was hook-observed
//! gets NO `command.executed` shadow event (§2.1: "superseded by a matching
//! tool.completed/tool.failed where one exists"), and `outcome.derived`
//! names the exact events it consumed.

#![allow(
    clippy::indexing_slicing,
    reason = "test fixture: event assertions index JSON arrays and parsed fields"
)]
use chrono::{DateTime, TimeZone, Utc};
use serde_json::json;

use gurgeh_reader::event_capture::{derive_v3_events, observed_events_from_spool};
use gurgeh_reader::hook_events::{HookEvent, SpoolRead};
use gurgeh_reader::redaction::EngineRedactor;
use gurgeh_schema::event::{Attribution, EventRecord, SessionRef};
use gurgeh_schema::{
    ChangeType, CommandExecution, CompactionEvent, CompactionTrigger, ConversationMessage,
    ExitCodeSource, FileChange, JjChange, MessageRole, Session, ToolCall,
};

const SOURCE_SESSION: &str = "586597ea-2f39-4a3e-b34f-1c2ad3e5a111";
const PROJECT: &str = "/scratch/demo";

fn ts(h: u32, m: u32, s: u32) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 7, 2, h, m, s).unwrap()
}

fn session_ref(session: &Session) -> SessionRef {
    SessionRef {
        source_session_id: session.source_session_id.clone(),
        project_path: session.project_path.clone(),
        session_uuid: session.id,
    }
}

/// A session with: user msg → assistant msg carrying two Bash tool calls
/// (`toolu_a` hook-observed exit 0, `toolu_b` text-inferred exit 0) and one
/// failed Edit (`is_error` in the transcript, NO hook event — the 2.1.x gap),
/// one file change, one compaction, one jj snapshot.
fn fixture_session() -> Session {
    let mut session = Session::new(SOURCE_SESSION.to_string(), PROJECT.to_string());
    session.started_at = ts(14, 0, 0);
    session.ended_at = ts(14, 10, 0);
    // The merge (upstream of the adapter) derives the outcome; the adapter
    // reports what the session carries.
    session.outcome = gurgeh_schema::SessionOutcome::Success;
    session.conversation = vec![
        ConversationMessage {
            index: 0,
            source_uuid: "u-1".to_string(),
            role: MessageRole::User,
            timestamp: ts(14, 0, 5),
            text: "Fix the flaky test in ci.rs".to_string(),
            tool_calls: vec![],
            is_compact_summary: false,
        },
        ConversationMessage {
            index: 1,
            source_uuid: "a-1".to_string(),
            role: MessageRole::Assistant,
            timestamp: ts(14, 1, 0),
            text: "Running the tests.".to_string(),
            tool_calls: vec![
                ToolCall {
                    tool_name: "Bash".to_string(),
                    input: json!({"command": "cargo test"}),
                    result: Some("ok".to_string()),
                    duration_ms: Some(919),
                    failed: None,
                    tool_use_id: Some("toolu_a".to_string()),
                },
                ToolCall {
                    tool_name: "Edit".to_string(),
                    input: json!({"file_path": "/scratch/demo/missing.rs"}),
                    result: Some(
                        "<tool_use_error>File does not exist</tool_use_error>".to_string(),
                    ),
                    duration_ms: None,
                    failed: Some(true),
                    tool_use_id: Some("toolu_edit".to_string()),
                },
            ],
            is_compact_summary: false,
        },
    ];
    session.commands = vec![
        CommandExecution {
            command: "cargo test".to_string(),
            exit_code: Some(0),
            stdout: Some("ok".to_string()),
            stderr: None,
            timestamp: ts(14, 1, 0),
            duration_ms: Some(919),
            exit_code_source: Some(ExitCodeSource::Observed),
            tool_use_id: Some("toolu_a".to_string()),
        },
        CommandExecution {
            command: "cargo build".to_string(),
            exit_code: Some(0),
            stdout: Some("Finished".to_string()),
            stderr: None,
            timestamp: ts(14, 2, 0),
            duration_ms: None,
            exit_code_source: Some(ExitCodeSource::Inferred),
            tool_use_id: Some("toolu_b".to_string()),
        },
    ];
    session.files_changed = vec![FileChange {
        path: "src/ci.rs".to_string(),
        change_type: ChangeType::Modified,
        previous_path: None,
        lines_added: 4,
        lines_removed: 1,
        discussed_in_conversation: Some(true),
    }];
    session.compactions = vec![CompactionEvent {
        timestamp: ts(14, 5, 0),
        trigger: CompactionTrigger::Auto,
        pre_tokens: Some(150_000),
        last_message_uuid: "a-1".to_string(),
    }];
    session.jj_changes = vec![JjChange {
        change_id: "zzzzzzzz".to_string(),
        commit_id: "abc123".to_string(),
        description: "fix: flaky test".to_string(),
        timestamp: ts(14, 9, 0),
        files: vec!["src/ci.rs".to_string()],
        lines_added: 4,
        lines_removed: 1,
        attributed_session_id: Some(session.id),
        task_id: None,
        repo_root: Some("/scratch/demo".to_string()),
    }];
    session
}

/// A spool where the hook observed `toolu_a` completing (exit 0 channel).
fn spool_with_toolu_a() -> SpoolRead {
    SpoolRead {
        path: std::path::PathBuf::from("/tmp/spool.jsonl"),
        events: vec![HookEvent {
            received_at: ts(14, 1, 1),
            hook_event: "post-tool-use".to_string(),
            payload: json!({
                "session_id": SOURCE_SESSION,
                "cwd": PROJECT,
                "hook_event_name": "PostToolUse",
                "tool_name": "Bash",
                "tool_use_id": "toolu_a",
                "tool_input": {"command": "cargo test"},
                "tool_response": {"interrupted": false, "stdout": "ok", "stderr": ""},
                "duration_ms": 919,
            }),
        }],
        corrupt_lines: 0,
    }
}

fn empty_spool() -> SpoolRead {
    SpoolRead {
        path: std::path::PathBuf::from("/tmp/none.jsonl"),
        ..Default::default()
    }
}

fn derive(session: &Session, spool: &SpoolRead) -> Vec<EventRecord> {
    derive_v3_events(
        session,
        spool,
        std::path::Path::new("/tmp/transcript.jsonl"),
        &EngineRedactor,
    )
}

fn kinds(events: &[EventRecord]) -> Vec<&str> {
    events.iter().map(|e| e.kind.as_str()).collect()
}

// ── the JSONL fallback lane: same events, honestly inferred ─────────

#[test]
fn transcript_only_fallback_emits_every_derived_lane() {
    let session = fixture_session();
    let events = derive(&session, &empty_spool());

    let ks = kinds(&events);
    assert_eq!(
        ks.iter().filter(|k| **k == "message.recorded").count(),
        2,
        "one per conversation message: {ks:?}"
    );
    assert_eq!(
        ks.iter().filter(|k| **k == "tool_call.recorded").count(),
        2,
        "one per transcript tool_use block"
    );
    assert_eq!(
        ks.iter().filter(|k| **k == "command.executed").count(),
        2,
        "no hooks fired ⇒ every command is transcript-derived"
    );
    assert_eq!(ks.iter().filter(|k| **k == "file.changed").count(), 1);
    assert_eq!(
        ks.iter().filter(|k| **k == "compaction.recorded").count(),
        1
    );
    assert_eq!(
        ks.iter().filter(|k| **k == "vcs.snapshot.recorded").count(),
        1
    );
    let snapshot = events
        .iter()
        .find(|e| e.kind == "vcs.snapshot.recorded")
        .unwrap();
    assert_eq!(
        snapshot.body["repo_root"], "/scratch/demo",
        "multi-repo attribution (ITW-62) reaches the event body"
    );
    assert_eq!(ks.iter().filter(|k| **k == "outcome.derived").count(), 1);

    // Every transcript-derived fact is Inferred and names its method; the
    // jj snapshot is observed via the jj channel (plumbing, not parsing).
    for event in &events {
        match event.kind.as_str() {
            "vcs.snapshot.recorded" => assert_eq!(
                event.attribution,
                Attribution::Observed {
                    channel: "jj".to_string()
                }
            ),
            _ => assert!(
                matches!(
                    &event.attribution,
                    Attribution::Inferred { method, .. } if method.starts_with("transcript-parse")
                        || method.starts_with("derive")
                ),
                "derived facts must be labeled inferred: {} has {:?}",
                event.kind,
                event.attribution
            ),
        }
    }
}

#[test]
fn message_text_never_enters_the_chain_only_pointer_and_digest() {
    let session = fixture_session();
    let events = derive(&session, &empty_spool());

    let msg = events
        .iter()
        .find(|e| e.kind == "message.recorded")
        .unwrap();
    let canonical = msg.canonical_json().unwrap();
    assert!(
        !canonical.contains("Fix the flaky test"),
        "SQ2: pointer + digest, never text: {canonical}"
    );
    assert_eq!(msg.body["transcript"]["path"], "/tmp/transcript.jsonl");
    assert_eq!(msg.body["transcript"]["source_uuid"], "u-1");
    assert!(msg.body["text_digest"]["sha256"]
        .as_str()
        .unwrap()
        .starts_with("sha256:"));
    assert_eq!(msg.body["role"], "user");
}

#[test]
fn non_bash_tool_error_is_visible_in_tool_call_recorded() {
    // The 2.1.x gap: input-validation failures fire NO hook. The transcript
    // is the only witness, and the derived lane must carry it.
    let session = fixture_session();
    let events = derive(&session, &empty_spool());

    let edit_call = events
        .iter()
        .find(|e| e.kind == "tool_call.recorded" && e.body["tool_use_id"] == "toolu_edit")
        .expect("the failed Edit is recorded");
    assert_eq!(edit_call.body["failed"], true);
    assert_eq!(edit_call.body["tool_name"], "Edit");
}

// ── observed-wins merge ──────────────────────────────────────────────

#[test]
fn hook_observed_commands_get_no_command_executed_shadow() {
    let session = fixture_session();
    let events = derive(&session, &spool_with_toolu_a());

    let commands: Vec<_> = events
        .iter()
        .filter(|e| e.kind == "command.executed")
        .collect();
    assert_eq!(
        commands.len(),
        1,
        "toolu_a was hook-observed (tool.completed exists) — only the \
         text-inferred toolu_b needs a derived event"
    );
    assert_eq!(commands[0].body["tool_use_id"], "toolu_b");
    assert_eq!(commands[0].body["exit_code"], 0);
    assert_eq!(commands[0].body["exit_code_source"], "inferred");

    assert!(
        events
            .iter()
            .any(|e| e.kind == "tool.completed" && e.body["tool_use_id"] == "toolu_a"),
        "the observed lane carries toolu_a"
    );
}

#[test]
fn outcome_derived_names_the_exact_events_it_consumed() {
    let session = fixture_session();
    let events = derive(&session, &spool_with_toolu_a());

    let observed = observed_events_from_spool(
        &session_ref(&session),
        &spool_with_toolu_a(),
        &EngineRedactor,
    );
    let observed_id = observed[0].event_id().unwrap();
    let command_b_id = events
        .iter()
        .find(|e| e.kind == "command.executed")
        .unwrap()
        .event_id()
        .unwrap();

    let outcome = events.iter().find(|e| e.kind == "outcome.derived").unwrap();
    let Attribution::Inferred { derived_from, .. } = &outcome.attribution else {
        panic!("outcome.derived must be inferred")
    };
    assert!(
        derived_from.contains(&observed_id),
        "derived_from names the observed tool.completed: {derived_from:?}"
    );
    assert!(
        derived_from.contains(&command_b_id),
        "derived_from names the inferred command.executed: {derived_from:?}"
    );
    assert_eq!(outcome.body["outcome"], "success");
}

// ── stability ────────────────────────────────────────────────────────

#[test]
fn rederiving_the_same_session_mints_identical_ids() {
    let session = fixture_session();
    let ids_a: Vec<String> = derive(&session, &spool_with_toolu_a())
        .iter()
        .map(|e| e.event_id().unwrap())
        .collect();
    let ids_b: Vec<String> = derive(&session, &spool_with_toolu_a())
        .iter()
        .map(|e| e.event_id().unwrap())
        .collect();
    assert_eq!(
        ids_a, ids_b,
        "re-ingest stability across the whole pipeline"
    );
}
