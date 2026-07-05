# Gurgeh Implementation Plan

> **Note (2026-07):** this document predates the v2 prompt-centric redesign (Prompt replaced Run as the primary review unit). Treat structural details as historical; docs/BUSINESS_PLAN.md is current.

> **SLC: Simple, Lovable, Complete.**
> **The Run is the unit of review.**
>
> Read /SLC_STRATEGY.md for product philosophy.
> Read /design/DESIGN_RATIONALE.md for UI reasoning.

## Status Key
- [ ] Not started
- [x] Complete
- [~] In progress

## Parallelism Guide (Agent Teams)

| Lane | Crate / Scope | File Ownership |
|------|--------------|----------------|
| **A** | `crates/gurgeh-schema` | `crates/gurgeh-schema/**` |
| **B** | `crates/gurgeh-reader` | `crates/gurgeh-reader/**`, `test-data/**` |
| **C** | `crates/gurgeh-storage` | `crates/gurgeh-storage/**` |
| **D** | `crates/gurgeh-cli` | `crates/gurgeh-cli/**` |
| **F** | `crates/gurgeh-app` | `crates/gurgeh-app/**` |

**Waves:**

```
Wave 0: 1.1 (scaffolding)                     — lead
Wave 1: 1.2 [A] (schema incl Run + Outcome)   — single agent
  ↓ schema compiles — gate
Wave 2: 1.3+1.4 [B] + 1.5 [C]                — 2 teammates parallel
  ↓ reader + storage compile — gate
Wave 3: 2.1+2.2 [D] (CLI + server)            — single agent
  ↓ gurgeh ingest && gurgeh serve works — gate
Wave 4: 2.3-2.12 [F] (frontend)               — can split by tab
  ↓ SLC ships
```

---

## Week 1: The plumbing

### 1.1 Project Scaffolding — `[LEAD]`
- [ ] Cargo workspace: gurgeh-schema, gurgeh-reader, gurgeh-storage, gurgeh-cli, gurgeh-app
- [ ] Shared deps (serde, chrono, uuid, thiserror)
- [ ] rustfmt.toml, clippy.toml (deny warnings)
- [ ] jj git init --colocate
- [ ] Copy .claude/ (settings.json + hooks), .mcp.json, .gitignore
- [ ] LICENSE (MIT), README.md skeleton
- [ ] Verify: `cargo build`, hooks fire

### 1.2 Schema — `[Lane A]`
Spec: /specs/session-schema.md

- [ ] All structs: Session, Run, SessionOutcome, RunType, RunStats, RunOutcome, AggregateFileChange, RunTeamInfo
- [ ] All supporting structs: ConversationMessage, ToolCall, FileChange, DiffHunk, JjChange (with attributed_session_id), CommandExecution, CompactionEvent, AgentTeamInfo, ReviewState, etc.
- [ ] serde derives, rename_all
- [ ] Defaults: ReviewState (Pending), SessionOutcome (Unknown)
- [ ] Session::new(), Run::new() constructors
- [ ] Tests: minimal session, full session, minimal run, ralph run with 10 sessions, team run, round-trips, all-Optional-None
- [ ] Verify: `cargo test -p gurgeh-schema`

### 1.3 JSONL Reader + Run Grouping — `[Lane B]`
Spec: /specs/capture-jsonl-reader.md

- [ ] Streaming JSONL parser (BufReader)
- [ ] Record types: user, assistant (text/tool_use/tool_result), system (compact_boundary), skip progress
- [ ] Tool call pairing by tool_use_id
- [ ] FileAccess + FileChange from tool calls
- [ ] Bash command extraction + file op heuristics
- [ ] Compaction handling
- [ ] Continuation handling (parent/child)
- [ ] User content as string OR array
- [ ] Ralph iteration detection
- [ ] Agent Team detection
- [ ] sessions-index.json metadata
- [ ] **SessionOutcome derivation:** find last test/build command, check exit code
- [ ] **Unexplained changes (3-layer):** conversation text + referenced spec + implementation plan
- [ ] Assemble Session
- [ ] **Run grouping:** Ralph detection (consecutive + same prompt), Agent Team (shared lead_session_id), Interactive (fallback)
- [ ] **Run stats aggregation:** session counts, file counts, pass/fail, tokens
- [ ] **Cross-session file tracking:** AggregateFileChange with touch_count
- [ ] **Run outcome derivation:** AllPassed / PartialFailure / AllFailed
- [ ] **ralph_iteration_index** assignment within each Ralph run
- [ ] Tests for ALL scenarios in spec
- [ ] Verify: `cargo test -p gurgeh-reader`

