//! Hook event spool writer.
//!
//! `gurgeh hook-handler <event>` (Task 3) receives raw Claude Code hook
//! payloads on stdin and appends them — verbatim, enveloped — to a per-session
//! JSONL spool at `~/.gurgeh/events/<uuidv5-session-id>.jsonl`. The spool is
//! the observed-execution record that ingest later merges with the transcript
//! (design: docs/plans/2026-07-02-hooks-capture-spike-design.md).
//!
//! Invariants:
//! - Spool file is keyed by the SAME `UUIDv5` derivation the store uses
//!   (`session:{project}:{source_session_id}`, project = payload `cwd`
//!   verbatim, exactly how ingest derives it) so spool and store keys align.
//! - Events with a missing/unparseable `session_id` or `cwd` go to
//!   `_orphan.jsonl` — never dropped.
//! - `tool_output.stdout`/`stderr` are capped at 64KB each at capture time,
//!   with a `<key>_truncated: true` sibling marker.
//! - One event = one `\n`-terminated line, written with a single `write_all`
//!   on an `O_APPEND` handle so concurrent writers interleave whole lines.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde_json::Value;

/// Max bytes kept for each of `tool_output.stdout` / `tool_output.stderr`.
pub const MAX_OUTPUT_BYTES: usize = 64 * 1024;

/// Max bytes read from stdin per hook invocation (10MB). Beyond this the
/// payload is dropped and the drop is logged — never buffered unbounded.
pub const MAX_STDIN_BYTES: usize = 10 * 1024 * 1024;

/// Spool file for events whose session identity could not be determined.
pub const ORPHAN_FILE_NAME: &str = "_orphan.jsonl";

/// Best-effort diagnostics log inside the events dir. The ONLY place
/// hook-handler failures are reported (stdout/stderr and exit codes are
/// off-limits on hook paths).
pub const ERRORS_LOG_FILE_NAME: &str = "errors.log";

/// Errors from spool writes. Callers on hook-handler paths must map these to
/// errors.log lines and still exit 0 (Task 3) — never propagate to stdout.
#[derive(Debug, thiserror::Error)]
pub enum HookError {
    #[error("invalid payload JSON: {0}")]
    InvalidPayload(#[from] serde_json::Error),
    #[error("spool io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("stdin payload too large ({size}+ bytes, max 10485760) — dropped")]
    PayloadTooLarge { size: usize },
    #[error("stdin not valid UTF-8: {0}")]
    InvalidUtf8(#[from] std::str::Utf8Error),
}

/// Appends enveloped hook events to per-session JSONL spool files.
#[derive(Debug)]
pub struct SpoolWriter {
    events_dir: PathBuf,
}

impl SpoolWriter {
    /// A writer rooted at `events_dir` (injectable for tests; production uses
    /// `~/.gurgeh/events`). The directory is created on first append.
    pub fn new(events_dir: impl Into<PathBuf>) -> Self {
        Self {
            events_dir: events_dir.into(),
        }
    }

    /// The directory this writer spools into.
    pub fn events_dir(&self) -> &Path {
        &self.events_dir
    }

    /// Parse `raw_payload`, envelope it, and append one line to the
    /// session's spool file. Returns the path written to.
    pub fn append_event(&self, hook_event: &str, raw_payload: &str) -> Result<PathBuf, HookError> {
        let mut payload: Value = serde_json::from_str(raw_payload)?;
        self.append_value(hook_event, &mut payload)
    }

    /// Envelope an already-parsed payload and append it (interior of
    /// [`Self::append_event`]; also used by the handler, which needs the
    /// parsed payload afterwards for the stop path). Mutates `payload` only
    /// to apply output truncation.
    fn append_value(&self, hook_event: &str, payload: &mut Value) -> Result<PathBuf, HookError> {
        redact_denylisted_content(payload);
        truncate_tool_output(payload);

        let file_name = session_file_name(payload).unwrap_or_else(|| ORPHAN_FILE_NAME.to_string());

        let envelope = serde_json::json!({
            "received_at": Utc::now().to_rfc3339(),
            "hook_event": hook_event,
            "payload": &*payload,
        });
        let mut line = serde_json::to_string(&envelope)?;
        line.push('\n');

        std::fs::create_dir_all(&self.events_dir)?;
        let path = self.events_dir.join(file_name);
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        // Single write_all on an O_APPEND handle: concurrent writers
        // interleave whole lines, never partial ones.
        file.write_all(line.as_bytes())?;
        Ok(path)
    }
}

/// Handle one `gurgeh hook-handler <event>` invocation: read the payload
/// from `stdin` (capped at [`MAX_STDIN_BYTES`]), spool it, and return the
/// process exit code — which is ALWAYS 0.
///
/// For the `stop` event (design §Stop behavior), after spooling: a payload
/// with `stop_hook_active == true` short-circuits (Claude Code is already
/// continuing because of a Stop hook — never loop); otherwise `on_stop` is
/// invoked with the payload's `transcript_path` to run synchronous
/// single-session ingest. `on_stop` failures are logged and swallowed.
///
/// The observational contract (design §Principles): Claude Code interprets
/// hook stdout and treats nonzero exits as hook failures, so this function
/// never writes to stdout and never returns nonzero. Every failure becomes
/// a best-effort line in `<events_dir>/errors.log` and nothing else.
pub fn run_hook_handler<F>(
    hook_event: &str,
    stdin: impl std::io::Read,
    spool: &SpoolWriter,
    on_stop: F,
) -> i32
where
    F: FnOnce(&Path) -> Result<(), Box<dyn std::error::Error>>,
{
    // No payload at all (unreadable/oversized/garbage stdin) → log, done.
    let mut payload = match read_payload(stdin) {
        Ok(payload) => payload,
        Err(err) => {
            log_error_best_effort(spool.events_dir(), hook_event, &err);
            return 0;
        }
    };

    // Spool first — capture is the primary job. A spool write failure is
    // logged but does NOT block the stop path: refreshing the dashboard
    // must not depend on the spool being writable.
    if let Err(err) = spool.append_value(hook_event, &mut payload) {
        log_error_best_effort(spool.events_dir(), hook_event, &err);
    }

    if is_stop_event(hook_event) {
        // catch_unwind: a panic anywhere in the ingest chain would otherwise
        // exit 101 — the one failure class Result-swallowing can't catch,
        // and a breach of the observational contract.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            handle_stop(&payload, on_stop)
        }));
        let result =
            outcome.unwrap_or_else(|panic| Err(format!("panic: {}", panic_message(&panic))));
        if let Err(msg) = result {
            log_error_best_effort(spool.events_dir(), hook_event, &msg);
        }
    }
    0
}

