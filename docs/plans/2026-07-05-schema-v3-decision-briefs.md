# Event Schema v3 — Founder Decision Briefs (ITW-22)

**Source of truth:** `docs/plans/2026-07-02-event-schema-v3-design.md` (DRAFT, §9 open questions) · `docs/BUSINESS_PLAN.md` §9 Phase 0.
**Framing:** every brief is judged through the doc's own permanence lens — is the choice inside the public schema / hashed surface (irreversible after Phase 1 publishes) or outside it (reversible config/ops)?

| ID | Question | Recommendation |
|---|---|---|
| SQ1 | Approval scope granularity | Ship prompt-level `scope_root`, but type `ApprovalBody.subject` as `{kind, id}` before publish so per-task/per-file become additive subject kinds, never a contract break. |
| SQ2 | Message text in hashed records | Pointer + digest only in the chain; pre-name an erasable content-addressed blob sidecar as the sanctioned escape hatch. Never embed text in the chain. |
| SQ3 | Spool retention | Confirm prune-after-log with `--keep-spool`, gated on session end + verified chain append + zero corrupt lines. Reversible local hygiene, not schema contract. |
| SQ4 | Redaction-policy changes and identity | Pin `policy_version` per project as an explicit-bump boundary guard: new captures always use current policy; re-derivation across a policy boundary requires a logged `--policy-bump`. |
| SQ5 | Stop-hook append cost | Ratify inline v3 emission with a canary metric and a pre-agreed p95 fallback threshold. Nothing hashed depends on where emission runs. |

---

### SQ1: Approval scope granularity

**Question:** Should `review.approved`'s `scope_root` bind a whole prompt's event set at launch, or must per-task/per-file binding exist from day one?

**Options:**

1. **Prompt-level only, as drafted (§4.3).** Matches the product's declared primary review unit; zero extra UI. Risk: `ApprovalBody.subject` is an untyped prompt-id string, so adding finer subjects later is a public-schema break after Phase 1 publishes.
2. **Prompt-level, with a typed subject (recommended).** Change `subject: String` to `subject: { kind: "prompt", id }` (or add `subject_kind`) before publish. Cost: one struct field now, while §1 says field names may still change. Finer grains later become new subject kinds + subset Merkle roots — additive, never a break.
3. **Per-task binding from day one.** Disqualified by the code: task IDs are `Uuid::new_v4()` (`crates/gurgeh-reader/src/tasks.rs:200,230,336`) and tasks come from heuristic extraction (numbered plans, transition phrases). Binding a signed approval to a random, re-ingest-*unstable*, parser-version-dependent grouping is exactly the mutability §2.2's linkage note bans from hashed records — the same reason prompt-id itself stays out of them.
4. **Per-file from day one.** Representable (subset root), but `file.changed` is partly regex-*inferred*, which the attribution rule (§2.1) excludes from attestation-grade output; plus a partial-approval UI in week 3. High cost, weak foundation.

**Interactions:** SQ2 (pointer+digest bodies define what "approved" lets an auditor *read* — orthogonal to scope but shapes partner conversations); the §2.2 decision to keep grouping out of hashed records (same logic kills per-task now); §6.3 legacy "approved (unbound)" display (coverage UI already handles heterogeneous approvals); Phase 3 signing (whatever `subject` shape ships is what Fulcio signatures cover forever); Phase 2 CI gates (`gurgeh log verify` coverage semantics stay one-root-per-prompt simple).

**Recommendation:** Option 2. Prompt-level is the honest unit today — it is the only grouping with a deterministic, content-derived id (`Prompt::deterministic_id` over session sets), and the sorted-ids Merkle mechanism already generalizes to subsets, so no cryptographic capability is foreclosed. Typing the subject costs minutes now and buys a permanent no-break path to per-task/per-file once task identity becomes content-addressed (note that prerequisite in the Phase 1 backlog). Reversibility: fully reversible upward — finer granularity is additive later; shipping an untyped subject is the only irreversible mistake on the table.

