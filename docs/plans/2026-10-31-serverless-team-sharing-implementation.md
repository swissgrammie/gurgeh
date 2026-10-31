# Serverless Team Sharing Implementation Plan

> **For Claude:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task.

**Goal:** Let a trusted team share Gurgeh prompts, conversations, evidence and verdicts peer to peer, with no server and no third party able to read anything, as designed in `docs/plans/2026-10-31-serverless-team-sharing-design.md` (founder decisions recorded 2026-10-31).

**Architecture:** A new protocol crate, `gurgeh-feed`, implements signed per-device feeds, age encryption, invites, the roster fold and verify-on-import. It is pure: no Gurgeh storage, no clock, no keychain, no network. That makes it the extractable "open sidecar" from discussion decision D5. `gurgeh-storage` gains team paths and index tables. `gurgeh-cli` gains `gurgeh team …` and `gurgeh share …` and owns keychain access. `gurgeh-app` gains a read-only team board in Phase 1 and review actions in Phase 2. The carrier is any directory that eventually copies files between machines (Syncthing by default), and it only ever holds ciphertext.

**Tech Stack:** Rust 2021 (MSRV 1.91), `ed25519-dalek` (signatures), `age` (X25519 file encryption), `serde_json_canonicalizer` (RFC 8785 JCS, already in `gurgeh-schema`), `sha2` 0.11, `hmac` 0.13, `data-encoding`, `getrandom`, `keyring` (OS keychain), `rusqlite` (index), `axum` (board API). VCS is **jj**, not git.

**Linear:** epic **ITW-84**. The sub-issues are mapped to tasks in §L at the end.

**Verified 2026-10-31:** the code for Tasks 1–12 was assembled verbatim from this plan into a scratch crate with the workspace lint config and `clippy.toml`. All 36 tests pass (35 unit tests + the `two_devices` walkthrough) and `cargo clippy --all-targets -- -D warnings` is clean. Resolved versions: `age` 0.11.x, `ed25519-dalek` 2.2.0, `hmac` 0.13.0, `getrandom` 0.3.x. Tasks 13–22 integrate with existing Gurgeh code and give signatures and tests, not verified code.

---

## Part A — Implementation design (read before Task 1)

This part fills in the implementation-level decisions the design doc leaves open. Where it refines the design, it says so.

### A.1 Crate and module map

```
crates/gurgeh-feed/            NEW · MIT · depends on no other gurgeh crate
  src/lib.rs                   re-exports; crate docs = protocol summary
  src/error.rs                 FeedError (one enum, thiserror)
  src/canonical.rs             JCS + integer rule + sha256 prefix helpers
  src/keys.rs                  DeviceKeys (secret), PublicDevice, device_id()
  src/entry.rs                 FeedEntry, SignedEntry, Head, kinds, sign/verify
  src/member.rs                MemberOp, Role, Policy, Quorum
  src/seal.rs                  seal()/open() — age to many recipients
  src/invite.rs                Invite token, JoinRequest, proof, safety_code()
  src/roster.rs                Roster: genesis + deterministic fold
  src/import.rs                verify-on-import → Accepted / Pending / Quarantined
  src/carrier.rs               carrier directory contract (paths, atomic writes, listing)
  src/publish.rs               PublishBody, BlobRef            (Task 12)
  tests/two_devices.rs         protocol-level end-to-end test (Task 11)

crates/gurgeh-storage/
  src/layout.rs                + teams_dir(), team_dir(), … (Task 13)
  src/index.rs                 + migration v3: team_entries, team_heads (Task 14)
  src/team_store.rs            NEW: persist own feed, peer entries, blobs, quarantine

crates/gurgeh-cli/
  src/keystore.rs              NEW: KeyStore trait, keychain + file impls (Task 15)
  src/team.rs                  NEW: init / invite / join / accept / status (Tasks 16–18)
  src/share.rs                 NEW: publish / sync (Tasks 19–20)
  src/main.rs                  + Team and Share subcommands
  tests/team_e2e_bin.rs        NEW: two GURGEH_HOMEs, one carrier dir (Task 22)

crates/gurgeh-app/static/      + Team tab (Task 21)
crates/gurgeh-cli/src/server.rs  + /api/team routes (Task 21)
```

**Why a separate crate:** D5 says the protocol lives in a separate open tool, consumed by Gurgeh. Keeping `gurgeh-feed` free of Gurgeh dependencies means it can later ship as its own binary or crate without surgery. The CLI wires it to Gurgeh's storage and keychain.

### A.2 Refinements to the design doc

| # | Design doc says | Implementation does | Why |
|---|---|---|---|
| R1 | `team_id` is derived from the genesis entry, but `FeedEntry` contains `team_id` | The genesis entry carries `team_id: ""`. `team_id` = the genesis `entry_hash`. Every later entry carries the real `team_id` | Removes the circularity. The genesis is self-certifying |
| R2 | Keys are per device | Keys are **per device, per team**. Keychain service `gurgeh-team`, account = `team_id` | A device in two teams can't be linked across teams by its public key. The cost is the same |
| R3 | The carrier layout uses `<device_id>` as a directory name | The directory name is `device_id` with `:` replaced by `-` | `:` is illegal in Windows paths and awkward in Syncthing |
| R4 | Blobs are zstd-compressed | No compression in Phase 1 | YAGNI until blob sizes are measured. Add it behind a `blob.v` field later |
| R5 | The Phase 0 exit is "two machines produce byte-identical logs" | The Phase 0 exit is **same machine, re-ingest is byte-identical, and a receiver re-derives every `event_id`** | `SessionRef.project_path` is a local absolute path, so the same session ingested on two machines legitimately differs. Cross-machine dedup isn't needed, because each session is captured on one machine. What peers need is that every `event_id` re-hashes, and that's true by construction |
| R6 | — | A publish carries a **`repo` identity** (normalized remote URL, else the jj/git root commit id) | The team board needs to group prompts by repository across members whose local paths differ. Added in Task 0.3 |
| R7 | Local paths in shared data | The publisher rewrites `project_path` and `repo_root` to repo-relative values in **blobs**. v3 envelopes stay verbatim, because their hashes cover them | Usernames in paths are mild, but there's no reason to spread them. Envelopes can't be rewritten without breaking `event_id`. That's accepted for the trusted team, and stated in the threat model |

### A.3 Data flow

```
                      ┌──────────── this device ─────────────┐
 gurgeh share publish │ Prompt + Sessions + v3 envelopes      │
                      │   → redact string leaves (policy)     │
                      │   → blobs (prompt.json, transcript)   │
                      │   → PublishBody → FeedEntry → sign    │
                      │   → seal(entry, roster recipients)    │
                      └──────────────┬────────────────────────┘
                                     ▼  write-once files
              carrier/<team>/feeds/<me>/000000000007-ab12cd34.age
              carrier/<team>/blobs/<sha256(ciphertext)>.age
                                     ▼  Syncthing / Dropbox / git / USB
                      ┌──────────── peer device ─────────────┐
 gurgeh share sync    │ list carrier → open() each file       │
                      │   NotForUs → count (pre-join)          │
                      │ import(): verify sig, chain, member   │
                      │   → Accepted → team_store + index     │
                      │   → Pending  → retry next sync        │
                      │   → Quarantined → quarantine/ + alert │
                      └──────────────┬────────────────────────┘
                                     ▼
                       gurgeh serve → Team tab (board)
```

### A.4 Index tables (migration v2 → v3)

```sql
CREATE TABLE IF NOT EXISTS team_entries (
    team_id     TEXT NOT NULL,
    device_id   TEXT NOT NULL,
    seq         INTEGER NOT NULL,
    entry_hash  TEXT NOT NULL,
    kind        TEXT NOT NULL,
    subject_id  TEXT,              -- publish/review: prompt id; else NULL
    body        TEXT NOT NULL,     -- JSON
    PRIMARY KEY (team_id, device_id, seq)
);
CREATE INDEX IF NOT EXISTS idx_team_entries_kind ON team_entries(team_id, kind);
CREATE INDEX IF NOT EXISTS idx_team_entries_subject ON team_entries(team_id, subject_id);

CREATE TABLE IF NOT EXISTS team_heads (
    team_id    TEXT NOT NULL,
    device_id  TEXT NOT NULL,
    seq        INTEGER NOT NULL,
    entry_hash TEXT NOT NULL,
    PRIMARY KEY (team_id, device_id)
);
```

Like everything in `index.db`, these are rebuildable from `~/.gurgeh/teams/<team>/` by `gurgeh share sync --rebuild`.

### A.5 Local storage

```
~/.gurgeh/teams/<team_dir>/          team_dir = first 16 hex chars of team_id
  team.json        TeamConfig { team_id, team_name, carrier_root, device_id, member_name }
  invites.json     admin only: issued invites { id, code, name, role, expires_at, consumed }
  feed/            own SignedEntry JSON, one file per seq (plaintext, local only)
  peers/<dev>/     verified peer SignedEntry JSON
  blobs/<digest>   decrypted blob plaintext (erasable)
  pending/         entries waiting on membership or a gap
  quarantine/      failed verification + reason.txt
```

### A.6 Error-handling and lint rules for this work

- The workspace lints forbid `unwrap`, slice indexing, `todo!` and printing outside the CLI. Use `.get()`, `checked_add` and `?`.
- `gurgeh-feed` has one error enum, `FeedError`. Never `map_err(|_| …)`: the `map_err_ignore` lint is denied. Carry the source as a string.
- Secrets never implement `Display` or derive `Debug`. `DeviceKeys` has a manual `Debug` that prints only the `device_id`.
- Tests may use `unwrap`/`expect` (`clippy.toml` allows it in unit tests). Integration test files need `#![allow(clippy::unwrap_used, reason = "test fixture")]`.

### A.7 Commit convention

jj, not git. After each task:

```bash
jj describe -m "feat(feed): <what and why>"   # describes the working-copy change
jj new                                        # start the next change
```

Use `jj diff --summary` to check what's in the change before describing it.

---

## Part B — Phase 0: prerequisites (ITW-66, ITW-67, + new)

Phase 0 is about making shared facts correct before they are signed. Signed wrong attribution is worse than local wrong attribution.

### Task 0.1: ITW-67 — deterministic timestamps

Scope is the existing issue: sessions with unparseable timestamps fall back to `now()` and mis-attribute jj snapshots. That makes re-ingest non-deterministic.

**Files:** find the fallback with `rg -n "Utc::now\(\)" crates/gurgeh-reader/src`. Test in the same module.

**Step 1: Write the failing test.** Take a fixture JSONL with one unparseable timestamp line and ingest it twice, 2 s apart, into two temp stores. Assert the two `.gel.jsonl` files are byte-identical, apart from `log.appended_at`, which is log metadata and not hashed. Compare the `event_id` lists.

**Step 2: Run it and confirm it fails.** `cargo test -p gurgeh-reader unparseable_timestamp -- --nocapture` should FAIL, showing differing event ids.

**Step 3: Fix.** An unparseable timestamp inherits the previous parseable message's timestamp, or the session file's first parseable timestamp, or, as a last resort, the file mtime. It never uses `now()`. Mark such events with `attribution: Inferred { method: "timestamp-fallback:<which>" }` when they're derived events. Observed events keep their channel but record the fallback in the body.

**Step 4: Run it again.** It should PASS. Then run `cargo test --workspace`.

**Step 5: Commit.** `jj describe -m "fix(reader): deterministic timestamp fallback — never now() (ITW-67)" && jj new`

### Task 0.2: ITW-66 — workspace-scoped snapshot attribution

Scope is the existing issue. Use its acceptance sketch as the failing test: two jj workspaces with concurrent commits, and a session in workspace A captures only A's commits. Its preferred fix is to filter the revset to `::<workspace>@` intersected with the window. Commit message: `fix(reader): scope jj snapshot extraction to the session's workspace (ITW-66)`.

### Task 0.3: Repo identity for shared prompts (R6)

**Files:**
- Modify: `crates/gurgeh-reader/src/jj.rs` and `crates/gurgeh-reader/src/git.rs`, adding `pub fn repo_identity(repo_root: &Path) -> Option<String>`
- Test: the same modules' `#[cfg(test)]` blocks

**Step 1: Write the failing tests.**

```rust
#[test]
fn repo_identity_normalizes_remote_urls() {
    assert_eq!(normalize_remote("git@github.com:Swissgrammie/Gurgeh.git"),
               Some("github.com/swissgrammie/gurgeh".to_string()));
    assert_eq!(normalize_remote("https://github.com/swissgrammie/gurgeh"),
               Some("github.com/swissgrammie/gurgeh".to_string()));
    assert_eq!(normalize_remote("ssh://git@gitlab.example.com:2222/team/app.git"),
               Some("gitlab.example.com/team/app".to_string()));
    assert_eq!(normalize_remote("/local/path/repo"), None);
}
```

**Step 2: Run** `cargo test -p gurgeh-reader repo_identity`. It should FAIL because `normalize_remote` isn't defined.

**Step 3: Implement.** `normalize_remote`: strip the scheme, `user@` and port, turn `:` into `/` for scp-style URLs, drop a trailing `.git`, and lowercase. `repo_identity`: use the `origin` remote, else the first remote, else `"root:" + <root commit id>` (`jj log -r 'root()+' --no-graph -T commit_id`, or `git rev-list --max-parents=0 HEAD`, taking the first line).

**Step 4: Run it again.** It should PASS.

**Step 5: Commit.** `jj describe -m "feat(reader): repo_identity — stable cross-machine repo key for team sharing" && jj new`

### Task 0.4: Secret-fixture suite covers shared payloads

**Files:** extend the ITW-32 suite. Find it with `rg -ln "secret.fixture|secret_fixture" crates`.

**Step 1:** Add a test that builds a `serde_json::Value` from every secret fixture, nested at depth 3 inside objects and arrays, and runs `gurgeh_feed`-independent `redact_value` (Task 19 defines it in `gurgeh-cli/src/share.rs`; for now define it in `gurgeh-reader/src/redaction.rs` as `pub fn redact_value(v: &mut serde_json::Value) -> usize`). Assert that no fixture secret survives in `v.to_string()`.

**Step 2: Run it** and confirm it FAILs because `redact_value` doesn't exist yet.

**Step 3: Implement.** Recurse. Replace every `Value::String(s)` with `redact_for_egress(s).text` and return the total finding count. Object **keys** are scanned as well: if a key contains a finding, replace it with `"[REDACTED-KEY-<n>]"`.

**Step 4: Run it** and confirm it passes. **Step 5: Commit.** `feat(redaction): redact_value — egress redaction over JSON trees (team-sharing prerequisite)`

**Phase 0 exit check:** `cargo test --workspace` is green. Re-ingesting any fixture twice yields identical `event_id` lists. `gurgeh log verify --all` exits 0 on the founder's own store.

---

## Part C — Phase 1: "two laptops, one folder"

Phase 1 exit (from the design): Ana publishes a prompt, and Ben sees the conversation, evidence and outcome with no server. If Ben is unplugged for a day, he catches up.

### Task 1: Scaffold `gurgeh-feed` and prove the crypto deps compile

**Files:**
- Create: `crates/gurgeh-feed/Cargo.toml`, `crates/gurgeh-feed/src/lib.rs`, `crates/gurgeh-feed/src/error.rs`
- Modify: `Cargo.toml` (workspace members)

