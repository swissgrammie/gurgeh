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
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

impl FeedError {
    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}

pub type Result<T> = std::result::Result<T, FeedError>;
