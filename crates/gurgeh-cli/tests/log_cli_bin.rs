//! End-to-end: hooks → v3 event log → `gurgeh log emit|verify` (ITW-28,
//! design §8). The machine-consumable surface is the log stream, and
//! `gurgeh log verify`'s exit code is the CI policy-gate primitive.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::excessive_nesting,
    reason = "test fixture: integration-test helpers assert on real binaries/stores; unwrap/expect are the test idiom"
)]
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

fn gurgeh(home: &Path, cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gurgeh"))
        .args(args)
        .env("HOME", home)
        .env_remove("GURGEH_HOME")
        .current_dir(cwd)
        .output()
        .expect("run gurgeh")
}

fn hook(home: &Path, event: &str, payload: &serde_json::Value) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_gurgeh"))
        .args(["hook-handler", event])
        .env("HOME", home)
        .env_remove("GURGEH_HOME")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn hook-handler");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.to_string().as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "hooks always exit 0");
}

struct E2e {
    home: tempfile::TempDir,
    project: tempfile::TempDir,
}

const SOURCE_ID: &str = "e2e-log-cli-session-1";

/// Drive a whole session through the REAL binary: transcript on disk, six
/// hook invocations (stop last — it runs the synchronous ingest that emits
/// v3 events inline).
fn captured_session() -> E2e {
    let home = tempfile::TempDir::new().unwrap();
    let project = tempfile::TempDir::new().unwrap();
    let project_path = project.path().to_str().unwrap().to_string();

    let transcript = home.path().join("transcript.jsonl");
    std::fs::write(
        &transcript,
        format!(
            concat!(
                r#"{{"type":"user","sessionId":"{sid}","cwd":"{proj}","timestamp":"2026-07-02T14:00:05.000Z","uuid":"u-1","parentUuid":null,"message":{{"role":"user","content":"add a README"}}}}"#,
                "\n",
                r#"{{"type":"assistant","sessionId":"{sid}","cwd":"{proj}","timestamp":"2026-07-02T14:00:30.000Z","uuid":"a-1","parentUuid":"u-1","message":{{"role":"assistant","content":[{{"type":"text","text":"done"}}]}}}}"#,
                "\n",
            ),
            sid = SOURCE_ID,
            proj = project_path,
        ),
    )
    .unwrap();

    let base = |name: &str| {
        serde_json::json!({
            "session_id": SOURCE_ID,
            "cwd": project_path,
            "transcript_path": transcript.to_str().unwrap(),
            "hook_event_name": name,
        })
    };
    hook(home.path(), "session-start", &base("SessionStart"));
    let mut prompt = base("UserPromptSubmit");
    prompt["prompt"] = serde_json::json!("add a README");
    hook(home.path(), "user-prompt-submit", &prompt);
    hook(home.path(), "session-end", &base("SessionEnd"));
    let mut stop = base("Stop");
    stop["stop_hook_active"] = serde_json::json!(false);
    hook(home.path(), "stop", &stop);

    E2e { home, project }
}

fn find_gel_logs(home: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let log_root = home.join(".gurgeh").join("log");
    let Ok(projects) = std::fs::read_dir(&log_root) else {
        return found;
    };
    for project in projects.filter_map(std::result::Result::ok) {
        if let Ok(files) = std::fs::read_dir(project.path()) {
            for file in files.filter_map(std::result::Result::ok) {
                if file.path().to_string_lossy().ends_with(".gel.jsonl") {
                    found.push(file.path());
                }
            }
        }
    }
    found
}

