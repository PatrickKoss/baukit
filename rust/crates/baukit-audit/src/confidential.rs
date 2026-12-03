use std::fmt;

use jiff::Timestamp;
use uuid::Uuid;

use crate::{AuditAction, AuditError, AuditEvents, Code};

/// Who read which record, and why. `actor` is an account id, or `None` for the system.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ConfidentialRead<'a> {
    pub actor: Option<&'a str>,
    pub table: &'a Code,
    pub record_id: Uuid,
    pub purpose: &'a Code,
}

/// A stored value classed `confidential-prototype`. [`Confidential::reveal`] is the only way to
/// the value, and it writes the audit entry first.
pub struct Confidential<T>(T);

impl<T: Send> Confidential<T> {
    #[must_use]
    pub const fn new(value: T) -> Self {
        Self(value)
    }

    /// Records the read, then returns the value. Call it after releasing the connection that
    /// loaded the value: `audit` commits the entry on its own, so a later rollback keeps it.
    ///
    /// # Errors
    ///
    /// The audit log's error. The value is dropped unread.
    pub async fn reveal<A: AuditEvents>(
        self,
        audit: &A,
        read: ConfidentialRead<'_>,
        at: Timestamp,
    ) -> Result<T, AuditError> {
        audit
            .record(AuditAction::ConfidentialRead(read), at)
            .await?;
        Ok(self.0)
    }
}

impl<T> fmt::Debug for Confidential<T> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("Confidential([REDACTED])")
    }
}

#[cfg(feature = "postgres")]
mod column {
    use sqlx::{
        Decode, Postgres, Type,
        error::BoxDynError,
        postgres::{PgTypeInfo, PgValueRef},
    };

    use super::Confidential;

    impl<T: Type<Postgres>> Type<Postgres> for Confidential<T> {
        fn type_info() -> PgTypeInfo {
            T::type_info()
        }

        fn compatible(ty: &PgTypeInfo) -> bool {
            T::compatible(ty)
        }
    }

    impl<'r, T: Decode<'r, Postgres>> Decode<'r, Postgres> for Confidential<T> {
        fn decode(value: PgValueRef<'r>) -> Result<Self, BoxDynError> {
            T::decode(value).map(Self)
        }
    }
}
