# Event Schema v3 — Append-Only Provenance Substrate

**Status: APPROVED — founder resolved all §9 open questions 2026-07-13 (ITW-22; recommended paths from the decision briefs adopted as-is)**

**Business plan anchor:** BUSINESS_PLAN.md §9 Phase 0 — "Event schema v3 — designed now, published at launch" + Phase 3 attestation "consuming the immutable event log designed in Phase 0 — signatures over content-addressed, re-ingest-stable records."
**Builds on:** `docs/plans/2026-07-02-hooks-capture-spike-design.md` (the spool at `~/.gurgeh/events/` is the seed of this schema; all payload shapes below are from its empirical addendum, Claude Code 2.1.198).
**Companion (separate doc):** redaction *rules* design. This doc defines the redaction *slot* only.

Product framing this schema serves: Gurgeh is a **machine-consumable provenance substrate** — signed (later), queryable, consumed by review agents, CI policy gates, and auditors. The human dashboard is one view over it.

---

## 1. Goals / non-goals

**Goals**

- One append-only event log per session, covering observed (hook), derived (transcript/regex), and VCS facts — with every derived fact labeled as such and traceable to its sources.
- Content-addressed, re-ingest-stable event IDs: re-processing the same sources appends nothing new.
- Tamper-*evident* storage (hash chain) that Phase 3 attestation can sign without rework — a signed trailer over a mutable blob is audit theater.
- A defined capture-time redaction slot, ordered *before* hashing.
- `PRAGMA user_version` migrations for `index.db`; sessions/runs/prompts become materialized views.
- OTel-GenAI attribute-name alignment where it costs nothing; explicit divergence where provenance and telemetry disagree.

**Non-goals (now)**

- **This is an internal design.** The public schema + reference emitter publish with the Phase 1 launch — don't rush a public contract in week 3. Field names below may still change; the *invariants* (append-only, content-addressed, observed-vs-inferred, redact-before-hash) may not.
- No signatures, keys, or sigstore integration (Phase 3 — but every decision here is made so that lands cleanly).
- No cross-machine sync, no server, no OTLP exporter (the alignment table makes a Phase-2 exporter mechanical).
- No transcript replacement: the conversation text stays in Claude Code's JSONL; the log stores what Gurgeh observed and derived, with pointers back.

---

## 2. Event model

### 2.1 Event kinds

| Kind | Attribution | Source |
|---|---|---|
| `session.started` | observed | SessionStart hook |
| `prompt.submitted` | observed | UserPromptSubmit hook |
| `tool.completed` | observed | PostToolUse hook (success channel ⇒ exit 0 for Bash — no numeric exit code exists in 2.1.x payloads) |
| `tool.failed` | observed | PostToolUseFailure hook (`error: "Exit code N"` string is the only place the code appears) |
| `turn.stopped` | observed | Stop hook |
| `session.ended` | observed | SessionEnd hook |
| `message.recorded` | derived | transcript JSONL (user/assistant message; body holds a pointer + digest, not full text — §5) |
| `tool_call.recorded` | derived | transcript `tool_use` blocks (incl. `is_error` for the non-Bash failures that fire *no* hook in 2.1.x) |
| `command.executed` | derived | transcript Bash extraction; superseded by a matching `tool.completed`/`tool.failed` where one exists |
| `file.changed` | derived | Edit/Write tool calls (near-observed) or regex over bash text (`sed -i`, redirects — genuinely inferred) |
| `compaction.recorded` | derived | transcript compaction markers |
| `outcome.derived` | derived | `derive_session_outcome` over corrected exit codes; `derived_from` lists the exit-code events it consumed |
| `vcs.snapshot.recorded` | observed | jj plumbing (change_id, commit_id, file list, diffstat) |
| `vcs.commit.recorded` | observed | git plumbing (`gurgeh commit`, baseline diffs) |
| `review.approved` / `review.changes_requested` / `review.comment.added` | observed | human action in the dashboard/CLI — first-class events, see §4.3 |
| `ingest.noted` | observed | ingest bookkeeping: unmatched spool events, corrupt-line counts, merge reports — anomalies are recorded, never dropped |

