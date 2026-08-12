//! Hook spool → v3 observed events (design §2.1, ITW-28).
//!
//! Each spooled hook envelope becomes one observed [`EventRecord`]: the body
//! is the (redacted) verbatim hook payload, `occurred_at` is the spool's
//! capture-time `received_at` (re-read, never re-clocked — §4.2), and the
//! kind comes from the hook name. The empirical 2.1.x facts are preserved,
//! not "fixed": success is channel-encoded (`PostToolUse` ⇒ tool.completed),
//! failures keep their `error: "Exit code N"` string, and no numeric exit
//! code is ever invented.
//!
//! SQ2 discipline: conversation text never enters the hash chain. The
//! `prompt` (`UserPromptSubmit`) and `last_assistant_message` (Stop) payload
//! fields are replaced by `{sha256, len}` digests before hashing — the text
//! itself stays in Claude Code's transcript, readable locally.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use gurgeh_schema::event::{Attribution, EventRecord, Redactor, SessionRef, EVENT_SCHEMA_V3};

use crate::hook_events::{normalize_event_name, HookEvent, SpoolRead};

/// Attribution channel for hook-observed events.
pub const HOOK_CHANNEL: &str = "claude-code-hook";

/// Is this spool envelope the `SessionEnd` hook? (SQ3's "session ended" prune
/// gate keys off it.)
pub fn is_session_end_event(hook_event: &str) -> bool {
    normalize_event_name(hook_event) == "sessionend"
}
/// Attribution channel for ingest bookkeeping (`ingest.noted`).
pub const INGEST_CHANNEL: &str = "gurgeh-ingest";

/// Map a session's spool to observed v3 events, in spool order. Corrupt
/// lines and unrecognized hook names become `ingest.noted` events —
/// anomalies are recorded, never dropped (§2.1).
// One assembly pass over spool records (190 lines); decomposing would
// scatter the event-kind dispatch the design doc keeps in one place.
#[allow(
    clippy::too_many_lines,
    reason = "single assembly pass over spool event kinds (design §2.1)"
)]
pub fn observed_events_from_spool(
    session: &SessionRef,
    spool: &SpoolRead,
    redactor: &dyn Redactor,
) -> Vec<EventRecord> {
    let mut events = Vec::with_capacity(spool.events.len().saturating_add(1));
    for hook in &spool.events {
        events.push(observed_event(session, hook, redactor));
    }
    // A corrupt spool line means capture wrote something ingest cannot read:
    // recorded as bookkeeping, timestamped from the last readable event (a
    // source time, not the clock — a fully corrupt spool emits nothing and
    // is retained by the SQ3 prune gate instead).
    if spool.corrupt_lines > 0 {
        if let Some(last) = spool.events.last() {
            let mut body = json!({
                "note": "corrupt-spool-lines",
                "count": spool.corrupt_lines,
            });
            let redactions = redactor.redact(&mut body);
            events.push(EventRecord {
                schema: EVENT_SCHEMA_V3.to_string(),
                kind: "ingest.noted".to_string(),
                session: session.clone(),
                occurred_at: last.received_at,
                attribution: Attribution::Observed {
                    channel: INGEST_CHANNEL.to_string(),
                },
                redactions,
                body,
            });
        }
    }
    events
}

/// One spooled hook → one observed record.
fn observed_event(session: &SessionRef, hook: &HookEvent, redactor: &dyn Redactor) -> EventRecord {
    let normalized = normalize_event_name(&hook.hook_event);
    // Order matters: "posttoolusefailure" contains "posttooluse".
    let kind = match normalized.as_str() {
        "sessionstart" => "session.started",
        "userpromptsubmit" => "prompt.submitted",
        "posttoolusefailure" => "tool.failed",
        "posttooluse" => "tool.completed",
        "stop" => "turn.stopped",
        "sessionend" => "session.ended",
        _ => "ingest.noted",
    };

    let (mut body, channel) = if kind == "ingest.noted" {
        // Unknown hook: keep the whole envelope visible as bookkeeping.
        (
            json!({
                "note": "unknown-hook-event",
                "hook_event": hook.hook_event,
                "payload": hook.payload.clone(),
            }),
            INGEST_CHANNEL,
        )
    } else {
        (hook.payload.clone(), HOOK_CHANNEL)
    };

    // SQ2: conversation text is digested out BEFORE the redaction pass and
    // BEFORE hashing — text never enters the chain, full stop.
    match kind {
        "prompt.submitted" => digest_text_field(&mut body, "prompt"),
        "turn.stopped" => digest_text_field(&mut body, "last_assistant_message"),
        _ => {}
    }

    let redactions = redactor.redact(&mut body);
    EventRecord {
        schema: EVENT_SCHEMA_V3.to_string(),
        kind: kind.to_string(),
        session: session.clone(),
        occurred_at: hook.received_at,
        attribution: Attribution::Observed {
            channel: channel.to_string(),
        },
        redactions,
        body,
    }
}

