# Hooks Capture Spike + CI Canary — Design

**Status:** Validated with founder 2026-07-02 (brainstorming session; all five decisions below chosen explicitly).
**Supersedes:** `specs/capture-hooks.md` (the Stop-trigger idea survives; the rest predates the prompt-centric model and the PostToolUse exit-code discovery).
**Business plan anchor:** BUSINESS_PLAN.md §9 Phase 0 — "Capture spike (hooks reduce, not kill, the dependency)" + CI canary. The JSONL scrape dependency is rated existential; this is the top eng priority.

## Research facts this design rests on

- `PostToolUse` for Bash carries the **real exit code**: `tool_output: {exit_code, stdout, stderr}` (confirmed from code.claude.com/docs/en/hooks.md). This replaces text-inference as the authoritative outcome source.
- Hooks can be purely observational: exit 0, no JSON output → zero session impact.
- Every hook payload carries `session_id`, `transcript_path`, `cwd`.
- `PostToolUseFailure` exists as a distinct event; the transcript represents tool failures poorly.
- The transcript JSONL format has **no documented versioning and no stable read API** — the canary is the mitigation, not a nice-to-have.
- **Open question the spike answers empirically:** whether command-hook stdin payloads include a `tool_use_id` (the Agent SDK callback gets one; docs are silent for shell hooks).

## Decisions (founder-validated)

1. **Capture architecture: event spool.** `gurgeh hook-handler <event>` appends raw payloads, one JSONL line each, to `~/.gurgeh/events/<session_id>.jsonl`. Ingest merges spool with transcript. Raw-verbatim storage means payload surprises defer parsing but never lose data. This is the seed of the schema v3 observed-events substrate.
2. **Event breadth: substrate-minded.** `SessionStart`, `UserPromptSubmit`, `PostToolUse` (all tools, no matcher), `PostToolUseFailure`, `Stop`, `SessionEnd`. Observed Edit/Write events strengthen the unexplained-changes lane. Not captured in the spike: subagent, compaction, notification events (Phase 1).
3. **Stop behavior: synchronous single-session ingest.** Parse that session's transcript, merge spool, save — dashboard fresh the moment a turn ends. `stop_hook_active=true` → instant exit 0. All failures logged and swallowed; the handler always exits 0.
4. **Installation: `gurgeh hooks install|uninstall|status`, project scope.** Merges into `.claude/settings.json` preserving existing hooks; uninstall matches only the `gurgeh hook-handler` command prefix. Scope is a parameter internally (`--user` is a Phase 1 one-liner) but unexposed. Refuses to run without `.claude/` unless `--create`.
5. **Canary: live headless session, weekly + manual.** Install latest Claude Code in CI, run a scripted `claude -p` session (forced Bash calls incl. one nonzero exit, one file edit), then assert transcript parses, spool populated, observed exit codes merge, outcome sane. `ANTHROPIC_API_KEY` repo secret (set 2026-07-02). Failure uploads transcript+spool artifacts and names the Claude Code version.

## Architecture

```
Claude Code session
  │  (hooks configured in .claude/settings.json by `gurgeh hooks install`)
  │
  ├─ SessionStart / UserPromptSubmit / PostToolUse(*) / PostToolUseFailure / SessionEnd
  │    └─ gurgeh hook-handler <event>
  │         └─ append {"received_at", "hook_event", "payload": <verbatim>}
  │            to ~/.gurgeh/events/<uuidv5-session-id>.jsonl
  │
  └─ Stop
       └─ gurgeh hook-handler stop
            ├─ append stop payload to spool
            ├─ stop_hook_active=true → exit 0
            └─ single-session ingest: parse transcript_path, merge spool,
               save session/runs/prompts → dashboard fresh
```

Principles:
- **Raw payloads, verbatim** — interpretation happens at ingest, never at capture.
- **Strictly observational** — every hook-handler path exits 0; errors go to `~/.gurgeh/events/errors.log`.
- **Transcript = conversation truth; spool = observed-execution truth.** Where they disagree, observed wins and the disagreement is recorded.

## Components

### `gurgeh hook-handler <event>` (gurgeh-cli, module `hooks.rs`)
- Read stdin to EOF; extract `session_id` (minimal parse); wrap `{"received_at": RFC3339, "hook_event": <event>, "payload": <verbatim JSON>}`.
- Session file keyed by the same UUIDv5 derivation the store uses (`session:{project}:{source_session_id}`) so spool and store keys align.
- Single `O_APPEND` write per line (atomic at these sizes on Unix); parallel hook processes cannot interleave.
- Missing `session_id` → line goes to `_orphan.jsonl`, never dropped.
- **Truncation at capture:** `tool_output.stdout`/`stderr` capped at 64KB each with `truncated: true` marker. Full text lives in the transcript; the spool's job is exit codes and timing. This is also the capture-time-redaction posture (don't spool megabytes of possibly-secret stdout).
- `stop` additionally: check `stop_hook_active`, then run single-session ingest. Always exit 0.