**Step 1: Add the crate to the workspace.** In `Cargo.toml`, add `"crates/gurgeh-feed",` to `members`, after `gurgeh-schema`.

**Step 2: Write `crates/gurgeh-feed/Cargo.toml`.**

```toml
[package]
name = "gurgeh-feed"
version.workspace = true
edition.workspace = true
publish = false
license.workspace = true
description = "Serverless team feeds: signed, encrypted, carrier-agnostic (Code Co-op lineage)"

[dependencies]
serde.workspace = true
serde_json.workspace = true
chrono.workspace = true
thiserror.workspace = true
sha2 = "0.11.0"
serde_json_canonicalizer = "0.3.2"
ed25519-dalek = "2.2"        # see Step 4 — bump to 3.x only if the API check passes
age = "0.11"                 # x25519 recipients, multi-recipient Encryptor
hmac = "0.13"                # pairs with sha2 0.11 (digest 0.11)
data-encoding = "2"
getrandom = "0.3"

[dev-dependencies]
tempfile = "3"

[lints]
workspace = true
```

**Step 3: Write `src/error.rs` and `src/lib.rs`.**

```rust
// src/error.rs
use std::path::PathBuf;

/// Every failure in the feed protocol. Sources are carried as strings so the
/// crate never discards an underlying error (`map_err_ignore` is denied).
#[derive(Debug, thiserror::Error)]
pub enum FeedError {
    #[error("serialization failed: {0}")]
    Serialize(String),
    #[error("non-canonical number at {0}: only integers with |n| <= 2^53-1 may be hashed")]
    NonCanonicalNumber(String),
    #[error("random number generator failed: {0}")]
    Rng(String),
    #[error("malformed key material: {0}")]
    Key(String),
    #[error("signature does not verify for {0}")]
    BadSignature(String),
    #[error("entry hash mismatch: claimed {claimed}, computed {computed}")]
    HashMismatch { claimed: String, computed: String },
    #[error("encryption failed: {0}")]
    Crypto(String),
    #[error("this file is not encrypted to this device")]
    NotForUs,
    #[error("no recipients: refusing to write a file nobody can read")]
    NoRecipients,
    #[error("membership rule violated: {0}")]
    Membership(String),
    #[error("malformed invite: {0}")]
    Invite(String),
    #[error("sequence overflow")]
    Overflow,
    #[error("refusing to overwrite existing carrier file {0}")]
    AlreadyExists(PathBuf),
    #[error("I/O error at {path}: {source}")]
    Io { path: PathBuf, source: std::io::Error },
}

impl FeedError {
    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io { path: path.into(), source }
    }
}

pub type Result<T> = std::result::Result<T, FeedError>;
```

```rust
// src/lib.rs
//! Serverless team feeds for Gurgeh.
//!
//! Each device appends signed entries to its own feed; files are
//! age-encrypted to the current roster and copied between machines by any
//! carrier (Syncthing, a shared folder, git, USB). Single-writer feeds mean
//! the union never conflicts; the roster is a deterministic fold over
//! `member` entries. Design: docs/plans/2026-10-31-serverless-team-sharing-design.md.
//!
//! This crate is pure: no clock, no keychain, no network, no Gurgeh storage.

#![allow(
    clippy::multiple_crate_versions,
    reason = "ed25519-dalek 2.x pins sha2/digest 0.10 and age pins hmac 0.12 while the workspace is on sha2 0.11; resolves when ed25519-dalek 3 / age 0.12 are adopted (Task 1 note)"
)]

pub mod error;

pub use error::{FeedError, Result};
```

**Step 4: Smoke-test the crypto APIs.** Add this to `src/lib.rs`:

```rust
#[cfg(test)]
mod dep_smoke {
    use std::io::Write;

    #[test]
    fn ed25519_and_age_round_trip() {
        use ed25519_dalek::{Signer, SigningKey};
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let sig = sk.sign(b"m");
        assert!(sk.verifying_key().verify_strict(b"m", &sig).is_ok());

        let id = age::x25519::Identity::generate();
        let rcpt = id.to_public();
        let enc = age::Encryptor::with_recipients(std::iter::once(&rcpt as &dyn age::Recipient))
            .expect("one recipient");
        let mut out = Vec::new();
        let mut w = enc.wrap_output(&mut out).expect("wrap");
        w.write_all(b"hello").expect("write");
        w.finish().expect("finish");
        assert_eq!(age::decrypt(&id, &out).expect("decrypt"), b"hello");
    }
}
```

Run: `cargo test -p gurgeh-feed dep_smoke`
Expected: PASS. **If it fails to compile**, the crate version's API differs. Check the crate docs for the pinned version (`cargo doc -p age --open`) and adjust *this test only* until it passes. Every later task uses exactly these calls. Record the final versions in the commit message.

**Step 5: Check licenses and lints.**

Run: `cargo deny check licenses && cargo clippy -p gurgeh-feed --all-targets -- -D warnings`
Expected: both clean. age and ed25519-dalek are MIT/Apache/BSD-3, all of which `deny.toml` allows.

**Step 6: Commit.**

```bash
jj describe -m "feat(feed): scaffold gurgeh-feed crate; pin ed25519-dalek + age (smoke-tested)"
jj new
```

### Task 2: Canonical JSON and hashing

**Files:** create `crates/gurgeh-feed/src/canonical.rs`. Modify `src/lib.rs` to add `pub mod canonical;`.

**Step 1: Write the failing tests** at the bottom of `canonical.rs`:

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn key_order_does_not_change_the_hash() {
        let a = json!({"b": 1, "a": [true, "x"]});
        let b = json!({"a": [true, "x"], "b": 1});
        assert_eq!(hash_canonical(&a).unwrap(), hash_canonical(&b).unwrap());
    }

    #[test]
    fn floats_and_huge_integers_are_refused() {
        assert!(matches!(canonical_json(&json!({"x": 1.5})),
            Err(FeedError::NonCanonicalNumber(p)) if p == "$.x"));
        assert!(canonical_json(&json!({"x": 9_007_199_254_740_993_u64})).is_err());
        assert!(canonical_json(&json!({"x": 9_007_199_254_740_991_u64})).is_ok());
    }

    #[test]
    fn sha256_prefixed_matches_known_vector() {
        assert_eq!(sha256_prefixed(b""),
            "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    }
}
```

**Step 2: Run** `cargo test -p gurgeh-feed canonical`. It should FAIL to compile, because the functions are missing.

**Step 3: Implement.**

```rust
//! RFC 8785 (JCS) canonical JSON + the integer rule shared with event schema
//! v3 (§3): every hashed number is an integer with |n| <= 2^53-1.

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::{FeedError, Result};

const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// Serialize `value` to its JCS canonical string, refusing non-canonical numbers.
///
/// # Errors
/// `NonCanonicalNumber` for floats or out-of-range integers; `Serialize` otherwise.
pub fn canonical_json<T: Serialize>(value: &T) -> Result<String> {
    let v = serde_json::to_value(value).map_err(|e| FeedError::Serialize(e.to_string()))?;
    validate_numbers(&v, "$")?;
    serde_json_canonicalizer::to_string(&v).map_err(|e| FeedError::Serialize(e.to_string()))
}

/// `sha256:` + lowercase hex of the canonical JSON.
///
/// # Errors
/// As [`canonical_json`].
pub fn hash_canonical<T: Serialize>(value: &T) -> Result<String> {
    Ok(sha256_prefixed(canonical_json(value)?.as_bytes()))
}

pub fn sha256_prefixed(bytes: &[u8]) -> String {
    format!("sha256:{}", data_encoding::HEXLOWER.encode(&Sha256::digest(bytes)))
}

fn validate_numbers(value: &Value, path: &str) -> Result<()> {
    match value {
        Value::Number(n) => {
            let ok = match (n.as_u64(), n.as_i64()) {
                (Some(u), _) => u <= MAX_SAFE_INTEGER,
                (None, Some(i)) => i.unsigned_abs() <= MAX_SAFE_INTEGER,
                (None, None) => false,
            };
            if ok { Ok(()) } else { Err(FeedError::NonCanonicalNumber(path.to_string())) }
        }
        Value::Array(items) => items
            .iter()
            .enumerate()
            .try_for_each(|(i, item)| validate_numbers(item, &format!("{path}[{i}]"))),
        Value::Object(map) => map
            .iter()
            .try_for_each(|(k, item)| validate_numbers(item, &format!("{path}.{k}"))),
        _ => Ok(()),
    }
}
```

**Step 4: Run** `cargo test -p gurgeh-feed canonical`. It should PASS (3 tests).

**Step 5: Commit.** `jj describe -m "feat(feed): JCS canonical json + integer rule + sha256 helpers" && jj new`

### Task 3: Device keys and device IDs

**Files:** create `crates/gurgeh-feed/src/keys.rs` and add `pub mod keys;`.

**Step 1: Write the failing tests.**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_id_is_stable_and_prefixed() {
        let k = DeviceKeys::from_seed([1u8; 32], age::x25519::Identity::generate());
        let id = k.public().device_id;
        assert!(id.starts_with("ed25519:"));
        assert_eq!(id.len(), "ed25519:".len() + 26);
        assert_eq!(id, DeviceKeys::from_seed([1u8; 32], age::x25519::Identity::generate()).public().device_id);
    }

    #[test]
    fn public_device_round_trips_and_self_checks() {
        let k = DeviceKeys::generate().unwrap();
        let p = k.public();
        let json = serde_json::to_string(&p).unwrap();
        let back: PublicDevice = serde_json::from_str(&json).unwrap();
        assert_eq!(p, back);
        back.check_id().unwrap();
        back.recipient().unwrap();
    }

    #[test]
    fn tampered_device_id_is_rejected() {
        let mut p = DeviceKeys::generate().unwrap().public();
        p.device_id = "ed25519:aaaaaaaaaaaaaaaaaaaaaaaaaa".into();
        assert!(matches!(p.check_id(), Err(FeedError::Key(_))));
    }

    #[test]
    fn secrets_round_trip_and_debug_hides_them() {
        let k = DeviceKeys::generate().unwrap();
        let s = k.export_secrets();
        let k2 = DeviceKeys::import_secrets(&s).unwrap();
        assert_eq!(k.public(), k2.public());
        let dbg = format!("{k:?}");
        assert!(!dbg.contains(&s.sign_seed_b64) && dbg.contains(&k.public().device_id));
    }
}
```

**Step 2: Run** `cargo test -p gurgeh-feed keys`. It should FAIL to compile.

**Step 3: Implement.**

```rust
//! Per-device (per-team, R2) key material: an Ed25519 signing key and an
//! X25519 age identity. Secrets never derive Debug/Display.

use age::secrecy::ExposeSecret;
use data_encoding::{BASE32_NOPAD, BASE64URL_NOPAD};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{FeedError, Result};

/// The secret half. Held in memory only; persisted by the caller's keystore.
pub struct DeviceKeys {
    signing: SigningKey,
    age: age::x25519::Identity,
}

impl std::fmt::Debug for DeviceKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceKeys").field("device_id", &self.public().device_id).finish_non_exhaustive()
    }
}

/// Serialized secrets for a keystore. Callers must treat this as a secret.
#[derive(Serialize, Deserialize)]
pub struct ExportedSecrets {
    pub sign_seed_b64: String,
    pub age_identity: String,
}

impl std::fmt::Debug for ExportedSecrets {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ExportedSecrets(<redacted>)")
    }
}

/// The public half: what rosters, invites and join requests carry.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PublicDevice {
    pub device_id: String,
    /// Ed25519 verifying key, base64url, no padding.
    pub sign_pk: String,
    /// age X25519 recipient, `age1…`.
    pub age_recipient: String,
}

impl DeviceKeys {
    /// Fresh keys from the OS RNG.
    ///
    /// # Errors
    /// `Rng` if the OS RNG is unavailable.
    pub fn generate() -> Result<Self> {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).map_err(|e| FeedError::Rng(e.to_string()))?;
        Ok(Self::from_seed(seed, age::x25519::Identity::generate()))
    }

    pub fn from_seed(seed: [u8; 32], age: age::x25519::Identity) -> Self {
        Self { signing: SigningKey::from_bytes(&seed), age }
    }

    pub fn public(&self) -> PublicDevice {
        let vk = self.signing.verifying_key();
        PublicDevice {
            device_id: device_id(&vk),
            sign_pk: BASE64URL_NOPAD.encode(vk.as_bytes()),
            age_recipient: self.age.to_public().to_string(),
        }
    }

    pub fn sign(&self, message: &[u8]) -> Signature {
        self.signing.sign(message)
    }

    pub fn age_identity(&self) -> &age::x25519::Identity {
        &self.age
    }

    pub fn export_secrets(&self) -> ExportedSecrets {
        ExportedSecrets {
            sign_seed_b64: BASE64URL_NOPAD.encode(self.signing.as_bytes()),
            age_identity: self.age.to_string().expose_secret().to_string(),
        }
    }

    /// # Errors
    /// `Key` if either secret is malformed.
    pub fn import_secrets(s: &ExportedSecrets) -> Result<Self> {
        let seed_vec = BASE64URL_NOPAD
            .decode(s.sign_seed_b64.as_bytes())
            .map_err(|e| FeedError::Key(e.to_string()))?;
        let seed: [u8; 32] = seed_vec
            .try_into()
            .map_err(|v: Vec<u8>| FeedError::Key(format!("seed is {} bytes, want 32", v.len())))?;
        let age = s
            .age_identity
            .parse::<age::x25519::Identity>()
            .map_err(|e| FeedError::Key(e.to_string()))?;
        Ok(Self::from_seed(seed, age))
    }
}

impl PublicDevice {
    /// # Errors
    /// `Key` if `sign_pk` is not a valid Ed25519 point.
    pub fn verifying_key(&self) -> Result<VerifyingKey> {
        let bytes = BASE64URL_NOPAD
            .decode(self.sign_pk.as_bytes())
            .map_err(|e| FeedError::Key(e.to_string()))?;
        let arr: [u8; 32] = bytes
            .try_into()
            .map_err(|v: Vec<u8>| FeedError::Key(format!("sign_pk is {} bytes, want 32", v.len())))?;
        VerifyingKey::from_bytes(&arr).map_err(|e| FeedError::Key(e.to_string()))
    }

    /// # Errors
    /// `Key` if `age_recipient` does not parse.
    pub fn recipient(&self) -> Result<age::x25519::Recipient> {
        self.age_recipient
            .parse::<age::x25519::Recipient>()
            .map_err(|e| FeedError::Key(e.to_string()))
    }

    /// The `device_id` must be derived from `sign_pk` — no free-form ids.
    ///
    /// # Errors
    /// `Key` on mismatch or malformed key.
    pub fn check_id(&self) -> Result<()> {
        let derived = device_id(&self.verifying_key()?);
        if derived == self.device_id {
            Ok(())
        } else {
            Err(FeedError::Key(format!("device_id {} does not match its key ({derived})", self.device_id)))
        }
    }
}

/// `ed25519:` + first 26 chars of lowercase base32(sha256(pubkey)) = 130 bits.
pub fn device_id(vk: &VerifyingKey) -> String {
    let b32 = BASE32_NOPAD.encode(&Sha256::digest(vk.as_bytes())).to_ascii_lowercase();
    format!("ed25519:{}", b32.get(..26).unwrap_or(&b32))
}
```

**Step 4: Run** `cargo test -p gurgeh-feed keys`. It should PASS (4 tests).

**Step 5: Commit.** `jj describe -m "feat(feed): device keys, PublicDevice, self-certifying device ids" && jj new`

### Task 4: Feed entries, signing and verification

**Files:** create `crates/gurgeh-feed/src/entry.rs` and add `pub mod entry;`.

**Step 1: Write the failing tests.**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::DeviceKeys;
    use serde_json::json;

    fn entry(k: &DeviceKeys, seq: u64, prev: Option<String>) -> FeedEntry {
        FeedEntry {
            schema: FEED_SCHEMA.into(),
            team_id: "sha256:team".into(),
            device_id: k.public().device_id,
            seq,
            prev_entry_hash: prev,
            heads: BTreeMap::new(),
            kind: kind::PUBLISH.into(),
            body: json!({"n": seq}),
        }
    }

    #[test]
    fn sign_then_verify() {
        let k = DeviceKeys::generate().unwrap();
        let s = SignedEntry::sign(entry(&k, 0, None), &k).unwrap();
        s.verify(&k.public()).unwrap();
    }

    #[test]
    fn tampered_body_fails_hash_check() {
        let k = DeviceKeys::generate().unwrap();
        let mut s = SignedEntry::sign(entry(&k, 0, None), &k).unwrap();
        s.entry.body = json!({"n": 99});
        assert!(matches!(s.verify(&k.public()), Err(FeedError::HashMismatch { .. })));
    }

    #[test]
    fn wrong_author_fails() {
        let k = DeviceKeys::generate().unwrap();
        let other = DeviceKeys::generate().unwrap();
        let s = SignedEntry::sign(entry(&k, 0, None), &k).unwrap();
        assert!(s.verify(&other.public()).is_err());
    }

    #[test]
    fn next_entry_chains() {
        let k = DeviceKeys::generate().unwrap();
        let first = SignedEntry::sign(entry(&k, 0, None), &k).unwrap();
        let second = next_entry(Some(&first), "sha256:team", &k.public().device_id,
                                BTreeMap::new(), kind::PUBLISH, json!({})).unwrap();
        assert_eq!(second.seq, 1);
        assert_eq!(second.prev_entry_hash.as_deref(), Some(first.entry_hash.as_str()));
    }
}
```

**Step 2: Run** `cargo test -p gurgeh-feed entry`. It should FAIL to compile.

**Step 3: Implement.**

```rust
//! The unit of a feed (design §5.5). `entry_hash = sha256(JCS(FeedEntry))`;
//! signature = Ed25519 over `"gurgeh-feed-v1\0" ‖ entry_hash`.