Phase 1 additions (schema-compatible, just new kinds): subagent start/stop, pre-compaction, notification hooks.

**The attribution rule:** regex-inferred file ops are fine for a review aid; they are **not provenance**. Any consumer producing an attestation-grade output MUST filter to `observed` (or display `inferred` facts as such). The schema makes the wrong thing unrepresentable: there is no way to write a derived fact without naming its sources.

### 2.2 Envelope

Two layers, and the split is the point: the **record** is hashed (identity), the **log metadata** is not (locality).

```rust
pub struct EventEnvelope {
    /// Content address: "sha256:" + hex(SHA-256(JCS(record))). See §3.
    pub event_id: String,
    /// The immutable, hashed part. Identical sources ⇒ identical record ⇒ identical id.
    pub record: EventRecord,
    /// Local append bookkeeping. NOT hashed — it describes where the record
    /// landed in *this* log, not what happened.
    pub log: LogMeta,
}

pub struct EventRecord {
    pub schema: String,                 // "gurgeh/event/3"
    pub kind: String,                   // §2.1
    pub session: SessionRef,            // source_session_id + project_path + UUIDv5 session id
    /// When the thing happened, from the SOURCE: spool `received_at` (written
    /// once at capture), transcript timestamp, or VCS commit time. Stable
    /// across re-ingest because the source is re-read, not re-clocked.
    pub occurred_at: DateTime<Utc>,
    pub attribution: Attribution,
    /// What was redacted before hashing (rule ids + optional digest of the
    /// removed content). Empty ≠ absent: an empty list asserts "policy ran,
    /// nothing matched." See §5.
    pub redactions: Vec<RedactionMarker>,
    /// Kind-specific payload. For observed events: the (redacted) verbatim
    /// hook payload. For derived events: the derived fact.
    pub body: serde_json::Value,
}

pub enum Attribution {
    Observed { channel: String },       // "claude-code-hook", "jj", "git", "gurgeh-ui"
    Inferred {
        /// The event ids this fact derives from — e.g. `outcome.derived`
        /// names the tool.completed/tool.failed events it consumed;
        /// a regex file.changed names the command.executed it was read from.
        derived_from: Vec<String>,
        method: String,                 // "transcript-parse", "regex:bash-file-ops", ...
    },
}

pub struct LogMeta {
    /// Per-session-log append sequence. THE ordering authority (§2.3).
    pub seq: u64,
    /// Hash-chain entry hash: sha256(prev_entry_hash || event_id). §4.1.
    pub entry_hash: String,
    pub prev_entry_hash: Option<String>,
    pub appended_at: DateTime<Utc>,
    /// Which gurgeh produced the derivation. Outside the hash on purpose:
    /// identity is WHAT was recorded, not who derived it or when. A parser
    /// upgrade that produces byte-identical facts mints zero new events; one
    /// that produces different facts mints new ids naturally (body changed).
    pub writer: String,                 // "gurgeh 0.x.y"
}
```

