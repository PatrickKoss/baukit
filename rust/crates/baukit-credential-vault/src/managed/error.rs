use baukit_config::SecretGroupError;
use thiserror::Error;

use super::ScheduleError;
use crate::CredentialVaultError;

/// An error of a storage adapter.
pub type BoxError = Box<dyn std::error::Error + Send + Sync>;

/// Why an operation on a ring of data keys failed.
#[derive(Debug, Error)]
pub enum ManagedKeyError {
    /// The ring name is not lowercase snake case of at most 48 bytes.
    #[error("a ring name must be lowercase snake case of at most 48 bytes")]
    InvalidRingName,
    /// The current or previous root key is not 32 bytes of standard base64.
    #[error("the root key must be 32 bytes of standard base64")]
    InvalidRootKey,
    /// The current and the previous root key come from separate configuration loads.
    #[error(transparent)]
    RootKeyGroup(#[from] SecretGroupError),
    /// The rotation schedule contradicts itself.
    #[error(transparent)]
    Schedule(#[from] ScheduleError),
    /// Neither the current nor the previous root key opens this data key.
    #[error("no root key opens version {version} of ring {ring}")]
    UnopenableKey {
        /// Name of the ring.
        ring: String,
        /// Version of the data key.
        version: i32,
    },
    /// The ring does not exist or has no active key yet.
    #[error("ring {0} has no active key")]
    NoActiveKey(String),
    /// A row names a key that its ring does not hold, also after the row was read again.
    #[error("ring {ring} has no version {version}")]
    MissingKey {
        /// Name of the ring.
        ring: String,
        /// Version the row names.
        version: i32,
    },
    /// The key was deleted again in every attempt to store a row.
    #[error("the active key of ring {0} was gone in every attempt to store the row")]
    KeyGone(String),
    /// The ring used up every version number.
    #[error("ring {0} has no version number left")]
    VersionsExhausted(String),
    /// The system could not make or wrap a key.
    #[error("a data key could not be made or wrapped")]
    Cipher(#[from] CredentialVaultError),
    /// The store or an adapter of a port failed.
    #[error("the data key store failed")]
    Storage(#[source] BoxError),
}

impl From<sqlx::Error> for ManagedKeyError {
    fn from(error: sqlx::Error) -> Self {
        Self::Storage(Box::new(error))
    }
}

/// Why a write of a sealed row failed.
#[derive(Debug, Error)]
pub enum RowWriteError {
    /// The foreign key refused the row, because its data key is gone.
    #[error("the data key of the row is gone")]
    KeyGone,
    /// Any other failure.
    #[error("the sealed row was not stored")]
    Other(#[source] BoxError),
}

impl RowWriteError {
    /// Reads a database error. `constraint` is the name of the row's foreign key to
    /// `baukit_data_keys`. A violation of any other foreign key is [`RowWriteError::Other`].
    #[must_use]
    pub fn from_database(error: sqlx::Error, constraint: &str) -> Self {
        let key_gone = error.as_database_error().is_some_and(|database| {
            database.is_foreign_key_violation() && database.constraint() == Some(constraint)
        });
        if key_gone {
            Self::KeyGone
        } else {
            Self::Other(Box::new(error))
        }
    }
}