/// Best-effort text of a caught panic payload (panics carry `&str` or
/// `String` in practice).
fn panic_message(panic: &(dyn std::any::Any + Send)) -> &str {
    panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("<non-string panic payload>")
}

/// Read stdin to EOF (capped at [`MAX_STDIN_BYTES`]) and parse the payload.
// MAX_STDIN_BYTES+1 is a bounded cap — cannot overflow.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "bounded stdin cap (MAX_STDIN_BYTES+1)"
)]
fn read_payload(stdin: impl std::io::Read) -> Result<Value, HookError> {
    use std::io::Read as _;
    let mut buf = Vec::new();
    // Read one byte past the cap so an at-cap payload is distinguishable
    // from an over-cap one without unbounded buffering.
    stdin
        .take(MAX_STDIN_BYTES as u64 + 1)
        .read_to_end(&mut buf)?;
    if buf.len() > MAX_STDIN_BYTES {
        return Err(HookError::PayloadTooLarge { size: buf.len() });
    }
    let raw = std::str::from_utf8(&buf)?;
    Ok(serde_json::from_str(raw)?)
}

/// The `stop` event's ingest step (design §Stop behavior), run AFTER the
/// payload is spooled. `stop_hook_active == true` means Claude Code is
/// already continuing because of a Stop hook — short-circuit so gurgeh can
/// never contribute to a stop loop. Otherwise run `on_stop` (single-session
/// ingest) with the payload's `transcript_path`.
fn handle_stop<F>(payload: &Value, on_stop: F) -> Result<(), String>
where
    F: FnOnce(&Path) -> Result<(), Box<dyn std::error::Error>>,
{
    if payload.get("stop_hook_active").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    let transcript = payload
        .get("transcript_path")
        .and_then(Value::as_str)
        .ok_or_else(|| "stop payload has no transcript_path — ingest skipped".to_string())?;
    on_stop(Path::new(transcript)).map_err(|e| format!("single-session ingest failed: {e}"))
}