use std::collections::BTreeMap;

use data_encoding::BASE64URL_NOPAD;
use ed25519_dalek::Signature;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::canonical::hash_canonical;
use crate::error::{FeedError, Result};
use crate::keys::{DeviceKeys, PublicDevice};

pub const FEED_SCHEMA: &str = "gurgeh/feed/1";
const SIG_NAMESPACE: &[u8] = b"gurgeh-feed-v1\0";

/// Entry kinds (design §5.5 table). Phase 1 uses MEMBER and PUBLISH.
pub mod kind {
    pub const MEMBER: &str = "member";
    pub const PUBLISH: &str = "publish";
    pub const REVIEW: &str = "review";
    pub const PROMOTE: &str = "promote";
    pub const INTENT: &str = "intent";
    pub const RESEND: &str = "resend";
    pub const ERASE: &str = "erase";
}

/// A device's view of another feed's head (design §5.8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Head {
    pub seq: u64,
    pub entry_hash: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FeedEntry {
    pub schema: String,
    /// `""` on the genesis entry only (R1); the `team_id` IS the genesis hash.
    pub team_id: String,
    pub device_id: String,
    pub seq: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_entry_hash: Option<String>,
    pub heads: BTreeMap<String, Head>,
    pub kind: String,
    pub body: Value,
}

impl FeedEntry {
    /// # Errors
    /// Canonicalization errors (non-canonical numbers in `body`).
    pub fn entry_hash(&self) -> Result<String> {
        hash_canonical(self)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignedEntry {
    pub entry: FeedEntry,
    pub entry_hash: String,
    /// Ed25519 signature, base64url, no padding.
    pub sig: String,
}

impl SignedEntry {
    /// # Errors
    /// Canonicalization errors.
    pub fn sign(entry: FeedEntry, keys: &DeviceKeys) -> Result<Self> {
        let entry_hash = entry.entry_hash()?;
        let sig = keys.sign(&signing_bytes(&entry_hash));
        Ok(Self { entry, entry_hash, sig: BASE64URL_NOPAD.encode(&sig.to_bytes()) })
    }

    /// Check author identity, recompute the hash, verify the signature (strict).
    ///
    /// # Errors
    /// `BadSignature`, `HashMismatch`, or `Key`.
    pub fn verify(&self, author: &PublicDevice) -> Result<()> {
        author.check_id()?;
        if self.entry.device_id != author.device_id {
            return Err(FeedError::BadSignature(format!(
                "entry claims {} but was checked against {}",
                self.entry.device_id, author.device_id
            )));
        }
        let computed = self.entry.entry_hash()?;
        if computed != self.entry_hash {
            return Err(FeedError::HashMismatch { claimed: self.entry_hash.clone(), computed });
        }
        let raw = BASE64URL_NOPAD
            .decode(self.sig.as_bytes())
            .map_err(|e| FeedError::BadSignature(e.to_string()))?;
        let sig = Signature::from_slice(&raw).map_err(|e| FeedError::BadSignature(e.to_string()))?;
        author
            .verifying_key()?
            .verify_strict(&signing_bytes(&self.entry_hash), &sig)
            .map_err(|e| FeedError::BadSignature(format!("{}: {e}", author.device_id)))
    }
}

/// Build the next entry of a feed: seq = last+1 (0 if none), chained.
///
/// # Errors
/// `Overflow` if seq would wrap.
pub fn next_entry(
    last: Option<&SignedEntry>,
    team_id: &str,
    device_id: &str,
    heads: BTreeMap<String, Head>,
    kind: &str,
    body: Value,
) -> Result<FeedEntry> {
    let seq = match last {
        None => 0,
        Some(l) => l.entry.seq.checked_add(1).ok_or(FeedError::Overflow)?,
    };
    Ok(FeedEntry {
        schema: FEED_SCHEMA.to_string(),
        team_id: team_id.to_string(),
        device_id: device_id.to_string(),
        seq,
        prev_entry_hash: last.map(|l| l.entry_hash.clone()),
        heads,
        kind: kind.to_string(),
        body,
    })
}

fn signing_bytes(entry_hash: &str) -> Vec<u8> {
    [SIG_NAMESPACE, entry_hash.as_bytes()].concat()
}
```

**Step 4: Run** `cargo test -p gurgeh-feed entry`. It should PASS (4 tests).

**Step 5: Commit.** `jj describe -m "feat(feed): FeedEntry/SignedEntry with domain-separated Ed25519 signatures" && jj new`

### Task 5: Membership vocabulary (roles, policy, ops)

**Files:** create `crates/gurgeh-feed/src/member.rs` and add `pub mod member;`.

**Step 1: Write the failing tests.**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_policy_matches_founder_decisions() {
        let p = Policy::default();
        assert!(p.redact);                       // OQ1
        assert_eq!(p.llm, LlmPolicy::Any);
        assert_eq!(p.history, History::Full);     // OQ9
        assert_eq!(p.quorum, Quorum::Majority);   // OQ4
    }

    #[test]
    fn quorum_counts() {
        assert_eq!(Quorum::Majority.required(3), 2);
        assert_eq!(Quorum::Majority.required(4), 3);
        assert_eq!(Quorum::All.required(3), 3);
        assert_eq!(Quorum::Count(5).required(3), 3); // never more than voters
        assert_eq!(Quorum::Majority.required(0), 0);
    }

    #[test]
    fn member_op_wire_format_is_tagged() {
        let op = MemberOp::Remove { member: "ben".into() };
        assert_eq!(serde_json::to_value(&op).unwrap(),
                   serde_json::json!({"op": "remove", "member": "ben"}));
    }
}
```

**Step 2: Run** `cargo test -p gurgeh-feed member`. It should FAIL to compile.

**Step 3: Implement.**

```rust
//! Membership vocabulary (design §5.6). Phase 1 applies Genesis and Add;
//! the remaining ops are defined now so the wire format is stable, and the
//! roster rejects them until Phase 3 implements them.

use serde::{Deserialize, Serialize};

use crate::keys::PublicDevice;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Admin,
    Voting,
    Observer,
}

impl Role {
    pub fn votes(self) -> bool {
        matches!(self, Role::Admin | Role::Voting)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LlmPolicy {
    Any,
    LocalOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum History {
    Full,
    SinceJoin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quorum {
    Majority,
    All,
    Count(u32),
}

impl Quorum {
    /// Approvals required given `voters` voting members (never more than voters).
    pub fn required(self, voters: u32) -> u32 {
        match self {
            // A majority of n is floor(n/2)+1: 3→2, 4→3; no voters → 0.
            Quorum::Majority => if voters == 0 { 0 } else { (voters / 2).saturating_add(1) },
            Quorum::All => voters,
            Quorum::Count(n) => n.min(voters),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    pub redact: bool,
    pub llm: LlmPolicy,
    pub history: History,
    pub quorum: Quorum,
}

impl Default for Policy {
    fn default() -> Self {
        Self { redact: true, llm: LlmPolicy::Any, history: History::Full, quorum: Quorum::Majority }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum MemberOp {
    Genesis { team_name: String, member: String, device: PublicDevice, policy: Policy },
    Add { member: String, device: PublicDevice, role: Role, invite_id: Option<String> },
    AddDevice { member: String, device: PublicDevice },
    RemoveDevice { device_id: String },
    Remove { member: String },
    Role { member: String, role: Role },
    Policy { policy: Policy },
    RotateKey { old_device_id: String, device: PublicDevice },
}
```

**Step 4: Run** `cargo test -p gurgeh-feed member`. It should PASS (3 tests).

**Step 5: Commit.** `jj describe -m "feat(feed): membership vocabulary — roles, policy defaults per founder decisions, quorum" && jj new`

### Task 6: Sealing — age encryption to the roster

**Files:** create `crates/gurgeh-feed/src/seal.rs` and add `pub mod seal;`.

**Step 1: Write the failing tests.**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::DeviceKeys;

    #[test]
    fn every_recipient_can_open_and_outsiders_cannot() {
        let (a, b, eve) = (DeviceKeys::generate().unwrap(), DeviceKeys::generate().unwrap(),
                           DeviceKeys::generate().unwrap());
        let rcpts = vec![a.public().recipient().unwrap(), b.public().recipient().unwrap()];
        let ct = seal(b"secret transcript", &rcpts).unwrap();
        assert_eq!(open(&ct, a.age_identity()).unwrap(), b"secret transcript");
        assert_eq!(open(&ct, b.age_identity()).unwrap(), b"secret transcript");
        assert!(matches!(open(&ct, eve.age_identity()), Err(FeedError::NotForUs)));
    }

    #[test]
    fn ciphertext_does_not_contain_plaintext() {
        let a = DeviceKeys::generate().unwrap();
        let ct = seal(b"AKIAIOSFODNN7EXAMPLE", &[a.public().recipient().unwrap()]).unwrap();
        assert!(!ct.windows(20).any(|w| w == b"AKIAIOSFODNN7EXAMPLE"));
    }

    #[test]
    fn empty_recipient_list_is_refused() {
        assert!(matches!(seal(b"x", &[]), Err(FeedError::NoRecipients)));
    }
}
```

**Step 2: Run** `cargo test -p gurgeh-feed seal`. It should FAIL to compile.

**Step 3: Implement.**

```rust
//! Mandatory end-to-end encryption (design §5.4, finding F4): every carrier
//! file is age-encrypted to the current roster. Sign first, then seal.

use std::io::Write;

use crate::error::{FeedError, Result};

/// Encrypt `plaintext` to every recipient.
///
/// # Errors
/// `NoRecipients` for an empty list; `Crypto` on age failure.
pub fn seal(plaintext: &[u8], recipients: &[age::x25519::Recipient]) -> Result<Vec<u8>> {
    if recipients.is_empty() {
        return Err(FeedError::NoRecipients);
    }
    let encryptor = age::Encryptor::with_recipients(recipients.iter().map(|r| r as &dyn age::Recipient))
        .map_err(|e| FeedError::Crypto(e.to_string()))?;
    let mut out = Vec::with_capacity(plaintext.len().saturating_add(256));
    let mut writer = encryptor.wrap_output(&mut out).map_err(|e| FeedError::Crypto(e.to_string()))?;
    writer.write_all(plaintext).map_err(|e| FeedError::Crypto(e.to_string()))?;
    writer.finish().map_err(|e| FeedError::Crypto(e.to_string()))?;
    Ok(out)
}

/// Decrypt with this device's identity.
///
/// # Errors
/// `NotForUs` when the file has no stanza for this identity (normal for
/// entries written before this device joined); `Crypto` otherwise.
pub fn open(ciphertext: &[u8], identity: &age::x25519::Identity) -> Result<Vec<u8>> {
    age::decrypt(identity, ciphertext).map_err(|e| match e {
        age::DecryptError::NoMatchingKeys => FeedError::NotForUs,
        other => FeedError::Crypto(other.to_string()),
    })
}
```

**Step 4: Run** `cargo test -p gurgeh-feed seal`. It should PASS (3 tests).

**Step 5: Commit.** `jj describe -m "feat(feed): seal/open — mandatory age encryption to the roster (F4)" && jj new`

### Task 7: Roster — genesis and deterministic fold

**Files:** create `crates/gurgeh-feed/src/roster.rs` and add `pub mod roster;`.

**Step 1: Write the failing tests.**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{next_entry, kind, SignedEntry};
    use crate::keys::DeviceKeys;
    use std::collections::BTreeMap;

    pub(crate) fn genesis(ana: &DeviceKeys) -> SignedEntry {
        let op = MemberOp::Genesis {
            team_name: "payments".into(), member: "ana".into(),
            device: ana.public(), policy: Policy::default(),
        };
        let e = next_entry(None, "", &ana.public().device_id, BTreeMap::new(),
                           kind::MEMBER, serde_json::to_value(op).unwrap()).unwrap();
        SignedEntry::sign(e, ana).unwrap()
    }

    fn add(ana: &DeviceKeys, prev: &SignedEntry, team_id: &str, dev: &DeviceKeys, role: Role) -> SignedEntry {
        let op = MemberOp::Add { member: "ben".into(), device: dev.public(), role, invite_id: Some("inv1".into()) };
        let e = next_entry(Some(prev), team_id, &ana.public().device_id, BTreeMap::new(),
                           kind::MEMBER, serde_json::to_value(op).unwrap()).unwrap();
        SignedEntry::sign(e, ana).unwrap()
    }

    #[test]
    fn genesis_defines_team_id_and_admin() {
        let ana = DeviceKeys::generate().unwrap();
        let g = genesis(&ana);
        let r = Roster::from_genesis(&g).unwrap();
        assert_eq!(r.team_id, g.entry_hash);
        assert_eq!(r.role_of_device(&ana.public().device_id), Some(Role::Admin));
        assert_eq!(r.recipients().unwrap().len(), 1);
    }

    #[test]
    fn genesis_signed_by_someone_else_is_rejected() {
        let (ana, eve) = (DeviceKeys::generate().unwrap(), DeviceKeys::generate().unwrap());
        let mut g = genesis(&ana);
        g = SignedEntry::sign(g.entry, &eve).unwrap(); // eve signs ana's genesis
        assert!(Roster::from_genesis(&g).is_err());
    }

    #[test]
    fn admin_adds_member_and_invite_is_consumed_once() {
        let (ana, ben) = (DeviceKeys::generate().unwrap(), DeviceKeys::generate().unwrap());
        let g = genesis(&ana);
        let mut r = Roster::from_genesis(&g).unwrap();
        let a1 = add(&ana, &g, &r.team_id.clone(), &ben, Role::Voting);
        r.apply(&a1).unwrap();
        assert_eq!(r.role_of_device(&ben.public().device_id), Some(Role::Voting));
        assert_eq!(r.voters(), 2);
        let a2 = add(&ana, &a1, &r.team_id.clone(), &DeviceKeys::generate().unwrap(), Role::Voting);
        assert!(matches!(r.apply(&a2), Err(FeedError::Membership(m)) if m.contains("invite")));
    }

    #[test]
    fn non_admin_cannot_add() {
        let (ana, ben, carl) = (DeviceKeys::generate().unwrap(), DeviceKeys::generate().unwrap(),
                                DeviceKeys::generate().unwrap());
        let g = genesis(&ana);
        let mut r = Roster::from_genesis(&g).unwrap();
        let tid = r.team_id.clone();
        r.apply(&add(&ana, &g, &tid, &ben, Role::Voting)).unwrap();
        let op = MemberOp::Add { member: "carl".into(), device: carl.public(), role: Role::Admin, invite_id: None };
        let e = next_entry(None, &tid, &ben.public().device_id, BTreeMap::new(), kind::MEMBER,
                           serde_json::to_value(op).unwrap()).unwrap();
        assert!(r.apply(&SignedEntry::sign(e, &ben).unwrap()).is_err());
    }
}
```

**Step 2: Run** `cargo test -p gurgeh-feed roster`. It should FAIL to compile.

**Step 3: Implement.**

```rust
//! The roster: a deterministic fold over `member` entries (design §5.6).
//! Callers feed entries in causal order (import.rs guarantees per-feed seq
//! order; Phase 3 adds cross-admin priority ordering, §5.7.4).

use std::collections::{BTreeMap, BTreeSet};

use crate::entry::{kind, SignedEntry};
use crate::error::{FeedError, Result};
use crate::keys::PublicDevice;
use crate::member::{MemberOp, Policy, Role};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemberState {
    pub role: Role,
    pub devices: BTreeMap<String, PublicDevice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roster {
    pub team_id: String,
    pub team_name: String,
    pub policy: Policy,
    members: BTreeMap<String, MemberState>,
    consumed_invites: BTreeSet<String>,
}

impl Roster {
    /// Validate and fold the genesis entry. It must be seq 0, unchained,
    /// `team_id == ""`, signed by the device it names, and op = Genesis.
    ///
    /// # Errors
    /// `Membership` or signature errors.
    pub fn from_genesis(genesis: &SignedEntry) -> Result<Self> {
        let e = &genesis.entry;
        if e.kind != kind::MEMBER || e.seq != 0 || e.prev_entry_hash.is_some() || !e.team_id.is_empty() {
            return Err(FeedError::Membership("not a genesis entry".into()));
        }
        let MemberOp::Genesis { team_name, member, device, policy } = parse_op(genesis)? else {
            return Err(FeedError::Membership("first entry must be op=genesis".into()));
        };
        genesis.verify(&device)?;
        let mut devices = BTreeMap::new();
        devices.insert(device.device_id.clone(), device);
        let mut members = BTreeMap::new();
        members.insert(member, MemberState { role: Role::Admin, devices });
        Ok(Self {
            team_id: genesis.entry_hash.clone(),
            team_name,
            policy,
            members,
            consumed_invites: BTreeSet::new(),
        })
    }

    pub fn device(&self, device_id: &str) -> Option<&PublicDevice> {
        self.members.values().find_map(|m| m.devices.get(device_id))
    }

    pub fn member_of_device(&self, device_id: &str) -> Option<&str> {
        self.members.iter().find(|(_, m)| m.devices.contains_key(device_id)).map(|(n, _)| n.as_str())
    }

    pub fn role_of_device(&self, device_id: &str) -> Option<Role> {
        self.members.values().find(|m| m.devices.contains_key(device_id)).map(|m| m.role)
    }

    pub fn admin_devices(&self) -> Vec<PublicDevice> {
        self.members.values().filter(|m| m.role == Role::Admin)
            .flat_map(|m| m.devices.values().cloned()).collect()
    }

    /// Voting members (people, not devices).
    pub fn voters(&self) -> u32 {
        u32::try_from(self.members.values().filter(|m| m.role.votes()).count()).unwrap_or(u32::MAX)
    }

    pub fn members(&self) -> impl Iterator<Item = (&String, &MemberState)> {
        self.members.iter()
    }

    /// Every current device's age recipient, sorted by device id (deterministic headers).
    ///
    /// # Errors
    /// `Key` if a stored recipient fails to parse.
    pub fn recipients(&self) -> Result<Vec<age::x25519::Recipient>> {
        let mut devs: Vec<&PublicDevice> = self.members.values().flat_map(|m| m.devices.values()).collect();
        devs.sort_by(|a, b| a.device_id.cmp(&b.device_id));
        devs.into_iter().map(PublicDevice::recipient).collect()
    }

    /// Fold one verified `member` entry. Caller has already verified the
    /// signature against the author's key from THIS roster.
    ///
    /// # Errors
    /// `Membership` if the author lacks authority or the op is invalid.
    pub fn apply(&mut self, signed: &SignedEntry) -> Result<()> {
        let author = &signed.entry.device_id;
        if signed.entry.team_id != self.team_id {
            return Err(FeedError::Membership("entry belongs to another team".into()));
        }
        if self.role_of_device(author) != Some(Role::Admin) {
            return Err(FeedError::Membership(format!("{author} is not an admin")));
        }
        match parse_op(signed)? {
            MemberOp::Add { member, device, role, invite_id } => {
                device.check_id()?;
                if self.device(&device.device_id).is_some() {
                    return Err(FeedError::Membership("device already in roster".into()));
                }
                if let Some(id) = invite_id.as_ref().filter(|id| self.consumed_invites.contains(*id)) {
                    return Err(FeedError::Membership(format!("invite {id} already used")));
                }
                self.consumed_invites.extend(invite_id);
                let state = self.members.entry(member).or_insert_with(|| MemberState { role, devices: BTreeMap::new() });
                state.devices.insert(device.device_id.clone(), device);
                Ok(())
            }
            MemberOp::Genesis { .. } => Err(FeedError::Membership("second genesis".into())),
            other => Err(FeedError::Membership(format!("op not supported until Phase 3: {other:?}"))),
        }
    }
}

fn parse_op(signed: &SignedEntry) -> Result<MemberOp> {
    serde_json::from_value(signed.entry.body.clone()).map_err(|e| FeedError::Membership(e.to_string()))
}
```

**Step 4: Run** `cargo test -p gurgeh-feed roster`. It should PASS (4 tests).

**Step 5: Commit.** `jj describe -m "feat(feed): roster — self-certifying genesis, admin-only add, single-use invites" && jj new`

### Task 8: Invites, join requests and safety codes

**Files:** create `crates/gurgeh-feed/src/invite.rs` and add `pub mod invite;`.

**Step 1: Write the failing tests.**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::DeviceKeys;
    use chrono::TimeZone;

