# Hooks Capture Spike + CI Canary — Implementation Plan

> **For Claude:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task. The validated design is `docs/plans/2026-07-02-hooks-capture-spike-design.md` — read it FIRST; it is the authority on semantics. TDD throughout (superpowers:test-driven-development): every behavior gets a failing test before implementation.

**Goal:** Claude Code hooks feed gurgeh an event spool with real exit codes; Stop triggers single-session ingest; a weekly CI canary runs a live headless Claude Code session and asserts the whole capture path against the latest release.

**Architecture:** See design doc. New: `hooks.rs` + `hooks_config.rs` in gurgeh-cli, `hook_events.rs` (spool read/merge) in gurgeh-reader, `exit_code_source` in gurgeh-schema, `canary.yml` workflow. Spool at `~/.gurgeh/events/<uuidv5-session-id>.jsonl`.

**Tech stack:** existing workspace deps only (serde_json, chrono, uuid, tempfile for tests). No new crates expected; if one seems needed, justify in the commit message.

**Ground rules:**
- jj repo: commit each task with `jj describe -m "..."` then `jj new`. Conventional commit types.
- `cargo test --workspace` green + `cargo clippy --workspace --all-targets -- -D warnings` + `cargo fmt --check` clean before every commit (CI enforces all three).
- Hook-handler paths must NEVER exit nonzero or print to stdout (stdout is interpreted by Claude Code; diagnostics → errors.log only).
- Do not push until the plan says push.

---

### Task 1: Schema — `ExitCodeSource` + tool-call failure marker

**Files:**
- Modify: `crates/gurgeh-schema/src/lib.rs` (`CommandExecution` ~line 363, `ToolCall` ~line 297)

**Step 1: Failing tests** — in gurgeh-schema tests: (a) `CommandExecution` with `exit_code_source: Some(ExitCodeSource::Observed)` serde round-trips; (b) deserializing pre-existing JSON *without* the new fields succeeds with `None` (backward compat — this is the critical one; existing stores must load); (c) same pair for `ToolCall.failed: Option<bool>`.

**Step 2: Implement** — `#[derive(Serialize, Deserialize, ...)] pub enum ExitCodeSource { Inferred, Observed }`; add `#[serde(default, skip_serializing_if = "Option::is_none")] pub exit_code_source: Option<ExitCodeSource>` to `CommandExecution` and `pub failed: Option<bool>` to `ToolCall`. Fix all struct-literal construction sites the compiler flags (mechanical: `exit_code_source: None`, `failed: None`).

**Step 3:** Full workspace test run green (339+ tests — existing construction sites in reader/cli tests will need the new fields). Commit: `feat(schema): ExitCodeSource (observed-vs-inferred) on CommandExecution; failed marker on ToolCall`.

---

### Task 2: Spool writer (gurgeh-cli `hooks.rs`)

**Files:**
- Create: `crates/gurgeh-cli/src/hooks.rs`
- Modify: `crates/gurgeh-cli/src/main.rs` (mod declaration)

**Public surface:**
```rust
pub struct SpoolWriter { events_dir: PathBuf }  // ~/.gurgeh/events, injectable for tests
pub fn append_event(&self, hook_event: &str, raw_payload: &str) -> Result<PathBuf, HookError>
```

**Behavior (test-first, one failing test per bullet):**
- Parses just enough of `raw_payload` to get `session_id` and `cwd`; computes the store's UUIDv5 session id (reuse the existing derivation from gurgeh-schema — same `session:{project}:{id}` input; project derived from `cwd` the way ingest does it) → appends to `<uuid>.jsonl`.
- Envelope: `{"received_at": <RFC3339 now>, "hook_event": <event>, "payload": <verbatim parsed Value>}` — one line, `\n`-terminated, single `write_all` on an `O_APPEND` handle.
- Missing/unparseable `session_id` → `_orphan.jsonl`, same envelope, still Ok.
- Truncation: if `payload.tool_output.stdout` (or `.stderr`) is a string > 64 * 1024 bytes, truncate on a char boundary and set sibling `"stdout_truncated": true` inside `tool_output`. Test with a 100KB string.
- Creates `events_dir` on demand. Two writers appending concurrently to the same file produce N intact lines (test: spawn threads, then parse every line).

