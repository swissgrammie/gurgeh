# Chronicle

Code review tool for Claude Code sessions. Ingests Claude Code JSONL conversation logs, groups them into reviewable runs, and serves a web UI for browsing sessions, diffs, and timelines.

## What it does

Chronicle reads the JSONL files Claude Code writes to `~/.claude/projects/` and turns them into structured, reviewable units:

- **Session** — one Claude Code conversation (one JSONL file)
- **Run** — a group of related sessions that form one reviewable unit (a Ralph loop, an Agent Team, or a single interactive session)

It detects Ralph loops (consecutive sessions with the same prompt), Agent Teams (lead + teammate sessions), and interactive sessions automatically.

## Install

```bash
cargo install --path crates/chronicle-cli
```

Requires Rust 1.70+.

## Usage

### Ingest sessions

```bash
# Ingest sessions for the current project directory
chronicle ingest

# Ingest sessions from all projects
chronicle ingest --all
```

### Browse in the web UI

```bash
chronicle serve
```

Opens a browser at `http://localhost:3000` with tabs for:

- **Overview** — run summary, outcome bar, file activity sparkline, unexplained files
- **Timeline** — session-by-session timeline with jj commits and diffs
- **Changes** — aggregate file changes across the run
- **Conversation** — full conversation view with collapsible prompt/response pairs
- **Diff** — collapsible commit-by-commit diffs from jj history

### CLI commands

```bash
# List runs for the current project
chronicle list

# List individual sessions
chronicle list --sessions

# Show details for a run or session
chronicle show <uuid>

# Show aggregate diff for a run
chronicle diff <uuid>
```

## Project structure

Rust Cargo workspace with 5 crates:

| Crate | Purpose |
|-------|---------|
| `chronicle-schema` | Data types (Session, Run, Message, etc.) |
| `chronicle-reader` | JSONL parsing, jj integration, run grouping |
| `chronicle-storage` | SQLite index + filesystem session/run storage |
| `chronicle-app` | axum HTTP server, API endpoints, embedded static frontend |
| `chronicle-cli` | CLI entry point, ingest orchestration |

## jj (Jujutsu) integration

Chronicle integrates with [jj](https://github.com/martinvonz/jj) to:

- Extract commit history and attribute changes to sessions
- Show per-commit diffs in the web UI
- Aggregate diffs across runs

If jj is not available, Chronicle still works but without commit-level diff information.

## Testing

```bash
cargo test --workspace
```

## License

MIT
