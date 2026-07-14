# Multi-repo workspace sessions — design

**Status:** APPROVED (founder, 2026-07-14, session "gurgehheirloomx")
**Linear:** ITW-62 (capture), ITW-63 (viewing), ITW-64 (action guard rails), ITW-65 (install script)

## Problem

A Claude Code session started in a *workspace directory* — a plain directory
containing many git clones (concrete case: `~/Downloads/heirloomx`, 17 clones
plus loose files) — touches files in several repos in one session. Gurgeh
today assumes one repo root per session, and that root is the session `cwd`
verbatim (`jsonl.rs` sets `session.repo_root = cwd`; no upward or downward
repo discovery exists anywhere). Consequences:

- jj/git snapshot queries run against the non-repo workspace root and find
  nothing; changes inside the sub-repos are invisible to the diff view.
- `prompt.repo_root` inherits the first session's cwd; `gurgeh diff`,
  `gurgeh show`, and the dashboard aggregate against that single root.
- `gurgeh commit` would `git add -A` in the workspace root; `pr`/`review`
  resolve one root.

The v2 design scoped this out ("one project = one repo"). This design lifts
the restriction for **capture and viewing**. Action commands stay
single-repo in phase 1 and instead learn to refuse crisply (ITW-64).

## Decisions (founder, 2026-07-14)

1. **Fidelity:** full per-repo diffs for multi-repo sessions (not file lists).
2. **Snapshot mechanism:** jj colocation (`jj git init --colocate`) in every
   workspace clone, applied by the install script. No git-only snapshot
   fallback is built.
3. **Scope:** viewing only. `commit`/`pr`/`review` remain single-repo.

## Design

### Discovery, not configuration

Repo roots are derived **from the changed files themselves** at ingest time.
For each file path a session touched (`session.files_changed`, whose paths
are the absolute paths from Write/Edit tool inputs), walk upward to the
nearest ancestor directory containing `.jj` or `.git`. The set of unique
roots — plus the root enclosing the session `cwd`, when one exists — is the
session's `repo_roots`.

Why not a workspace manifest: nothing to maintain, handles the agent
`cd`-ing anywhere, handles new clones appearing, and degrades exactly like
today for files outside any repo (transcript-only fidelity, the "no repo"
bucket).

Known limitation (documented, accepted): changes made purely via Bash side
effects (e.g. a build script writing into a repo no Write/Edit touched) do
not contribute discovery paths. The `cwd` fallback covers the single-repo
case; a workspace-child scan was rejected because attributing unrelated
commits from untouched repos is worse than missing this edge.

### Capture (ITW-62)

- `gurgeh-schema`:
  - `JjChange.repo_root: Option<String>` — additive, `serde(default)`.
    `None` = legacy data; readers fall back to the owning
    session/prompt `repo_root`.
  - `Session.repo_roots: Vec<String>` and `Prompt.repo_roots: Vec<String>` —
    additive, `serde(default)`, sorted + deduped. Empty = legacy/undiscovered.
  - `Session.repo_root` (the cwd) is **unchanged** — project identity,
    UUIDv5 derivation, scoping, and action commands are untouched.
- `gurgeh-reader/src/workspace.rs` (new): `discover_repo_roots(cwd, files)`
  — pure-ish (filesystem stat only), per-directory memoized upward walk.
- `gurgeh-reader/src/jj.rs`: `merge_jj_into_sessions` becomes multi-root:
  per session, discover roots; per root (jj-status memoized per merge call),
  run the existing `extract_session_changes` window query; tag each
  extracted change with its root; concatenate sorted by timestamp.
  Returned `JjStatus` aggregates across probed roots for the degradation
  nudge: `BinaryMissing` > `NotAJjRepo` > `Available` (any missing binary
  wins; any non-jj root still nudges colocation; all-available is silent).
  No roots discovered → probe the project path, exactly today's behavior.
- `gurgeh-reader/src/prompts.rs`: `prompt.repo_roots` = union of member
  sessions' `repo_roots`; `jj_snapshots` carry their tags through.

Single-repo sessions are a strict subset: discovery finds exactly the one
root, tags match the session `repo_root`'s repo, existing behavior and
existing tests unchanged.

### Viewing (ITW-63)

Diff aggregation groups a prompt's `jj_snapshots` by `repo_root` (legacy
`None` → prompt `repo_root`) and runs the existing per-repo aggregation once
per group. Dashboard, `gurgeh show`, and `gurgeh diff` render per-repo
sections labeled with the repo directory name; single-root prompts render
without grouping chrome.

### Action guard rails (ITW-64)

`commit`/`pr`/`review` detect `prompt.repo_roots.len() > 1` (or a non-repo
resolved root) and refuse with an error naming the touched repos and the
per-repo escape hatch, instead of operating on the wrong root.

### Install script (ITW-65)

`scripts/install-workspace.sh <workspace-dir>` — idempotent, `--dry-run`:

1. Preflight: `gurgeh` and `jj` on PATH.
2. Workspace root: `gurgeh hooks install --create`.
3. Each immediate child with `.git/`: `jj git init --colocate` (skip if
   `.jj/` exists), `gurgeh hooks install --create`, and append `.claude/`,
   `.gurgeh/`, `.jj/` to `.git/info/exclude` so the work clones' `git
   status` stays clean and nothing gurgeh-related can be pushed upstream.

## Compatibility

- All schema additions are `serde(default)` — existing stored JSON loads
  unchanged; no migration.
- `project_path` semantics unchanged; the workspace root is simply a project
  whose sessions carry multiple discovered roots.
- The SQLite index schema is untouched (no new filter columns needed in
  phase 1).