---

### SQ2: Message text in hashed records

**Question:** Should the immutable log ever embed full conversation text, or only a transcript pointer + content digest (§5.2), given auditors then need the user-retained transcript to *read* what was said?

**Options:**

1. **Pointer + digest only, as designed.** Zero cost now; the digest is a cryptographic commitment — anyone holding the transcript can prove content matches, which is the attestation primitive Phase 3 actually signs. Fully reversible: §2.1 makes new event kinds schema-compatible, so if durable readable copies are ever demanded, the additive escape hatch is Option 3's erasable sidecar — no contract break, and no need to ever put text in the chain.
2. **Opt-in full-text event kind now.** Puts redacted text inside the hash chain. Irreversible in the worst way: a redaction-rule miss (secret, PII, GDPR-erasure request) is permanently welded into a chain you've told auditors never rewrites — erasing it breaks every subsequent `entry_hash` (§4.1). Also amplifies SQ4: every policy change re-mints every message event.
3. **Content-addressed blob sidecar (later, if demanded).** Log keeps the digest; redacted text lives at `~/.gurgeh/blobs/<sha256>`, verifiable against the digest, erasable without touching the chain. Solves the real gap — transcript retention is Claude Code's, not ours (default cleanup ~30 days; §6.3 already handles deleted transcripts as second-class `ingest.noted`). Purely additive, so deferring costs nothing.

**Interactions:** SQ3 (pruning the spool removes another raw source — raises the stakes on transcript retention, strengthening the sidecar case); SQ4 (full text in-log multiplies re-mint churn on policy changes); §4.3 approval binding (unaffected — `scope_root` binds event ids, which already commit to digests); the Phase-2 metadata-only sync posture and the redaction companion doc both assume text never syncs; BUSINESS_PLAN §9's 2–3 regulated discovery conversations are the evidence channel for whether Option 3 is ever needed.

**Recommendation:** Option 1, and name Option 3 in the doc as the sanctioned escape hatch. The asymmetry decides it: pointer+digest is reversible (additive kinds), while text-in-chain is the one unfixable mistake under the doc's own permanence lens — an immutable log containing unredactable content contradicts redact-before-hash's whole argument (§5.1) and turns any redaction bug into a permanent liability you've signed. No regulated partner has yet asked for in-log text; if discovery says auditors need durable readable copies, ship the erasable blob sidecar — durability without immutability. The codebase confirms readability isn't blocked today: `ConversationMessage.text` in sessions views serves the dashboard locally.

*[Coherence adjustment: the original Option 1 justified reversibility by noting "a text-bearing kind can be added post-launch" — the very move Option 2 calls irreversible and the recommendation forbids. Reworded so the sanctioned fallback is the sidecar (Option 3), consistently.]*

---

### SQ3: Spool retention

**Question:** After a session's spooled hook events are canonicalized into the hash-chained log, does Gurgeh delete the spool file by default, or keep it as the verbatim "ur-source"?

**Options:**

1. **Prune-after-log, `--keep-spool` escape hatch (doc's rec) — with guardrails.** Prune only when: session ended, every event appended with the chain head mirrored into `index.db` (§4.1's second witness), and zero corrupt/unmatched lines — anomalous spools are retained and logged as `ingest.noted`. Near-zero cost: for observed events the log body *is* the redacted verbatim payload (§2.2), so nothing informational is lost; each file deletion is irreversible but content-duplicated in the log. `--keep-spool` is also the knob for anyone who wants full re-derivation fidelity across future redaction-policy bumps (see SQ4).
2. **Keep verbatim forever.** The "ur-source" claim is weaker than it sounds: the spool is already post-capture-redaction (64KB truncation in the hook handler + the planned denylist), and the true raw source — Claude Code's transcript — survives regardless. Keeping it means unbounded duplicate disk, old-policy secrets lingering, and a second unchained, unsignable copy that Phase 3 cannot attest — a discrepancy surface exactly where an auditor will look.
3. **TTL/compressed archive.** Splits the difference but builds local retention machinery in Phase 0; the business plan puts "retention" on the paid line. Scope creep with no buyer.