### 1.4 jj Reader — `[Lane B]`
Spec: /specs/capture-jj-reader.md

- [ ] Detect jj, parse jj log with templates
- [ ] Per-session JjChange extraction
- [ ] **Per-run aggregate diff** (jj diff from run start to run end)
- [ ] **Agent Team attribution** by file ownership globs
- [ ] Fallback attribution by description matching and timestamp proximity
- [ ] Merge with JSONL data
- [ ] Graceful degradation
- [ ] Tests including team attribution
- [ ] Verify: `cargo test -p gurgeh-reader`

### 1.5 Storage — `[Lane C]`
Spec: /specs/session-storage.md

- [ ] Storage layout (sessions/ + runs/ directories)
- [ ] SQLite index with sessions + runs tables
- [ ] SessionStore trait: session and run CRUD
- [ ] RunFilter, SessionFilter with SQL query building
- [ ] **Batch review:** approve_run, approve_passing_sessions, skip_run, flag_failing_sessions
- [ ] rebuild_index
- [ ] Atomic writes
- [ ] Tests
- [ ] Verify: `cargo test -p gurgeh-storage`

---

## Week 2: CLI + server

### 2.1 CLI — `[Lane D]`
- [ ] clap CLI
- [ ] cwd project detection (encoded path → ~/.claude/projects/)
- [ ] `gurgeh ingest` — parse JSONL → Sessions → Runs, scoped to cwd
- [ ] `gurgeh ingest --all`
- [ ] `gurgeh list` — list **Runs** (not sessions), scoped to cwd
- [ ] `gurgeh list --sessions` — list individual sessions
- [ ] `gurgeh show <run-id>` — run summary: type, sessions, pass/fail, files, unexplained
- [ ] `gurgeh show <session-id>` — session summary
- [ ] `gurgeh diff <run-id>` — aggregate diff for the run
- [ ] `gurgeh version`
- [ ] Progress: "Ingested 47 sessions → 3 Ralph runs, 2 interactive. 4 unexplained files."

### 2.2 HTTP Server — `[Lane D]`
- [ ] `gurgeh serve [--port 3000]` scoped to cwd
- [ ] `GET /api/runs` — list with filters
- [ ] `GET /api/runs/:id` — full Run JSON
- [ ] `GET /api/runs/:id/sessions` — sessions in this run
- [ ] `GET /api/runs/:id/diff` — aggregate jj diff (run start → run end)
- [ ] `GET /api/runs/:id/directory-tree` — aggregate files grouped by directory
- [ ] `GET /api/runs/:id/unexplained` — unexplained files across the run
- [ ] `GET /api/runs/:id/hot-files` — files touched by 3+ sessions
- [ ] `GET /api/runs/:id/failing` — sessions with non-Success outcome
- [ ] `PATCH /api/runs/:id/review` — approve/skip/flag the run
- [ ] `PATCH /api/runs/:id/approve-passing` — approve only passing sessions
- [ ] `GET /api/sessions/:id` — individual session
- [ ] Serve static frontend
- [ ] CORS, auto-open browser

---

## Week 3: The lovable interface

Spec: /specs/review-interface.md. Mockups: /design/mockups/.

### 2.3 Frontend Shell — `[Lane F]`
- [ ] HTML/CSS/JS app (vanilla JS or Preact)
- [ ] App shell: top bar, routing, footer
- [ ] Routes: /runs (list), /runs/:id (detail), /sessions/:id (drill-down)
- [ ] Fetch wrapper
- [ ] Dark mode
- [ ] Keyboard foundation
- [ ] **Playwright MCP verify:** page loads

### 2.4 Run List Page — `[Lane F]`
- [ ] Run cards: type icon, time, stats, outcome badge, unexplained count, review status
- [ ] Ralph runs show PROMPT.md first line as title
- [ ] Agent Team runs show team composition
- [ ] Filter tabs: All | Needs Review | Reviewed
- [ ] Filter by run type, outcome
- [ ] Sort: recent, files, sessions, duration
- [ ] Search
- [ ] Keyboard: j/k, Enter, Escape
- [ ] **Playwright MCP verify:** run cards render, filters work

