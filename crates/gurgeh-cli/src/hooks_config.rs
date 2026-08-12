//! `gurgeh hooks install|uninstall|status` — merge-preserving editing of
//! Claude Code settings (`.claude/settings.json`).
//!
//! Design (docs/plans/2026-07-02-hooks-capture-spike-design.md §Components):
//! - Install merges six event entries, each
//!   `{"type":"command","command":"gurgeh hook-handler <kebab-event>","timeout":30}`;
//!   existing hooks (e.g. this repo's jj hooks) are untouched; idempotent.
//! - Uninstall removes ONLY entries whose command starts with
//!   `gurgeh hook-handler`; arrays/objects emptied by the removal are cleaned up.
//! - Status reports per-event wiring.
//! - Scope is a function parameter; only [`Scope::Project`] is wired to the
//!   CLI (`--user` is a Phase 1 one-liner).
//! - No `.claude/` dir → error (problem + cause + fix) unless `create`.

use std::path::{Path, PathBuf};

use serde_json::{json, Value};

/// Every gurgeh-installed hook command starts with this prefix; uninstall and
/// status match on it and nothing else.
pub const GURGEH_COMMAND_PREFIX: &str = "gurgeh hook-handler";

/// Timeout (seconds) written into each installed hook entry.
pub const HOOK_TIMEOUT_SECS: u64 = 30;

/// One hook event gurgeh installs a handler for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookEventSpec {
    /// Settings key under `"hooks"` (Claude Code event name).
    pub event: &'static str,
    /// kebab-case argument passed to `gurgeh hook-handler`.
    pub kebab: &'static str,
    /// Whether the installed group carries `"matcher": ""` (all tools).
    /// Only the tool-scoped events take a matcher.
    pub matcher: bool,
}

/// The six events installed (design §Components, decision 2).
pub const HOOK_EVENTS: [HookEventSpec; 6] = [
    HookEventSpec {
        event: "SessionStart",
        kebab: "session-start",
        matcher: false,
    },
    HookEventSpec {
        event: "UserPromptSubmit",
        kebab: "user-prompt-submit",
        matcher: false,
    },
    HookEventSpec {
        event: "PostToolUse",
        kebab: "post-tool-use",
        matcher: true,
    },
    HookEventSpec {
        event: "PostToolUseFailure",
        kebab: "post-tool-use-failure",
        matcher: true,
    },
    HookEventSpec {
        event: "Stop",
        kebab: "stop",
        matcher: false,
    },
    HookEventSpec {
        event: "SessionEnd",
        kebab: "session-end",
        matcher: false,
    },
];

/// Where the settings file lives. Only `Project` exists today; `User`
/// (`~/.claude/settings.json`) is a Phase 1 one-liner because everything
/// below already takes the scope as a parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    Project,
}

impl Scope {
    /// The `.claude/` directory for this scope, rooted at `cwd`.
    pub fn claude_dir(self, cwd: &Path) -> PathBuf {
        match self {
            Scope::Project => cwd.join(".claude"),
        }
    }

    /// The settings file for this scope.
    pub fn settings_path(self, cwd: &Path) -> PathBuf {
        self.claude_dir(cwd).join("settings.json")
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    /// No `.claude/` directory and `create` not passed. Message carries
    /// problem + cause + fix.
    #[error(
        "no .claude/ directory at {dir}\n\
         Cause: gurgeh installs its hooks into project-scope Claude Code settings \
         (.claude/settings.json), and this directory doesn't have one.\n\
         Fix: run from the project root, or re-run with --create to create it here."
    )]
    MissingClaudeDir { dir: PathBuf },

    /// Settings file exists but isn't usable. Never overwritten.
    #[error(
        "could not use {path}: {reason}\n\
         Cause: gurgeh edits settings.json in place and refuses to guess when the \
         existing content isn't the expected shape.\n\
         Fix: repair the file by hand (it must be a JSON object; \"hooks\" must be \
         an object of event-name → array), then re-run."
    )]
    InvalidSettings { path: PathBuf, reason: String },

    #[error("settings io error: {0}")]
    Io(#[from] std::io::Error),
}