Commit: `feat(cli): hook event spool writer — atomic append, orphan file, 64KB output truncation`.

---

### Task 3: `hook-handler` subcommand (observational contract)

**Files:**
- Modify: `crates/gurgeh-cli/src/main.rs` (Commands enum + dispatch), `crates/gurgeh-cli/src/hooks.rs`

**Step 1: Failing tests** — `run_hook_handler(event, stdin_reader, spool) -> i32` (exit code): (a) valid payload → spooled, returns 0; (b) garbage stdin → returns 0, line in errors.log, nothing on stdout; (c) io error (unwritable dir) → returns 0, errors.log best-effort. The function NEVER returns nonzero — encode that as the test.

**Step 2: Implement** — `Commands::HookHandler { event: String }` (hidden from help: `#[command(hide = true)]`). Reads stdin to EOF (cap at 10MB — beyond that, log + drop), calls `append_event`, maps every error to a line in `~/.gurgeh/events/errors.log` (`<RFC3339> <event> <error>`), `std::process::exit(0)` always. No stdout writes anywhere on these paths. `stop` is accepted but its ingest behavior arrives in Task 6 — for now stop just spools.

**Step 3:** Manual check: `echo '{"session_id":"abc","cwd":"'$PWD'","hook_event_name":"PostToolUse"}' | cargo run -p gurgeh -- hook-handler post-tool-use; echo $?` → `0`, spool file exists. Commit: `feat(cli): gurgeh hook-handler — observational, always exit 0, errors to spool log`.

---

### Task 4: `gurgeh hooks install|uninstall|status`

**Files:**
- Create: `crates/gurgeh-cli/src/hooks_config.rs`
- Modify: `crates/gurgeh-cli/src/main.rs` (Commands::Hooks with subcommands)

**The six entries installed** (design §Components): events `SessionStart`, `UserPromptSubmit`, `PostToolUse`, `PostToolUseFailure`, `Stop`, `SessionEnd`; each hook object `{"type":"command","command":"gurgeh hook-handler <kebab-event>","timeout":30}`; `PostToolUse`/`PostToolUseFailure` use matcher `""`/absent (all tools) per the design.

