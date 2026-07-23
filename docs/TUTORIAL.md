# Gurgeh Tutorial — End-to-End Flow

Walk the full Approach B flow on a real task. After this tutorial, you'll have:
- An agent-driven branch with Gurgeh-tagged commits.
- A merge request / pull request whose description carries the Gurgeh-rendered intent block.
- Calibrated expectations for what works, what's rough, and what's intentionally out of scope.

The flow is identical for GitHub (Pull Requests) and GitLab (Merge Requests). Gurgeh picks the forge per repo from the `origin` remote, or asks you once for local-only repos. Steps that diverge between forges are called out inline; everything else applies to both.

If you haven't installed and configured Gurgeh yet, do [STARTUP.md](./STARTUP.md) first.

## The flow at a glance

```
       ┌──────────────────┐
       │ Agent does work  │
       │ in jj snapshots  │
       └────────┬─────────┘
                │
                ▼
       ┌──────────────────┐         (1) gurgeh ingest
       │ gurgeh-storage│ ◀─────────────────────────────
       │   (~/.gurgeh) │
       └────────┬─────────┘
                │
                ▼
       ┌──────────────────┐         (2) gurgeh review
       │ web UI at        │ ◀─────────────────────────────
       │ /review/current  │            opens browser, you read
       └────────┬─────────┘            and edit the MR preview
                │
                ▼
       ┌──────────────────┐         (3) gurgeh commit --per-task
       │ git history with │ ◀─────────────────────────────
       │ Gurgeh-Task   │            jj snapshots → N git commits
       │ trailers         │
       └────────┬─────────┘
                │
                ▼
       ┌──────────────────┐         (4) git push
       │ remote git       │ ◀─────────────────────────────
       └────────┬─────────┘
                │
                ▼
       ┌──────────────────┐         (5) gurgeh pr (formerly `mr-update`; `mr` still works)
       │ GitLab MR with   │ ◀─────────────────────────────
       │ intent in desc   │            description spliced
       └──────────────────┘
```

## Step 0 — Set up a sample task

Pick a small change in your repo. For this tutorial we'll add a single file. In a working directory that is BOTH a git repo AND a jj repo (`jj git init --colocate .` if it's not yet):

```bash
git checkout -b feat/gurgeh-tutorial-example
```

Now run an agent on a small task, e.g.:

> "Add a file `docs/HELLO_GURGEH.md` containing a one-paragraph description of what Gurgeh does. Then add a second file `docs/SAMPLE_TASK.md` describing this tutorial task. Each file gets its own task in the agent's todo list."

Tell the agent to use `TodoWrite` (Claude Code) so Gurgeh picks up two distinct tasks, not one. After the agent finishes:

```bash
ls docs/
# HELLO_GURGEH.md  SAMPLE_TASK.md  STARTUP.md  TUTORIAL.md ...

jj log -r 'trunk()..@' --no-graph -T 'change_id.short() ++ " " ++ description.first_line() ++ "\n"' | head
# Should show 1-2 jj snapshots from the agent's work
```

## Step 1 — `gurgeh ingest`

```bash
gurgeh ingest
```

Output:

```
Scanning ~/.claude/projects/ for sessions of /path/to/repo
Ingested 1 sessions, 1 prompts.
```

Gurgeh has read the JSONL transcript, extracted tasks (via TodoWrite calls), and correlated jj snapshots to those tasks by timestamp. Verify:

```bash
gurgeh list --sessions | head
gurgeh list | head
```

You should see one prompt with task count 2.

## Step 2 — `gurgeh review`

```bash
gurgeh review
```

A browser window opens at `http://127.0.0.1:3000/review/current`. You should see:

- **Scope banner** at the top: branch name, upstream baseline (`origin/main`), commit count (currently 0 because we haven't run `gurgeh commit` yet, so the prompt is "uncommitted agent work").
- **Original prompt** in a quoted block, verbatim.
- **Tasks** with completion status icons.
- **Files changed** with line counts.
- **Proposed MR description** preview — markdown that will be spliced into the GitLab MR description on `pr`.
- **Two action buttons** at the bottom: "Mark understood" (no-op placeholder for the wedge — it just shows a confirmation toast) and "Run gurgeh commit" (shows a copyable command sequence in a popover).

Take 2 minutes here. Read what the agent did. Click "Mark understood" once when you've actually understood the changes (the toast confirms; no state changes). Edit the proposed MR description if you want — though heads up: in this iteration, edits in the UI are not persisted (that's sub-step 5b). The MR description gets re-rendered fresh by `gurgeh pr`.

Click "Run gurgeh commit." A popover shows you something like:

```
gurgeh commit --prompt 7e1a... --per-task
gurgeh pr    # after git push
```

Copy the first command into your terminal. Don't run `gurgeh pr` yet.

## Step 3 — `gurgeh commit --per-task`

In your terminal:

```bash
gurgeh commit --prompt <prompt-uuid> --per-task
```

Output:

```
Created 2 per-task commits.
Latest: a9f3d28
Prompt 7e1a... linked to the most recent commit.
```

Verify the git history:

```bash
git log --format="%h %s" -3
# a9f3d28 Add SAMPLE_TASK.md
# c4b1f17 Add HELLO_GURGEH.md
# (and the previous trunk commit before this branch)

git log -1 --format="%B" a9f3d28
# Add SAMPLE_TASK.md
#
# Gurgeh-Prompt: 7e1a8d9c-...
# Gurgeh-Session: 4f5b2e3a-...
# Gurgeh-Task: 8c2f1a7b-...
```

Each commit:
- Has its own task name as the subject (the agent's task title).
- Has `Gurgeh-Prompt`, `Gurgeh-Session`, and `Gurgeh-Task` trailers.
- Contains only the files that task actually touched.

If you see "tasks overlap on these files" instead, the agent's tasks both modified the same file. Per the engineering review's AM-04 decision, Gurgeh aborts rather than corrupting history. Re-run without `--per-task` for a single combined commit.

## Step 4 — `git push` and create the MR/PR

```bash
git push -u origin feat/gurgeh-tutorial-example
```

Now create the merge request / pull request:

- **GitLab:** open the **Merge Requests** page for the project and click **New merge request**. Set source = your branch, target = main (or your upstream). Submit. You can shortcut with a push option:

  ```bash
  git push -u origin feat/gurgeh-tutorial-example \
    -o merge_request.create \
    -o merge_request.target=main
  ```

- **GitHub:** open the **Pull Requests** page for the repo and click **New pull request**. Set base = main (or your upstream), compare = your branch. Submit. Or use the `gh` CLI:

  ```bash
  gh pr create --base main --head feat/gurgeh-tutorial-example --fill
  ```

Either way, the MR/PR exists with whatever description the forge auto-fills (often blank or a copy of the latest commit message). The next step replaces it with Gurgeh's intent block.

## Step 5 — `gurgeh pr`

```bash
gurgeh pr
```

On first run in a given repo, if the `origin` remote isn't recognized (or there's no remote), Gurgeh prompts you:

```
This repo has no `origin` remote, so Gurgeh can't auto-detect
the forge backend. Which forge would you like Gurgeh to target?
Type `github` or `gitlab`:
```

Type your choice; Gurgeh writes it to `.gurgeh/config.toml` for future runs. For repos pointing at `github.com` or a `gitlab.*` host, no prompt fires — Gurgeh picks the right backend automatically.

Output for GitLab:

```
Updated MR !42
  https://gitlab.your-company.com/group/repo/-/merge_requests/42
```

Output for GitHub:

```
Updated MR !17
  https://github.com/heirloom/gurgeh/pull/17
```

(The CLI says `MR !N` for both forges right now — same internal type. The URL tells you which forge. A future iteration may say `PR #N` for GitHub specifically.)

Open the URL. The MR/PR description now contains a marker-bounded block:

```markdown
<!-- gurgeh-start: do not edit between these markers; gurgeh will overwrite -->

## Intent (Gurgeh)

**Original prompt(s):**
> Add a file docs/HELLO_GURGEH.md containing a one-paragraph description of
> what Gurgeh does. Then add a second file docs/SAMPLE_TASK.md describing
> this tutorial task. Each file gets its own task in the agent's todo list.

**Tasks completed:**
- [x] Add HELLO_GURGEH.md — created docs/HELLO_GURGEH.md
- [x] Add SAMPLE_TASK.md — created docs/SAMPLE_TASK.md

**Files changed:** 2 files, +18 lines added, +0 lines removed
- `docs/HELLO_GURGEH.md` — (no rationale extracted)
- `docs/SAMPLE_TASK.md` — (no rationale extracted)

`Gurgeh-Prompt: 7e1a8d9c-...`
`Gurgeh-Session: 4f5b2e3a-...`
`Gurgeh-Generated-At: 2026-05-10T11:30:00Z`

<!-- gurgeh-end -->
```

Anything you'd written in the MR description outside the markers is preserved. If a teammate edits the description and adds a `## Reviewer notes` section after the `<!-- gurgeh-end -->` marker, those notes survive every subsequent `gurgeh pr`.

## What just happened

You took agent-generated code from "the working tree" all the way to "intent visible to the reviewer in the merge/pull request description," with these durable artifacts:

| Layer | Artifact | Where to look |
|---|---|---|
| Conversation | Claude Code JSONL transcript | `~/.claude/projects/<hash>/<session>.jsonl` |
| Indexed Gurgeh data | Prompt + Tasks + JjChanges | `~/.gurgeh/prompts/<hash>/<id>.json` and `index.db` |
| Per-task git commits | Trailers identify which prompt and task | `git log --format=%B` |
| Forge backend choice | `[remote] backend = "github" \| "gitlab"` | `<repo>/.gurgeh/config.toml` |
| PR/MR description | Marker-bounded intent block | the GitHub PR page OR the GitLab MR page |

The reviewer (on either forge) now has the original prompt, the task breakdown, and the file rationale right next to the diff. Whether they read it is a culture problem, not a tooling one — but at least they have something worth reading.

## Multi-repo workspaces

Sessions don't have to start inside a single repo. If you keep several clones
under one directory (say `~/work/` holding a dozen repos) and start Claude
Code sessions at that directory, gurgeh discovers which repos each prompt
actually touched — from the changed files themselves, no configuration — and
captures per-repo jj snapshots. `gurgeh show` prints a `Repos: a, b` line for
multi-repo prompts, `gurgeh diff` sections the output per repo, and the
dashboard tags snapshots with repo chips.

One-command setup for a workspace directory:

```bash
scripts/install-workspace.sh ~/work          # add --dry-run to preview
```

It installs capture hooks at the workspace root and in every clone, colocates
each clone with jj (`jj git init --colocate` — local-only, git untouched,
reversible by deleting `.jj/`), and adds `.claude/ .gurgeh/ .jj/` to each
clone's `.git/info/exclude` so your `git status` stays clean. Re-run it any
time; it's idempotent and picks up new clones.

Note: `gurgeh commit`/`pr`/`review` are still single-repo — a multi-repo
prompt refuses to commit and names the repos it touched instead.

**Git worktrees.** Linked worktrees (`.git` as a file, the shape agent tools
create for isolated conversations) are recognized as repo roots. A session
that *enters* a worktree mid-conversation keeps its project identity and its
capture hooks. A conversation *started inside* a fresh worktree gets its own
project, and hooks fire only if the worktree contains `.claude/settings.json`
(workspace-installed hook files are untracked, so a fresh checkout won't have
them — `gurgeh ingest --all` recovers those sessions retroactively). Per-turn
jj diffs need the worktree colocated: `jj git init --colocate` works inside a
worktree too.

## What this iteration intentionally does NOT do

These are bookmarked in `TODOS.md` (in the repo root) for future iterations:

- **`gurgeh review` UI edits to the MR description aren't persisted yet** (sub-step 5b). Edit in the GitLab UI after `gurgeh pr` runs, OUTSIDE the markers; those edits survive.
- **No post-push hook** that auto-runs `pr`. The explicit-command flow per the design doc's Open Question 3.
- **No auto-create MR** when GitLab returns "no MR for this branch." Gurgeh prints a friendly message; you create the MR manually and re-run.
- **No `gurgeh pr --init`** to recover from manually-deleted markers. The error message points at the future command; for now, restore markers manually.
- **No "Mark understood" attestation persistence.** The button shows a toast; nothing is recorded in git or storage.
- **Manual-only changes** (uncommitted edits with no agent context) don't appear as a separate review section. They're not surfaced today.

## Failure modes you might hit

**`No Gurgeh-tagged commits on this branch.`**
You ran `gurgeh pr` before `gurgeh commit`. Order: `gurgeh commit` → `git push` → `gurgeh pr`.

**`No MR exists for branch X yet.`**
Push happened but no MR/PR was created. GitLab: use `-o merge_request.create` on push or open the New MR page manually. GitHub: use `gh pr create --fill` or open the New PR page manually. Then re-run.

**`token expired or invalid`**
The relevant token env var is missing or expired. Re-mint a PAT in your forge and update either `GITHUB_TOKEN` or `GURGEH_GITLAB_TOKEN` (whichever this repo targets).

**Gurgeh keeps asking which forge to use**
The interactive prompt persists your answer to `<repo>/.gurgeh/config.toml`. If it keeps asking, the file isn't being written — check directory permissions, or open the file and confirm it contains `[remote] backend = "github"` (or `"gitlab"`).

## When things go sideways: the queue + recovery commands

Two situations Gurgeh handles gracefully without making you re-run `gurgeh commit`:

**The forge was unreachable.** Run `gurgeh pr`, see a network error. Gurgeh has automatically queued the description in its SQLite store. Later, when the forge is back:

```bash
gurgeh pr --retry
```

drains the queue and tries each pending update against the forge.

**You pushed before creating the MR/PR.** First run of `gurgeh pr` returns `No MR/PR exists for branch X yet.` Gurgeh queues the description anyway. Create the MR/PR in your forge, then:

```bash
gurgeh pr --retry
```

picks up where you left off.

**Inspect what's queued.**

```bash
gurgeh pr --status
```

prints a small table:

```
1 pending MR/PR update:

  MR on branch `feat/x`
    created at:  2026-05-11T10:00:00Z
    last try:    2026-05-11T11:30:00Z (attempt #2)
    last error:  GitLab 503

Run `gurgeh pr --retry` to retry these against the forge.
```

When the queue is empty:

```
No pending MR/PR updates queued for this repo. ✓
```

**Reviewer deleted the markers.** If someone edits the MR/PR description in the forge UI and removes one of `<!-- gurgeh-start -->` or `<!-- gurgeh-end -->`, the next `gurgeh pr` aborts with a clear error. Recovery:

```bash
gurgeh pr --init
```

inserts a fresh empty marker pair into the description, preserving any author content. Then run `gurgeh pr` again to refill the Gurgeh section.

**`MR description marker error: corrupted`**
You (or a teammate) deleted one of the `<!-- gurgeh-start -->` / `<!-- gurgeh-end -->` markers in the GitLab UI. Restore the missing marker by editing the description (paste the marker line back) and re-run `gurgeh pr`. Sub-step 5b's `gurgeh pr --init` automates this.

**`tasks overlap on these files`**
Two of the agent's tasks both modified the same file. Per the engineering review's AM-04 decision, `gurgeh commit --per-task` refuses to silently corrupt history. Re-run without `--per-task` for a single combined commit, or have the agent split work so tasks don't share files.

**`no upstream baseline available; run \`git fetch origin\``**
Your local `origin/main` is missing or stale. Run `git fetch origin`, or set `GURGEH_UPSTREAM_REF` to whatever upstream branch your repo actually uses.

## After this tutorial — the cold-watch ask

If you're the volunteer for the cold-watch session: thank you. The thing the design doc cares about most is whether you reach for `gurgeh review` again on your NEXT agent task without being reminded. There's no metric for that beyond "did you actually do it." When you next have an agent generate code on a real PR, try the flow without re-reading this tutorial. Note where you stumble. Tell the CTO.

The wedge is small on purpose. Everything past this is iteration.
