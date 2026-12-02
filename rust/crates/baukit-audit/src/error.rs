use thiserror::Error;

type Source = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, Error)]
pub enum AuditError {
    #[error("invalid audit input: {0}")]
    InvalidInput(&'static str),
    #[error("stored audit data is unreadable: {0}")]
    Corrupt(&'static str),
    #[error("audit store failed")]
    Store(#[source] Source),
}

#[cfg(feature = "postgres")]
impl From<sqlx::Error> for AuditError {
    fn from(error: sqlx::Error) -> Self {
        Self::Store(Box::new(error))
    }
}
