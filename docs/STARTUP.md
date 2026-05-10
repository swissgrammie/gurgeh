# Chronicle Startup Guide

Get Chronicle installed and configured on a developer workstation in about 10 minutes. After this guide, you can run `chronicle review` against your own repo and see the pre-push review UI. The full end-to-end flow (commit → push → MR description populated) is in [TUTORIAL.md](./TUTORIAL.md).

## What you need before you start

| Prerequisite | Why | How to verify |
|---|---|---|
| Rust 1.70+ | Chronicle is a Cargo workspace; you build the binary locally | `rustc --version` |
| `git` 2.30+ | Chronicle reads git history and parses commit trailers | `git --version` |
| `jj` (optional but recommended) | jj snapshot history is the per-task substrate Chronicle correlates | `jj --version` |
| Claude Code or another agent that writes JSONL session logs | The data Chronicle ingests | Check that `~/.claude/projects/` exists |
| GitLab access (only for `chronicle mr-update`) | The MR auto-populate step calls GitLab's REST API | Open your GitLab UI and confirm you can read MRs |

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

## Step 4 — Configure GitLab credentials (only if you'll use `chronicle mr-update`)

`chronicle mr-update` reads three environment variables. Add them to your shell rc (`~/.zshrc`, `~/.bashrc`, etc.):

```bash
export CHRONICLE_GITLAB_URL="https://gitlab.your-company.com"   # or https://gitlab.com
export CHRONICLE_GITLAB_TOKEN="glpat-xxxxxxxxxxxxxxxxxxxx"      # see step 4a below
export CHRONICLE_GITLAB_PROJECT_ID="42"                          # see step 4b below
```

Re-source your shell or open a new terminal so the vars are visible:

```bash
source ~/.zshrc
echo $CHRONICLE_GITLAB_URL
```

### 4a — Mint a Personal Access Token (PAT)

1. In GitLab UI: top-right avatar → **Edit profile** → **Access Tokens**.
2. Name it `chronicle` (or anything memorable).
3. Scope: `api` is the minimum needed (read + write merge requests).
4. Expiration: pick something reasonable (90 days). Set a calendar reminder.
5. Copy the token (starts with `glpat-`). It's shown ONCE.

The token never gets persisted to disk by Chronicle — it lives only in your shell environment.

### 4b — Find the project ID

In GitLab UI: open the repo → click the three-dot menu next to **Clone** → look for "Project ID: NNN". Or call the API:

```bash
curl -s -H "PRIVATE-TOKEN: $CHRONICLE_GITLAB_TOKEN" \
  "$CHRONICLE_GITLAB_URL/api/v4/projects?search=<repo-name>" \
  | jq '.[] | {id, path_with_namespace}'
```

Set the numeric ID as `CHRONICLE_GITLAB_PROJECT_ID`. Chronicle does NOT auto-derive this from `git remote get-url origin` — that path is best-effort only and breaks on SSH remotes, subgroups, mirrors, and renamed projects. The env var is the source of truth.

### 4c — Optional: override the upstream baseline

By default Chronicle anchors scope detection on `origin/main`. If your repo uses a different upstream branch (`origin/master`, `origin/develop`, etc.), set:

```bash
export CHRONICLE_UPSTREAM_REF="origin/develop"
```

If `origin/main` is missing or stale (forks, brand-new repos), Chronicle will give you a clear error pointing at this env var.

## Step 5 — Verify the GitLab integration

Run a smoke test that doesn't actually patch any MR. With the env vars set, this command should at least succeed at constructing the GitLab client and resolving the current branch:

```bash
chronicle-cli mr-update
```

Three possible outcomes (all are healthy depending on context):

| Output | Meaning |
|---|---|
| `Updated MR !N` plus a URL | You had Chronicle-tagged commits and an open MR; description was patched |
| `No MR exists for branch X yet.` | You have Chronicle-tagged commits but no MR; create the MR in GitLab and re-run |
| `No Chronicle-tagged commits on this branch.` | The current branch has no commits with Chronicle-Prompt trailers; run `chronicle commit` first |

If you instead get an error like `Required env var not set: CHRONICLE_GITLAB_TOKEN` or `GitLab token expired or invalid`, fix the env vars and retry.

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

**`chronicle mr-update` fails with `404 NotFound`**
Either `CHRONICLE_GITLAB_PROJECT_ID` doesn't match a project in your GitLab instance, or your token doesn't have access to it. Sanity check:

```bash
curl -s -H "PRIVATE-TOKEN: $CHRONICLE_GITLAB_TOKEN" \
  "$CHRONICLE_GITLAB_URL/api/v4/projects/$CHRONICLE_GITLAB_PROJECT_ID" \
  | jq '.path_with_namespace'
```

If that returns `null` or 404, fix the env vars.

**`chronicle mr-update` succeeds but the MR description has duplicate Chronicle blocks**
The author manually edited the MR description and removed only one of the `<!-- chronicle-start -->` / `<!-- chronicle-end -->` markers. Run `chronicle mr-init` (sub-step 5b — not yet shipped at the time of this guide) to re-insert markers, or restore the missing marker manually.

## Where to next

- [TUTORIAL.md](./TUTORIAL.md) — walk the full Approach B flow on a sample task.
- The design doc at `~/.gstack/projects/swissgrammie-chronicle/example-zrpnppvltlnq-design-*.md` is the source of truth for the wedge's scope and decisions.
- The eng review test plan at `~/.gstack/projects/swissgrammie-chronicle/example-zrpnppvltlnq-eng-review-test-plan-*.md` lists the named acceptance scenarios.

When you hit something this guide doesn't cover, file an issue with the exact command, expected output, and actual output. The wedge is small on purpose — most rough edges have known recovery paths.
