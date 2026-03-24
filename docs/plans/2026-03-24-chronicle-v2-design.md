# Chronicle v2 — Prompt-Centric Conversation Review

## Problem

Chronicle v1 is built around Runs as the unit of review. This misses Ralph loops,
feels disconnected from the actual conversation, and doesn't clearly show when
commits were made relative to what the agent was doing. The UI is generic and
overly tabbed.

The primary user is a developer returning to their machine asking: "what did the
agents do while I was away?" Secondary users are team members who want visibility
into agent-driven changes.

## Core Model

The data hierarchy changes from Run-centric to Prompt-centric:

```
Prompt (user input that initiated work)
├── parsed tasks (extracted from agent conversation)
│   ├── jj snapshots (intermediate commits, on-stop/on-test-pass)
│   └── conversation messages (the agent's reasoning/actions)
├── git commit (promoted from jj when feature is complete)
└── review state (pending/approved/changes_requested)
```

### Prompt

Replaces Run as the primary unit of review. A Prompt is created when a user sends
a message that initiates work (not follow-up questions or clarifications).

Fields: id, user_message, parsed_tasks, session_ids, jj_snapshots,
git_commit (optional), review_state, project_path, started_at.

### Task

A logical unit of work the agent identified within a Prompt. Extracted by parsing
the conversation.

Fields: id, prompt_id, name, status (in_progress/completed/failed), started_at,
completed_at, snapshot_ids.

### Session

Stays mostly the same from v1 but gains `prompt_id` as a foreign key.

### JjChange (Snapshot)

Gains `task_id` (nullable) for best-effort correlation by timestamp.

### Git Commit

The final team-facing artifact. Created via `chronicle commit` which folds jj
snapshots into a structured git commit with trailers linking back to the
prompt/session.

## Git Integration

Dual VCS strategy: jj for granular snapshots, git for team-facing commits.

### User Profiles

- **jj+git user** — jj for intermediate snapshots, Chronicle promotes to git
- **git-only user** — Chronicle reads git commits directly, correlates by timestamp
- **observer** — Team member who only uses the UI to review

### The `chronicle commit` Command

```bash
chronicle commit --prompt <prompt-id>
# or per-task commits:
chronicle commit --prompt <prompt-id> --per-task
```

Steps:
1. Identify all jj snapshots associated with the prompt
2. Fold into a single git commit (or per-task if `--per-task`)
3. Write structured commit message:

```
feat: implement user authentication

Tasks:
- [x] add auth middleware
- [x] create user model
- [x] add login/logout endpoints
- [x] write integration tests

Chronicle-Prompt: abc123
Chronicle-Session: def456
```

4. Trailers let Chronicle link git commits back to conversations

### Passive Git Reading

For repos without jj, Chronicle reads `git log` and correlates commits to
conversations by timestamp range. Less granular but still links commits to the
conversation that produced them.

No git notes, no special branches. Everything in commit messages and Chronicle's
local index.

## Conversation Parsing — Task Extraction

Extract task structure from the conversation without requiring agent changes.

### Signal Priority (strongest to weakest)

1. **TodoWrite/TaskCreate calls** — Structured task tools are the strongest signal.
   Each todo item = a task.
2. **Numbered plans** — "1. Add auth middleware\n2. Create user model..." parsed
   as task lists.
3. **Transition phrases** — "Now working on...", "Moving to...", "Next, I'll..."
   mark task boundaries.
4. **Tool activity gaps** — Pause in tool calls followed by different file/directory
   suggests a task switch. Weakest signal, fallback only.

### Task Status Derivation

- Task has a jj snapshot with `on-test-pass` → completed
- Task's last command exited non-zero → failed
- Task started but agent moved on without tests → unknown

### Snapshot-to-Task Correlation

jj snapshots have timestamps. Task boundaries have timestamps from conversation
messages. A snapshot belongs to whichever task was active at that timestamp.

### Ralph Loop Detection

A Ralph loop is a prompt retried multiple times. Detected by seeing the same
(or near-identical) user prompt repeated within a short time window. Grouped
under one Prompt with iterations.

## UI Design

### Landing Page: "What Happened"

Dashboard showing recent activity since last visit, grouped by project:

```
Since you were last here (2h ago)
─────────────────────────────────
heirloom/tree-sitter-jcl
  ✓ "implement feature 1" — 10 tasks, all passed     [review]
  ✗ "fix parser edge cases" — 3 tasks, 1 failing     [review]

chronicle
  ⟳ "refactor storage layer" — in progress (6/8 tasks done)
```

Team toggle switches to all team members' activity.

### Conversation View (Primary Screen)

Conversation rendered chronologically with jj snapshots and git commits
interleaved as visual markers between messages:

```
┌─ You ──────────────────────────────────┐
│ implement user authentication          │
└────────────────────────────────────────┘

┌─ Agent ────────────────────────────────┐
│ I'll break this into 4 tasks:          │
│ 1. Add auth middleware                 │
│ 2. Create user model                   │
│ ...                                    │
└────────────────────────────────────────┘

┌─ Agent ────────────────────────────────┐
│ Creating the auth middleware...         │
│ [Write src/auth/middleware.rs]          │
│ [Bash cargo test]                      │
└────────────────────────────────────────┘

── jj snapshot: impl src/auth/ (+87 -3) ── [expand diff ▸]

┌─ Agent ────────────────────────────────┐
│ Now creating the user model...         │
└────────────────────────────────────────┘

── jj snapshot: impl src/models/user.rs (+45 -0) ── [expand diff ▸]

══ git commit: feat: implement user auth (abc1234) ══
```

**Snapshot markers:** commit type, files touched, line stats. Expandable to full
diff inline. Git commits visually heavier than jj snapshots.

**Task sidebar (collapsible):** Task list with status indicators. Acts as table
of contents — click a task to jump to that conversation point.

**Review actions:** Sticky footer — approve, request changes, skip.

### Navigation

- Keyboard-first: j/k navigation, enter to open, escape to go back
- Hash-based routing: `#/`, `#/prompts/:id`, `#/sessions/:id`

## Architecture Changes from v1

### Schema (`chronicle-schema`)
- `Prompt` replaces `Run`
- New `Task` type
- `Session` gains `prompt_id`
- `JjChange` gains `task_id` (nullable)

### Reader (`chronicle-reader`)
- `jsonl.rs` — Add task extraction logic
- `runs.rs` → `prompts.rs` — Grouping around Prompts, Ralph detection stays
- `jj.rs` — Snapshot-to-task timestamp correlation
- New `git.rs` — Read git log, parse trailers, correlate to conversations

### Storage (`chronicle-storage`)
- SQLite: `runs` → `prompts` table, new `tasks` table
- Filesystem: `runs/` → `prompts/`

### CLI (`chronicle-cli`)
- New: `chronicle commit` — jj→git promotion
- Updated: `chronicle ingest` — produces Prompts
- Updated: `chronicle serve` — new API endpoints

### App (`chronicle-app`)
- Full UI rewrite — dashboard, conversation-first view, inline snapshots
- Visual design refresh

## Out of Scope

- **No cloud/remote storage** — local-first, team visibility via git trailers
- **No AI summarization/triage** — conversation is the summary
- **No inline diff commenting** — use GitHub PRs for line-level review
- **No real-time streaming** — reads completed conversations only
- **No agent modifications** — purely observational, best-effort task extraction
- **No multi-repo** — one project = one repo