    fn invite(admin: &DeviceKeys) -> Invite {
        Invite {
            v: 1, team_id: "sha256:t".into(), team_name: "payments".into(),
            admins: vec![admin.public()], carrier_hint: Some("syncthing".into()),
            code: "9QF2MT7CHW4PKD3R".into(), name: "ben".into(), role: Role::Voting,
            expires_at: chrono::Utc.with_ymd_and_hms(2026, 11, 7, 0, 0, 0).unwrap(),
        }
    }

    #[test]
    fn token_round_trips() {
        let a = DeviceKeys::generate().unwrap();
        let inv = invite(&a);
        let tok = inv.encode().unwrap();
        assert!(tok.starts_with("gurgeh-invite:1:"));
        assert_eq!(Invite::decode(&tok).unwrap(), inv);
        assert!(Invite::decode("gurgeh-invite:2:xyz").is_err());
    }

    #[test]
    fn join_request_proves_invite_and_is_signed() {
        let (a, b) = (DeviceKeys::generate().unwrap(), DeviceKeys::generate().unwrap());
        let inv = invite(&a);
        let req = SignedJoinRequest::create(&inv, "ben", &b).unwrap();
        req.verify().unwrap();
        assert!(req.request.proves(&inv.code).unwrap());
        assert!(!req.request.proves("WRONGCODE0000000").unwrap());
        assert_eq!(req.request.invite_id, invite_id(&inv.code));
    }

    #[test]
    fn safety_code_is_symmetric_and_formatted() {
        let (a, b) = (DeviceKeys::generate().unwrap(), DeviceKeys::generate().unwrap());
        let c1 = safety_code("sha256:t", &a.public(), &b.public());
        let c2 = safety_code("sha256:t", &b.public(), &a.public());
        assert_eq!(c1, c2);
        assert_eq!(c1.len(), 14); // "dddd dddd dddd"
        assert_ne!(c1, safety_code("sha256:other", &a.public(), &b.public()));
    }

    #[test]
    fn invite_code_shape() {
        let c = new_invite_code().unwrap();
        assert_eq!(c.len(), 16);
        assert_eq!(display_code(&c).matches('-').count(), 3);
    }
}
```

**Step 2: Run** `cargo test -p gurgeh-feed invite`. It should FAIL to compile.

**Step 3: Implement.**

```rust
//! Invite → join request → accept (design §5.6 steps 3–5, decision OQ8).
//! The invite code is single-use and decrypts nothing; it lets a join
//! request prove it came from the token holder. Impostors are stopped by
//! the out-of-band safety-code comparison.

use chrono::{DateTime, Utc};
use data_encoding::{BASE32_NOPAD, BASE64URL_NOPAD};
use ed25519_dalek::Signature;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::canonical::{canonical_json, sha256_prefixed};
use crate::error::{FeedError, Result};
use crate::keys::{DeviceKeys, PublicDevice};
use crate::member::Role;

const TOKEN_PREFIX: &str = "gurgeh-invite:1:";
const JOIN_NAMESPACE: &[u8] = b"gurgeh-join-v1\0";
const SAFETY_NAMESPACE: &[u8] = b"gurgeh-safety-v1\0";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invite {
    pub v: u32,
    pub team_id: String,
    pub team_name: String,
    pub admins: Vec<PublicDevice>,
    pub carrier_hint: Option<String>,
    pub code: String,
    pub name: String,
    pub role: Role,
    pub expires_at: DateTime<Utc>,
}

impl Invite {
    /// # Errors
    /// Serialization errors.
    pub fn encode(&self) -> Result<String> {
        Ok(format!("{TOKEN_PREFIX}{}", BASE64URL_NOPAD.encode(canonical_json(self)?.as_bytes())))
    }

    /// # Errors
    /// `Invite` for a wrong prefix/version or malformed payload.
    pub fn decode(token: &str) -> Result<Self> {
        let payload = token
            .trim()
            .strip_prefix(TOKEN_PREFIX)
            .ok_or_else(|| FeedError::Invite("not a gurgeh-invite:1 token".into()))?;
        let bytes = BASE64URL_NOPAD.decode(payload.as_bytes()).map_err(|e| FeedError::Invite(e.to_string()))?;
        serde_json::from_slice(&bytes).map_err(|e| FeedError::Invite(e.to_string()))
    }
}

/// 10 random bytes → 16 base32 chars.
///
/// # Errors
/// `Rng`.
pub fn new_invite_code() -> Result<String> {
    let mut b = [0u8; 10];
    getrandom::fill(&mut b).map_err(|e| FeedError::Rng(e.to_string()))?;
    Ok(BASE32_NOPAD.encode(&b))
}

/// `9QF2-MT7C-HW4P-KD3R` for humans.
pub fn display_code(code: &str) -> String {
    code.as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join("-")
}

