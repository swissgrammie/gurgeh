//! End-to-end tests for the jj-less golden path (`BUSINESS_PLAN.md` §9
//! Phase 0): when jj is unavailable, interactive `gurgeh ingest` prints
//! ONE nudge line to STDERR naming the degradation and the fix — and the
//! Stop-hook ingest path prints nothing at all (hooks are silent by
//! contract; Claude Code interprets hook output).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::print_stderr,
    reason = "test fixture: integration-test helpers assert on real binaries/stores; unwrap/expect are the test idiom"
)]
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output, Stdio};

/// The stable prefix both nudge variants share; tests count occurrences of
/// this to assert "exactly once".
const NUDGE_MARKER: &str = "note: ";

fn count_occurrences(haystack: &str, needle: &str) -> usize {
    haystack.matches(needle).count()
}

/// Minimal two-line transcript (one user turn, one assistant reply) for
/// `source_id`, with `cwd` pointing at `project_path`.
fn write_transcript(dir: &Path, source_id: &str, project_path: &str, hh_mm: (u32, u32)) {
    let (h, m) = hh_mm;
    let user_ts = format!("2026-03-15T{h:02}:{m:02}:00.000Z");
    let asst_ts = format!("2026-03-15T{h:02}:{m:02}:30.000Z");
    std::fs::write(
        dir.join(format!("{source_id}.jsonl")),
        format!(
            concat!(
                r#"{{"type":"user","sessionId":"{sid}","cwd":"{proj}","timestamp":"{uts}","uuid":"{sid}-u1","parentUuid":null,"message":{{"role":"user","content":"prompt {sid}"}}}}"#,
                "\n",
                r#"{{"type":"assistant","sessionId":"{sid}","cwd":"{proj}","timestamp":"{ats}","uuid":"{sid}-a1","parentUuid":"{sid}-u1","message":{{"role":"assistant","content":[{{"type":"text","text":"done"}}]}}}}"#,
                "\n",
            ),
            sid = source_id,
            proj = project_path,
            uts = user_ts,
            ats = asst_ts,
        ),
    )
    .unwrap();
}

struct IngestFixture {
    _home: tempfile::TempDir,
    home_path: std::path::PathBuf,
    _project: tempfile::TempDir,
    /// Canonicalized project path (what `current_dir()` reports inside it).
    project_path: std::path::PathBuf,
}

/// A tempdir HOME whose `.claude/projects/<encoded>/` holds two transcripts
/// for a tempdir project (so a single `gurgeh ingest` invocation ingests
/// two sessions of one jj-less project).
fn ingest_fixture() -> IngestFixture {
    let home = tempfile::TempDir::new().unwrap();
    let project = tempfile::TempDir::new().unwrap();
    // current_dir() inside the tempdir reports the canonical path (macOS
    // /var → /private/var), and cmd_ingest derives the project identity
    // from current_dir — encode the canonical form.
    let project_path = project.path().canonicalize().unwrap();
    let encoded = gurgeh_storage::claude_project_dir_name(project_path.to_str().unwrap());
    let transcripts_dir = home.path().join(".claude").join("projects").join(encoded);
    std::fs::create_dir_all(&transcripts_dir).unwrap();
    write_transcript(
        &transcripts_dir,
        "nudge-aaaa",
        project_path.to_str().unwrap(),
        (10, 0),
    );
    write_transcript(
        &transcripts_dir,
        "nudge-bbbb",
        project_path.to_str().unwrap(),
        (14, 0),
    );
    let home_path = home.path().to_path_buf();
    IngestFixture {
        _home: home,
        home_path,
        _project: project,
        project_path,
    }
}

/// Run `gurgeh ingest` in `project_path` with the given PATH value.
fn run_ingest(fixture: &IngestFixture, path_env: &std::ffi::OsStr) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gurgeh"))
        .arg("ingest")
        .env("HOME", &fixture.home_path)
        .env("PATH", path_env)
        .current_dir(&fixture.project_path)
        .output()
        .expect("run gurgeh ingest")
}

