use thiserror::Error;

/// Every way an event can fail to become a trace line.
#[derive(Debug, Error)]
pub enum TraceError {
    #[error("invalid key {0:?}: keys are printable ASCII without space, quote or backslash")]
    InvalidKey(String),
    #[error("invalid {field} {value:?}")]
    InvalidName { field: &'static str, value: String },
    #[error("{field} {value} is out of range")]
    OutOfRange { field: &'static str, value: u64 },
    #[error("trace file {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("trace sink lock poisoned by a panicking writer")]
    Poisoned,
    #[cfg(feature = "postgres")]
    #[error("trace database: {0}")]
    Database(#[from] sqlx::Error),
}
