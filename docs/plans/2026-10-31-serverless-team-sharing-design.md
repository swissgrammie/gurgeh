# Serverless Team Sharing — Conversations, Evidence and Verdicts Without a Server

**Status: APPROVED — founder decisions recorded 2026-10-31 (§12)**
**Implementation plan:** `2026-10-31-serverless-team-sharing-implementation.md` (Linear epic ITW-84, sub-issues ITW-85–93). Part A of the plan records implementation refinements R1–R7.
**Date:** 2026-10-31
**Inspiration:** Code Co-op (Reliable Software, 2002), a peer-to-peer VCS that shipped changes as scripts over email with no server. Its source is at `~/Documents/personal/CodeCoop`, and file references below point there.
**Discussion doc:** `~/Documents/personal/CodeCoop/.lavish/moves-without-a-server.html` ("Moves without a server", decisions D1–D5 recorded 2026-10-31).
**Builds on:** `2026-07-02-event-schema-v3-design.md` (APPROVED, ITW-22, shipped ITW-27) · `2026-07-02-redaction-design.md` (APPROVED, ITW-23, shipped ITW-31/32).
**Supersedes, if approved:** ITW-59 (Team tier sync server) · `specs/cloud-storage-tiered.md` · `specs/cloud-team-management.md`.

---

## 0. Summary

A team shares **full agent conversations, observed evidence and review verdicts** with **no server and no third party that can read anything.**

- Every member machine publishes its own **append-only, signed, hash-chained feed**. Gurgeh's v3 event log already has most of this shape: one writer per session log, content-addressed records, a hash chain, and approvals bound to Merkle roots.
- Everything that leaves a machine is **end-to-end encrypted to the team's member keys**. Any carrier (Syncthing, a shared drive, a git remote, a USB stick, email) only ever holds ciphertext. The carrier is a postman, not a participant.
- Peers merge feeds into **identical views by deterministic rules** borrowed from Code Co-op. They don't need to coordinate or be online at the same time.
- Transcripts travel as **erasable, encrypted, content-addressed blobs**. The chain references them by digest, which is exactly the "blob sidecar" escape hatch schema decision SQ2 already sanctioned. Text never enters the chain.
- **Gurgeh is the viewer and decider.** Its `review.approved` events, bound by `scope_root`, *are* the acknowledgements.

**The data boundary, in one sentence:** plaintext conversation content exists only on team members' machines and in the inference requests each member chooses to make to their LLM provider, which can be a local model. Gurgeh-the-company sees nothing, because there is nothing to see.

---

## 1. Why this, why now

### 1.1 The requirement

> "I don't want my conversations to be shared to a 3rd party beyond the LLM companies, and even with them I could run a local model." (founder, 2026-10-31)

A team sharing design that routes transcripts through any service (ours, a SaaS sync vendor, a forge in plaintext) fails this requirement by construction, however good its access controls are.

### 1.2 Why not the sync server in ITW-59

BUSINESS_PLAN §9 already names the problem: a Team sync server "is the single worst attack target we could build, sold to CISOs." The plan mitigated that with metadata-only sync and a self-hosted license key. The 2026-07 eng review (Codex finding 4, Claude H4) priced that track as **at least three new systems**: an org/tenant/auth/RBAC model, a retention model, and an operated service with on-call. Plus billing.

A serverless design deletes most of that list:

| Concern | ITW-59 sync server | This design |
|---|---|---|
| Honeypot of N devs' sessions | Yes, mitigated by metadata-only | **None exists**. Each machine holds only its own team's data |
| Transcripts shareable | Opt-in, and a liability | **Yes**, encrypted end to end, erasable |
| Ops / on-call | Required (BUSINESS_PLAN §15) | **None** |
| Auth / RBAC system | New | Signed membership events in the feeds (§5.6) |
| Works offline / air-gapped | No | **Yes** |
| On-prem story (ITW-61) | Deploy a server | **Nothing to deploy** |
| Who can read the data | Server operator plus members | **Members only** |

### 1.3 Why Code Co-op is the right ancestor

Code Co-op ran production teams for years over the most hostile transport there is: email, which is slow, lossy, out of order and duplicated. It never had a server. It solved the social protocol this design needs:
- who has seen what (acks, `co-op/HistorySortedTree.cpp`)
- which concurrent change wins (deterministic priority, `HistorySortedTree.cpp:975-1044`)
- how to notice and repair gaps (`co-op/Sidetrack.h`, `wiki/SideLineageGatherer.wiki`)
- who is in the team (membership scripts, `co-op/MembershipChange.cpp`, `AdminElection.cpp`)
- what each person is working on (`wiki/Checkout Notifications.wiki`)

The appendix maps every borrowed idea back to its source.

---

## 2. Goals / non-goals

**Goals**

1. Share full conversations, observed evidence and review state among a defined team.
2. **No server.** No component that must be operated for the system to work.
3. **Carrier-blind confidentiality.** Any transport can be used because none of them can read the content.
4. **Convergence without coordination.** Peers that have received the same entries compute the same view.
5. Offline-first. A peer can be offline for days and catch up correctly.
6. Tamper-evident and attributable. Every entry is signed by a member's device key, and v3 chains are verified end to end.
7. Transcript content is erasable without breaking any chain.
8. Works when every member uses a local LLM. No feature *requires* a remote model.
9. **No v3 schema break.** This is an additional layer over `gurgeh/event/3`, not a change to it.

**Non-goals (v1)**

