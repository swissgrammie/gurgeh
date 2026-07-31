# QRSPI Verification Layer — Design

**Date:** 2026-07-31
**Status:** Brainstormed design, validated section-by-section with founder
**Source:** Dexter Horthy (HumanLayer) keynote "Everything We Got Wrong About Research-Plan-Implement," Coding Agents Conference, 2026-03-03 (https://www.youtube.com/watch?v=YwZR6tc7qYg) + humanlayer.dev product review

## Context

Dex's thesis: the failure mode of agentic coding is **outsourced thinking** — the
human stops engaging, the agent produces a 2,000-line surprise, and process is
the cure. RPI (Research → Plan → Implement) evolved into **QRSPI** (Question,
Research, Spec, Plan, Implement; humanlayer.dev renders six phases as Questions,
Research, Design, Structure, Plan, Implement). HumanLayer is building an IDE
that enforces this process upstream: Tasks group sessions + artifacts +
worktrees, comment-driven design reviews, "Do not outsource the thinking."

The gap: **nothing verifies the implementation actually honored the thinking.**
A plan doc ignored during Implement is worse than no plan — it creates false
confidence.

## Positioning

**HumanLayer structures the thinking; gurgeh proves the code followed it.**

Gurgeh already owns the ground truth nobody else has: hook-captured sessions, jj
snapshots of what actually changed on disk (not what the transcript claims),
multi-repo attribution, and the unexplained-changes flag (ITW-18) — literally
"a change no visible thinking authorized," not yet framed that way.

Gurgeh becomes the QRSPI verification layer that works with vanilla Claude Code
— no IDE switch, no workflow adoption required. Retroactively detect the phases
that occurred, extract the plan, and diff plan vs. actual change the same way
gurgeh already diffs transcript vs. VCS.

Tagline candidate: *"Don't outsource the thinking — and don't take the agent's
word that it didn't."*

Strategic hedge: if QRSPI-style IDEs win, they need a verification substrate; if
they don't, gurgeh still serves every plain Claude Code user.

**Founder decisions (this brainstorm):**
- Direction: complement HumanLayer (verification layer), not compete or merely adopt.
- v1 wedge: **the engineer themselves** (self-review), not tech lead or org views.
- Plan source: **tiered, transcript-native first** (same graceful-degradation
  pattern as the ITW-18 VCS-baseline tier).

## Verification signals (build priority order)

### 1. Plan-vs-diff drift (core feature)

Extract a plan contract per prompt:
- **Tier 1 (transcript-native, universal):** ExitPlanMode plan text, TodoWrite
  lists, agent's stated approach before edits. All plain tool calls in the JSONL
  — already parsed by gurgeh-reader.
- **Tier 2 (plan files, when present):** `docs/plans/*.md`, HumanLayer-style
  artifact dirs (research.md / design.md / structure.md / plan.md).

Compare against the jj snapshot's actual file changes. Per-prompt verdict, three
buckets:
- **planned & done**
- **done but never planned** ← the 2,000-line-surprise detector
- **planned but silently dropped**

This generalizes ITW-18: VCS diff minus *authorized* changes, where "authorized"
now means the plan, not just transcript visibility.

### 2. Phase trace

Rule-based classification of each prompt into QRSPI-ish phases from observable
behavior: read-only tool use = Research, plan-mode/plan text = Plan, edits =
Implement, clarifying questions = Question. Rendered as a timeline strip on the
session page. No enforcement — a mirror. "This session went straight to
Implement with zero Research" is a fact the engineer sees at review time.
Valuable even on plan-less sessions; creates pull toward planning.

### 3. Ownership signals (later)

Cheap proxies for outsourced thinking: substantive human answers vs. "yes,
proceed" ×10; plan edited/pushed-back-on vs. rubber-stamped; human words to
changed lines ratio. **Not a score in v1** — surfaced facts only. A gameable
ownership score invites cargo-culting, the exact disease Dex describes.

Closing loop: `gurgeh commit --per-task` aligns tasks to plan steps, so commit
history itself becomes evidence the plan was followed.

## Product landing

- **gurgeh-schema:** `PlanContract` on Prompt (source tier: ExitPlanMode |
  TodoWrite | StatedApproach | PlanFile; extracted step list) + `phase`
  classification on Prompt (Question | Research | Plan | Implement | Mixed).
  Drift verdicts attach to existing per-prompt diff data.
- **gurgeh-reader:** new `plan.rs` alongside `prompts.rs`/`tasks.rs`. Walks
  transcript for ExitPlanMode payloads and TodoWrite snapshots; falls back to
  plan files touched or referenced during the session. Phase classification is
  rule-based over tool usage — no LLM call in v1 (ITW-18 philosophy). Drift
  matching is file-path-level first; fuzzy semantic matching deferred.
- **gurgeh-app (dashboard):** (1) phase strip on session page; (2) drift badge
  per prompt card — green "matched plan," amber "N files beyond plan," gray
  "no plan detected"; (3) badge click → three-bucket breakdown, plan text
  side-by-side with diff. "No plan detected" stays quiet and neutral.
- **gurgeh-cli:** `gurgeh commit` cites the plan step each task fulfilled in
  commit messages; warns (doesn't block) when promoting snapshots containing
  "never planned" changes.
- **Testing:** TDD; validate against the ~87-real-session corpus before
  shipping — drift detector must earn precision the way unexplained-changes did
  (758 → 154 flags).

## Not building (YAGNI)

- Phase enforcement or gates — gurgeh is a mirror, not a hall monitor.
- LLM-judged "did the human think hard enough" scoring.
- Artifact authoring/commenting (HumanLayer's product).
- Team/org fleet views (wedge is self-review).
- Semantic plan-step matching (file-path matching first; earn the complexity).

## Risks

1. **Plan extraction precision.** ExitPlanMode text is prose; mapping to file
   paths will miss. Mitigate with corpus validation pass + quiet "no plan
   detected" state so false negatives don't nag.
2. **HumanLayer builds this themselves.** "Full session visibility" is on their
   site — but scoped to their own sessions inside their IDE. Gurgeh's moat:
   VCS-truth (jj snapshots catch what transcripts miss — the ITW-18 finding)
   and cross-harness capture via hooks. Speed matters.
3. **Nobody plans.** If most sessions are plan-less, drift is dark. The phase
   strip ships alongside precisely because it's valuable on plan-less sessions.

## Strategic options (noted, not built)

- If HumanLayer open-sources building blocks (their FAQ says coming), a gurgeh
  ingester for their artifact format makes gurgeh the independent auditor of
  QRSPI shops — the "trust but verify" vendor is more credible when it's not
  also the workflow vendor.
- Dex's "don't outsource the thinking" narrative is a ready-made pitch hook:
  every talk creates demand for proof that you didn't.
