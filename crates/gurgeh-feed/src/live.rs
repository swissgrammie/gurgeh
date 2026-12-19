//! Live messages: short-lived presence, pointers and pings sent straight
//! between members. They are signed in their own domain over their own type,
//! so a captured live message can never verify as a feed entry, and a feed
//! entry can never pass as a live message. Nothing here is stored.

use data_encoding::BASE64URL_NOPAD;
use ed25519_dalek::Signature;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::canonical::{canonical_json, sha256_prefixed};
use crate::error::{FeedError, Result};
use crate::keys::{DeviceKeys, PublicDevice};

pub const LIVE_SCHEMA: &str = "gurgeh/live/1";
const SIG_NAMESPACE: &[u8] = b"gurgeh-live-v1\0";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LivePayload {
    pub schema: String,
    pub team_id: String,
    pub device_id: String,
    /// Sender's clock, milliseconds; receivers drop stale messages.
    pub at: i64,
    pub body: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LiveMessage {
    pub payload: LivePayload,
    /// Ed25519 signature, base64url, no padding.
    pub sig: String,
}

fn signing_bytes(payload: &LivePayload) -> Result<Vec<u8>> {
    Ok([SIG_NAMESPACE, canonical_json(payload)?.as_bytes()].concat())
}

impl LiveMessage {
    /// # Errors
    /// Canonicalization errors (non-integer numbers in `body`).
    pub fn sign(team_id: &str, at: i64, body: Value, keys: &DeviceKeys) -> Result<Self> {
        let payload = LivePayload {
            schema: LIVE_SCHEMA.to_owned(),
            team_id: team_id.to_owned(),
            device_id: keys.public().device_id,
            at,
            body,
        };
        let sig = BASE64URL_NOPAD.encode(&keys.sign(&signing_bytes(&payload)?).to_bytes());
        Ok(Self { payload, sig })
    }

    /// Identity for repeat detection.
    ///
    /// # Errors
    /// Canonicalization errors.
    pub fn id(&self) -> Result<String> {
        Ok(sha256_prefixed(&signing_bytes(&self.payload)?))
    }

    /// # Errors
    /// `BadSignature`, `Key`, or a wrong schema.
    pub fn verify(&self, author: &PublicDevice) -> Result<()> {
        author.check_id()?;
        if self.payload.schema != LIVE_SCHEMA || self.payload.device_id != author.device_id {
            return Err(FeedError::BadSignature(
                "not a live message from that device".into(),
            ));
        }
        let raw = BASE64URL_NOPAD
            .decode(self.sig.as_bytes())
            .map_err(|e| FeedError::BadSignature(e.to_string()))?;
        let sig =
            Signature::from_slice(&raw).map_err(|e| FeedError::BadSignature(e.to_string()))?;
        author
            .verifying_key()?
            .verify_strict(&signing_bytes(&self.payload)?, &sig)
            .map_err(|e| FeedError::BadSignature(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::SignedEntry;
    use serde_json::json;

    #[test]
    fn a_live_message_verifies_for_its_sender_only() {
        let (a, b) = (
            DeviceKeys::generate().unwrap(),
            DeviceKeys::generate().unwrap(),
        );
        let m = LiveMessage::sign("sha256:t", 5, json!({"t": "ping"}), &a).unwrap();
        m.verify(&a.public()).unwrap();
        assert!(m.verify(&b.public()).is_err());
    }

    #[test]
    fn a_live_message_is_not_a_feed_entry() {
        let a = DeviceKeys::generate().unwrap();
        let m = LiveMessage::sign("sha256:t", 5, json!({"t": "ping"}), &a).unwrap();
        let bytes = serde_json::to_vec(&m).unwrap();
        assert!(serde_json::from_slice::<SignedEntry>(&bytes).is_err());
    }

    #[test]
    fn a_tampered_body_fails() {
        let a = DeviceKeys::generate().unwrap();
        let mut m = LiveMessage::sign("sha256:t", 5, json!({"t": "ping"}), &a).unwrap();
        m.payload.body = json!({"t": "pointer"});
        assert!(m.verify(&a.public()).is_err());
    }
}
