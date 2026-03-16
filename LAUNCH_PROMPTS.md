# Claude Code Launch Prompts

These are the actual prompts you paste into Claude Code at each stage.
Each wave has a specific prompt. Don't paste all of them at once.

---

## Wave 0+1: Scaffolding + Schema (solo agent)

Paste this first. Watch it work. This creates the project structure and
the foundational types that everything else depends on.

```
Read these files in order:
1. /SLC_STRATEGY.md
2. /AGENTS.md
3. /IMPLEMENTATION_PLAN.md
4. /specs/session-schema.md

Then execute tasks 1.1 (scaffolding) and 1.2 (schema) from the implementation plan.

For scaffolding (1.1):
- Create the Cargo workspace with crates: chronicle-schema, chronicle-reader,
  chronicle-storage, chronicle-cli, chronicle-app
- Set up shared workspace dependencies in the root Cargo.toml
- Add rustfmt.toml and a clippy config that denies warnings
- The .claude/ directory, .gitignore, .mcp.json, and LICENSE are already in place
- Verify `cargo build` compiles the empty workspace

For schema (1.2):
- Implement ALL structs from /specs/session-schema.md in chronicle-schema
- This includes: Session, Run, SessionOutcome, RunType, RunStats, RunOutcome,
  AggregateFileChange, RunTeamInfo, ConversationMessage, ToolCall, FileChange,
  DiffHunk, JjChange, CommandExecution, CompactionEvent, AgentTeamInfo,
  ExtractedIntent, TriageScore, ReviewState, ReviewComment, TokenUsage
- Every struct needs #[derive(Debug, Clone, Serialize, Deserialize)]
- Implement Default for ReviewState and SessionOutcome
- Write tests: minimal session, full session, minimal run, round-trip serde,
  all-Optional-None

Run `cargo test -p chronicle-schema && cargo clippy --workspace -- -D warnings`
after each task.

IMPORTANT: Commit after each task:
  jj commit -m "1.1: project scaffolding — Cargo workspace with 5 crates"
  jj commit -m "1.2: session schema — all structs with serde derives and tests"
```

**After this completes:** Verify with `cargo test -p chronicle-schema` and `jj log`.
You should see 2 commits and all tests passing.

---

## Wave 2: Reader + Storage (Agent Teams — 2 teammates)

This is where teams pay off. Reader and storage are independent crates that
only share the schema types. Spawn them in parallel.

```
Read /AGENTS.md and /IMPLEMENTATION_PLAN.md.

You are the team lead for Wave 2. The schema crate is complete (verify with
`cargo test -p chronicle-schema`).

Spawn two teammates:

TEAMMATE 1 — "reader":
Assign tasks 1.3 (JSONL reader) and 1.4 (jj reader) from the implementation plan.

TEAMMATE 2 — "storage":
Assign task 1.5 (session storage) from the implementation plan.

Use these spawn prompts:

---READER SPAWN PROMPT---
You are building Chronicle (Rust). Read /AGENTS.md for conventions.

CRITICAL: Hooks do NOT fire for teammates. You MUST explicitly commit before finishing.
Run `jj diff --summary` before exiting. If changes exist, commit them.

Your tasks: 1.3 (JSONL reader) and 1.4 (jj reader) from /IMPLEMENTATION_PLAN.md.
Your file ownership: crates/chronicle-reader/** and test-data/**
Do NOT modify files outside this boundary.

Read these specs:
- /specs/capture-jsonl-reader.md (primary)
- /specs/capture-jj-reader.md (jj module)
- /specs/session-schema.md (output types — Session, Run, SessionOutcome)

Key requirements:
- Streaming JSONL parser (BufReader, never read_to_string)
- Handle compaction (compact_boundary records)
- Handle continuation (session ID mismatch across files)
- Derive SessionOutcome from last test/build command exit code
- Unexplained changes: keyword match filenames against conversation text AND against
  referenced spec files (see spec for details)
- Run grouping: group Ralph iterations into Runs, group Agent Team sessions into Runs
- jj reader: extract JjChange structs from hook-generated commits, aggregate diffs,
  team attribution by file_ownership
- Graceful degradation when jj not available

Run: cargo test -p chronicle-reader && cargo clippy -p chronicle-reader -- -D warnings

Commit after each major milestone:
  jj commit -m "WIP 1.3: JSONL parser — streaming reader with record types"
  jj commit -m "WIP 1.3: compaction and continuation handling"
  jj commit -m "WIP 1.3: tool call mapping, unexplained detection, run grouping"
  jj commit -m "1.3: JSONL reader complete"
  jj commit -m "1.4: jj reader — change extraction, aggregate diffs, team attribution"

VERIFY BEFORE EXITING: jj diff --summary (must be empty)
Message the lead when done.
---END READER SPAWN PROMPT---

---STORAGE SPAWN PROMPT---
You are building Chronicle (Rust). Read /AGENTS.md for conventions.

CRITICAL: Hooks do NOT fire for teammates. You MUST explicitly commit before finishing.
Run `jj diff --summary` before exiting. If changes exist, commit them.

Your task: 1.5 (session storage) from /IMPLEMENTATION_PLAN.md.
Your file ownership: crates/chronicle-storage/**
Do NOT modify files outside this boundary.

Read these specs:
- /specs/session-storage.md (primary)
- /specs/session-schema.md (the types you're storing — Session, Run)
- /specs/review-workflow.md (review state machine)

Key requirements:
- Storage layout: ~/.chronicle/sessions/ and ~/.chronicle/runs/
- SQLite index with rusqlite (bundled feature) — both sessions and runs tables
- SessionStore trait: CRUD for sessions AND runs
- SessionFilter and RunFilter with SQL query building
- Batch review operations: approve_run, approve_passing_sessions
- Atomic writes (tmp file + rename)
- rebuild_index from session files

Run: cargo test -p chronicle-storage && cargo clippy -p chronicle-storage -- -D warnings

Commit after milestones:
  jj commit -m "WIP 1.5: storage layout and SQLite schema"
  jj commit -m "WIP 1.5: session and run CRUD"
  jj commit -m "1.5: session storage complete — CRUD, filters, batch review, index rebuild"

VERIFY BEFORE EXITING: jj diff --summary (must be empty)
Message the lead when done.
---END STORAGE SPAWN PROMPT---

Monitor both teammates. When both report done:
1. Run `cargo test --workspace && cargo clippy --workspace -- -D warnings`
2. Fix any cross-crate integration issues
3. jj commit -m "Wave 2: reader + storage integration — all workspace tests pass"
```

