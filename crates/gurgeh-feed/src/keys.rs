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
        f.debug_struct("DeviceKeys")
            .field("device_id", &self.public().device_id)
            .finish_non_exhaustive()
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
        Self {
            signing: SigningKey::from_bytes(&seed),
            age,
        }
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
        let arr: [u8; 32] = bytes.try_into().map_err(|v: Vec<u8>| {
            FeedError::Key(format!("sign_pk is {} bytes, want 32", v.len()))
        })?;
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
            Err(FeedError::Key(format!(
                "device_id {} does not match its key ({derived})",
                self.device_id
            )))
        }
    }
}

/// `ed25519:` + first 26 chars of lowercase base32(sha256(pubkey)) = 130 bits.
pub fn device_id(vk: &VerifyingKey) -> String {
    let b32 = BASE32_NOPAD
        .encode(&Sha256::digest(vk.as_bytes()))
        .to_ascii_lowercase();
    format!("ed25519:{}", b32.get(..26).unwrap_or(&b32))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_id_is_stable_and_prefixed() {
        let k = DeviceKeys::from_seed([1u8; 32], age::x25519::Identity::generate());
        let id = k.public().device_id;
        assert!(id.starts_with("ed25519:"));
        assert_eq!(id.len(), "ed25519:".len() + 26);
        assert_eq!(
            id,
            DeviceKeys::from_seed([1u8; 32], age::x25519::Identity::generate())
                .public()
                .device_id
        );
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
