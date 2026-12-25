use baukit_core::pagination::PaginationError;
use thiserror::Error;

type Source = Box<dyn std::error::Error + Send + Sync>;

#[derive(Debug, Error)]
pub enum ActivityError {
    #[error("invalid activity input: {0}")]
    InvalidInput(&'static str),
    /// The page size is out of range, or the cursor belongs to another owner or other filters.
    #[error(transparent)]
    Page(#[from] PaginationError),
    #[error("stored activity is unreadable: {0}")]
    Corrupt(&'static str),
    #[error("activity store failed")]
    Store(#[source] Source),
}

#[cfg(feature = "postgres")]
impl From<sqlx::Error> for ActivityError {
    fn from(error: sqlx::Error) -> Self {
        Self::Store(Box::new(error))
    }
}