- Sharing with untrusted parties (public replays, cross-company). That's the trust boundary, §12 OQ1 / Phase 4.
- Real-time co-editing (DeltaDB's territory). Here, latency is whatever the carrier gives, seconds to hours.
- Distributing *source code*. Moves reference jj change IDs and git commits, and code keeps flowing through whatever the team uses today. An optional encrypted patch blob is §12 OQ5.
- Revoking content already delivered to a member. That's impossible in any system, and §7 states it plainly.
- Teams larger than about 25 members (§5.4 cost model).

---

## 3. Review of the thought experiment

The Lavish discussion doc got the direction right. Measured against Gurgeh's actual code and approved designs, it needs these corrections:

| # | Finding | Severity | Resolution in this design |
|---|---|---|---|
| F1 | **Most "forks" can't happen.** v3 session logs and member feeds each have exactly one writer, so their union is conflict-free (a grow-only set). The Co-op fork rule (M1/D2) applies only to the few **shared decisions**: trunk promotion and membership changes. | High: simplifies the core | §5.7 confines D2 to shared decisions |
| F2 | **Side lineages can become head vectors.** Co-op carried partial lineages because scripts had no global chain. Each Gurgeh feed is hash-chained, so a vector of `(member → seq, entry_hash)` detects every gap and doubles as delivery receipts. | Medium | §5.8 |
| F3 | **The acks already exist.** `review.approved` with `scope_root` / `scope_count` (schema §4.3, `gurgeh-schema/src/event.rs` `ApprovalBody`, `merkle_scope_root`) *is* Co-op's ack, bound to content, and coverage semantics ("approved as of N, M unreviewed since") come for free. | Medium | §5.7 |
| F4 | **D3 named Dropbox, which breaks the privacy requirement** unless payloads are encrypted end to end. With E2E encryption, every carrier including Dropbox, GitHub and email becomes acceptable as a dumb pipe. | **Critical** | §5.4 encryption is mandatory |
| F5 | **D4 (full transcripts) conflicts with two approved decisions**: SQ2 ("text never enters the hash chain") and ITW-8 ("nothing leaves the machine unredacted"). | High | §5.9: transcripts ride as encrypted blobs (SQ2-compliant). Redaction defaults on, with a team-level opt-out (OQ1) |
| F6 | **Identity and keys are missing** from the thought experiment. Without them there's no signing, no encryption and no membership. | **Critical** | §5.3, §5.6 |
| F7 | **ITW-66 must land first.** jj workspaces cross-attribute snapshots between concurrent agents. Today that's a local display bug. Once shared and signed, it would become team-wide false provenance. ITW-67 (timestamps falling back to `now()`) is in the same class. | High | §10 Phase 0 prerequisites |
| F8 | **Local-LLM posture is missing.** Gurgeh's AI derivations (`specs/ai-*.md`) produce shared facts. The team needs to know which model produced them, and be able to refuse remote-model outputs. | Medium | §5.10 |
| F9 | **Napster is the social metaphor, not the architecture.** Napster needed a central index. A team has a known roster, so there's no discovery problem. The closer architectural prior art is single-writer signed feeds gossiped among peers (Secure Scuttlebutt, Hypercore) with file-oriented encryption (age). | Low | §11 |
| F10 | **D1 (layered moves) maps cleanly onto v3.** Snapshots are `vcs.snapshot.recorded` events streaming in session logs. Decisions are `review.*` events with a prompt subject. No change needed. | Confirms | §5.5 |

---

## 4. Linear reconciliation

| Issue | Status | Impact |
|---|---|---|
| **ITW-59** Team tier sync server | Backlog | **Superseded.** Re-scope to "Team tier v1: serverless encrypted feeds" (this doc) |
| **ITW-57** One-track decision (Cursor XOR Team) | Backlog | The Team track gets much cheaper: roughly one new subsystem instead of three or more, and no operations. Feed this into the decision data |
| **ITW-8 / 31 / 32** Redaction | Epic Todo / Done | **Reused.** The single egress choke point (`redact_for_egress`) gains one more call site: blob export. The secret-fixture suite extends to bundles |
| **ITW-27 / 22 / 7** v3 event log | Done / Done / Epic | **The substrate.** No schema break. Feeds wrap v3 events |
| **ITW-60** Attestation (sigstore/Fulcio) | Backlog | **Tension.** Sigstore's Rekor transparency log is *public*, so signature metadata would leak to a third party. Team feeds use local device keys. Sigstore stays an opt-in for public attestation only (OQ2) |
| **ITW-61** Enterprise on-prem | Backlog | Strongest possible on-prem story: there's no server to deploy |
| **ITW-66** jj workspace cross-attribution | Backlog | **Blocking prerequisite** (F7) |
| **ITW-67** Timestamp fallback to `now()` | Backlog | **Blocking prerequisite.** Breaks re-ingest determinism, so ids would differ across peers |
| **ITW-71** Session export for the Nine A.M. Audit | Backlog | Same artifact as an encrypted **bundle** (§5.5). Build it once and serve both |
| **ITW-76** The receipt + HTML replay | Backlog | A replay can be rendered from feed data on the recipient's machine |
| **ITW-29** Publish public schema | Todo | Add `gurgeh/feed/1` and the bundle format to the published contract |
| **ITW-37** Activation instrumentation | Todo | Must stay opt-in and anonymous. The claim "Gurgeh never sees your data" becomes literally true and has to stay true |

---

## 5. Design

### 5.1 Overview

```
  Member A (laptop)                                         Member B (laptop)
 ┌───────────────────────────────────┐                     ┌───────────────────────────────────┐
 │ Claude Code JSONL ─┐              │                     │                       Gurgeh UI   │
 │ hooks spool ───────┼─► capture +  │                     │                       (board,     │
 │ jj / git ──────────┘   REDACT     │                     │                        decide)    │
 │            │                      │                     │                          ▲        │
 │            ▼                      │                     │                          │        │
 │   v3 session logs (.gel.jsonl)    │                     │   merge ─► index.db (views)       │
 │            │                      │                     │     ▲                             │
 │            ▼                      │                     │     │                             │
 │   Publisher: feed entry ─► SIGN   │                     │   QUARANTINE ◄─ VERIFY ◄─ DECRYPT │
 │            ─► ENCRYPT (age, to    │                     │   (never auto-   (sig, chain,     │
 │               all member keys)    │                     │    fed to agents) ids, roster)    │
 │            │                      │                     │                          ▲        │
 │            ▼                      │                     │                          │        │
 │   outbox/  (ciphertext only)      │                     │   inbox/  (ciphertext only)       │
 └────────────┬──────────────────────┘                     └──────────────────────────┬────────┘
              │                                                                       │
              └──────────►  CARRIER (Syncthing · shared drive · git remote ·  ────────┘
                            USB · email). Sees ciphertext, sizes and timing. Nothing else.
```

### 5.2 Vocabulary

| Term | Definition |
|---|---|
| **Team** | A named group. `team_id = sha256(JCS(genesis membership entry))` |
| **Member** | A person, or a headless agent host such as the overnight Ralph box. A role is `admin`, `voting` or `observer` (Co-op's roles) |
| **Device** | One machine of a member. **Each device has its own keys and its own feed**, so a member never has two writers on one feed (§5.7 equivocation) |
| **Feed** | A device's append-only, hash-chained, signed sequence of feed entries |
| **Feed entry** | One signed record: a publication, review, intent, membership change, resend request or erasure |
| **Move** | The unit of sharing (D1 layered): a prompt envelope. Snapshots stream in as `publish` entries, and decisions bind to the prompt via `scope_root` |
| **Blob** | Encrypted, content-addressed content outside the chain: transcripts, and optionally patches |
| **Bundle** | A file of encrypted entries and blobs, for push carriers such as USB, email and ITW-71 |
| **Head vector** | A device's view of every other feed's head: `{device → (seq, entry_hash)}` |

### 5.3 Identity and keys

- **Per device:** an Ed25519 signing key and an X25519 encryption key (an age recipient). Both are generated by `gurgeh team join` and stored in the OS keychain (macOS Keychain, Secret Service, Windows Credential Manager). They can be exported in SSH format for backup.
- **No DIY crypto.** Use `age` (the Rust `age` crate, an audited format) for encryption and `ed25519-dalek` for signatures, with a domain-separation namespace `gurgeh-feed-v1`.
- **Agents don't hold keys in v1.** An agent runs on a device. The device signs, and the agent is identified inside the events (session and subagent fields, schema §7). A headless agent host is its own member with its own device key, usually starting as an `observer` (Co-op's observer-to-voting progression).
- **Fingerprint:** `device_id = "ed25519:" + base32(sha256(pubkey))[..26]`. Displayed alongside the member's human name from the roster.

### 5.4 Encryption and the carrier

Encryption is **mandatory** (F4) and happens **after signing**: sign, then encrypt. The receiver decrypts, then verifies.

- Every bundle and blob is age-encrypted to **all current devices in the roster**. The recipient list comes from the membership state at the entry's position in the author's feed.
- **What a carrier learns:** file sizes, timing, and the number of feeds (directories). Names are opaque: `<sha256 of ciphertext>.age`. All feed metadata (author, kind, subject) is *inside* the ciphertext.
- **Cost model:** an age header adds one stanza of about 200 bytes per recipient. At 25 devices that's about 5 KB per file, which is negligible for blobs and dominant for tiny intent entries. So intents are batched (§5.11).
- **Member removal:** the next entries are encrypted to the new roster only. **Content that was already delivered can't be revoked**, and §7 says so. Forward secrecy and efficient group re-keying (MLS / `openmls`) are Phase 4, not v1.

**Carrier contract.** A carrier is anything that can eventually copy immutable files between machines:

```
<team_id>/
  feeds/<device_id>/<seq:012>-<entry_hash8>.age   # single writer per directory, never rewritten
  blobs/<sha256-of-ciphertext>.age                 # write-once
  bundles/                                         # optional drop zone for push carriers
<team_id>-join/                                    # sibling folder, the only one shared before accept
  requests/join-<device_id>.age                    # sealed join requests, write-once
```

Each device writes **only its own `feeds/<device_id>/`**, so sync tools never see concurrent writes to the same file (F1 at the filesystem level). The protocol never trusts the carrier for ordering, completeness, honesty or deduplication. Every byte is verified.

| Carrier | Privacy notes | Recommendation |
|---|---|---|
| **Syncthing** | Peer-to-peer and TLS between devices. Global discovery and relay servers see device IDs and IPs, never content. Both can be disabled for LAN-only use | **Default** (D3) |
| Shared drive (Dropbox, iCloud, Drive, SMB) | The vendor stores ciphertext and sees sizes and timing | Supported |
| Git remote (`refs/gurgeh/teams/<team_id>/*`) | The forge stores ciphertext. Reuses existing remotes and auth | Supported. The easiest adoption path |
| Bundle file (USB, email, chat) | Whatever the medium sees: ciphertext | Supported. Also ITW-71 |
| p2p library (e.g. iroh) | Direct, NAT traversal | Phase 4 candidate |

### 5.5 Feed entry format

The entry is canonicalized exactly like v3 records: JCS / RFC 8785, integers within 2⁵³, sha256 with a prefix. The same verification library covers both.

```rust
pub struct FeedEntry {
    pub schema: String,              // "gurgeh/feed/1"
    pub team_id: String,             // "sha256:..."
    pub device_id: String,           // author device
    pub seq: u64,                    // per-feed, strictly +1, never reused
    pub prev_entry_hash: Option<String>,
    pub heads: BTreeMap<String, Head>,   // §5.8 — author's view of other feeds
    pub kind: String,                // see table
    pub body: serde_json::Value,
}
// entry_hash = sha256(JCS(FeedEntry)); signature = ed25519(ns="gurgeh-feed-v1", entry_hash)
pub struct SignedEntry { pub entry: FeedEntry, pub entry_hash: String, pub sig: String }
```

| `kind` | Body | Co-op ancestor |
|---|---|---|
| `publish` | `subject {kind:"prompt", id}`, `sessions: [{session_uuid, from_seq, to_seq, entry_hash}]`, `events: [EventEnvelope…]` (the v3 envelopes themselves, verified by the receiver), `blobs: [{digest, kind, size}]`, `vcs: {change_ids, commit_ids}` | data script |
| `review` | The v3 `ApprovalBody` (`subject`, `scope_root`, `scope_count`, `reviewer`, `note`) or changes-requested / comment | ack script, but bound to content |
| `intent` | `{paths: [glob], session_uuid, agent, until}`. Ephemeral and ignored after `until` | checkout notification |
| `member` | `add / remove / role / policy` (admin only); `add_device / remove_device / rotate_key` (the member's own existing device, or an admin), plus device public keys | membership scripts, admin election |
| `resend` | `{device_id, from_seq}`. Only meaningful on push carriers | `Sidetrack` resend request |
| `promote` | `{subject, change_id, target: "trunk", coverage: {approved, quorum}, forced: bool}`. Valid when quorum is met, or when the author forces it | none; Co-op committed on acceptance |
| `erase` | `{blob_digest, reason}` | none (new) |

**Room bodies.** The team room (`crates/gurgeh-cli/src/room`) uses three of these kinds with narrower bodies, each carrying `at` in integer milliseconds. The author is always the signing device, never a body field.

| Room action | `kind` | Body |
|---|---|---|
| comment, question | `logbook` | `{room:"comment", text, question?, options?}`; a question's entry hash is its `scope_root` |
| ping | `logbook` | `{room:"ping", kind, text, target?, id}`; `id` is shared with the live copy |
| progress | `logbook` | `{room:"progress", part, text}` |
| ready | `review` | `{subject:{kind:"question", id:scope_root}, ready, choice}` |
| decide now | `promote` | `{subject:{kind:"question", id:scope_root}, forced:true, choice, coverage:{ready, voters, required}}`; written by the host, who is the admin, not by the subject's author |
| take / give back | `intent` | `{subject, part, action:"take"\|"give_back"}`; a part's `subject` is `{kind:"part", id}` |

**Re-ingest stability carries over:** publishing the same v3 events twice yields the same `event_id`s, and receivers deduplicate by `event_id` (schema §4.2). A feed entry is new each time because its `seq` is new, but the facts inside it aren't duplicated.

### 5.6 Creating a team and adding members (membership as history)

A **team** is the group. A **member** is a person, or a headless agent host. A **device** is one machine with its own keys, and a member can have several. The **roster** maps members to devices to a role:

| Role | Can publish and read | Review counts toward "confirmed" | Can change membership and policy |
|---|---|---|---|
| `admin` | ✔ | ✔ | ✔ |
| `voting` | ✔ | ✔ | own devices only |
| `observer` | ✔ | ✘ (shown, not counted) | own devices only |

There is no account, no sign-up and no server. The team *is* its history: the roster at any point is a deterministic fold over `member` entries in causal order.

#### Worked example: Ana starts a team and Ben joins

**Step 0: pick a carrier.** Ana makes a Syncthing folder (or a private git repo, or a shared Dropbox folder). Everything in it is ciphertext, so who can reach the folder decides *delivery*, not *who can read*.

**Step 1: Ana creates the team.**

```
ana$ gurgeh team init payments-squad --carrier ~/Sync/gurgeh
created team payments-squad   team_id sha256:7f3a…
this device  ana-mbp  ed25519:K4QX…  role admin
policy       redact=on  llm=any  history=full
```

Gurgeh generates Ana's device keys if she has none (§5.3) and writes the **genesis** entry `feeds/<ana-mbp>/000000000000-….age`: `member add {Ana, ana-mbp, admin}` plus the initial policy. `team_id` is the hash of the genesis entry, so nobody can forge a second team with the same ID.

**Step 2: Ana gives Ben access to the carrier.** She shares the Syncthing folder with Ben's Syncthing ID, or adds him to the git repo. This uses the carrier's own access control and grants no ability to read anything.

**Step 3: Ana creates an invite.**

```
ana$ gurgeh team invite --name ben --role voting --expires 7d
gurgeh-invite:1:7f3a…:K4QX…:9QF2-MT7C-HW4P
send this to Ben out of band (Signal, in person). It cannot decrypt anything.
```

The token carries the `team_id`, Ana's device public keys (so Ben knows whom to trust and whom to encrypt his request to), a carrier hint and a **single-use invite code**. The code is not a key: it reads nothing. It lets the join request prove it came from whoever holds the token, so Ana is never asked to approve an anonymous request (OQ8).

**Step 4: Ben joins.**

```
ben$ gurgeh team join gurgeh-invite:1:…
generated device keys  ben-x1  ed25519:M2RD…
join request sent. Ask Ana to accept.
safety code: 4471 9023 1185
```

Ben's Gurgeh writes `<team_id>-join/requests/join-<ben-x1>.age`, in a sibling folder that is the only one shared with him before accept. It contains his name and public keys plus `HMAC(invite code, his keys)`. It is signed by Ben and encrypted to Ana's admin devices. This is Co-op's `ScriptKindJoinRequest` (`co-op/ScriptKind.h`). Ben can't read anything yet, because nothing has been encrypted to him.

**Step 5: Ana accepts.** The board shows *"Join request: Ben (ben-x1) · invite 9QF2 ✔ · safety code 4471 9023 1185"*. Ana compares the safety code with Ben by voice, video or in person. The code is derived from both device keys and the `team_id`, like Signal safety numbers, and a man-in-the-middle can't make the codes match.

```
ana$ gurgeh team accept ben-x1
added Ben (ben-x1) as voting · invite 9QF2 consumed
```

This publishes `member add {Ben, ben-x1 keys, voting, invite: 9QF2}` in Ana's feed and burns the invite.

**Step 6: Ben catches up (light join, Co-op `wiki/LightFullSync.wiki`).** Every entry from now on is encrypted to Ben too. Earlier entries were encrypted to the old roster, so `accept` also writes a **welcome bundle**: Ana's device re-encrypts the team's existing feed entries to Ben. These are small. Transcript blobs follow on demand as Ben opens them. Re-wrapping doesn't weaken authenticity because each entry keeps its original author's signature inside the ciphertext (sign, then encrypt, §5.4). With `history=since-join`, the welcome bundle is skipped (OQ9). Ben's board is usable before every transcript has landed.

#### After those steps the carrier holds

```
<team_id>/
  feeds/<ana-mbp>/000000000000-a1….age   # genesis: Ana admin + policy
  feeds/<ana-mbp>/000000000001-c7….age   # member add Ben
  feeds/<ben-x1>/000000000000-e2….age    # Ben's first entry (heads = sees Ana@1)
  bundles/welcome-<ben-x1>.age           # history re-encrypted to Ben
  blobs/…                                 # transcripts, encrypted to roster
<team_id>-join/
  requests/join-<ben-x1>.age             # consumed; GC after accept is seen
```

#### Other membership operations

| Task | Command | Who | Entry |
|---|---|---|---|
| Add a second admin (recommended from day one) | `team role ben admin` | admin | `member role` |
| Ben adds his desktop | `team add-device` on ben-x1, then `team join` on the desktop | Ben, from an existing device | `member add_device`, signed by ben-x1 |
| Add an overnight agent host | `team invite --name ralph-box --role observer`, then `team policy set auto-publish=on --device ralph-box` | admin | `member add`, observer |
| Promote an observer | `team role ralph-box voting` | admin | `member role` |
| Retire a lost laptop | `team remove-device ben-x1` | Ben or an admin | `member remove_device` |
| Remove a member | `team remove ben` | admin | `member remove` |
| Rotate a device key | `team rotate-key` | that device | `member rotate_key`, signed by old and new key |

**Removing someone** means that every later entry is encrypted only to the remaining roster. **They keep what was already delivered** (§7). Revoke their carrier access too: it isn't needed for confidentiality, but it's good hygiene. Because D4 shares full transcripts, rotate any credential that may have appeared in a transcript they could read.

**Losing the only admin** would freeze membership. v1 handles this with policy, not protocol: `team init` warns until a second admin exists, and admin keys can be exported for backup. Co-op's admin election (`AdminElection.cpp`) is a Phase 4 candidate.

**Ordering and early arrivals.** A device's entries aren't accepted until a `member add` for it is visible. Entries that arrive early wait in a pending set, just as Co-op held "future scripts" (`wiki/IsFutureScript.wiki`). Concurrent conflicting `member` entries from two admins are resolved by §5.7.

### 5.7 Merge and convergence rules

The local index is a **pure function of the set of verified entries**. Arrival order, wall clocks and the carrier have no effect on it.

1. **Feeds:** single writer, chained, so the union is conflict-free.
2. **Equivocation:** two different validly signed entries with the same `(device_id, seq)` mean a cloned key or a restored backup. Both are kept, the device is flagged with an **integrity alert** in the UI, and nothing is silently picked. Per-device keys (§5.3) make honest equivocation essentially impossible.
3. **Review state (acks, M2):** for a subject, collect `review` entries. **Confirmed** means a **quorum** of `voting` members (policy `quorum`, default majority; §12 OQ4) has an approval whose `scope_root` equals the subject's current root. Otherwise the UI shows coverage: "approved by 2/3 as of 41 events; 6 unreviewed since." This is exactly the v3 §4.3 semantics, now multi-party.
4. **Shared decisions (D2, the only place forks exist):**
   - *Promotion gate:* a `promote` entry is valid when the subject is confirmed (rule 3) or carries `forced: true` from the subject's author. A forced promotion is always labelled as forced, with the coverage it had when it was forced.
   - *Trunk promotion:* two members promote competing changes onto the team's trunk bookmark from the same base. Winner = **author priority**, meaning roster order (Co-op `IsHigherPriority`, `HistorySortedTree.cpp:975`). The loser is marked **rejected branch**, kept, and linked to its rework through the stable jj change ID (`HistorySortedTree.cpp:1044`: "the winning branch always follows rejected ones").
   - *Membership:* concurrent `member` entries from different admins that conflict (for example one removes X while another promotes X) are ordered by admin priority. The losing entry is recorded and shown as overridden.
5. **Clocks are never used for correctness.** `occurred_at` is for display only (schema §2.3), and causality comes from `seq`, hashes and heads.

### 5.8 Gap detection and repair (M3, simplified)

Every entry carries `heads`, the author's latest known `(seq, entry_hash)` for every other feed. This replaces Co-op side lineages (F2) and gives three things:

- **Gap detection:** if Carol's entry says she has Bob at seq 41 and I have Bob at 38, I'm missing 39–41. The team view shows "missing 3 from Bob."
- **Delivery receipts:** "has Carol seen my move?" is just whether Carol's latest heads include it. Two ack levels fall out naturally: **seen** (implicit, from heads) and **approved** (explicit `review`). Co-op conflated these. We don't.
- **Repair on push carriers:** over email or USB, a `resend` request goes round-robin to the next member who has it (Co-op `Sidetrack::NextRecipientId`). Syncthing and folder carriers never need it.

### 5.9 Transcripts and blobs (D4 within SQ2)

- **What's shared:** the session's transcript content, after the **ingest-time redaction pass** (ITW-31 matcher, RQ2), stored as a zstd-compressed, age-encrypted, content-addressed blob. The chain's `message.recorded` events already carry pointer and digest (SQ2). The blob is the content those digests verify against, with nothing new in the chain.
- **Redaction stays on by default**, even inside a trusted team. The matcher is built and cheap, and a secret is almost never the useful part of a conversation. Turning it off is a team **policy** `member` entry, visible to all and auditable (OQ1). This honors D4 (full conversation travels) and ITW-8's spirit at once.
- **Erasure:** the author publishes `erase {blob_digest}`. Compliant peers delete the blob, and the digest stays in the chain, so the record proves *that* something was said without retaining *what* (SQ2's design intent). Stated honestly: we can't force a deletion on a disk we don't control.
- **Lazy content:** on folder carriers, blobs sync with everything else. A `metadata-only` device mode (a Syncthing ignore pattern on `blobs/`) plus on-demand fetch is Phase 4.

### 5.10 LLM posture: local models are first-class

- Every AI derivation in Gurgeh (intent extraction, summaries, triage, unexplained-change explanations; `specs/ai-*.md`) goes through **one provider interface**, configured in `[llm] provider = "anthropic" | "openai" | "ollama" | "llamacpp" | "none"`.
- Derived events already name their method (`Attribution::Inferred { method }`). LLM-derived facts use `method = "llm:<provider>/<model>"`, so every peer can see which model produced which shared fact.
- **Team policy** `llm = "local-only"` (a `member` policy entry): the publisher refuses to publish LLM-derived events from non-local providers, and receivers flag any that arrive. Raw observed events are never affected.
- The member's coding agent (Claude Code) already sends its conversation to its provider. That's the accepted boundary. **Gurgeh adds no new recipient.**

### 5.11 Intents (M4): avoiding collisions before they happen

- A PreToolUse hook on `Edit`/`Write` and a jj working-copy watcher publish `intent` entries: "device X / agent session Y is editing `src/auth.rs` until T". These are batched every 30–60 s to amortize the age header (§5.4).
- The Gurgeh board shows overlapping intents across the team. The local agent's hook can **warn** (never block, in v1) when it is about to edit a file another member's agent has claimed.
- Intents expire and carry no authority. They are advisory leases, like Co-op's checkout notifications.

### 5.12 Quarantine and prompt-injection defense

Shared transcripts are attacker-controllable text if any member's agent ever read a hostile web page. Rules:

1. Verified entries show up in the board under their author immediately (trusted-team default). **Nothing received from a peer is ever automatically placed into a local agent's context.**
2. Feeding a peer's transcript to an agent (for example "continue Alice's run") is an explicit user action, with a warning showing the source.
3. Entries that fail verification (bad signature, broken chain, unknown device, wrong `event_id`) go to **quarantine** and are never merged. This is Co-op `Dispatcher/ScriptQuarantine.cpp`.

### 5.13 Storage layout

```
~/.gurgeh/
  log/…                                   # unchanged v3 session logs (source of truth for own events)
  teams/<team_id>/
    roster.json                           # materialized view (rebuildable)
    feed/                                 # this device's own signed entries (plaintext, local)
    peers/<device_id>/                    # verified, decrypted peer entries
    blobs/<plaintext-digest>              # decrypted blobs (erasable)
    quarantine/                           # failed verification, kept for diagnosis
  index.db                                # + tables: team_entries, team_heads, team_reviews, intents
```

Keys live in the OS keychain, never under `~/.gurgeh`. The carrier directory is configured separately, and Gurgeh writes ciphertext there and nothing else.

---

## 6. Gurgeh as viewer and decider (UI)

- **Team board:** prompts from all members, each with author, review coverage (§5.7.3), outcome (claimed vs observed), unexplained changes, and blob availability.
- **Feed health:** per device, last seen, head, how many entries are missing, integrity alerts.
- **Intents strip:** who and what is editing which files right now, with overlaps highlighted.
- **Rejected branches:** losers of trunk promotion, linked by jj change ID to their rework.
- **Decide:** approve, request changes or comment, each publishing a `review` entry bound to the current `scope_root`.
- **Brand language:** a move is played (publish), the board is the team view, the verdict is the review. This is the existing Gurgeh vocabulary (`design/hub/code/BRAND-MAPPING.md`).

---

## 7. Threat model

| Adversary | Can | Cannot | Mitigation |
|---|---|---|---|
| Carrier vendor / network | See ciphertext sizes, timing and feed count | Read content, author or kind; forge or reorder undetectably | E2E age encryption, opaque names, signatures and chains |
| Syncthing discovery / relay | See device IDs and IPs | See content | Disable for LAN-only, or self-host discovery |
| Lost or stolen laptop | Read that device's decrypted store | Use keys without the OS login (keychain) | FileVault/BitLocker; `member remove` + rotate |
| **Malicious or compromised member** | Read all team content delivered to them | Forge other members' entries; rewrite history undetectably | Inherent to sharing. Equivocation is detected, and removal stops future access |
| Former member | Keep everything delivered before removal | Read anything published after | **Irrevocable, and stated plainly.** Re-keying excludes them from new entries |
| Prompt injection via a shared transcript | Plant instructions in conversation text | Reach a local agent automatically | §5.12: never auto-fed; explicit action with warning |
| LLM provider | See what each member sends | See anything Gurgeh shares between peers | Local-model option + `llm = local-only` policy (§5.10) |
| Gurgeh (the company) | Nothing | Anything: no server, no telemetry by default | ITW-37 stays opt-in and anonymous |
| Supply chain | Ship a malicious binary | — | Existing signed releases, SBOM, cargo-audit/deny (ITW-40) |

**Where plaintext exists:**

| Data | Author machine | Peer machines | Carrier | Gurgeh Inc. | LLM provider |
|---|---|---|---|---|---|
| Transcript text | ✔ | ✔ (redacted, erasable) | ✘ | ✘ | Only what the member's agent sent |
| Events, evidence | ✔ | ✔ | ✘ | ✘ | ✘ (unless an LLM derivation uses a remote model) |
| Review verdicts | ✔ | ✔ | ✘ | ✘ | ✘ |
| Roster / names | ✔ | ✔ | ✘ | ✘ | ✘ |

---

## 8. CLI surface (sketch)

```
gurgeh team init <name> --carrier <dir|git-remote>
gurgeh team invite --name <n> --role <r> [--expires 7d]   # token: team_id, admin keys, one-time code
gurgeh team join <token>                # device keys + join request; prints safety code
gurgeh team accept <device_id>          # admin; after comparing safety codes; writes welcome bundle
gurgeh team role <member> admin|voting|observer
gurgeh team add-device                  # from an existing device of yours
gurgeh team remove-device <device>
gurgeh team rotate-key
gurgeh team status                      # roster, feed health, missing counts, alerts
gurgeh team remove <member|device>      # admin; future entries exclude them
gurgeh team policy set redact=on|off llm=any|local-only history=full|since-join quorum=majority|all|<n>
gurgeh share publish [--prompt <id>]    # explicit publish (default, OQ4)
gurgeh share promote <prompt> [--force] # onto trunk; needs quorum, or author --force (labelled)
gurgeh share sync                       # import + verify everything in the carrier
gurgeh share export --since <seq> -o x.gsb   # bundle for USB/email (also ITW-71)
gurgeh share import x.gsb
gurgeh share erase <blob>
gurgeh log verify --team                # verify all peer chains + signatures (CI-able)
```

`gurgeh log verify --team` keeps the schema §8 property: verification is the CI policy-gate primitive, and its exit code fails the build if a chain is broken or HEAD's prompt isn't confirmed.

---

## 9. Business implications

- **Pitch:** "Share how the work was done (prompts, attempts, evidence and verdicts) with your team. There's no server to breach, and we never see your data." It matches the pitch from the discussion doc and the local-first brand.
- **Free/paid line (BUSINESS_PLAN §9: "org-level, signed, retained")** survives without hosting. Single-user stays free. Paid covers team rosters beyond N, governance policy, signed attestation export (ITW-60), retention policies and audit export. **Gross margin is about 100%, with no on-call.**
- **Licensing honesty:** with no server, license checks are local, so enforcement is soft. That's acceptable for PLG and design partners. Enterprise is contract-enforced.
- **CISO conversation flips** from "how do you secure your server?" to "there isn't one, here's the threat model (§7)." That makes the regulated discovery calls (ITW-47) cheaper too.

---

## 10. Phasing

| Phase | Scope | Exit / demo |
|---|---|---|
| **0 — Prerequisites** | ITW-66 (workspace attribution), ITW-67 (timestamp determinism); re-ingest of the same sources yields identical `event_id`s **across machines**; `redact_for_egress` covers blob export; the secret-fixture suite runs against bundles | Two machines ingest the same session and produce byte-identical logs |
| **1 — Two laptops, one folder** | Device keys, genesis, invite/join/accept, `publish`, sign+encrypt, Syncthing/folder carrier, verify + quarantine, read-only team board, transcript blobs | Alice publishes a prompt; Bob sees the conversation, evidence and outcome with no server. Unplug Bob for a day and he catches up |
| **2 — Decide together** | `review` entries, multi-party coverage, head vectors and "seen" receipts, intents + overlap warnings | Two reviewers. A prompt shows "confirmed" once the quorum approves the current root, and later turns reopen coverage. The author can force a promotion, and it's labelled as forced |
| **3 — Governance** | Remove / rotate / policy entries, erasure, trunk-promotion fork rule + rejected branches, bundles (USB/email) + `resend`, git-remote carrier, ITW-71 reuse | Remove a member, and their new entries are rejected while old ones remain. A competing promotion resolves identically on all peers |
| **4 — Beyond the trusted team** | `llm=local-only` enforcement, metadata-only devices + on-demand blobs, MLS evaluation, p2p carrier, the untrusted-peer trust boundary (OQ1) | — |

---

## 11. Alternatives considered

| Alternative | Why not (for v1) |
|---|---|
| ITW-59 self-hosted sync server | Ops, honeypot, three or more new systems; fails the requirement whenever a vendor hosts it |
| Git forge as hub, plaintext refs | The forge reads every transcript. Fails §1.1. (Kept as a *ciphertext* carrier.) |
| Secure Scuttlebutt / Hypercore directly | Closest prior art: single-writer signed feeds, gossip. Their libraries are ecosystems with their own identity and transport assumptions, and Gurgeh already has the log format. Borrow the ideas, not the dependency. Worth a spike if p2p (Phase 4) comes forward |
| MLS (`openmls`) instead of age | Forward secrecy and efficient group re-keying, but it's a protocol state machine with ordering requirements that fight asynchronous carriers. age is file-shaped and matches the carrier contract. Revisit in Phase 4 |
| Sigstore for team signatures | Rekor is a public transparency log, which leaks signing metadata to a third party. Local device keys for feeds; sigstore stays optional for *public* attestation (ITW-60) |
| CRDT document sync (Automerge-style) | Solves concurrent editing of shared mutable state. Almost all of our state is single-writer append-only, so a CRDT would add complexity without solving a problem we have |

---

## 12. Decisions (founder review, 2026-10-31)

All nine open questions were resolved in review. OQ4 was changed from the recommendation; the others were accepted as recommended.

1. **OQ1: Redaction inside a trusted team.** D4 said full transcripts; ITW-8 says nothing leaves unredacted.
   **Decided:** redaction **on by default**. Teams can turn it off with a `policy` entry visible to every member. It's mandatory, and can't be turned off, for any future untrusted-peer sharing.
2. **OQ2: Key type and custody.** Options: dedicated per-device Ed25519/X25519 in the OS keychain; reuse the user's SSH key; sigstore.
   **Decided:** dedicated per-device keys in the keychain, exportable in SSH format for backup. Never reuse SSH auth keys (different blast radius). Sigstore only for public attestation.
3. **OQ3: Agent identity.** Should agents get their own keys?
   **Decided:** not in v1. The device signs, and the agent is named in the events. Headless hosts are members.
4. **OQ4: Publishing and acceptance.** *Changed in review.*
   **Decided:** publishing a move stays explicit (auto-publish is a per-device setting for headless agent hosts). **Acceptance onto the team trunk requires a quorum** of `voting` members approving the subject's current `scope_root`. The default quorum is a majority, set with `policy quorum=majority|all|<n>`. **The author can force it:** `gurgeh share promote --force` writes a `promote` entry with `forced: true` and the coverage at that moment. The board shows it as *forced · 1/3 approved*, later reviews still attach to it, and a forced promotion never displays as a quorum. The author keeps control, and the team always sees when they used it.
5. **OQ5: Code in moves.**
   **Decided:** references only in v1 (jj change IDs, commits). An optional encrypted patch blob in Phase 3 for teams that want the forge out of the loop entirely.
6. **OQ6: Team size ceiling.**
   **Decided:** design for 25 or fewer devices and measure. Above that, evaluate MLS.
7. **OQ7: Roadmap.** Does this replace ITW-59 and reshape ITW-57?
   **Decided:** yes. Re-scope ITW-59 to this design and add the Phase 0 prerequisites (ITW-66, ITW-67) to the Team track's critical path.
8. **OQ8: What goes in an invite.** A token with no secret (anyone with carrier access can ask to join, and the admin filters with the safety code) or a single-use invite code (requests prove they hold the token).
   **Decided:** a single-use code with an expiry. It can't decrypt anything, so a leak only lets someone *ask*, and the safety-code comparison still stops impostors. It also means the admin never sees anonymous requests.
9. **OQ9: Do new members see history from before they joined?** Options: `full` (the welcome bundle re-encrypts past entries to them) or `since-join`.
   **Decided:** `full` by default, which is consistent with D4's trusted-team stance. Use `since-join` for teams that rotate contractors. Either way it's a visible `policy` entry.

---

## Appendix A: Code Co-op lineage

| Co-op mechanism | Source (CodeCoop repo) | This design |
|---|---|---|
| Change as a self-contained script with predecessor | `co-op/ScriptHeader.*`, `ScriptKind.h` | `FeedEntry` + `publish` (§5.5) |
| Script IDs `(user, counter)` | `GlobalId` ("0-38") | `(device_id, seq)` |
| Deterministic fork winner, loser becomes a rejected branch | `co-op/HistorySortedTree.cpp:975-1044` | Shared decisions only (§5.7.4) |
| Ack scripts, confirmed vs unconfirmed, first-interesting-script marker | `HistorySortedTree.cpp` (`XGetFirstInterestingScriptId`) | `review` + `scope_root` coverage (§5.7.3) |
| Side lineages + Sidetrack resend round-robin | `co-op/Sidetrack.h`, `wiki/SideLineageGatherer.wiki` | Head vectors + `resend` (§5.8) |
| Checkout notifications on every script | `wiki/Checkout Notifications.wiki` | `intent` entries (§5.11) |
| Membership scripts, admin election, observer/voting roles | `co-op/MembershipChange.cpp`, `AdminElection.cpp` | `member` entries, roster fold (§5.6) |
| Join request | `ScriptKindJoinRequest` (`ScriptKind.h`) | `team join` request (§5.6) |
| Future scripts held until predecessors arrive | `wiki/IsFutureScript.wiki` | Pending set for unknown devices (§5.6) |
| Light full sync | `wiki/LightFullSync.wiki` | Light join (§5.6) |
| Script quarantine | `Dispatcher/ScriptQuarantine.cpp` | Quarantine (§5.12) |
| Transport-agnostic dispatcher (email, LAN, hub) | `Dispatcher/` | Carrier contract (§5.4) |
| Merge notifications ("merged" marker) | `wiki/Merge Notifications.wiki` | Rejected branch ↔ rework via jj change ID (§5.7.4) |
| *(no Co-op equivalent)* | — | E2E encryption, erasure, local-LLM policy, observed-vs-inferred evidence |