### `gurgeh hooks install|uninstall|status` (module `hooks_config.rs`)
- serde_json round-trip of `.claude/settings.json` preserving unknown fields.
- Install merges six event entries, each `{"type":"command","command":"gurgeh hook-handler <event>","timeout":30}`; existing hooks (e.g. the jj hooks) untouched; idempotent.
- Uninstall removes only entries whose command starts with `gurgeh hook-handler`.
- `status` reports which events are wired and whether the binary on PATH matches.
- No `.claude/` dir → error unless `--create`.

## Merge semantics (gurgeh-reader)

`merge_hook_events(session, spool_events)` runs after `parse_jsonl_file`:

Correlation, in confidence order:
1. `tool_use_id` if present in payloads (spike answers this).
2. Fallback: `(session_id, tool_name, command-text, occurrence-order)` — Nth spool event with command X ↔ Nth transcript call with command X.

Merged fields:
- `CommandExecution.exit_code` ← `tool_output.exit_code`; new field `exit_code_source: Inferred | Observed` (observed-vs-inferred attribution starts here). `derive_session_outcome` consumes corrected codes unchanged.
- `CommandExecution.stderr`, `duration_ms` when present.
- `PostToolUseFailure` → matching `ToolCall` marked failed.
- `Session.source_meta.hook_events_summary` = per-event counts + spool path (visibility without schema migration).
- Unmatched spool events: kept, counted, reported — never silently dropped.

### Single-session ingest (`ingest_session_file` in gurgeh-cli/src/ingest.rs)
Parse one transcript → merge jj changes (existing) → merge spool → regroup only that session's runs/prompts against already-stored siblings → save. Review-state preservation inherited from correctness-gate save paths.

## Canary (.github/workflows/canary.yml)

Weekly cron + `workflow_dispatch`; single ubuntu job; NOT part of PR CI.
1. Install latest Claude Code + build gurgeh from repo.
2. `gurgeh hooks install --create` in a scratch project.
3. Scripted headless session: `claude -p` with fixed prompt forcing ≥1 Bash call with nonzero exit + 1 file edit; `--allowedTools` pinned; key from secret.
4. Assertions in order: transcript exists+parses → ≥1 prompt with paired tool calls → spool non-empty with PostToolUse events (hooks fire headlessly) → merged session has observed exit codes incl. the nonzero one → outcome derivation sane.
5. On failure: upload transcript+spool artifacts; log Claude Code version.

The canary is both the format tripwire and the hooks integration test against reality.

## Testing (TDD)

Unit: spool append/truncation/orphan; settings merge/uninstall idempotence against fixture with existing jj hooks; correlation by id and by fallback; observed-beats-inferred precedence; `stop_hook_active` short-circuit; handler-never-nonzero.
Integration: synthetic transcript + synthetic spool → merged session snapshot.

## Known semantics decisions (flagged in adversarial review, accepted for the spike)

