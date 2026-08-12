//! Hook spool → v3 observed events (ITW-28, design §2.1).
//!
//! The six installed hooks map to six observed kinds; bodies are the
//! (redacted) verbatim hook payloads; `occurred_at` comes from the spool's
//! capture-time `received_at` (re-read, never re-clocked — §4.2). The
//! empirical 2.1.x facts hold: no numeric exit code is invented anywhere,
//! failures keep their `error: "Exit code N"` string channel-encoding.

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test fixture: integration-test helpers assert on real binaries/stores; unwrap/expect are the test idiom"
)]
use chrono::{DateTime, Utc};
use gurgeh_reader::event_capture::observed_events_from_spool;
use gurgeh_reader::hook_events::{HookEvent, SpoolRead};
use gurgeh_reader::redaction::EngineRedactor;
use gurgeh_schema::event::{Attribution, SessionRef};
use serde_json::{json, Value};

const SOURCE_SESSION: &str = "586597ea-2f39-4a3e-b34f-1c2ad3e5a111";
const PROJECT: &str = "/scratch/demo";

fn session_ref() -> SessionRef {
    let session = gurgeh_schema::Session::new(SOURCE_SESSION.to_string(), PROJECT.to_string());
    SessionRef {
        source_session_id: SOURCE_SESSION.to_string(),
        project_path: PROJECT.to_string(),
        session_uuid: session.id,
    }
}

fn hook(received_at: &str, hook_event: &str, payload: Value) -> HookEvent {
    HookEvent {
        received_at: received_at.parse::<DateTime<Utc>>().unwrap(),
        hook_event: hook_event.to_string(),
        payload,
    }
}

fn base(hook_event_name: &str) -> Value {
    json!({
        "session_id": SOURCE_SESSION,
        "cwd": PROJECT,
        "transcript_path": "/tmp/t.jsonl",
        "hook_event_name": hook_event_name,
    })
}

/// A spool holding one of each of the six installed hooks, shaped per the
/// Task-7 empirical addendum (Claude Code 2.1.198).
fn full_spool() -> SpoolRead {
    let mut prompt_payload = base("UserPromptSubmit");
    prompt_payload["prompt"] = json!("Fix the flaky test in ci.rs");

    let mut ok_payload = base("PostToolUse");
    ok_payload["tool_name"] = json!("Bash");
    ok_payload["tool_use_id"] = json!("toolu_ok_1");
    ok_payload["tool_input"] = json!({"command": "echo hello && exit 0"});
    ok_payload["tool_response"] =
        json!({"interrupted": false, "isImage": false, "stdout": "hello", "stderr": ""});
    ok_payload["duration_ms"] = json!(919);

    let mut failed_payload = base("PostToolUseFailure");
    failed_payload["tool_name"] = json!("Bash");
    failed_payload["tool_use_id"] = json!("toolu_fail_1");
    failed_payload["tool_input"] = json!({"command": "false"});
    failed_payload["error"] = json!("Exit code 1");
    failed_payload["is_interrupt"] = json!(false);
    failed_payload["duration_ms"] = json!(36);

    let mut stop_payload = base("Stop");
    stop_payload["stop_hook_active"] = json!(false);
    stop_payload["last_assistant_message"] = json!("All done — tests pass.");

    let mut start_payload = base("SessionStart");
    start_payload["source"] = json!("startup");
    let mut end_payload = base("SessionEnd");
    end_payload["reason"] = json!("other");

    SpoolRead {
        path: std::path::PathBuf::from("/tmp/spool.jsonl"),
        events: vec![
            hook("2026-07-02T14:00:00Z", "session-start", start_payload),
            hook("2026-07-02T14:00:05Z", "user-prompt-submit", prompt_payload),
            hook("2026-07-02T14:01:00Z", "post-tool-use", ok_payload),
            hook(
                "2026-07-02T14:02:00Z",
                "post-tool-use-failure",
                failed_payload,
            ),
            hook("2026-07-02T14:03:00Z", "stop", stop_payload),
            hook("2026-07-02T14:03:10Z", "session-end", end_payload),
        ],
        corrupt_lines: 0,
    }
}

#[test]
fn maps_all_six_hooks_to_their_v3_kinds_with_source_timestamps() {
    let events = observed_events_from_spool(&session_ref(), &full_spool(), &EngineRedactor);

    let kinds: Vec<&str> = events.iter().map(|e| e.kind.as_str()).collect();
    assert_eq!(
        kinds,
        vec![
            "session.started",
            "prompt.submitted",
            "tool.completed",
            "tool.failed",
            "turn.stopped",
            "session.ended",
        ]
    );
    for (event, spooled) in events.iter().zip(full_spool().events.iter()) {
        assert_eq!(
            event.occurred_at, spooled.received_at,
            "occurred_at is the capture-time received_at, re-read not re-clocked"
        );
        assert_eq!(
            event.attribution,
            Attribution::Observed {
                channel: "claude-code-hook".to_string()
            }
        );
        assert_eq!(event.session, session_ref());
        assert_eq!(event.schema, "gurgeh/event/3");
    }
}

#[test]
fn tool_events_keep_the_2_1_x_channel_encoding_verbatim() {
    let events = observed_events_from_spool(&session_ref(), &full_spool(), &EngineRedactor);

    let completed = &events[2];
    // OTel-GenAI alignment (§7): tool_name / tool_use_id / tool_input /
    // tool_response keep their names verbatim in the body.
    assert_eq!(completed.body["tool_name"], "Bash");
    assert_eq!(completed.body["tool_use_id"], "toolu_ok_1");
    assert_eq!(
        completed.body["tool_input"]["command"],
        "echo hello && exit 0"
    );
    assert_eq!(completed.body["tool_response"]["interrupted"], false);
    assert!(
        completed.body.get("exit_code").is_none(),
        "2.1.x has NO numeric exit code — success is channel-encoded, and \
         inventing one here would launder inference as observation"
    );

    let failed = &events[3];
    assert_eq!(
        failed.body["error"], "Exit code 1",
        "the error STRING is the only place the code appears; kept verbatim"
    );
    assert!(failed.body.get("tool_response").is_none());
    assert_eq!(failed.body["duration_ms"], 36);
}