/// Is this invocation the Stop hook? (`gurgeh hooks install` wires the
/// kebab-case name, but accept any casing of "stop".)
fn is_stop_event(hook_event: &str) -> bool {
    hook_event.eq_ignore_ascii_case("stop")
}

/// Append `<RFC3339> <event> <error>` to `<events_dir>/errors.log`. Best
/// effort: if even this fails (e.g. unwritable dir), the error is swallowed —
/// diagnostics must never take down a hook.
fn log_error_best_effort(events_dir: &Path, hook_event: &str, err: &dyn std::fmt::Display) {
    if let Err(io_err) = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(events_dir)?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(events_dir.join(ERRORS_LOG_FILE_NAME))?;
        let line = format!("{} {} {}\n", Utc::now().to_rfc3339(), hook_event, err);
        file.write_all(line.as_bytes())
    })() {
        // Swallowed by contract — see the fn doc.
        let _ = io_err;
    }
}

/// Spool file name for this payload, keyed by the store's `UUIDv5` session id
/// (`session:{project}:{source_session_id}`, project = `cwd` verbatim — the
/// same string ingest uses as `project_path`). `None` when identity can't be
/// determined (caller routes to the orphan file).
fn session_file_name(payload: &Value) -> Option<String> {
    let session_id = payload.get("session_id")?.as_str()?;
    let cwd = payload.get("cwd")?.as_str()?;
    // Reuse the schema's derivation rather than re-deriving the namespaced
    // UUIDv5 here — guarantees spool and store keys can never drift.
    let id = gurgeh_schema::Session::new(session_id.to_string(), cwd.to_string()).id;
    Some(format!("{id}.jsonl"))
}

/// Capture-time denylist (redaction design §2a): contents of secret-bearing
/// files never reach the spool. Uses the payload's `cwd` to merge the
/// project's own `.gurgeh/redaction.toml` globs (RQ6) — fail-safe, and
/// silent by hook contract (a config warning here would reach Claude Code).
fn redact_denylisted_content(payload: &mut Value) {
    let deny = payload
        .get("cwd")
        .and_then(Value::as_str)
        .map(gurgeh_reader::redaction::deny_list_for_project)
        .unwrap_or_default();
    gurgeh_reader::redaction::scrub_hook_payload(&deny, payload);
}

