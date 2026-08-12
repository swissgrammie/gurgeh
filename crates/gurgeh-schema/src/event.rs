//! Event schema v3 — append-only, content-addressed provenance records.
//!
//! Implements the APPROVED design in
//! `docs/plans/2026-07-02-event-schema-v3-design.md`: two-layer envelope
//! (hashed record = identity, log metadata = locality), RFC 8785 (JCS)
//! canonical serialization, `sha256:`-prefixed content-addressed event ids,
//! hash-chain entry hashes, sorted-ids Merkle scope roots for approvals
//! (§4.3), and the redact-before-hash slot (§5).
//!
//! Invariants enforced here:
//! - Every number in a hashed record is an integer with |n| ≤ 2⁵³−1 (§3 —
//!   JCS serializes numbers per ES6 doubles; anything else must encode as a
//!   string). [`EventRecord::canonical_json`] rejects violations.
//! - Redaction happens BEFORE hashing by construction: the [`Redactor`] slot
//!   mutates the body and returns markers that are themselves part of the
//!   hashed record. The redacted form IS the canonical event (§5.1).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Schema identifier stamped on every v3 record.
pub const EVENT_SCHEMA_V3: &str = "gurgeh/event/3";

/// Fixed tag standing in for `prev_entry_hash` on the first chain entry
/// (§4.1: "genesis uses a fixed tag").
pub const GENESIS_TAG: &str = "gurgeh/event/3:genesis";

/// Errors from canonicalizing a record for hashing.
#[derive(Debug)]
pub enum EventError {
    /// A number that JCS/ES6 cannot represent exactly: a float, or an
    /// integer with |n| > 2⁵³−1. Encode those as strings (§3).
    NonCanonicalNumber { json_path: String },
    /// Serde-level serialization failure (should not happen for well-formed
    /// records; carried rather than panicking).
    Serialize(String),
}

impl std::fmt::Display for EventError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            EventError::NonCanonicalNumber { json_path } => write!(
                f,
                "non-canonical number at {json_path}: hashed records only allow \
                 integers with |n| <= 2^53-1 (encode larger/precise values as strings)"
            ),
            EventError::Serialize(msg) => write!(f, "event serialization failed: {msg}"),
        }
    }
}

impl std::error::Error for EventError {}

/// Which session a record belongs to (§2.2). On every record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRef {
    /// Claude Code's own session id (`gen_ai.conversation.id` alignment).
    pub source_session_id: String,
    /// Project path verbatim (the hook payload's `cwd` / transcript `cwd`).
    pub project_path: String,
    /// Gurgeh's `UUIDv5` store id (`session:{project}:{source_session_id}`).
    pub session_uuid: Uuid,
}

/// Observed-vs-inferred attribution (§2.1/§2.2). The schema makes the wrong
/// thing unrepresentable: a derived fact cannot exist without naming its
/// sources.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Attribution {
    /// A fact some instrument reported directly.
    Observed {
        /// "claude-code-hook", "jj", "git", "gurgeh-ui", "migration", ...
        channel: String,
    },
    /// A fact Gurgeh derived. NOT provenance-grade (§2.1 attribution rule).
    Inferred {
        /// Event ids this fact derives from.
        derived_from: Vec<String>,
        /// "transcript-parse", "regex:bash-file-ops", ...
        method: String,
    },
}

/// What was redacted before hashing (§5.2). Markers live INSIDE the hashed
/// record: empty list ≠ absent — empty asserts "policy ran, nothing matched".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactionMarker {
    /// What was elided, e.g. `$.tool_response.stdout`.
    pub json_path: String,
    /// "path-denylist:.env", "entropy:v1", ...
    pub rule_id: String,
    /// Optional digest of the removed content: lets a holder of the secret
    /// prove what was there without revealing it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_sha256: Option<String>,
    /// SQ4: policy version is marker-level only, never record-level.
    pub policy_version: String,
}

