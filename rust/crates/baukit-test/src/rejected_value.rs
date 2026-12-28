use std::{borrow::Cow, error::Error, fmt};

use sqlx::error::{DatabaseError, ErrorKind};

#[cfg(feature = "observability")]
use crate::TraceCapture;

const INVALID_TEXT_REPRESENTATION: &str = "22P02";

/// Returns the error of PostgreSQL for a value that it cannot read as a `uuid`, SQLSTATE `22P02`.
///
/// The display text and the debug text repeat `value`, as those of the server do. Return the error
/// from a fake store to test that a log line or an answer does not show a value of a row.
///
/// ```
/// let error = baukit_test::rejected_value_error("a private note");
/// assert!(error.to_string().contains("a private note"));
/// ```
#[must_use]
pub fn rejected_value_error(value: &str) -> sqlx::Error {
    sqlx::Error::Database(Box::new(RejectedValue {
        message: format!("invalid input syntax for type uuid: \"{value}\""),
    }))
}

/// Asserts that one failure with [`rejected_value_error`] wrote one line at `WARN` or above.
///
/// The line has the SQLSTATE. No line of any level repeats `value`.
#[cfg(feature = "observability")]
pub fn assert_failure_logged_once(capture: &TraceCapture, value: &str) {
    let lines = capture.log_lines();
    let failures: Vec<_> = lines
        .iter()
        .filter(|line| matches!(line["level"].as_str(), Some("WARN" | "ERROR")))
        .map(ToString::to_string)
        .collect();
    assert_eq!(failures.len(), 1, "one line per failure: {failures:#?}");
    assert!(
        failures[0].contains(&format!("SQLSTATE {INVALID_TEXT_REPRESENTATION}")),
        "the line has no cause: {failures:#?}"
    );
    assert!(
        lines.iter().all(|line| !line.to_string().contains(value)),
        "a line repeats the value: {lines:#?}"
    );
}

#[derive(Debug)]
struct RejectedValue {
    message: String,
}

impl fmt::Display for RejectedValue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for RejectedValue {}

impl DatabaseError for RejectedValue {
    fn message(&self) -> &str {
        &self.message
    }

    fn code(&self) -> Option<Cow<'_, str>> {
        Some(Cow::Borrowed(INVALID_TEXT_REPRESENTATION))
    }

    fn as_error(&self) -> &(dyn Error + Send + Sync + 'static) {
        self
    }

    fn as_error_mut(&mut self) -> &mut (dyn Error + Send + Sync + 'static) {
        self
    }

    fn into_error(self: Box<Self>) -> Box<dyn Error + Send + Sync + 'static> {
        self
    }

    fn kind(&self) -> ErrorKind {
        ErrorKind::Other
    }
}
