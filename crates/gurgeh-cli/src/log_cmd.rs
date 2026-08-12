//! `gurgeh log emit|verify` — the machine-consumable surface of the v3
//! event log (design §8).
//!
//! `emit` streams stored `.gel.jsonl` envelope lines to stdout, verbatim —
//! review agents and scripts read this, not the `SQLite` index. `verify`
//! recomputes event ids and the entry-hash chain; its exit code is the CI
//! policy-gate primitive ("fail the build if the chain is broken").

use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use gurgeh_storage::event_log::{read_log, verify_log};
use gurgeh_storage::LocalStore;

/// Which session logs a `gurgeh log` invocation covers.
#[derive(Debug)]
pub struct LogScope {
    /// Full session UUID or a filename prefix (≥4 hex chars).
    pub session_prefix: Option<String>,
    /// Every project's logs, not just the cwd project's.
    pub all: bool,
    /// The cwd project path (used when neither `session_prefix` nor `all`).
    pub project_path: String,
}

/// Resolve the scope to concrete `.gel.jsonl` paths, sorted for
/// deterministic output. An unmatched `--session` is an error, not silence.
fn resolve_log_files(
    store: &LocalStore,
    scope: &LogScope,
) -> Result<Vec<PathBuf>, Box<dyn std::error::Error>> {
    let mut files: Vec<PathBuf> = Vec::new();

    if let Some(prefix) = &scope.session_prefix {
        let normalized = prefix.to_ascii_lowercase();
        if normalized.len() < 4
            || !normalized
                .chars()
                .all(|c| c.is_ascii_hexdigit() || c == '-')
        {
            return Err(format!(
                "{prefix} is not a session id. Use a full UUID or a prefix of at \
                 least 4 hex characters — `gurgeh list --sessions` shows them."
            )
            .into());
        }
        for file in all_gel_files(store) {
            let name = file
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .trim_end_matches(".gel.jsonl")
                .to_string();
            if name.starts_with(&normalized) {
                files.push(file);
            }
        }
        if files.is_empty() {
            return Err(format!(
                "no event log matches session {prefix}. Logs live under {}.",
                store.layout().log_dir().display()
            )
            .into());
        }
        let distinct: std::collections::HashSet<_> =
            files.iter().filter_map(|f| f.file_name()).collect();
        if distinct.len() > 1 {
            return Err(format!(
                "{prefix} is ambiguous: {} session logs match. Give more characters.",
                distinct.len()
            )
            .into());
        }
    } else if scope.all {
        files = all_gel_files(store);
    } else {
        let ph = gurgeh_storage::project_hash(&scope.project_path);
        files = gel_files_in(&store.layout().project_log_dir(&ph));
    }

    files.sort();
    Ok(files)
}

fn all_gel_files(store: &LocalStore) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let log_root = store.layout().log_dir();
    let Ok(projects) = std::fs::read_dir(&log_root) else {
        return files; // no logs yet — empty, not an error
    };
    for project in projects.filter_map(std::result::Result::ok) {
        files.extend(gel_files_in(&project.path()));
    }
    files
}

fn gel_files_in(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return files;
    };
    for entry in entries.filter_map(std::result::Result::ok) {
        if entry.path().to_string_lossy().ends_with(".gel.jsonl") {
            files.push(entry.path());
        }
    }
    files
}

/// `gurgeh log emit`: stream envelope lines to stdout, verbatim. `--since`
/// filters on the record's `occurred_at`.
#[allow(
    clippy::excessive_nesting,
    reason = "sequential guard chain over scope/session resolution"
)]
pub fn cmd_log_emit(
    store: &LocalStore,
    scope: &LogScope,
    since: Option<DateTime<Utc>>,
) -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Write;
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for file in resolve_log_files(store, scope)? {
        let contents = std::fs::read_to_string(&file)?;
        for line in contents.lines() {
            if line.trim().is_empty() {
                continue;
            }
            if let Some(since) = since {
                // Filtering needs the timestamp; unparseable lines are
                // verify's problem, not emit's — skip them here.
                let Ok(envelope) =
                    serde_json::from_str::<gurgeh_schema::event::EventEnvelope>(line)
                else {
                    continue;
                };
                if envelope.record.occurred_at < since {
                    continue;
                }
            }
            writeln!(out, "{line}")?;
        }
    }
    Ok(())
}

/// `gurgeh log verify`: recompute ids + chain for every log in scope.
/// Prints one line per log; anomalies (clock skew, crash artifacts) are
/// notes, never failures (§2.3). Returns false when any chain diverges —
/// the caller turns that into exit code 1.
pub fn cmd_log_verify(
    store: &LocalStore,
    scope: &LogScope,
) -> Result<bool, Box<dyn std::error::Error>> {
    let files = resolve_log_files(store, scope)?;
    if files.is_empty() {
        println!("no event logs in scope (nothing captured yet) — OK");
        return Ok(true);
    }
    let mut all_ok = true;
    for file in files {
        let session = file
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .trim_end_matches(".gel.jsonl")
            .to_string();
        let report = verify_log(&file);
        if report.chain_ok {
            println!("{session}: OK ({} events, chain verified)", report.events);
        } else {
            all_ok = false;
            println!(
                "{session}: FAIL — chain diverges at seq {} ({} events)",
                report
                    .first_divergence_seq
                    .map_or_else(|| "?".to_string(), |s| s.to_string()),
                report.events
            );
        }
        for note in &report.anomalies {
            println!("  note: {note}");
        }
        // The §4.1 second witness: a stale index mirror is self-healing (an
        // append repairs it), so it is a note, not a failure.
        if let Ok(session_uuid) = session.parse::<uuid::Uuid>() {
            let file_head = read_log(&file).envelopes.last().map(|e| e.log.seq);
            let mirrored = store.event_log_head(&session_uuid)?.map(|(seq, _)| seq);
            if report.chain_ok && file_head != mirrored {
                println!(
                    "  note: index.db head mirror is stale (file at seq {file_head:?}, mirror {mirrored:?}) — \
                     self-heals on next append"
                );
            }
        }
    }
    Ok(all_ok)
}
