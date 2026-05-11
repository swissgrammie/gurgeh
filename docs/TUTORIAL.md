# Chronicle Tutorial — End-to-End Flow

Walk the full Approach B flow on a real task. After this tutorial, you'll have:
- An agent-driven branch with Chronicle-tagged commits.
- A merge request / pull request whose description carries the Chronicle-rendered intent block.
- Calibrated expectations for what works, what's rough, and what's intentionally out of scope.

The flow is identical for GitHub (Pull Requests) and GitLab (Merge Requests). Chronicle picks the forge per repo from the `origin` remote, or asks you once for local-only repos. Steps that diverge between forges are called out inline; everything else applies to both.

If you haven't installed and configured Chronicle yet, do [STARTUP.md](./STARTUP.md) first.

## The flow at a glance

```
       ┌──────────────────┐
       │ Agent does work  │
       │ in jj snapshots  │
       └────────┬─────────┘
                │
                ▼
       ┌──────────────────┐         (1) chronicle ingest
       │ chronicle-storage│ ◀─────────────────────────────
       │   (~/.chronicle) │
       └────────┬─────────┘
                │
                ▼
       ┌──────────────────┐         (2) chronicle review
       │ web UI at        │ ◀─────────────────────────────
       │ /review/current  │            opens browser, you read
       └────────┬─────────┘            and edit the MR preview
                │
                ▼
       ┌──────────────────┐         (3) chronicle commit --per-task
       │ git history with │ ◀─────────────────────────────
       │ Chronicle-Task   │            jj snapshots → N git commits
       │ trailers         │
       └────────┬─────────┘
                │
                ▼
       ┌──────────────────┐         (4) git push
       │ remote git       │ ◀─────────────────────────────
       └────────┬─────────┘
                │
                ▼
       ┌──────────────────┐         (5) chronicle mr-update
       │ GitLab MR with   │ ◀─────────────────────────────
       │ intent in desc   │            description spliced
       └──────────────────┘
```

## Step 0 — Set up a sample task

Pick a small change in your repo. For this tutorial we'll add a single file. In a working directory that is BOTH a git repo AND a jj repo (`jj git init --colocate .` if it's not yet):

```bash
git checkout -b feat/chronicle-tutorial-example
```

Now run an agent on a small task, e.g.:

> "Add a file `docs/HELLO_CHRONICLE.md` containing a one-paragraph description of what Chronicle does. Then add a second file `docs/SAMPLE_TASK.md` describing this tutorial task. Each file gets its own task in the agent's todo list."

Tell the agent to use `TodoWrite` (Claude Code) so Chronicle picks up two distinct tasks, not one. After the agent finishes:

```bash
ls docs/
# HELLO_CHRONICLE.md  SAMPLE_TASK.md  STARTUP.md  TUTORIAL.md ...

jj log -r 'trunk()..@' --no-graph -T 'change_id.short() ++ " " ++ description.first_line() ++ "\n"' | head
# Should show 1-2 jj snapshots from the agent's work
```

## Step 1 — `chronicle ingest`

```bash
chronicle ingest
```

Output:

```
Scanning ~/.claude/projects/ for sessions of /path/to/repo
Ingested 1 sessions, 1 prompts.
```

Chronicle has read the JSONL transcript, extracted tasks (via TodoWrite calls), and correlated jj snapshots to those tasks by timestamp. Verify:

```bash
chronicle list --sessions | head
chronicle list | head
```

You should see one prompt with task count 2.

## Step 2 — `chronicle review`

```bash
chronicle review
```

A browser window opens at `http://127.0.0.1:3000/review/current`. You should see:

- **Scope banner** at the top: branch name, upstream baseline (`origin/main`), commit count (currently 0 because we haven't run `chronicle commit` yet, so the prompt is "uncommitted agent work").
- **Original prompt** in a quoted block, verbatim.
- **Tasks** with completion status icons.
- **Files changed** with line counts.
- **Proposed MR description** preview — markdown that will be spliced into the GitLab MR description on `mr-update`.
- **Two action buttons** at the bottom: "Mark understood" (no-op placeholder for the wedge — it just shows a confirmation toast) and "Run chronicle commit" (shows a copyable command sequence in a popover).

Take 2 minutes here. Read what the agent did. Click "Mark understood" once when you've actually understood the changes (the toast confirms; no state changes). Edit the proposed MR description if you want — though heads up: in this iteration, edits in the UI are not persisted (that's sub-step 5b). The MR description gets re-rendered fresh by `chronicle mr-update`.

Click "Run chronicle commit." A popover shows you something like:

```
chronicle commit --prompt 7e1a... --per-task
chronicle mr-update    # after git push
```

Copy the first command into your terminal. Don't run mr-update yet.

## Step 3 — `chronicle commit --per-task`

