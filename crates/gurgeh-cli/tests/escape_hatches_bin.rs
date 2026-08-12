//! End-to-end tests for the error-message bar + escape hatches
//! (`BUSINESS_PLAN` §9 Decisions #20/#21): `GURGEH_HOME` storage override,
//! `gurgeh ingest [PATH]`, missing-HOME hard error with a fix, and
//! friendly busy-port failures for serve/review.

#![allow(
    clippy::unwrap_used,
    reason = "test fixture: integration-test helpers assert on real binaries/stores; unwrap/expect are the test idiom"
)]
use std::path::Path;
use std::process::{Command, Output};

fn write_transcript(dir: &Path, source_id: &str, project_path: &str) {
    std::fs::write(
        dir.join(format!("{source_id}.jsonl")),
        format!(
            concat!(
                r#"{{"type":"user","sessionId":"{sid}","cwd":"{proj}","timestamp":"2026-03-16T10:00:00.000Z","uuid":"{sid}-u1","parentUuid":null,"message":{{"role":"user","content":"prompt {sid}"}}}}"#,
                "\n",
                r#"{{"type":"assistant","sessionId":"{sid}","cwd":"{proj}","timestamp":"2026-03-16T10:00:30.000Z","uuid":"{sid}-a1","parentUuid":"{sid}-u1","message":{{"role":"assistant","content":[{{"type":"text","text":"done"}}]}}}}"#,
                "\n",
            ),
            sid = source_id,
            proj = project_path,
        ),
    )
    .unwrap();
}

fn gurgeh() -> Command {
    Command::new(env!("CARGO_BIN_EXE_gurgeh"))
}

fn combined(out: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

// ── GURGEH_HOME storage-root override ─────────────────────────────

#[test]
fn gurgeh_home_redirects_the_storage_root() {
    let home = tempfile::TempDir::new().unwrap();
    let store_root = tempfile::TempDir::new().unwrap();
    let project = tempfile::TempDir::new().unwrap();
    let project_path = project.path().canonicalize().unwrap();
    let encoded = gurgeh_storage::claude_project_dir_name(project_path.to_str().unwrap());
    let transcripts = home.path().join(".claude").join("projects").join(encoded);
    std::fs::create_dir_all(&transcripts).unwrap();
    write_transcript(&transcripts, "ghome-aaaa", project_path.to_str().unwrap());

    let out = gurgeh()
        .arg("ingest")
        .env("HOME", home.path())
        .env("GURGEH_HOME", store_root.path())
        .current_dir(&project_path)
        .output()
        .unwrap();

    assert!(out.status.success(), "{}", combined(&out));
    assert!(
        store_root.path().join("index.db").exists(),
        "store must land under GURGEH_HOME, contents: {:?}",
        std::fs::read_dir(store_root.path()).map(|d| d
            .filter_map(std::result::Result::ok)
            .map(|e| e.file_name())
            .collect::<Vec<_>>())
    );
    assert!(
        !home.path().join(".gurgeh").exists(),
        "HOME/.gurgeh must NOT be created when GURGEH_HOME is set"
    );
}

// ── missing HOME: hard error with problem + cause + fix ───────────

#[test]
fn ingest_without_home_errors_with_a_fix() {
    let out = gurgeh()
        .arg("ingest")
        .env_remove("HOME")
        .env_remove("GURGEH_HOME")
        .output()
        .unwrap();

    assert!(
        !out.status.success(),
        "missing HOME must be a hard error, not a silent empty run"
    );
    let text = combined(&out);
    assert!(text.contains("HOME"), "names the cause: {text}");
    assert!(
        text.contains("Fix") || text.contains("fix:"),
        "offers a fix: {text}"
    );
    assert!(
        text.contains("GURGEH_HOME"),
        "mentions the GURGEH_HOME escape hatch: {text}"
    );
}

// ── `gurgeh ingest [PATH]` — arbitrary transcript directories ─────

#[test]
fn ingest_path_ingests_an_arbitrary_transcript_dir() {
    let home = tempfile::TempDir::new().unwrap();
    let transcripts = tempfile::TempDir::new().unwrap();
    // Transcripts live OUTSIDE ~/.claude/projects — e.g. copied from
    // another machine or an export.
    write_transcript(transcripts.path(), "path-aaaa", "/work/some-project");

    let out = gurgeh()
        .arg("ingest")
        .arg(transcripts.path())
        .env("HOME", home.path())
        .output()
        .unwrap();

    assert!(out.status.success(), "{}", combined(&out));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("1 sessions"),
        "session from the explicit PATH ingested: {stdout}"
    );
}

// ── busy port: friendly failure for serve and review ──────────────

#[test]
fn serve_on_busy_port_names_the_fix_and_exits() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let home = tempfile::TempDir::new().unwrap();
    let project = tempfile::TempDir::new().unwrap();

    let out = gurgeh()
        .args(["serve", "--port", &port.to_string(), "--no-open"])
        .env("HOME", home.path())
        .current_dir(project.path())
        .output()
        .unwrap();

    assert!(!out.status.success(), "busy port must exit non-zero");
    let text = combined(&out);
    assert!(text.contains("already in use"), "names the problem: {text}");
    assert!(text.contains("--port"), "offers the --port fix: {text}");
}

#[test]
fn review_on_busy_port_names_the_fix_and_exits() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let home = tempfile::TempDir::new().unwrap();
    let project = tempfile::TempDir::new().unwrap();

    let out = gurgeh()
        .args(["review", "--port", &port.to_string(), "--no-open"])
        .env("HOME", home.path())
        .current_dir(project.path())
        .output()
        .unwrap();

    assert!(!out.status.success(), "busy port must exit non-zero");
    let text = combined(&out);
    assert!(text.contains("already in use"), "names the problem: {text}");
    assert!(text.contains("--port"), "offers the --port fix: {text}");
}
