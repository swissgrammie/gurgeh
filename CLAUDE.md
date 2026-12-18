# Gurgeh — Claude Code Project Instructions

## Version Control: jj (Jujutsu)

This project uses **jj**, not git. Key differences:
- Parent operator is `-` not `~` (e.g., `change_id-` not `change_id~`)
- Use `jj describe` / `jj commit` / `jj new` instead of git equivalents

### IMPORTANT: Describe your work before stopping

Before finishing a task or pausing, **always** run:

```bash
jj describe -m "type: short summary of what was done and why"
```

The on-stop hook will commit the working copy automatically, but it can only
see file paths — not what you were trying to accomplish. If you don't set a
description, the commit message will be a generic file list.

Use conventional commit types: `feat:`, `fix:`, `refactor:`, `test:`, `docs:`, `chore:`

## Project Structure

Rust Cargo workspace with 6 crates:
- `gurgeh-feed` — signed and sealed team feed protocol
- `gurgeh-schema` — data types (Session, Run, Prompt, Task, Message, etc.)
- `gurgeh-reader` — JSONL parsing, jj/git integration, run grouping, prompt extraction (`prompts.rs`, `tasks.rs`, `git.rs`, `commit.rs`)
- `gurgeh-storage` — SQLite index + filesystem session/run/prompt storage
- `gurgeh-app` — axum HTTP server, API endpoints, embedded static frontend (prompt-centric dashboard)
- `gurgeh-cli` — CLI entry point, ingest orchestration, `gurgeh commit` command

### Key concepts

- **Prompt** replaces Run as the primary review unit. A Prompt is a single human turn plus the agent's response — the natural unit of code review.
- **Task** groups file changes within a prompt by logical purpose (extracted from conversation context).
- `gurgeh commit` promotes jj snapshots to git commits, optionally splitting by task (`--per-task`).

## Testing

```bash
cargo test --workspace
```
