use std::path::PathBuf;
use thiserror::Error;
use uuid::Uuid;

/// Errors from gurgeh-storage operations.
#[derive(Debug, Error)]
pub enum StorageError {
    #[error("IO error at {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("JSON serialization error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("Session not found: {0}")]
    SessionNotFound(Uuid),

    #[error("Run not found: {0}")]
    RunNotFound(Uuid),

    #[error("Prompt not found: {0}")]
    PromptNotFound(Uuid),

    #[error("Storage directory could not be created: {path}")]
    DirectoryCreation {
        path: PathBuf,
        source: std::io::Error,
    },

    #[error("Atomic rename failed from {from} to {to}: {source}")]
    AtomicRename {
        from: PathBuf,
        to: PathBuf,
        source: std::io::Error,
    },

    #[error(
        "index.db schema is v{found}; this gurgeh supports up to v{supported} — \
         upgrade gurgeh (a newer schema is never downgraded and never guessed at)"
    )]
    SchemaTooNew { found: u32, supported: u32 },

    #[error("event refused before hashing: {0}")]
    EventCanonicalization(String),
}

impl StorageError {
    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.into(),
            source,
        }
    }
}

pub type Result<T> = std::result::Result<T, StorageError>;
