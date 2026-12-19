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

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invite {
    pub v: u32,
    pub team_id: String,
    pub team_name: String,
    pub admins: Vec<PublicDevice>,
    pub carrier_hint: Option<String>,
    /// The inviting device's Syncthing ID, so the joiner can pair with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syncthing_device_id: Option<String>,
    pub code: String,
    pub name: String,
    pub role: Role,
    pub expires_at: DateTime<Utc>,
}

impl std::fmt::Debug for Invite {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Invite")
            .field("team_id", &self.team_id)
            .field("code", &"<redacted>")
            .finish_non_exhaustive()
    }
}

impl Invite {
    /// # Errors
    /// Serialization errors.
    pub fn encode(&self) -> Result<String> {
        Ok(format!(
            "{TOKEN_PREFIX}{}",
            BASE64URL_NOPAD.encode(canonical_json(self)?.as_bytes())
        ))
    }

    /// # Errors
    /// `Invite` for a wrong prefix/version or malformed payload.
    pub fn decode(token: &str) -> Result<Self> {
        let payload = token
            .trim()
            .strip_prefix(TOKEN_PREFIX)
            .ok_or_else(|| FeedError::Invite("not a gurgeh-invite:1 token".into()))?;
        let bytes = BASE64URL_NOPAD
            .decode(payload.as_bytes())
            .map_err(|e| FeedError::Invite(e.to_string()))?;
        let invite: Self =
            serde_json::from_slice(&bytes).map_err(|e| FeedError::Invite(e.to_string()))?;
        if invite.v != 1 {
            return Err(FeedError::Invite("unsupported invite version".into()));
        }
        Ok(invite)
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
    code.as_bytes()
        .chunks(4)
        .map(|c| String::from_utf8_lossy(c).into_owned())
        .collect::<Vec<_>>()
        .join("-")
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
    /// The joiner's Syncthing ID, so the admin can share the team folder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub syncthing_device_id: Option<String>,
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
    pub fn create(
        invite: &Invite,
        name: &str,
        keys: &DeviceKeys,
        syncthing_device_id: Option<String>,
    ) -> Result<Self> {
        let device = keys.public();
        let request = JoinRequest {
            team_id: invite.team_id.clone(),
            name: name.to_string(),
            proof: proof(&invite.code, &device)?,
            invite_id: invite_id(&invite.code),
            syncthing_device_id,
            device,
        };
        let msg = [JOIN_NAMESPACE, canonical_json(&request)?.as_bytes()].concat();
        Ok(Self {
            request,
            sig: BASE64URL_NOPAD.encode(&keys.sign(&msg).to_bytes()),
        })
    }

    /// Signed by the device it names, and that device id is self-certifying.
    ///
    /// # Errors
    /// `BadSignature` or `Key`.
    pub fn verify(&self) -> Result<()> {
        self.request.device.check_id()?;
        let msg = [JOIN_NAMESPACE, canonical_json(&self.request)?.as_bytes()].concat();
        let raw = BASE64URL_NOPAD
            .decode(self.sig.as_bytes())
            .map_err(|e| FeedError::BadSignature(e.to_string()))?;
        let sig =
            Signature::from_slice(&raw).map_err(|e| FeedError::BadSignature(e.to_string()))?;
        self.request
            .device
            .verifying_key()?
            .verify_strict(&msg, &sig)
            .map_err(|e| FeedError::BadSignature(e.to_string()))
    }
}

fn proof(code: &str, device: &PublicDevice) -> Result<String> {
    let mut mac = Hmac::<Sha256>::new_from_slice(code.as_bytes())
        .map_err(|e| FeedError::Invite(e.to_string()))?;
    mac.update(canonical_json(device)?.as_bytes());
    Ok(BASE64URL_NOPAD.encode(&mac.finalize().into_bytes()))
}

/// 12-digit code both people read aloud. Symmetric in (a, b); bound to team.
pub fn safety_code(team_id: &str, first: &PublicDevice, second: &PublicDevice) -> String {
    let (lo, hi) = if first.sign_pk <= second.sign_pk {
        (first, second)
    } else {
        (second, first)
    };
    let mut hasher = Sha256::new();
    hasher.update(SAFETY_NAMESPACE);
    for field in [
        team_id,
        &lo.sign_pk,
        &lo.age_recipient,
        &hi.sign_pk,
        &hi.age_recipient,
    ] {
        hasher.update(u64::try_from(field.len()).unwrap_or(u64::MAX).to_be_bytes());
        hasher.update(field.as_bytes());
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::DeviceKeys;
    use chrono::TimeZone;

    fn invite(admin: &DeviceKeys) -> Invite {
        Invite {
            v: 1,
            team_id: "sha256:t".into(),
            team_name: "payments".into(),
            admins: vec![admin.public()],
            carrier_hint: Some("syncthing".into()),
            syncthing_device_id: None,
            code: "9QF2MT7CHW4PKD3R".into(),
            name: "ben".into(),
            role: Role::Voting,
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
        let (a, b) = (
            DeviceKeys::generate().unwrap(),
            DeviceKeys::generate().unwrap(),
        );
        let inv = invite(&a);
        let req = SignedJoinRequest::create(&inv, "ben", &b, None).unwrap();
        req.verify().unwrap();
        assert!(req.request.proves(&inv.code).unwrap());
        assert!(!req.request.proves("WRONGCODE0000000").unwrap());
        assert_eq!(req.request.invite_id, invite_id(&inv.code));
    }

    #[test]
    fn safety_code_binds_encryption_keys_as_required_by_approved_design() {
        let first = DeviceKeys::generate().unwrap().public();
        let second = DeviceKeys::generate().unwrap().public();
        let mut substituted_first = first.clone();
        substituted_first.age_recipient = DeviceKeys::generate().unwrap().public().age_recipient;
        let mut substituted_second = second.clone();
        substituted_second.age_recipient = DeviceKeys::generate().unwrap().public().age_recipient;
        let original = safety_code("sha256:team", &first, &second);
        assert_ne!(
            original,
            safety_code("sha256:team", &substituted_first, &second)
        );
        assert_ne!(
            original,
            safety_code("sha256:team", &first, &substituted_second)
        );
    }

    #[test]
    fn safety_code_is_symmetric_and_formatted() {
        let (a, b) = (
            DeviceKeys::generate().unwrap(),
            DeviceKeys::generate().unwrap(),
        );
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
