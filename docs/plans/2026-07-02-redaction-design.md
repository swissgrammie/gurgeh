# Redaction Design — Secrets Must Not Leave the Machine

**Status: APPROVED — founder resolved all §7 open questions 2026-07-13 (ITW-23; recommended paths from the decision briefs adopted as-is)**
**Date:** 2026-07-02
**Business plan anchor:** BUSINESS_PLAN.md §9 Phase 0 — "Redaction design (Phase 0 design, enforced before anything leaves the machine)." Captured transcripts today contain raw `.env` contents and token-bearing stdout; a Team sync server without this is the single worst attack target we could build, sold to CISOs.
**Siblings:** `docs/plans/2026-07-02-event-schema-v3-design.md` (§5 canonical-serialization/hash ordering — redaction is applied *before* hashing); `docs/plans/2026-07-02-hooks-capture-spike-design.md` (the spool's 64KB stdout/stderr truncation was the first capture-time-redaction posture; this doc supersedes and extends it).

---

## 1. Threat model

### What secret-bearing data actually flows through Gurgeh (verified against the code)

| Data class | Where it lives | Example |
|---|---|---|
| File contents read by the agent | `ToolCall.result` (Read tool returns the raw body; `gurgeh-schema/src/lib.rs:298`), spool `tool_response` | agent runs `Read(.env)` to debug config → full `.env` body persisted |
| Command stdout/stderr | `CommandExecution.stdout/stderr` (`lib.rs:371`), spool `tool_response.stdout/stderr` | `printenv`, `aws sts get-session-token`, `cat ~/.netrc`, a test runner echoing `DATABASE_URL` |
| Commands themselves | `CommandExecution.command`, `ToolCall.input` | `curl -H "Authorization: Bearer ghp_…"` |
| File contents written by the agent | `ToolCall.input` (Write `content`, Edit `new_string`) | agent scaffolds a config file with a real key pasted from the prompt |
| Secrets in human prompts | `ConversationMessage.text` / `Prompt.user_message` | user pastes an error log or config blob containing a token |

All of this is stored as plain JSON under `~/.gurgeh`, and the source transcript under `~/.claude/projects/` is rawer still (we don't control it).

### Adversary per boundary — guarantees strengthen at each one

| Boundary | Who sees it | Adversary | Stakes | Guarantee |
|---|---|---|---|---|
| **Local disk** (`~/.gurgeh`, spool) | The user, on their own machine | Backup exfil, other local processes, laptop theft | **LOW** — the transcript next door already holds the same secrets; over-scrubbing here destroys review fidelity for no attacker delta | Best-effort *minimization* (denylist + truncation) |
| **`mr-update` egress** | Everyone with repo access; **public** on OSS repos; permanent in forge history | Anyone on the internet | **HIGH** — a leaked PAT in a PR description is an incident today | **Hard guarantee**: pattern+entropy scan, truncate-or-hash by default, CI-regression-tested |
| **Future Team sync** | The whole org, aggregated, on a server | The reason someone attacks Gurgeh at all | **HIGHEST** — N developers × every session × one target | Same hard guarantee as egress, enforced server-*and*-client side; metadata-only sync is the default posture (BUSINESS_PLAN §9 Phase 2) |

**Principle:** redaction is not one filter, it is a ratchet. Capture-time minimizes what we ever hold; egress-time guarantees what leaves; each boundary's guarantee must hold even if the previous layer failed (an old un-minimized store must still egress clean).

## 2. The three enforcement layers

### 2a. Capture-time (spool writer) — minimization, LOW-stakes, must stay fast

Integration point: `truncate_tool_output` in `crates/gurgeh-cli/src/hooks.rs` (called from `SpoolWriter::append_value`), which already caps `tool_output`/`tool_response` `stdout`/`stderr` at 64KB. Extend the same pre-spool pass with a **path denylist** for file-content events: when the payload's `tool_name` is `Read`/`Write`/`Edit` and `tool_input.file_path` (basename or path suffix) matches the denylist, drop the content-bearing fields (`tool_response` file body, `tool_input.content`/`new_string`/`old_string`) and insert the redaction annotation (§4) in their place. The event itself — path, tool, timing, exit — is kept; only the *contents* go.

Concrete default denylist (glob, matched against basename and path suffix):

```
.env  .env.*  *.env
*.pem  *.key  *.p12  *.pfx  *.jks  *.keystore  *.asc  *.gpg
id_rsa*  id_ed25519*  id_ecdsa*  id_dsa*  *.ppk
credentials  .netrc  _netrc  .npmrc  .pypirc  .git-credentials  .htpasswd
.aws/credentials  .kube/config  .docker/config.json  .config/gcloud/*
*.tfstate  *.tfstate.backup  secrets.yml  secrets.yaml  secring.*
```

Two hard constraints inherited from the spike design:
- **Budget:** the hook handler measured 5.0ms/invocation; a basename glob match is O(list) string ops — fine. Full regex/entropy scanning is **not** done at capture (it would multiply the budget and the transcript keeps the raw text anyway).
- **Ordering:** redaction/truncation is applied **before** content hashing, per the schema v3 canonical-serialization ordering (`docs/plans/2026-07-02-event-schema-v3-design.md` §5). Content-addressed event IDs are computed over the *redacted* payload — so re-ingest is stable, and verifying a record never requires recalling a secret.

Honest limitation, stated once: capture-time redaction cannot reach `~/.claude/projects/*.jsonl` — that file is Claude Code's, and it stays raw. The same denylist should therefore also run at **ingest** where `crates/gurgeh-reader/src/jsonl.rs` populates `ToolCall.result` / `CommandExecution.stdout` from the transcript, so `~/.gurgeh` is minimized even for retroactive ingest (open question 2 on how aggressive to be).

### 2b. Egress-time (`mr-update` + any future sync) — the HARD guarantee

Everything that leaves the machine passes through **one choke point**: a new `redact_for_egress(&str) -> Redacted` in a `redaction` module (proposed home: `gurgeh-reader/src/redaction.rs`, or a small `gurgeh-redact` crate so `gurgeh-app` and a future sync server share it). It runs the full pattern+entropy scan (§3) and replaces every finding with `[REDACTED:<rule-id>:<hash8>]` — truncate-or-hash by default, never pass-through.

Call sites today (both in `crates/gurgeh-cli`):
1. `review::render_mr_description` (`review.rs:207`) — currently emits the **user prompt verbatim, blockquoted**, plus task names and per-file rationales extracted from conversation text. Wrap its return value before use.
2. **Before enqueue, not before send:** `mr_update::enqueue_if_absent` persists the already-rendered block into `PendingMrUpdate.description`, and `retry_single_entry` later PATCHes it verbatim. Redacting at render time (site 1) covers both paths; a debug assertion in `Forge::patch_description` (`forge.rs`) that the body scans clean is the belt-and-braces backstop.
3. Phase 1's "shareable session report" and any Phase 2 sync payload get no other route: the rule is *no string reaches a network client without passing `redact_for_egress`*, enforced by the CI regression test (§5).

### 2c. Display-time (dashboard) — lowest stakes, mask-with-reveal

`gurgeh-app`'s review UI shows the same raw fields locally. Run the same scanner, render findings masked (`ghp_••••…`) with click-to-reveal — the user owns the data and often *needs* to see it (that's the review). This is UX polish, not a security boundary; it doubles as free tuning telemetry for false positives. Phase 1–2, never a launch blocker.

## 3. Ruleset strategy — reuse, don't invent

**Decision: vendor the gitleaks ruleset** (`config/gitleaks.toml`, MIT, ~184 rules) and compile it with the Rust `regex` crate.

Why gitleaks over the alternatives (researched 2026-07-02):
- **Portable by construction:** gitleaks is Go; Go `regexp` is RE2 — no lookaheads/backrefs anywhere in the ruleset, so every pattern compiles under Rust `regex` (same RE2 family). Each rule ships `id`, `regex`, optional per-rule `entropy` gate, and `keywords` that map directly onto an `aho-corasick` prefilter + `regex::RegexSet` fast path.
- **MIT** — vendorable with attribution. TruffleHog v3 has ~800 detectors but they are AGPL-3.0 Go *code*, not data — a license and porting non-starter. GitHub's own patterns are proprietary (only the provider table is published). Yelp detect-secrets (Apache-2.0) has a far smaller pattern corpus; its value is the entropy heuristics, which we take (below).
- It is the de facto standard (GitLab's pipeline secret detection builds on it). Caveat to track: gitleaks is declared feature-complete with a successor ("Betterleaks") announced — we pin a vendored copy and refresh deliberately, which is what we'd do anyway (a silent ruleset change must not change hashes or CI behavior unreviewed).

**Entropy fallback for unknown-format tokens** (detect-secrets' battle-tested defaults): Shannon entropy ≥ **4.5 bits/char for base64-alphabet** strings, ≥ **3.0 for hex**, on candidate tokens of length ≥ 20 appearing in assignment/header context (`\b(?i)(key|token|secret|password|passwd|pwd|credential|authorization|bearer)\b` within the line). If transcript noise makes entropy too shouty, ripsecrets' (MIT, Rust) probability-of-random-match heuristic is the named fallback.

**False-positive posture:** asymmetric by boundary. On **egress: over-redact, never under-redact** — a spurious `[REDACTED:generic-high-entropy:a1b2c3d4]` in a PR description costs a shrug; one real PAT costs an incident and the company's entire pitch. Tuning pressure-relief goes to the *display* layer (reveal), a per-repo allowlist (`.gurgeh/redaction.toml`: allowlisted rule-ids, path globs, and known-fake literals such as documentation examples), and never to weakening egress defaults. On **capture**, the denylist is deliberately path-scoped (no entropy) precisely so false positives can't eat review fidelity.

## 4. The `redacted` annotation

A redaction is recorded, never silent. Wherever content is dropped or a span replaced, this object takes its place (as a field annotation at capture, as an inline `[REDACTED:…]` marker plus a sidecar list on rendered egress):

```json
{
  "redacted": true,
  "rule_id": "github-pat",            // gitleaks rule id | "path-denylist" | "entropy-base64"
  "detector_version": "gitleaks-8.x-vendored-2026-07-02",
  "field": "tool_response.stdout",     // or byte-span for inline replacement
  "original_sha256_16": "a1b2c3d4e5f60718", // truncated SHA-256 of the original bytes
  "original_len": 40
}
```

- **The original is NEVER stored.** The truncated hash exists for two purposes: **dedup** ("this same secret appeared in 14 events — one credential leaked, not fourteen") and **audit** ("was the string in this incident report the thing Gurgeh redacted?" — hash the candidate and compare). Truncation to 64 bits keeps the audit/dedup property while making the hash useless as a full-preimage oracle; whether even that is too much for low-entropy originals (e.g. weak passwords) is open question 1.
- The annotation is part of the canonical, hashed event payload (schema v3 §5) — so redactions are themselves immutable, attestable facts: an auditor can see *that* a `.env` read was captured-and-redacted on a given date, by which rule, without anyone being able to recover the contents.

## 5. CI regression test design

A fixtures corpus of **known fake secrets** that must never survive any egress render:

- `crates/gurgeh-reader/tests/fixtures/known_secrets.toml` — canonical AWS doc key (`AKIAIOSFODNN7EXAMPLE` + fake secret key), a well-formed fake GitHub PAT (`ghp_` + 36 alnum) and fine-grained PAT (`github_pat_…`), Slack `xoxb-…`, Anthropic-shaped `sk-ant-…`, a full `.env` body (DB URL with password, `STRIPE_SECRET_KEY=…`), a PEM `-----BEGIN RSA PRIVATE KEY-----` block, a 44-char high-entropy base64 string, and — as **negative controls** — a git SHA, a UUID, and a normal English sentence that must all survive.

Tests (all `cargo test --workspace`, so they run in the existing `.github/workflows/ci.yml` job with zero pipeline changes):
1. **Unit:** every fixture string, fed to `redact_for_egress`, comes back without the literal and with the right `rule_id`; negative controls pass through untouched.
2. **Egress integration (the one that matters):** build a synthetic `Prompt` whose `user_message`, task names, and file rationales each embed fixture secrets; run `render_mr_description` → assert **no fixture literal appears anywhere in the output**, including the `PendingMrUpdate.description` written by the `NoMrYet` path (extends the existing wiremock tests in `mr_update.rs`).
3. **Capture:** a synthetic `PostToolUse` payload for `Read` of `/proj/.env` through `SpoolWriter::append_event` → spooled line contains the annotation, not the body.
4. **Ruleset sanity:** the vendored TOML compiles — every rule's regex builds under `regex::RegexSet` — so an upstream refresh can't ship a silently-dead rule.

This suite is the *definition* of the hard guarantee: a change that lets any fixture through is a red CI, not a code-review judgment call.

## 6. Phase mapping

| Phase | Ships | Gate meaning |
|---|---|---|
| **Phase 0 (now)** | This design; capture-time posture partially in place (64KB truncation in `hooks.rs`); path denylist in `SpoolWriter` + fixtures corpus + tests 1/3/4; redaction annotation shape agreed jointly with schema v3 §5 | Architecture decision locked before schema publishes — retrofit is audit theater |
| **Phase 1 (before public launch)** | **Egress enforcement live**: vendored gitleaks + entropy scan wired into `render_mr_description` and the shareable session report; test 2 green as a launch gate; `.gurgeh/redaction.toml` allowlist; ingest-time denylist for retroactive JSONL | Nothing token-bearing can leave a launch user's machine via Gurgeh |
| **Phase 2 (sync server hard gate)** | Same `redact_for_egress` on every sync payload, client-side *and* re-verified server-side (defense against old clients); metadata-only default per BUSINESS_PLAN §9; display-time mask-with-reveal | **A sync payload that fails the scan is rejected, not queued.** No Team tier without this. |
| Phase 3 | Attestation signs hashes over already-redacted canonical content (free consequence of the §4 ordering) | — |

## 7. Founder open questions

> **All six RESOLVED 2026-07-13 (founder, ITW-23): recommended paths adopted as-is
> from `docs/plans/2026-07-05-redaction-decision-briefs.md`** (per-question
> options/tradeoffs/rationale live there; decision order was
> RQ1 → RQ6+RQ2 together → RQ5 → RQ4 → RQ3).

1. **Hash retention policy:** is a truncated (64-bit) SHA-256 of the original acceptable in the annotation, or should low-entropy classes (denylisted file bodies, anything matching a password-ish rule) store *no* hash — trading dedup/audit for zero offline-guessing surface? Alternative: HMAC with a per-machine key kept out of sync scope.
   **→ DECIDED (RQ1): class-split.** Truncated SHA-256 only for structured/entropy-gated detections (unguessable by construction — keeps the "one PAT leaked, not 14" dedup story); **no hash + bucketed `original_len`** for denylisted file bodies and password-context rules (a 64-bit hash of a weak password is an offline dictionary target, and annotations sync in Phase 2). HMAC ruled out: key-dependent bytes break re-ingest-stable event ids (schema v3 §5).
2. **Local-store minimization depth:** apply the path denylist at ingest so `~/.gurgeh` never holds `.env` bodies (cleaner story, some lost review fidelity — "what did the agent see in that config?"), or keep the local store full-fidelity and rely on the egress guarantee? Recommendation in this draft: minimize at ingest too; the transcript still has the raw text if the user truly needs it.
   **→ DECIDED (RQ2): minimize at ingest**, sharing RQ6's merged denylist matcher — one code path, two call sites (capture + ingest). Hard sequencing constraint: must land **with or before schema v3's content-addressed event ids become load-bearing**, or the same event hashes differently by arrival path. `~/.gurgeh` is the durable indexed copy that outlives Claude Code's transcripts and lands in backups — it must never hold what we promise never to leak.
3. **Verbatim prompts in PR descriptions:** redaction handles tokens, but prompts can leak *strategy/IP* no regex catches. Do we want an opt-out (`gurgeh pr --no-prompt` / summary-only mode) in Phase 1, or is verbatim-with-redaction the right default for the wedge?
   **→ DECIDED (RQ3): per-repo `pr_prompt = verbatim|summary|none`** in `.gurgeh/config.toml` + a `--no-prompt` flag, **defaulting summary on public repos, verbatim on private** (visibility from the forge API). Applied at render so the retry queue never holds a verbatim prompt. Forge description history is permanent — over-redaction is a shrug, a strategy leak is not.
4. **Ruleset refresh cadence:** pin the vendored gitleaks TOML and refresh manually per release (recommended), or add a CI job diffing upstream? And do we track the announced "Betterleaks" successor now or at Phase 2?
   **→ DECIDED (RQ4): pin + manual per-release refresh + a notify-only weekly drift tripwire** (canary.yml pattern: hash upstream `gitleaks.toml`, open/update one issue on drift; refresh stays a reviewed commit since `detector_version` sits inside hashed annotations). **Betterleaks: passive tracking now** — one refresh-checklist line ("check status + license") so a license surprise can't ambush the Phase 2 sync gate.
5. **Entropy scan aggressiveness at egress:** ship entropy ON by default at launch (over-redaction risk in noisy build output quoted in rationales), or gitleaks-patterns-only at launch with entropy ON as the Phase 2 sync default? Draft recommends ON everywhere — over-redact posture — but this is the main UX-vs-safety dial.
   **→ DECIDED (RQ5): entropy ON at egress from launch.** The FP surface is near-zero today (`rationale: None` is hardcoded, so egress is prompt + task names + paths + counts, and the gate already requires length ≥20 plus key/token/secret context); dialing down later is config, a PAT in forge history is forever. Revisit thresholds only when rationale extraction actually ships.
6. **User-extensible denylist in Phase 0** (`.gurgeh/redaction.toml` with extra globs, e.g. proprietary key formats at a regulated design partner) — small scope-add now vs Phase 1?
   **→ DECIDED (RQ6): ship in Phase 0** — `[capture.deny]` extra globs, **add-only** (defaults can never be removed), **fail-safe** (parse failure logs and keeps defaults). Annotations for user-glob hits take RQ1's no-hash class; `rule_id: path-denylist-user` distinguishes them in audits. Namespaced now so Phase 1's `[egress.allow]` slots into the same file without migration.
