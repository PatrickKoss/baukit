use baukit_credential_vault::managed::ManagedKeyError;

use super::SessionError;

/// SQLSTATE classes of a statement that fails the same way every time: data exception, integrity
/// constraint violation, and syntax error or access rule violation.
const PERMANENT_CLASSES: [&str; 3] = ["22", "23", "42"];
/// `duplicate_prepared_statement` is in class 42 and belongs to one connection. A connection pooler
/// between the service and PostgreSQL causes it.
const DUPLICATE_PREPARED_STATEMENT: &str = "42P05";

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
        sqlx::Error::Database(cause) => cause.code().is_none_or(|code| state_passes(&code)),
        sqlx::Error::PoolClosed
        | sqlx::Error::Encode(_)
        | sqlx::Error::Decode(_)
        | sqlx::Error::ColumnDecode { .. }
        | sqlx::Error::ColumnNotFound(_)
        | sqlx::Error::TypeNotFound { .. } => false,
        _ => true,
    }
}

fn state_passes(code: &str) -> bool {
    code == DUPLICATE_PREPARED_STATEMENT
        || !PERMANENT_CLASSES
            .iter()
            .any(|class| code.starts_with(class))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_sqlstate_that_stays_is_not_retried() {
        for (code, passes) in [
            ("08006", true),
            ("25006", true),
            ("25P03", true),
            ("40001", true),
            ("40P01", true),
            ("42P05", true),
            ("53300", true),
            ("55P03", true),
            ("57014", true),
            ("57P01", true),
            ("XX000", true),
            ("22001", false),
            ("23505", false),
            ("23514", false),
            ("42501", false),
            ("42P01", false),
        ] {
            assert_eq!(state_passes(code), passes, "{code}");
        }
    }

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
