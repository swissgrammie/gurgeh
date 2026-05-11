# Chronicle Startup Guide

Get Chronicle installed and configured on a developer workstation in about 10 minutes. After this guide, you can run `chronicle review` against your own repo and see the pre-push review UI. The full end-to-end flow (commit → push → MR description populated) is in [TUTORIAL.md](./TUTORIAL.md).

## What you need before you start

| Prerequisite | Why | How to verify |
|---|---|---|
| Rust 1.70+ | Chronicle is a Cargo workspace; you build the binary locally | `rustc --version` |
| `git` 2.30+ | Chronicle reads git history and parses commit trailers | `git --version` |
| `jj` (optional but recommended) | jj snapshot history is the per-task substrate Chronicle correlates | `jj --version` |
| Claude Code or another agent that writes JSONL session logs | The data Chronicle ingests | Check that `~/.claude/projects/` exists |
| GitHub OR GitLab access (only for `chronicle mr-update`) | The MR/PR auto-populate step calls the forge's REST API | Open your repo's web UI and confirm you can read PRs/MRs |

Chronicle supports **both GitHub (Pull Requests) and GitLab (Merge Requests).** The backend is chosen per-repo: Chronicle parses the `origin` remote URL automatically, and you can override it in `<repo>/.chronicle/config.toml`. For local-only repos with no remote, the CLI prompts you once and persists the choice. Configure the env vars for whichever forges you target — you can have both sets active at once and Chronicle picks the right one per repo.

If `jj` isn't installed, Chronicle still works — it just won't have snapshot-level detail in the conversation view. Snapshots come from jj hooks (`on-stop.sh`, `on-test-pass.sh`); without them, you only see git commits.

## Step 1 — Build and install Chronicle

```bash
git clone <your-fork-or-this-repo> chronicle
cd chronicle
cargo install --path crates/chronicle-cli
```

The binary lands at `~/.cargo/bin/chronicle-cli`. If `~/.cargo/bin` isn't in your `PATH`, add it. Verify:

```bash
chronicle-cli --version
chronicle-cli --help
```

You should see the subcommand list: `ingest`, `list`, `show`, `diff`, `serve`, `commit`, `review`, `mr-update`, `version`.

> Tip: `cargo install` puts the binary in `~/.cargo/bin/` named after the package (`chronicle-cli`). You can `alias chronicle=chronicle-cli` in your shell rc to type `chronicle review` instead of `chronicle-cli review`. The rest of this guide uses `chronicle`.

## Step 2 — Run `chronicle ingest` once

Chronicle reads Claude Code's JSONL session transcripts from `~/.claude/projects/` and indexes them into `~/.chronicle/`.

```bash
cd /path/to/the/repo/where/you/use/agents
chronicle ingest
```

Expected output:

```
Scanning ~/.claude/projects/ for sessions of /path/to/the/repo
Ingested N sessions, M prompts.
```

If you've never used Claude Code in this directory, you'll see `Ingested 0 sessions, 0 prompts.` That's fine — once your agent generates a session, re-running `chronicle ingest` picks it up.

To ingest sessions from every project (not just the current cwd):

```bash
chronicle ingest --all
```

## Step 3 — Verify the web UI works

```bash
chronicle review
```

This starts the server on `http://127.0.0.1:3000` and opens your browser to `/review/current`. If you have no agent work since your last git commit, the page shows a friendly empty state ("No agent work since your last git commit."). That's correct behavior — the empty state IS one of the verified scenarios.

If you want to see the dashboard instead of review mode, visit `http://127.0.0.1:3000/`.

To suppress the auto-open and just bind the server:

```bash
chronicle review --no-open
```

In another terminal:

```bash
curl -s http://127.0.0.1:3000/api/review/current | jq '.scope'
```

You should see a JSON object with `repo_root`, `current_branch`, `upstream_ref` (defaults to `origin/main`), `unpushed_commits`, and `generated_at`. That confirms the server is up and the API contract is alive.

## Step 4 — Configure forge credentials (only if you'll use `chronicle mr-update`)

`chronicle mr-update` reads environment variables to talk to the forge. Set
the variables for whichever forges you target — you can have both sets active
at once and Chronicle picks the right one per repo.

### 4a — GitHub (Pull Requests)

Set these in your shell rc (`~/.zshrc`, `~/.bashrc`, etc.):

