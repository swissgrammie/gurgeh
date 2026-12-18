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

/// Entry kinds (design §5.5 table) and integration logbook kinds.
pub mod kind {
    pub const BULLETIN: &str = "bulletin";
    pub const LOGBOOK: &str = "logbook";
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
        Ok(Self {
            entry,
            entry_hash,
            sig: BASE64URL_NOPAD.encode(&sig.to_bytes()),
        })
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
            return Err(FeedError::HashMismatch {
                claimed: self.entry_hash.clone(),
                computed,
            });
        }
        let raw = BASE64URL_NOPAD
            .decode(self.sig.as_bytes())
            .map_err(|e| FeedError::BadSignature(e.to_string()))?;
        let sig =
            Signature::from_slice(&raw).map_err(|e| FeedError::BadSignature(e.to_string()))?;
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
        assert!(matches!(
            s.verify(&k.public()),
            Err(FeedError::HashMismatch { .. })
        ));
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
        let second = next_entry(
            Some(&first),
            "sha256:team",
            &k.public().device_id,
            BTreeMap::new(),
            kind::PUBLISH,
            json!({}),
        )
        .unwrap();
        assert_eq!(second.seq, 1);
        assert_eq!(
            second.prev_entry_hash.as_deref(),
            Some(first.entry_hash.as_str())
        );
    }
}
