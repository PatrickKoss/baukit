use baukit_credential_vault::managed::ManagedKeyError;

use super::SessionError;

/// SQLSTATE classes of a statement that fails the same way every time: data exception, integrity
/// constraint violation, and syntax error or access rule violation.
const PERMANENT_CLASSES: [&str; 3] = ["22", "23", "42"];

/// Whether another attempt can store the rotation that failed with `error`. An error that nobody
/// knows counts as one that passes, because giving up ends the user's session.
pub(super) fn may_store_later(error: &SessionError) -> bool {
    match error {
        SessionError::StoreTimedOut => true,
        SessionError::Store(cause) => passes(cause),
        SessionError::Reservation(cause) | SessionError::Keys(ManagedKeyError::Storage(cause)) => {
            cause.downcast_ref().is_none_or(passes)
        }
        SessionError::Keys(ManagedKeyError::Cipher(_) | ManagedKeyError::VersionsExhausted(_)) => {
            false
        }
        SessionError::Keys(_) => true,
        _ => false,
    }
}

fn passes(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Database(cause) => !cause.code().is_some_and(|code| {
            PERMANENT_CLASSES
                .iter()
                .any(|class| code.starts_with(class))
        }),
        sqlx::Error::PoolClosed
        | sqlx::Error::Encode(_)
        | sqlx::Error::Decode(_)
        | sqlx::Error::ColumnDecode { .. }
        | sqlx::Error::ColumnNotFound(_)
        | sqlx::Error::TypeNotFound { .. } => false,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_errors_that_can_pass_are_retried() {
        let stored = |error: sqlx::Error| SessionError::Store(error);
        for (error, later) in [
            (SessionError::StoreTimedOut, true),
            (stored(sqlx::Error::PoolTimedOut), true),
            (stored(sqlx::Error::WorkerCrashed), true),
            (stored(sqlx::Error::PoolClosed), false),
            (stored(sqlx::Error::ColumnNotFound("ring".into())), false),
            (
                SessionError::Reservation(Box::new(sqlx::Error::PoolTimedOut)),
                true,
            ),
            (
                SessionError::Keys(ManagedKeyError::Storage(Box::new(sqlx::Error::PoolClosed))),
                false,
            ),
            (
                SessionError::Keys(ManagedKeyError::NoActiveKey("sessions".into())),
                true,
            ),
            (SessionError::SessionExpired, false),
        ] {
            assert_eq!(may_store_later(&error), later, "{error:?}");
        }
    }
}
