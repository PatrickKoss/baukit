use std::{borrow::Cow, error::Error, fmt};

use sqlx::error::{DatabaseError, ErrorKind};

use super::{Carried, names_only, server_error};
use crate::savepoint::TRANSACTION_ENDED;

const LEFT_OUT: &str = "the value is left out";

/// Returns the same kind of `sqlx::Error` with texts that never repeat a value of a row.
///
/// Use it where a method with a span returns a `sqlx::Error`, because `err` on
/// `tracing::instrument` writes the display text of the error. The caller matches on the result as
/// before: the variant, the SQLSTATE, the table, the constraint and the kind stay, and
/// `try_downcast_ref::<PgDatabaseError>()` still finds the error of the driver. An error that sqlx
/// could not decode, encode or map stays reachable as the source.
///
/// ```
/// use baukit_core::error_text::sqlx_error_without_values;
///
/// let error = sqlx::Error::ColumnDecode {
///     index: "age".to_owned(),
///     source: "\"a private note\" is no number".into(),
/// };
/// assert_eq!(
///     sqlx_error_without_values(error).to_string(),
///     "error occurred while decoding column age: the value is left out"
/// );
/// ```
#[must_use]
pub fn sqlx_error_without_values(error: sqlx::Error) -> sqlx::Error {
    use sqlx::Error as E;
    match error {
        E::Database(error) => E::Database(Box::new(Rejected {
            text: server_error(error.as_ref()),
            error,
        })),
        E::ColumnDecode { index, source } => E::ColumnDecode {
            index,
            source: LeftOut::boxed(source),
        },
        E::Decode(source) => E::Decode(LeftOut::boxed(source)),
        E::Encode(source) => E::Encode(LeftOut::boxed(source)),
        E::Configuration(source) => E::Configuration(LeftOut::boxed(source)),
        E::AnyDriverError(source) if !source.is::<Carried>() => {
            E::AnyDriverError(LeftOut::boxed(source))
        }
        E::InvalidArgument(_) => E::InvalidArgument(LEFT_OUT.to_owned()),
        E::Protocol(text) if text != TRANSACTION_ENDED => E::Protocol(LEFT_OUT.to_owned()),
        error @ (E::Io(_)
        | E::Tls(_)
        | E::Protocol(_)
        | E::RowNotFound
        | E::TypeNotFound { .. }
        | E::ColumnIndexOutOfBounds { .. }
        | E::ColumnNotFound(_)
        | E::AnyDriverError(_)
        | E::PoolTimedOut
        | E::PoolClosed
        | E::WorkerCrashed
        | E::InvalidSavePointStatement
        | E::BeginFailed) => error,
        error => E::AnyDriverError(LeftOut::boxed(Box::new(error))),
    }
}

struct LeftOut(Box<dyn Error + Send + Sync>);

impl LeftOut {
    fn boxed(source: Box<dyn Error + Send + Sync>) -> Box<dyn Error + Send + Sync> {
        Box::new(Self(source))
    }
}

impl Error for LeftOut {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.0.as_ref())
    }
}

impl fmt::Display for LeftOut {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(LEFT_OUT)
    }
}

impl fmt::Debug for LeftOut {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(LEFT_OUT)
    }
}

struct Rejected {
    text: String,
    error: Box<dyn DatabaseError>,
}

impl fmt::Display for Rejected {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.text)
    }
}

impl fmt::Debug for Rejected {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.text)
    }
}

impl Error for Rejected {}

impl DatabaseError for Rejected {
    fn message(&self) -> &str {
        if names_only(self.error.as_ref()) {
            self.error.message()
        } else {
            &self.text
        }
    }

    fn code(&self) -> Option<Cow<'_, str>> {
        self.error.code()
    }

    fn as_error(&self) -> &(dyn Error + Send + Sync + 'static) {
        self.error.as_error()
    }

    fn as_error_mut(&mut self) -> &mut (dyn Error + Send + Sync + 'static) {
        self.error.as_error_mut()
    }

    fn into_error(self: Box<Self>) -> Box<dyn Error + Send + Sync + 'static> {
        self.error.into_error()
    }

    fn is_transient_in_connect_phase(&self) -> bool {
        self.error.is_transient_in_connect_phase()
    }

    fn constraint(&self) -> Option<&str> {
        self.error.constraint()
    }

    fn table(&self) -> Option<&str> {
        self.error.table()
    }

    fn kind(&self) -> ErrorKind {
        self.error.kind()
    }
}