/// What `install` did.
#[derive(Debug)]
pub struct InstallReport {
    pub settings_path: PathBuf,
    pub created_claude_dir: bool,
    /// Events a gurgeh entry was added for.
    pub added: Vec<&'static str>,
    /// Events that already had a gurgeh entry (idempotent skip).
    pub already_present: Vec<&'static str>,
}

/// What `uninstall` did.
#[derive(Debug)]
pub struct UninstallReport {
    pub settings_path: PathBuf,
    /// Number of gurgeh hook entries removed.
    pub removed: usize,
}

/// Per-event wiring, as `status` reports it.
#[derive(Debug, PartialEq, Eq)]
pub struct EventStatus {
    pub event: &'static str,
    pub installed: bool,
}

#[derive(Debug)]
pub struct StatusReport {
    pub settings_path: PathBuf,
    pub settings_exists: bool,
    pub events: Vec<EventStatus>,
}

// ─── Pure settings-Value editing (unit-testable without a filesystem) ───

/// Merge the six gurgeh hook entries into `settings` (a whole settings.json
/// value). Existing hooks are untouched; unknown keys are preserved because
/// only `settings["hooks"][<event>]` is ever written. Idempotent: an event
/// that already has a gurgeh entry is skipped.
pub fn merge_gurgeh_hooks(
    settings: &mut Value,
) -> Result<(Vec<&'static str>, Vec<&'static str>), ConfigError> {
    let obj = settings
        .as_object_mut()
        .ok_or_else(|| invalid("settings root is not a JSON object"))?;

    let hooks = obj
        .entry("hooks")
        .or_insert_with(|| Value::Object(serde_json::Map::new()));
    let hooks = hooks
        .as_object_mut()
        .ok_or_else(|| invalid("\"hooks\" is not a JSON object"))?;

    let mut added = Vec::new();
    let mut already_present = Vec::new();

    for spec in HOOK_EVENTS {
        let groups = hooks
            .entry(spec.event)
            .or_insert_with(|| Value::Array(Vec::new()));
        let groups = groups
            .as_array_mut()
            .ok_or_else(|| invalid(format!("\"hooks\".\"{}\" is not a JSON array", spec.event)))?;

        if groups.iter().any(group_has_gurgeh_entry) {
            already_present.push(spec.event);
            continue;
        }

        let entry = json!({
            "type": "command",
            "command": format!("{GURGEH_COMMAND_PREFIX} {}", spec.kebab),
            "timeout": HOOK_TIMEOUT_SECS,
        });
        let group = if spec.matcher {
            json!({ "matcher": "", "hooks": [entry] })
        } else {
            json!({ "hooks": [entry] })
        };
        groups.push(group);
        added.push(spec.event);
    }

    Ok((added, already_present))
}

/// Remove every hook entry whose command starts with
/// [`GURGEH_COMMAND_PREFIX`], from EVERY event key (not just the six —
/// leftovers from older versions must not survive). Groups, event arrays,
/// and the `"hooks"` key itself are dropped when the removal empties them;
/// structures gurgeh didn't touch are preserved verbatim. Returns the number
/// of entries removed.
// before - entries.len() is bounded by the same vec — removal counters
// cannot underflow.
#[allow(
    clippy::arithmetic_side_effects,
    reason = "removal counters bounded by the same vec"
)]
pub fn remove_gurgeh_hooks(settings: &mut Value) -> usize {
    let Some(hooks) = settings.get_mut("hooks").and_then(Value::as_object_mut) else {
        return 0;
    };

    let mut removed = 0usize;
    let mut emptied_events = Vec::new();

    for (event, groups_val) in hooks.iter_mut() {
        let Some(groups) = groups_val.as_array_mut() else {
            continue;
        };
        let mut removed_here = 0usize;
        for group in groups.iter_mut() {
            let Some(entries) = group.get_mut("hooks").and_then(Value::as_array_mut) else {
                continue;
            };
            let before = entries.len();
            entries.retain(|e| !is_gurgeh_entry(e));
            removed_here += before - entries.len();
        }
        if removed_here > 0 {
            // Only clean up emptiness OUR removal caused.
            groups.retain(|g| {
                g.get("hooks")
                    .and_then(Value::as_array)
                    .is_none_or(|entries| !entries.is_empty())
            });
            if groups.is_empty() {
                emptied_events.push(event.clone());
            }
        }
        removed += removed_here;
    }

    for event in &emptied_events {
        hooks.remove(event);
    }
    if removed > 0 && hooks.is_empty() {
        if let Some(obj) = settings.as_object_mut() {
            obj.remove("hooks");
        }
    }

    removed
}

