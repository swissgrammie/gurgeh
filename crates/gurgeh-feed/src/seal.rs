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
    let encryptor =
        age::Encryptor::with_recipients(recipients.iter().map(|r| r as &dyn age::Recipient))
            .map_err(|e| FeedError::Crypto(e.to_string()))?;
    let mut out = Vec::with_capacity(plaintext.len().saturating_add(256));
    let mut writer = encryptor
        .wrap_output(&mut out)
        .map_err(|e| FeedError::Crypto(e.to_string()))?;
    writer
        .write_all(plaintext)
        .map_err(|e| FeedError::Crypto(e.to_string()))?;
    writer
        .finish()
        .map_err(|e| FeedError::Crypto(e.to_string()))?;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::DeviceKeys;

    #[test]
    fn every_recipient_can_open_and_outsiders_cannot() {
        let (a, b, eve) = (
            DeviceKeys::generate().unwrap(),
            DeviceKeys::generate().unwrap(),
            DeviceKeys::generate().unwrap(),
        );
        let rcpts = vec![
            a.public().recipient().unwrap(),
            b.public().recipient().unwrap(),
        ];
        let ct = seal(b"secret transcript", &rcpts).unwrap();
        assert_eq!(open(&ct, a.age_identity()).unwrap(), b"secret transcript");
        assert_eq!(open(&ct, b.age_identity()).unwrap(), b"secret transcript");
        assert!(matches!(
            open(&ct, eve.age_identity()),
            Err(FeedError::NotForUs)
        ));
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
