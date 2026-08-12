//! End-to-end contract tests for `gurgeh hook-handler <event>` (Task 3).
//!
//! The observational contract, asserted against the real binary:
//! - exit code is ALWAYS 0 (Claude Code would surface nonzero to the agent)
//! - stdout is ALWAYS empty (Claude Code interprets hook stdout)
//! - errors go to `~/.gurgeh/events/errors.log`, best-effort
//!
//! `HOME` is pointed at a tempdir so the spool lands in an isolated
//! `<tmp>/.gurgeh/events/` instead of the real home directory.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::excessive_nesting,
    reason = "test fixture: integration-test helpers assert on real binaries/stores; unwrap/expect are the test idiom"
)]
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn run_hook_handler(home: &Path, event: &str, stdin_bytes: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_gurgeh"))
        .args(["hook-handler", event])
        .env("HOME", home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn gurgeh hook-handler");
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(stdin_bytes)
        .expect("write payload to stdin");
    // stdin handle dropped by take()+write_all scope end → child sees EOF.
    child.wait_with_output().expect("wait for hook-handler")
}

fn events_dir(home: &Path) -> std::path::PathBuf {
    home.join(".gurgeh").join("events")
}

#[test]
fn valid_payload_exits_zero_silent_stdout_and_spools() {
    let home = tempfile::TempDir::new().unwrap();
    let payload = br#"{"session_id":"abc","cwd":"/p","hook_event_name":"PostToolUse"}"#;

    let out = run_hook_handler(home.path(), "post-tool-use", payload);

    assert_eq!(out.status.code(), Some(0), "must exit 0");
    assert!(
        out.stdout.is_empty(),
        "hook-handler must NEVER write to stdout, got: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let spooled: Vec<_> = std::fs::read_dir(events_dir(home.path()))
        .expect("events dir created")
        .filter_map(std::result::Result::ok)
        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("jsonl"))
        .collect();
    assert_eq!(spooled.len(), 1, "exactly one session spool file");
}

#[test]
fn garbage_stdin_exits_zero_silent_stdout_logs_error() {
    let home = tempfile::TempDir::new().unwrap();

    let out = run_hook_handler(home.path(), "post-tool-use", b"garbage {");

    assert_eq!(out.status.code(), Some(0), "must exit 0 even on garbage");
    assert!(
        out.stdout.is_empty(),
        "no stdout on the error path, got: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let log_path = events_dir(home.path()).join("errors.log");
    let log = std::fs::read_to_string(&log_path).expect("errors.log written");
    assert!(log.contains("post-tool-use"), "log names the event: {log}");
}

#[test]
fn hook_handler_is_hidden_from_help() {
    let out = Command::new(env!("CARGO_BIN_EXE_gurgeh"))
        .arg("--help")
        .output()
        .expect("run gurgeh --help");
    let help = String::from_utf8_lossy(&out.stdout);
    assert!(
        !help.contains("hook-handler"),
        "hook-handler is an internal plumbing command and must be hidden from --help"
    );
}

#[test]
fn empty_home_exits_zero_and_spools_nothing_into_cwd() {
    // Empty-but-set HOME must behave like missing HOME: exit 0, no output,
    // and crucially no relative `.gurgeh/events` littered into the cwd.
    let cwd = tempfile::TempDir::new().unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_gurgeh"))
        .args(["hook-handler", "post-tool-use"])
        .env("HOME", "")
        .current_dir(cwd.path())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child
                .stdin
                .take()
                .unwrap()
                .write_all(br#"{"session_id":"abc","cwd":"/p","hook_event_name":"PostToolUse"}"#)
                .unwrap();
            child.wait_with_output()
        })
        .unwrap();

    assert_eq!(output.status.code(), Some(0));
    assert!(output.stdout.is_empty(), "hook stdout must stay clean");
    assert!(
        !cwd.path().join(".gurgeh").exists(),
        "no relative spool dir in the hook's cwd"
    );
}

// ── stop: single-session ingest end-to-end (Task 6) ─────────────────
//
// Through the real binary: a stop payload pointing at the repo transcript
// fixture must ingest that session into $HOME/.gurgeh (HOME is a tempdir),
// silently, exit 0. stop_hook_active=true must ingest nothing.

fn fixture_transcript() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("test-data")
        .join("jsonl")
        .join("sample-session-basic.jsonl")
}

/// All session JSON files stored under `<home>/.gurgeh/sessions/`.
fn stored_session_files(home: &Path) -> Vec<std::path::PathBuf> {
    let sessions_dir = home.join(".gurgeh").join("sessions");
    let mut found = Vec::new();
    let Ok(projects) = std::fs::read_dir(&sessions_dir) else {
        return found;
    };
    for project in projects.filter_map(std::result::Result::ok) {
        if let Ok(files) = std::fs::read_dir(project.path()) {
            for f in files.filter_map(std::result::Result::ok) {
                if f.path().extension().and_then(|x| x.to_str()) == Some("json") {
                    found.push(f.path());
                }
            }
        }
    }
    found
}

#[test]
fn stop_ingests_the_transcript_into_the_store_silently() {
    let home = tempfile::TempDir::new().unwrap();
    let transcript = fixture_transcript();
    assert!(transcript.exists(), "repo fixture present");
    let payload = serde_json::json!({
        "session_id": "a1b2c3d4-5678-9abc-def0-111111111111",
        "cwd": "/home/user/gurgeh",
        "transcript_path": transcript,
        "stop_hook_active": false,
        "hook_event_name": "Stop",
    })
    .to_string();

    let out = run_hook_handler(home.path(), "stop", payload.as_bytes());

    assert_eq!(out.status.code(), Some(0), "must exit 0");
    assert!(
        out.stdout.is_empty(),
        "stop ingest must stay silent on stdout, got: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stored = stored_session_files(home.path());
    assert_eq!(stored.len(), 1, "exactly one session ingested into $HOME");
    let json = std::fs::read_to_string(&stored[0]).unwrap();
    assert!(
        json.contains("a1b2c3d4-5678-9abc-def0-111111111111"),
        "stored session is the fixture session"
    );
    let errors = home
        .path()
        .join(".gurgeh")
        .join("events")
        .join("errors.log");
    assert!(
        !errors.exists(),
        "clean stop ingest leaves no errors.log: {:?}",
        std::fs::read_to_string(&errors)
    );
}

#[test]
fn stop_hook_active_true_spools_but_ingests_nothing() {
    let home = tempfile::TempDir::new().unwrap();
    let payload = serde_json::json!({
        "session_id": "a1b2c3d4-5678-9abc-def0-111111111111",
        "cwd": "/home/user/gurgeh",
        "transcript_path": fixture_transcript(),
        "stop_hook_active": true,
        "hook_event_name": "Stop",
    })
    .to_string();

    let out = run_hook_handler(home.path(), "stop", payload.as_bytes());

    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    assert!(
        stored_session_files(home.path()).is_empty(),
        "stop_hook_active=true must not ingest"
    );
    // The stop payload itself is still captured in the spool.
    let spooled: Vec<_> = std::fs::read_dir(events_dir(home.path()))
        .expect("events dir created")
        .filter_map(std::result::Result::ok)
        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("jsonl"))
        .collect();
    assert_eq!(
        spooled.len(),
        1,
        "stop payload spooled despite short-circuit"
    );
}