/// Public handle for an invite that does not reveal the code.
pub fn invite_id(code: &str) -> String {
    let h = sha256_prefixed(code.as_bytes());
    h.get(..19).unwrap_or(&h).to_string() // "sha256:" + 12 hex
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinRequest {
    pub team_id: String,
    pub name: String,
    pub device: PublicDevice,
    pub invite_id: String,
    /// HMAC-SHA256(key = invite code, msg = JCS(device)), base64url.
    pub proof: String,
}

impl JoinRequest {
    /// # Errors
    /// Serialization errors.
    pub fn proves(&self, code: &str) -> Result<bool> {
        Ok(proof(code, &self.device)? == self.proof)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedJoinRequest {
    pub request: JoinRequest,
    pub sig: String,
}

impl SignedJoinRequest {
    /// # Errors
    /// Serialization errors.
    pub fn create(invite: &Invite, name: &str, keys: &DeviceKeys) -> Result<Self> {
        let device = keys.public();
        let request = JoinRequest {
            team_id: invite.team_id.clone(),
            name: name.to_string(),
            proof: proof(&invite.code, &device)?,
            invite_id: invite_id(&invite.code),
            device,
        };
        let msg = [JOIN_NAMESPACE, canonical_json(&request)?.as_bytes()].concat();
        Ok(Self { request, sig: BASE64URL_NOPAD.encode(&keys.sign(&msg).to_bytes()) })
    }

    /// Signed by the device it names, and that device id is self-certifying.
    ///
    /// # Errors
    /// `BadSignature` or `Key`.
    pub fn verify(&self) -> Result<()> {
        self.request.device.check_id()?;
        let msg = [JOIN_NAMESPACE, canonical_json(&self.request)?.as_bytes()].concat();
        let raw = BASE64URL_NOPAD.decode(self.sig.as_bytes()).map_err(|e| FeedError::BadSignature(e.to_string()))?;
        let sig = Signature::from_slice(&raw).map_err(|e| FeedError::BadSignature(e.to_string()))?;
        self.request.device.verifying_key()?.verify_strict(&msg, &sig)
            .map_err(|e| FeedError::BadSignature(e.to_string()))
    }
}

fn proof(code: &str, device: &PublicDevice) -> Result<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(code.as_bytes()).map_err(|e| FeedError::Invite(e.to_string()))?;
    mac.update(canonical_json(device)?.as_bytes());
    Ok(BASE64URL_NOPAD.encode(&mac.finalize().into_bytes()))
}

/// 12-digit code both people read aloud. Symmetric in (a, b); bound to team.
pub fn safety_code(team_id: &str, first: &PublicDevice, second: &PublicDevice) -> String {
    let (lo, hi) = if first.sign_pk <= second.sign_pk { (first, second) } else { (second, first) };
    let mut hasher = Sha256::new();
    hasher.update(SAFETY_NAMESPACE);
    hasher.update(team_id.as_bytes());
    hasher.update(lo.sign_pk.as_bytes());
    hasher.update(hi.sign_pk.as_bytes());
    let digest = hasher.finalize();
    let mut eight = [0u8; 8];
    for (dst, src) in eight.iter_mut().zip(digest.iter()) {
        *dst = *src;
    }
    let number = u64::from_be_bytes(eight) % 1_000_000_000_000;
    let digits = format!("{number:012}");
    format!(
        "{} {} {}",
        digits.get(0..4).unwrap_or(""),
        digits.get(4..8).unwrap_or(""),
        digits.get(8..12).unwrap_or("")
    )
}
```

**Step 4: Run** `cargo test -p gurgeh-feed invite`. It should PASS (4 tests).

**Step 5: Commit.** `jj describe -m "feat(feed): invite tokens, HMAC-proved join requests, symmetric safety codes (OQ8)" && jj new`

### Task 9: Carrier directory contract

**Files:** create `crates/gurgeh-feed/src/carrier.rs` and add `pub mod carrier;`.

**Step 1: Write the failing tests.**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_and_names() {
        let dir = tempfile::tempdir().unwrap();
        let c = Carrier::new(dir.path(), "sha256:0123456789abcdef0123");
        assert!(c.root().ends_with("0123456789abcdef"));
        assert_eq!(entry_file_name(7, "sha256:ab12cd34ef"), "000000000007-ab12cd34.age");
        assert!(c.feed_dir("ed25519:abc").ends_with("feeds/ed25519-abc"));
    }

    #[test]
    fn write_once_and_list_in_seq_order() {
        let dir = tempfile::tempdir().unwrap();
        let c = Carrier::new(dir.path(), "sha256:0123456789abcdef");
        c.write_entry("ed25519:a", 1, "sha256:bbbbbbbb", b"two").unwrap();
        c.write_entry("ed25519:a", 0, "sha256:aaaaaaaa", b"one").unwrap();
        assert!(matches!(c.write_entry("ed25519:a", 0, "sha256:aaaaaaaa", b"x"),
                         Err(FeedError::AlreadyExists(_))));
        let feeds = c.list_feeds().unwrap();
        assert_eq!(feeds.len(), 1);
        let files = &feeds.first().unwrap().1;
        assert_eq!(std::fs::read(files.first().unwrap()).unwrap(), b"one");
        assert_eq!(std::fs::read(files.get(1).unwrap()).unwrap(), b"two");
    }

    #[test]
    fn partial_files_are_ignored() {
        let dir = tempfile::tempdir().unwrap();
        let c = Carrier::new(dir.path(), "sha256:0123456789abcdef");
        let d = c.feed_dir("ed25519:a");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join(".000000000000-aaaaaaaa.age.partial"), b"junk").unwrap();
        assert!(c.list_feeds().unwrap().iter().all(|(_, f)| f.is_empty()));
    }

    #[test]
    fn blobs_are_content_addressed_by_ciphertext() {
        let dir = tempfile::tempdir().unwrap();
        let c = Carrier::new(dir.path(), "sha256:0123456789abcdef");
        let name = c.write_blob(b"ciphertext").unwrap();
        assert_eq!(c.read_blob(&name).unwrap(), b"ciphertext");
        assert_eq!(c.write_blob(b"ciphertext").unwrap(), name); // idempotent
    }
}
```

**Step 2: Run** `cargo test -p gurgeh-feed carrier`. It should FAIL to compile.

**Step 3: Implement.**

```rust
//! The carrier contract (design §5.4): any directory that eventually copies
//! immutable files between machines. Each device writes only its own feed
//! directory; nothing is ever rewritten; the protocol trusts the carrier for
//! nothing (every byte is verified on import).

use std::path::{Path, PathBuf};

use crate::canonical::sha256_prefixed;
use crate::error::{FeedError, Result};

#[derive(Debug, Clone)]
pub struct Carrier {
    root: PathBuf,
}

/// `<seq:012>-<first 8 hex of entry hash>.age`
pub fn entry_file_name(seq: u64, entry_hash: &str) -> String {
    let hex = entry_hash.strip_prefix("sha256:").unwrap_or(entry_hash);
    format!("{seq:012}-{}.age", hex.get(..8).unwrap_or(hex))
}

pub fn team_dir_name(team_id: &str) -> String {
    let hex = team_id.strip_prefix("sha256:").unwrap_or(team_id);
    hex.get(..16).unwrap_or(hex).to_string()
}

/// R3: `:` is illegal on Windows.
pub fn device_dir_name(device_id: &str) -> String {
    device_id.replace(':', "-")
}

impl Carrier {
    pub fn new(carrier_root: &Path, team_id: &str) -> Self {
        Self { root: carrier_root.join(team_dir_name(team_id)) }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn feed_dir(&self, device_id: &str) -> PathBuf {
        self.root.join("feeds").join(device_dir_name(device_id))
    }

    fn blobs_dir(&self) -> PathBuf {
        self.root.join("blobs")
    }

    pub fn bundles_dir(&self) -> PathBuf {
        self.root.join("bundles")
    }

    /// # Errors
    /// `AlreadyExists` (never rewrite) or `Io`.
    pub fn write_entry(&self, device_id: &str, seq: u64, entry_hash: &str, ciphertext: &[u8]) -> Result<PathBuf> {
        let dir = self.feed_dir(device_id);
        write_once(&dir, &entry_file_name(seq, entry_hash), ciphertext)
    }

    /// Every feed directory with its `.age` files sorted by name (= seq).
    ///
    /// # Errors
    /// `Io`.
    pub fn list_feeds(&self) -> Result<Vec<(String, Vec<PathBuf>)>> {
        let feeds = self.root.join("feeds");
        let mut out = Vec::new();
        for dir in sorted_children(&feeds)? {
            if !dir.is_dir() {
                continue;
            }
            let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
            let files = sorted_children(&dir)?.into_iter().filter(|p| is_visible_age(p)).collect();
            out.push((name, files));
        }
        Ok(out)
    }

    /// Store ciphertext under `sha256(ciphertext)`; idempotent.
    ///
    /// # Errors
    /// `Io`.
    pub fn write_blob(&self, ciphertext: &[u8]) -> Result<String> {
        let digest = sha256_prefixed(ciphertext);
        let name = format!("{}.age", digest.trim_start_matches("sha256:"));
        match write_once(&self.blobs_dir(), &name, ciphertext) {
            Ok(_) | Err(FeedError::AlreadyExists(_)) => Ok(name),
            Err(e) => Err(e),
        }
    }

    /// # Errors
    /// `Io` (including not-yet-synced).
    pub fn read_blob(&self, name: &str) -> Result<Vec<u8>> {
        let p = self.blobs_dir().join(name);
        std::fs::read(&p).map_err(|e| FeedError::io(p, e))
    }

    /// # Errors
    /// `AlreadyExists` or `Io`.
    pub fn write_bundle(&self, name: &str, ciphertext: &[u8]) -> Result<PathBuf> {
        write_once(&self.bundles_dir(), name, ciphertext)
    }

    /// # Errors
    /// `Io`.
    pub fn list_bundles(&self) -> Result<Vec<PathBuf>> {
        Ok(sorted_children(&self.bundles_dir())?.into_iter().filter(|p| is_visible_age(p)).collect())
    }
}

fn is_visible_age(p: &Path) -> bool {
    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    !name.starts_with('.') && Path::new(name).extension().is_some_and(|e| e.eq_ignore_ascii_case("age"))
}

fn sorted_children(dir: &Path) -> Result<Vec<PathBuf>> {
    let rd = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(FeedError::io(dir, e)),
    };
    let mut v = rd.filter_map(std::result::Result::ok).map(|d| d.path()).collect::<Vec<_>>();
    v.sort();
    Ok(v)
}

/// Write to `.<name>.partial` in the same directory, then rename. Refuse to
/// replace an existing file.
fn write_once(dir: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).map_err(|e| FeedError::io(dir, e))?;
    let target = dir.join(name);
    if target.exists() {
        return Err(FeedError::AlreadyExists(target));
    }
    let tmp = dir.join(format!(".{name}.partial"));
    std::fs::write(&tmp, bytes).map_err(|e| FeedError::io(&tmp, e))?;
    std::fs::rename(&tmp, &target).map_err(|e| FeedError::io(&target, e))?;
    Ok(target)
}
```

**Step 4: Run** `cargo test -p gurgeh-feed carrier`. It should PASS (4 tests).

**Step 5: Commit.** `jj describe -m "feat(feed): carrier contract — write-once files, single-writer feed dirs, partial-file safety" && jj new`

### Task 10: Verify-on-import

**Files:** create `crates/gurgeh-feed/src/import.rs` and add `pub mod import;`.

This is the heart of convergence. It takes a set of candidate `SignedEntry` values, already decrypted, from any source (feed files, welcome bundles) plus the `team_id`. It returns which entries are accepted, pending or quarantined. It's a pure function of the input set: arrival order doesn't matter (design §5.7).

**Step 1: Write the failing tests.**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{kind, next_entry, SignedEntry};
    use crate::keys::DeviceKeys;
    use crate::member::{MemberOp, Policy, Role};
    use serde_json::json;
    use std::collections::BTreeMap;

    struct World { ana: DeviceKeys, ben: DeviceKeys, g: SignedEntry, add_ben: SignedEntry, ben0: SignedEntry, ben1: SignedEntry }

    fn world() -> World {
        let (ana, ben) = (DeviceKeys::generate().unwrap(), DeviceKeys::generate().unwrap());
        let gop = MemberOp::Genesis { team_name: "t".into(), member: "ana".into(), device: ana.public(), policy: Policy::default() };
        let g = SignedEntry::sign(next_entry(None, "", &ana.public().device_id, BTreeMap::new(), kind::MEMBER, serde_json::to_value(gop).unwrap()).unwrap(), &ana).unwrap();
        let tid = g.entry_hash.clone();
        let aop = MemberOp::Add { member: "ben".into(), device: ben.public(), role: Role::Voting, invite_id: Some("i".into()) };
        let add_ben = SignedEntry::sign(next_entry(Some(&g), &tid, &ana.public().device_id, BTreeMap::new(), kind::MEMBER, serde_json::to_value(aop).unwrap()).unwrap(), &ana).unwrap();
        let ben0 = SignedEntry::sign(next_entry(None, &tid, &ben.public().device_id, BTreeMap::new(), kind::PUBLISH, json!({"p": 0})).unwrap(), &ben).unwrap();
        let ben1 = SignedEntry::sign(next_entry(Some(&ben0), &tid, &ben.public().device_id, BTreeMap::new(), kind::PUBLISH, json!({"p": 1})).unwrap(), &ben).unwrap();
        World { ana, ben, g, add_ben, ben0, ben1 }
    }

    #[test]
    fn order_independent_convergence() {
        let w = world();
        let tid = w.g.entry_hash.clone();
        let a = import(&tid, vec![w.ben1.clone(), w.ben0.clone(), w.add_ben.clone(), w.g.clone()]);
        let b = import(&tid, vec![w.g.clone(), w.add_ben.clone(), w.ben0.clone(), w.ben1.clone()]);
        assert_eq!(a.accepted.len(), 4);
        assert_eq!(a.accepted, b.accepted);
        assert!(a.pending.is_empty() && a.quarantined.is_empty());
        assert_eq!(a.roster.unwrap().role_of_device(&w.ben.public().device_id), Some(Role::Voting));
    }

    #[test]
    fn entries_from_unknown_devices_wait() {
        let w = world();
        let out = import(&w.g.entry_hash, vec![w.g.clone(), w.ben0.clone()]);
        assert_eq!(out.accepted.len(), 1);
        assert_eq!(out.pending.len(), 1);
    }

    #[test]
    fn gaps_wait_and_forgeries_are_quarantined() {
        let w = world();
        let tid = w.g.entry_hash.clone();
        let out = import(&tid, vec![w.g.clone(), w.add_ben.clone(), w.ben1.clone()]);
        assert_eq!(out.pending.len(), 1, "seq 1 without seq 0 is a gap, not an error");

        let mut forged = w.ben0.clone();
        forged.entry.body = json!({"p": "evil"});
        let out = import(&tid, vec![w.g, w.add_ben, forged]);
        assert_eq!(out.quarantined.len(), 1);
    }

    #[test]
    fn equivocation_is_quarantined_not_resolved() {
        let w = world();
        let tid = w.g.entry_hash.clone();
        let twin = SignedEntry::sign(next_entry(None, &tid, &w.ben.public().device_id, BTreeMap::new(), kind::PUBLISH, json!({"p": "twin"})).unwrap(), &w.ben).unwrap();
        let out = import(&tid, vec![w.g.clone(), w.add_ben.clone(), w.ben0.clone(), twin]);
        assert!(out.quarantined.iter().any(|(_, why)| why.contains("equivocation")));
        let _ = &w.ana;
    }
}
```

**Step 2: Run** `cargo test -p gurgeh-feed import`. It should FAIL to compile.

**Step 3: Implement.**

```rust
//! Verify-on-import (design §5.7, §5.12.3). A pure function of the set of
//! candidate entries: same set in any order ⇒ same outcome.

use std::collections::{BTreeMap, BTreeSet};

use crate::entry::{kind, SignedEntry};
use crate::roster::Roster;

#[derive(Debug, Default)]
pub struct ImportOutcome {
    /// Accepted entries keyed `(device_id, seq)`.
    pub accepted: BTreeMap<(String, u64), SignedEntry>,
    /// Waiting on membership or an earlier seq; retried next sync.
    pub pending: Vec<SignedEntry>,
    /// Failed verification; never merged. (entry, reason)
    pub quarantined: Vec<(SignedEntry, String)>,
    /// `None` until the genesis entry is among the candidates.
    pub roster: Option<Roster>,
}

/// Run to a fixpoint: each pass accepts every entry whose author is a
/// member and whose predecessor is accepted; member entries may admit new
/// authors for the next pass.
pub fn import(team_id: &str, candidates: Vec<SignedEntry>) -> ImportOutcome {
    let mut out = ImportOutcome::default();
    let mut seen = BTreeSet::new();
    let mut remaining: Vec<SignedEntry> = Vec::new();
    for c in candidates {
        // Exact duplicates (same hash) arrive via feeds and bundles alike.
        if seen.insert(c.entry_hash.clone()) {
            remaining.push(c);
        }
    }
    // Deterministic processing order regardless of input order.
    remaining.sort_by(|a, b| (&a.entry.device_id, a.entry.seq, &a.entry_hash).cmp(&(&b.entry.device_id, b.entry.seq, &b.entry_hash)));

    quarantine_equivocations(&mut remaining, &mut out);

    if let Some(pos) = remaining.iter().position(|c| c.entry_hash == team_id) {
        let genesis = remaining.remove(pos);
        match Roster::from_genesis(&genesis) {
            Ok(r) => {
                out.accepted.insert((genesis.entry.device_id.clone(), 0), genesis);
                out.roster = Some(r);
            }
            Err(e) => out.quarantined.push((genesis, format!("invalid genesis: {e}"))),
        }
    }

    while let Some(roster) = out.roster.as_mut() {
        let (waiting, progressed) = run_round(roster, &mut out.accepted, &mut out.quarantined, remaining);
        remaining = waiting;
        if !progressed {
            break;
        }
    }
    out.pending = remaining;
    out
}

type Accepted = BTreeMap<(String, u64), SignedEntry>;
type Quarantined = Vec<(SignedEntry, String)>;

/// One pass over the waiting candidates. Returns (still waiting, progressed?).
fn run_round(
    roster: &mut Roster,
    accepted: &mut Accepted,
    quarantined: &mut Quarantined,
    candidates: Vec<SignedEntry>,
) -> (Vec<SignedEntry>, bool) {
    let mut progressed = false;
    let mut waiting = Vec::new();
    for c in candidates {
        match step(roster, accepted, &c) {
            Step::Accept => match apply_membership(roster, &c) {
                Ok(()) => {
                    accepted.insert((c.entry.device_id.clone(), c.entry.seq), c);
                    progressed = true;
                }
                Err(e) => quarantined.push((c, format!("membership: {e}"))),
            },
            Step::Wait => waiting.push(c),
            Step::Reject(why) => quarantined.push((c, why)),
        }
    }
    (waiting, progressed)
}

/// Member entries change the roster; everything else is accepted as-is.
fn apply_membership(roster: &mut Roster, c: &SignedEntry) -> crate::error::Result<()> {
    if c.entry.kind == kind::MEMBER {
        roster.apply(c)
    } else {
        Ok(())
    }
}

enum Step {
    Accept,
    Wait,
    Reject(String),
}

fn step(roster: &Roster, accepted: &BTreeMap<(String, u64), SignedEntry>, c: &SignedEntry) -> Step {
    let e = &c.entry;
    if e.team_id != roster.team_id {
        return Step::Reject("entry names a different team".into());
    }
    let Some(author) = roster.device(&e.device_id) else {
        return Step::Wait; // not (yet) a member — Co-op "future script"
    };
    if let Err(err) = c.verify(author) {
        return Step::Reject(format!("verification failed: {err}"));
    }
    let expected_prev = match e.seq.checked_sub(1) {
        None => None,
        Some(prev_seq) => match accepted.get(&(e.device_id.clone(), prev_seq)) {
            Some(p) => Some(p.entry_hash.clone()),
            None => return Step::Wait, // gap: predecessor not here yet
        },
    };
    if e.prev_entry_hash != expected_prev {
        return Step::Reject("broken chain: prev_entry_hash does not match accepted predecessor".into());
    }
    Step::Accept
}

/// Two different entries at the same (device, seq) mean a cloned key or a
/// restored backup. Keep both out of the merge and raise an alert.
fn quarantine_equivocations(remaining: &mut Vec<SignedEntry>, out: &mut ImportOutcome) {
    let mut by_slot: BTreeMap<(String, u64), usize> = BTreeMap::new();
    for c in remaining.iter() {
        let n = by_slot.entry((c.entry.device_id.clone(), c.entry.seq)).or_insert(0);
        *n = n.saturating_add(1);
    }
    let (bad, good): (Vec<_>, Vec<_>) = remaining
        .drain(..)
        .partition(|c| by_slot.get(&(c.entry.device_id.clone(), c.entry.seq)).copied().unwrap_or(0) > 1);
    *remaining = good;
    for c in bad {
        out.quarantined.push((c, "equivocation: two entries share (device, seq)".into()));
    }
}
```

**Step 4: Run** `cargo test -p gurgeh-feed import`. It should PASS (4 tests).

**Step 5: Commit.** `jj describe -m "feat(feed): order-independent verify-on-import — pending for gaps/unknown authors, quarantine for forgeries and equivocation" && jj new`

### Task 11: Protocol end-to-end test (no Gurgeh, no disk beyond a temp carrier)

**Files:** create `crates/gurgeh-feed/tests/two_devices.rs`.

**Step 1: Write the test.** It walks design §5.6 steps 1–6 using only `gurgeh-feed`. It's the executable spec for the CLI tasks.

```rust
#![allow(
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::arithmetic_side_effects,
    reason = "integration-test fixture (clippy.toml test allowances do not cover tests/*.rs)"
)]