/// Cap the tool output's `stdout` / `stderr` at [`MAX_OUTPUT_BYTES`] each,
/// truncating on a char boundary and setting a `<key>_truncated: true`
/// sibling. Full text lives in the transcript; the spool's job is exit codes
/// and timing (also the capture-time-redaction posture).
///
/// Real Claude Code payloads (2.1.198, Task-7 spike) carry the output under
/// `tool_response`; the design doc's original name was `tool_output`. Both
/// are covered.
fn truncate_tool_output(payload: &mut Value) {
    for output_key in ["tool_output", "tool_response"] {
        let Some(tool_output) = payload.get_mut(output_key).and_then(Value::as_object_mut) else {
            continue;
        };
        for key in ["stdout", "stderr"] {
            let truncated = match tool_output.get_mut(key) {
                Some(Value::String(s)) if s.len() > MAX_OUTPUT_BYTES => {
                    let end = s.floor_char_boundary(MAX_OUTPUT_BYTES);
                    s.truncate(end);
                    true
                }
                _ => false,
            };
            if truncated {
                tool_output.insert(format!("{key}_truncated"), Value::Bool(true));
            }
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::excessive_nesting,
    clippy::indexing_slicing,
    reason = "test fixtures with known shapes — positional/counter assertion idiom (same shape as the tests/*.rs per-file allows, report §4.1 item 4)"
)]
mod tests {
    use super::*;
    use gurgeh_schema::Session;
    use std::io::Cursor;
    use tempfile::TempDir;

    fn writer() -> (TempDir, SpoolWriter) {
        let tmp = TempDir::new().unwrap();
        let w = SpoolWriter::new(tmp.path().join("events"));
        (tmp, w)
    }

    fn read_lines(path: &Path) -> Vec<String> {
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(str::to_string)
            .collect()
    }

    // ── Capture-time denylist (redaction design §2a, spec test 3) ──

    #[test]
    fn denylisted_read_payload_spools_annotation_not_body() {
        let (_tmp, w) = writer();
        let payload = serde_json::json!({
            "session_id": "abc-1", "cwd": "/Users/me/proj",
            "hook_event_name": "PostToolUse",
            "tool_name": "Read",
            "tool_input": {"file_path": "/Users/me/proj/.env"},
            "tool_response": {"stdout": "DB_PASSWORD=hunter2verysecret"}
        })
        .to_string();

        let path = w.append_event("post-tool-use", &payload).unwrap();
        let line = read_lines(&path).pop().unwrap();

        assert!(
            !line.contains("hunter2verysecret"),
            "denylisted file body must not reach the spool: {line}"
        );
        assert!(
            line.contains(r#""redacted":true"#) && line.contains("path-denylist"),
            "the redaction is recorded, never silent: {line}"
        );
        assert!(
            line.contains(".env") && line.contains("Read"),
            "the event itself — path, tool — is kept: {line}"
        );
    }

    #[test]
    fn write_to_denylisted_path_scrubs_input_content() {
        let (_tmp, w) = writer();
        let payload = serde_json::json!({
            "session_id": "abc-2", "cwd": "/Users/me/proj",
            "hook_event_name": "PostToolUse",
            "tool_name": "Write",
            "tool_input": {"file_path": "/Users/me/proj/secrets.yaml", "content": "api_key: reallyrealkey42"},
            "tool_response": {"success": true}
        })
        .to_string();

        let path = w.append_event("post-tool-use", &payload).unwrap();
        let line = read_lines(&path).pop().unwrap();

        assert!(
            !line.contains("reallyrealkey42"),
            "content written to a denylisted path must be scrubbed: {line}"
        );
        assert!(line.contains("secrets.yaml"), "path kept: {line}");
    }

    #[test]
    fn ordinary_tool_payloads_pass_untouched() {
        let (_tmp, w) = writer();
        let payload = serde_json::json!({
            "session_id": "abc-3", "cwd": "/Users/me/proj",
            "hook_event_name": "PostToolUse",
            "tool_name": "Read",
            "tool_input": {"file_path": "/Users/me/proj/src/main.rs"},
            "tool_response": {"stdout": "fn main() {}"}
        })
        .to_string();

        let path = w.append_event("post-tool-use", &payload).unwrap();
        let line = read_lines(&path).pop().unwrap();
        assert!(
            line.contains("fn main() {}"),
            "non-denylisted content flows through: {line}"
        );
    }

    #[test]
    fn append_writes_to_uuidv5_session_file() {
        let (_tmp, w) = writer();
        let payload =
            r#"{"session_id":"abc-123","cwd":"/Users/me/proj","hook_event_name":"PostToolUse"}"#;

        let path = w.append_event("post-tool-use", payload).unwrap();

        // Same derivation the store uses: session:{project}:{source_session_id}
        // with project = the payload's cwd verbatim (how ingest derives it).
        let expected = Session::new("abc-123".to_string(), "/Users/me/proj".to_string()).id;
        assert_eq!(
            path.file_name().unwrap().to_str().unwrap(),
            format!("{expected}.jsonl")
        );
        assert!(path.exists(), "spool file must exist after append");
    }

    #[test]
    fn envelope_shape_and_newline_terminated() {
        let (_tmp, w) = writer();
        let payload = r#"{"session_id":"abc","cwd":"/p","tool_name":"Bash"}"#;

        let path = w.append_event("post-tool-use", payload).unwrap();

        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(raw.ends_with('\n'), "line must be \\n-terminated");
        assert_eq!(raw.matches('\n').count(), 1, "exactly one line");

        let envelope: Value = serde_json::from_str(raw.trim_end()).unwrap();
        // received_at is RFC3339
        let ts = envelope["received_at"].as_str().unwrap();
        chrono::DateTime::parse_from_rfc3339(ts).expect("received_at must parse as RFC3339");
        assert_eq!(envelope["hook_event"], "post-tool-use");
        // payload is the verbatim parsed value
        let expected: Value = serde_json::from_str(payload).unwrap();
        assert_eq!(envelope["payload"], expected);
    }

    #[test]
    fn missing_session_id_goes_to_orphan() {
        let (_tmp, w) = writer();
        let payload = r#"{"cwd":"/p","hook_event_name":"SessionStart"}"#;

        let path = w.append_event("session-start", payload).unwrap();

        assert_eq!(
            path.file_name().unwrap().to_str().unwrap(),
            ORPHAN_FILE_NAME
        );
        let envelope: Value = serde_json::from_str(read_lines(&path)[0].as_str()).unwrap();
        assert_eq!(envelope["payload"]["cwd"], "/p");
    }

    #[test]
    fn non_string_session_id_or_missing_cwd_goes_to_orphan() {
        let (_tmp, w) = writer();

        // session_id present but not a string
        let p1 = w
            .append_event("post-tool-use", r#"{"session_id":42,"cwd":"/p"}"#)
            .unwrap();
        assert_eq!(p1.file_name().unwrap().to_str().unwrap(), ORPHAN_FILE_NAME);

        // cwd missing → cannot derive project → orphan, not a guess
        let p2 = w
            .append_event("post-tool-use", r#"{"session_id":"abc"}"#)
            .unwrap();
        assert_eq!(p2.file_name().unwrap().to_str().unwrap(), ORPHAN_FILE_NAME);

        assert_eq!(read_lines(&p2).len(), 2, "both orphan events kept");
    }

    #[test]
    fn unparseable_payload_is_error() {
        let (_tmp, w) = writer();
        let err = w.append_event("post-tool-use", "not json {").unwrap_err();
        assert!(matches!(err, HookError::InvalidPayload(_)));
    }

    #[test]
    fn truncates_large_stdout_on_char_boundary() {
        let (_tmp, w) = writer();
        // 3-byte char so the 64KiB limit (65536, ≡ 1 mod 3) lands mid-char.
        let big: String = "€".repeat(35_000); // 105_000 bytes > 100KB
        let payload = serde_json::json!({
            "session_id": "abc",
            "cwd": "/p",
            "tool_output": { "stdout": big, "exit_code": 0 }
        })
        .to_string();

        let path = w.append_event("post-tool-use", &payload).unwrap();

        let envelope: Value = serde_json::from_str(read_lines(&path)[0].as_str()).unwrap();
        let out = &envelope["payload"]["tool_output"];
        let stored = out["stdout"].as_str().unwrap();
        assert!(stored.len() <= MAX_OUTPUT_BYTES, "stdout capped at 64KiB");
        assert!(!stored.is_empty());
        assert!(stored.chars().all(|c| c == '€'), "no mangled tail char");
        assert_eq!(out["stdout_truncated"], true);
        assert_eq!(out["exit_code"], 0, "siblings untouched");
    }

    #[test]
    fn truncates_large_stdout_under_tool_response_key() {
        // Real Claude Code payloads (2.1.198, Task-7 spike) use
        // `tool_response`, not the design doc's `tool_output` — truncation
        // must cover the key that actually arrives.
        let (_tmp, w) = writer();
        let big = "x".repeat(100 * 1024);
        let payload = serde_json::json!({
            "session_id": "abc",
            "cwd": "/p",
            "tool_response": { "stdout": big, "stderr": "small", "interrupted": false }
        })
        .to_string();

        let path = w.append_event("post-tool-use", &payload).unwrap();

        let envelope: Value = serde_json::from_str(read_lines(&path)[0].as_str()).unwrap();
        let out = &envelope["payload"]["tool_response"];
        assert!(
            out["stdout"].as_str().unwrap().len() <= MAX_OUTPUT_BYTES,
            "tool_response.stdout capped at 64KiB"
        );
        assert_eq!(out["stdout_truncated"], true);
        assert_eq!(out["stderr"], "small", "small sibling untouched");
        assert_eq!(out["interrupted"], false);
    }

    #[test]
    fn truncates_large_stderr_and_leaves_small_stdout_alone() {
        let (_tmp, w) = writer();
        let payload = serde_json::json!({
            "session_id": "abc",
            "cwd": "/p",
            "tool_output": { "stdout": "small", "stderr": "x".repeat(100 * 1024) }
        })
        .to_string();

        let path = w.append_event("post-tool-use", &payload).unwrap();

        let envelope: Value = serde_json::from_str(read_lines(&path)[0].as_str()).unwrap();
        let out = &envelope["payload"]["tool_output"];
        assert_eq!(out["stdout"], "small");
        assert!(out.get("stdout_truncated").is_none(), "no spurious marker");
        assert_eq!(out["stderr"].as_str().unwrap().len(), MAX_OUTPUT_BYTES);
        assert_eq!(out["stderr_truncated"], true);
    }

    #[test]
    fn creates_events_dir_on_demand() {
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("does").join("not").join("exist");
        let w = SpoolWriter::new(&dir);
        assert!(!dir.exists());

        w.append_event("session-start", r#"{"session_id":"a","cwd":"/p"}"#)
            .unwrap();

        assert!(dir.exists());
    }

    // ── run_hook_handler: the observational contract (Task 3) ──────────
    //
    // The handler NEVER returns nonzero and NEVER writes to stdout —
    // Claude Code interprets both. Every test below asserts exit code 0;
    // the stdout half is asserted end-to-end in tests/hook_handler_bin.rs.

    fn errors_log(w: &SpoolWriter) -> PathBuf {
        w.events_dir().join(ERRORS_LOG_FILE_NAME)
    }

    /// No-op stop action for tests that aren't about the stop path.
    #[allow(
        clippy::unnecessary_wraps,
        reason = "matches the stop-action callback signature (Result<(), Box<dyn Error>>)"
    )]
    fn no_ingest(_: &Path) -> Result<(), Box<dyn std::error::Error>> {
        Ok(())
    }

    #[test]
    fn handler_panicking_on_stop_returns_zero_and_logs() {
        // The ingest chain is the realistic panic source on the hook path
        // (parser/storage internals). A panic must not become exit 101 —
        // that would breach the observational contract for the one failure
        // class Result-swallowing can't catch.
        let (_tmp, w) = writer();
        let payload = r#"{"session_id":"abc","cwd":"/p","hook_event_name":"Stop","stop_hook_active":false,"transcript_path":"/tmp/t.jsonl"}"#;

        let code = run_hook_handler(
            "stop",
            Cursor::new(payload),
            &w,
            |_: &Path| -> Result<(), Box<dyn std::error::Error>> { panic!("boom from ingest") },
        );

        assert_eq!(code, 0, "panic in on_stop must not change the exit code");
        let log = std::fs::read_to_string(errors_log(&w)).unwrap();
        assert!(
            log.contains("panic"),
            "panic is logged for diagnosis: {log}"
        );
    }

    #[test]
    fn handler_valid_payload_spools_and_returns_zero() {
        let (_tmp, w) = writer();
        let payload = r#"{"session_id":"abc","cwd":"/p","hook_event_name":"PostToolUse"}"#;

        let code = run_hook_handler("post-tool-use", Cursor::new(payload), &w, no_ingest);

        assert_eq!(code, 0);
        let expected = Session::new("abc".to_string(), "/p".to_string()).id;
        let spool_path = w.events_dir().join(format!("{expected}.jsonl"));
        assert!(spool_path.exists(), "payload must be spooled");
        let envelope: Value = serde_json::from_str(&read_lines(&spool_path)[0]).unwrap();
        assert_eq!(envelope["hook_event"], "post-tool-use");
        assert!(!errors_log(&w).exists(), "no errors.log on the happy path");
    }

    #[test]
    fn handler_garbage_stdin_returns_zero_and_logs_error() {
        let (_tmp, w) = writer();

        let code = run_hook_handler("post-tool-use", Cursor::new("not json {"), &w, no_ingest);

        assert_eq!(code, 0, "garbage stdin must NOT fail the hook");
        let log = std::fs::read_to_string(errors_log(&w)).unwrap();
        let line = log.lines().next().expect("one errors.log line");
        // Line shape: `<RFC3339> <event> <error>`
        let ts = line.split_whitespace().next().unwrap();
        chrono::DateTime::parse_from_rfc3339(ts).expect("errors.log line starts with RFC3339");
        assert!(line.contains("post-tool-use"), "line names the event");
        // Nothing spooled: only errors.log in the events dir.
        let spooled: Vec<_> = std::fs::read_dir(w.events_dir())
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("jsonl"))
            .collect();
        assert!(spooled.is_empty(), "garbage payload must not be spooled");
    }

    #[cfg(unix)]
    #[test]
    fn handler_unwritable_dir_returns_zero_errors_log_best_effort() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new().unwrap();
        let locked = tmp.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        // events_dir cannot be created — spool write AND errors.log both fail.
        let w = SpoolWriter::new(locked.join("events"));

        let code = run_hook_handler(
            "post-tool-use",
            Cursor::new(r#"{"session_id":"a","cwd":"/p"}"#),
            &w,
            no_ingest,
        );

        assert_eq!(code, 0, "handler NEVER returns nonzero, even on io errors");
        // Restore permissions so TempDir cleanup succeeds.
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn handler_oversized_stdin_dropped_logged_returns_zero() {
        let (_tmp, w) = writer();
        let big = "x".repeat(MAX_STDIN_BYTES + 1);

        let code = run_hook_handler("post-tool-use", Cursor::new(big), &w, no_ingest);

        assert_eq!(code, 0);
        let log = std::fs::read_to_string(errors_log(&w)).unwrap();
        assert!(
            log.contains("too large"),
            "oversized payload is logged: {log}"
        );
        let spooled: Vec<_> = std::fs::read_dir(w.events_dir())
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("jsonl"))
            .collect();
        assert!(
            spooled.is_empty(),
            "oversized payload is dropped, not spooled"
        );
    }

    #[test]
    fn handler_stdin_read_error_returns_zero_and_logs() {
        struct FailingReader;
        impl std::io::Read for FailingReader {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("boom"))
            }
        }
        let (_tmp, w) = writer();

        let code = run_hook_handler("session-start", FailingReader, &w, no_ingest);

        assert_eq!(code, 0);
        let log = std::fs::read_to_string(errors_log(&w)).unwrap();
        assert!(log.contains("boom"));
        assert!(log.contains("session-start"));
    }

    // ── stop: single-session ingest wiring (Task 6) ─────────────────
    //
    // Design §Stop behavior: spool the payload; `stop_hook_active == true`
    // short-circuits; otherwise on_stop runs with the payload's
    // transcript_path; every failure logs + exits 0.

    #[test]
    // The test closure borrows the RefCell exactly once (no re-borrow), so
    // the runtime BorrowMutError the disallowed-methods reason warns about
    // cannot occur here.
    #[allow(
        clippy::disallowed_methods,
        reason = "test fixture: single RefCell borrow, no re-borrow"
    )]
    fn stop_spools_then_invokes_ingest_with_payload_transcript_path() {
        let (_tmp, w) = writer();
        let payload = r#"{"session_id":"abc","cwd":"/p","transcript_path":"/tmp/t.jsonl","stop_hook_active":false}"#;
        let seen: std::cell::RefCell<Option<PathBuf>> = std::cell::RefCell::new(None);

        let code = run_hook_handler("stop", Cursor::new(payload), &w, |p: &Path| {
            *seen.borrow_mut() = Some(p.to_path_buf());
            Ok(())
        });

        assert_eq!(code, 0);
        assert_eq!(
            seen.borrow().as_deref(),
            Some(Path::new("/tmp/t.jsonl")),
            "ingest runs with the payload's transcript_path"
        );
        // The stop payload itself was spooled BEFORE ingest ran.
        let expected = Session::new("abc".to_string(), "/p".to_string()).id;
        let spool_path = w.events_dir().join(format!("{expected}.jsonl"));
        let envelope: Value = serde_json::from_str(&read_lines(&spool_path)[0]).unwrap();
        assert_eq!(envelope["hook_event"], "stop");
        assert!(!errors_log(&w).exists(), "clean run leaves no errors.log");
    }

    #[test]
    fn stop_hook_active_true_short_circuits_without_ingest() {
        let (_tmp, w) = writer();
        let payload = r#"{"session_id":"abc","cwd":"/p","transcript_path":"/tmp/t.jsonl","stop_hook_active":true}"#;
        let called = std::cell::Cell::new(false);

        let code = run_hook_handler("stop", Cursor::new(payload), &w, |_: &Path| {
            called.set(true);
            Ok(())
        });

        assert_eq!(code, 0);
        assert!(
            !called.get(),
            "stop_hook_active=true must NOT trigger ingest (Claude Code is \
             already continuing because of a Stop hook — never loop)"
        );
        // Still spooled: the short-circuit skips ingest, not capture.
        let expected = Session::new("abc".to_string(), "/p".to_string()).id;
        assert!(w.events_dir().join(format!("{expected}.jsonl")).exists());
        assert!(!errors_log(&w).exists(), "short-circuit is not an error");
    }

    #[test]
    fn stop_without_stop_hook_active_field_still_ingests() {
        // Absent field = not a hook-triggered continuation → ingest.
        let (_tmp, w) = writer();
        let payload = r#"{"session_id":"abc","cwd":"/p","transcript_path":"/tmp/t.jsonl"}"#;
        let called = std::cell::Cell::new(false);

        let code = run_hook_handler("stop", Cursor::new(payload), &w, |_: &Path| {
            called.set(true);
            Ok(())
        });

        assert_eq!(code, 0);
        assert!(called.get());
    }

    #[test]
    fn stop_missing_transcript_path_is_logged_not_ingested() {
        let (_tmp, w) = writer();
        let payload = r#"{"session_id":"abc","cwd":"/p","stop_hook_active":false}"#;
        let called = std::cell::Cell::new(false);

        let code = run_hook_handler("stop", Cursor::new(payload), &w, |_: &Path| {
            called.set(true);
            Ok(())
        });

        assert_eq!(code, 0);
        assert!(!called.get(), "no transcript_path → nothing to ingest");
        let log = std::fs::read_to_string(errors_log(&w)).unwrap();
        assert!(
            log.contains("transcript_path"),
            "log names the missing field: {log}"
        );
        assert!(log.contains("stop"), "log names the event: {log}");
    }

    #[test]
    fn stop_ingest_error_is_logged_and_exit_zero() {
        let (_tmp, w) = writer();
        let payload = r#"{"session_id":"abc","cwd":"/p","transcript_path":"/tmp/t.jsonl","stop_hook_active":false}"#;

        let code = run_hook_handler("stop", Cursor::new(payload), &w, |_: &Path| {
            Err("ingest boom".into())
        });

        assert_eq!(code, 0, "ingest failure must NEVER fail the hook");
        let log = std::fs::read_to_string(errors_log(&w)).unwrap();
        assert!(log.contains("ingest boom"), "log carries the cause: {log}");
        assert!(log.contains("stop"), "log names the event: {log}");
    }

    #[test]
    fn non_stop_events_never_invoke_ingest() {
        let (_tmp, w) = writer();
        // A post-tool-use payload that HAS a transcript_path — event name,
        // not payload shape, decides whether ingest runs.
        let payload = r#"{"session_id":"abc","cwd":"/p","transcript_path":"/tmp/t.jsonl"}"#;
        let called = std::cell::Cell::new(false);

        let code = run_hook_handler("post-tool-use", Cursor::new(payload), &w, |_: &Path| {
            called.set(true);
            Ok(())
        });

        assert_eq!(code, 0);
        assert!(!called.get(), "only stop triggers single-session ingest");
    }

    #[cfg(unix)]
    #[test]
    fn stop_ingest_still_runs_when_spool_dir_unwritable() {
        // Capture failing must not take down the dashboard refresh: a spool
        // write error is logged (best-effort) but ingest still runs.
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new().unwrap();
        let locked = tmp.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555)).unwrap();
        let w = SpoolWriter::new(locked.join("events"));
        let payload = r#"{"session_id":"abc","cwd":"/p","transcript_path":"/tmp/t.jsonl","stop_hook_active":false}"#;
        let called = std::cell::Cell::new(false);

        let code = run_hook_handler("stop", Cursor::new(payload), &w, |_: &Path| {
            called.set(true);
            Ok(())
        });

        assert_eq!(code, 0);
        assert!(called.get(), "spool io failure must not block ingest");
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn concurrent_appends_produce_intact_lines() {
        const THREADS: usize = 8;
        const EVENTS_PER_THREAD: usize = 50;
        let tmp = TempDir::new().unwrap();
        let dir = tmp.path().join("events");

        std::thread::scope(|scope| {
            for t in 0..THREADS {
                let dir = dir.clone();
                scope.spawn(move || {
                    let w = SpoolWriter::new(dir);
                    for i in 0..EVENTS_PER_THREAD {
                        let payload = serde_json::json!({
                            "session_id": "shared-session",
                            "cwd": "/p",
                            "thread": t,
                            "seq": i,
                            "filler": "y".repeat(512),
                        })
                        .to_string();
                        w.append_event("post-tool-use", &payload).unwrap();
                    }
                });
            }
        });

        let expected = Session::new("shared-session".to_string(), "/p".to_string()).id;
        let path = dir.join(format!("{expected}.jsonl"));
        let lines = read_lines(&path);
        assert_eq!(lines.len(), THREADS * EVENTS_PER_THREAD);
        for line in &lines {
            let v: Value = serde_json::from_str(line).expect("every line parses intact");
            assert_eq!(v["payload"]["session_id"], "shared-session");
        }
    }
}
