# Redaction Design — Founder Decision Briefs (ITW-23)

Ground truth: `docs/plans/2026-07-02-redaction-design.md` (DRAFT, pending founder review) and BUSINESS_PLAN.md §9. Six open questions from the design doc's §7, each with options, interactions, and a recommendation. Two cross-question adjustments were made for coherence and are marked inline.

## TL;DR

| ID | Question | Recommendation |
|---|---|---|
| RQ1 | Hash retention in `redacted` annotations | **Class-split:** truncated SHA-256 only for high-entropy detections; no hash (and bucketed length) for denylist bodies and password-context rules |
| RQ2 | Ingest-time minimization of the local store | **Minimize at ingest**, sharing RQ6's merged denylist path; must land with or before schema v3 content-addressed IDs go live |
| RQ3 | Verbatim prompts in PR descriptions | **Per-repo `pr_prompt` mode** (`verbatim\|summary\|none`) + `--no-prompt`, defaulting summary on public repos, verbatim on private; applied at render |
| RQ4 | Vendored gitleaks refresh cadence | **Pin + manual per-release refresh + notify-only weekly drift tripwire** (canary.yml pattern); Betterleaks license check on the refresh checklist now |
| RQ5 | Entropy scan at egress launch | **Entropy ON from launch** — FP surface is near-zero today, over-redaction is reversible, a leaked PAT is not |
| RQ6 | User-extensible denylist timing | **Ship in Phase 0**: add-only, fail-safe `[capture.deny]` globs in `.gurgeh/redaction.toml`; annotations use RQ1's no-hash class |

---

### RQ1: Hash retention policy for redaction annotations

**Question:** Should the `redacted` annotation carry a truncated SHA-256 of the original for every redaction, or should low-entropy classes store no hash at all (or an HMAC keyed per-machine)?

**Options:**
1. **Uniform truncated SHA-256 (as drafted, §4).** Simplest; dedup+audit everywhere; fully deterministic on re-ingest. Risk: a 64-bit unsalted hash of a weak password or a mostly-known `.env` body is a trivial offline dictionary target — and annotations are exactly the metadata that syncs in Phase 2, so the guessing surface leaves the machine.
2. **Class-split (hash high-entropy only).** Truncated SHA-256 for structured/entropy-gated detections (PATs, AWS keys — unguessable by construction); `original_sha256_16: null` for path-denylist file bodies and any password-context rule (§3's `password|passwd|pwd` keyword set). Keeps the flagship dedup story ("one PAT leaked, not 14" — tokens, not file bodies, are the dedup unit) while zeroing the guessable surface. Cost: no audit-compare for denylisted bodies.
3. **HMAC-SHA-256, per-machine key out of sync scope.** Zero offline surface everywhere, local dedup/audit intact. But the annotation sits inside the canonically-hashed payload (schema v3 §5: redact→JCS→hash), so a lost or rotated key makes re-ingest emit different annotation bytes → different event_ids → broken hash chain. Also kills cross-machine dedup for Team sync and adds key management before Phase 0 ships anything.

**Interactions:**
- **Schema v3 §5 (shipped decision):** annotation bytes must be reproducible from source alone for re-ingest-stable event_ids — rules out any key-dependent scheme (Option 3).
- **RQ2:** capture-time and ingest-time redaction of the same content must yield identical annotations; Options 1–2 are deterministic and satisfy this.
- **RQ5/RQ6:** the entropy gate defines the "safe to hash" class; user-added denylist globs default to the no-hash class (RQ6 adopts this).
- **Phase 2 sync:** annotations are metadata and will sync — decide as if every hash becomes org-visible.

**Recommendation: Option 2 (class-split).** Hashing is only defensible where the original's entropy defeats guessing; for denylist bodies and password rules the hash buys near-zero dedup value at real offline-recovery risk (mr-update already ships prompts verbatim — don't add a second leak channel via metadata). Reversible in the safe direction only: hashes can be added later, even backfilled by re-ingest from raw transcripts, but a synced hash can never be un-leaked. Also bucket `original_len` (e.g. powers of two) for the no-hash class — exact password length is itself a hint.

---

### RQ2: Local-store minimization depth (ingest-time denylist)

**Question:** Should the §2a path denylist also run at ingest (`gurgeh-reader/src/jsonl.rs`), so `~/.gurgeh` never holds `.env`/key-file bodies, or should the local store stay full-fidelity behind the egress guarantee?

