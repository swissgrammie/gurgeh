# Gurgeh Startup Guide

Get Gurgeh installed and configured on a developer workstation in about 10 minutes. After this guide, you can run `gurgeh review` against your own repo and see the pre-push review UI. The full end-to-end flow (commit → push → MR description populated) is in [TUTORIAL.md](./TUTORIAL.md).

## What you need before you start

| Prerequisite | Why | How to verify |
|---|---|---|
| Rust 1.91+ (only for Option B, build from source; the repo pins the exact toolchain via `rust-toolchain.toml`) | Gurgeh is a Cargo workspace; skip this if you use the prebuilt-binary installer | `rustc --version` |
| `git` 2.30+ | Gurgeh reads git history and parses commit trailers | `git --version` |
| `jj` (optional but recommended) | jj snapshot history is the per-turn diff substrate Gurgeh correlates — see [No jj? Here's exactly what you get](#no-jj-heres-exactly-what-you-get) | `jj --version` |
| Claude Code or another agent that writes JSONL session logs | The data Gurgeh ingests | Check that `~/.claude/projects/` exists |
| GitHub OR GitLab access (only for `gurgeh pr (formerly `mr-update`; `mr` still works)`) | The MR/PR auto-populate step calls the forge's REST API | Open your repo's web UI and confirm you can read PRs/MRs |

Gurgeh supports **both GitHub (Pull Requests) and GitLab (Merge Requests).** The backend is chosen per-repo: Gurgeh parses the `origin` remote URL automatically, and you can override it in `<repo>/.gurgeh/config.toml`. For local-only repos with no remote, the CLI prompts you once and persists the choice. Configure the env vars for whichever forges you target — you can have both sets active at once and Gurgeh picks the right one per repo.

## No jj? Here's exactly what you get

Gurgeh's core loop works on a git-only machine. The table below is the exact contract — every row is verified against the code, not aspiration. When jj is unavailable, `gurgeh ingest` tells you so with a single `note:` line on stderr (once per invocation) naming what's lost and how to get it.

| Capability | With jj | Git-only (no jj) |
|---|---|---|
| Prompt extraction (sessions grouped into prompts/runs, tasks extracted) | Yes | **Identical** — all derived from the Claude Code transcript |
| Hook capture with observed exit codes (`gurgeh hooks install`) | Yes | **Identical** — observed events come from Claude Code hooks, not jj |
| Review states (approve/reject, preserved across re-ingest) | Yes | **Identical** |
| Unexplained-change detection | Yes | **Identical** — computed from the transcript itself (files the agent changed vs. files it discussed), so it needs neither jj nor git |
| Pre-push review (`gurgeh review`): scope, prompt list, prompt-level file list, MR description | Yes | **Identical** — scope comes from git; file lists come from the transcript |
| `gurgeh commit` (promote a prompt to one git commit with Gurgeh trailers) | Yes | **Identical** — it's a plain `git add -A` + `git commit` |
| `gurgeh pr` / `pr --init` | Yes | **Identical** |
| Per-turn snapshot detail (jj change list per session/prompt) | Yes | **Lost** — no snapshots are recorded |
| Dashboard Diff and Commits panels | Populated from jj history | **Empty** — there is currently no git fallback for these panels |
| Per-task file attribution in the review UI | Files matched via task ↔ snapshot correlation | **Empty per-task file lists** (the prompt-level file list still works) |
| `gurgeh commit --per-task` (split a prompt into one commit per task) | Yes | **Fails with an error** — task splitting needs the jj snapshot ↔ task correlation |

To get the full column: install jj (<https://jj-vcs.github.io/jj/latest/install-and-setup/>), then run `jj git init --colocate` inside your existing git repo. Colocation is non-destructive — git keeps working exactly as before, and the next `gurgeh ingest` picks up snapshot detail automatically.

## Step 1 — Install Gurgeh

### Option A — Prebuilt binary (preferred)

```bash
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/swissgrammie/gurgeh/releases/latest/download/gurgeh-installer.sh | sh
```

The installer detects your platform (macOS arm64/x86_64, Linux x86_64/aarch64), downloads the matching release binary, and puts `gurgeh` on your `PATH`.

> **Private-repo caveat (Phase 0):** The repo is private during Phase 0 — this URL requires collaborator access (`gh auth`) until the public launch. Design partners: ask for access or grab a binary directly from a maintainer.

### Option B — From source (works today for anyone with repo access)

```bash
git clone https://github.com/swissgrammie/gurgeh.git
cd gurgeh
cargo install --path crates/gurgeh-cli
```

The binary lands at `~/.cargo/bin/gurgeh` (the package is named `gurgeh-cli`, but its `[[bin]]` target is `gurgeh`). If `~/.cargo/bin` isn't in your `PATH`, add it.

### Verify (either option)

```bash
gurgeh --version
gurgeh --help
```

You should see the subcommand list: `ingest`, `list`, `show`, `diff`, `serve`, `commit`, `review`, `pr`, `pr --init`, `hooks`, `version`.

## Step 2 — Run `gurgeh ingest` once

Gurgeh reads Claude Code's JSONL session transcripts from `~/.claude/projects/` and indexes them into `~/.gurgeh/`.

```bash
cd /path/to/the/repo/where/you/use/agents
gurgeh ingest
```

Expected output:

```
Scanning ~/.claude/projects/ for sessions of /path/to/the/repo
Ingested N sessions, M prompts.
```

If you've never used Claude Code in this directory, you'll see `Ingested 0 sessions, 0 prompts.` That's fine — once your agent generates a session, re-running `gurgeh ingest` picks it up.

To ingest sessions from every project (not just the current cwd):

```bash
gurgeh ingest --all
```

## Step 3 — Verify the web UI works

```bash
gurgeh review
```

This starts the server on `http://127.0.0.1:3000` and opens your browser to `/review/current`. If you have no agent work since your last git commit, the page shows a friendly empty state ("No agent work since your last git commit."). That's correct behavior — the empty state IS one of the verified scenarios.

If you want to see the dashboard instead of review mode, visit `http://127.0.0.1:3000/`.

To suppress the auto-open and just bind the server:

```bash
gurgeh review --no-open
```

In another terminal:

```bash
curl -s http://127.0.0.1:3000/api/review/current | jq '.scope'
```

You should see a JSON object with `repo_root`, `current_branch`, `upstream_ref` (defaults to `origin/main`), `unpushed_commits`, and `generated_at`. That confirms the server is up and the API contract is alive.

## Step 4 — Configure forge credentials (only if you'll use `gurgeh pr`)

`gurgeh pr` reads environment variables to talk to the forge. Set
the variables for whichever forges you target — you can have both sets active
at once and Gurgeh picks the right one per repo.

### 4a — GitHub (Pull Requests)

Set these in your shell rc (`~/.zshrc`, `~/.bashrc`, etc.):

```bash
export GITHUB_TOKEN="ghp_xxxxxxxxxxxxxxxxxxxx"               # see 4a-i
export GURGEH_GITHUB_OWNER="example"                     # repo owner
export GURGEH_GITHUB_REPO="gurgeh"                     # repo name
# Optional, only for GitHub Enterprise:
# export GURGEH_GITHUB_API_URL="https://github.example.com/api/v3"
```

**4a-i — Mint a GitHub PAT.** GitHub UI: top-right avatar → **Settings** →
**Developer settings** → **Personal access tokens** → either **Fine-grained
tokens** (preferred) or **Tokens (classic)**.

- For a fine-grained token: scope it to the specific repo and grant
  **Pull requests: Read and write**.
- For a classic token: the `repo` scope is sufficient (broader than needed,
  but simpler).
- Pick a reasonable expiration (90 days) and set a calendar reminder.
- Copy the token — it's shown ONCE. Starts with `ghp_` (classic) or
  `github_pat_` (fine-grained).

`GURGEH_GITHUB_OWNER` and `GURGEH_GITHUB_REPO` are authoritative — set
them per shell session (or use direnv) when working across multiple GitHub
repos. Gurgeh does best-effort URL parsing of `origin` but won't surprise
you with a wrong guess.

### 4b — GitLab (Merge Requests)

Set these in your shell rc:

```bash
export GURGEH_GITLAB_URL="https://gitlab.your-company.com"   # or https://gitlab.com
export GURGEH_GITLAB_TOKEN="glpat-xxxxxxxxxxxxxxxxxxxx"      # see 4b-i
export GURGEH_GITLAB_PROJECT_ID="42"                          # see 4b-ii
```

**4b-i — Mint a GitLab PAT.** GitLab UI: top-right avatar → **Edit profile**
→ **Access Tokens**.

- Name it `gurgeh` (or anything memorable).
- Scope: `api` is the minimum (read + write merge requests).
- Expiration: 90 days, calendar reminder.
- Copy the token (starts with `glpat-`). Shown ONCE.

**4b-ii — Find the project ID.** GitLab UI: open the repo → three-dot menu
next to **Clone** → look for "Project ID: NNN". Or via the API:

```bash
curl -s -H "PRIVATE-TOKEN: $GURGEH_GITLAB_TOKEN" \
  "$GURGEH_GITLAB_URL/api/v4/projects?search=<repo-name>" \
  | jq '.[] | {id, path_with_namespace}'
```

Like the GitHub side, `GURGEH_GITLAB_PROJECT_ID` is the source of truth.
URL parsing of the `origin` remote is best-effort only and breaks on SSH
remotes, subgroups, mirrors, and renamed projects.

### 4c — Re-source your shell so the vars are visible

```bash
source ~/.zshrc
echo $GITHUB_TOKEN          # or $GURGEH_GITLAB_TOKEN, depending on which you set
```

### 4d — How Gurgeh picks the backend per repo

When you run `gurgeh pr`, the resolution order is:

1. **`<repo>/.gurgeh/config.toml`** — if present and contains a
   `[remote] backend = "github" | "gitlab"` line, that wins.
2. **`git remote get-url origin`** — Gurgeh recognizes `github.com`
   (and `github.*.com` for Enterprise) as GitHub, and `gitlab.com` (and
   `gitlab.*` for self-hosted) as GitLab.
3. **Interactive prompt** — for local-only repos or unrecognized remotes,
   the CLI prompts once: "Type `github` or `gitlab`:". The answer gets
   persisted to `<repo>/.gurgeh/config.toml` so it never asks again.

The config file is a normal text file you can edit or commit:

```toml
[remote]
backend = "github"   # or "gitlab"
```

Commit it if you want every teammate cloning the repo to inherit the
choice automatically; leave it untracked (`.gurgeh/` in your global
gitignore) if you want each developer to choose for themselves.

### 4e — Optional: override the upstream baseline

By default Gurgeh anchors scope detection on `origin/main`. If your repo
uses `origin/master` or `origin/develop`:

```bash
export GURGEH_UPSTREAM_REF="origin/develop"
```

If the upstream branch is missing or stale (forks, brand-new repos),
Gurgeh will give you a clear error pointing at this env var.

## Step 5 — Verify the forge integration

Run a smoke test. With the env vars set, this command should resolve the
backend, construct the client, and either update an MR/PR or print a
friendly status:

```bash
gurgeh pr
```

Three possible outcomes (all are healthy depending on context):

| Output | Meaning |
|---|---|
| `Updated MR !N` (or `Updated PR #N`) plus a URL | You had Gurgeh-tagged commits and an open MR/PR; description was patched |
| `No MR exists for branch X yet.` | You have Gurgeh-tagged commits but no MR/PR; create one in your forge and re-run |
| `No Gurgeh-tagged commits on this branch.` | The current branch has no commits with Gurgeh-Prompt trailers; run `gurgeh commit` first |

If this is a local-only repo or the `origin` remote is something other than
GitHub or GitLab, you'll instead see:

```
This repo has no `origin` remote, so Gurgeh can't auto-detect
the forge backend. Which forge would you like Gurgeh to target?
Type `github` or `gitlab`:
```

Type your choice; Gurgeh writes it to `<repo>/.gurgeh/config.toml`
and proceeds. Subsequent invocations skip the prompt.

If you get an error like `Required env var not set: GURGEH_GITLAB_TOKEN`
(or `GITHUB_TOKEN`, etc.), fix the env vars and retry. If you get
`token expired or invalid`, mint a fresh PAT and update the env var.

## Step 6 — (Optional) Set up jj hooks

If you're using jj, add the hooks that capture intermediate snapshots. In your repo:

```bash
mkdir -p .claude/hooks
cp /path/to/gurgeh/AGENTS.md.example_hooks/on-stop.sh .claude/hooks/
cp /path/to/gurgeh/AGENTS.md.example_hooks/on-test-pass.sh .claude/hooks/
chmod +x .claude/hooks/*.sh
```

These hooks call `jj describe` and `jj new` automatically when an agent finishes a task or when tests pass. Without them, you'll only see the agent's final state, not intermediate snapshots.

(If those example hook files don't exist in this repo yet, copy from the AGENTS.md documentation — that's the canonical reference.)

## Step 7 — Turn on live capture (recommended)

In each repo where you use Claude Code:

```bash
gurgeh hooks install          # requires an existing .claude/ dir
gurgeh hooks install --create # creates .claude/ if the repo has none
```

This wires six Claude Code hook events (`SessionStart`, `UserPromptSubmit`, `PostToolUse`, `PostToolUseFailure`, `Stop`, `SessionEnd`) into `<repo>/.claude/settings.json`, each running `gurgeh hook-handler <event>`. Any hooks you already have (e.g. the jj hooks from Step 6) are preserved — install merges, and running it twice is a no-op.

What you get:

- **Real exit codes.** Bash results are captured as observed events (spooled to `~/.gurgeh/events/`), so command outcomes come from the actual exit code, not text inference. In the stored session you'll see `exit_code_source: observed`.
- **Fresh dashboard on every turn.** The `Stop` hook ingests the session the moment the agent finishes responding — no manual `gurgeh ingest` needed for hook-enabled repos.

The hooks are purely observational: they always exit 0, never write to the agent's stdout, and cannot affect your session. Capture problems are logged to `~/.gurgeh/events/errors.log` instead of interrupting anything.

Verify:

```bash
gurgeh hooks status
```

You should see all six events reported as wired. To remove only Gurgeh's entries (other hooks untouched):

```bash
gurgeh hooks uninstall
```

## Common first-time issues

**"Could not determine home directory"**
Gurgeh's storage layer looks for `$HOME`. Confirm your shell has it set: `echo $HOME`. On systems without a home directory (some containers), set `HOME` explicitly.

**"git is not available or X is not inside a git repository"**
You're running `gurgeh commit` from a directory that isn't inside a git working tree. `cd` into the repo first.

**Server starts but `/review/current` is blank**
Open the browser console (Cmd-Opt-J on macOS). If you see a network error fetching `/api/review/current`, the API endpoint failed — check the terminal where `gurgeh review` is running for an error trace. Typical cause: Gurgeh storage at `~/.gurgeh/` is empty (no `gurgeh ingest` ever ran) or `origin/main` is missing (fix with `git fetch origin`).

**`gurgeh pr` fails with `404 NotFound` (GitLab)**
Either `GURGEH_GITLAB_PROJECT_ID` doesn't match a project in your GitLab instance, or your token doesn't have access to it. Sanity check:

```bash
curl -s -H "PRIVATE-TOKEN: $GURGEH_GITLAB_TOKEN" \
  "$GURGEH_GITLAB_URL/api/v4/projects/$GURGEH_GITLAB_PROJECT_ID" \
  | jq '.path_with_namespace'
```

If that returns `null` or 404, fix the env vars.

**`gurgeh pr` fails with `404 NotFound` (GitHub)**
Either `GURGEH_GITHUB_OWNER` and `GURGEH_GITHUB_REPO` don't name a real repo, or your token doesn't have access. Sanity check:

```bash
curl -s -H "Authorization: Bearer $GITHUB_TOKEN" \
  "https://api.github.com/repos/$GURGEH_GITHUB_OWNER/$GURGEH_GITHUB_REPO" \
  | jq '.full_name'
```

If that returns `null` or 404, fix the env vars or token scope.

**Gurgeh keeps prompting me for backend each time**
The interactive prompt persists your choice to `<repo>/.gurgeh/config.toml`. If you keep getting prompted, check that the file exists and has `[remote] backend = "github"` (or `gitlab`) — maybe Gurgeh couldn't write the directory (permissions?), or you deleted the file.

**`gurgeh pr` succeeds but the MR description has duplicate Gurgeh blocks**
The author manually edited the MR description and removed only one of the `<!-- gurgeh-start -->` / `<!-- gurgeh-end -->` markers. Run `gurgeh pr --init` (sub-step 5b — not yet shipped at the time of this guide) to re-insert markers, or restore the missing marker manually.

## Where to next

- [TUTORIAL.md](./TUTORIAL.md) — walk the full Approach B flow on a sample task.
- The design doc at `~/.gstack/projects/swissgrammie-gurgeh/exampleuser-zrpnppvltlnq-design-*.md` is the source of truth for the wedge's scope and decisions.
- The eng review test plan at `~/.gstack/projects/swissgrammie-gurgeh/exampleuser-zrpnppvltlnq-eng-review-test-plan-*.md` lists the named acceptance scenarios.

When you hit something this guide doesn't cover, file an issue with the exact command, expected output, and actual output. The wedge is small on purpose — most rough edges have known recovery paths.
