//! The append-only v3 event log (design §4, §6.1).
//!
//! One `.gel.jsonl` file per session under `log/<project_hash>/`, one
//! [`EventEnvelope`] per line. The write path only ever appends on an
//! `O_APPEND` handle — nothing here seeks, truncates, or rewrites. Appends
//! are deduplicated on `event_id` (re-ingest is a byte-for-byte no-op,
//! §4.2) and each entry chains via `entry_hash = sha256(prev || event_id)`
//! (§4.1). The chain head and event rows are mirrored into index.db as a
//! rebuildable second witness.
//!
//! Concurrency contract: callers serialize appends per project (the same
//! advisory ingest lock the save paths use). This module does not take the
//! lock itself — the Stop-hook ingest path already holds it, and flock is
//! not re-entrant across handles.

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::Path;

use chrono::Utc;
use uuid::Uuid;

use gurgeh_schema::event::{chain_entry_hash, EventEnvelope, EventRecord, LogMeta};

use crate::error::{Result, StorageError};
use crate::index::SqliteIndex;
use crate::layout::{project_hash, StorageLayout};

/// What one `append_events` call did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppendReport {
    /// Events newly appended across all touched session logs.
    pub appended: usize,
    /// Events skipped because their `event_id` was already in the log —
    /// the §4.2 re-ingest no-op in action.
    pub duplicates_skipped: usize,
}

/// The parsed contents of one session log.
#[derive(Debug, Default)]
pub struct LogRead {
    pub envelopes: Vec<EventEnvelope>,
    /// Lines that did not parse (crash artifacts, tampering debris). Counted,
    /// never dropped from the file.
    pub corrupt_lines: usize,
    /// The file does not end in `\n` — a crashed partial write. The next
    /// append terminates it so the debris stays one corrupt line.
    pub ends_mid_line: bool,
}

/// What `verify_log` found (§8: the CI policy-gate primitive).
#[derive(Debug)]
pub struct VerifyReport {
    /// Parseable envelopes in the log.
    pub events: usize,
    /// True when every event id re-hashes to itself and every entry hash
    /// chains from its predecessor.
    pub chain_ok: bool,
    /// `log.seq` of the first entry that fails verification.
    pub first_divergence_seq: Option<u64>,
    /// Non-fatal observations: `occurred_at` regressions (§2.3 — clock skew is
    /// never an error), corrupt lines, seq irregularities.
    pub anomalies: Vec<String>,
}

/// Read a session log. Missing file = empty log; corrupt lines are counted
/// and skipped, never fatal (capture must not be able to break reads).
#[allow(
    clippy::arithmetic_side_effects,
    reason = "bounded line counter over the log file"
)]
pub fn read_log(path: &Path) -> LogRead {
    let mut read = LogRead::default();
    let Ok(contents) = std::fs::read_to_string(path) else {
        return read;
    };
    read.ends_mid_line = !contents.is_empty() && !contents.ends_with('\n');
    for line in contents.lines() {
        if line.trim().is_empty() {
            continue;
        }
        match serde_json::from_str::<EventEnvelope>(line) {
            Ok(envelope) => read.envelopes.push(envelope),
            Err(_) => read.corrupt_lines += 1,
        }
    }
    read
}

/// Recompute event ids and the entry-hash chain over a session log,
/// reporting the first divergence and any anomalies (§4.1, §2.3).
pub fn verify_log(path: &Path) -> VerifyReport {
    let read = read_log(path);
    let mut report = VerifyReport {
        events: read.envelopes.len(),
        chain_ok: true,
        first_divergence_seq: None,
        anomalies: Vec::new(),
    };
    if read.corrupt_lines > 0 {
        report.anomalies.push(format!(
            "{} corrupt (unparseable) line(s) — crash artifact or non-gurgeh writer; \
             valid entries chain past them",
            read.corrupt_lines
        ));
    }
    if read.ends_mid_line {
        report
            .anomalies
            .push("log ends mid-line (crashed partial write)".to_string());
    }

    let mut prev_hash: Option<String> = None;
    let mut prev_occurred: Option<chrono::DateTime<Utc>> = None;
    let mut prev_seq: Option<u64> = None;
    for envelope in &read.envelopes {
        // Clock skew is an anomaly note, NEVER an error (§2.3).
        if let Some(prev) = prev_occurred {
            if envelope.record.occurred_at < prev {
                report.anomalies.push(format!(
                    "occurred_at regression at seq {} ({} < {}) — wall-clock skew, \
                     ordering authority is seq",
                    envelope.log.seq, envelope.record.occurred_at, prev
                ));
            }
        }
        if let (Some(ps), s) = (prev_seq, envelope.log.seq) {
            if s <= ps {
                report
                    .anomalies
                    .push(format!("seq not strictly increasing at {s} (after {ps})"));
            }
        }
        prev_occurred = Some(envelope.record.occurred_at);
        prev_seq = Some(envelope.log.seq);

        if report.chain_ok {
            let id_ok = envelope
                .record
                .event_id()
                .is_ok_and(|id| id == envelope.event_id);
            let expected_entry = chain_entry_hash(prev_hash.as_deref(), &envelope.event_id);
            if !id_ok || envelope.log.entry_hash != expected_entry {
                report.chain_ok = false;
                report.first_divergence_seq = Some(envelope.log.seq);
            }
        }
        prev_hash = Some(envelope.log.entry_hash.clone());
    }
    report
}

