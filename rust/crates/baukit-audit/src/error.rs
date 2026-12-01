use thiserror::Error;

#[derive(Debug, Error)]
pub enum AuditError {
    #[error("invalid audit input: {0}")]
    InvalidInput(&'static str),
    #[error("stored audit data is unreadable: {0}")]
    Corrupt(&'static str),
    #[error("audit store failed")]
    Store(#[from] sqlx::Error),
}