```bash
export GITHUB_TOKEN="ghp_xxxxxxxxxxxxxxxxxxxx"               # see 4a-i
export CHRONICLE_GITHUB_OWNER="heirloom"                     # repo owner
export CHRONICLE_GITHUB_REPO="chronicle"                     # repo name
# Optional, only for GitHub Enterprise:
# export CHRONICLE_GITHUB_API_URL="https://github.example.com/api/v3"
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

`CHRONICLE_GITHUB_OWNER` and `CHRONICLE_GITHUB_REPO` are authoritative — set
them per shell session (or use direnv) when working across multiple GitHub
repos. Chronicle does best-effort URL parsing of `origin` but won't surprise
you with a wrong guess.

### 4b — GitLab (Merge Requests)

Set these in your shell rc:

```bash
export CHRONICLE_GITLAB_URL="https://gitlab.your-company.com"   # or https://gitlab.com
export CHRONICLE_GITLAB_TOKEN="glpat-xxxxxxxxxxxxxxxxxxxx"      # see 4b-i
export CHRONICLE_GITLAB_PROJECT_ID="42"                          # see 4b-ii
```

**4b-i — Mint a GitLab PAT.** GitLab UI: top-right avatar → **Edit profile**
→ **Access Tokens**.

- Name it `chronicle` (or anything memorable).
- Scope: `api` is the minimum (read + write merge requests).
- Expiration: 90 days, calendar reminder.
- Copy the token (starts with `glpat-`). Shown ONCE.

**4b-ii — Find the project ID.** GitLab UI: open the repo → three-dot menu
next to **Clone** → look for "Project ID: NNN". Or via the API:

```bash
curl -s -H "PRIVATE-TOKEN: $CHRONICLE_GITLAB_TOKEN" \
  "$CHRONICLE_GITLAB_URL/api/v4/projects?search=<repo-name>" \
  | jq '.[] | {id, path_with_namespace}'
```

Like the GitHub side, `CHRONICLE_GITLAB_PROJECT_ID` is the source of truth.
URL parsing of the `origin` remote is best-effort only and breaks on SSH
remotes, subgroups, mirrors, and renamed projects.

### 4c — Re-source your shell so the vars are visible

```bash
source ~/.zshrc
echo $GITHUB_TOKEN          # or $CHRONICLE_GITLAB_TOKEN, depending on which you set
```

### 4d — How Chronicle picks the backend per repo

When you run `chronicle mr-update`, the resolution order is:

1. **`<repo>/.chronicle/config.toml`** — if present and contains a
   `[remote] backend = "github" | "gitlab"` line, that wins.
2. **`git remote get-url origin`** — Chronicle recognizes `github.com`
   (and `github.*.com` for Enterprise) as GitHub, and `gitlab.com` (and
   `gitlab.*` for self-hosted) as GitLab.
3. **Interactive prompt** — for local-only repos or unrecognized remotes,
   the CLI prompts once: "Type `github` or `gitlab`:". The answer gets
   persisted to `<repo>/.chronicle/config.toml` so it never asks again.

The config file is a normal text file you can edit or commit:

```toml
[remote]
backend = "github"   # or "gitlab"
```

Commit it if you want every teammate cloning the repo to inherit the
choice automatically; leave it untracked (`.chronicle/` in your global
gitignore) if you want each developer to choose for themselves.

### 4e — Optional: override the upstream baseline

By default Chronicle anchors scope detection on `origin/main`. If your repo
uses `origin/master` or `origin/develop`:

```bash
export CHRONICLE_UPSTREAM_REF="origin/develop"
```

If the upstream branch is missing or stale (forks, brand-new repos),
Chronicle will give you a clear error pointing at this env var.

## Step 5 — Verify the forge integration

Run a smoke test. With the env vars set, this command should resolve the
backend, construct the client, and either update an MR/PR or print a
friendly status:

```bash
chronicle mr-update
```

Three possible outcomes (all are healthy depending on context):

| Output | Meaning |
|---|---|
| `Updated MR !N` (or `Updated PR #N`) plus a URL | You had Chronicle-tagged commits and an open MR/PR; description was patched |
| `No MR exists for branch X yet.` | You have Chronicle-tagged commits but no MR/PR; create one in your forge and re-run |
| `No Chronicle-tagged commits on this branch.` | The current branch has no commits with Chronicle-Prompt trailers; run `chronicle commit` first |

If this is a local-only repo or the `origin` remote is something other than
GitHub or GitLab, you'll instead see:

