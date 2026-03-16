# Chronicle — Claude Code Project Instructions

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

Rust Cargo workspace with 5 crates:
- `chronicle-schema` — data types (Session, Run, Message, etc.)
- `chronicle-reader` — JSONL parsing, jj integration, run grouping
- `chronicle-storage` — SQLite index + filesystem session/run storage
- `chronicle-app` — axum HTTP server, API endpoints, embedded static frontend
- `chronicle-cli` — CLI entry point, ingest orchestration

## Testing

```bash
cargo test --workspace
```
