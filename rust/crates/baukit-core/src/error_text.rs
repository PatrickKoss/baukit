//! Error texts for logs that never repeat a value of a database row.
//!
//! PostgreSQL puts rejected values into the message and the detail of an error, and sqlx puts a
//! value it cannot decode into its own text. A type that wraps such an error often repeats that
//! text. The functions here name the SQLSTATE, the table and the constraint instead.
//!
//! They recognize an error of sqlx only with the feature `sqlx-postgres`. Without it
//! [`error_without_values`] prints each text as it is.

#[cfg(feature = "sqlx-postgres")]
mod left_out;

#[cfg(feature = "sqlx-postgres")]
use std::fmt;
use std::{error::Error, iter::successors};

#[cfg(feature = "sqlx-postgres")]
use crate::savepoint::TRANSACTION_ENDED;

#[cfg(feature = "sqlx-postgres")]
pub use left_out::sqlx_error_without_values;

const LINK: &str = ": ";
const MASK: &str = "\0";

/// Describes an error with its sources for a log, without the values of a row.
///
/// The text has the message of `error` and of every source, joined by `": "`. A message that ends
/// with the text of its source shows that text once. A database error appears as
/// [`database_cause`] describes it, also where a wrapping error repeats it.
///
/// Every other message appears unchanged. A type that writes a value of a row into its own message
/// still shows it.
#[must_use]
pub fn error_without_values(error: &(dyn Error + 'static)) -> String {
    let database = find_database_cause(error);
    let mut text = String::new();
    for link in chain(error) {
        let Some(database) = &database else {
            append(&mut text, &link.to_string());
            continue;
        };
        if describe(link).is_some() {
            append(&mut text, &database.text);
            break;
        }
        let masked = database
            .raw_texts()
            .fold(link.to_string(), |shown, raw| shown.replace(&raw, MASK));
        append(&mut text, &masked.replace(MASK, &database.text));
    }
    text
}

/// Describes the first database error among `error` and its sources, without the values of a row.
///
/// Returns `None` when there is none, or without the feature `sqlx-postgres`. Use it where the other
/// messages can hold private text, such as the diagnostics of a product's adapter.
#[must_use]
pub fn database_cause(error: &(dyn Error + 'static)) -> Option<String> {
    find_database_cause(error).map(|cause| cause.text)
}

fn chain<'a>(error: &'a (dyn Error + 'static)) -> impl Iterator<Item = &'a (dyn Error + 'static)> {
    successors(Some(error), |link| (*link).source())
}

struct DatabaseCause<'a> {
    error: &'a (dyn Error + 'static),
    text: String,
}

impl DatabaseCause<'_> {
    fn raw_texts(&self) -> impl Iterator<Item = String> {
        chain(self.error)
            .map(ToString::to_string)
            .filter(|raw| !raw.is_empty())
    }
}