---

## Wave 3: CLI + Server (solo agent or lead)

Reader and storage are done. Now wire them together into the CLI and HTTP server.
This is integration work — better as one agent than split.

```
Read /AGENTS.md and /IMPLEMENTATION_PLAN.md.

The schema, reader, and storage crates are complete. Verify:
  cargo test --workspace

Execute tasks 2.1 (CLI) and 2.2 (HTTP server) from the implementation plan.

For CLI (2.1):
- clap-based CLI in chronicle-cli
- cwd project detection: encode cwd path (replace / with -) to find
  ~/.claude/projects/{encoded}/
- `chronicle ingest` — parse JSONL files → Sessions → group into Runs → store
- `chronicle ingest --all` — all projects
- `chronicle list` — list Runs, scoped to cwd project
- `chronicle show <run-id>` — run summary in terminal
- `chronicle diff <run-id>` — aggregate diff
- Progress output showing run grouping results

For HTTP server (2.2):
- axum server in chronicle-cli
- All /api/runs/* endpoints from the implementation plan
- All /api/sessions/:id endpoint
- Serve static files from crates/chronicle-app/ (embedded)
- CORS for local dev
- Auto-open browser

Test the full flow manually:
  cargo run -p chronicle-cli -- ingest --all
  cargo run -p chronicle-cli -- list
  cargo run -p chronicle-cli -- serve

Commit after each task:
  jj commit -m "2.1: CLI — ingest, list, show, diff with cwd scoping"
  jj commit -m "2.2: HTTP server — axum with all /api/runs endpoints"
```

**After this completes:** Run `cargo run -p chronicle-cli -- ingest --all` and verify
it finds your actual Claude Code sessions. Then `cargo run -p chronicle-cli -- serve`
and verify the API responds at http://localhost:3000/api/runs.

---

## Wave 4: Frontend (solo agent, with Playwright verification)

The backend is done. Now build the lovable interface.

```
Read /AGENTS.md, /IMPLEMENTATION_PLAN.md, /design/DESIGN_RATIONALE.md.
Read the mockups:
- /design/mockups/session-detail-timeline.html
- /design/mockups/session-detail-changes-large.html
Read: /specs/review-interface.md

The backend is running at http://localhost:3000 with real session data.
Run `cargo run -p chronicle-cli -- serve` in a separate terminal if not already running.

Build the frontend in crates/chronicle-app/. Tasks 2.3 through 2.10 from the plan.

Key design principles from the design rationale:
- The Run is the unit of review, not the Session
- Run detail has 5 tabs: Overview, Timeline, Changes, Conversation, Diff
- Overview tab lets you approve a clean run in 30 seconds
- Changes tab uses directory card grid (not flat file list) for 100+ files
- Heatbars on directory cards show composition at a glance
- Unexplained changes always surfaced above everything in amber
- Failing iterations highlighted in red, passing compressed/collapsible
- Batch actions: Approve Run, Approve Passing Only

Build order:
1. App shell + routing (2.3)
2. Run list page (2.4)
3. Run detail — Overview tab first (most important for 30-second approval)
4. Timeline tab
5. Changes tab (directory cards, heatbars, activity bar)
6. Conversation tab
7. Diff tab
8. Review actions (2.9)
9. Adaptive defaults (2.10)

After EACH component, use Playwright MCP to verify it works:
  "Use Playwright MCP to open http://localhost:3000 and verify [specific check]"

Use vanilla JS or Preact. No React, no heavy frameworks.

Commit after each component:
  jj commit -m "2.3: frontend shell — routing, dark mode, keyboard nav foundation"
  jj commit -m "2.4: run list — cards with type/stats/outcome, filters, search"
  jj commit -m "2.5: run detail — overview tab with outcome bar, unexplained, hot files"
  etc.
```

---

## Wave 5: Polish + Ship

```
Read /IMPLEMENTATION_PLAN.md tasks 3.1, 3.2, 3.3.

The full app is built. Now polish it.

Run `chronicle serve` and use Playwright MCP for the full flow test:
1. Open http://localhost:3000
2. Verify the run list loads with real data
3. Open a Ralph run
4. Check all 5 tabs render correctly
5. Approve a run — verify badge updates in the list
6. Check dark mode (toggle system preference)
7. Test keyboard navigation: j/k in list, 1-5 for tabs, a to approve

Fix any issues found. Then:
- Add empty states, error states, loading skeletons
- Verify performance: 50+ runs list, 100+ file changes tab
- Write README with install instructions and 2-command quickstart
- Add screenshots to README
- Set Cargo.toml metadata

jj commit -m "3.1: polish — empty states, loading, performance"
jj commit -m "3.2: first-run experience — helpful messages, graceful degradation"
jj commit -m "3.3: README, metadata, v1.0.0"
jj tag -r @ v1.0.0
```