/// The immutable, hashed layer: identical sources ⇒ identical record ⇒
/// identical id (§2.2).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventRecord {
    /// Always [`EVENT_SCHEMA_V3`] for records minted by this code.
    pub schema: String,
    /// Event kind (§2.1), e.g. `tool.failed`, `message.recorded`.
    pub kind: String,
    pub session: SessionRef,
    /// When the thing happened, from the SOURCE (spool `received_at`,
    /// transcript timestamp, VCS commit time) — re-read, never re-clocked.
    pub occurred_at: DateTime<Utc>,
    pub attribution: Attribution,
    pub redactions: Vec<RedactionMarker>,
    /// Kind-specific payload: for observed events the (redacted) verbatim
    /// hook payload; for derived events the derived fact.
    pub body: Value,
}

impl EventRecord {
    /// RFC 8785 (JCS) canonical form of this record — the exact bytes the
    /// event id hashes. Rejects numbers JCS cannot represent exactly (§3).
    ///
    /// Only `body` needs the number walk: every other record field is
    /// strings, string timestamps, or number-free structs by construction —
    /// so the record serializes straight into the canonicalizer without an
    /// intermediate `Value` (this sits on the SQ5 inline-emission hot path).
    pub fn canonical_json(&self) -> Result<String, EventError> {
        validate_numbers(&self.body, "$.body")?;
        serde_json_canonicalizer::to_string(self).map_err(|e| EventError::Serialize(e.to_string()))
    }

    /// Content address: `"sha256:" + hex(SHA-256(JCS(record)))` (§3). The
    /// prefix keeps the algorithm upgradeable without a schema break.
    pub fn event_id(&self) -> Result<String, EventError> {
        Ok(sha256_hex_prefixed(self.canonical_json()?.as_bytes()))
    }
}

/// Local append bookkeeping — NOT hashed (§2.2: it describes where the
/// record landed in *this* log, not what happened).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogMeta {
    /// Per-session-log append sequence. THE ordering authority (§2.3).
    pub seq: u64,
    /// `sha256(prev_entry_hash || event_id)` — see [`chain_entry_hash`].
    pub entry_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_entry_hash: Option<String>,
    pub appended_at: DateTime<Utc>,
    /// Which gurgeh produced the append (e.g. "gurgeh 0.1.1"). Outside the
    /// hash on purpose: identity is WHAT was recorded, not who derived it.
    pub writer: String,
}

/// One `.gel.jsonl` line: the hashed record plus its local log metadata.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope {
    /// Content address of `record` (cached; always recomputable).
    pub event_id: String,
    pub record: EventRecord,
    pub log: LogMeta,
}

/// SQ1: the approval subject is typed `{kind, id}` so per-task/per-file
/// subjects become additive kinds later, never a contract break. v3 mints
/// `kind: "prompt"` only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalSubject {
    pub kind: String,
    pub id: String,
}

/// Body of a `review.approved` event (§4.3): the approval binds to CONTENT —
/// "these `scope_count` events whose Merkle root is `scope_root`" — never to
/// a container id that silently grows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalBody {
    pub subject: ApprovalSubject,
    /// Merkle root over the SORTED event ids of the subject's events at
    /// approval time — see [`merkle_scope_root`].
    pub scope_root: String,
    pub scope_count: u64,
    pub reviewer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The one seam the redaction engine plugs into (§5.2). Pure function: no
/// I/O, no clock, deterministic for a given (payload, `policy_version`) —
/// determinism is what keeps re-ingest stable under an unchanged policy.
pub trait Redactor {
    /// Redact `body` in place, returning markers for everything elided.
    /// Called BEFORE hashing, always (§5.1) — the markers become part of the
    /// hashed record.
    fn redact(&self, body: &mut Value) -> Vec<RedactionMarker>;
    fn policy_version(&self) -> &str;
}

