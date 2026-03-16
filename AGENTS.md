# Chronicle — Operational Learnings

> Updated as Ralph encounters patterns. Read this every iteration.

## CRITICAL: jj commit before exiting

**Claude Code hooks (on-stop.sh, on-test-pass.sh) do NOT fire for subagents or teammates.**
Your work WILL BE LOST if you don't explicitly commit.

Before exiting, ALWAYS:
```bash
jj diff --summary          # check for uncommitted changes
jj commit -m "<your task>" # commit with task description
```

If `jj diff --summary` shows nothing, you're good. If it shows changes, commit them.

## Core Concept: Runs

**The Run is the unit of review, not the Session.**

A Session = one Claude Code conversation (one JSONL file).
A Run = a group of related Sessions. Ralph loop → one Run. Agent Team → one Run. Interactive → a Run of one.

The reviewer works with Runs. The UI shows Runs in the list. The review actions operate on Runs. Individual Sessions are accessed by drilling in.

## Product Philosophy

**SLC: Simple, Lovable, Complete.** Read /SLC_STRATEGY.md.

Chronicle v1 has NO AI pipeline, NO cloud, NO API keys. It reads existing Claude Code
JSONL sessions and jj history, and shows them in a lovable review interface.

If you're about to build something that requires an LLM API call, STOP. That's v2.

## Working Directory Scope

Chronicle defaults to the **current working directory**. All commands operate on the
project in the cwd unless explicitly overridden.

- `chronicle ingest` → ingests sessions for the cwd's project from ~/.claude/projects/
- `chronicle serve` → shows sessions for the cwd's project
- `chronicle list` → lists sessions for the cwd's project
- `chronicle ingest --all` → ingests ALL projects (explicit opt-in)
- `chronicle serve --all` → shows all projects (explicit opt-in)

**How cwd maps to Claude Code sessions:**
Claude Code stores sessions in `~/.claude/projects/{encoded-path}/` where the path
is the project directory with `/` replaced by `-`. Chronicle computes this encoding
from the cwd to find the right session directory.

**Why this matters:** A developer working on chronicle doesn't want to see sessions
from every project they've ever used Claude Code on. They want their current project's
sessions. The --all flag is there when you need the global view.

## Project Structure

```
crates/
  chronicle-schema/    — Rust structs (serde), the canonical Session type
  chronicle-reader/    — JSONL parser, jj reader, session assembly, keyword unexplained detection
  chronicle-storage/   — Local storage (JSON files + SQLite index)
  chronicle-cli/       — CLI commands (clap), local HTTP server (axum)
  chronicle-app/       — Web frontend (HTML/CSS/JS, served by chronicle-cli)

specs/                 — Specifications with citations between them
design/                — UI mockups (HTML) and design rationale
test-data/
  jsonl/               — JSONL fixture files for reader tests
.claude/
  settings.json        — Claude Code permissions + hooks + Playwright MCP
  hooks/
    on-stop.sh         — jj commit on agent pause (lead/solo only — does NOT fire for teammates)
    on-test-pass.sh    — jj commit after Bash commands (lead/solo only)
.mcp.json              — Project-level MCP: Playwright for UI testing
.gitignore             — Rust + Node + Chronicle ignores
```

## Build & Test

```bash
cargo test                                    # all crates
cargo test -p chronicle-schema                # single crate
cargo clippy -- -D warnings                   # lint
cargo clippy --workspace -- -D warnings       # lint all
cargo fmt --check                             # format check
```

## UI Testing with Playwright MCP

The Playwright MCP server is configured in .mcp.json. Use it to verify the web
frontend works after building UI components.

```
# In Claude Code, say:
"Use Playwright MCP to open http://localhost:3000 and verify the session list loads"
"Use Playwright MCP to navigate to a session detail and check the timeline tab renders"
```

**When to use Playwright MCP:**
- After building any frontend component (task 2.3-2.10)
- After the polish pass (task 3.1)
- To verify dark mode works
- To verify keyboard navigation works

**Run `chronicle serve` in a separate terminal first**, then use Playwright MCP to
interact with the running server.

## VCS

jj is the version control system.

```bash
jj log                    # view history
jj diff                   # current changes
jj diff --summary         # files changed (CHECK THIS BEFORE EXITING)
jj commit -m "message"    # commit (DO THIS BEFORE EXITING)
jj diff -r {change}       # diff for specific change
jj op log                 # operation log (Chronicle reads this)
jj undo                   # undo last operation (safety net)
```

## Conventions

- All dates: `chrono::DateTime<Utc>`. Serialize as ISO 8601 with Z.
- IDs: `uuid::Uuid`. Generate with `Uuid::new_v4()`.
- File paths in Session: relative to repo root, not absolute.
- Error handling: typed error enum per crate via `thiserror`.
- Streaming: `BufReader` for JSONL. Never `std::fs::read_to_string` on JSONL files.
- Shell out to jj: `std::process::Command::new("jj")`. Check exit code.
- Atomic writes: .tmp then `std::fs::rename`. See /specs/session-storage.md.
- SQLite: `rusqlite` with `bundled` feature.
- HTTP: `axum` for the local server.
- Frontend: vanilla JS or Preact. No React, no heavy frameworks.
- **Default scope: cwd.** All CLI commands and API endpoints default to the current project.

## Known Issues

- **Subagent/teammate hooks don't fire.** Always commit explicitly. See top of this file.
- (More issues added as Ralph encounters them.)
