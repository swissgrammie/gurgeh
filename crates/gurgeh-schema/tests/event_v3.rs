//! Event schema v3 — the content-addressed, append-only substrate
//! (docs/plans/2026-07-02-event-schema-v3-design.md, APPROVED 2026-07-13).
//!
//! The worked example in §3 is the executable specification: these tests pin
//! the exact canonical bytes and event id from the doc, so any drift between
//! the implementation and the published spec is a red test, not a debate.

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test fixture: integration-test helpers assert on real binaries/stores; unwrap/expect are the test idiom"
)]
use chrono::{DateTime, Utc};
use gurgeh_schema::event::{
    chain_entry_hash, merkle_scope_root, ApprovalBody, ApprovalSubject, Attribution, EventError,
    EventRecord, RedactionMarker, Redactor, SessionRef, EVENT_SCHEMA_V3, GENESIS_TAG,
};
use serde_json::json;

/// The §3 worked example: a `tool.failed` record built from the real
/// Claude Code 2.1.198 `PostToolUseFailure` payload shape.
fn worked_example_record() -> EventRecord {
    EventRecord {
        schema: EVENT_SCHEMA_V3.to_string(),
        kind: "tool.failed".to_string(),
        session: SessionRef {
            source_session_id: "586597ea-2f39-4a3e-b34f-1c2ad3e5a111".to_string(),
            project_path: "/scratch/demo".to_string(),
            session_uuid: "f3b4a2c1-9d8e-5a7b-8c6d-0e1f2a3b4c5d".parse().unwrap(),
        },
        occurred_at: "2026-07-02T14:03:07.412Z".parse::<DateTime<Utc>>().unwrap(),
        attribution: Attribution::Observed {
            channel: "claude-code-hook".to_string(),
        },
        redactions: vec![],
        body: json!({
            "hook_event_name": "PostToolUseFailure",
            "tool_name": "Bash",
            "tool_use_id": "toolu_01VDoV5tDXan7odYrvTuaFXD",
            "tool_input": { "command": "false", "description": "Run false" },
            "error": "Exit code 1",
            "is_interrupt": false,
            "duration_ms": 36
        }),
    }
}

/// Canonical JCS bytes from the design doc §3 — 552 bytes, verified against
/// `shasum -a 256` independently of this codebase.
const WORKED_EXAMPLE_JCS: &str = r#"{"attribution":{"observed":{"channel":"claude-code-hook"}},"body":{"duration_ms":36,"error":"Exit code 1","hook_event_name":"PostToolUseFailure","is_interrupt":false,"tool_input":{"command":"false","description":"Run false"},"tool_name":"Bash","tool_use_id":"toolu_01VDoV5tDXan7odYrvTuaFXD"},"kind":"tool.failed","occurred_at":"2026-07-02T14:03:07.412Z","redactions":[],"schema":"gurgeh/event/3","session":{"project_path":"/scratch/demo","session_uuid":"f3b4a2c1-9d8e-5a7b-8c6d-0e1f2a3b4c5d","source_session_id":"586597ea-2f39-4a3e-b34f-1c2ad3e5a111"}}"#;

const WORKED_EXAMPLE_ID: &str =
    "sha256:db9892e0d1363687990595e22273dbfee2a7922c14355221343030c2dbf5ba62";

// ── §3: JCS canonicalization + content-addressed ids ────────────────

#[test]
fn worked_example_canonicalizes_to_the_doc_bytes() {
    let record = worked_example_record();
    let canonical = record.canonical_json().expect("valid record");
    assert_eq!(canonical.len(), 552, "the doc says 552 bytes");
    assert_eq!(canonical, WORKED_EXAMPLE_JCS);
}

#[test]
fn worked_example_event_id_matches_the_doc() {
    let record = worked_example_record();
    assert_eq!(record.event_id().expect("valid record"), WORKED_EXAMPLE_ID);
}

#[test]
fn identical_records_mint_identical_ids_and_changed_body_mints_a_new_one() {
    // Re-ingest stability (§4.2): identical sources ⇒ identical record ⇒
    // identical id. A changed derivation ⇒ a NEW id, never a rewrite.
    let a = worked_example_record();
    let b = worked_example_record();
    assert_eq!(a.event_id().unwrap(), b.event_id().unwrap());

    let mut c = worked_example_record();
    c.body["error"] = json!("Exit code 2");
    assert_ne!(a.event_id().unwrap(), c.event_id().unwrap());
}

#[test]
fn key_insertion_order_does_not_change_the_id() {
    // JCS sorts keys: two bodies with the same content in different insertion
    // order are the SAME event.
    let mut a = worked_example_record();
    a.body = json!({"zeta": 1, "alpha": {"b": 2, "a": 3}});
    let mut b = worked_example_record();
    b.body = json!({"alpha": {"a": 3, "b": 2}, "zeta": 1});
    assert_eq!(a.event_id().unwrap(), b.event_id().unwrap());
}