```
This repo has no `origin` remote, so Chronicle can't auto-detect
the forge backend. Which forge would you like Chronicle to target?
Type `github` or `gitlab`:
```

Type your choice; Chronicle writes it to `<repo>/.chronicle/config.toml`
and proceeds. Subsequent invocations skip the prompt.

If you get an error like `Required env var not set: CHRONICLE_GITLAB_TOKEN`
(or `GITHUB_TOKEN`, etc.), fix the env vars and retry. If you get
`token expired or invalid`, mint a fresh PAT and update the env var.

## Step 6 — (Optional) Set up jj hooks

If you're using jj, add the hooks that capture intermediate snapshots. In your repo:

```bash
mkdir -p .claude/hooks
cp /path/to/chronicle/AGENTS.md.example_hooks/on-stop.sh .claude/hooks/
cp /path/to/chronicle/AGENTS.md.example_hooks/on-test-pass.sh .claude/hooks/
chmod +x .claude/hooks/*.sh
```

These hooks call `jj describe` and `jj new` automatically when an agent finishes a task or when tests pass. Without them, you'll only see the agent's final state, not intermediate snapshots.

(If those example hook files don't exist in this repo yet, copy from the AGENTS.md documentation — that's the canonical reference.)

## Common first-time issues

**"Could not determine home directory"**
Chronicle's storage layer looks for `$HOME`. Confirm your shell has it set: `echo $HOME`. On systems without a home directory (some containers), set `HOME` explicitly.

**"git is not available or X is not inside a git repository"**
You're running `chronicle commit` from a directory that isn't inside a git working tree. `cd` into the repo first.

**Server starts but `/review/current` is blank**
Open the browser console (Cmd-Opt-J on macOS). If you see a network error fetching `/api/review/current`, the API endpoint failed — check the terminal where `chronicle review` is running for an error trace. Typical cause: Chronicle storage at `~/.chronicle/` is empty (no `chronicle ingest` ever ran) or `origin/main` is missing (fix with `git fetch origin`).

**`chronicle mr-update` fails with `404 NotFound` (GitLab)**
Either `CHRONICLE_GITLAB_PROJECT_ID` doesn't match a project in your GitLab instance, or your token doesn't have access to it. Sanity check:

```bash
curl -s -H "PRIVATE-TOKEN: $CHRONICLE_GITLAB_TOKEN" \
  "$CHRONICLE_GITLAB_URL/api/v4/projects/$CHRONICLE_GITLAB_PROJECT_ID" \
  | jq '.path_with_namespace'
```

If that returns `null` or 404, fix the env vars.

**`chronicle mr-update` fails with `404 NotFound` (GitHub)**
Either `CHRONICLE_GITHUB_OWNER` and `CHRONICLE_GITHUB_REPO` don't name a real repo, or your token doesn't have access. Sanity check:

```bash
curl -s -H "Authorization: Bearer $GITHUB_TOKEN" \
  "https://api.github.com/repos/$CHRONICLE_GITHUB_OWNER/$CHRONICLE_GITHUB_REPO" \
  | jq '.full_name'
```

If that returns `null` or 404, fix the env vars or token scope.

**Chronicle keeps prompting me for backend each time**
The interactive prompt persists your choice to `<repo>/.chronicle/config.toml`. If you keep getting prompted, check that the file exists and has `[remote] backend = "github"` (or `gitlab`) — maybe Chronicle couldn't write the directory (permissions?), or you deleted the file.

**`chronicle mr-update` succeeds but the MR description has duplicate Chronicle blocks**
The author manually edited the MR description and removed only one of the `<!-- chronicle-start -->` / `<!-- chronicle-end -->` markers. Run `chronicle mr-init` (sub-step 5b — not yet shipped at the time of this guide) to re-insert markers, or restore the missing marker manually.

## Where to next

- [TUTORIAL.md](./TUTORIAL.md) — walk the full Approach B flow on a sample task.
- The design doc at `~/.gstack/projects/swissgrammie-chronicle/example-zrpnppvltlnq-design-*.md` is the source of truth for the wedge's scope and decisions.
- The eng review test plan at `~/.gstack/projects/swissgrammie-chronicle/example-zrpnppvltlnq-eng-review-test-plan-*.md` lists the named acceptance scenarios.

When you hit something this guide doesn't cover, file an issue with the exact command, expected output, and actual output. The wedge is small on purpose — most rough edges have known recovery paths.
