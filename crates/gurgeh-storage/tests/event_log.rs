//! The append-only v3 event log (design §4, §6.1):
//! `~/.gurgeh/log/<project_hash>/<session-uuid>.gel.jsonl`, one
//! `EventEnvelope` per line, `O_APPEND`, hash-chained, deduplicated on
//! `event_id` so re-ingest is a byte-for-byte no-op, with the chain head
//! mirrored into index.db as a second witness.

#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    reason = "test fixture: integration-test helpers assert on real binaries/stores; unwrap/expect are the test idiom"
)]
use chrono::{DateTime, Utc};
use gurgeh_schema::event::{
    chain_entry_hash, Attribution, EventRecord, SessionRef, EVENT_SCHEMA_V3,
};
use serde_json::json;
use tempfile::TempDir;

use gurgeh_storage::event_log::{read_log, verify_log};
use gurgeh_storage::{project_hash, LocalStore};

const PROJECT: &str = "/scratch/demo";
const SOURCE_SESSION: &str = "586597ea-2f39-4a3e-b34f-1c2ad3e5a111";

fn session_ref() -> SessionRef {
    let session = gurgeh_schema::Session::new(SOURCE_SESSION.to_string(), PROJECT.to_string());
    SessionRef {
        source_session_id: SOURCE_SESSION.to_string(),
        project_path: PROJECT.to_string(),
        session_uuid: session.id,
    }
}

fn record(kind: &str, occurred_at: &str, body: serde_json::Value) -> EventRecord {
    EventRecord {
        schema: EVENT_SCHEMA_V3.to_string(),
        kind: kind.to_string(),
        session: session_ref(),
        occurred_at: occurred_at.parse::<DateTime<Utc>>().unwrap(),
        attribution: Attribution::Observed {
            channel: "claude-code-hook".to_string(),
        },
        redactions: vec![],
        body,
    }
}

fn two_records() -> Vec<EventRecord> {
    vec![
        record(
            "session.started",
            "2026-07-02T14:00:00Z",
            json!({"hook_event_name": "SessionStart", "source": "startup"}),
        ),
        record(
            "tool.completed",
            "2026-07-02T14:03:07.412Z",
            json!({"hook_event_name": "PostToolUse", "tool_name": "Bash",
                   "tool_use_id": "toolu_01", "duration_ms": 919}),
        ),
    ]
}

struct Harness {
    _tmp: TempDir,
    store: LocalStore,
}

fn harness() -> Harness {
    let tmp = TempDir::new().unwrap();
    let store = LocalStore::open(tmp.path()).unwrap();
    Harness { _tmp: tmp, store }
}

fn log_path(store: &LocalStore) -> std::path::PathBuf {
    store
        .layout()
        .session_log_path(&project_hash(PROJECT), &session_ref().session_uuid)
}

// ── append: chained, sequenced, mirrored ─────────────────────────────

#[test]
fn append_writes_chained_envelopes_with_seq_and_mirrored_head() {
    let h = harness();

    let report = h.store.append_events(&two_records()).unwrap();

    assert_eq!(report.appended, 2);
    assert_eq!(report.duplicates_skipped, 0);

    let log = read_log(&log_path(&h.store));
    assert_eq!(log.envelopes.len(), 2);
    assert_eq!(log.corrupt_lines, 0);

    let [first, second] = &log.envelopes[..] else {
        panic!("two envelopes")
    };
    // seq is THE ordering authority (§2.3): assigned at append, increasing.
    assert_eq!(first.log.seq, 0);
    assert_eq!(second.log.seq, 1);
    // ids are content addresses; entry hashes chain per §4.1.
    assert_eq!(first.event_id, first.record.event_id().unwrap());
    assert_eq!(
        first.log.entry_hash,
        chain_entry_hash(None, &first.event_id)
    );
    assert_eq!(first.log.prev_entry_hash, None);
    assert_eq!(
        second.log.entry_hash,
        chain_entry_hash(Some(&first.log.entry_hash), &second.event_id)
    );
    assert_eq!(
        second.log.prev_entry_hash.as_deref(),
        Some(first.log.entry_hash.as_str())
    );
    assert!(first.log.writer.starts_with("gurgeh "), "writer recorded");

    // Chain head mirrored into index.db on every append (§4.1's second
    // witness).
    let head = index_head(&h.store).expect("head mirrored");
    assert_eq!(head, (1, second.log.entry_hash.clone()));
    assert_eq!(
        index_event_count(&h.store),
        2,
        "events mirrored for querying"
    );
}