In your terminal:

```bash
chronicle commit --prompt <prompt-uuid> --per-task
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
# c4b1f17 Add HELLO_CHRONICLE.md
# (and the previous trunk commit before this branch)

git log -1 --format="%B" a9f3d28
# Add SAMPLE_TASK.md
#
# Chronicle-Prompt: 7e1a8d9c-...
# Chronicle-Session: 4f5b2e3a-...
# Chronicle-Task: 8c2f1a7b-...
```

Each commit:
- Has its own task name as the subject (the agent's task title).
- Has `Chronicle-Prompt`, `Chronicle-Session`, and `Chronicle-Task` trailers.
- Contains only the files that task actually touched.

If you see "tasks overlap on these files" instead, the agent's tasks both modified the same file. Per the engineering review's AM-04 decision, Chronicle aborts rather than corrupting history. Re-run without `--per-task` for a single combined commit.

## Step 4 — `git push` and create the MR/PR

```bash
git push -u origin feat/chronicle-tutorial-example
```

Now create the merge request / pull request:

- **GitLab:** open the **Merge Requests** page for the project and click **New merge request**. Set source = your branch, target = main (or your upstream). Submit. You can shortcut with a push option:

  ```bash
  git push -u origin feat/chronicle-tutorial-example \
    -o merge_request.create \
    -o merge_request.target=main
  ```

- **GitHub:** open the **Pull Requests** page for the repo and click **New pull request**. Set base = main (or your upstream), compare = your branch. Submit. Or use the `gh` CLI:

  ```bash
  gh pr create --base main --head feat/chronicle-tutorial-example --fill
  ```

Either way, the MR/PR exists with whatever description the forge auto-fills (often blank or a copy of the latest commit message). The next step replaces it with Chronicle's intent block.

## Step 5 — `chronicle mr-update`

```bash
chronicle mr-update
```

On first run in a given repo, if the `origin` remote isn't recognized (or there's no remote), Chronicle prompts you:

```
This repo has no `origin` remote, so Chronicle can't auto-detect
the forge backend. Which forge would you like Chronicle to target?
Type `github` or `gitlab`:
```

Type your choice; Chronicle writes it to `.chronicle/config.toml` for future runs. For repos pointing at `github.com` or a `gitlab.*` host, no prompt fires — Chronicle picks the right backend automatically.

Output for GitLab:

```
Updated MR !42
  https://gitlab.your-company.com/group/repo/-/merge_requests/42
```

Output for GitHub:

```
Updated MR !17
  https://github.com/heirloom/chronicle/pull/17
```

(The CLI says `MR !N` for both forges right now — same internal type. The URL tells you which forge. A future iteration may say `PR #N` for GitHub specifically.)

Open the URL. The MR/PR description now contains a marker-bounded block:

```markdown
<!-- chronicle-start: do not edit between these markers; chronicle will overwrite -->

## Intent (Chronicle)

**Original prompt(s):**
> Add a file docs/HELLO_CHRONICLE.md containing a one-paragraph description of
> what Chronicle does. Then add a second file docs/SAMPLE_TASK.md describing
> this tutorial task. Each file gets its own task in the agent's todo list.

**Tasks completed:**
- [x] Add HELLO_CHRONICLE.md — created docs/HELLO_CHRONICLE.md
- [x] Add SAMPLE_TASK.md — created docs/SAMPLE_TASK.md

**Files changed:** 2 files, +18 lines added, +0 lines removed
- `docs/HELLO_CHRONICLE.md` — (no rationale extracted)
- `docs/SAMPLE_TASK.md` — (no rationale extracted)

`Chronicle-Prompt: 7e1a8d9c-...`
`Chronicle-Session: 4f5b2e3a-...`
`Chronicle-Generated-At: 2026-05-10T11:30:00Z`

<!-- chronicle-end -->
```

Anything you'd written in the MR description outside the markers is preserved. If a teammate edits the description and adds a `## Reviewer notes` section after the `<!-- chronicle-end -->` marker, those notes survive every subsequent `chronicle mr-update`.

## What just happened

You took agent-generated code from "the working tree" all the way to "intent visible to the reviewer in the merge/pull request description," with these durable artifacts:

| Layer | Artifact | Where to look |
|---|---|---|
| Conversation | Claude Code JSONL transcript | `~/.claude/projects/<hash>/<session>.jsonl` |
| Indexed Chronicle data | Prompt + Tasks + JjChanges | `~/.chronicle/prompts/<hash>/<id>.json` and `index.db` |
| Per-task git commits | Trailers identify which prompt and task | `git log --format=%B` |
| Forge backend choice | `[remote] backend = "github" \| "gitlab"` | `<repo>/.chronicle/config.toml` |
| PR/MR description | Marker-bounded intent block | the GitHub PR page OR the GitLab MR page |

