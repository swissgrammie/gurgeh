# Gurgeh — Technical Plan

> Principle: keep it lovable and local-first. Build only what makes v1 lovable, plus
> the two things that protect the future (durable capture + cross-tool schema). Resist
> everything else.

## Architectural north star

```
  Agent tools (Claude Code, Cursor, Codex, Copilot…)
        │  via SUPPORTED interfaces (hooks/SDK/events) — never private-log scraping
        ▼
  ┌─────────────────────────────┐
  │  Tool-agnostic Event Schema │   ← the moat starts here (Phase 0)
  │  (intent, action, file, ts, │
  │   tool, session, outcome)   │
  └─────────────────────────────┘
        │
        ▼
  Local store (SQLite + files, ~/.gurgeh)  ← local-first = lovable AND governance
        │
        ├─ Local web UI (review / timeline / provenance)   ← Phase 1
        ├─ Shareable session report (PR splice, export)    ← Phase 1
        └─ Team sync + governance layer (paid)             ← Phase 2/3
```

## Phase 0 — protect the future, harden the present (Weeks 0–4)

1. **Fix the data dependency — the #1 technical priority.**
   - Today Gurgeh scrapes Claude Code's private `~/.claude/projects/` JSONL. That's
     the exact vendor-concentration risk you flagged at GloriArms: Anthropic can change
     or restrict the format and you break.
   - Move primary capture to Claude Code's **supported hook interface**
     (PreToolUse / PostToolUse / Stop / SessionEnd) + the Agent SDK where useful.
     Hooks are a contract; scraping is not. Keep JSONL ingest as a *fallback /
     retroactive* path (the "instant history on install" lovable property), but the
     live capture path is hooks.
2. **Define the tool-agnostic event schema now**, even though only the Claude Code
   adapter ships first. Adapters normalize each tool's events into one schema. This is
   what makes you the neutral system of record later; retrofitting it is expensive.
3. **One-line install.** `cargo install` is dev-only. Add prebuilt binaries (GitHub
   Releases), a **Homebrew tap**, and a `curl | sh` installer. Install friction is the
   biggest leak in a lovable bottom-up wedge.
4. **Telemetry discipline:** zero telemetry by default, or transparent opt-in only.
   Local-first + "your code/intent never leaves your machine" is both a dev-love
   property and the foundation of the enterprise/regulated-industry story. Don't
   compromise it for analytics convenience.

## Phase 1 — the lovable v1 (Weeks 4–12)

**Build (polish to lovable):**
- The **timeline view** — the hero. Conversation + jj snapshots + commits interleaved.
  This is the "I can finally see what happened" moment. Make it fast and beautiful.
- **Directory card grid** — scan a 147-file changeset in 2 seconds.
- **Unexplained-changes** flag (keyword match, no LLM) — "I'd have missed that."
- **Retroactive ingest** — full history available the moment you install. Instant value.
- **Shareable session report** — a single artifact ("what the agent did + why") you can
  paste into a PR (`gurgeh mr-update`, already built — polish it) or export/share.
  This is your viral + provenance seed: lovable now, governance later.
- **One binary, two commands** (`ingest`, `serve`) preserved. Don't add config.

**Explicitly DON'T build yet (SLC discipline):**
- AI intent extraction (v2 — needs API keys, variable cost, latency).
- Cloud, team sync, SSO (Phase 2/3).
- IDE extension (deferred — see TODOS T5).
- Anything that adds a runtime dependency or a signup.

**Don't gold-plate:** the vanilla-JS SPA frontend is fine. Do not rewrite it in a
framework for v1. Spend creative budget on the timeline UX, not the stack.

## Phase 2 — cross-tool + team (Months 3–6)

- **Second adapter: Cursor.** This is the single most strategic piece of code in the
  whole plan — the moment you're vendor-neutral, you're building the thing no model
  vendor will. Then Codex/Copilot. Each adapter just emits the common event schema.
- **Team tier (paid, open-core):** shared/synced system of record across a team,
  cross-tool views, retention/policy, basic provenance reporting. Local stays free.
- Sync architecture: keep it simple — a hosted store the local clients push to, with
  the local product fully functional standalone (no cloud lock-in; reinforces trust).

## Phase 3 — governance/enterprise (Months 6–12)

- **Attestation** (the T1 read-receipt idea): per-section "reviewed/understood"
  recorded as signed trailers — the behavioral-accountability layer. This is your
  differentiated governance feature and it's already designed (see TODOS T1).
- **Audit export / compliance reporting:** "prove AI-generated changes were reviewed,
  by whom, with what understanding" — formatted for auditors/regulators.
- **SSO, on-prem / data-residency** — table stakes for regulated buyers, and your
  local-first architecture makes on-prem natural (a real advantage over cloud-only
  competitors).

## Security & privacy (start in Phase 0, cheap now, load-bearing later)

Because governance is the destiny, get hygiene right early — it's a selling point, not
overhead:
- Local-first by default; explicit, transparent data flows.
- Signed releases; reproducible builds (Rust helps).
- A clear, documented data model and retention controls.
- No code/intent leaves the machine without explicit user action.
This is the part that lets a CISO say yes later. It's nearly free to do now and very
expensive to retrofit.

## Build sequence checklist (Phase 0 → 1)

- [ ] Hook-based capture (Claude Code) + JSONL fallback for retroactive history
- [ ] Tool-agnostic event schema (documented)
- [ ] Homebrew tap + prebuilt binaries + curl installer
- [ ] Timeline view polish (the hero)
- [ ] Shareable/exportable session report + PR splice polish
- [ ] Zero-default-telemetry; signed releases
- [ ] Docs: install, quickstart, "how capture works" (trust)