use std::collections::BTreeMap;

use gurgeh_feed::carrier::Carrier;
use gurgeh_feed::entry::{kind, next_entry, SignedEntry};
use gurgeh_feed::import::import;
use gurgeh_feed::invite::{new_invite_code, safety_code, Invite, SignedJoinRequest};
use gurgeh_feed::keys::DeviceKeys;
use gurgeh_feed::member::{MemberOp, Policy, Role};
use gurgeh_feed::roster::Roster;
use gurgeh_feed::seal::{open, seal};

fn write(c: &Carrier, keys: &DeviceKeys, s: &SignedEntry, roster: &Roster) {
    let ct = seal(serde_json::to_vec(s).unwrap().as_slice(), &roster.recipients().unwrap()).unwrap();
    c.write_entry(&keys.public().device_id, s.entry.seq, &s.entry_hash, &ct).unwrap();
}

fn read_all(c: &Carrier, me: &DeviceKeys) -> (Vec<SignedEntry>, usize) {
    let mut got = Vec::new();
    let mut not_for_us = 0;
    for (_, files) in c.list_feeds().unwrap() {
        for f in files {
            match open(&std::fs::read(f).unwrap(), me.age_identity()) {
                Ok(pt) => got.push(serde_json::from_slice(&pt).unwrap()),
                Err(gurgeh_feed::FeedError::NotForUs) => not_for_us += 1,
                Err(e) => panic!("{e}"),
            }
        }
    }
    for b in c.list_bundles().unwrap() {
        if let Ok(pt) = open(&std::fs::read(b).unwrap(), me.age_identity()) {
            if let Ok(entries) = serde_json::from_slice::<Vec<SignedEntry>>(&pt) {
                got.extend(entries);
            }
        }
    }
    (got, not_for_us)
}

#[test]
fn ana_creates_team_ben_joins_and_reads_a_publish() {
    let dir = tempfile::tempdir().unwrap();
    let (ana, ben) = (DeviceKeys::generate().unwrap(), DeviceKeys::generate().unwrap());

    // 1. init
    let gop = MemberOp::Genesis { team_name: "payments".into(), member: "ana".into(), device: ana.public(), policy: Policy::default() };
    let g = SignedEntry::sign(next_entry(None, "", &ana.public().device_id, BTreeMap::new(), kind::MEMBER, serde_json::to_value(gop).unwrap()).unwrap(), &ana).unwrap();
    let mut roster = Roster::from_genesis(&g).unwrap();
    let tid = roster.team_id.clone();
    let carrier = Carrier::new(dir.path(), &tid);
    write(&carrier, &ana, &g, &roster);

    // 3. invite
    let code = new_invite_code().unwrap();
    let inv = Invite { v: 1, team_id: tid.clone(), team_name: "payments".into(), admins: roster.admin_devices(),
        carrier_hint: None, code: code.clone(), name: "ben".into(), role: Role::Voting,
        expires_at: chrono::Utc::now() + chrono::Duration::days(7) };
    let token = inv.encode().unwrap();

    // 4. join (Ben only has the token)
    let inv_b = Invite::decode(&token).unwrap();
    let req = SignedJoinRequest::create(&inv_b, "ben", &ben).unwrap();
    let admin_rcpts: Vec<_> = inv_b.admins.iter().map(|a| a.recipient().unwrap()).collect();
    carrier.write_bundle("join-ben.age", &seal(&serde_json::to_vec(&req).unwrap(), &admin_rcpts).unwrap()).unwrap();
    let (before, nfu) = read_all(&carrier, &ben);
    assert!(before.is_empty() && nfu == 1, "Ben can read nothing before acceptance");

    // 5. accept (Ana)
    let req_a: SignedJoinRequest = serde_json::from_slice(&open(&std::fs::read(carrier.bundles_dir().join("join-ben.age")).unwrap(), ana.age_identity()).unwrap()).unwrap();
    req_a.verify().unwrap();
    assert!(req_a.request.proves(&code).unwrap());
    assert_eq!(safety_code(&tid, &ana.public(), &req_a.request.device),
               safety_code(&tid, &req_a.request.device, &ana.public()));
    let aop = MemberOp::Add { member: "ben".into(), device: req_a.request.device.clone(), role: Role::Voting, invite_id: Some(req_a.request.invite_id) };
    let add = SignedEntry::sign(next_entry(Some(&g), &tid, &ana.public().device_id, BTreeMap::new(), kind::MEMBER, serde_json::to_value(aop).unwrap()).unwrap(), &ana).unwrap();
    roster.apply(&add).unwrap();
    write(&carrier, &ana, &add, &roster);
    // welcome bundle: history re-encrypted to Ben (policy history=full)
    let welcome = serde_json::to_vec(&vec![g]).unwrap();
    carrier.write_bundle("welcome-ben.age", &seal(&welcome, &[ben.public().recipient().unwrap()]).unwrap()).unwrap();

    // Ana publishes
    let p = SignedEntry::sign(next_entry(Some(&add), &tid, &ana.public().device_id, BTreeMap::new(), kind::PUBLISH, serde_json::json!({"subject": {"kind": "prompt", "id": "p1"}})).unwrap(), &ana).unwrap();
    write(&carrier, &ana, &p, &roster);

    // 6. Ben syncs
    let (entries, _) = read_all(&carrier, &ben);
    let out = import(&tid, entries);
    assert!(out.quarantined.is_empty(), "{:?}", out.quarantined);
    assert_eq!(out.accepted.len(), 3, "genesis (via welcome) + add + publish");
    assert!(out.accepted.values().any(|e| e.entry.kind == kind::PUBLISH));
}
```

**Step 2: Run** `cargo test -p gurgeh-feed --test two_devices`. It should PASS. If it fails, the bug is in Tasks 2–10: fix it there, not in this test.

**Step 3: Run the crate gate.** `cargo fmt -p gurgeh-feed && cargo clippy -p gurgeh-feed --all-targets -- -D warnings && cargo test -p gurgeh-feed` must pass clean. The plan's code blocks are compact rather than rustfmt-formatted, so let `cargo fmt` lay them out.

**Step 4: Commit.** `jj describe -m "test(feed): two-device protocol walkthrough — init, invite, join, accept, welcome, publish, sync" && jj new`

### Task 12: Publish body and blob references

**Files:** create `crates/gurgeh-feed/src/publish.rs` and add `pub mod publish;`.

**Step 1: Write the failing test.**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::DeviceKeys;

    #[test]
    fn blob_seal_open_and_digest_check() {
        let a = DeviceKeys::generate().unwrap();
        let (cipher, r) = seal_blob(BlobKind::Transcript, br#"{"m":"hi"}"#, &[a.public().recipient().unwrap()]).unwrap();
        assert_eq!(r.size, 10);
        let pt = open_blob(&r, &cipher, a.age_identity()).unwrap();
        assert_eq!(pt, br#"{"m":"hi"}"#);
        let mut wrong = r;
        wrong.digest = "sha256:00".into();
        assert!(open_blob(&wrong, &cipher, a.age_identity()).is_err());
    }
}
```

**Step 2: Run** `cargo test -p gurgeh-feed publish`. It should FAIL.

**Step 3: Implement.**

```rust
//! `publish` entry body (design §5.5) and encrypted blobs (§5.9).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::canonical::sha256_prefixed;
use crate::error::{FeedError, Result};
use crate::seal::{open, seal};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlobKind {
    /// The materialized Gurgeh Prompt, redacted, paths made repo-relative (R7).
    Prompt,
    /// Conversation messages in the prompt window, redacted.
    Transcript,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobRef {
    pub kind: BlobKind,
    /// sha256 of the PLAINTEXT — verifies content after decryption.
    pub digest: String,
    /// Carrier file name (sha256 of the ciphertext + `.age`).
    pub file: String,
    pub size: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Subject {
    pub kind: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PublishBody {
    pub subject: Subject,
    /// R6 repo identity.
    pub repo: Option<String>,
    pub title: String,
    pub blobs: Vec<BlobRef>,
    /// v3 envelopes for the prompt's sessions in its window (verbatim, R7).
    pub events: Vec<Value>,
    pub vcs: Value,
    /// redaction policy that was applied, e.g. "egress:gitleaks-8.x-…" or "off".
    pub redaction: String,
}

/// Encrypt a blob; returns (ciphertext, ref-with-empty-file). Caller fills
/// `file` from `Carrier::write_blob`.
///
/// # Errors
/// Seal errors.
pub fn seal_blob(kind: BlobKind, plaintext: &[u8], recipients: &[age::x25519::Recipient]) -> Result<(Vec<u8>, BlobRef)> {
    let ct = seal(plaintext, recipients)?;
    let r = BlobRef {
        kind,
        digest: sha256_prefixed(plaintext),
        file: String::new(),
        size: u64::try_from(plaintext.len()).unwrap_or(u64::MAX),
    };
    Ok((ct, r))
}

/// # Errors
/// `NotForUs`, `Crypto`, or `HashMismatch` if the plaintext digest differs.
pub fn open_blob(r: &BlobRef, ciphertext: &[u8], identity: &age::x25519::Identity) -> Result<Vec<u8>> {
    let pt = open(ciphertext, identity)?;
    let computed = sha256_prefixed(&pt);
    if computed != r.digest {
        return Err(FeedError::HashMismatch { claimed: r.digest.clone(), computed });
    }
    Ok(pt)
}
```

**Step 4: Run** `cargo test -p gurgeh-feed publish`. It should PASS.

**Step 5: Commit.** `jj describe -m "feat(feed): PublishBody + digest-checked encrypted blobs" && jj new`

### Task 13: Storage layout for teams

**Files:**
- Modify: `crates/gurgeh-storage/src/layout.rs` (add the methods after the "v3 event log" section)
- Test: the existing `#[cfg(test)]` module in `layout.rs`

**Step 1: Write the failing test.**

```rust
#[test]
fn team_paths() {
    let l = StorageLayout::new("/g");
    assert_eq!(l.team_dir("0123456789abcdef"), PathBuf::from("/g/teams/0123456789abcdef"));
    assert_eq!(l.team_config_path("0123456789abcdef"), PathBuf::from("/g/teams/0123456789abcdef/team.json"));
    assert_eq!(l.team_peer_dir("0123456789abcdef", "ed25519-x"), PathBuf::from("/g/teams/0123456789abcdef/peers/ed25519-x"));
}
```

**Step 2: Run** `cargo test -p gurgeh-storage team_paths`. It should FAIL.

**Step 3: Implement.** Add `teams_dir`, `team_dir(team_dir)`, `team_config_path`, `team_invites_path`, `team_feed_dir`, `team_peer_dir(team_dir, device_dir)`, `team_blobs_dir`, `team_pending_dir` and `team_quarantine_dir`, following §A.5, in the same style as `log_dir()`. Here `team_dir` is the 16-hex-char name from `gurgeh_feed::carrier::team_dir_name`. Storage must not depend on `gurgeh-feed`, so take the string.

**Step 4: Run it.** It should PASS. **Step 5: Commit.** `feat(storage): team directory layout under ~/.gurgeh/teams`

### Task 14: Index migration v3 and a team store

**Files:**
- Modify: `crates/gurgeh-storage/src/index.rs`. Bump `SCHEMA_VERSION` to 3, append `migrate_v2_team` to `MIGRATIONS`, and add the `upsert_team_entry`, `set_team_head`, `list_team_entries(team_id, kind)` and `team_heads(team_id)` methods.
- Create: `crates/gurgeh-storage/src/team_store.rs`. File persistence for own/peer entries, blobs, pending and quarantine. It stores entries as opaque `serde_json::Value`, so storage stays independent of `gurgeh-feed`.
- Modify: `crates/gurgeh-storage/src/lib.rs`, adding `pub mod team_store;`.

**Step 1: Write the failing tests.**