**Test-first against fixtures** (fixture = this repo's real `.claude/settings.json` shape with the jj hooks):
- install into settings that already have `Stop`→on-stop.sh: result has BOTH entries under Stop; unknown top-level keys preserved byte-for-byte semantically (compare `serde_json::Value` equality, not strings).
- install twice = install once (idempotent).
- uninstall removes only entries whose command starts with `gurgeh hook-handler`; jj hooks survive; empty arrays cleaned up.
- no `.claude/` dir → error with the problem+cause+fix message shape; `--create` creates it.
- `status` on installed/partial/absent states reports per-event wiring.
- Scope is a function parameter (`Scope::Project` only wired to CLI). Settings path: `.claude/settings.json` under cwd.

Commit: `feat(cli): gurgeh hooks install/uninstall/status — merge-preserving project-scope settings editing`.

---

### Task 5: Spool reader + merge into Session (gurgeh-reader)

**Files:**
- Create: `crates/gurgeh-reader/src/hook_events.rs`
- Modify: `crates/gurgeh-reader/src/lib.rs` (export), `crates/gurgeh-reader/src/jsonl.rs` only if a helper needs visibility

**Public surface:**
```rust
pub struct HookEvent { pub received_at: DateTime<Utc>, pub hook_event: String, pub payload: serde_json::Value }
pub fn read_spool(path: &Path) -> Vec<HookEvent>          // skips corrupt lines, counts them
pub struct MergeReport { pub matched: usize, pub unmatched: usize, pub corrupt_lines: usize }
pub fn merge_hook_events(session: &mut Session, events: &[HookEvent]) -> MergeReport
```

**Merge behavior (test-first, design §Merge semantics is the authority):**
- Correlation pass 1: if payload has a tool-use id field (accept `tool_use_id` and `toolUseId`; the empirical spike in Task 7 confirms which — write the code to accept both), match to the transcript's tool-call pairing.
- Pass 2 fallback: `(tool_name, tool_input.command, occurrence-order)` for Bash → `CommandExecution` in order.
- On match (PostToolUse, Bash): `exit_code = tool_output.exit_code` (i64→i32), `exit_code_source = Observed`; fill `stderr`/`duration_ms` when present and currently None. Observed OVERWRITES inferred exit_code even when they disagree (test the disagreement case explicitly: inferred Some(0) + observed 1 → 1/Observed).
- `PostToolUseFailure` → matching `ToolCall.failed = Some(true)`.
- `session.source_meta["hook_events_summary"]` = `{counts per hook_event, spool_path, matched, unmatched}`.
- Unmatched events only counted, never dropped or erroring.
- `derive_session_outcome` needs NO change — add one test proving a session whose last test command has observed exit 1 derives TestFailure even when stdout text looks like success (the exact failure mode the correctness gate fixed, now solved with authority).

Commit: `feat(reader): merge hook-event spool into sessions — observed exit codes beat inferred, failure marking, merge report`.

---

### Task 6: Single-session ingest + Stop handler completes

**Files:**
- Modify: `crates/gurgeh-cli/src/ingest.rs` (add `ingest_session_file`), `crates/gurgeh-cli/src/hooks.rs` (stop path)

**Step 1 (test-first):** `ingest_session_file(transcript_path, store) -> Result<IngestOutcome>`: parses ONE transcript → `merge_jj_into_sessions` (existing) → `read_spool` + `merge_hook_events` → regroup that session's runs/prompts against already-stored sibling sessions of the same project (reuse the existing grouping fns; load siblings from store) → save via the review-preserving save paths. Tests: (a) fresh session stored; (b) re-ingest after approval preserves review state (mirror the correctness-gate property test); (c) session with spool gets observed exit codes; (d) session without spool ingests exactly as before.

**Step 2:** Wire `hook-handler stop`: spool the payload → `stop_hook_active == true` → exit 0 → else `ingest_session_file(transcript_path from payload)`; any error → errors.log, exit 0. Test the `stop_hook_active` short-circuit.

**Step 3:** Workspace green; commit: `feat(cli): Stop hook triggers single-session ingest — spool-merged, review-preserving, stop_hook_active honored`.

---

### Task 7: Empirical spike on this machine (the actual "spike" deliverable)

No production code — evidence gathering. **Do not install hooks into this repo's committed `.claude/settings.json`** (it's shared config; the test target is a scratch project).

**Steps:**
1. `cargo install --path crates/gurgeh-cli` (so `gurgeh` on PATH is current).
2. Scratch dir with `git init` + a trivial file; `gurgeh hooks install --create`.
3. Run a real headless session: `claude -p "Run 'echo hello && exit 0', then run 'false', then create a file named canary.txt containing 'hi'" --allowedTools "Bash,Write"` (adjust flag syntax to what the installed claude accepts; `claude --help` first).
4. Inspect the spool: which events arrived; **does the PostToolUse payload contain a tool-use id, and under what field name?**; are `tool_output.exit_code/stdout/stderr` present as documented; payload sizes.
5. Run `gurgeh ingest` (or confirm the Stop hook already ingested); verify in `gurgeh show`/store JSON: observed exit codes incl. the `false` → 1, `exit_code_source: Observed`.
6. Measure overhead: time 20 `hook-handler` invocations with a representative payload (`hyperfine` if available, else a shell loop with `time`); state mean ms.
7. **Write the findings as an addendum section in `docs/plans/2026-07-02-hooks-capture-spike-design.md`** (the design doc reserves this), including the tool_use_id answer and any payload-shape corrections; if the field name differs from what Task 5 accepts, fix Task 5's parser now with a test.

