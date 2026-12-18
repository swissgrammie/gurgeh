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
    format!(
        "sha256:{}",
        data_encoding::HEXLOWER.encode(&Sha256::digest(bytes))
    )
}

fn validate_numbers(value: &Value, path: &str) -> Result<()> {
    match value {
        Value::Number(n) => {
            let ok = match (n.as_u64(), n.as_i64()) {
                (Some(u), _) => u <= MAX_SAFE_INTEGER,
                (None, Some(i)) => i.unsigned_abs() <= MAX_SAFE_INTEGER,
                (None, None) => false,
            };
            if ok {
                Ok(())
            } else {
                Err(FeedError::NonCanonicalNumber(path.to_string()))
            }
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn canonical_key_order_follows_rfc_8785_utf16() {
        let value = json!({"\u{fb33}": "hebrew", "\u{1f600}": "emoji"});
        assert_eq!(
            canonical_json(&value).unwrap(),
            "{\"\u{1f600}\":\"emoji\",\"\u{fb33}\":\"hebrew\"}"
        );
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
        assert_eq!(
            sha256_prefixed(b""),
            "sha256:e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }
}