/// Read the mirrored chain head straight out of index.db (a second
/// connection — `SQLite` is fine with that and it keeps test-only accessors
/// off the production API).
fn index_head(store: &LocalStore) -> Option<(i64, String)> {
    let conn = rusqlite::Connection::open(store.layout().index_db_path()).unwrap();
    conn.query_row(
        "SELECT seq, entry_hash FROM log_heads WHERE session_uuid = ?1",
        [session_ref().session_uuid.to_string()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .ok()
}

fn index_event_count(store: &LocalStore) -> i64 {
    let conn = rusqlite::Connection::open(store.layout().index_db_path()).unwrap();
    conn.query_row(
        "SELECT COUNT(*) FROM events WHERE session_uuid = ?1",
        [session_ref().session_uuid.to_string()],
        |r| r.get(0),
    )
    .unwrap()
}

#[test]
fn re_appending_the_same_records_is_a_byte_for_byte_no_op() {
    // §4.2 re-ingest stability: re-processing the same sources appends
    // nothing new — the file must be IDENTICAL, not merely equivalent.
    let h = harness();
    h.store.append_events(&two_records()).unwrap();
    let before = std::fs::read(log_path(&h.store)).unwrap();

    let report = h.store.append_events(&two_records()).unwrap();

    assert_eq!(report.appended, 0);
    assert_eq!(report.duplicates_skipped, 2);
    let after = std::fs::read(log_path(&h.store)).unwrap();
    assert_eq!(before, after, "re-ingest must be a byte-for-byte no-op");
}

#[test]
fn a_changed_derivation_appends_alongside_the_old_event() {
    // §4.2 case 3: a parser/policy improvement produces a different body ⇒ a
    // NEW event id appended alongside the old one. Nothing is ever rewritten.
    let h = harness();
    h.store.append_events(&two_records()).unwrap();

    let mut improved = two_records();
    improved[1].body["duration_ms"] = json!(920);
    let report = h.store.append_events(&improved).unwrap();

    assert_eq!(report.appended, 1, "only the changed derivation is new");
    assert_eq!(report.duplicates_skipped, 1);
    let log = read_log(&log_path(&h.store));
    assert_eq!(log.envelopes.len(), 3, "old evidence retained");
    assert_eq!(log.envelopes[2].log.seq, 2);
}

// ── verify: tamper-evidence + anomaly notes ──────────────────────────

#[test]
fn verify_reports_a_clean_log_as_ok() {
    let h = harness();
    h.store.append_events(&two_records()).unwrap();

    let report = verify_log(&log_path(&h.store));

    assert!(report.chain_ok, "anomalies: {:?}", report.anomalies);
    assert_eq!(report.events, 2);
    assert_eq!(report.first_divergence_seq, None);
    assert!(report.anomalies.is_empty());
}

#[test]
fn rewriting_a_past_line_breaks_verification_from_that_entry() {
    // The strongest tamper case: the attacker rewrites line 0 CONSISTENTLY
    // (recomputed event_id and entry_hash). The next entry's stored
    // prev_entry_hash no longer matches — the chain catches it.
    let h = harness();
    h.store.append_events(&two_records()).unwrap();
    let path = log_path(&h.store);

    let raw = std::fs::read_to_string(&path).unwrap();
    let mut lines: Vec<String> = raw.lines().map(str::to_string).collect();
    let mut tampered: gurgeh_schema::event::EventEnvelope =
        serde_json::from_str(&lines[0]).unwrap();
    tampered.record.body["source"] = json!("tampered");
    tampered.event_id = tampered.record.event_id().unwrap();
    tampered.log.entry_hash = chain_entry_hash(None, &tampered.event_id);
    lines[0] = serde_json::to_string(&tampered).unwrap();
    std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();

    let report = verify_log(&path);

    assert!(!report.chain_ok);
    assert_eq!(
        report.first_divergence_seq,
        Some(1),
        "divergence surfaces at the first entry whose chain no longer links"
    );
}

#[test]
fn editing_a_body_without_recomputing_the_id_is_caught_immediately() {
    let h = harness();
    h.store.append_events(&two_records()).unwrap();
    let path = log_path(&h.store);

    let raw = std::fs::read_to_string(&path).unwrap();
    let mut lines: Vec<String> = raw.lines().map(str::to_string).collect();
    let mut tampered: gurgeh_schema::event::EventEnvelope =
        serde_json::from_str(&lines[1]).unwrap();
    tampered.record.body["tool_name"] = json!("NotBash");
    lines[1] = serde_json::to_string(&tampered).unwrap();
    std::fs::write(&path, format!("{}\n", lines.join("\n"))).unwrap();

    let report = verify_log(&path);

    assert!(!report.chain_ok);
    assert_eq!(report.first_divergence_seq, Some(1));
}

#[test]
fn occurred_at_regression_is_an_anomaly_note_never_an_error() {
    // §2.3: wall clocks jump (NTP, sleep/wake). A regressing occurred_at is
    // appended anyway and reported as an anomaly — verification still passes.
    let h = harness();
    let records = vec![
        record("session.started", "2026-07-02T14:00:00Z", json!({"n": 1})),
        record("turn.stopped", "2026-07-02T13:59:00Z", json!({"n": 2})),
    ];

    h.store.append_events(&records).unwrap();
    let report = verify_log(&log_path(&h.store));

    assert!(report.chain_ok, "skew is not tampering");
    assert_eq!(
        report.anomalies.len(),
        1,
        "the regression is reported: {:?}",
        report.anomalies
    );
    assert!(report.anomalies[0].contains("occurred_at"));
}

// ── crash safety ─────────────────────────────────────────────────────

#[test]
fn append_after_a_crashed_partial_line_recovers_and_chains_from_last_valid() {
    let h = harness();
    h.store.append_events(&two_records()[..1]).unwrap();
    let path = log_path(&h.store);
    // Simulate a crash mid-write: a partial line with no trailing newline.
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        f.write_all(br#"{"event_id":"sha256:trunc"#).unwrap();
    }

    let report = h.store.append_events(&two_records()[1..]).unwrap();

    assert_eq!(report.appended, 1);
    let log = read_log(&path);
    assert_eq!(log.envelopes.len(), 2, "both real events parse");
    assert_eq!(log.corrupt_lines, 1, "the crash artifact is counted");
    // The new entry chains from the last VALID entry, not the debris.
    assert_eq!(
        log.envelopes[1].log.prev_entry_hash.as_deref(),
        Some(log.envelopes[0].log.entry_hash.as_str())
    );
    let verify = verify_log(&path);
    assert!(
        verify.chain_ok,
        "a crash artifact is an anomaly, not tampering"
    );
    assert!(verify
        .anomalies
        .iter()
        .any(|a| a.contains("corrupt") || a.contains("unparseable")));
}

#[test]
fn append_repairs_index_rows_lost_to_a_crash_between_file_and_mirror() {
    // Crash window: file append succeeded, index mirror didn't. The next
    // append self-heals the index from the file (the file is the source of
    // truth; the index is a rebuildable witness).
    let h = harness();
    h.store.append_events(&two_records()[..1]).unwrap();
    let session_uuid = session_ref().session_uuid;
    {
        let conn = rusqlite::Connection::open(h.store.layout().index_db_path()).unwrap();
        conn.execute(
            "DELETE FROM events WHERE session_uuid = ?1",
            [session_uuid.to_string()],
        )
        .unwrap();
        conn.execute(
            "DELETE FROM log_heads WHERE session_uuid = ?1",
            [session_uuid.to_string()],
        )
        .unwrap();
    }
    assert_eq!(index_head(&h.store), None);

    h.store.append_events(&two_records()[1..]).unwrap();

    let head = index_head(&h.store).expect("head restored");
    assert_eq!(head.0, 1, "head restored to the file's tail");
    assert_eq!(
        index_event_count(&h.store),
        2,
        "both events mirrored, including the one whose mirror was lost"
    );
}

// ── the number rule is enforced at the storage door too ──────────────

#[test]
fn a_record_with_a_float_is_refused_not_silently_mangled() {
    let h = harness();
    let mut records = two_records();
    records[0].body["ratio"] = json!(0.5);

    let err = h.store.append_events(&records).expect_err("must refuse");
    assert!(err.to_string().contains("number"), "names the rule: {err}");

    assert!(
        !log_path(&h.store).exists(),
        "nothing from the refused batch reaches the log"
    );
}
