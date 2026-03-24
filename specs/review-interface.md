# Review Interface

> Web UI for reviewing Chronicle Prompts and Conversations.
> See /docs/plans/2026-03-24-chronicle-v2-design.md for the v2 design rationale.

## Crate

`crates/chronicle-app` (web frontend, served by `chronicle serve`)

## Dependencies

- /specs/session-schema.md — Prompt, Task, Session data
- /specs/session-storage.md — data source
- /specs/review-workflow.md — review actions

## Technology Stack

- Frontend: HTML/CSS/JS (vanilla JS SPA, hash-based routing, no framework)
- Served by: `chronicle serve` (axum, see /specs/session-storage.md for API)
- Dark mode only, keyboard-first navigation
- Local-first: reads from chronicle-storage via HTTP API. No external server.

## Core Principle (v2)

**The Prompt is the unit of review, not the Run or Session.**

The Dashboard is the primary view. A developer's workflow returning to their machine:
1. Open Chronicle → see "What happened while you were away?" dashboard
2. Prompts grouped by project, showing task counts, outcomes, review status
3. Click a prompt → Conversation view with inline jj snapshots and git commits
4. Read the conversation, expand snapshots of interest, approve or skip.

> **v1 note:** The original Run-centric interface (Run List → 5-tab Run Detail) is replaced by the Prompt-centric Dashboard → Conversation View. Run API endpoints remain for backward compatibility.

## Pages

### Run List (`/` or `/runs`)

Default view. Runs for the cwd project, most recent first.

**Per run card:**
- Run type icon (loop icon for Ralph, team icon for Agent Team, single dot for Interactive)
- Time: "2 hours ago · 23 min duration"
- Stats: "80 iterations · 347 files · +4,231 -892"
- Outcome badge: green "all passed" / amber "73 passed, 7 failed" / red "all failed"
- Unexplained count: amber "4 unexplained" if > 0
- Review status badge: pending / approved / flagged
- For Ralph: first line of PROMPT.md (truncated) as the "title"
- For Agent Team: "Team · 4 agents · lead + reader + storage + cli"
- For Interactive: session slug

**Filtering:**
- Review status tabs: All | Needs Review | Reviewed
- Run type filter: All | Ralph | Team | Interactive
- Outcome filter: All | Passed | Failed | Mixed

**Sorting:** Most recent (default), most files, most sessions, longest duration.

**Search:** Text filter on prompt content (Ralph), slug, file paths.

**Keyboard:** j/k navigate, Enter open, Escape back.

**Batch actions:** "Approve all passing runs" button in header for bulk review.

### Run Detail (`/runs/:id`)

The main review surface. Five tabs.

**Tab bar:** Overview | Timeline | Changes | Conversation | Diff

**Sticky header:** Run type, duration, stats, outcome badge, unexplained count.
**Sticky footer:** Approve Run, Approve Passing Only, Request Changes, Skip. Stats summary.

#### Overview Tab (default)

The "executive summary" — designed to let you approve a clean run in 30 seconds.

- **Outcome bar:** Visual summary. Green/red segments proportional to pass/fail. "73 passed · 7 failed · 0 incomplete." Each segment clickable to filter the session list below.
- **Aggregate stats:** Files changed, lines +/-, jj commits, duration, tokens used.
- **Unexplained changes banner** (if any): Amber box listing all files changed across the run that were never discussed in any session. Links to the file in the Diff tab.
- **Cross-session hot files:** Files touched by 3+ sessions. Table: path, touch count, session indices. These are files that got iterated on — worth a look.
- **Failing iterations** (if any): List of sessions with TestFailure/BuildFailure outcome. Each shows: iteration index, error output (last stderr), files being worked on. Click to open that session.
- **jj activity sparkline:** Same miniature bar chart as the Changes tab, but smaller — the "pulse" at a glance.

If the run is all-passed and zero unexplained changes, the Overview gives you confidence to hit "Approve Run" immediately.

#### Timeline Tab

One card per session/iteration, chronologically.

For Ralph runs: each card is one iteration showing:
- Iteration index (#1, #2, ... #80)
- Hook-generated commit description ("impl: src/reader/jsonl.rs")
- Outcome badge (green check / red x)
- Files changed, +/- counts
- Duration
- Click to expand: conversation snippet + diff for that iteration

For Agent Team runs: cards show lead and teammate sessions interleaved chronologically, labeled by role.

Failing iterations are highlighted in red. Passing iterations are muted/compressed (collapsible as a group: "Iterations 15-42: all passed, +2,340 lines" — expand to see individual).

#### Changes Tab

The directory card grid from the mockups, but now showing aggregate changes across the entire Run.

- **jj activity bar:** Bars for ALL jj commits across all sessions in the run. Color-coded.
- **Unexplained changes banner.**
- **Filter chips:** All N | Created N | Modified N | Deleted N | Unexplained N | Hot files N (touched by 3+ sessions).
- **Directory card grid:** One card per directory. Files show touch_count if > 1.
- **Heatbar per directory.**
- Click file → Diff tab for that file.

This is the "what's the shape of this run?" view. At 347 files, the directory grouping reduces it to ~15-20 cards.

#### Conversation Tab

For Interactive runs: single session's conversation (same as previous spec).

For Ralph runs: a selector at the top picks which iteration's conversation to view. Default to the most recent failing iteration, or the last iteration if all passed.

For Agent Team runs: a selector picks which agent's conversation to view (lead, teammate A, B, ...).

#### Diff Tab

Aggregate diff across the entire run (from run start to run end — one jj diff).

File list sidebar (~200px) showing all changed files. Unexplained files marked amber. Hot files (3+ touches) marked with a count badge.

Click a file → unified diff. This is the net change — what the codebase looks like after the run vs before. Intermediate states are in the Timeline tab.

### Session Detail (`/sessions/:id`)

Still exists for drilling into individual sessions from the Run view. Same 4-tab layout (Timeline/Changes/Conversation/Diff) but scoped to one session.

Accessed by clicking a specific iteration in the Run's Timeline tab.

## Adaptive Defaults

- Run Overview tab is always the default when opening a Run.
- When drilling into a single session: < 30 files → Timeline tab, 30+ → Changes tab.

## Performance

- Run list: 50 runs in under 500ms.
- Run detail with 80 sessions, 347 files: Overview tab renders in under 500ms.
- Changes tab with 347 files in directory grid: under 300ms.
- Directory grouping, stats aggregation, and heatbar computation done in Rust, sent pre-computed to the frontend.

## Keyboard

- Run list: j/k, Enter, Escape
- Run detail: 1-5 for tabs (Overview/Timeline/Changes/Conversation/Diff)
- a: Approve run, p: Approve passing only, x: Request changes, s: Skip
- /: Focus search
- n/p: Cycle unexplained changes
- f: Cycle failing iterations

## What NOT to build (SLC)

- No inline line commenting (v2)
- No split diff view (unified only)
- No file-level approval (run is the unit)
- No real-time collaboration
- No AI-powered features (intent, triage, summaries are v2 — show "—" placeholders)
