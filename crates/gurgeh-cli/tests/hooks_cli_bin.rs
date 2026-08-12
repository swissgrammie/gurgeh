//! End-to-end CLI wiring tests for `gurgeh hooks install|uninstall|status`
//! (Task 4). The merge/uninstall/status semantics live in
//! `hooks_config.rs` unit tests; these assert the subcommands exist, run
//! against the project in cwd, and report what they did.

#![allow(
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "test fixture: integration-test helpers assert on real binaries/stores; unwrap/expect are the test idiom"
)]
use std::path::Path;
use std::process::{Command, Output};

fn run_hooks(cwd: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_gurgeh"))
        .arg("hooks")
        .args(args)
        .current_dir(cwd)
        .output()
        .expect("spawn gurgeh hooks")
}

#[test]
fn install_status_uninstall_lifecycle() {
    let tmp = tempfile::TempDir::new().unwrap();
    let settings = tmp.path().join(".claude").join("settings.json");

    // install without .claude/ → nonzero exit, problem+cause+fix on stderr
    let out = run_hooks(tmp.path(), &["install"]);
    assert_ne!(out.status.code(), Some(0), "no .claude dir must error");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("--create"), "fix names --create: {stderr}");
    assert!(!settings.exists());

    // install --create → success, six events reported, settings written
    let out = run_hooks(tmp.path(), &["install", "--create"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains('6'), "reports six events wired: {stdout}");
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    assert!(written["hooks"]["Stop"].is_array());

    // status → all six wired
    let out = run_hooks(tmp.path(), &["status"]);
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout);
    for event in [
        "SessionStart",
        "UserPromptSubmit",
        "PostToolUse",
        "PostToolUseFailure",
        "Stop",
        "SessionEnd",
    ] {
        assert!(stdout.contains(event), "status lists {event}: {stdout}");
    }
    assert!(!stdout.contains("not installed"), "all wired: {stdout}");

    // second install is idempotent, exits 0
    let out = run_hooks(tmp.path(), &["install"]);
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("already"),
        "reports already installed: {stdout}"
    );

    // uninstall → gurgeh entries gone
    let out = run_hooks(tmp.path(), &["uninstall"]);
    assert_eq!(out.status.code(), Some(0));
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings).unwrap()).unwrap();
    assert!(
        written.get("hooks").is_none(),
        "hooks key cleaned up: {written}"
    );

    // status after uninstall → nothing wired
    let out = run_hooks(tmp.path(), &["status"]);
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("not installed"), "{stdout}");
}
