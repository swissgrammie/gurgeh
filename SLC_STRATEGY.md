# Gurgeh — SLC Strategy

> **Note (2026-07):** this document predates the v2 prompt-centric redesign (Prompt replaced Run as the primary review unit). Treat structural details as historical; docs/BUSINESS_PLAN.md is current.

> Based on Jason Cohen's SLC model: https://longform.asmartbear.com/slc/
>
> "Simple" is good, "incomplete" is not. The customer should have a genuine
> desire to use the product, as-is. Not because it's version 0.1 of something
> complex, but because it's version 1.0 of something simple.

## What was wrong with the previous plan

The previous plan had 3 phases before a usable product existed:
- Phase 1 (weeks 1-3): Foundation + capture layer
- Phase 2 (weeks 3-6): Review interface
- Phase 3 (weeks 6-12): AI pipeline

Nobody gets to use Gurgeh until week 6 at the earliest, week 12 for the "full" product. That's MVP thinking — build all the infrastructure, then deliver value. It treats the AI pipeline as v1-critical, which means the product requires LLM API keys, has variable costs from day one, and can't work offline.

The SLC reframe: **Gurgeh v1 has zero AI, zero cloud, zero API keys. It reads your existing data and shows it beautifully. That's the complete product.**

## Gurgeh SLC: what it is

Two commands:
```bash
gurgeh ingest    # reads ~/.claude/projects/ JSONL files + jj history
gurgeh serve     # opens the review interface in your browser
```

That's it. No API keys. No configuration file. No cloud account. No sign-up. Works offline. Reads data that already exists on your disk.

### Simple

- One binary (Rust, compiles to a single executable)
- Two commands to get started
- Reads existing Claude Code JSONL sessions (no capture infrastructure to install)
- Reads existing jj commit history (no hooks to configure — though your hooks make it better)
- Local-only: JSON files + SQLite index in ~/.gurgeh/
- No external dependencies at runtime

### Lovable

The love comes from Gurgeh's unique data, presented through a thoughtful interface:

**The jj timeline view.** No other tool shows you the agent's work step-by-step through intermediate commits. You see what it did first, what it tried, where it fixed things. Each of your hook commits (on-stop.sh, on-test-pass.sh) becomes a card you can expand to see the conversation and diff for that step. This is the thing that makes a reviewer say "I can actually understand what happened."

**The directory card grid.** At 100+ files, a flat file list is useless. Gurgeh groups files by directory, shows heatbars for composition, and lets you scan a 147-file changeset in 2 seconds. This is the thing that makes a reviewer say "I'm not drowning."

**Unexplained changes detection.** Simple keyword matching — did the filename appear anywhere in the conversation? If not, it's flagged with an amber warning. No LLM needed. This is the thing that makes a reviewer say "I would have missed that."

**The conversation alongside the code.** Every other review tool shows you the diff without knowing WHY. Gurgeh shows you the developer's request, the agent's reasoning, and the resulting code together. This is the thing that makes the product fundamentally different.

**Retroactive ingestion.** The moment you install Gurgeh, your entire history of Claude Code sessions is available. Not "start capturing now and wait" — everything you've already done is there. Instant value.

### Complete

The reviewer works with **Runs**, not individual sessions. A Ralph loop that ran overnight produces one Run — "80 iterations, 347 files, 73 passed, 7 failed." You review the Run, not 80 individual sessions. One click to approve all passing iterations. Drill into the 7 failures.

A sole developer can do a complete review workflow:
- Ingest all existing Claude Code sessions (retroactive + ongoing)
- Browse sessions by project, date, file count
- Open a session and see: conversation, jj commit timeline, file changes, diffs
- See which files were changed but not discussed (unexplained changes)
- Mark sessions as reviewed (approved / skipped)
- Filter to unreviewed sessions
- Search across sessions

This is v1.0 of a simple review tool, not v0.1 of a complex platform. If Gurgeh never got another feature, this would still be useful.

## What is NOT in the SLC

These are all good features. They are v2+, not v1.