**Interactions:** **SQ5** (a debounced canonicalizer would make the spool the *only* copy until verified append; the prune ordering above is the crash-safety contract either way — inline emission keeps it trivial). **SQ4** (a policy upgrade can't re-derive observed events from a pruned spool — but the log is append-only, so a kept spool wouldn't let you scrub already-logged content either; SQ4's boundary guard makes churn deliberate, and its `--policy-bump` semantics for observed events are defined to work post-prune). Redaction design §2 threat model (local disk = LOW stakes). Spike principle "never lose data" — satisfied: canonicalization *is* the durable copy; anomalies are retained.

**Recommendation:** Confirm Option 1. Once canonicalized, the spool is a byte-duplicate with no chain, no signature, and no attestation value — the only things it adds are disk usage and a place where content a future policy would scrub keeps living. Crucially, this is **not** a permanence decision: spool retention is local disk hygiene, outside the public schema contract and outside the signed surface, so the default is fully reversible later via a config flip — unlike every hashing/immutability choice in this doc. Decide it cheaply and move on.

---

### SQ4: Redaction-policy changes and event identity

**Question:** When a redaction-policy change makes re-ingest re-derive events under new ids, do we accept that implicitly, or pin `policy_version` per project so identity only ever changes via an explicit policy bump?

**Options:**

1. **Accept as designed (implicit churn).** Zero work now. But the first policy change post-launch silently appends a parallel set of derived events into an *unprunable* log (§6.1) and craters approval coverage — new ids diverge from every `scope_root` (§4.3), so a no-op re-ingest reads as "M unreviewed events." The append-only mess is permanent even though the behavior fix is additive later.
2. **Hard pin: re-ingest always runs the pinned policy.** Maximal stability, but requires every historical detector (vendored gitleaks builds, entropy rules — the redaction doc records `detector_version`) to stay executable forever, and delays security improvements — clashing with the redaction doc's over-redact-never-under-redact posture.
3. **Pin as a boundary guard (recommended).** Store `policy_version` per project (small `user_version=2` addition, §6.2). Fresh captures always redact under the *current* policy — security never waits. Re-*derivation* of already-logged sources under a different policy is refused unless explicitly requested (`gurgeh reingest --policy-bump`), which appends an `ingest.noted` boundary event. Old rules never need to stay executable; ids change only via a recorded, deliberate act. **Bump semantics per source class:** transcript-derived events re-derive from the transcript (still present, Claude Code's file); observed events whose spool has been pruned (SQ3 default) re-redact the already-logged body under the new policy — monotone further redaction only, which is exactly the over-redact-never-under-redact posture, and users who want full-fidelity re-derivation across bumps keep spools via `--keep-spool`.

**Interactions:** §4.3 approvals/coverage (implicit churn falsely dilutes coverage — the exact signal the §8 CI gate keys on); SQ3 spool retention (pruning removes the capture-time re-derivation source for observed events, shrinking SQ4's blast radius to transcript-derived events; the bump semantics above make the two decisions compatible); SQ2 (pointer+digest bodies further shrink the redaction surface, hence churn); Phase 3 attestation (signed heads must not accrete unexplained parallel histories); redaction design open Q1 (hash retention) shares the `RedactionMarker` shape. One schema note to lock now: keep `policy_version` **marker-level only, never record-level** — a record-level field would churn 100% of event ids on any bump instead of only actually-redacted events.

**Recommendation:** Option 3. It preserves the invariant the whole doc exists for — re-ingest appends nothing new — while §5.2's honest consequence (visible content differs ⇒ id differs) still holds; it just can't happen *implicitly*. Cost is trivial pre-publish (one config value + one ingest check). The guard itself is ingest behavior, not hashed schema, so it stays tunable later — but Option 1's churn would permanently pollute users' append-only logs, so decide before launch.

*[Coherence adjustment: the original brief left `--policy-bump` re-derivation undefined for observed events once SQ3's default prune has run. Added explicit per-source-class bump semantics (monotone re-redaction of logged bodies for pruned observed events; `--keep-spool` for full fidelity) so SQ3 and SQ4 compose instead of conflicting.]*

---

### SQ5: Stop-hook append cost

**Question:** Should the Stop hook emit canonical v3 events (hash + chained append) inline per turn, or write spool-only and defer canonicalization to a debounced background process?

**Options:**

1. **Inline emission (doc's recommendation).** ~5 ms/event on top of a hook that *already* runs full single-session ingest inline today (`ingest_session_file` in `crates/gurgeh-cli/src/ingest.rs`: transcript parse + jj merge + storage) and is invisible to the user; failures are swallowed, never blocking Claude Code, under a 30 s installed timeout (`hooks_config.rs`). Even a heavy 50-tool turn is ~250 ms at turn end, when the agent is idle anyway. Zero new infrastructure.
2. **Spool-only + debounced background canonicalizer.** Keeps the hook at ~1 ms but requires a long-lived daemon Gurgeh doesn't have — new process management, crash/lag windows where the log trails the spool, and a stale `gurgeh log emit`/dashboard surface between debounces. High complexity for a latency problem nobody has measured yet.
3. **Inline with a tripwire.** Option 1 plus a canary metric (per-turn emission wall time in the hook log) and a pre-agreed threshold (e.g. p95 > 100 ms per Stop) that triggers building Option 2. Marginal extra work; converts "until the canary says otherwise" into an actual decision rule.

**Interactions:** **SQ3** (prune-after-log is only safe once canonicalization has run; a background canonicalizer widens the spool-lingering window and complicates prune timing — inline keeps prune-after-log trivial). **§4.3 approval binding** (`scope_root` is a Merkle root over the prompt's events *at approval time*; a lagging canonicalizer means an approval can bind fewer events than actually occurred — silent under-coverage. Inline eliminates the lag). **§4.2 re-ingest stability** makes this decision safe either way: sources are re-read, never re-clocked, so a crashed or deferred emission is always recoverable idempotently.

**Recommendation:** Ratify inline, as Option 3 (inline + canary tripwire). The permanence lens actually cuts *for* inline: this is purely operational, not contract — `event_id` hashes only the record (`occurred_at` comes from spool `received_at`; `writer`/`seq`/`appended_at` live in unhashed `LogMeta`, §2.2), so event bytes are identical whichever process emits them. Fully reversible post-launch: switching to a background canonicalizer later changes nothing an attestation signs over. Don't build a daemon to solve a 5 ms problem.

---

## Suggested decision order

Order by irreversibility first, dependency second:

1. **SQ2** (message text) — the most upstream contract choice: it fixes what hashed bodies contain, and the only unfixable mistake on the whole slate lives here.
2. **SQ1** (approval scope) — the other pre-publish contract edit; the `subject` typing must land before `gurgeh/event/3` publishes at Phase 1 launch, and its scope semantics assume SQ2's pointer+digest bodies.
3. **SQ4** (policy pinning) — pre-launch behavior guard; deciding it early also locks the marker-level-only `policy_version` schema note and defines the bump semantics SQ3 depends on.
4. **SQ5** (inline emission) — operational; deciding it before SQ3 keeps prune timing trivial (canonicalization completes at turn end, so "session ended ⇒ safe to prune" holds).
5. **SQ3** (spool retention) — last and cheapest: fully reversible config, and its guardrails simply inherit SQ5's inline timing and SQ4's bump semantics.

Net: SQ1, SQ2, and SQ4 must be resolved before the Phase 1 public schema publishes; SQ3 and SQ5 are reversible operational defaults that can be revisited at any time without touching the signed surface.