```rust
// index.rs tests
#[test]
fn migration_v3_creates_team_tables_and_upserts_are_idempotent() {
    let idx = SqliteIndex::open_in_memory().unwrap();
    let v: u32 = idx.conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
    assert_eq!(v, 3);
    let body = serde_json::json!({"subject": {"kind": "prompt", "id": "p1"}});
    for _ in 0..2 {
        idx.upsert_team_entry("t", "d", 4, "sha256:e", "publish", Some("p1"), &body).unwrap();
    }
    assert_eq!(idx.list_team_entries("t", Some("publish")).unwrap().len(), 1);
    idx.set_team_head("t", "d", 4, "sha256:e").unwrap();
    assert_eq!(idx.team_heads("t").unwrap(), vec![("d".to_string(), 4, "sha256:e".to_string())]);
}

#[test]
fn a_v2_database_upgrades_in_place() {
    // Build a v2 DB by running migrations 0..2 only, then open normally.
    // Mirror the existing v1→v2 upgrade test in this module.
}
```

The second test should copy the existing upgrade test's structure. Find it with `rg -n "user_version = 1" crates/gurgeh-storage/src/index.rs`.

**Step 2: Run** `cargo test -p gurgeh-storage team`. It should FAIL.

**Step 3: Implement** the migration SQL from §A.4 and the methods, using `INSERT OR REPLACE`. `TeamStore` has these methods:

```rust
pub struct TeamStore { layout: StorageLayout, team_dir: String }
impl TeamStore {
    pub fn new(layout: StorageLayout, team_dir: impl Into<String>) -> Self;
    pub fn save_own(&self, seq: u64, entry: &serde_json::Value) -> Result<()>;      // feed/<seq:012>.json
    pub fn last_own(&self) -> Result<Option<serde_json::Value>>;                    // highest seq
    pub fn all_own(&self) -> Result<Vec<serde_json::Value>>;
    pub fn save_peer(&self, device_dir: &str, seq: u64, entry: &serde_json::Value) -> Result<()>;
    pub fn all_peers(&self) -> Result<Vec<serde_json::Value>>;
    pub fn save_blob(&self, digest: &str, bytes: &[u8]) -> Result<()>;              // blobs/<hex>
    pub fn read_blob(&self, digest: &str) -> Result<Option<Vec<u8>>>;
    pub fn quarantine(&self, name: &str, entry: &serde_json::Value, reason: &str) -> Result<()>;
    pub fn quarantine_count(&self) -> Result<usize>;
}
```

Write each file atomically with the existing tmp+rename pattern (see `session_tmp_path` usage in `store.rs`).

**Step 4: Run** `cargo test -p gurgeh-storage`. Everything should pass, including the existing tests.

**Step 5: Commit.** `feat(storage): index v3 team tables + TeamStore file persistence`

### Task 15: Keystore — OS keychain with a file fallback

**Files:**
- Create: `crates/gurgeh-cli/src/keystore.rs`
- Modify: `crates/gurgeh-cli/Cargo.toml`. Add `gurgeh-feed = { path = "../gurgeh-feed" }` and `keyring = { version = "3", features = ["apple-native", "windows-native", "sync-secret-service"] }`. Check the current major version and feature names on docs.rs first, and adjust if 4.x renamed them.
- Modify: `crates/gurgeh-cli/src/lib.rs`, adding `pub mod keystore;`

**Step 1: Write the failing tests.**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_keystore_round_trip_and_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let ks = FileKeyStore::new(dir.path().to_path_buf());
        assert!(ks.load("sha256:t").unwrap().is_none());
        let k = gurgeh_feed::keys::DeviceKeys::generate().unwrap();
        ks.save("sha256:t", &k).unwrap();
        assert_eq!(ks.load("sha256:t").unwrap().unwrap().public(), k.public());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(ks.path_for("sha256:t")).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn env_selects_file_store() {
        let dir = tempfile::tempdir().unwrap();
        let spec = format!("file:{}", dir.path().display());
        assert!(matches!(keystore_from_spec(Some(&spec)), KeyStoreKind::File(_)));
        assert!(matches!(keystore_from_spec(None), KeyStoreKind::Keychain));
    }
}
```

**Step 2: Run** `cargo test -p gurgeh keystore`. It should FAIL.

**Step 3: Implement.**

```rust
//! Device-key custody (design §5.3, decision OQ2): OS keychain by default.
//! `GURGEH_KEYSTORE=file:<dir>` selects a 0600 file store — for tests and
//! headless agent hosts that have no keychain.

use std::path::PathBuf;

use gurgeh_feed::keys::{DeviceKeys, ExportedSecrets};

const SERVICE: &str = "gurgeh-team";

pub trait KeyStore {
    fn load(&self, team_id: &str) -> Result<Option<DeviceKeys>, Box<dyn std::error::Error>>;
    fn save(&self, team_id: &str, keys: &DeviceKeys) -> Result<(), Box<dyn std::error::Error>>;
}

#[derive(Debug)]
pub enum KeyStoreKind {
    Keychain,
    File(PathBuf),
}

pub fn keystore_from_spec(spec: Option<&str>) -> KeyStoreKind {
    match spec.and_then(|s| s.strip_prefix("file:")) {
        Some(dir) => KeyStoreKind::File(PathBuf::from(dir)),
        None => KeyStoreKind::Keychain,
    }
}

pub fn open_keystore() -> Box<dyn KeyStore> {
    match keystore_from_spec(std::env::var("GURGEH_KEYSTORE").ok().as_deref()) {
        KeyStoreKind::File(dir) => Box::new(FileKeyStore::new(dir)),
        KeyStoreKind::Keychain => Box::new(KeychainKeyStore),
    }
}

#[derive(Debug)]
pub struct KeychainKeyStore;

