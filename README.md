# Gurgeh

[![CI](https://github.com/swissgrammie/gurgeh/actions/workflows/ci.yml/badge.svg)](https://github.com/swissgrammie/gurgeh/actions/workflows/ci.yml)

**The per-turn record of what your AI coding agents actually did.** Gurgeh records your agents' work as it happens — observed, not narrated — so you review it *before* the commit, before the push, before anyone else has to.

![Gurgeh demo: a commit that looks fine, the agent's claim that 12 tests passed, and the observed exit code 1 that contradicts it](docs/assets/gurgeh-demo-45s.gif)

Your agent said "full suite passes: 12 passed." The hook-observed exit code was 1. The final diff can't tell you that; the transcript *is* the narration. Gurgeh puts the claim and the observed outcome in the same frame — plus the files that changed that nobody discussed, and the dead ends that never reached a commit.

- **Observed, not narrated** — real exit codes captured through supported hooks, cross-checked against the agent's own account
- **Unexplained changes flagged** — files modified that no conversation turn accounts for
- **Review before it becomes history** — per-turn jj snapshots; the commit becomes the *output* of review (`gurgeh commit --per-task`)
- **Local-first** — no cloud, no account, no telemetry; runs on history you already have

Try it with zero setup — bundled sample sessions include the catch shown above:

```bash
gurgeh demo
```

**Supply chain:** releases ship signed binaries with a CycloneDX SBOM attached; every push is gated by `cargo audit` + `cargo deny` (advisories, licenses, sources) and `cargo machete` (unused dependencies), with a weekly advisory sweep on top. Triage runbook: [docs/ops/security-advisories.md](docs/ops/security-advisories.md).

## What it does

Gurgeh reads the JSONL files Claude Code writes to `~/.claude/projects/` and turns them into structured, reviewable units:

- **Prompt** — a user message that initiated agent work. The primary unit of review.
- **Task** — a logical unit of work the agent identified within a prompt (extracted from the conversation).
- **Session** — one Claude Code conversation (one JSONL file). The raw material.
- **jj Snapshot** — an intermediate commit from jj hooks, correlated to the task that produced it.
- **Git Commit** — the final team-facing artifact, created via `gurgeh commit` with structured trailers.

The hierarchy:

```
Prompt ("implement user authentication")
├── Task 1 ("add auth middleware")
│   ├── jj snapshot (on-stop)
│   └── jj snapshot (on-test-pass)
├── Task 2 ("create user model")
│   └── jj snapshot
├── Task 3 ("add login endpoints")
│   └── jj snapshot
└── Git Commit (promoted from jj when complete)
```

Gurgeh detects Ralph loops (consecutive sessions with the same prompt), Agent Teams (lead + teammate sessions), and interactive sessions automatically.

## Install

```bash
cargo install --path crates/gurgeh-cli
```

Requires Rust 1.91+ (the CLI uses `str::floor_char_boundary`, stable since 1.91).

> **First time using Gurgeh?** See [docs/STARTUP.md](docs/STARTUP.md) for the full
> install + configure walkthrough (prerequisites, env vars, GitLab credentials,
> common first-time issues). Then walk the end-to-end flow on a sample task in
> [docs/TUTORIAL.md](docs/TUTORIAL.md) — agent work → ingest → review → commit →
> push → MR description populated.

## Usage

### Ingest sessions

```bash
# Ingest sessions for the current project directory
gurgeh ingest

# Ingest sessions from all projects
gurgeh ingest --all
```

### Browse in the web UI

```bash
gurgeh serve
```

Opens a browser at `http://localhost:3000` with:

- **Dashboard** — "What happened while you were away?" Shows recent prompts grouped by project, with task counts, outcomes, and review status.
- **Conversation View** — The primary review screen. Shows the full conversation with jj snapshots and git commits interleaved chronologically. A task sidebar lets you jump to specific points in the conversation.

### Promote jj snapshots to git

```bash
# Create one git commit per prompt (default — folds all tasks into one commit)
gurgeh commit --prompt <uuid>

# Create one git commit PER TASK (recommended for multi-task prompts)
gurgeh commit --prompt <uuid> --per-task

# Use a custom commit message (single-commit mode only)
gurgeh commit --prompt <uuid> -m "feat: implement auth"
```

Without `--per-task`, the commit looks like this:

```
feat: implement user authentication

Tasks:
- [x] add auth middleware
- [x] create user model
- [x] add login endpoints
- [ ] write integration tests

Gurgeh-Prompt: abc123
Gurgeh-Session: def456
```

With `--per-task`, you get N commits, one per task, each with a `Gurgeh-Task:`
trailer identifying which task it is. Commits are ordered by task completion time.
Tasks with overlapping files fail with a clear error rather than silently corrupting
history (see [the engineering review's AM-04 decision](#)).

The trailers let Gurgeh link git commits back to conversations when any team member views the history.

### Pre-push review (sub-step 2 of Approach B)

```bash
# Open the pre-push review surface in your browser
gurgeh review

# Or, if a gurgeh server is already running, just visit the URL
open http://localhost:3000/review/current
```

Shows the agent work that hasn't yet been promoted to a git commit on this branch:
the original prompt, tasks, files, and a proposed MR description preview. Author
reads, optionally edits the description, then runs `gurgeh commit --per-task`
to promote.

### Push intent into the PR/MR description (sub-step 5a of Approach B)

```bash
# After git push, splice the Gurgeh intent block into the PR (GitHub) or MR (GitLab) description
gurgeh mr-update
```

Gurgeh supports both forges. Backend is chosen per repo:

1. `<repo>/.gurgeh/config.toml`'s `[remote] backend = "github" | "gitlab"` wins.
2. Otherwise, `git remote get-url origin` is parsed (`github.com`, `gitlab.com`, GitHub Enterprise, self-hosted GitLab all recognized).
3. Otherwise, the CLI prompts once and persists the choice to `<repo>/.gurgeh/config.toml`.

Env vars (set whichever forges you target — both can coexist):

```bash
# GitHub
export GITHUB_TOKEN="ghp_xxx"
export GURGEH_GITHUB_OWNER="example"
export GURGEH_GITHUB_REPO="gurgeh"
# Optional for GitHub Enterprise:
# export GURGEH_GITHUB_API_URL="https://github.example.com/api/v3"

# GitLab
export GURGEH_GITLAB_URL="https://gitlab.example.com"   # or https://gitlab.com
export GURGEH_GITLAB_TOKEN="glpat-xxx"
export GURGEH_GITLAB_PROJECT_ID="42"
```

Optional `GURGEH_UPSTREAM_REF` overrides the default `origin/main` upstream baseline.

See [docs/STARTUP.md](docs/STARTUP.md#step-4--configure-forge-credentials-only-if-youll-use-gurgeh-mr-update) for the full setup walkthrough.

The description is spliced between `<!-- gurgeh-start -->` and `<!-- gurgeh-end -->` markers, preserving any author content outside.

Three operational flags for the queue (sub-step 5b):

```bash
gurgeh mr-update --status   # show what's queued for retry
gurgeh mr-update --retry    # drain the queue against the forge
gurgeh mr-init              # re-insert markers if an author manually deleted them
```

Transient failures (forge unreachable, MR/PR doesn't exist yet) auto-enqueue into a SQLite-backed queue scoped to the repo. `--retry` walks the queue and applies each entry; succeeded ones drop out, failed ones increment their attempt counter and stay pending with the last error recorded.

### CLI commands

```bash
# List runs for the current project
gurgeh list

# List individual sessions
gurgeh list --sessions

# Show details for a run or session
gurgeh show <uuid>

# Show aggregate diff for a run
gurgeh diff <uuid>
```

## Architecture

### Data model

| Concept | Description |
|---------|-------------|
| **Prompt** | A user message that initiated work. The unit of review. Contains tasks, snapshots, and review state. |
| **Task** | A logical work unit extracted from the conversation (via TodoWrite calls, numbered plans, or transition phrases). |
| **Session** | One Claude Code conversation (one JSONL file). Multiple sessions may belong to one prompt (Ralph loops, Agent Teams). |
| **jj Snapshot** | An intermediate commit from jj hooks (`on-stop.sh`, `on-test-pass.sh`), correlated to tasks by timestamp. |
| **Git Commit** | Created by `gurgeh commit`. Folds jj snapshots into a clean commit with Gurgeh trailers. |

### Dual VCS strategy

Gurgeh supports three user profiles:

- **jj + git** — Use jj for granular intermediate snapshots, Gurgeh promotes to git commits for the team.
- **git only** — Gurgeh reads git history and correlates commits to conversations by timestamp.
- **Observer** — Team member who only uses the web UI to review.

### Task extraction

Gurgeh parses agent conversations to identify task boundaries, using signals in priority order:

1. **TodoWrite/TaskCreate tool calls** — Strongest signal. Each todo item = a task.
2. **Numbered plans** — "1. Add middleware\n2. Create model..." parsed as task lists.
3. **Transition phrases** — "Now working on...", "Moving to...", "Next, I'll..." mark task boundaries.

jj snapshots are correlated to tasks by timestamp (a snapshot belongs to whichever task was active when it occurred).

### Conversation timeline

The key innovation: the conversation view interleaves three data sources chronologically:

```
┌─ You ──────────────────────────────────┐
│ implement user authentication          │
└────────────────────────────────────────┘

┌─ Agent ────────────────────────────────┐
│ I'll break this into 4 tasks:          │
│ 1. Add auth middleware                 │
│ 2. Create user model                   │
└────────────────────────────────────────┘

┌─ Agent ────────────────────────────────┐
│ Creating the auth middleware...         │
│ [Write src/auth/middleware.rs]          │
│ [Bash cargo test]                      │
└────────────────────────────────────────┘

── jj snapshot: impl src/auth/ (+87 -3) ── [expand ▸]

┌─ Agent ────────────────────────────────┐
│ Now creating the user model...         │
└────────────────────────────────────────┘

── jj snapshot: impl src/models/user.rs (+45 -0) ── [expand ▸]

══ git commit: feat: implement auth (abc1234) ══
```

## Project structure

Rust Cargo workspace with 5 crates:

| Crate | Purpose |
|-------|---------|
| `gurgeh-schema` | Data types — Session, Run, Prompt, Task, Message, ReviewState |
| `gurgeh-reader` | JSONL parsing, task extraction, prompt grouping, jj/git integration |
| `gurgeh-storage` | SQLite index + filesystem storage for sessions, runs, and prompts |
| `gurgeh-app` | Embedded static frontend (vanilla JS SPA) |
| `gurgeh-cli` | CLI entry point — ingest, serve, commit, list, show, diff |

### Key source files

```
crates/gurgeh-schema/src/lib.rs      — All data types
crates/gurgeh-reader/src/
  jsonl.rs    — JSONL parsing pipeline
  tasks.rs    — Task extraction from conversations
  prompts.rs  — Prompt grouping (Ralph, AgentTeam, Interactive)
  jj.rs       — jj commit extraction and diff
  git.rs      — Git trailer parsing and commit message builder
crates/gurgeh-storage/src/
  store.rs    — LocalStore (filesystem + SQLite CRUD)
  index.rs    — SQLite schema and queries
crates/gurgeh-cli/src/
  main.rs     — CLI commands
  ingest.rs   — Ingest orchestration
  server.rs   — axum HTTP server and API endpoints
  commit.rs   — gurgeh commit (jj→git promotion)
crates/gurgeh-app/static/
  app.js      — SPA frontend (dashboard + conversation view)
  style.css   — Dark-mode CSS
```

## API

The web UI is backed by a REST API:

### Prompt endpoints (v2)

| Endpoint | Description |
|----------|-------------|
| `GET /api/prompts` | List prompts (filterable by project, type, outcome, review status) |
| `GET /api/prompts/:id` | Full prompt JSON |
| `GET /api/prompts/:id/conversation` | Interleaved timeline (messages + snapshots + git commits) |
| `GET /api/prompts/:id/sessions` | Sessions belonging to this prompt |
| `PATCH /api/prompts/:id/review` | Set review status (approve, skip) |

### Run endpoints (v1 compatibility)

| Endpoint | Description |
|----------|-------------|
| `GET /api/runs` | List runs |
| `GET /api/runs/:id` | Full run JSON |
| `GET /api/runs/:id/sessions` | Sessions in run |
| `GET /api/runs/:id/diff` | Aggregate diff |
| `GET /api/runs/:id/commits` | jj changes |
| `PATCH /api/runs/:id/review` | Set review status |

### Session endpoints

| Endpoint | Description |
|----------|-------------|
| `GET /api/sessions/:id` | Full session JSON |

## Storage

Gurgeh stores data locally at `~/.gurgeh/`:

```
~/.gurgeh/
  sessions/{project-hash}/{session-id}.json
  runs/{project-hash}/{run-id}.json
  prompts/{project-hash}/{prompt-id}.json
  index.db    — SQLite for fast queries
```

## jj (Jujutsu) integration

Gurgeh integrates with [jj](https://github.com/martinvonz/jj) to:

- Extract commit history and attribute changes to sessions and tasks
- Show per-commit diffs in the conversation view
- Correlate snapshots to tasks by timestamp
- Promote snapshots to git commits via `gurgeh commit`

If jj is not available, Gurgeh still works but without snapshot-level detail.

## Testing

```bash
cargo test --workspace
```

The full workspace test suite spans the schema, reader, storage, app, and cli
crates and runs in CI on every push — see the CI badge at the top of this README
for current status. For a live local count, run
`cargo test --workspace 2>&1 | grep "test result: ok" | awk -F'[. ]+' '{ s += $4 } END { print s }'`.

## License

Gurgeh is released under the MIT License; see [LICENSE](LICENSE). The vendored gitleaks secret-detection rules in `crates/gurgeh-reader/rulesets/` are MIT-licensed by their author and are attributed in [NOTICE](NOTICE).
