use thiserror::Error;

/// Errors that can occur in the chronicle-reader crate.
#[derive(Debug, Error)]
pub enum ReaderError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("JSON parse error at line {line}: {source}")]
    JsonParse {
        line: usize,
        source: serde_json::Error,
    },

    #[error("Missing required field '{field}' in record at line {line}")]
    MissingField { line: usize, field: String },

    #[error("Invalid session ID: {0}")]
    InvalidSessionId(String),

    #[error("jj command failed: {0}")]
    JjCommandFailed(String),

    #[error("jj not available: {0}")]
    JjNotAvailable(String),

    #[error("jj output parse error: {0}")]
    JjParseError(String),

    #[error("File not found: {0}")]
    FileNotFound(String),

    #[error("Index file parse error: {0}")]
    IndexParseError(String),
}

pub type Result<T> = std::result::Result<T, ReaderError>;
