//! End-to-end tests for CLI coherence (`BUSINESS_PLAN` §9 Decisions #19/#24):
//! `list` speaks prompts by default, `show`/`diff` resolve short ID
//! prefixes, `commit --latest` skips the UUID ceremony, and the forge
//! command is `gurgeh pr` (alias `mr`) with the legacy names kept working.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test fixture: integration-test helpers assert on real binaries/stores; unwrap/expect are the test idiom"
)]
use std::path::Path;
use std::process::{Command, Output};

fn write_transcript(dir: &Path, source_id: &str, project_path: &str, msg: &str) {
    std::fs::write(
        dir.join(format!("{source_id}.jsonl")),
        format!(
            concat!(
                r#"{{"type":"user","sessionId":"{sid}","cwd":"{proj}","timestamp":"2026-03-18T10:00:00.000Z","uuid":"{sid}-u1","parentUuid":null,"message":{{"role":"user","content":"{msg}"}}}}"#,
                "\n",
                r#"{{"type":"assistant","sessionId":"{sid}","cwd":"{proj}","timestamp":"2026-03-18T10:00:30.000Z","uuid":"{sid}-a1","parentUuid":"{sid}-u1","message":{{"role":"assistant","content":[{{"type":"text","text":"done"}}]}}}}"#,
                "\n",
            ),
            sid = source_id,
            proj = project_path,
            msg = msg,
        ),
    )
    .unwrap();
}

struct Fixture {
    _home: tempfile::TempDir,
    home_path: std::path::PathBuf,
    _project: tempfile::TempDir,
    project_path: std::path::PathBuf,
}

fn fixture(msg: &str) -> Fixture {
    let home = tempfile::TempDir::new().unwrap();
    let project = tempfile::TempDir::new().unwrap();
    let project_path = project.path().canonicalize().unwrap();
    let encoded = gurgeh_storage::claude_project_dir_name(project_path.to_str().unwrap());
    let transcripts = home.path().join(".claude").join("projects").join(encoded);
    std::fs::create_dir_all(&transcripts).unwrap();
    write_transcript(
        &transcripts,
        "cohere-aaaa",
        project_path.to_str().unwrap(),
        msg,
    );
    let home_path = home.path().to_path_buf();
    Fixture {
        _home: home,
        home_path,
        _project: project,
        project_path,
    }
}

fn run(fx: &Fixture, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gurgeh"))
        .args(args)
        .env("HOME", &fx.home_path)
        .current_dir(&fx.project_path)
        .output()
        .unwrap()
}

fn ingested(msg: &str) -> Fixture {
    let fx = fixture(msg);
    let out = run(&fx, &["ingest"]);
    assert!(out.status.success(), "ingest failed");
    fx
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).to_string()
}

// ── list defaults to prompts ──────────────────────────────────────

#[test]
fn list_defaults_to_prompts() {
    let fx = ingested("teach the parser about short ids");
    let out = run(&fx, &["list"]);
    assert!(out.status.success());
    let text = stdout(&out);
    assert!(
        text.contains("teach the parser"),
        "default listing shows the prompt's message: {text}"
    );
    assert!(
        text.contains("1 prompts"),
        "footer counts prompts, not runs: {text}"
    );
}

#[test]
fn list_runs_flag_still_lists_runs() {
    let fx = ingested("any message");
    let out = run(&fx, &["list", "--runs"]);
    assert!(out.status.success());
    assert!(
        stdout(&out).contains("1 runs"),
        "--runs keeps the run listing: {}",
        stdout(&out)
    );
}

// ── show/diff resolve short prefixes, prompts included ────────────

/// Pull the first UUID-looking token out of `gurgeh list` output.
fn first_id(text: &str) -> String {
    text.split_whitespace()
        .find(|t| t.len() == 36 && t.chars().filter(|c| *c == '-').count() == 4)
        .expect("a UUID in list output")
        .to_string()
}

#[test]
fn show_resolves_a_prompt_by_short_prefix() {
    let fx = ingested("fix the flaky webhook test");
    let list_out = run(&fx, &["list"]);
    let id = first_id(&stdout(&list_out));
    let prefix = &id[..8];

    let out = run(&fx, &["show", prefix]);
    assert!(
        out.status.success(),
        "show <8-char-prefix> must resolve: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout(&out).contains("fix the flaky webhook test"),
        "shows the prompt: {}",
        stdout(&out)
    );
}

#[test]
fn diff_resolves_a_prompt_id() {
    let fx = ingested("some prompt");
    let list_out = run(&fx, &["list"]);
    let id = first_id(&stdout(&list_out));

    let out = run(&fx, &["diff", &id[..8]]);
    // No jj snapshots in this fixture — the point is resolution, not
    // content: it must NOT say "Invalid UUID" or "Run not found".
    let text = format!("{}{}", stdout(&out), String::from_utf8_lossy(&out.stderr));
    assert!(
        !text.contains("Invalid UUID") && !text.contains("Run not found"),
        "diff must resolve prompt prefixes: {text}"
    );
}

// ── commit --latest ───────────────────────────────────────────────

#[test]
fn commit_latest_commits_the_most_recent_prompt() {
    let fx = fixture("wire the new endpoint");
    // The project must be a git repo for commit to work.
    for args in [
        vec!["init", "-q"],
        vec!["config", "user.email", "t@gurgeh.local"],
        vec!["config", "user.name", "T"],
        vec!["config", "commit.gpgsign", "false"],
        vec!["commit", "--allow-empty", "-q", "-m", "initial"],
    ] {
        let st = Command::new("git")
            .args(&args)
            .current_dir(&fx.project_path)
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?}");
    }
    let out = run(&fx, &["ingest"]);
    assert!(out.status.success());

    let out = run(&fx, &["commit", "--latest"]);
    assert!(
        out.status.success(),
        "commit --latest: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout(&out).contains("Committed:"),
        "creates the commit: {}",
        stdout(&out)
    );
}

#[test]
fn commit_latest_without_prompts_names_the_fix() {
    let fx = fixture("never ingested");
    let out = run(&fx, &["commit", "--latest"]);
    assert!(!out.status.success());
    let text = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(
        text.contains("gurgeh ingest") || text.contains("gurgeh`"),
        "names the fix when no prompts exist: {text}"
    );
}

// ── gurgeh pr (alias mr); legacy names keep working ───────────────

const EMPTY_QUEUE: &str = "No pending MR/PR updates queued for this repo.";

#[test]
fn pr_status_works() {
    let fx = ingested("m");
    let out = run(&fx, &["pr", "--status"]);
    assert!(out.status.success());
    assert!(stdout(&out).contains(EMPTY_QUEUE), "{}", stdout(&out));
}

#[test]
fn mr_alias_works() {
    let fx = ingested("m");
    let out = run(&fx, &["mr", "--status"]);
    assert!(out.status.success());
    assert!(stdout(&out).contains(EMPTY_QUEUE), "{}", stdout(&out));
}

#[test]
fn legacy_mr_update_still_works_with_deprecation_note() {
    let fx = ingested("m");
    let out = run(&fx, &["mr-update", "--status"]);
    assert!(out.status.success(), "legacy name must not break");
    assert!(stdout(&out).contains(EMPTY_QUEUE), "{}", stdout(&out));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("gurgeh pr"),
        "deprecation note points at the new name: {stderr}"
    );
}

#[test]
fn pr_init_routes_to_mr_init() {
    let fx = ingested("m");
    let out = run(&fx, &["pr", "--init"]);
    // Non-forge dir: mr-init's clean error proves the wiring.
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("forge backend"),
        "routes to the mr-init flow: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}