### 2.5 Run Detail — Overview Tab — `[Lane F]`
- [ ] Outcome bar: green/red segments, pass/fail counts, clickable
- [ ] Aggregate stats: files, lines, commits, duration, tokens
- [ ] Unexplained changes banner (amber, lists files, links to diff)
- [ ] Cross-session hot files table (path, touch_count, session indices)
- [ ] Failing iterations list (index, error output, files)
- [ ] jj activity sparkline
- [ ] **Playwright MCP verify:** overview renders, unexplained and hot files show

### 2.6 Run Detail — Timeline Tab — `[Lane F]`
- [ ] Session/iteration cards chronologically
- [ ] Outcome badge per card (green/red)
- [ ] Ralph: iteration index, hook description, files, +/-, duration
- [ ] Agent Team: role labels, file ownership
- [ ] Click to expand: conversation + diff for that iteration
- [ ] **Passing iterations compression:** "Iterations 15-42: all passed" collapsible group
- [ ] Failing iterations highlighted red
- [ ] **Playwright MCP verify:** cards render, expand works, failing highlighted

### 2.7 Run Detail — Changes Tab — `[Lane F]`
- [ ] jj activity bar (all commits across all sessions in run)
- [ ] Unexplained changes banner
- [ ] Filter chips: All | Created | Modified | Deleted | Unexplained | Hot files
- [ ] Directory card grid (aggregate across run)
- [ ] Heatbars
- [ ] Files show touch_count badge if > 1
- [ ] File click → diff tab
- [ ] **Playwright MCP verify:** directory cards, heatbars, filters

### 2.8 Run Detail — Conversation Tab — `[Lane F]`
- [ ] Iteration/agent selector at top
- [ ] Default: most recent failing iteration (or last if all passed)
- [ ] Chat bubbles, tool calls, compaction dividers
- [ ] **Playwright MCP verify:** selector works, messages render

### 2.9 Run Detail — Diff Tab — `[Lane F]`
- [ ] File list sidebar with unexplained and hot-file markers
- [ ] Aggregate unified diff (run start to run end)
- [ ] Large diff virtualization
- [ ] **Playwright MCP verify:** file list, diff rendering

### 2.10 Review Actions — `[Lane F]`
- [ ] Sticky footer: Approve Run, Approve Passing Only, Request Changes, Skip
- [ ] Stats in footer
- [ ] After action: return to run list, advance to next unreviewed
- [ ] Keyboard: a, p, x, s
- [ ] **Playwright MCP verify:** approve works, status updates

### 2.11 Session Detail (drill-down) — `[Lane F]`
- [ ] Reached by clicking an iteration in Run Timeline
- [ ] 4-tab layout: Timeline/Changes/Conversation/Diff (scoped to one session)
- [ ] Adaptive default: < 30 files → Timeline, 30+ → Changes
- [ ] Back button → return to run

### 2.12 Adaptive Defaults — `[Lane F]`
- [ ] Run always opens to Overview tab
- [ ] Session drill-down: < 30 files → Timeline, 30+ → Changes

---

## Week 4: Polish and ship

### 3.1 Polish
- [ ] Empty states
- [ ] Error states
- [ ] Loading skeletons
- [ ] Performance: 50 runs list < 500ms, 347-file changes tab < 300ms
- [ ] Keyboard: /, n/p (unexplained), f (failing iterations)
- [ ] **Playwright MCP full flow:** ingest → run list → open Ralph run → Overview → approve passing → verify

### 3.2 First-run Experience
- [ ] `gurgeh` no args → usage with cwd defaults
- [ ] `gurgeh ingest` → "Ingested 47 sessions → 3 runs. 4 unexplained files."
- [ ] No sessions → helpful message
- [ ] No jj → graceful degradation
- [ ] `gurgeh serve` → print URL, open browser

### 3.3 README and Ship
- [ ] README: what, install, quickstart, screenshots
- [ ] Founding essay draft
- [ ] Cargo.toml metadata
- [ ] cargo install from source
- [ ] Tag v1.0.0

---

## After SLC (v2+)

### v2: AI Layer
- [ ] gurgeh-ai crate
- [ ] Intent extraction, triage, compliance, summaries
- [ ] Semantic unexplained changes (supplement keyword matching)
- [ ] `gurgeh analyze` command
- [ ] UI: populate "—" placeholders

### v2: Quality of Life
- [ ] `gurgeh watch`
- [ ] `gurgeh hooks install`
- [ ] Tauri native macOS app
- [ ] Inline diff commenting

### v3: Cloud + Teams
- [ ] Cloud storage, team management, SSO, compliance