/// Per-event wiring: is a gurgeh entry present under each of the six events?
pub fn gurgeh_hook_status(settings: &Value) -> Vec<EventStatus> {
    let hooks = settings.get("hooks");
    HOOK_EVENTS
        .iter()
        .map(|spec| {
            let installed = hooks
                .and_then(|h| h.get(spec.event))
                .and_then(Value::as_array)
                .is_some_and(|groups| groups.iter().any(group_has_gurgeh_entry));
            EventStatus {
                event: spec.event,
                installed,
            }
        })
        .collect()
}

fn group_has_gurgeh_entry(group: &Value) -> bool {
    group
        .get("hooks")
        .and_then(Value::as_array)
        .is_some_and(|entries| entries.iter().any(is_gurgeh_entry))
}

fn is_gurgeh_entry(entry: &Value) -> bool {
    entry
        .get("command")
        .and_then(Value::as_str)
        .is_some_and(|cmd| cmd.starts_with(GURGEH_COMMAND_PREFIX))
}

fn invalid(reason: impl Into<String>) -> ConfigError {
    // Path filled in by the file-level callers; pure fns report reason only.
    ConfigError::InvalidSettings {
        path: PathBuf::new(),
        reason: reason.into(),
    }
}

// ─── File-level operations ──────────────────────────────────

/// Install the six gurgeh hooks into `scope`'s settings under `cwd`.
/// Errors when `.claude/` is missing unless `create`. A missing
/// `settings.json` inside an existing `.claude/` is created.
pub fn install(cwd: &Path, scope: Scope, create: bool) -> Result<InstallReport, ConfigError> {
    let claude_dir = scope.claude_dir(cwd);
    let mut created_claude_dir = false;
    if !claude_dir.is_dir() {
        if !create {
            return Err(ConfigError::MissingClaudeDir { dir: claude_dir });
        }
        std::fs::create_dir_all(&claude_dir)?;
        created_claude_dir = true;
    }

    let path = scope.settings_path(cwd);
    let mut settings = load_settings(&path)?;
    let (added, already_present) =
        merge_gurgeh_hooks(&mut settings).map_err(|e| with_path(e, &path))?;
    save_settings(&path, &settings)?;

    Ok(InstallReport {
        settings_path: path,
        created_claude_dir,
        added,
        already_present,
    })
}

/// Remove all gurgeh hook entries from `scope`'s settings under `cwd`.
/// A missing settings file means there is nothing to remove — not an error.
pub fn uninstall(cwd: &Path, scope: Scope) -> Result<UninstallReport, ConfigError> {
    let path = scope.settings_path(cwd);
    if !path.exists() {
        return Ok(UninstallReport {
            settings_path: path,
            removed: 0,
        });
    }
    let mut settings = load_settings(&path)?;
    let removed = remove_gurgeh_hooks(&mut settings);
    if removed > 0 {
        save_settings(&path, &settings)?;
    }
    Ok(UninstallReport {
        settings_path: path,
        removed,
    })
}

/// Report per-event wiring for `scope`'s settings under `cwd`. A missing
/// settings file reports every event as not installed.
pub fn status(cwd: &Path, scope: Scope) -> Result<StatusReport, ConfigError> {
    let path = scope.settings_path(cwd);
    let settings_exists = path.exists();
    let settings = if settings_exists {
        load_settings(&path)?
    } else {
        json!({})
    };
    Ok(StatusReport {
        settings_path: path,
        settings_exists,
        events: gurgeh_hook_status(&settings),
    })
}

