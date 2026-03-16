# JSONL Reader

> Reads Claude Code JSONL transcripts, produces Sessions, groups them into Runs.

## Crate

`crates/chronicle-reader` (module: `jsonl`)

## Dependencies

- /specs/session-schema.md — output format (Session, Run, SessionOutcome)

## Claude Code JSONL Format

See previous version of this spec for full format reference. Key points:

- Files in `~/.claude/projects/{encoded-path}/{session-uuid}.jsonl`
- Record types: user, assistant (with tool_use/tool_result/text/thinking blocks), system (compact_boundary), progress (skip)
- Compaction: `compact_boundary` + synthetic summary with `isCompactSummary: true`
- Continuation: new file starts with old session's ID, then switches

## Parsing Pipeline (per JSONL file → Session)

1. Stream line-by-line (BufReader). Skip malformed lines with warning.
2. Filter: process user/assistant/system. Skip progress.
3. Detect continuation (session ID mismatch).
4. Build conversation: order by parentUuid chain, fallback to timestamp.
5. Extract tool calls: pair tool_use ↔ tool_result by id.
6. Map tool calls → FileAccess and FileChange.
7. Extract commands from Bash tool calls.
8. Detect compaction boundaries.
9. Detect Ralph iterations (PROMPT.md content in first user message, or claude -p pattern).
10. Detect Agent Team membership (team coordination tool calls in lead transcripts).
11. **Derive SessionOutcome:** Find last Bash command matching test/build patterns. Check exit code. See /specs/session-schema.md §Session Outcome Detection.
12. **Unexplained changes — enhanced keyword matching:**
    - Check if filename or parent directory appears in conversation message text.
    - **Also check IMPLEMENTATION_PLAN.md references.** If the session is a Ralph iteration, load the task description from the first user message (which is PROMPT.md). Parse any spec file references (e.g. "/specs/capture-jsonl-reader.md"). Load those spec files and check for filename mentions. This catches files that are "explained" by the spec even if not mentioned in the conversation.
    - **Also check the referenced spec.** If the task says "Read spec: /specs/session-storage.md", load that spec and check for filenames.
    - Set `discussed_in_conversation` accordingly.
13. Read sessions-index.json for slug, branch metadata.
14. Assemble Session.

## Run Grouping (post-ingestion)

After all Sessions for a project are parsed, group them into Runs:

### Ralph Loop Detection

```
1. Filter sessions where is_ralph_iteration == true
2. Sort by started_at
3. Walk through sorted list. Start a new run at session[0].
4. For each subsequent session:
   - If gap between previous.ended_at and current.started_at < 10 minutes
     AND the first user message content is identical (same PROMPT.md)
     → same run
   - Otherwise → start a new run
5. Assign ralph_iteration_index (0, 1, 2, ...) within each run
6. Set run.ralph_prompt to the shared PROMPT.md content
7. Set run.run_type = RalphLoop
```

### Agent Team Detection

```
1. Filter sessions where team.is_some()
2. Group by team.lead_session_id
3. Each group becomes one run with run_type = AgentTeam
4. Populate run.team_info from the lead's and teammates' AgentTeamInfo
```

### Interactive (fallback)

Any session not grouped above becomes a run of one. `run_type = Interactive`.

### Run Stats Aggregation

For each run, compute from its sessions:
- session_count, total_files_changed, total_lines_added/removed
- total_jj_commits (sum of jj_changes.len() across sessions)
- sessions_passed / sessions_failed / sessions_incomplete (from SessionOutcome)
- total_tokens_in/out
- compaction_count

### Cross-Session File Tracking

Build `AggregateFileChange` list:
```
1. Collect all files_changed from all sessions in the run
2. Group by path
3. For each path: count how many sessions touched it, collect session IDs
4. Merge change_type: if created in session 3 and modified in session 7, final type = created
5. Sum lines_added/removed across sessions (note: may overcount if same lines touched multiple times)
6. discussed_in_conversation = true if ANY session discussed it
```

### Run Outcome

- All sessions Success → AllPassed
- Mix of Success and failure → PartialFailure { passed, failed }
- All sessions non-Success → AllFailed
- All sessions Unknown/Incomplete → Unknown

## Operating Modes

**Batch (`chronicle ingest`):** Parse all JSONL files → Sessions → group into Runs → store both.
**Watch (`chronicle watch`, v2):** Monitor for new files, create/update Sessions and Runs.

## Acceptance Criteria

1. 10 JSONL files parsed in batch mode in under 2 seconds.
2. 50MB file with 5 compactions parsed under 100MB memory.
3. Continuation chain: correct parent/child, no duplicates.
4. Malformed lines: skip with warning, parse the rest.
5. Ralph run: 40 consecutive Ralph sessions grouped into one Run.
6. Ralph run with 2-hour gap: split into two Runs.
7. Agent Team: lead + 3 teammates grouped into one Run.
8. SessionOutcome: correctly derived from last test command exit code.
9. Cross-session file tracking: file in sessions 3, 7, 12 → touch_count=3.
10. Unexplained changes: file mentioned in the referenced spec but not in conversation → discussed_in_conversation=true (not flagged).
11. Unexplained changes: file not in conversation, not in spec → discussed_in_conversation=false (flagged).

## Test Scenarios

1-9 from previous spec version, plus:
10. **Ralph run grouping.** 40 JSONL files with Ralph iterations, consecutive timestamps. Verify one Run with 40 sessions.
11. **Ralph run splitting.** 40 files, but a 3-hour gap after file 20. Verify two Runs (20 + 20).
12. **SessionOutcome.** Session ending with `cargo test` exit 0 → Success. Exit 1 → TestFailure. No test → Incomplete.
13. **Spec-aware unexplained detection.** Session references /specs/session-storage.md which mentions "rusqlite". Agent creates a file containing "rusqlite" in the name. Verify not flagged as unexplained.
14. **Cross-session overlap.** 3 sessions all modify src/lib.rs. Verify AggregateFileChange.touch_count=3.
