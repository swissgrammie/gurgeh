# Review Interface — Design Rationale

> Read this alongside the mockups in /design/mockups/. This document explains WHY the interface is designed the way it is.

## The Run as the unit of review

The biggest design decision: **the reviewer works with Runs, not Sessions.**

A Ralph loop produces 40-80 sessions overnight. If the UI shows a session list, the reviewer wakes up to 80 items to click through. That's not lovable. The Run collapses them into one entry: "Ralph loop · 80 iterations · 347 files · 73 passed, 7 failed."

The Run detail page starts with an Overview tab — the "should I approve this?" view. It shows: aggregate outcome (pass/fail), unexplained changes across all sessions, files touched by multiple iterations ("hot files"), and failing iterations with their error output. A clean run can be approved in 30 seconds.

Drill-down to individual sessions is always available from the Timeline tab. But the entry point is the Run.

For Agent Teams: the Run shows all teammates' work together, with each teammate's contributions labeled by role and file ownership. The aggregate diff shows the team's combined output.

## Core principle: Chronicle is not a PR review tool

GitHub shows you the final diff. Chronicle knows the *story* — what was asked, what the agent tried, where it backtracked, what it changed that nobody asked for. The interface is built around that narrative.

The three things Chronicle has that no other tool does:

1. **The conversation** — the developer's intent, in their own words, and the agent's reasoning.
2. **The jj hook commits** — a sequence of intermediate steps showing what the agent did first, what it tried, where it fixed things. Created by on-stop.sh and on-test-pass.sh hooks.
3. **Unexplained changes** — files the agent modified that were never mentioned in the conversation.

The UI must surface these three things. Everything else (diffs, file trees, line counts) is supporting detail.

## Designing for 100+ file changesets

A Ralph loop building a whole crate can touch 50+ files in a single session. An Agent Team with 4 teammates can collectively touch 200+. The interface must handle this without becoming a useless scroll.

### The directory card grid (Changes tab)

At 147 files, a flat file list is unusable. Grouping by directory gives you ~6-10 cards instead of 147 lines. Each card is a collapsible unit — you see `src/reader/` with "12 files, +1,847 lines" and decide whether to drill in.

The directory is the natural unit of attention for a large changeset. Developers think about their code in terms of modules and directories, not individual files. The UI should match that mental model.

### The heatbar

Each directory card has a small horizontal bar of colored segments showing the composition of changes inside:
- Green = created files (new code)
- Amber = modified files (changes to existing)
- Red = deleted files

At a glance: `src/reader/` is almost entirely new code (green), `src/schema/` is all modifications (amber), root has warning markers for unexplained changes. You scan 147 files in 2 seconds.

### The jj commit activity bar

A miniature bar chart at the top of the Changes view. Each bar = one jj hook commit. Height = lines changed. Color = type of work (impl, test, fix, read, config).

This tells you the story of the session before you read a single line of code:
- Short blue bar first = agent read existing code
- Green bars growing = steady implementation
- Red bar in the middle = agent hit a bug and fixed it
- Light green bars = tests being added
- Tall green bar at end = final commit, all tests pass

For a reviewer, this is the "pulse" of the session. A healthy session has a steady rhythm. A struggling session has lots of red bars and oscillation. You can see which pattern this is in half a second.

### Unexplained changes — above everything

The amber banner with unexplained files sits above the directory grid, not buried inside it. A reviewer scanning a 147-file changeset needs to know immediately: "3 files were changed that the agent never discussed."

These are the files you actually need to look at. The rest is probably fine. The UI's job at 100+ files shifts from "show you everything" to "help you decide what to ignore."

### Filter chips with counts

"Created 23 | Modified 118 | Deleted 6 | Unexplained 3" — clickable filters that instantly narrow the view. For a reviewer who only cares about deleted files (high risk) or unexplained changes, one click reduces 147 files to the handful that matter.

### Text search

When you know what you're looking for — "show me everything in the auth module" — type `auth` and the directory cards filter live. Scales to any number of files.

## The four tabs

The session detail page has four tabs. Each is a different lens on the same session data.

### Timeline tab (jj commit sequence)

The primary narrative view. Each card is one jj hook commit — a natural unit of agent work. Click to expand and see the conversation + diff that happened in that step.

This is the view that answers: "What did the agent do first? What did it try? Where did it backtrack?" It's the unique value proposition — no other tool shows this.

The timeline is the default tab for sessions with < 30 files. For larger sessions, Changes is the default (you need the map before the story).

### Changes tab (directory treemap)

The spatial overview. Directory cards grouped by module, with heatbars, file lists, and line counts. The view for answering: "What's the shape of this changeset? Where should I focus?"

Default tab for sessions with 30+ files.

### Conversation tab (raw transcript)

The full chat between developer and agent. Chat bubbles with tool calls inline and collapsible. Compaction boundaries shown as dividers. Useful for understanding WHY decisions were made — the intent behind the code.

### Diff tab (aggregate unified diff)

Traditional PR-style diff view across all files. For when you just want to read code. File tree on the left, diff on the right. This is the "I already know the context, just show me the code" view.

## Intent and triage — inline, not a separate panel

The first mockup had intent and triage in a sidebar. For a modern web app, especially one handling large changesets, a sidebar wastes horizontal space. Instead:

- Intent is an inline bar at the top of the content area: the goal in plain text, with the three triage scores (risk/novelty/coverage) as compact numbers on the right.
- Full triage reasoning is expandable from that bar.
- This gives you the "what was this about?" context without burning 280px of screen width on a permanent sidebar.

## Review actions

Sticky footer with: Approve, Request Changes, Skip. Always visible regardless of scroll position. Shows the session summary stats (files, lines, commits, duration) so the reviewer has context when making the decision.

## Keyboard navigation

- Session list: `j`/`k` to move between sessions, `Enter` to open, `Escape` to go back
- Session detail: `1`/`2`/`3`/`4` to switch tabs (Timeline/Changes/Conversation/Diff)
- `a` to approve, `x` to request changes, `s` to skip
- `/` to focus the search/filter input
- `n` and `p` for next/previous unexplained change

## Dark mode

Follow system preference. All colors use CSS variables. The heatbar and activity bar colors are defined once and adapt.

## Performance requirements

- Session list: 100 sessions in under 500ms
- Session detail with 147 files: render the Changes tab in under 300ms (directory grouping is done in Rust, sent pre-grouped to the frontend)
- Diff view with 1000+ changed lines: virtualized rendering, no jank
- Conversation with 200+ messages: virtualized list

## What NOT to build (v1)

- No inline code commenting on individual diff lines (v2 — complex, low value for sole developer)
- No split diff view (unified only for v1)
- No file-by-file approval (the session is the unit of review, not the file)
- No drag-and-drop reordering of anything
- No real-time collaboration features (v2 cloud tier)
