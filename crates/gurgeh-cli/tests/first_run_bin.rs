//! End-to-end tests for the one-command first run (`BUSINESS_PLAN` §9
//! Decision #18): bare `gurgeh` auto-ingests the cwd project and serves the
//! dashboard — no subcommand ceremony — and keeps the store fresh with a
//! background rescan while serving.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods,
    clippy::let_underscore_must_use,
    clippy::arithmetic_side_effects,
    reason = "test fixture: integration-test helpers assert on real binaries/stores; unwrap/expect are the test idiom"
)]
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// Minimal two-line transcript (one user turn, one assistant reply) for
/// `source_id`, with `cwd` pointing at `project_path`.
fn write_transcript(dir: &Path, source_id: &str, project_path: &str) {
    std::fs::write(
        dir.join(format!("{source_id}.jsonl")),
        format!(
            concat!(
                r#"{{"type":"user","sessionId":"{sid}","cwd":"{proj}","timestamp":"2026-03-15T10:00:00.000Z","uuid":"{sid}-u1","parentUuid":null,"message":{{"role":"user","content":"prompt {sid}"}}}}"#,
                "\n",
                r#"{{"type":"assistant","sessionId":"{sid}","cwd":"{proj}","timestamp":"2026-03-15T10:00:30.000Z","uuid":"{sid}-a1","parentUuid":"{sid}-u1","message":{{"role":"assistant","content":[{{"type":"text","text":"done"}}]}}}}"#,
                "\n",
            ),
            sid = source_id,
            proj = project_path,
        ),
    )
    .unwrap();
}

struct Fixture {
    _home: tempfile::TempDir,
    home_path: std::path::PathBuf,
    _project: tempfile::TempDir,
    project_path: std::path::PathBuf,
    transcripts_dir: std::path::PathBuf,
}

/// A tempdir HOME with a `.claude/projects/<encoded>/` dir for a tempdir
/// project. `with_transcript` controls whether history exists at startup.
fn fixture(with_transcript: bool) -> Fixture {
    let home = tempfile::TempDir::new().unwrap();
    let project = tempfile::TempDir::new().unwrap();
    let project_path = project.path().canonicalize().unwrap();
    let encoded = gurgeh_storage::claude_project_dir_name(project_path.to_str().unwrap());
    let transcripts_dir = home.path().join(".claude").join("projects").join(encoded);
    std::fs::create_dir_all(&transcripts_dir).unwrap();
    if with_transcript {
        write_transcript(
            &transcripts_dir,
            "firstrun-aaaa",
            project_path.to_str().unwrap(),
        );
    }
    let home_path = home.path().to_path_buf();
    Fixture {
        _home: home,
        home_path,
        _project: project,
        project_path,
        transcripts_dir,
    }
}

fn free_port() -> u16 {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

/// Plain-std HTTP GET; None until the server accepts connections.
fn http_get(port: u16, path: &str) -> Option<String> {
    let mut stream = TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}").parse().unwrap(),
        Duration::from_millis(500),
    )
    .ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    stream
        .write_all(
            format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
                .as_bytes(),
        )
        .ok()?;
    let mut body = String::new();
    stream.read_to_string(&mut body).ok()?;
    Some(body)
}

/// Poll `path` until `pred` matches the response, or time out.
fn wait_for(
    port: u16,
    path: &str,
    pred: impl Fn(&str) -> bool,
    timeout: Duration,
) -> Option<String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(resp) = http_get(port, path) {
            if pred(&resp) {
                return Some(resp);
            }
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    None
}

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_bare(fx: &Fixture, port: u16, extra_env: &[(&str, &str)]) -> ChildGuard {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_gurgeh"));
    cmd.args(["--port", &port.to_string(), "--no-open"])
        .env("HOME", &fx.home_path)
        .current_dir(&fx.project_path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    ChildGuard(cmd.spawn().expect("spawn bare gurgeh"))
}

fn stdout_of(mut guard: ChildGuard) -> String {
    let _ = guard.0.kill();
    let out = guard.0.stdout.take().expect("piped stdout");
    let mut s = String::new();
    let _ = std::io::BufReader::new(out).read_to_string(&mut s);
    // Guard's Drop still waits; prevent double-kill issues by forgetting.
    let _guard = core::mem::ManuallyDrop::new(guard);
    s
}

#[test]
fn bare_gurgeh_auto_ingests_cwd_and_serves() {
    let fx = fixture(true);
    let port = free_port();
    let child = spawn_bare(&fx, port, &[]);

    // The dashboard API must come up AND already contain the cwd project's
    // ingested prompt — no separate `gurgeh ingest` step.
    let resp = wait_for(
        port,
        "/api/prompts",
        |r| r.contains("firstrun-aaaa") || r.contains("prompt firstrun"),
        Duration::from_secs(30),
    );
    assert!(
        resp.is_some(),
        "bare `gurgeh` must serve the auto-ingested cwd project on /api/prompts"
    );

    let stdout = stdout_of(child);
    assert!(
        stdout.contains("session"),
        "startup output should summarize the auto-ingest: {stdout}"
    );
}

#[test]
fn bare_gurgeh_rescans_in_background_while_serving() {
    let fx = fixture(false); // no history yet
    let port = free_port();
    let child = spawn_bare(&fx, port, &[("GURGEH_RESCAN_SECS", "1")]);

    // Server up first (empty store).
    assert!(
        wait_for(
            port,
            "/api/prompts",
            |r| r.contains("200 OK"),
            Duration::from_secs(30)
        )
        .is_some(),
        "server must come up with an empty store"
    );

    // A new session lands on disk AFTER startup (e.g. an agent finished a
    // turn on a machine without hooks installed) …
    write_transcript(
        &fx.transcripts_dir,
        "firstrun-late",
        fx.project_path.to_str().unwrap(),
    );

    // … and the background rescan must pick it up without a restart.
    let resp = wait_for(
        port,
        "/api/prompts",
        |r| r.contains("firstrun-late") || r.contains("prompt firstrun-late"),
        Duration::from_secs(30),
    );
    assert!(
        resp.is_some(),
        "background rescan must surface sessions written after startup"
    );
    drop(child);
}

#[test]
fn bare_gurgeh_without_history_says_why_and_what_to_do() {
    let home = tempfile::TempDir::new().unwrap(); // no .claude at all
    let project = tempfile::TempDir::new().unwrap();
    let port = free_port();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_gurgeh"));
    cmd.args(["--port", &port.to_string(), "--no-open"])
        .env("HOME", home.path())
        .current_dir(project.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = ChildGuard(cmd.spawn().expect("spawn bare gurgeh"));

    // It still serves (empty dashboard beats an error) …
    assert!(
        wait_for(port, "/", |r| r.contains("200 OK"), Duration::from_secs(30)).is_some(),
        "no history must not prevent serving"
    );

    // … and the first-run guidance names the why and the next step.
    let stdout = stdout_of(child);
    assert!(
        stdout.contains("No Claude Code history"),
        "guidance must say why the dashboard is empty: {stdout}"
    );
    assert!(
        stdout.contains("gurgeh demo"),
        "guidance must offer `gurgeh demo` as the zero-setup path: {stdout}"
    );
}