// ── §3: the JCS number footgun — integers only, |n| ≤ 2^53−1 ────────

#[test]
fn float_in_body_is_rejected_before_hashing() {
    let mut record = worked_example_record();
    record.body["duration_ms"] = json!(36.5);
    let err = record.canonical_json().unwrap_err();
    assert!(
        matches!(err, EventError::NonCanonicalNumber { .. }),
        "floats must never enter a hashed record: {err:?}"
    );
}

#[test]
fn integer_beyond_2_pow_53_minus_1_is_rejected() {
    // Beyond 2^53−1 IEEE-754 doubles lose integer precision — JCS/ES6
    // serialization would be ambiguous. Encode as a string instead.
    let mut record = worked_example_record();
    record.body["big_counter"] = json!(9_007_199_254_740_992u64); // 2^53
    assert!(record.canonical_json().is_err());

    record.body["big_counter"] = json!(9_007_199_254_740_991u64); // 2^53 − 1
    assert!(record.canonical_json().is_ok(), "2^53−1 itself is fine");

    record.body["big_counter"] = json!(-9_007_199_254_740_991i64);
    assert!(
        record.canonical_json().is_ok(),
        "negative bound is symmetric"
    );
}

// ── §2.2: attribution — observed vs inferred, sources named ─────────

#[test]
fn inferred_attribution_names_its_sources_in_the_serialized_form() {
    let mut record = worked_example_record();
    record.kind = "outcome.derived".to_string();
    record.attribution = Attribution::Inferred {
        derived_from: vec![WORKED_EXAMPLE_ID.to_string()],
        method: "transcript-parse".to_string(),
    };
    let canonical = record.canonical_json().unwrap();
    assert!(
        canonical.contains(r#""attribution":{"inferred":{"derived_from":["sha256:db9892e0"#),
        "inferred facts carry their sources inside the hashed bytes: {canonical}"
    );
    assert!(canonical.contains(r#""method":"transcript-parse""#));
}

// ── §4.1: hash chain entry hashes ────────────────────────────────────

#[test]
fn genesis_entry_hash_uses_the_fixed_tag() {
    // entry_hash = sha256(prev_entry_hash || event_id), genesis uses the
    // fixed tag. Golden vector computed independently with python hashlib.
    assert_eq!(GENESIS_TAG, "gurgeh/event/3:genesis");
    let e1 = chain_entry_hash(None, WORKED_EXAMPLE_ID);
    assert_eq!(
        e1,
        "sha256:e8a6b5206322f715c047f540ddebb5206ef5cbbec0ed2189b6c3c540a746e2fc"
    );
}

#[test]
fn chain_links_and_any_past_edit_breaks_every_subsequent_hash() {
    let e1 = chain_entry_hash(None, WORKED_EXAMPLE_ID);
    let id2 = "sha256:1111111111111111111111111111111111111111111111111111111111111111";
    let e2 = chain_entry_hash(Some(&e1), id2);
    assert_eq!(
        e2,
        "sha256:05098d38671d0f4db4deb7588358c851720e8caa7ee6eb313790523d890a41a6"
    );
    // Rewrite entry 1 (different event id) ⇒ e2 no longer verifies.
    let tampered_e1 = chain_entry_hash(None, id2);
    assert_ne!(chain_entry_hash(Some(&tampered_e1), id2), e2);
}

// ── §4.3: approval binds to content via a sorted-ids Merkle root ────

#[test]
fn merkle_scope_root_is_order_independent_and_content_bound() {
    let ids = vec!["sha256:bbbb".to_string(), "sha256:aaaa".to_string()];
    let root_ab = merkle_scope_root(&ids);
    let root_ba = merkle_scope_root(&["sha256:aaaa".to_string(), "sha256:bbbb".to_string()]);
    assert_eq!(root_ab, root_ba, "sorted-ids root is order-independent");

    // Golden vectors (independent python hashlib): leaf = sha256(id bytes),
    // parent = sha256(left ‖ right), odd last node carried up.
    assert_eq!(
        merkle_scope_root(&["sha256:aaaa".to_string()]),
        "sha256:6032ab112489c857ff2a4b58cd21bdb5df3112bedcb08855d83456178e8593ba"
    );
    assert_eq!(
        root_ab,
        "sha256:c136042b4f99074d3ac717ff887bd99f008c9e756fb552874ef3aed7c192ba69"
    );
    assert_eq!(
        merkle_scope_root(&[
            "sha256:cccc".to_string(),
            "sha256:aaaa".to_string(),
            "sha256:bbbb".to_string(),
        ]),
        "sha256:7ebfc914d905aef5fa396d308e623f77e7a0b197a9a1761f1cc13505bf6c2b29"
    );
    // New events joining the scope diverge the root — that divergence is how
    // consumers compute approval coverage.
    assert_ne!(merkle_scope_root(&["sha256:aaaa".to_string()]), root_ab);
}

#[test]
fn empty_scope_root_is_the_hash_of_nothing() {
    assert_eq!(
        merkle_scope_root(&[]),
        "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
}

#[test]
fn approval_body_subject_is_typed_per_sq1() {
    // SQ1: `ApprovalBody.subject` is `{kind, id}` so per-task/per-file become
    // additive subject kinds later, never a contract break.
    let body = ApprovalBody {
        subject: ApprovalSubject {
            kind: "prompt".to_string(),
            id: "0d38a026-73b5-5f2f-a127-27fe08b5b1f6".to_string(),
        },
        scope_root: merkle_scope_root(&[WORKED_EXAMPLE_ID.to_string()]),
        scope_count: 1,
        reviewer: "graham".to_string(),
        note: None,
    };
    let v = serde_json::to_value(&body).unwrap();
    assert_eq!(v["subject"]["kind"], "prompt");
    assert_eq!(v["subject"]["id"], "0d38a026-73b5-5f2f-a127-27fe08b5b1f6");
    assert_eq!(v["scope_count"], 1);
    assert!(v["scope_root"].as_str().unwrap().starts_with("sha256:"));
}

// ── §5: the redact-before-hash slot ──────────────────────────────────

/// A test redactor: blanks `$.tool_input.command` and marks it.
struct BlankCommand;
impl Redactor for BlankCommand {
    fn redact(&self, body: &mut serde_json::Value) -> Vec<RedactionMarker> {
        let Some(cmd) = body.pointer_mut("/tool_input/command") else {
            return vec![];
        };
        *cmd = serde_json::Value::String("[REDACTED]".to_string());
        vec![RedactionMarker {
            json_path: "$.tool_input.command".to_string(),
            rule_id: "test:blank-command".to_string(),
            content_sha256: None,
            policy_version: self.policy_version().to_string(),
        }]
    }
    fn policy_version(&self) -> &'static str {
        "test-policy-v1"
    }
}

#[test]
fn redaction_runs_before_hashing_by_construction() {
    // §5.1: the redacted form IS the canonical event — the id commits to what
    // we are willing to store, and verification never needs the secret.
    let unredacted_id = worked_example_record().event_id().unwrap();

    let mut record = worked_example_record();
    let redactor = BlankCommand;
    record.redactions = redactor.redact(&mut record.body);
    let redacted_id = record.event_id().unwrap();

    assert_ne!(
        unredacted_id, redacted_id,
        "the id commits to the redacted form"
    );
    let canonical = record.canonical_json().unwrap();
    assert!(!canonical.contains(r#""command":"false""#), "secret gone");
    assert!(
        canonical.contains("test:blank-command"),
        "marker in the hashed bytes"
    );
    assert!(
        canonical.contains(r#""policy_version":"test-policy-v1""#),
        "SQ4: policy_version is marker-level: {canonical}"
    );
}

#[test]
fn empty_redactions_list_is_serialized_not_skipped() {
    // §2.2: empty ≠ absent — an empty list asserts "policy ran, nothing
    // matched". It must appear in the canonical bytes.
    let canonical = worked_example_record().canonical_json().unwrap();
    assert!(canonical.contains(r#""redactions":[]"#));
}

// ── envelope: record hashed, log metadata not ────────────────────────

#[test]
fn log_meta_is_outside_the_hash() {
    use gurgeh_schema::event::{EventEnvelope, LogMeta};
    let record = worked_example_record();
    let event_id = record.event_id().unwrap();
    let envelope = EventEnvelope {
        event_id: event_id.clone(),
        record,
        log: LogMeta {
            seq: 0,
            entry_hash: chain_entry_hash(None, &event_id),
            prev_entry_hash: None,
            appended_at: Utc::now(),
            writer: "gurgeh 0.1.1".to_string(),
        },
    };
    // Identity is derived from the record alone: a different writer/seq
    // produces the same event_id (locality vs identity split, §2.2).
    assert_eq!(envelope.record.event_id().unwrap(), envelope.event_id);
    // And the envelope round-trips losslessly (it is the .gel.jsonl line).
    let line = serde_json::to_string(&envelope).unwrap();
    let back: EventEnvelope = serde_json::from_str(&line).unwrap();
    assert_eq!(back.event_id, envelope.event_id);
    assert_eq!(back.log.seq, 0);
    assert_eq!(back.record.event_id().unwrap(), envelope.event_id);
}