impl KeyStore for KeychainKeyStore {
    fn load(&self, team_id: &str) -> Result<Option<DeviceKeys>, Box<dyn std::error::Error>> {
        let entry = keyring::Entry::new(SERVICE, team_id)?;
        match entry.get_password() {
            Ok(json) => Ok(Some(DeviceKeys::import_secrets(&serde_json::from_str::<ExportedSecrets>(&json)?)?)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn save(&self, team_id: &str, keys: &DeviceKeys) -> Result<(), Box<dyn std::error::Error>> {
        let json = serde_json::to_string(&keys.export_secrets())?;
        keyring::Entry::new(SERVICE, team_id)?.set_password(&json)?;
        Ok(())
    }
}

#[derive(Debug)]
pub struct FileKeyStore {
    dir: PathBuf,
}

impl FileKeyStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn path_for(&self, team_id: &str) -> PathBuf {
        self.dir.join(format!("{}.key.json", gurgeh_feed::carrier::team_dir_name(team_id)))
    }
}

impl KeyStore for FileKeyStore {
    fn load(&self, team_id: &str) -> Result<Option<DeviceKeys>, Box<dyn std::error::Error>> {
        match std::fs::read_to_string(self.path_for(team_id)) {
            Ok(json) => Ok(Some(DeviceKeys::import_secrets(&serde_json::from_str(&json)?)?)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn save(&self, team_id: &str, keys: &DeviceKeys) -> Result<(), Box<dyn std::error::Error>> {
        std::fs::create_dir_all(&self.dir)?;
        let path = self.path_for(team_id);
        let json = serde_json::to_string(&keys.export_secrets())?;
        #[cfg(unix)]
        {
            use std::io::Write;
            use std::os::unix::fs::OpenOptionsExt;
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
            f.write_all(json.as_bytes())?;
        }
        #[cfg(not(unix))]
        std::fs::write(&path, json)?;
        Ok(())
    }
}
```

**Step 4: Run** `cargo test -p gurgeh keystore`. It should PASS. The keychain impl is exercised manually in Task 22's checklist, because CI has no keychain.

**Step 5: Commit.** `feat(cli): keystore — OS keychain default, 0600 file store via GURGEH_KEYSTORE`

### Task 16: `gurgeh team init` and `gurgeh team status`

**Files:**
- Create: `crates/gurgeh-cli/src/team.rs`
- Modify: `crates/gurgeh-cli/src/main.rs`. Add `Team { #[command(subcommand)] cmd: TeamCmd }` to `Commands` and a `TeamCmd` enum, following the `Log`/`LogCmd` pattern at `main.rs:176-207`.
- Modify: `crates/gurgeh-cli/src/lib.rs`, adding `pub mod team;`

**Design for testability:** each subcommand is a function `pub fn init(ctx: &TeamCtx, …) -> Result<Report, Box<dyn Error>>`, where `TeamCtx { layout: StorageLayout, keystore: Box<dyn KeyStore> }`. `main.rs` only parses arguments and prints the report.

**Step 1: Write the failing test** in `team.rs`.

```rust
#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn ctx(home: &std::path::Path) -> TeamCtx {
        TeamCtx {
            layout: gurgeh_storage::StorageLayout::new(home.join("gurgeh")),
            keystore: Box::new(crate::keystore::FileKeyStore::new(home.join("keys"))),
        }
    }

    #[test]
    fn init_writes_genesis_to_carrier_and_config_locally() {
        let home = tempfile::tempdir().unwrap();
        let carrier = home.path().join("carrier");
        let c = ctx(home.path());
        let r = init(&c, "payments", "ana", &carrier).unwrap();
        assert!(r.team_id.starts_with("sha256:"));
        let cfg = load_config(&c, &r.team_id).unwrap();
        assert_eq!(cfg.member_name, "ana");
        let feeds = gurgeh_feed::carrier::Carrier::new(&carrier, &r.team_id).list_feeds().unwrap();
        assert_eq!(feeds.len(), 1);
        assert_eq!(feeds[0].1.len(), 1, "exactly the genesis file");
        let s = status(&c, &r.team_id).unwrap();
        assert_eq!(s.members, vec![("ana".to_string(), "admin".to_string(), 1)]);
        assert!(s.warnings.iter().any(|w| w.contains("second admin")));
    }
}
```

**Step 2: Run** `cargo test -p gurgeh team::tests::init`. It should FAIL.

**Step 3: Implement.**
- `TeamConfig` (serde) follows §A.5. `load_config` resolves `team_id` → `team_dir_name` → `team.json`. Accept a unique prefix of the team name or id, and give a clear error when the match is ambiguous.
- `init`: generate keys, build the genesis as in Task 11, compute `team_id`, save the keys to the keystore under `team_id`, write `team.json`, save the genesis to `TeamStore::save_own` and the carrier with `seal` to the roster (Ana only), and upsert the index.
- `status`: load own and peer entries, `import()` them, and report members (name, role, device count), per-device heads, the quarantine count and warnings. Warn "add a second admin (`gurgeh team role <member> admin`)" when there's exactly one admin. That's the losing-the-only-admin guard from design §5.6.
- `main.rs` output for `init` uses the design's wording:

```
created team payments   team_id sha256:7f3a…
this device  ana-mbp  ed25519:K4QX…  role admin
policy       redact=on  llm=any  history=full  quorum=majority
next         gurgeh team invite --name <person>
```

**Step 4: Run** `cargo test -p gurgeh team`. It should PASS.

**Step 5: Commit.** `feat(cli): gurgeh team init/status — genesis, keys in keystore, one-admin warning`

### Task 17: `gurgeh team invite` and `gurgeh team join`

**Files:** `crates/gurgeh-cli/src/team.rs` and `main.rs`.

**Step 1: Write the failing test.**

```rust
#[test]
fn invite_then_join_writes_a_request_ana_can_read_and_ben_cannot_read_history() {
    let home = tempfile::tempdir().unwrap();
    let carrier = home.path().join("carrier");
    let ana = tests::ctx(&home.path().join("ana"));
    let ben = tests::ctx(&home.path().join("ben"));
    let t = init(&ana, "payments", "ana", &carrier).unwrap();
    let inv = invite(&ana, &t.team_id, "ben", Role::Voting, chrono::Duration::days(7)).unwrap();
    assert!(inv.token.starts_with("gurgeh-invite:1:"));

    let j = join(&ben, &inv.token, "ben", &carrier).unwrap();
    assert_eq!(j.safety_code.len(), 14);
    let reqs = list_join_requests(&ana, &t.team_id).unwrap();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].safety_code, j.safety_code);
    assert!(reqs[0].invite_ok);
}
```

**Step 2: Run it.** It should FAIL.

**Step 3: Implement.**
- `invite`: require that this device is an admin, generate `new_invite_code`, append `{id, code, name, role, expires_at, consumed:false}` to `invites.json`, build the `Invite` with `admins = roster.admin_devices()` and `carrier_hint = Some(carrier_root display)`, and return the token plus `display_code`.
- `join`: decode the token and refuse it if `expires_at < now`. **The clock is UX only:** the admin re-checks expiry at accept time, and the roster doesn't use clocks. Generate keys, save them under `invite.team_id`, write `team.json` (no genesis yet), seal a `SignedJoinRequest` to the invite's admins, and write `bundles/join-<device_dir>.age`. Return the safety code computed from `invite.admins[0]` and self.
- `list_join_requests` (admin): open every `join-*.age` bundle this device can decrypt, `verify()` it, look up `invite_id` in `invites.json`, and set `invite_ok = proves(code) && !consumed && !expired`. Compute the safety code against this admin's device.
- CLI output: on join, print the safety code and "ask <admin> to accept." The `gurgeh team requests` command lists pending requests along with their safety codes.

**Step 4: Run it.** It should PASS. **Step 5: Commit.** `feat(cli): gurgeh team invite/join/requests — single-use codes, sealed join requests, safety codes`

### Task 18: `gurgeh team accept` and the welcome bundle

**Files:** `crates/gurgeh-cli/src/team.rs` and `main.rs`.

**Step 1: Write the failing test.**

```rust
#[test]
fn accept_adds_member_burns_invite_and_welcome_lets_ben_see_the_roster() {
    // …setup as Task 17…
    let acc = accept(&ana, &t.team_id, &j.device_id).unwrap();
    assert_eq!(acc.member, "ben");
    assert!(accept(&ana, &t.team_id, &j.device_id).is_err(), "second accept: invite consumed");
    let s = crate::share::sync(&ben, &t.team_id).unwrap();   // Task 20; stub returns roster size until then
    assert_eq!(s.members, 2);
    assert_eq!(s.quarantined, 0);
}
```

Until Task 20 lands, assert on `status(&ben, …)` after a direct `import` of carrier contents through a test helper. Then switch to `share::sync` in Task 20.

**Step 2: Run it.** It should FAIL.

**Step 3: Implement.**
- `accept`: find the request and require `invite_ok`. Build `MemberOp::Add{member: request.name, device, role: invite.role, invite_id}` as the next own entry, save it locally, seal it to the **new** roster (which now includes Ben), write it to the carrier, and mark the invite consumed.
- Welcome bundle: if `policy.history == Full`, collect every accepted entry this device holds (own and peers) and seal them as one JSON array to Ben's recipient only. Write it as `bundles/welcome-<device_dir>.age`. If `SinceJoin`, the bundle holds only the membership chain (`member` entries), which Ben needs to rebuild the roster.
- Print `added Ben (ben-x1) as voting · invite 9QF2 consumed`.

**Step 4: Run it.** It should PASS. **Step 5: Commit.** `feat(cli): gurgeh team accept — member add, invite burn, welcome bundle per history policy (OQ9)`

### Task 19: `gurgeh share publish`

**Files:**
- Create: `crates/gurgeh-cli/src/share.rs`
- Modify: `main.rs` (a `Share { cmd: ShareCmd }` subcommand) and `lib.rs`

**Step 1: Write the failing tests.**

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_redacts_by_default_and_never_writes_plaintext_to_the_carrier() {
        // Arrange: team with Ana only; a stored Prompt whose user_message and one
        // transcript message contain "AKIAIOSFODNN7EXAMPLE" (use the ITW-32 fixture).
        // Act: publish(&ana, team_id, prompt_id)
        // Assert:
        //  - one new publish entry in the carrier feed and 2 blobs
        //  - no carrier file contains the bytes "AKIA" or the user_message text
        //  - opening the transcript blob with Ana's identity yields text with "[REDACTED"
        //  - PublishBody.redaction starts with "egress:"
    }

    #[test]
    fn redact_off_policy_is_honoured_and_recorded() {
        // policy.redact = false (set directly on the genesis in the fixture)
        // → transcript blob contains the original text; body.redaction == "off"
    }

    #[test]
    fn paths_in_blobs_are_repo_relative() {
        // Prompt.project_path = "/Users/ana/src/app"; repo_root same
        // → prompt blob has project_path "." and no "/Users/ana"
    }
}
```

Write the test bodies out in full. Build the fixture Prompt with `Prompt::new(...)` (`gurgeh-schema/src/lib.rs:513`) and store it with `LocalStore::save_prompt`. Build the Session with `Session::new` and a `conversation` vector.

**Step 2: Run it.** It should FAIL.

**Step 3: Implement** `publish(ctx, team_id, prompt_id) -> PublishReport`:
1. Load the `Prompt` (`store.get_prompt`) and its sessions (`store.get_prompt_sessions`).
2. Build the transcript JSON: `conversation` messages with `timestamp ∈ [started_at, ended_at]` → `{role, timestamp, text, tool_calls}`.
3. Build the prompt JSON: `serde_json::to_value(&prompt)`, then rewrite `project_path`, `repo_root` and `repo_roots` to repo-relative (R7).
4. If `policy.redact`, run `gurgeh_reader::redaction::redact_value` (Task 0.4) on both, and set `redaction = format!("egress:{DETECTOR_VERSION}")`. Otherwise set `"off"`.
5. `seal_blob` each one to `roster.recipients()`, call `carrier.write_blob`, and fill in `BlobRef.file`. Also `team_store.save_blob(digest, plaintext)` so the author's board renders locally.
6. Events: `read_log` for each session's `.gel.jsonl` (`layout.session_log_path(project_hash, session_uuid)`), filtered by `occurred_at` window → `serde_json::to_value(envelope)`. **Check** that `Prompt.session_ids` are the same UUIDv5 `session_uuid`s the event log uses. Add a test for this. If they differ, map them through `Session.id` → `SessionRef.session_uuid`.
7. `repo = gurgeh_reader::…::repo_identity(repo_root)` (Task 0.3). `title` = the first 120 chars of the redacted user message.
8. `next_entry(last_own, team_id, me, heads_from_index, kind::PUBLISH, body)` → sign → save own → seal to the roster → `carrier.write_entry` → upsert the index.
9. Explicit publish only (OQ4). Refuse to publish the same prompt twice unless `--again` is given, and print the existing entry.

`heads_from_index` comes from `team_heads(team_id)` and is converted to `BTreeMap<String, Head>`. It costs nothing now and Phase 2 needs it.

**Step 4: Run it.** It should PASS. Then run the Task 0.4 secret-fixture suite again.

**Step 5: Commit.** `feat(cli): gurgeh share publish — redacted encrypted blobs, verbatim v3 envelopes, explicit publish`

### Task 20: `gurgeh share sync`

**Files:** `crates/gurgeh-cli/src/share.rs`

**Step 1: Write the failing tests.**

```rust
#[test]
fn sync_imports_peer_publish_decrypts_blobs_and_is_idempotent() {
    // Ana + Ben via team::{init, invite, join, accept}; Ana publishes (Task 19 fixture).
    // Ben: sync() → accepted publish 1, blobs_fetched 2, quarantined 0.
    // Ben: sync() again → accepted 0 new, nothing rewritten (mtime unchanged).
}

#[test]
fn tampered_carrier_file_goes_to_quarantine_and_is_reported() {
    // Flip one byte of Ana's publish file in the carrier → age fails or verify fails
    // → report.quarantined == 1, team_store.quarantine_count() == 1, board unaffected.
}

#[test]
fn offline_for_a_day_then_catch_up() {
    // Ben never syncs while Ana publishes 3 prompts; Ben syncs once → all 3 accepted in order.
}
```

**Step 2: Run them.** They should FAIL.

**Step 3: Implement** `sync(ctx, team_id) -> SyncReport { accepted, pending, quarantined, not_for_us, blobs_fetched, members }`:
1. Gather candidates: own entries (`TeamStore::all_own`), stored peers (`all_peers`), every carrier feed file (`open` → `NotForUs` counted) and every bundle this device can open. Bundles can hold a JSON array of entries (welcome) or a join request; skip the latter.
2. `import(team_id, candidates)`.
3. Persist newly accepted peer entries with `save_peer`. Upsert the index (`subject_id` = `body.subject.id` for publish) and set heads to the max seq per device.
4. Quarantine each failure with its reason. Never delete the carrier file, because it isn't ours.
5. For each accepted publish whose blobs aren't stored locally, `carrier.read_blob(file)` → `open_blob` → `team_store.save_blob`. If the blob hasn't synced yet, count it as pending ("light join": the board shows "transcript arriving").
6. Write `roster.json` (the materialized view) for the UI.

Add `gurgeh share sync --watch`, which polls the carrier every 5 s. It's a convenience; Syncthing does the actual transport.

**Step 4: Run them.** They should PASS. **Step 5: Commit.** `feat(cli): gurgeh share sync — verify-on-import, quarantine, light-join blob fetch, idempotent`

### Task 21: Read-only team board

**Files:**
- Modify: `crates/gurgeh-cli/src/server.rs`. Add routes `/api/team` (list teams), `/api/team/{team}/board` and `/api/team/{team}/health` next to the existing `/api/prompts` routes at `server.rs:106`.
- Modify: `crates/gurgeh-app/static/index.html`, `app.js` and `style.css` to add a **Team** tab.
- Test: follow the existing axum handler tests in `server.rs`. Find the pattern with `rg -n "tower::ServiceExt|oneshot" crates/gurgeh-cli/src/server.rs`.

**Step 1: Write the failing handler tests.**
- `GET /api/team` returns `[{team_id, team_name, members, quarantined}]`.
- `GET /api/team/{team}/board` returns publishes, newest first: `{author_member, author_device, seq, subject_id, title, repo, published_entry_hash, blobs: [{kind, available}], outcome, files_changed, unexplained_files}`. `outcome`, `files_changed` and `unexplained_files` are read from the decrypted prompt blob.
- `GET /api/team/{team}/health` returns per device `{member, device_id, head_seq, missing}` and `integrity_alerts` (equivocation count). In Phase 1, `missing` is always 0. Phase 2 computes it from heads.
- The team id in the path is resolved by the Task 16 prefix rule, and a 404 includes the clear message.

**Step 2: Run them.** They should FAIL.

**Step 3: Implement.** Handlers read only the index and `TeamStore`. They never touch the carrier or keys, which keeps `serve` key-free. UI: the Team tab lists board rows using the existing prompt-row styling and Gurgeh vocabulary ("the board", "move", "played by Ana"). Clicking a row opens the existing prompt detail view, fed from the prompt blob plus the transcript blob. Show a banner: "Shared by Ana · verified · redaction: egress". **Never** feed peer content to an agent from this view (design §5.12.1). There's no button for that in Phase 1.

**Step 4: Run** `cargo test -p gurgeh server`, then check by hand with `gurgeh serve` against the Task 22 fixture homes.

**Step 5: Commit.** `feat(app): read-only team board + feed health`

### Task 22: Binary end-to-end test and the Phase 1 demo

**Files:** create `crates/gurgeh-cli/tests/team_e2e_bin.rs`. Follow `crates/gurgeh-cli/tests/log_cli_bin.rs` for how existing bin tests spawn the `gurgeh` binary with an env-scoped `GURGEH_HOME`.

**Step 1: Write the test.** Use two homes (`ana/`, `ben/`), each with `GURGEH_HOME` and `GURGEH_KEYSTORE=file:<home>/keys`, plus one shared `carrier/`. Spawn the real binary:
1. `ana$ gurgeh team init payments --carrier <carrier> --as ana` → parse the team id
2. `ana$ gurgeh team invite --name ben --role voting` → capture the token
3. `ben$ gurgeh team join <token> --as ben` → capture the safety code
4. `ana$ gurgeh team requests` → its output contains the same safety code
5. `ana$ gurgeh team accept <ben-device>`
6. `ana$ gurgeh ingest` on the fixture JSONL (`test-data/jsonl/…`, the same fixture `log_cli_bin.rs` uses), then `gurgeh share publish --prompt <id>`
7. `ben$ gurgeh share sync` → output reports `accepted 1 publish`
8. `ben$ gurgeh team status` → 2 members, 0 quarantined
9. Assert that `grep -r` for the fixture's user message text in `carrier/` finds nothing.

**Step 2: Run** `cargo test -p gurgeh --test team_e2e_bin`. It should PASS.

**Step 3: Manual demo checklist** (record it in the PR description, not in code):
- [ ] Two real laptops with Syncthing sharing one folder; `gurgeh team init` uses the **keychain**, not the file store
- [ ] Ben's laptop is offline while Ana publishes 3 moves; Ben comes back online, syncs, and sees all 3
- [ ] Open the Syncthing folder in Finder: only `.age` files with opaque names
- [ ] `gurgeh serve` → Team tab shows Ana's moves, transcript and outcome on Ben's machine

**Step 4: Commit.** `test(cli): team sharing end-to-end across two homes and one carrier`

**Phase 1 gate:** `cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings && cargo deny check` is green, and the manual demo checklist is complete.

---

## Part D — Phases 2–4 (task level; expand each into Task-N detail when its phase starts)

These are scoped to Linear issues. Each becomes a TDD task list in the same format as Part C when it's picked up. Each bullet below is one failing test.

### Phase 2 — Decide together

**D2.1 `review` entries** (`gurgeh-feed/src/review.rs`, `gurgeh share review`, board buttons)
- A `review` body is a v3 `ApprovalBody` (`gurgeh-schema/src/event.rs:181`), with `scope_root = merkle_scope_root(event ids of the publish)`.
- Approving publishes a review entry, and the importer accepts reviews only from `voting` and `admin` devices. Reviews from observers are stored but flagged `counted: false`.
- A review whose `scope_root` ≠ the subject's current root is shown as stale ("approved 41 events ago").

**D2.2 Quorum coverage** (`gurgeh-feed/src/coverage.rs`, a pure function)
- `coverage(subject, publishes, reviews, roster) -> {approved, required, stale, state: Unreviewed|Partial|Confirmed}`
- `required = policy.quorum.required(roster.voters())`. Tests cover majority of 3 = 2, `all`, `count(n)`, and observers not counted.
- A new publish for the same prompt (later turns) changes the root and reopens coverage.

**D2.3 `promote` with author force** (OQ4 decision)
- `gurgeh share promote <prompt>` is refused below quorum with a message showing current coverage.
- `--force` works only for the subject's author. It writes `promote{forced:true, coverage:{approved, quorum}}`.
- The board renders "forced · 1/3 approved". Later reviews still attach, and a forced promote never displays as confirmed.
- The importer rejects a `promote` claiming `forced:false` without quorum (recomputed, not trusted), and a forced promote by a non-author.

**D2.4 Head vectors and receipts**
- Every entry's `heads` comes from the index (already wired in Task 19).
- `missing(device)` is computed from the max over all peers' claimed heads minus the local head. Feed health shows "missing 3 from Ben".
- "Seen by" for a move means the set of devices whose latest heads include it. It's shown on the board row.

**D2.5 Intents and overlap warnings**
- A PreToolUse hook on Edit/Write records an intent locally, and `share sync --watch` flushes batched `intent` entries every 30–60 s.
- The board's intents strip shows overlaps. The local hook **warns** (never blocks) when a path matches another member's live intent. Expired intents are ignored by `until`.

### Phase 3 — Governance

- **D3.1 Remove, role, policy and rotate-key** in the roster fold. After `remove`, the removed device's later entries go to pending, then quarantine once the remove is known. Earlier entries remain. Recipients exclude the removed device from the next entry onwards.
- **D3.2 Members manage their own devices:** `add_device`/`remove_device` signed by an existing device of the same member. `rotate_key` is signed by both the old and new key.
- **D3.3 Concurrent admin conflicts:** a deterministic order by admin priority (roster join order, Co-op `IsHigherPriority`). The overridden entry is recorded and shown.
- **D3.4 Erase:** `erase{blob_digest}` → compliant peers delete the blob. The digest stays, and the board shows "erased by author".
- **D3.5 Trunk promotion fork rule:** two `promote`s from the same base resolve to one winner by author priority, and the loser becomes a **rejected branch** linked by jj change id.
- **D3.6 Push carriers:** `share export --since` / `share import` bundles (also ITW-71), `resend` requests sent round-robin, and a git-remote carrier (`refs/gurgeh/teams/<id>/*`).

### Phase 4 — Beyond the trusted team

- **D4.1 LLM provider interface + `llm=local-only`** (design §5.10): a publisher refusal test and a receiver flag test.
- **D4.2 Metadata-only devices + on-demand blob fetch.**
- **D4.3 MLS evaluation spike** (openmls) for more than 25 devices and forward secrecy. The output is a decision doc, not code.
- **D4.4 Untrusted-peer boundary:** mandatory redaction, a quarantine-first board and fetch permissions. This revisits D4.

---

## §L — Linear mapping

| Linear | Plan tasks | Labels | Blocked by |
|---|---|---|---|
| **ITW-84** Epic: Serverless team sharing | all | Engineering, Epic | — |
| Phase 0 · ITW-67 (existing) | 0.1 | Capture & Schema | — |
| Phase 0 · ITW-66 (existing) | 0.2 | Capture & Schema | — |
| **ITW-85** Phase 0 · Repo identity + redact_value | 0.3, 0.4 | Capture & Schema, Agent-runnable | — |
| **ITW-86** Phase 1 · `gurgeh-feed` protocol crate | 1–12 | Engineering, Agent-runnable | — |
| **ITW-87** Phase 1 · Team storage + keystore | 13–15 | Engineering, Agent-runnable | ITW-86 |
| **ITW-88** Phase 1 · `gurgeh team` init/invite/join/accept | 16–18 | Engineering, Agent-runnable | ITW-87 |
| **ITW-89** Phase 1 · `gurgeh share` publish/sync | 19–20 | Engineering, Agent-runnable | ITW-88, ITW-85, ITW-66, ITW-67 |
| **ITW-90** Phase 1 · Team board + e2e + two-laptop demo | 21–22 | Engineering | ITW-89 |
| **ITW-91** Phase 2 · Decide together | D2.1–D2.5 | Engineering | ITW-90 |
| **ITW-92** Phase 3 · Governance | D3.1–D3.6 | Engineering | ITW-91 |
| **ITW-93** Phase 4 · Beyond the trusted team | D4.1–D4.4 | Engineering | ITW-92 |
| ITW-59 (re-scoped to the commercial wrapper: licensing, Stripe, pricing) | — | — | ITW-57 one-track decision |
| ITW-60 (comment added: Sigstore for public attestation only) | — | — | — |