Commit: `docs(spike): empirical hooks findings — tool_use_id answer, payload shapes, capture overhead` (+ any parser fix).

---

### Task 8: Canary workflow

**Files:**
- Create: `.github/workflows/canary.yml`
- Create: `scripts/canary.sh` (the assertion script — keep logic in the script so it's locally runnable)

**canary.yml:** `on: schedule: [{cron: "0 6 * * 1"}]` + `workflow_dispatch`; single ubuntu-latest job; steps: checkout → rust toolchain → build gurgeh (`cargo build -p gurgeh --release`) → install latest Claude Code (official installer per current docs; `claude --version` logged) → run `scripts/canary.sh` with `ANTHROPIC_API_KEY: ${{ secrets.ANTHROPIC_API_KEY }}` → `actions/upload-artifact` with `if: failure()` uploading the scratch transcript + spool + errors.log.

**scripts/canary.sh** (set -euo pipefail; every assertion prints what it checked):
1. Scratch project; `gurgeh hooks install --create` (gurgeh from `target/release`, absolute path in settings — PATH inside hook execution isn't guaranteed).
2. Headless session as in Task 7 (same prompt, incl. deliberate `false`).
3. Assert in order (each failure = distinct exit code + message): transcript file exists under `~/.claude/projects/` → `gurgeh ingest` succeeds → ≥1 prompt extracted (`gurgeh list` or store JSON via jq) → spool file exists and contains ≥1 PostToolUse line → merged store JSON shows an observed exit code and one nonzero → outcome != Success given the failing command... **careful:** the session's LAST command may succeed, making Success legitimate — assert instead that the specific `false` command records `exit_code: 1, exit_code_source: Observed`.
4. Log `claude --version` prominently so a red run names the release.

**Local dry-run before committing:** run `scripts/canary.sh` on this machine (macOS paths differ from CI only in the installer step — guard with `uname`). Commit: `ci(canary): weekly live headless Claude Code session asserts transcript format + hooks capture end-to-end`.

---

### Task 9: Push, run canary in CI, fix forward

1. `jj bookmark set main -r @-` && `jj git push --bookmark main`; watch the regular CI run green (`gh run watch --exit-status`, poll style).
2. `gh workflow run canary.yml --repo swissgrammie/gurgeh` then watch it. Expected first-run failures to anticipate: Claude Code installer path/flags on ubuntu, headless auth (`ANTHROPIC_API_KEY` env is honored by `claude -p` — if the run reports auth failure, check the current docs for the env var it expects), hook execution PATH. Fix forward, re-push, re-run until green.
3. If the canary cannot be made green because headless CI auth is genuinely unsupported, STOP and report — do not water the canary down to fixture-parsing silently.

---

### Task 10: Docs + wrap-up

1. `docs/STARTUP.md`: add a short "Step N — Turn on live capture (recommended)" section: `gurgeh hooks install`, what it does, how to verify (`gurgeh hooks status`), uninstall.
2. `docs/BUSINESS_PLAN.md` §9 Phase 0: mark the capture-spike line item shipped with date, same style as the correctness-gate entry (one-line edit, don't rewrite the section).
3. `specs/capture-hooks.md`: add a header note "Superseded by docs/plans/2026-07-02-hooks-capture-spike-design.md (implemented)".
4. Final sweep: workspace tests green; clippy/fmt clean; CI green on main; canary green; `jj st` clean; everything described + pushed.
5. Report honestly: spike exit criteria from the design doc, each with its evidence; what's deferred (subagent/compaction events, `--user` scope, full event subsystem = Phase 1).