/// Chain entry hash (§4.1): `sha256(prev_entry_hash || event_id)` over the
/// UTF-8 string forms (both `sha256:`-prefixed); the first entry uses
/// [`GENESIS_TAG`] in place of a previous hash. Editing or deleting any past
/// line breaks every subsequent entry hash.
pub fn chain_entry_hash(prev_entry_hash: Option<&str>, event_id: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(prev_entry_hash.unwrap_or(GENESIS_TAG).as_bytes());
    hasher.update(event_id.as_bytes());
    format!("sha256:{}", hex_lower(&hasher.finalize()))
}

/// Merkle root over event ids (§4.3), order-independent by construction:
/// ids are SORTED bytewise, each leaf is `sha256(id UTF-8 bytes)`, parents
/// are `sha256(left ‖ right)` over the 32-byte digests, an odd trailing node
/// is carried up unchanged, and the root is `sha256:`-hex. The empty set
/// hashes to `sha256("")` — a total function, though real approvals always
/// bind at least one event.
// level[0]: the empty set returned above, so the while loop leaves exactly
// one node — indexing the single remaining element cannot panic.
#[allow(
    clippy::indexing_slicing,
    reason = "empty set returned early; the halving loop leaves exactly one node — level[0] cannot panic"
)]
pub fn merkle_scope_root(event_ids: &[String]) -> String {
    let mut sorted: Vec<&String> = event_ids.iter().collect();
    sorted.sort();

    if sorted.is_empty() {
        return sha256_hex_prefixed(b"");
    }

    let mut level: Vec<[u8; 32]> = sorted
        .iter()
        .map(|id| Sha256::digest(id.as_bytes()).into())
        .collect();
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(2));
        let mut pairs = level.chunks_exact(2);
        // chunks_exact yields exactly 2-element slices — the Some arm
        // always fires; None ends the level.
        while let Some([left, right]) = pairs.next() {
            let mut hasher = Sha256::new();
            hasher.update(left);
            hasher.update(right);
            next.push(hasher.finalize().into());
        }
        // An odd trailing node is carried up unchanged (the remainder is 0
        // or 1 elements — never a panic).
        next.extend_from_slice(pairs.remainder());
        level = next;
    }
    format!("sha256:{}", hex_lower(&level[0]))
}

fn sha256_hex_prefixed(bytes: &[u8]) -> String {
    format!("sha256:{}", hex_lower(&Sha256::digest(bytes)))
}

// hex_lower: `bytes.len() * 2` is bounded by Vec length (memory-bounded,
// overflow impossible — the audit's own noise-class example, §1.3 #3), and
// `write!` into a String is infallible (fmt::Result can never be Err for a
// String sink), so the std `let _ =` idiom is correct here.
#[allow(
    clippy::arithmetic_side_effects,
    clippy::let_underscore_must_use,
    reason = "capacity math bounded by Vec length; write! into a String is infallible (std idiom)"
)]
fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(out, "{b:02x}");
    }
    out
}

/// Largest integer JCS/ES6 doubles represent exactly: 2⁵³ − 1.
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;

/// §3 number rule: every number in a hashed record must be an integer with
/// |n| ≤ 2⁵³−1. Floats and larger integers must encode as strings.
fn validate_numbers(value: &Value, json_path: &str) -> Result<(), EventError> {
    match value {
        Value::Number(n) => {
            let ok = match (n.as_u64(), n.as_i64()) {
                (Some(u), _) => u <= MAX_SAFE_INTEGER,
                (None, Some(i)) => i.unsigned_abs() <= MAX_SAFE_INTEGER,
                (None, None) => false, // a float — never canonical
            };
            if ok {
                Ok(())
            } else {
                Err(EventError::NonCanonicalNumber {
                    json_path: json_path.to_string(),
                })
            }
        }
        Value::Array(items) => {
            for (i, item) in items.iter().enumerate() {
                validate_numbers(item, &format!("{json_path}[{i}]"))?;
            }
            Ok(())
        }
        Value::Object(map) => {
            for (key, item) in map {
                validate_numbers(item, &format!("{json_path}.{key}"))?;
            }
            Ok(())
        }
        _ => Ok(()),
    }
}