fn load_settings(path: &Path) -> Result<Value, ConfigError> {
    if !path.exists() {
        return Ok(json!({}));
    }
    let raw = std::fs::read_to_string(path)?;
    serde_json::from_str(&raw).map_err(|e| ConfigError::InvalidSettings {
        path: path.to_path_buf(),
        reason: format!("not valid JSON: {e}"),
    })
}

fn save_settings(path: &Path, settings: &Value) -> Result<(), ConfigError> {
    let mut pretty =
        serde_json::to_string_pretty(settings).map_err(|e| ConfigError::InvalidSettings {
            path: path.to_path_buf(),
            reason: format!("could not serialize: {e}"),
        })?;
    pretty.push('\n');
    // Atomic write (repo convention, specs/session-storage.md): write .tmp in
    // the same directory then rename, so a crash mid-write can never leave
    // `.claude/settings.json` truncated/corrupt (audit §4.2 item 5). A
    // symlinked settings path is resolved first so the rename lands on the
    // real file and the symlink itself is not replaced.
    let target = match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => {
            std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
        }
        _ => path.to_path_buf(),
    };
    let tmp = target.with_extension("json.tmp");
    // `.claude/settings.json` may be deliberately restricted (`chmod 600` is
    // reasonable — settings can carry an `env` block with secrets). The tmp
    // sibling is created with the target's mode BEFORE any content reaches
    // it, so the secrets it holds are never readable more widely than the
    // file they are replacing — not even for an instant, and not if the
    // process dies before the rename.
    if let Err(e) = write_tmp_matching_target_mode(&tmp, &target, pretty.as_bytes()) {
        // Best-effort tmp cleanup — a leftover temp file is harmless and
        // must not mask the write error being returned.
        best_effort_remove(&tmp);
        return Err(e.into());
    }
    if let Err(e) = std::fs::rename(&tmp, &target) {
        best_effort_remove(&tmp);
        return Err(e.into());
    }
    Ok(())
}

/// Best-effort delete: tmp-file cleanup must never mask the operation that
/// failed (a leftover temp file is harmless).
fn best_effort_remove(path: &std::path::Path) {
    match std::fs::remove_file(path) {
        Ok(()) | Err(_) => {}
    }
}