**Options:**
1. **Minimize at ingest (draft rec).** Same denylist, same §4 annotation, applied where `collect_tool_results` populates `ToolCall.result` / `CommandExecution.stdout` (jsonl.rs ~499; `file_path` is already parsed at 535). Cost: the reviewer loses "what exactly did the agent see in that config" inside Gurgeh — but the raw transcript at `~/.claude/projects/*.jsonl` still has it. Low implementation cost; fidelity loss is recoverable.
2. **Full-fidelity local store.** Preserves review fidelity; the threat model rates local disk LOW anyway. But `~/.gurgeh` is the *durable, indexed* copy — Claude Code prunes its transcripts, so over time Gurgeh becomes the only long-lived secret store on the machine, and it lands in backups. Leakage there is unrecoverable; and it forks event hashes (below).
3. **Minimize by default + `--full-fidelity` ingest flag.** The pressure valve if design partners demand config visibility. Defer; don't ship the footgun in Phase 0/1.

**Interactions:**
- **Schema v3 §5:** event IDs hash the *redacted* payload. If capture (hooks.rs `truncate_tool_output` path) drops bodies but ingest keeps them, the same event hashes differently by arrival path — dedup and re-ingest stability break. This alone nearly forces Option 1.
- **RQ1:** denylisted file bodies are the no-hash class; that applies to the ingest-time annotation too.
- **RQ6:** `.gurgeh/redaction.toml` globs must apply at *both* capture and ingest or the store is inconsistent again.
- **Phase 2 Team sync:** "the server only ever aggregates already-minimized stores" is the CISO sentence; a full-fidelity local store weakens it.