#[test]
fn hooks_to_log_to_emit_and_verify_end_to_end() {
    let e2e = captured_session();

    // The Stop hook ingested synchronously and emitted v3 events inline.
    let logs = find_gel_logs(e2e.home.path());
    assert_eq!(logs.len(), 1, "one session log written by the Stop ingest");

    // The spool was pruned (SQ3): the session ended cleanly and every event
    // is in the log with its head mirrored.
    let spools: Vec<_> = std::fs::read_dir(e2e.home.path().join(".gurgeh").join("events"))
        .unwrap()
        .filter_map(std::result::Result::ok)
        .filter(|e| e.path().extension().and_then(|x| x.to_str()) == Some("jsonl"))
        .collect();
    assert!(
        spools.is_empty(),
        "clean ended spool pruned after logging: {spools:?}"
    );

    // `gurgeh log verify` — the CI policy-gate primitive: exit 0, names the log.
    let verify = gurgeh(
        e2e.home.path(),
        e2e.project.path(),
        &["log", "verify", "--all"],
    );
    assert_eq!(
        verify.status.code(),
        Some(0),
        "verify must pass on an untampered log: {}",
        String::from_utf8_lossy(&verify.stderr)
    );
    let verify_out = String::from_utf8_lossy(&verify.stdout);
    assert!(verify_out.contains("OK"), "names the result: {verify_out}");

    // `gurgeh log emit` — canonical JSONL on stdout, machine-consumable.
    let emit = gurgeh(
        e2e.home.path(),
        e2e.project.path(),
        &["log", "emit", "--all"],
    );
    assert_eq!(emit.status.code(), Some(0));
    let lines: Vec<serde_json::Value> = String::from_utf8_lossy(&emit.stdout)
        .lines()
        .map(|l| serde_json::from_str(l).expect("every emitted line is JSON"))
        .collect();
    assert!(!lines.is_empty());
    for line in &lines {
        assert!(line["event_id"].as_str().unwrap().starts_with("sha256:"));
        assert_eq!(line["record"]["schema"], "gurgeh/event/3");
    }
    let kinds: Vec<&str> = lines
        .iter()
        .map(|l| l["record"]["kind"].as_str().unwrap())
        .collect();
    for expected in [
        "session.started",
        "prompt.submitted",
        "session.ended",
        "turn.stopped",
        "message.recorded",
        "outcome.derived",
    ] {
        assert!(kinds.contains(&expected), "missing {expected}: {kinds:?}");
    }
    // SQ2 end-to-end: the typed prompt is digested, never in the stream.
    assert!(
        !String::from_utf8_lossy(&emit.stdout).contains("add a README\""),
        "conversation text must not appear in the emitted event stream"
    );

    // The dashboard's data lane is populated by the same ingest (renders
    // from the store views).
    let prompts = std::fs::read_dir(e2e.home.path().join(".gurgeh").join("prompts"))
        .map_or(0, std::iter::Iterator::count);
    assert!(prompts >= 1, "prompt view saved for the dashboard");
}

#[test]
fn verify_fails_loudly_on_a_tampered_log() {
    let e2e = captured_session();
    let log_path = find_gel_logs(e2e.home.path()).remove(0);

    // Flip a byte inside the first line's body.
    let raw = std::fs::read_to_string(&log_path).unwrap();
    let tampered = raw.replacen("session.started", "session.stArted", 1);
    assert_ne!(raw, tampered, "tamper actually changed the bytes");
    std::fs::write(&log_path, tampered).unwrap();

    let verify = gurgeh(
        e2e.home.path(),
        e2e.project.path(),
        &["log", "verify", "--all"],
    );

    assert_eq!(
        verify.status.code(),
        Some(1),
        "a broken chain is a nonzero exit — the CI gate"
    );
    let out = format!(
        "{}{}",
        String::from_utf8_lossy(&verify.stdout),
        String::from_utf8_lossy(&verify.stderr)
    );
    assert!(
        out.contains("diverg") || out.contains("FAIL"),
        "names the failure: {out}"
    );
}

#[test]
fn emit_scopes_to_a_session_id_prefix() {
    let e2e = captured_session();
    let log_path = find_gel_logs(e2e.home.path()).remove(0);
    let session_uuid = log_path
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .trim_end_matches(".gel.jsonl")
        .to_string();

    let emit = gurgeh(
        e2e.home.path(),
        e2e.project.path(),
        &["log", "emit", "--session", &session_uuid[..8]],
    );
    assert_eq!(emit.status.code(), Some(0));
    assert!(
        String::from_utf8_lossy(&emit.stdout).lines().count() >= 4,
        "prefix resolves to the session's log"
    );

    let miss = gurgeh(
        e2e.home.path(),
        e2e.project.path(),
        &["log", "emit", "--session", "ffffffff"],
    );
    assert_ne!(
        miss.status.code(),
        Some(0),
        "an unmatched session id is an error, not silence"
    );
}