/// Write `content` to `tmp`, created up front with `target`'s permissions
/// when `target` already exists (default creation otherwise).
#[cfg(unix)]
fn write_tmp_matching_target_mode(
    tmp: &Path,
    target: &Path,
    content: &[u8],
) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let target_mode = std::fs::metadata(target)
        .ok()
        .map(|m| m.permissions().mode());

    // A stale tmp left by an earlier crash keeps its own (possibly wider)
    // mode, because open(2) only applies `mode` when it creates the file.
    best_effort_remove(tmp);

    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    if let Some(mode) = target_mode {
        opts.mode(mode);
    }
    let mut file = opts.open(tmp)?;
    file.write_all(content)?;
    file.sync_all()?;
    drop(file);

    // open(2)'s mode is masked by umask, which can only narrow it; restore
    // the target's exact bits now that nothing can widen the file's contents.
    if let Some(mode) = target_mode {
        std::fs::set_permissions(tmp, std::fs::Permissions::from_mode(mode))?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn write_tmp_matching_target_mode(
    tmp: &Path,
    target: &Path,
    content: &[u8],
) -> std::io::Result<()> {
    let target_perms = std::fs::metadata(target).ok().map(|m| m.permissions());
    std::fs::write(tmp, content)?;
    if let Some(perms) = target_perms {
        std::fs::set_permissions(tmp, perms)?;
    }
    Ok(())
}

fn with_path(err: ConfigError, path: &Path) -> ConfigError {
    match err {
        ConfigError::InvalidSettings { reason, .. } => ConfigError::InvalidSettings {
            path: path.to_path_buf(),
            reason,
        },
        other => other,
    }
}

#[cfg(test)]
#[allow(
    clippy::indexing_slicing,
    reason = "test fixtures with known shapes — positional/counter assertion idiom (same shape as the tests/*.rs per-file allows, report §4.1 item 4)"
)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    /// This repo's real `.claude/settings.json` shape: permissions block +
    /// the jj hooks (on-stop.sh under Stop, on-test-pass.sh under
    /// `PostToolUse` with a Bash matcher).
    const FIXTURE: &str = r#"{
      "permissions": {
        "allow": ["Bash(jj:*)", "Bash(cargo:*)", "Read(*)", "Write(*)"]
      },
      "hooks": {
        "Stop": [
          {
            "matcher": "",
            "hooks": [
              { "type": "command", "command": "./.claude/hooks/on-stop.sh" }
            ]
          }
        ],
        "PostToolUse": [
          {
            "matcher": "Bash",
            "hooks": [
              { "type": "command", "command": "./.claude/hooks/on-test-pass.sh" }
            ]
          }
        ]
      }
    }"#;

    fn fixture() -> Value {
        serde_json::from_str(FIXTURE).unwrap()
    }

    fn gurgeh_entries_under<'a>(settings: &'a Value, event: &str) -> Vec<&'a Value> {
        settings["hooks"][event]
            .as_array()
            .map(|groups| {
                groups
                    .iter()
                    .filter_map(|g| g["hooks"].as_array())
                    .flatten()
                    .filter(|e| {
                        e["command"]
                            .as_str()
                            .is_some_and(|c| c.starts_with(GURGEH_COMMAND_PREFIX))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    // ── merge: coexistence with existing hooks ─────────────────────────

    #[test]
    fn install_merges_alongside_existing_jj_hooks() {
        let mut settings = fixture();

        let (added, already) = merge_gurgeh_hooks(&mut settings).unwrap();

        assert_eq!(added.len(), 6, "all six events added");
        assert!(already.is_empty());

        // Stop has BOTH the jj on-stop.sh entry and the gurgeh entry.
        let stop_groups = settings["hooks"]["Stop"].as_array().unwrap();
        assert_eq!(stop_groups.len(), 2);
        assert_eq!(
            stop_groups[0]["hooks"][0]["command"], "./.claude/hooks/on-stop.sh",
            "existing jj hook survives, in place"
        );
        assert_eq!(
            gurgeh_entries_under(&settings, "Stop")[0]["command"],
            "gurgeh hook-handler stop"
        );

        // PostToolUse keeps the Bash-matcher jj group and gains an all-tools group.
        let ptu_groups = settings["hooks"]["PostToolUse"].as_array().unwrap();
        assert_eq!(ptu_groups.len(), 2);
        assert_eq!(ptu_groups[0]["matcher"], "Bash");
        assert_eq!(
            ptu_groups[0]["hooks"][0]["command"],
            "./.claude/hooks/on-test-pass.sh"
        );

        // Unknown top-level keys preserved semantically.
        assert_eq!(
            settings["permissions"],
            fixture()["permissions"],
            "permissions block untouched"
        );
    }

    #[test]
    fn install_writes_all_six_entries_with_correct_shape() {
        let mut settings = json!({});

        let (added, _) = merge_gurgeh_hooks(&mut settings).unwrap();

        assert_eq!(added.len(), 6);
        for spec in HOOK_EVENTS {
            let entries = gurgeh_entries_under(&settings, spec.event);
            assert_eq!(entries.len(), 1, "{} has one gurgeh entry", spec.event);
            let entry = entries[0];
            assert_eq!(entry["type"], "command");
            assert_eq!(
                entry["command"],
                format!("gurgeh hook-handler {}", spec.kebab)
            );
            assert_eq!(entry["timeout"], 30);

            // Matcher "" on the tool-scoped events, absent otherwise.
            let group = &settings["hooks"][spec.event][0];
            if spec.matcher {
                assert_eq!(group["matcher"], "", "{}: matcher is \"\"", spec.event);
            } else {
                assert!(
                    group.get("matcher").is_none(),
                    "{}: no matcher key",
                    spec.event
                );
            }
        }
    }

    #[test]
    fn install_twice_is_install_once() {
        let mut once = fixture();
        merge_gurgeh_hooks(&mut once).unwrap();

        let mut twice = fixture();
        merge_gurgeh_hooks(&mut twice).unwrap();
        let (added, already) = merge_gurgeh_hooks(&mut twice).unwrap();

        assert!(added.is_empty(), "second install adds nothing");
        assert_eq!(already.len(), 6, "second install reports all present");
        assert_eq!(twice, once, "idempotent: value identical to one install");
    }

    #[test]
    fn install_rejects_non_object_hooks_key_without_clobbering() {
        let mut settings = json!({ "hooks": "oops" });
        let err = merge_gurgeh_hooks(&mut settings).unwrap_err();
        assert!(matches!(err, ConfigError::InvalidSettings { .. }));
        assert_eq!(settings["hooks"], "oops", "bad value left untouched");
    }

    // ── uninstall ───────────────────────────────────────────────────────

    #[test]
    fn uninstall_removes_only_gurgeh_entries_jj_hooks_survive() {
        let mut settings = fixture();
        merge_gurgeh_hooks(&mut settings).unwrap();

        let removed = remove_gurgeh_hooks(&mut settings);

        assert_eq!(removed, 6);
        assert_eq!(
            settings,
            fixture(),
            "uninstall after install restores the fixture exactly"
        );
    }

    #[test]
    fn uninstall_cleans_up_emptied_arrays_and_hooks_key() {
        let mut settings = json!({ "other": true });
        merge_gurgeh_hooks(&mut settings).unwrap();

        let removed = remove_gurgeh_hooks(&mut settings);

        assert_eq!(removed, 6);
        assert_eq!(
            settings,
            json!({ "other": true }),
            "no empty hooks skeleton left behind"
        );
    }

    #[test]
    fn uninstall_on_settings_without_gurgeh_hooks_is_noop() {
        let mut settings = fixture();
        let removed = remove_gurgeh_hooks(&mut settings);
        assert_eq!(removed, 0);
        assert_eq!(settings, fixture(), "untouched");
    }

    #[test]
    fn uninstall_preserves_preexisting_empty_structures_it_did_not_empty() {
        // A user's own empty event array must not be "cleaned up" by us.
        let mut settings = json!({ "hooks": { "Notification": [] } });
        let removed = remove_gurgeh_hooks(&mut settings);
        assert_eq!(removed, 0);
        assert_eq!(settings, json!({ "hooks": { "Notification": [] } }));
    }

    // ── status ─────────────────────────────────────────────────────────

    #[test]
    fn status_reports_per_event_wiring_absent_partial_installed() {
        // Absent: nothing installed.
        let all_absent = gurgeh_hook_status(&fixture());
        assert_eq!(all_absent.len(), 6);
        assert!(
            all_absent.iter().all(|s| !s.installed),
            "jj hooks alone are not gurgeh wiring"
        );

        // Partial: only Stop wired.
        let partial_settings = json!({
            "hooks": { "Stop": [ { "hooks": [
                { "type": "command", "command": "gurgeh hook-handler stop", "timeout": 30 }
            ] } ] }
        });
        let partial = gurgeh_hook_status(&partial_settings);
        for s in &partial {
            assert_eq!(
                s.installed,
                s.event == "Stop",
                "{}: only Stop is wired",
                s.event
            );
        }

        // Installed: all six wired.
        let mut full = fixture();
        merge_gurgeh_hooks(&mut full).unwrap();
        assert!(gurgeh_hook_status(&full).iter().all(|s| s.installed));
    }

    // ── file-level: .claude dir handling ───────────────────────────────

    #[test]
    fn install_errors_without_claude_dir_with_problem_cause_fix() {
        let tmp = TempDir::new().unwrap();

        let err = install(tmp.path(), Scope::Project, false).unwrap_err();

        let msg = err.to_string();
        assert!(matches!(err, ConfigError::MissingClaudeDir { .. }));
        assert!(msg.contains(".claude"), "problem names the missing dir");
        assert!(msg.contains("Cause:"), "message has a cause: {msg}");
        assert!(msg.contains("Fix:"), "message has a fix: {msg}");
        assert!(msg.contains("--create"), "fix names the flag: {msg}");
        assert!(
            !tmp.path().join(".claude").exists(),
            "nothing created without --create"
        );
    }

    #[test]
    fn install_create_flag_creates_dir_and_settings() {
        let tmp = TempDir::new().unwrap();

        let report = install(tmp.path(), Scope::Project, true).unwrap();

        assert!(report.created_claude_dir);
        assert_eq!(report.added.len(), 6);
        let path = tmp.path().join(".claude").join("settings.json");
        assert_eq!(report.settings_path, path);
        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(gurgeh_hook_status(&written).iter().all(|s| s.installed));
    }

    #[test]
    fn install_into_existing_claude_dir_missing_settings_creates_file() {
        let tmp = TempDir::new().unwrap();
        std::fs::create_dir(tmp.path().join(".claude")).unwrap();

        let report = install(tmp.path(), Scope::Project, false).unwrap();

        assert!(!report.created_claude_dir);
        assert_eq!(report.added.len(), 6);
        assert!(tmp.path().join(".claude/settings.json").exists());
    }

    #[test]
    fn install_roundtrips_existing_settings_semantically() {
        let tmp = TempDir::new().unwrap();
        std::fs::create_dir(tmp.path().join(".claude")).unwrap();
        std::fs::write(tmp.path().join(".claude/settings.json"), FIXTURE).unwrap();

        install(tmp.path(), Scope::Project, false).unwrap();

        let written: Value = serde_json::from_str(
            &std::fs::read_to_string(tmp.path().join(".claude/settings.json")).unwrap(),
        )
        .unwrap();
        let mut expected = fixture();
        merge_gurgeh_hooks(&mut expected).unwrap();
        assert_eq!(written, expected, "unknown keys preserved semantically");
    }

    #[test]
    fn install_refuses_invalid_settings_json_and_preserves_file() {
        let tmp = TempDir::new().unwrap();
        std::fs::create_dir(tmp.path().join(".claude")).unwrap();
        let path = tmp.path().join(".claude/settings.json");
        std::fs::write(&path, "not json {").unwrap();

        let err = install(tmp.path(), Scope::Project, false).unwrap_err();

        assert!(matches!(err, ConfigError::InvalidSettings { .. }));
        let msg = err.to_string();
        assert!(msg.contains("Cause:") && msg.contains("Fix:"), "{msg}");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "not json {",
            "broken file never overwritten"
        );
    }

    #[test]
    fn file_uninstall_restores_fixture_and_missing_file_is_noop() {
        let tmp = TempDir::new().unwrap();
        std::fs::create_dir(tmp.path().join(".claude")).unwrap();
        let path = tmp.path().join(".claude/settings.json");
        std::fs::write(&path, FIXTURE).unwrap();
        install(tmp.path(), Scope::Project, false).unwrap();

        let report = uninstall(tmp.path(), Scope::Project).unwrap();

        assert_eq!(report.removed, 6);
        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(written, fixture());

        // Missing settings file → nothing to remove, no error.
        let empty = TempDir::new().unwrap();
        let report = uninstall(empty.path(), Scope::Project).unwrap();
        assert_eq!(report.removed, 0);
    }

    #[cfg(unix)]
    #[test]
    fn file_install_preserves_restricted_settings_permissions() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = TempDir::new().unwrap();
        std::fs::create_dir(tmp.path().join(".claude")).unwrap();
        let path = tmp.path().join(".claude/settings.json");
        std::fs::write(&path, FIXTURE).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();

        install(tmp.path(), Scope::Project, false).unwrap();

        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "install must not widen settings.json mode");

        uninstall(tmp.path(), Scope::Project).unwrap();

        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "uninstall must not widen settings.json mode");
        assert!(
            !tmp.path().join(".claude/settings.json.tmp").exists(),
            "no stray tmp file left behind"
        );
    }

    /// A dotfiles-managed settings.json (`settings.json` → real file) must
    /// keep receiving writes through the symlink: the symlink survives, the
    /// resolved target holds the new content, and its mode is preserved.
    #[cfg(unix)]
    #[test]
    fn file_install_writes_through_symlinked_settings() {
        use std::os::unix::fs::{symlink, PermissionsExt};

        let tmp = TempDir::new().unwrap();
        let dotfiles = tmp.path().join("dotfiles/claude");
        std::fs::create_dir_all(&dotfiles).unwrap();
        let target = dotfiles.join("settings.json");
        std::fs::write(&target, FIXTURE).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();

        std::fs::create_dir(tmp.path().join(".claude")).unwrap();
        let link = tmp.path().join(".claude/settings.json");
        symlink(&target, &link).unwrap();

        install(tmp.path(), Scope::Project, false).unwrap();

        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink(),
            "install must not replace the symlink with a regular file"
        );
        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(&target).unwrap()).unwrap();
        assert!(
            gurgeh_hook_status(&written).iter().all(|s| s.installed),
            "resolved target received the write"
        );
        let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(
            mode, 0o600,
            "target mode preserved through the symlink write"
        );
        assert!(
            !dotfiles.join("settings.json.tmp").exists(),
            "no stray tmp next to the resolved target"
        );
    }

    /// The tmp sibling holds the full settings content — including any `env`
    /// block with secrets — so it must carry the target's mode from the
    /// moment it exists, not only after the content has been written.
    #[cfg(unix)]
    #[test]
    fn file_tmp_settings_never_wider_than_the_file_it_replaces() {
        use std::os::unix::fs::PermissionsExt;

        let tmp_dir = TempDir::new().unwrap();
        let target = tmp_dir.path().join("settings.json");
        std::fs::write(&target, FIXTURE).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        let tmp = tmp_dir.path().join("settings.json.tmp");

        write_tmp_matching_target_mode(&tmp, &target, b"{\"env\":{\"KEY\":\"secret\"}}").unwrap();

        let mode = std::fs::metadata(&tmp).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "tmp must not be readable more widely");
        assert_eq!(
            std::fs::read_to_string(&tmp).unwrap(),
            "{\"env\":{\"KEY\":\"secret\"}}"
        );
    }

    /// A tmp left behind by an earlier crash keeps its own mode, because
    /// `open(2)` only applies the requested mode when it creates the file.
    #[cfg(unix)]
    #[test]
    fn file_stale_world_readable_tmp_is_not_reused() {
        use std::os::unix::fs::PermissionsExt;

        let tmp_dir = TempDir::new().unwrap();
        let target = tmp_dir.path().join("settings.json");
        std::fs::write(&target, FIXTURE).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
        let tmp = tmp_dir.path().join("settings.json.tmp");
        std::fs::write(&tmp, "stale").unwrap();
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o666)).unwrap();

        write_tmp_matching_target_mode(&tmp, &target, b"fresh").unwrap();

        let mode = std::fs::metadata(&tmp).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "a stale broad tmp must not survive as-is");
        assert_eq!(std::fs::read_to_string(&tmp).unwrap(), "fresh");
    }

    /// A fresh install has no target to copy a mode from; creation must fall
    /// back to the process default rather than failing.
    #[test]
    fn file_tmp_write_works_when_target_does_not_exist_yet() {
        let tmp_dir = TempDir::new().unwrap();
        let target = tmp_dir.path().join("settings.json");
        let tmp = tmp_dir.path().join("settings.json.tmp");

        write_tmp_matching_target_mode(&tmp, &target, b"{}").unwrap();

        assert_eq!(std::fs::read_to_string(&tmp).unwrap(), "{}");
    }

    #[test]
    fn file_status_reports_absent_when_no_settings() {
        let tmp = TempDir::new().unwrap();

        let report = status(tmp.path(), Scope::Project).unwrap();

        assert!(!report.settings_exists);
        assert_eq!(report.events.len(), 6);
        assert!(report.events.iter().all(|s| !s.installed));
    }
}
