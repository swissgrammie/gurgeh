# TODOS

Items deferred from the engineering review of Approach B (`/plan-eng-review` on 2026-05-10). Each entry has the context an engineer picking it up later needs.

## T1 — Approach C: read-receipt attestation

**What:** Per-section "Mark understood" attestations committed as Chronicle trailers (`Chronicle-Reviewed-By`, `Chronicle-Reviewed-At`, `Chronicle-Sections-Marked`). Reviewer sees in commit/MR which sections the author actually engaged with. Behavioral accountability layer on top of Approach B.

**Why:** If cold-watch on Approach B reveals rubber-stamp behavior persists despite richer MR descriptions, attestation becomes the next intervention. Adds a behavioral accountability mechanism: "no Chronicle-Reviewed trailer" can become a soft block.

**Pros:** Compounds with team culture work. Distinguishes engagement from rubber-stamp without surveillance theater. Reuses existing trailer infrastructure.

**Cons:** Behavioral design is sensitive — risks feeling like surveillance if rolled out clumsily. Per-section UI work adds polish surface.

**Context:** "Mark understood" button in Approach B ships as a no-op placeholder. The full attestation behavior is this TODO. Decision to defer was: behavioral mechanism on top of an unvalidated surface is premature.

**Depends on / blocked by:** Cold-watch results from Approach B. Decide based on whether reviewer behavior actually changes after intent is surfaced.

## T2 — Post-push hook for auto-triggering `chronicle mr-update`

**What:** Replace the explicit `chronicle mr-update` step with a `post-push` git hook (or jj equivalent) that invokes mr-update automatically after every push. Engineer doesn't have to remember the second command.

**Why:** Codex's outside-voice finding #5: "explicit `chronicle mr-update` creates a dead step in the critical path. The cold-watch volunteer will push, forget the extra command, open GitLab, and the 'full flow' will visibly fail." Risk is real but mitigated for the wedge by clear UI instructions.

**Pros:** Removes a forgettable step. Cold-watch survives an engineer who isn't yet trained on the workflow. Closes the loop seamlessly.

**Cons:** Hooks add a debug surface (silent failures, ordering issues with other hooks, jj vs git hook mechanics). Implementation effort: 1-2 days.

**Context:** Plan ships explicit-now. Open Question 3 in the design doc made this explicit choice. TODO is the implicit-later upgrade.

**Depends on / blocked by:** Approach B shipping with explicit `mr-update`. Cold-watch evidence on whether forgetting is a real failure mode.

## T3 — Per-repo `.chronicle/config.toml` for multi-GitLab support

**What:** Per-repo configuration file checked into version control with the GitLab base URL + project ID + upstream ref. Token still via env var (`CHRONICLE_GITLAB_TOKEN`).

**Why:** Engineers working across multiple GitLab instances (e.g., Heirloom + a personal project on gitlab.com) need different config per repo. Env-var-only requires direnv or shell-rc tricks. Per-repo config is cleaner.

**Pros:** Multi-GitLab case clean. New engineer cloning a Chronicle-enabled repo gets the integration config for free.

**Cons:** Repo-level config in version control. Adds a per-repo onboarding step (someone authors the config once).

**Context:** Approach B chose env vars only (Q4=B). This TODO is the multi-GitLab upgrade for when Chronicle gets used outside Heirloom.

**Depends on / blocked by:** Heirloom adopting Chronicle. External users requesting multi-GitLab support.

## T4 — Auto-create MR if doesn't exist on first push

**What:** If `chronicle mr-update` runs and no MR exists for the branch yet, create one via the GitLab API (`POST /projects/:id/merge_requests`) instead of queuing.

**Why:** Removes the "queued, waiting for manual MR creation" intermediate state. Engineer pushes, MR appears with description populated, reviewer is assigned automatically.

**Pros:** Smoother first-push experience. Closer to "magic" for the cold-watch volunteer.

**Cons:** Requires extra GitLab API surface (MR create, possibly assignee assignment). Edge cases multiply (what if a draft MR already exists with a similar branch?). Approach B explicitly chose NOT to handle this.

**Context:** Plan's error model documents "first push, no MR yet" as queued; this TODO would replace that with auto-create.

**Depends on / blocked by:** Approach B in production with cold-watch evidence on whether the queue-then-manual-create UX is friction-free or annoying.

## T5 — IDE extension surface

**What:** Cursor or VS Code extension that surfaces Chronicle review at the moment the engineer is reviewing a diff, without a context switch to a browser.

**Why:** Some engineers will prefer an in-editor surface to an `http://localhost:<port>` browser tab. Closes the "no context switch" gap that the web UI doesn't fully solve.

**Pros:** Goes where the engineer already is. Could surface intent during code WRITING too, not just reviewing.

**Cons:** Multi-month investment. Two extensions (Cursor + VS Code). Wrong scope for the wedge. Approach B explicitly considered and rejected this for the wedge phase.

**Context:** Considered as Approach D in the office-hours session. Rejected as "wrong scope for a wedge." Bookmarked for post-cold-watch if browser-based review proves insufficient.

**Depends on / blocked by:** Cold-watch evidence that the web UI surface is rejected by engineers, OR strong external pull from another use case.

## T6 — Orphan-row cleanup for `pending_mr_updates` table

**What:** A maintenance task or scheduled command that cleans up `pending_mr_updates` rows scoped to repos that no longer exist (engineer deleted the repo, moved it, etc.).

**Why:** Eng review chose B (extend chronicle-storage SQLite) for queue persistence. The trade-off was: queue rows persist across repo deletes. Without cleanup, the queue grows indefinitely.

**Pros:** Keeps the SQLite store clean over time. Avoids a future "why is my .chronicle/index.db 500MB" issue.

**Cons:** Trivial in scope; just hasn't been written yet.

**Context:** Eng review Q5 trade-off. The skill review noted this as the only real downside of the SQLite approach.

**Depends on / blocked by:** Ship Approach B first; revisit at 30-day adoption check.