/// Replace `field` (when present as a string) with `<field>_digest =
/// {sha256, len}`. Deterministic, so re-ingest stability holds.
fn digest_text_field(body: &mut Value, field: &str) {
    let Some(obj) = body.as_object_mut() else {
        return;
    };
    let Some(Value::String(text)) = obj.get(field) else {
        return;
    };
    let replacement = text_digest(text);
    obj.remove(field);
    obj.insert(format!("{field}_digest"), replacement);
}

/// `{sha256, len}` digest object for text that must not enter the chain.
fn text_digest(text: &str) -> Value {
    let digest = Sha256::digest(text.as_bytes());
    let mut hex = String::with_capacity(digest.len().saturating_mul(2));
    for b in &digest {
        use std::fmt::Write;
        write!(hex, "{b:02x}").expect("writing to a String cannot fail");
    }
    json!({
        "sha256": format!("sha256:{hex}"),
        "len": text.len(),
    })
}

// ─── Transcript adapter: derived events (the JSONL fallback lane) ───

/// The full per-session v3 event stream: observed events from the spool
/// first (in spool order), then the transcript-derived lanes — every one
/// honestly labeled `inferred` with its method — then jj snapshots
/// (observed via plumbing), then `outcome.derived` naming the exact
/// exit-code events it consumed.
///
/// Observed-wins (§2.1): a command whose `tool_use_id` was hook-observed
/// gets NO `command.executed` shadow — `tool.completed`/`tool.failed`
/// already carry the execution facts at higher fidelity.
// One assembly pass over session+spool (190 lines); decomposing would
// scatter the event-kind dispatch.
#[allow(
    clippy::too_many_lines,
    reason = "single assembly pass over event kinds (design §2.1)"
)]
pub fn derive_v3_events(
    session: &gurgeh_schema::Session,
    spool: &SpoolRead,
    transcript_path: &std::path::Path,
    redactor: &dyn Redactor,
) -> Vec<EventRecord> {
    let session_ref = SessionRef {
        source_session_id: session.source_session_id.clone(),
        project_path: session.project_path.clone(),
        session_uuid: session.id,
    };
    let mut events = observed_events_from_spool(&session_ref, spool, redactor);

    // tool_use_ids covered by an observed tool.completed / tool.failed —
    // their commands are superseded, and outcome.derived cites the observed
    // event ids as sources.
    let mut observed_tool_ids: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();
    for event in &events {
        if matches!(event.kind.as_str(), "tool.completed" | "tool.failed") {
            if let (Some(tool_id), Ok(event_id)) = (
                event.body.get("tool_use_id").and_then(Value::as_str),
                event.event_id(),
            ) {
                observed_tool_ids.insert(tool_id.to_string(), event_id);
            }
        }
    }

    let inferred = |method: &str| Attribution::Inferred {
        derived_from: vec![],
        method: method.to_string(),
    };
    let derived = |kind: &str,
                   occurred_at: chrono::DateTime<chrono::Utc>,
                   attribution: Attribution,
                   mut body: Value| {
        let redactions = redactor.redact(&mut body);
        EventRecord {
            schema: EVENT_SCHEMA_V3.to_string(),
            kind: kind.to_string(),
            session: session_ref.clone(),
            occurred_at,
            attribution,
            redactions,
            body,
        }
    };

    // message.recorded — SQ2: pointer + digest, never text (§5.2).
    for msg in &session.conversation {
        let body = json!({
            "role": serde_json::to_value(&msg.role).unwrap_or(Value::Null),
            "transcript": {
                "path": transcript_path.to_string_lossy(),
                "source_uuid": msg.source_uuid,
                "index": msg.index,
            },
            "text_digest": text_digest(&msg.text),
            "is_compact_summary": msg.is_compact_summary,
        });
        events.push(derived(
            "message.recorded",
            msg.timestamp,
            inferred("transcript-parse"),
            body,
        ));
    }

    // tool_call.recorded — incl. `failed` for the non-Bash errors that fire
    // no hook in 2.1.x; results are digested (execution output belongs to
    // the transcript; observed tool events carry redacted output when hooks
    // fired).
    for msg in &session.conversation {
        for call in &msg.tool_calls {
            let mut body = json!({
                "tool_name": call.tool_name,
                "input": call.input.clone(),
            });
            let obj = body.as_object_mut().expect("object literal");
            if let Some(id) = &call.tool_use_id {
                obj.insert("tool_use_id".to_string(), json!(id));
            }
            if let Some(failed) = call.failed {
                obj.insert("failed".to_string(), json!(failed));
            }
            if let Some(ms) = call.duration_ms {
                obj.insert("duration_ms".to_string(), json!(ms));
            }
            if let Some(result) = &call.result {
                obj.insert("result_digest".to_string(), text_digest(result));
            }
            events.push(derived(
                "tool_call.recorded",
                msg.timestamp,
                inferred("transcript-parse"),
                body,
            ));
        }
    }

    // command.executed — ONLY for commands no hook observed (observed-wins).
    let mut command_event_ids: Vec<String> = Vec::new();
    for cmd in &session.commands {
        if cmd
            .tool_use_id
            .as_deref()
            .is_some_and(|id| observed_tool_ids.contains_key(id))
        {
            continue;
        }
        let mut body = json!({
            "command": cmd.command,
            "exit_code_source": "inferred",
        });
        let obj = body.as_object_mut().expect("object literal");
        if let Some(id) = &cmd.tool_use_id {
            obj.insert("tool_use_id".to_string(), json!(id));
        }
        if let Some(code) = cmd.exit_code {
            obj.insert("exit_code".to_string(), json!(code));
        }
        if let Some(ms) = cmd.duration_ms {
            obj.insert("duration_ms".to_string(), json!(ms));
        }
        let event = derived(
            "command.executed",
            cmd.timestamp,
            inferred("transcript-parse"),
            body,
        );
        if let Ok(id) = event.event_id() {
            command_event_ids.push(id);
        }
        events.push(event);
    }

    // file.changed — Edit/Write extraction or bash regex; genuinely
    // inferred either way. Timestamped at session start pending per-change
    // source times (stable across per-turn re-ingest of a growing session).
    for change in &session.files_changed {
        let mut body = json!({
            "path": change.path,
            "change_type": serde_json::to_value(&change.change_type).unwrap_or(Value::Null),
            "lines_added": change.lines_added,
            "lines_removed": change.lines_removed,
        });
        if let Some(prev) = &change.previous_path {
            body.as_object_mut()
                .expect("object literal")
                .insert("previous_path".to_string(), json!(prev));
        }
        events.push(derived(
            "file.changed",
            session.started_at,
            inferred("transcript-parse:file-ops"),
            body,
        ));
    }

    // compaction.recorded
    for compaction in &session.compactions {
        let mut body = json!({
            "trigger": serde_json::to_value(&compaction.trigger).unwrap_or(Value::Null),
            "last_message_uuid": compaction.last_message_uuid,
        });
        if let Some(tokens) = compaction.pre_tokens {
            body.as_object_mut()
                .expect("object literal")
                .insert("pre_tokens".to_string(), json!(tokens));
        }
        events.push(derived(
            "compaction.recorded",
            compaction.timestamp,
            inferred("transcript-parse"),
            body,
        ));
    }

    // vcs.snapshot.recorded — jj plumbing output is observed, not parsed
    // out of conversation text.
    for change in &session.jj_changes {
        let mut body = json!({
            "change_id": change.change_id,
            "commit_id": change.commit_id,
            "description": change.description,
            "files": change.files,
            "lines_added": change.lines_added,
            "lines_removed": change.lines_removed,
        });
        // Multi-repo attribution (ITW-62): absent for legacy single-repo
        // data, so pre-existing event ids stay stable (§4.2).
        if let Some(root) = &change.repo_root {
            body.as_object_mut()
                .expect("object literal")
                .insert("repo_root".to_string(), json!(root));
        }
        events.push(derived(
            "vcs.snapshot.recorded",
            change.timestamp,
            Attribution::Observed {
                channel: "jj".to_string(),
            },
            body,
        ));
    }

    // outcome.derived — names the exact exit-code events it consumed:
    // observed tool events win; inferred command.executed events fill gaps.
    let mut derived_from: Vec<String> = observed_tool_ids.into_values().collect();
    derived_from.extend(command_event_ids);
    derived_from.sort();
    events.push(derived(
        "outcome.derived",
        session.ended_at,
        Attribution::Inferred {
            derived_from,
            method: "derive_session_outcome".to_string(),
        },
        json!({
            "outcome": serde_json::to_value(&session.outcome).unwrap_or(Value::Null),
        }),
    ));

    events
}