Linkage: `session` is on every record. Prompt membership is *not* a field on the record — a prompt is a grouping computed over sessions (today's `Prompt::deterministic_id` over the session-id set), i.e. a materialized view (§6.3). Baking a prompt id into hashed records would make event identity depend on grouping decisions, which change; that is exactly the mutability this schema exists to remove.

### 2.3 Ordering and clock skew

- **`log.seq` is the ordering authority** within a session log: assigned at append, strictly increasing, never reused.
- `occurred_at` / `received_at` are informational. Hooks run as separate processes; wall clocks jump (NTP, sleep/wake). If `occurred_at` regresses relative to the previous entry, the event is appended anyway at the next `seq`, and `gurgeh log verify` reports the regression as an anomaly note — **never an error**. Display sorts by `occurred_at`; causality and verification use `seq` and the chain.
- Cross-session global ordering is explicitly not promised. Consumers needing it sort by `occurred_at` and accept skew, same as any distributed log.

---

## 3. Canonical serialization: RFC 8785 (JCS)

**Choice: JSON Canonicalization Scheme, RFC 8785.** Runner-up was a documented deterministic serde encoding (e.g. canonical CBOR). JCS wins because:

1. It is a published RFC with test vectors — "canonical" is checkable against something we didn't write. A bespoke encoding makes every future adapter author (Phase 2) re-implement our quirks from prose.
2. The log stays JSON: greppable, `jq`-able, diffable in a debugging session. The spool is already JSONL; one text format end to end.
3. Rust support exists (`serde_json_canonicalizer` / RFC 8785 crates); verification in other languages is a library call — auditors and CI gates should not need our binary to verify.

**The one JCS footgun, addressed:** JCS serializes numbers per ES6 (IEEE-754 double). Schema rule: **every number in a hashed record must be an integer with |n| ≤ 2⁵³−1**; anything else (large counters, precise decimals) encodes as a string. Timestamps are RFC 3339 strings, never epoch floats. Token counts, exit codes, durations, and line counts all fit comfortably. A serialization unit test enforces this on every `EventRecord` fixture.

**Worked example** — a `tool.failed` record built from the real 2.1.198 PostToolUseFailure payload shape (spike addendum §2):

Record (pretty-printed for reading):

```json
{
  "schema": "gurgeh/event/3",
  "kind": "tool.failed",
  "session": {
    "source_session_id": "586597ea-2f39-4a3e-b34f-1c2ad3e5a111",
    "project_path": "/scratch/demo",
    "session_uuid": "f3b4a2c1-9d8e-5a7b-8c6d-0e1f2a3b4c5d"
  },
  "occurred_at": "2026-07-02T14:03:07.412Z",
  "attribution": { "observed": { "channel": "claude-code-hook" } },
  "redactions": [],
  "body": {
    "hook_event_name": "PostToolUseFailure",
    "tool_name": "Bash",
    "tool_use_id": "toolu_01VDoV5tDXan7odYrvTuaFXD",
    "tool_input": { "command": "false", "description": "Run false" },
    "error": "Exit code 1",
    "is_interrupt": false,
    "duration_ms": 36
  }
}
```

JCS form (keys sorted, no whitespace — 552 bytes):

```
{"attribution":{"observed":{"channel":"claude-code-hook"}},"body":{"duration_ms":36,"error":"Exit code 1","hook_event_name":"PostToolUseFailure","is_interrupt":false,"tool_input":{"command":"false","description":"Run false"},"tool_name":"Bash","tool_use_id":"toolu_01VDoV5tDXan7odYrvTuaFXD"},"kind":"tool.failed","occurred_at":"2026-07-02T14:03:07.412Z","redactions":[],"schema":"gurgeh/event/3","session":{"project_path":"/scratch/demo","session_uuid":"f3b4a2c1-9d8e-5a7b-8c6d-0e1f2a3b4c5d","source_session_id":"586597ea-2f39-4a3e-b34f-1c2ad3e5a111"}}
```

```
event_id = sha256:db9892e0d1363687990595e22273dbfee2a7922c14355221343030c2dbf5ba62
```

The `sha256:` prefix keeps the algorithm upgradeable without a schema break.

---

## 4. Append-only + immutability semantics

### 4.1 What "immutable" honestly means here

These are local files the user owns, on a filesystem they control. Nothing local is tamper-*proof* — anyone with the machine can rewrite bytes. What the schema delivers is **tamper-evidence**:

- Log files are opened `O_APPEND`; nothing in the write path ever seeks, truncates, or rewrites.
- Each entry chains: `entry_hash = sha256(prev_entry_hash || event_id)` (genesis uses a fixed tag). Editing or deleting any past line breaks every subsequent `entry_hash`; `gurgeh log verify` recomputes the chain and reports the first divergence.
- The current head (`session_uuid`, `seq`, `entry_hash`) is mirrored into `index.db` on every append — a cheap second witness; rewriting the log *and* the index consistently is more work than casual tampering.
- **Phase 3 turns evidence into attestation** by countersigning heads with sigstore/Fulcio identity — signatures over these content-addressed records, exactly as the business plan requires. Until then we say "tamper-evident," never "tamper-proof," including in marketing.

### 4.2 Re-ingest stability

Re-ingest must be a no-op, byte for byte (the correctness gate already proved this discipline for prompts). Mechanism:

1. Every hashed input is re-*read*, never re-*clocked*: spool lines carry their capture-time `received_at`; transcripts carry their own timestamps; VCS events carry commit times. Same sources ⇒ same `EventRecord` bytes ⇒ same `event_id`.
2. Append is `INSERT ... ON CONFLICT(event_id) DO NOTHING` against the index plus an id-set check before the file append. Duplicate ⇒ skip; the chain is untouched.
3. A *changed* derivation (parser improvement, redaction-rule change) produces a different body ⇒ a **new** event id, appended alongside the old one. Nothing is ever rewritten; materialized views prefer the newest derivation of a fact, and the history of how Gurgeh's understanding changed is itself in the log. Honest, and cheap.

### 4.3 Approval binds to content

The known accepted semantics in the spike design ("approval extends to later turns of a still-growing session") was explicitly deferred to this schema. Solution:

```rust
/// Body of a `review.approved` event.
pub struct ApprovalBody {
    pub subject: String,          // prompt id (UUIDv5) — the container being reviewed
    /// Merkle root over the SORTED event_ids of the subject's events at
    /// approval time, plus the count. THE content binding.
    pub scope_root: String,       // "sha256:..."
    pub scope_count: u64,
    pub reviewer: String,
    pub note: Option<String>,
}
```

An approval no longer means "this prompt id, whatever it comes to contain." It means "these `scope_count` events whose Merkle root is `scope_root`." When later turns land, new events join the prompt, the current root diverges from the approved root, and every consumer can compute **coverage**: *approved as of N events; M unreviewed since*. Nothing is silently invalidated and nothing silently extends — the dashboard shows partial coverage; a CI policy gate can require full coverage. Because the approval is itself a content-addressed event in the chain, Phase 3 signs it like everything else.

(Sorted-ids Merkle root, not chain-position root, so the binding is order-independent — consistent with how prompt identity already works over session-id *sets*.)

---

## 5. Capture-time redaction slot

This doc defines *where* redaction happens; the companion redaction design defines *what* the rules are (path denylist, entropy scanning, truncate-or-hash — per the business plan).

### 5.1 The ordering argument: redact BEFORE hash, always

Suppose the opposite — hash the raw payload, redact afterwards. Then either:

- the stored body no longer matches its `event_id`, so chain verification fails on every redacted event — you have destroyed the property the schema exists for; or
- you keep the raw pre-redaction bytes somewhere to make verification pass — which means the secret is still on disk and redaction was theater; or
- you special-case "this hash is allowed to mismatch," which is an unverifiable hole exactly where an auditor will look.

There is no fourth option. Therefore the pipeline is fixed:

```
capture → REDACT → canonicalize (JCS) → hash → append
```

The redacted form **is** the canonical event. The hash commits to what we are willing to store and show, and verification never needs the secret.

### 5.2 Where the slot sits

```rust
/// The one seam the redaction doc plugs into. Pure function: no I/O, no
/// clock, deterministic for a given (payload, policy_version) — determinism
/// is what keeps re-ingest stable under an unchanged policy.
pub trait Redactor {
    fn redact(&self, body: &mut serde_json::Value) -> Vec<RedactionMarker>;
    fn policy_version(&self) -> &str;
}

pub struct RedactionMarker {
    pub json_path: String,        // what was elided, e.g. "$.tool_response.stdout"
    pub rule_id: String,          // "path-denylist:.env", "entropy:v1", ...
    /// Optional digest of the removed content: lets a holder of the secret
    /// prove what was there without revealing it (truncate-or-hash posture).
    pub content_sha256: Option<String>,
}
```

Invocations, in order of preference:

1. **`gurgeh hook-handler` (capture time)** — before the spool write. The spool is a file on disk; if redaction only ran at ingest, raw `.env` contents and token-bearing stdout would sit in `~/.gurgeh/events/` in the meantime. The existing 64KB stdout/stderr truncation is the primitive form of this; the redactor generalizes it. This is why the business plan calls it *capture-time* redaction.
2. **Ingest (derivation time)** — for transcript-derived events. The transcript is Claude Code's file; we cannot redact it, but nothing from it enters a hashed record unredacted. `message.recorded` bodies carry a transcript pointer + content digest rather than full message text by default (the dashboard reads text from the transcript locally; nothing that syncs anywhere carries it) — the metadata-only Phase-2 sync posture is baked in here, not bolted on.

Consequence to accept with eyes open: a redaction-**policy change** alters derived bodies and therefore mints new event ids on re-ingest (§4.2 case 3). `policy_version` is recorded in each marker so the change is explainable. The alternative — excluding redaction effects from identity — would mean two records with different visible content share an id, which is disqualifying.

---

## 6. Storage

### 6.1 File layout under `~/.gurgeh/`

```
~/.gurgeh/
  events/<session-uuid>.jsonl        # raw capture spool (redacted at capture) — unchanged, stays the write-fast buffer
  log/<project_hash>/<session-uuid>.gel.jsonl   # canonical v3 event log (EventEnvelope per line, O_APPEND)
  sessions/  runs/  prompts/         # today's JSON — become MATERIALIZED VIEWS (rebuildable)
  index.db                           # SQLite, PRAGMA user_version-managed
  locks/<project_hash>.lock          # existing advisory lock; appends join the same critical section
```

Spool vs log: the spool stays the dumb, verbatim, capture-time buffer (the spike's "raw payloads, never lose data" principle). The log is the schema: ingest reads spool + transcript + VCS, emits canonical events. The spool is prunable after its events are logged; the log is not prunable.

### 6.2 `index.db` migrations — adopting `PRAGMA user_version`

Today `init_schema` is `CREATE TABLE IF NOT EXISTS` plus a blind `ALTER TABLE ... ADD COLUMN prompt_id` with the error swallowed (`index.rs:210`). That pattern cannot express "this DB is newer than this binary" and silently masks real failures. Plan:

| `user_version` | Meaning | Migration |
|---|---|---|
| 0 | Pre-versioning DB (or brand new) | Stamp baseline: run today's schema idempotently (incl. the `prompt_id` column, now checked via `pragma_table_info` instead of swallowed error), then `PRAGMA user_version = 1` |
| 1 | Today's schema, versioned | — |
| 2 | v3 event substrate | Add `events(event_id TEXT PK, session_uuid TEXT, project_hash TEXT, kind TEXT, seq INTEGER, occurred_at TEXT, attribution TEXT, body TEXT)` + indexes on (session_uuid, seq), (kind), (project_hash, occurred_at); add `log_heads(session_uuid TEXT PK, seq INTEGER, entry_hash TEXT)` |

Rules: each migration runs in one transaction and sets `user_version` as its last statement; on open, `user_version > latest` ⇒ refuse with a clear "built for schema N, found N+k — upgrade gurgeh" error (never downgrade, never guess). The migration ladder is a `&[fn(&Connection) -> Result<()>]` indexed by version — boring on purpose.

`events.body` in SQLite is a query convenience (JSON1); **the `.gel.jsonl` files are the source of truth** the chain protects. `gurgeh rebuild` can regenerate the entire index from the logs.

### 6.3 sessions/runs/prompts become materialized views

- The existing `Session`/`Prompt`/`Run` JSON files stop being primary storage and become projections computed from events (+ transcript text read locally). Their save paths already preserve review state idempotently; that machinery survives, but review state's *source of truth* moves into `review.*` events.
- **Migration path:** first v3 ingest replays each stored session's transcript + spool through the event pipeline (backfill), producing the same derived facts as fresh ingest — re-ingest stability (§4.2) makes this safe to run repeatedly. Existing review states are backfilled as `review.*` events with `attribution: observed{channel:"migration"}` and `occurred_at` from the stored `completed_at` — but **without a content binding** (`scope_root` absent: we cannot know what the reviewer saw). Migrated approvals therefore display as "approved (legacy, unbound)" rather than being granted a binding they never had.
- Stored sessions whose transcript has since been deleted: projected as-is into view JSON and logged as a single `ingest.noted` legacy-import event — visible, honest, second-class.

---

## 7. OTel-GenAI alignment

Checked against the conventions as of 2026-07 (now in the dedicated `open-telemetry/semantic-conventions-genai` repo). **Status matters: GenAI semconv is still Development-stability, with no committed stabilization timeline.** So: align attribute *names* (renames are the likely churn we can absorb in one mapping table), do not adopt the wire format, and let a Phase-2 OTLP exporter be a mechanical mapping.

| OTel attribute | Gurgeh field | Divergence / reason |
|---|---|---|
| `gen_ai.conversation.id` | `session.source_session_id` | Aligned (Claude Code session id) |
| `gen_ai.provider.name` | `session` source tool (`claude-code`) | Aligned in spirit; gurgeh names the *agent tool*, not the model API vendor |
| `gen_ai.agent.id` / `gen_ai.agent.name` | subagent fields (Phase 1 kinds) | Aligned when subagent events land |
| `gen_ai.tool.name` | `body.tool_name` | Aligned verbatim |
| `gen_ai.tool.call.id` | `body.tool_use_id` | Aligned (`toolu_...` ids) |
| `gen_ai.tool.call.arguments` | `body.tool_input` | Aligned; gurgeh's is redaction-subject |
| `gen_ai.tool.call.result` | `body.tool_response` | Aligned; truncated/redacted at capture |
| `gen_ai.operation.name = "execute_tool"` | `kind: tool.completed / tool.failed` | **Diverges:** OTel models one span per tool execution; gurgeh needs success/failure as distinct *observed channels* because that is literally how Claude Code 2.1.x encodes the exit code |
| `gen_ai.usage.input_tokens` / `output_tokens` | token usage on derived session events | Aligned names |
| `gen_ai.input.messages` / `output.messages` | `message.recorded` (pointer + digest) | **Diverges:** OTel carries content in-band; gurgeh deliberately does not hash/store full text (§5.2) |
| span/trace ids (random) | `event_id` (content hash) | **Core divergence:** telemetry identifies *emissions*; provenance identifies *content*. Random ids can't be re-ingest-stable or signable |
| (no equivalent) | `attribution` observed/inferred | **Gurgeh-only.** OTel assumes the instrumented process is the truth; gurgeh's whole premise is reconstructing truth from multiple lanes of unequal reliability |
| (no equivalent) | `vcs.*`, `review.*` events, hash chain | Out of OTel's scope; the substrate's reason to exist |

Divergence summary in one sentence: **OTel GenAI is telemetry — sampled, lossy, mutable in the pipeline, randomly identified; Gurgeh is provenance — complete, append-only, content-addressed.** We borrow their vocabulary so exporters and reviewers speak one language; we do not borrow their trust model.

## 8. What the reference emitter and adapters consume

**Phase 1 (publishes with launch):**

- **Public schema:** JSON Schema for `EventEnvelope`/`EventRecord` + the JCS/hashing/chaining rules of §3–4, versioned as `gurgeh/event/3`.
- **Reference emitter = the pipeline in this repo:** `hook-handler` (capture+redact+spool) → ingest (derive+redact+hash+append). It is the executable specification.
- `gurgeh log emit [--session|--prompt|--since]` — stream canonical JSONL to stdout. This, not the SQLite index, is the machine-consumable surface: review agents and scripts read it.
- `gurgeh log verify` — recompute chain + event hashes, report anomalies (skew notes, unmatched spool events, coverage of approvals). Exit code is the CI policy-gate primitive: *"fail the build if the chain is broken or HEAD's prompt has unreviewed events"* is a five-line workflow step.
- The dashboard reads the same views; it holds no facts of its own.

**Phase 2 (adapters — stopgaps that seed the standard):** a Cursor/Codex adapter is any program that emits valid `EventRecord`s: its own `SessionRef` namespace, `attribution` honestly set (Cursor's undocumented `state.vscdb` scrape is `inferred` almost everywhere — the schema forces adapters to admit their fidelity rather than launder it), redaction run before hashing, output passing `gurgeh log verify`. That verification bar is the lobbying artifact: "supported hook interfaces would let your tool emit `observed` instead of `inferred`."

**Phase 3 (attestation)** signs `log_heads` and `review.approved` events with sigstore/Fulcio identity. Nothing in this doc changes for that — which is the test that Phase 0 got it right.

---

## 9. Open questions for the founder

> **All five RESOLVED 2026-07-13 (founder, ITW-22): recommended paths adopted as-is
> from `docs/plans/2026-07-05-schema-v3-decision-briefs.md`** (per-question
> options/tradeoffs/rationale live there; decision order was
> SQ2 → SQ1 → SQ4 → SQ5 → SQ3, irreversibility-first).

1. **Approval scope granularity:** `scope_root` binds a whole prompt's event set (§4.3). Is prompt-level the right unit for v3, or do design partners need per-task / per-file approval binding from day one? (Per-file is representable — approve a subset's root — but complicates the UI story.)
   **→ DECIDED (SQ1):** prompt-level at launch, **and type `ApprovalBody.subject` as `{kind, id}` before the schema publishes** so per-task/per-file become additive subject kinds later, never a contract break. Per-task binding is disqualified today anyway: task ids are random and heuristically extracted, which violates §4.2 re-ingest stability. Prerequisite noted for Phase 1 backlog: content-addressed task identity before any finer-grained binding.
2. **Message text in hashed records:** §5.2 defaults to pointer + digest, never full conversation text in the log. That maximizes the redaction/sync posture but means an auditor needs the (user-retained) transcript to read *what was said*, not just prove *that it was said*. Acceptable for the compliance-first counterfactual customers, or do regulated partners need an opt-in full-text event kind?
   **→ DECIDED (SQ2):** pointer + digest only — **text never enters the hash chain** (a redaction miss welded into an immutable chain is the one unfixable mistake). The sanctioned escape hatch, if regulated discovery ever demands durable readable copies, is an **erasable content-addressed blob sidecar** (`~/.gurgeh/blobs/<sha256>`, verifiable against the digest, deletable without touching the chain) — additive, so deferring costs nothing.
3. **Spool retention:** once spooled events are canonicalized into the log, prune the spool (disk + one less place secrets could linger pre-policy-upgrade) or keep it verbatim as the ur-source? Recommend prune-after-log with a `--keep-spool` escape hatch; confirming since it deletes a raw capture.
   **→ DECIDED (SQ3):** prune-after-log with `--keep-spool`, **gated on**: session ended + every event appended with the chain head mirrored into `index.db` + zero corrupt/unmatched lines (anomalous spools are retained and logged as `ingest.noted`). Local hygiene, not schema contract — reversible by config later. `--keep-spool` is also the knob for full re-derivation fidelity across policy bumps (see SQ4).
4. **Redaction-policy changes mint new ids** for re-derived events (§5.2). Accept as designed, or additionally pin `policy_version` per project so re-ingest never crosses a policy boundary implicitly?
   **→ DECIDED (SQ4):** pin `policy_version` per project as an **explicit-bump boundary guard**. Fresh captures always redact under the current policy (security never waits); re-*derivation* of already-logged sources across a policy boundary requires `gurgeh reingest --policy-bump`, which appends an `ingest.noted` boundary event. Bump semantics per source class: transcript-derived events re-derive from the transcript; pruned observed events get monotone further redaction of their logged bodies. Schema note locked now: `policy_version` is **marker-level only, never record-level**.
5. **Stop-hook append cost:** the Stop hook currently ingests synchronously (~ms today). Writing canonical events adds hashing + chained appends per turn. Budget: does the Stop hook do full v3 emission inline, or spool-only with a debounced background canonicalizer? (Inline is simpler and current overhead is 5 ms/event; recommend inline until the canary says otherwise.)
   **→ DECIDED (SQ5):** inline emission, **with a canary tripwire**: per-turn emission wall time recorded in the hook log, pre-agreed threshold p95 > 100 ms per Stop triggers building the background canonicalizer. Purely operational — event bytes are identical whichever process emits them, so this stays reversible post-launch.