- **Approval extends to later turns of a still-growing session.** Prompt identity is UUIDv5 over the session-id *set*, and review state is preserved across re-ingest by id. Per-turn Stop ingest makes approve-mid-session-then-continue a normal workflow: an approval given after turn N silently covers turns N+1… of the same session (the prompt id doesn't change until the session *set* changes). This is inherited correctness-gate semantics, now amplified. Accepted for the spike; the Phase 1 event schema v3 (content-addressed records, observed-vs-inferred attribution) is where approval gets bound to *content*, not container — an approval over a content hash goes stale the moment new turns land. Do not bolt a fix onto prompt-id semantics before then.
- **Spool keying vs transcript keying:** the spool file is keyed by the hook payload's `cwd`, ingest by the transcript's first `cwd` record. If a session's cwd changed before its first transcript record (or hooks report a different directory), the spool merge is silently skipped — capture fidelity degrades, nothing corrupts. Accepted for the spike; revisit if the empirical addendum or canary ever shows a divergence in practice.
- **Concurrency posture:** per-project advisory file lock (`~/.gurgeh/locks/<project_hash>.lock`, `File::lock`) serializes each project's load→regroup→save→prune critical section across processes; SQLite opens with a 5s busy_timeout. A damaged store (indexed session whose file is unreadable) aborts regroup rather than silently narrowing spanning prompts.

## Spike exit criteria

1. Hooks fire on a real session on the founder's machine; observed exit codes visible in the dashboard.
2. `tool_use_id` question answered empirically (documented in this file's addendum when known).
3. Canary green in CI.
4. Capture overhead per tool call measured and stated.
5. Honest statement of what the spike does NOT deliver: full event-capture subsystem (Phase 1), user-scope install, subagent/compaction events.

## Addendum — Task 7 empirical findings (2026-07-02, Claude Code 2.1.198, macOS/darwin)

Method: `gurgeh hooks install --create` in a scratch git project, then one real headless
session (`claude -p`, `--allowedTools "Bash,Write,Edit"`) scripted to run
`echo hello && exit 0`, `false`, an Edit on a nonexistent file, and a Write. Transcript
confirmed all four tool calls executed. Spool: 7 lines, no `errors.log` created.

### 1. `tool_use_id`: YES — snake_case `tool_use_id`

Both `PostToolUse` and `PostToolUseFailure` payloads carry `tool_use_id` (e.g.
`"toolu_01VDoV5tDXan7odYrvTuaFXD"`), matching the transcript's tool-use ids exactly.
The merge correlated 3/3 events by id (pass 1); the positional fallback (pass 2) was
never needed. The parser's acceptance of both `tool_use_id` and `toolUseId` stands.

### 2. `PostToolUseFailure`: EXISTS and FIRES — but not the way the docs implied

Verdict on the verifier's question: the event is real. Empirically:

- **Bash nonzero exit fires `PostToolUseFailure`, not `PostToolUse`.** Payload has
  `error: "Exit code 1"` (a STRING — the only place the code appears), `is_interrupt:
  false`, top-level `duration_ms`, `tool_input`, `tool_use_id` — and NO `tool_response`.
- **A non-Bash tool-use error fired NEITHER event.** The Edit on a nonexistent file
  produced `is_error: true` + `<tool_use_error>` in the transcript but no PostToolUse
  and no PostToolUseFailure line in the spool. Input-validation failures are invisible
  to post-tool hooks in 2.1.198; `ToolCall.failed` for those still depends on the
  transcript's `is_error`.

### 3. Payload shapes — corrections to this design's "research facts"

The research fact "`PostToolUse` for Bash carries `tool_output: {exit_code, stdout,
stderr}`" is **wrong for 2.1.198**:

- The output object key is **`tool_response`**, not `tool_output`.
- **No numeric exit code exists anywhere.** Successful Bash `tool_response` =
  `{interrupted, isImage, noOutputExpected, stderr, stdout}`. The exit code is
  channel-encoded: PostToolUse ⇒ 0; PostToolUseFailure ⇒ parse `error: "Exit code N"`.
- `duration_ms` sits at the payload **top level** (not inside the output object).
- Extra fields observed: `permission_mode`, `prompt_id`, `effort: {level}` on most
  events; `stop` additionally carries `last_assistant_message`, `background_tasks`,
  `session_crons`, `stop_hook_active`; `session-start` has `source: "startup"`;
  `session-end` has `reason: "other"`. Every payload carries `session_id`,
  `transcript_path`, `cwd` as documented.
- Spool line sizes for this session: 612–1324 bytes per event (truncation nowhere near
  triggered).

### 4. Code fixes landed because of these findings

- **Reader merge (`gurgeh-reader/src/hook_events.rs`, `apply_observed_output`)** — the
  parser looked only for a numeric `exit_code`, which never arrives; without the fix NO
  observed exit code would ever have been applied. New extraction ladder: explicit
  `exit_code`/`exitCode` in `tool_output`/`tool_response` (future-proofing, still wins
  if a version ships it) → failure event: parse `error: "Exit code N"`, skipped when
  `is_interrupt: true` → success event: `tool_response` present and `interrupted !=
  true` ⇒ observed 0. `duration_ms` accepted at payload top level. Tests:
  `real_success_payload_without_exit_code_observes_zero`,
  `real_failure_payload_parses_exit_code_from_error_string`,
  `interrupted_success_payload_does_not_claim_exit_zero`,
  `failure_error_without_exit_code_pattern_sets_no_code`,
  `interrupt_failure_sets_no_exit_code`,
  `explicit_exit_code_still_beats_success_channel_inference`.
- **Capture truncation (`gurgeh-cli/src/hooks.rs`)** — truncated only
  `tool_output.stdout/stderr`; real payloads use `tool_response`, so a megabyte stdout
  would have been spooled untruncated. Now covers both keys. Test:
  `truncates_large_stdout_under_tool_response_key`.

### 5. End-to-end evidence (founder's machine)

All six installed events fired headlessly. The Stop hook ingested synchronously
(store populated the moment the session ended, `stop_hook_active: false` honored).
Stored session after merge:

- `echo hello && exit 0` → `exit_code: 0, exit_code_source: observed, duration_ms: 919`
- `false` → `exit_code: 1, exit_code_source: observed, duration_ms: 36`; its
  `ToolCall.failed: true`
- `hook_events_summary`: matched 3, unmatched 0, corrupt_lines 0.

### 6. Capture overhead

Mean **5.0 ms** per `gurgeh hook-handler` invocation (n=20, median 4.8 ms, min 4.4,
max 6.5; release binary, representative 886-byte PostToolUse payload, isolated HOME).
Process spawn dominates; negligible against tool-call latency.

### 7. Notes for the canary and Phase 1

- The canary must assert the failing command's exit code arrives via
  **PostToolUseFailure's error string** — and must NOT expect a PostToolUse event for
  the failing command.
- `gurgeh ingest` (batch) scans `~/.claude/projects` only; this machine wraps `claude`
  with `CLAUDE_CONFIG_DIR=~/.claude-personal` for personal dirs, so batch ingest misses
  those transcripts. Stop-hook ingest is unaffected (absolute `transcript_path` from
  the payload). Phase 1: consider honoring `CLAUDE_CONFIG_DIR`.
- Non-Bash tool failures produce no hook event in 2.1.198 — if a later version starts
  firing PostToolUseFailure for them, the merge already handles it (marks
  `ToolCall.failed`, no exit-code claim without a parseable error string).