fn find_database_cause<'a>(error: &'a (dyn Error + 'static)) -> Option<DatabaseCause<'a>> {
    chain(error).find_map(|error| describe(error).map(|text| DatabaseCause { error, text }))
}

fn append(text: &mut String, message: &str) {
    if text.is_empty() {
        text.push_str(message);
    } else if !text.ends_with(message) {
        text.push_str(LINK);
        text.push_str(message);
    }
}

#[cfg(not(feature = "sqlx-postgres"))]
const fn describe(_: &(dyn Error + 'static)) -> Option<String> {
    None
}

#[cfg(feature = "sqlx-postgres")]
fn describe(error: &(dyn Error + 'static)) -> Option<String> {
    if let Some(error) = error.downcast_ref::<sqlx::Error>() {
        return Some(database_error_without_values(error));
    }
    if let Some(error) = error.downcast_ref::<Box<dyn sqlx::error::DatabaseError>>() {
        return Some(server_error(error.as_ref()));
    }
    error
        .downcast_ref::<sqlx::postgres::PgDatabaseError>()
        .map(|error| server_error(error))
}

/// SQLSTATE classes of a refused login, a missing database, and a missing right, table or column.
/// Their messages name roles and objects of the schema.
#[cfg(feature = "sqlx-postgres")]
const NAMES_ONLY: [&str; 3] = ["28", "3D", "42"];

/// Describes a database error for a log without the values of a row.
///
/// PostgreSQL repeats a rejected value in some messages, for example `invalid input syntax for type
/// uuid: "..."`, and sqlx repeats a value it cannot decode. This text has the SQLSTATE, the table
/// and the constraint instead. Only the classes 28, 3D and 42 keep their message, because `password
/// authentication failed for user "app"` and `permission denied for table jobs` name a role or a table
/// and no value.
#[cfg(feature = "sqlx-postgres")]
#[must_use]
pub fn database_error_without_values(error: &sqlx::Error) -> String {
    match error {
        sqlx::Error::Database(error) => server_error(error.as_ref()),
        sqlx::Error::Io(_)
        | sqlx::Error::Tls(_)
        | sqlx::Error::RowNotFound
        | sqlx::Error::PoolTimedOut
        | sqlx::Error::PoolClosed
        | sqlx::Error::WorkerCrashed => error.to_string(),
        sqlx::Error::Protocol(text) if text == TRANSACTION_ENDED => {
            format!("code that was lent a transaction ended it: {TRANSACTION_ENDED}")
        }
        sqlx::Error::AnyDriverError(source) if source.is::<Carried>() => source.to_string(),
        _ => "the database client rejected a query or a row".to_owned(),
    }
}

/// Puts an error into a `sqlx::Error`, for a port whose signature allows no other error.
///
/// A `sqlx::Error` comes back unchanged. Any other error becomes the source, so
/// [`error_without_values`] and [`database_error_without_values`] still name the cause.
/// `sqlx::Error::Protocol(error.to_string())` would keep only the outer message, and a log then says
/// just that the client rejected a query or a row.
///
/// ```
/// use baukit_core::error_text::{database_error_without_values, into_sqlx_error};
///
/// let error = into_sqlx_error(std::io::Error::other("the feed is closed"));
/// assert_eq!(database_error_without_values(&error), "the feed is closed");
/// ```
#[cfg(feature = "sqlx-postgres")]
#[must_use]
pub fn into_sqlx_error(error: impl Into<Box<dyn Error + Send + Sync>>) -> sqlx::Error {
    match error.into().downcast::<sqlx::Error>() {
        Ok(error) => *error,
        Err(error) => sqlx::Error::AnyDriverError(Box::new(Carried(error))),
    }
}

/// Marks an error that [`into_sqlx_error`] wrapped. An error that sqlx wraps itself can repeat a
/// value of a row.
#[cfg(feature = "sqlx-postgres")]
struct Carried(Box<dyn Error + Send + Sync>);

#[cfg(feature = "sqlx-postgres")]
impl Error for Carried {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(self.0.as_ref())
    }
}

#[cfg(feature = "sqlx-postgres")]
impl fmt::Display for Carried {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&error_without_values(self.0.as_ref()))
    }
}

#[cfg(feature = "sqlx-postgres")]
impl fmt::Debug for Carried {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&error_without_values(self.0.as_ref()), formatter)
    }
}

#[cfg(feature = "sqlx-postgres")]
fn names_only(error: &dyn sqlx::error::DatabaseError) -> bool {
    error
        .code()
        .is_some_and(|code| NAMES_ONLY.iter().any(|class| code.starts_with(class)))
}

#[cfg(feature = "sqlx-postgres")]
fn server_error(error: &dyn sqlx::error::DatabaseError) -> String {
    let code = error.code().unwrap_or_default();
    if names_only(error) {
        return format!("SQLSTATE {code}: {}", error.message());
    }
    let table = error.table().map(|table| format!(", table {table}"));
    let constraint = error
        .constraint()
        .map(|constraint| format!(", constraint {constraint}"));
    format!(
        "SQLSTATE {code}{}{}",
        table.unwrap_or_default(),
        constraint.unwrap_or_default()
    )
}
