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