| Feature | Why it's not SLC | When to add |
|---------|------------------|-------------|
| AI intent extraction | Requires LLM API key, adds variable cost, adds latency | v2: when the core review experience is validated |
| AI triage scoring | Depends on intent extraction | v2 |
| AI compliance check | Depends on intent extraction | v2 |
| AI summary generation | Depends on LLM API | v2 |
| Cloud storage | Adds infrastructure complexity, account management | v3: when teams need shared access |
| Team management / SSO | Multi-user feature for a sole-developer SLC | v3 |
| Compliance reporting | Enterprise feature | v3+ |
| Watch mode (real-time) | `gurgeh ingest` is sufficient for SLC; run it when you want | v2: quality-of-life improvement |
| Gurgeh hooks install | Your existing jj hooks already work; Gurgeh reads the data | v2: smoother onboarding |
| Tauri native app | `gurgeh serve` in a browser is sufficient | v2: polish |
| Cursor/Windsurf support | Claude Code first; other tools when there's demand | v2+ |

**The critical insight:** The SLC has ZERO variable cost per user. No LLM API calls. No cloud infrastructure. The only cost is the Rust binary download. This means the open source version is the FULL product, not a crippled version. The paid cloud tier (v3) adds team features, not core functionality.

## How SLC changes the plan

### The old plan (MVP thinking)
```
Week 1:   Schema
Weeks 1-3: JSONL reader + jj reader + storage + CLI + hooks
Weeks 3-6: Review interface
Weeks 6-12: AI pipeline
→ First usable product: ~week 6
→ "Complete" product: ~week 12
```

### The new plan (SLC thinking)
```
Week 1:   Schema + JSONL reader + jj reader + storage (the boring plumbing)
Week 2:   CLI (ingest, list, show) + local HTTP server
Week 3:   Review interface — timeline view + changes view + conversation view
Week 4:   Polish: unexplained changes, keyboard nav, dark mode, search
→ SLC ships: week 4
→ It's complete. People can use it. It's lovable. Done.
```

Then, ONLY after the SLC is in people's hands and you have feedback:
```
v2: AI pipeline (intent extraction, triage, summaries)
v2: Watch mode, hooks install, Tauri app
v3: Cloud, teams, compliance
```

### Why this is faster

The SLC cuts scope by ~60% compared to the old Phase 1-3. No AI pipeline code. No prompt engineering. No API integration. No cloud infrastructure. No hooks installation logic. The entire product is: read JSONL → read jj → store sessions → serve a web UI.

With Ralph loops or Agent Teams, 4 weeks is conservative. The Rust plumbing (reader, storage) is straightforward serde + file I/O. The web UI is the only creative work, and the mockups already define it.

## SLC evolution path

The SLC is designed so that v2 features plug in without restructuring:

**v1 (SLC):** Sessions have `intent: None`, `triage_score: None`, `summary: None`. The UI shows conversation + diffs + unexplained changes (keyword matching). Review status is tracked. This is complete.

**v2 (AI layer):** The AI pipeline populates those None fields. The UI gains: intent sidebar, triage scores, AI-generated summaries, semantic unexplained change detection. But the v1 UI still works without them — they're additive, not required.

**v3 (Cloud):** Sessions sync to hosted storage. Team features, SSO, compliance. The local product still works standalone.

Each version is independently complete. v1 doesn't feel broken without v2. v2 doesn't feel broken without v3. That's the SLC promise.

## What makes Gurgeh's SLC lovable (specifically)

Jason Cohen's article lists ways to generate love beyond features:

**Deep connection to the target user's psyche.** Gurgeh's SLC should feel like it was built BY a developer who reviews AI agent output FOR developers who review AI agent output. The jj timeline, the directory cards, the unexplained changes — these aren't generic features. They're solutions to problems that only exist in the AI coding workflow. Like Heroku putting command-line examples on their homepage.

**The product itself as content marketing.** "I built this tool to review the AI agents that built it" is a story that resonates. The founding essay writes itself. The dogfooding is the proof.

**Simplicity as a permanent value.** WhatsApp, Twitter — some SLCs stay simple. Gurgeh's SLC could stay simple. A sole developer who reviews their own agent sessions may never need AI triage or team features. The SLC is a complete product for that person, forever.