The reviewer (on either forge) now has the original prompt, the task breakdown, and the file rationale right next to the diff. Whether they read it is a culture problem, not a tooling one — but at least they have something worth reading.

## What this iteration intentionally does NOT do

These are bookmarked in `TODOS.md` (in the repo root) for future iterations:

- **`chronicle review` UI edits to the MR description aren't persisted yet** (sub-step 5b). Edit in the GitLab UI after `chronicle mr-update` runs, OUTSIDE the markers; those edits survive.
- **No post-push hook** that auto-runs `mr-update`. The explicit-command flow per the design doc's Open Question 3.
- **No auto-create MR** when GitLab returns "no MR for this branch." Chronicle prints a friendly message; you create the MR manually and re-run.
- **No `chronicle mr-init`** to recover from manually-deleted markers. The error message points at the future command; for now, restore markers manually.
- **No "Mark understood" attestation persistence.** The button shows a toast; nothing is recorded in git or storage.
- **Manual-only changes** (uncommitted edits with no agent context) don't appear as a separate review section. They're not surfaced today.

## Failure modes you might hit

**`No Chronicle-tagged commits on this branch.`**
You ran `chronicle mr-update` before `chronicle commit`. Order: `chronicle commit` → `git push` → `chronicle mr-update`.

**`No MR exists for branch X yet.`**
Push happened but no MR/PR was created. GitLab: use `-o merge_request.create` on push or open the New MR page manually. GitHub: use `gh pr create --fill` or open the New PR page manually. Then re-run.

**`token expired or invalid`**
The relevant token env var is missing or expired. Re-mint a PAT in your forge and update either `GITHUB_TOKEN` or `CHRONICLE_GITLAB_TOKEN` (whichever this repo targets).

**Chronicle keeps asking which forge to use**
The interactive prompt persists your answer to `<repo>/.chronicle/config.toml`. If it keeps asking, the file isn't being written — check directory permissions, or open the file and confirm it contains `[remote] backend = "github"` (or `"gitlab"`).

## When things go sideways: the queue + recovery commands

Two situations Chronicle handles gracefully without making you re-run `chronicle commit`:

**The forge was unreachable.** Run `chronicle mr-update`, see a network error. Chronicle has automatically queued the description in its SQLite store. Later, when the forge is back:

```bash
chronicle mr-update --retry
```

drains the queue and tries each pending update against the forge.

**You pushed before creating the MR/PR.** First run of `chronicle mr-update` returns `No MR/PR exists for branch X yet.` Chronicle queues the description anyway. Create the MR/PR in your forge, then:

```bash
chronicle mr-update --retry
```

picks up where you left off.

**Inspect what's queued.**

```bash
chronicle mr-update --status
```

prints a small table:

```
1 pending MR/PR update:

  MR on branch `feat/x`
    created at:  2026-05-11T10:00:00Z
    last try:    2026-05-11T11:30:00Z (attempt #2)
    last error:  GitLab 503

Run `chronicle mr-update --retry` to retry these against the forge.
```

When the queue is empty:

```
No pending MR/PR updates queued for this repo. ✓
```

**Reviewer deleted the markers.** If someone edits the MR/PR description in the forge UI and removes one of `<!-- chronicle-start -->` or `<!-- chronicle-end -->`, the next `chronicle mr-update` aborts with a clear error. Recovery:

```bash
chronicle mr-init
```

inserts a fresh empty marker pair into the description, preserving any author content. Then run `chronicle mr-update` again to refill the Chronicle section.

**`MR description marker error: corrupted`**
You (or a teammate) deleted one of the `<!-- chronicle-start -->` / `<!-- chronicle-end -->` markers in the GitLab UI. Restore the missing marker by editing the description (paste the marker line back) and re-run `chronicle mr-update`. Sub-step 5b's `chronicle mr-init` automates this.

**`tasks overlap on these files`**
Two of the agent's tasks both modified the same file. Per the engineering review's AM-04 decision, `chronicle commit --per-task` refuses to silently corrupt history. Re-run without `--per-task` for a single combined commit, or have the agent split work so tasks don't share files.

**`no upstream baseline available; run \`git fetch origin\``**
Your local `origin/main` is missing or stale. Run `git fetch origin`, or set `CHRONICLE_UPSTREAM_REF` to whatever upstream branch your repo actually uses.

## After this tutorial — the cold-watch ask

If you're the volunteer for the cold-watch session: thank you. The thing the design doc cares about most is whether you reach for `chronicle review` again on your NEXT agent task without being reminded. There's no metric for that beyond "did you actually do it." When you next have an agent generate code on a real PR, try the flow without re-reading this tutorial. Note where you stumble. Tell the CTO.

The wedge is small on purpose. Everything past this is iteration.