/// Append records to their sessions' logs (grouped internally), skipping
/// event ids already present. The WHOLE batch is canonicalized first — a
/// record violating the §3 number rule refuses the batch before any write.
///
/// Records must already be redacted (§5.1: the redacted form is the
/// canonical event — this layer hashes what it is given).
// indices into records/groups come from group_order built over the same
// vectors; seq+1 bounded by log size; deep guard chain over sessions.
#[allow(
    clippy::indexing_slicing,
    clippy::arithmetic_side_effects,
    clippy::excessive_nesting,
    reason = "group/session indices derive from the same records vec; bounded seq math; guard chain over sessions"
)]
pub(crate) fn append_events(
    layout: &StorageLayout,
    index: &SqliteIndex,
    records: &[EventRecord],
) -> Result<AppendReport> {
    // Canonicalize everything up front: all-or-nothing at the batch level.
    let mut ids = Vec::with_capacity(records.len());
    for record in records {
        let id = record
            .event_id()
            .map_err(|e| StorageError::EventCanonicalization(e.to_string()))?;
        ids.push(id);
    }

    // Group by session log, preserving input order within each group.
    let mut groups: HashMap<Uuid, Vec<usize>> = HashMap::new();
    let mut group_order: Vec<Uuid> = Vec::new();
    for (i, record) in records.iter().enumerate() {
        let session_uuid = record.session.session_uuid;
        groups
            .entry(session_uuid)
            .or_insert_with(|| {
                group_order.push(session_uuid);
                Vec::new()
            })
            .push(i);
    }

    let writer = format!("gurgeh {}", env!("CARGO_PKG_VERSION"));
    let mut report = AppendReport {
        appended: 0,
        duplicates_skipped: 0,
    };

    for session_uuid in group_order {
        let indices = &groups[&session_uuid];
        let ph = project_hash(&records[indices[0]].session.project_path);
        let path = layout.session_log_path(&ph, &session_uuid);

        let existing = read_log(&path);
        let mut seen: HashSet<String> = existing
            .envelopes
            .iter()
            .map(|e| e.event_id.clone())
            .collect();
        let mut prev_hash = existing.envelopes.last().map(|e| e.log.entry_hash.clone());
        let mut next_seq = existing.envelopes.last().map_or(0, |e| e.log.seq + 1);

        let mut appended_envelopes: Vec<EventEnvelope> = Vec::new();
        let mut file: Option<std::fs::File> = None;
        for &i in indices {
            let id = &ids[i];
            if seen.contains(id) {
                report.duplicates_skipped += 1;
                continue;
            }
            let handle = if let Some(f) = file.as_mut() {
                f
            } else {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| StorageError::io(parent, e))?;
                }
                let mut f = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
                    .map_err(|e| StorageError::io(&path, e))?;
                // Terminate a crashed partial line so the debris stays
                // one corrupt line instead of corrupting our first entry.
                if existing.ends_mid_line {
                    f.write_all(b"\n").map_err(|e| StorageError::io(&path, e))?;
                }
                file.insert(f)
            };
            let envelope = EventEnvelope {
                event_id: id.clone(),
                record: records[i].clone(),
                log: LogMeta {
                    seq: next_seq,
                    entry_hash: chain_entry_hash(prev_hash.as_deref(), id),
                    prev_entry_hash: prev_hash.clone(),
                    appended_at: Utc::now(),
                    writer: writer.clone(),
                },
            };
            let mut line = serde_json::to_string(&envelope)?;
            line.push('\n');
            // Single write_all on an O_APPEND handle: whole lines only.
            handle
                .write_all(line.as_bytes())
                .map_err(|e| StorageError::io(&path, e))?;

            seen.insert(id.clone());
            prev_hash = Some(envelope.log.entry_hash.clone());
            next_seq += 1;
            appended_envelopes.push(envelope);
            report.appended += 1;
        }

        // Mirror into index.db in ONE transaction: newly appended entries
        // AND everything read from the file (INSERT OR IGNORE), so a crash
        // between file append and mirror self-heals on the next append.
        index.mirror_events(
            existing.envelopes.iter().chain(appended_envelopes.iter()),
            &ph,
            prev_hash
                .as_deref()
                .map(|hash| (&session_uuid, next_seq.saturating_sub(1), hash)),
        )?;
    }
    Ok(report)
}