**Recommendation: Option 1 — minimize at ingest**, with a tightened schedule. *(Coherence adjustment: the original draft slotted this loosely into Phase 1 alongside egress enforcement, but RQ6 ships the denylist matcher in Phase 0 and both arrival paths — hook spool and Stop-triggered JSONL ingest — already coexist today. The binding constraint is therefore sequencing, not phase: ingest minimization must land **with or before** schema v3's content-addressed event IDs become load-bearing (v3 publishes at Phase 1 launch per BUSINESS_PLAN §9), and it must reuse the single merged denylist code path RQ6 builds — one matcher, two call sites. Landing it in the same change as the Phase 0 capture denylist is the cheap way to guarantee this.)* It's the conservative pick under the security-first lens, it's required for hash/dedup consistency with capture-time redaction, and it makes the ratchet story honest: Gurgeh never *holds* what it promises never to *leak*. Reversible: add Option 3's flag later if fidelity complaints are real; scrubbing an already-full, already-backed-up store is not.

---

### RQ3: Verbatim prompts in PR descriptions — strategy/IP leakage

**Question:** Should `gurgeh mr-update` keep posting the user's prompt verbatim into PR/MR descriptions (token-redacted), or does Phase 1 need a summary-only / `--no-prompt` opt-out?

**Options:**
1. **Verbatim-with-redaction only (status quo).** Zero cost, strongest wedge demo — intent-in-the-PR is the product. But `render_mr_description` (review.rs:221–228) blockquotes `user_message` verbatim, the retry queue persists it (`PendingMrUpdate.description`, PATCHed verbatim later), and forge history is permanent — on public repos a strategy leak is irreversible (GitHub keeps description *edit history* even after cleanup).
2. **`--no-prompt` flag only, default verbatim.** Hours of work: skip the prompt block, keep tasks/files/rationales/trailers. Cheap and reversible — but leakage still happens by default; users discover the flag after the incident.
3. **Flag + persisted per-repo mode, visibility-aware default.** `pr_prompt = verbatim|summary|none` in `.gurgeh/config.toml` — that file and its write path already exist (remote-backend choice, main.rs:821). Default **summary** when the forge reports the repo public, **verbatim** when private. One extra forge API field; mode applied at render time so the queue never holds a verbatim prompt. Modest cost, fully reversible.
4. **First-run interactive consent** (show the exact block before first post per repo). Best informed consent, but adds golden-path friction and doesn't cleanly cover the queued/retry path.

**Interactions:** RQ5 shares the same over-redact-by-default egress posture — decide them consistently. §2b's shipped rule "redact at render, not send" applies identically: strip the prompt before enqueue, since the retry queue re-sends verbatim. Phase 1's shareable session report needs the same mode switch. The shipped "mr-update is explicit, not a hook" decision softens but doesn't remove the risk. Caveat: summary mode's task names and rationales are themselves LLM-extracted from conversation text and can still carry strategy — that's what `none` is for.

**Recommendation: Option 3, in Phase 1.** This is the doc's own asymmetry (§3) applied to prose: over-redaction costs a shrug — the author can flip to verbatim per-repo or per-invocation in seconds — while one strategy leak on a public repo is permanent and unfixable. Visibility-aware defaults keep the wedge demo intact where it matters (private repos, the actual dev workflow) and protect the OSS/public case where the threat model rates egress HIGH. Defaults and modes can loosen later; leaked forge history cannot.

---

### RQ4: Vendored gitleaks ruleset refresh cadence

**Question:** Do we refresh the vendored gitleaks TOML manually per release, or add CI automation against upstream — and when do we start tracking the announced Betterleaks successor?

**Options:**
1. **Pure manual per-release refresh (doc's draft rec).** Zero infra; every rule change is a reviewed commit. Risk: staleness is a *security* failure here — a new token format upstream adds and we haven't pulled means under-redaction at egress, the one failure mode this design exists to prevent. Nobody notices until an incident.
2. **Automated upstream-diff CI with auto-PRs (renovate-style).** Stays fresh, but creates merge pressure on unreviewed regex changes and contradicts the doc's own posture (§3): a silent ruleset change must not alter hashes or CI behavior unreviewed — `detector_version` is embedded in canonically-hashed annotations (§4). Most moving parts.
3. **Hybrid: pin + notify-only weekly drift tripwire (recommended).** Vendored copy stays pinned; a ~20-line scheduled job hashes upstream `gitleaks.toml` and on drift opens/updates one issue. Refresh remains a deliberate, per-release, human-reviewed commit gated by §5 test 4 (all regexes compile) and the fixture corpus. Reversible by deleting the job.

**Betterleaks:** track passively now — one checklist line per refresh ("check Betterleaks status + license"), no migration work before Phase 2. Its license may not be MIT (TruffleHog's AGPL detectors already killed one option); we need to know *before* the Phase 2 sync hard-gate depends on ruleset choice, not after.

**Interactions:**
- **Schema v3 §5:** annotations carry `detector_version` inside the hashed payload, so any refresh changes downstream hashes — refreshes must be release-tied and reviewed, ruling out Option 2.
- **RQ5:** the entropy fallback is the safety net for token formats the pinned ruleset doesn't know yet. RQ5 lands entropy-ON, so staleness risk drops sharply and this cadence is sufficient; had entropy shipped OFF, refresh cadence would have been far more load-bearing.
- **Shipped precedent:** `canary.yml` already runs exactly this pattern weekly (notify-only upstream tripwire for Claude Code drift, outside PR CI). Zero new concepts.

**Recommendation: Option 3, with Betterleaks on the refresh checklist now.** Manual-only makes silence indistinguishable from safety; auto-merge violates the hash/review invariant; a notify-only tripwire gets awareness without ceding review. Fully reversible — delete one workflow file and it decays gracefully to Option 1.

---

### RQ5: Entropy scan on/off at egress launch (UX-vs-safety dial)

**Question:** Does `redact_for_egress` run the entropy fallback (detect-secrets thresholds) at Phase 1 launch, or gitleaks-patterns-only with entropy deferred to Phase 2 sync?

**Options:**
1. **Entropy ON at launch (draft posture).** Catches unknown-format tokens the 184 gitleaks patterns miss (internal/proprietary keys — exactly what a regulated design partner has). FP cost is a shrug-tier `[REDACTED:…]` marker; fully reversible by loosening config later.
2. **Patterns-only at launch, entropy ON at Phase 2 sync.** Cleaner PR descriptions, but any non-standard token a user pastes into a prompt egresses to forge history — irreversible — and it forks the guarantee into two tiers you must explain to CISOs.
3. **ON with a tightened gate** (raise min length 20→24, require assignment context not just keyword-on-line). A tuning knob within Option 1, not a separate launch posture; hold in reserve.

**Interactions:** RQ3: the user prompt is the *main* entropy surface at launch — a pasted error log with a token is precisely the catch case (and RQ3's summary default on public repos shrinks, but does not eliminate, that surface — private repos stay verbatim). RQ6: the `.gurgeh/redaction.toml` allowlist is the designed FP pressure valve; ship it alongside entropy-ON rather than Phase 1-late. §5 CI corpus: the 44-char base64 fixture plus git-SHA/UUID negative controls only mean anything if entropy is live. §6 Phase 1 gate: "nothing token-bearing leaves" is false under patterns-only for unknown formats. §2b: the retry queue persists descriptions, so an under-redacted render can egress repeatedly.

**Recommendation: Option 1 — entropy ON at egress from launch.** The doc's stated FP risk is mostly hypothetical today: `review.rs` hardcodes `rationale: None` (verified, review.rs:183), so no build output reaches the description — egress is just the prompt, task names, file paths, and counts, and the entropy gate already requires length ≥20 *plus* key/token/secret context, which is why the git-SHA/UUID negative controls pass. A long high-entropy string in that context inside a *user prompt* is far more likely a real pasted credential than noise. Reversibility is asymmetric: dialing entropy down later is a config change with the allowlist and ripsecrets fallback already named in §3; a PAT in forge history is a permanent incident. Revisit thresholds (Option 3) only when rationale extraction actually ships and widens the surface.

---

### RQ6: User-extensible denylist timing (Phase 0 vs Phase 1)

**Question:** Should `.gurgeh/redaction.toml` accept user-supplied *extra* capture-time denylist globs in Phase 0, or wait for Phase 1's allowlist work?

**Options:**
1. **Ship add-only extra globs in Phase 0.** A `[capture.deny] paths = [...]` section, merged into the hardcoded list; users can only *add*, never remove defaults. Cost is genuinely small: `toml = "0.8"` is already a gurgeh-cli dep, per-repo config loading precedent exists (`forge.rs`), the hook payload carries `cwd` (hooks.rs:237), and the glob matcher is being built anyway. Risk: a config-file schema commitment one phase early.
2. **Wait for Phase 1.** Zero Phase 0 scope. But capture minimization is irreversible in hindsight: every proprietary key-file body a design partner's agent reads in the interim sits in `~/.gurgeh` permanently, and a regulated partner cannot adopt Gurgeh at all until the glob lands.
3. **Env-var escape hatch (`GURGEH_DENY_EXTRA`).** No file-format commitment, but per-repo config via ambient env in a hook-spawned process is fragile and invisible — worst auditability of the three.

**Interactions:**
- **RQ2:** the merged list (defaults + user globs) is one code path applied at both capture and ingest — RQ2's sequencing constraint attaches here.
- **Schema v3 §5:** event IDs hash the *redacted* payload, so per-repo config makes re-ingest IDs config-dependent. Fine, but the annotation's `rule_id` should record `path-denylist-user` so audits distinguish default from user rules — and per RQ1, user-glob annotations take the **no-hash class** (null hash, bucketed length), since user-denylisted content is by definition not entropy-vetted. *(Coherence adjustment: hash class made explicit to match RQ1.)*
- **Phase 1 allowlist:** same file; namespace now (`[capture.deny]` vs future `[egress.allow]`) so Phase 1 slots in without migration.
- **5ms hook budget:** one stat + tiny TOML parse per invocation — negligible; parse failure must fail *safe* (log, keep defaults — never disable them).

**Recommendation: Option 1 — ship it in Phase 0, add-only, fail-safe.** Extra globs can only ever *increase* redaction, so the worst failure mode is over-redaction (recoverable — the raw transcript next door still exists), while waiting means unrecoverable accumulation of exactly the secrets a regulated partner cares about, plus a blocked partner. Marginal cost is a TOML section and ~30 lines given what already exists. The config key is sticky, but it's the same file Phase 1 needs anyway, so nothing is throwaway.

---

## Suggested decision order

Ordering matters because two chains run through these questions:

1. **RQ1 first** — the annotation's hash-class policy is shared vocabulary for everything downstream (RQ2's ingest annotations, RQ6's user-glob annotations, schema v3's hashed payload shape).
2. **RQ6, then RQ2 together** — they are one code path decided twice: RQ6 builds the merged denylist matcher in Phase 0; RQ2 fixes its second call site (ingest) and the sequencing constraint against schema v3 IDs. Deciding them in the same sitting prevents the arrival-path hash fork.
3. **RQ5, then RQ4** — RQ4's refresh cadence is explicitly conditioned on RQ5's answer (entropy-ON makes ruleset staleness a degraded-coverage problem instead of a hard gap; entropy-OFF would have forced a more aggressive cadence).
4. **RQ3 last** — independent of the others mechanically, but it should be decided under the same §3 asymmetry lens as RQ5, so deciding it after RQ5 keeps the egress posture consistent.

All six recommendations are mutually consistent after the two adjustments above, and none contradicts shipped architecture: schema v3 §5's redact-before-hash ordering, the "redact at render, not before send" rule, the explicit-not-hook `mr-update` decision, and the existing `canary.yml` tripwire precedent all hold.