#[test]
fn interactive_ingest_without_jj_binary_prints_one_nudge_on_stderr() {
    let fixture = ingest_fixture();
    // PATH = an empty dir: the jj binary cannot be found, deterministically,
    // whatever is installed on the machine running the tests.
    let empty_path = tempfile::TempDir::new().unwrap();

    let out = run_ingest(&fixture, empty_path.path().as_os_str());

    assert!(out.status.success(), "ingest must still succeed without jj");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        count_occurrences(&stderr, NUDGE_MARKER),
        1,
        "exactly one nudge line per invocation (two sessions ingested), stderr: {stderr}"
    );
    assert!(
        stderr.contains("note: jj not found"),
        "missing binary is named: {stderr}"
    );
    assert!(
        stderr.contains("https://jj-vcs.github.io/jj/latest/install-and-setup/"),
        "install pointer present: {stderr}"
    );
    assert!(
        !stdout.contains(NUDGE_MARKER),
        "nudge goes to stderr, never stdout: {stdout}"
    );
    assert!(
        stdout.contains("2 sessions"),
        "both sessions ingested despite missing jj: {stdout}"
    );
}

#[test]
fn interactive_ingest_in_git_only_repo_nudges_the_colocate_fix() {
    // jj installed but the project has no jj workspace: the nudge names the
    // colocation fix instead of the install URL. Skip when jj (or git) is
    // not on this machine — the BinaryMissing variant is covered above.
    let jj_ok = Command::new("jj")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !jj_ok {
        eprintln!("skipping: jj binary not installed");
        return;
    }
    let fixture = ingest_fixture();

    let out = run_ingest(
        &fixture,
        &std::env::var_os("PATH").expect("PATH set in test env"),
    );

    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        count_occurrences(&stderr, NUDGE_MARKER),
        1,
        "exactly one nudge line, stderr: {stderr}"
    );
    assert!(
        stderr.contains("jj git init --colocate"),
        "names the fix for a jj-less repo: {stderr}"
    );
}

#[test]
fn interactive_ingest_with_jj_workspace_prints_no_nudge() {
    let jj_ok = Command::new("jj")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !jj_ok {
        eprintln!("skipping: jj binary not installed");
        return;
    }
    let fixture = ingest_fixture();
    let init = Command::new("jj")
        .args(["git", "init"])
        .current_dir(&fixture.project_path)
        .output()
        .unwrap();
    assert!(init.status.success(), "jj git init failed");

    let out = run_ingest(
        &fixture,
        &std::env::var_os("PATH").expect("PATH set in test env"),
    );

    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains(NUDGE_MARKER),
        "jj present ⇒ no nudge: {stderr}"
    );
}

// ── the Stop-hook ingest path stays silent about jj ──────────────────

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

#[test]
fn hook_stop_ingest_without_jj_prints_no_nudge_anywhere() {
    let home = tempfile::TempDir::new().unwrap();
    let empty_path = tempfile::TempDir::new().unwrap();
    let payload = serde_json::json!({
        "session_id": "a1b2c3d4-5678-9abc-def0-111111111111",
        "cwd": "/home/user/gurgeh",
        "transcript_path": fixture_transcript(),
        "stop_hook_active": false,
        "hook_event_name": "Stop",
    })
    .to_string();

    let mut child = Command::new(env!("CARGO_BIN_EXE_gurgeh"))
        .args(["hook-handler", "stop"])
        .env("HOME", home.path())
        .env("PATH", empty_path.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn gurgeh hook-handler");
    child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(payload.as_bytes())
        .expect("write payload");
    let out = child.wait_with_output().expect("wait for hook-handler");

    assert_eq!(out.status.code(), Some(0), "hook always exits 0");
    assert!(
        out.stdout.is_empty(),
        "hook stdout must stay empty: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains(NUDGE_MARKER) && !stderr.contains("jj not found"),
        "hook path must never print the jj nudge: {stderr}"
    );
}