#[test]
fn remapping_the_same_spool_mints_identical_event_ids() {
    let a = observed_events_from_spool(&session_ref(), &full_spool(), &EngineRedactor);
    let b = observed_events_from_spool(&session_ref(), &full_spool(), &EngineRedactor);
    let ids_a: Vec<String> = a.iter().map(|e| e.event_id().unwrap()).collect();
    let ids_b: Vec<String> = b.iter().map(|e| e.event_id().unwrap()).collect();
    assert_eq!(ids_a, ids_b, "re-ingest stability (§4.2)");
}

// ── SQ2: conversation text never enters the hash chain ──────────────

#[test]
fn prompt_text_is_digested_not_hashed_into_the_chain() {
    let events = observed_events_from_spool(&session_ref(), &full_spool(), &EngineRedactor);

    let submitted = &events[1];
    let canonical = submitted.canonical_json().unwrap();
    assert!(
        !canonical.contains("Fix the flaky test"),
        "SQ2: text never enters the hash chain: {canonical}"
    );
    let digest = &submitted.body["prompt_digest"];
    assert!(
        digest["sha256"].as_str().unwrap().starts_with("sha256:"),
        "pointer + digest replaces the text: {digest}"
    );
    assert_eq!(
        digest["len"],
        i64::try_from("Fix the flaky test in ci.rs".len()).unwrap()
    );
    assert!(submitted.body.get("prompt").is_none());
}

#[test]
fn last_assistant_message_on_stop_is_digested_too() {
    let events = observed_events_from_spool(&session_ref(), &full_spool(), &EngineRedactor);

    let stopped = &events[4];
    let canonical = stopped.canonical_json().unwrap();
    assert!(!canonical.contains("All done"));
    assert!(stopped.body["last_assistant_message_digest"]["sha256"]
        .as_str()
        .unwrap()
        .starts_with("sha256:"));
    assert!(stopped.body.get("last_assistant_message").is_none());
}

// ── redact-before-hash with the SHIPPED engine (ITW-31) ─────────────

#[test]
fn secrets_in_tool_output_are_redacted_before_hashing() {
    let mut spool = full_spool();
    // A fake AWS access key (the canonical docs example) in stdout — the
    // engine must kill it before the record is hashed.
    spool.events[2].payload["tool_response"]["stdout"] =
        json!("export AWS_ACCESS_KEY_ID=AKIAIOSFODNN7EXAMPLE");

    let events = observed_events_from_spool(&session_ref(), &spool, &EngineRedactor);

    let completed = &events[2];
    let canonical = completed.canonical_json().unwrap();
    assert!(
        !canonical.contains("AKIAIOSFODNN7EXAMPLE"),
        "the secret must not be welded into the immutable chain: {canonical}"
    );
    assert!(
        canonical.contains("[REDACTED:"),
        "the redaction is visible (that, never what): {canonical}"
    );
    assert!(
        !completed.redactions.is_empty(),
        "markers recorded in the hashed record"
    );
    assert_eq!(
        completed.redactions[0].policy_version,
        gurgeh_reader::redaction::DETECTOR_VERSION,
        "SQ4: policy_version is marker-level"
    );
    assert!(
        completed.redactions[0].json_path.contains("stdout"),
        "marker names what was elided: {:?}",
        completed.redactions[0]
    );
}

#[test]
fn clean_payloads_carry_an_empty_redactions_list_not_an_absent_one() {
    let events = observed_events_from_spool(&session_ref(), &full_spool(), &EngineRedactor);
    // §2.2: empty ≠ absent — an empty list asserts "policy ran, nothing
    // matched".
    assert!(events.iter().all(|e| e.redactions.is_empty()));
    assert!(events[0]
        .canonical_json()
        .unwrap()
        .contains(r#""redactions":[]"#));
}

// ── anomalies are recorded, never dropped ────────────────────────────

#[test]
fn corrupt_spool_lines_mint_an_ingest_noted_event() {
    let mut spool = full_spool();
    spool.corrupt_lines = 2;

    let events = observed_events_from_spool(&session_ref(), &spool, &EngineRedactor);

    let noted = events
        .iter()
        .find(|e| e.kind == "ingest.noted")
        .expect("corrupt lines are recorded, never dropped");
    assert_eq!(noted.body["note"], "corrupt-spool-lines");
    assert_eq!(noted.body["count"], 2);
    assert_eq!(
        noted.occurred_at,
        "2026-07-02T14:03:10Z".parse::<DateTime<Utc>>().unwrap(),
        "timestamped from the last spooled event — a source time, not the clock"
    );
}

#[test]
fn unknown_hook_events_are_recorded_as_ingest_noted() {
    let mut spool = full_spool();
    spool.events.push(hook(
        "2026-07-02T14:04:00Z",
        "pre-compaction",
        base("PreCompaction"),
    ));

    let events = observed_events_from_spool(&session_ref(), &spool, &EngineRedactor);

    let noted = events
        .iter()
        .find(|e| e.kind == "ingest.noted" && e.body["note"] == "unknown-hook-event")
        .expect("an unrecognized hook is an anomaly note, not a silent drop");
    assert_eq!(noted.body["hook_event"], "pre-compaction");
}
