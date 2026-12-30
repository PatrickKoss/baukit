//! Error vocabulary shared by the store and runner.

use std::{error::Error, iter::successors, time::Duration};

use baukit_core::error_text::error_without_values;
use serde_json::error::Category;

use crate::failure_log::error_code;

pub use baukit_core::error_text::database_error_without_values;

/// A durable job store error.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    /// Caller-provided data violates the store contract.
    ///
    /// The worker logs the text. A [`crate::JobStore`] names the field in it and never its value.
    #[error("invalid job store input: {0}")]
    InvalidInput(String),
    /// PostgreSQL could not execute an operation.
    ///
    /// The display text describes the cause as [`database_error_without_values`] does. The debug text
    /// and the source hold the message of PostgreSQL, which can repeat a value of a row.
    #[error("PostgreSQL job store operation failed: {}", database_error_without_values(.0))]
    Database(#[source] sqlx::Error),
    /// An owned store operation panicked or was aborted by the runtime.
    #[error("job store task {}", baukit_runtime::join_failure(.0))]
    Task(#[source] tokio::task::JoinError),
    /// Stored data does not satisfy Baukit's model.
    ///
    /// The worker logs the text. It can hold a status or a count, never a payload or a key.
    #[error("invalid job outbox data: {0}")]
    InvalidData(String),
    /// A runner loop store call did not finish within
    /// [`crate::WorkerConfig::store_call_timeout`].
    #[error("job store call timed out after {0:?}")]
    Timeout(Duration),
}

impl StoreError {
    pub(crate) fn database(error: sqlx::Error) -> Self {
        Self::Database(error)
    }

    /// Describes the error for a log without the values of a row, as [`database_error_without_values`]
    /// does.
    #[must_use]
    pub fn without_values(&self) -> String {
        match self {
            Self::Database(error) => database_error_without_values(error),
            Self::InvalidInput(_) => "invalid job store input".to_owned(),
            Self::Task(_) => "job store task failed".to_owned(),
            Self::InvalidData(_) => "invalid job outbox data".to_owned(),
            Self::Timeout(_) => self.to_string(),
        }
    }

    /// Whether the store failed because PostgreSQL serves nobody, see [`is_database_outage`].
    #[must_use]
    pub fn is_database_outage(&self) -> bool {
        matches!(self, Self::Database(error) if is_database_outage(error))
    }
}

/// SQLSTATE classes of a server that refuses every statement: connection exceptions, insufficient
/// resources and operator intervention.
const OUTAGE_CLASSES: [&str; 3] = ["08", "53", "57"];
/// `read_only_sql_transaction`, the answer of a former primary after a failover.
const READ_ONLY: &str = "25006";
/// `query_canceled`, the answer to a statement over its `statement_timeout`.
const QUERY_CANCELED: &str = "57014";

/// Whether PostgreSQL or the pool cannot serve any request right now, so a later try can succeed.
///
/// A route answers such a failure with 503 and `Retry-After`. A statement that PostgreSQL refuses
/// for its own content, or cancels at the statement timeout, is no outage. An error from
/// [`into_sqlx_error`](baukit_core::error_text::into_sqlx_error) counts as its database error.
#[must_use]
pub fn is_database_outage(error: &sqlx::Error) -> bool {
    match error {
        sqlx::Error::Io(_)
        | sqlx::Error::Tls(_)
        | sqlx::Error::PoolTimedOut
        | sqlx::Error::PoolClosed
        | sqlx::Error::WorkerCrashed => true,
        sqlx::Error::Database(error) => error.code().is_some_and(|code| {
            code == READ_ONLY
                || (code != QUERY_CANCELED
                    && OUTAGE_CLASSES.iter().any(|class| code.starts_with(class)))
        }),
        sqlx::Error::AnyDriverError(source) => std::iter::successors(
            Some(source.as_ref() as &(dyn std::error::Error + 'static)),
            |link| (*link).source(),
        )
        .find_map(|link| link.downcast_ref())
        .is_some_and(is_database_outage),
        _ => false,
    }
}

/// An error returned by product job handling.
///
/// Its message goes to `last_error`. Use a code such as `provider_unavailable`: the runner logs a
/// message in lower-case snake case of at most 48 characters as `error_code`, and `unclassified` for
/// every other text, which can hold personal data.
#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct JobError {
    message: String,
    kind: JobErrorKind,
    stops_worker: bool,
}

#[derive(Clone, Copy, Debug)]
enum JobErrorKind {
    Retryable { retry_after: Option<Duration> },
    Permanent,
    Deferred { delay: Duration },
}

impl JobError {
    /// Creates an error which may be retried while attempts remain.
    pub fn retryable(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: JobErrorKind::Retryable { retry_after: None },
            stops_worker: false,
        }
    }

    /// Creates a retryable error with a provider-directed delay.
    pub fn retryable_after(message: impl Into<String>, retry_after: Duration) -> Self {
        Self {
            message: message.into(),
            kind: JobErrorKind::Retryable {
                retry_after: Some(retry_after),
            },
            stops_worker: false,
        }
    }

    /// Creates an error which immediately moves the job to terminal failure.
    pub fn permanent(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            kind: JobErrorKind::Permanent,
            stops_worker: false,
        }
    }

    /// Returns the job to pending after `delay` without consuming an attempt.
    ///
    /// Use this when a dependency refuses work for a known period, such as an
    /// open circuit breaker. Once a job has used `WorkerConfig::max_deferrals`
    /// free deferrals, a further deferral consumes an attempt like
    /// [`Self::retryable_after`]. So does a delay that ends past the last [`jiff::Timestamp`].
    pub fn deferred(message: impl Into<String>, delay: Duration) -> Self {
        Self {
            message: message.into(),
            kind: JobErrorKind::Deferred { delay },
            stops_worker: false,
        }
    }

    /// Stops the worker once this attempt's outcome is recorded.
    ///
    /// The runner settles the attempt as it would without the flag: a
    /// retryable error consumes an attempt and backs off, a permanent error
    /// fails the job and a deferral defers it. Then it shuts down like a normal
    /// stop: it claims nothing new, drains the other running attempts and
    /// returns from `JobRunner::run`. Use this when the handler left the
    /// process unusable, for example after a native parser timed out.
    #[must_use]
    pub const fn stopping_worker(mut self) -> Self {
        self.stops_worker = true;
        self
    }

    /// Logs `cause` at WARN and returns the error unchanged.
    ///
    /// The code goes to `last_error` and to the log of the runner, and neither has the cause. Call
    /// this where the code replaces an error that nothing has logged yet:
    ///
    /// ```
    /// # use baukit_jobs::{JobError, StoreError};
    /// # fn failed(error: StoreError) -> JobError {
    /// JobError::retryable("next_slot_not_enqueued").log_cause(&error)
    /// # }
    /// ```
    ///
    /// The line has no value of a database row, see
    /// [`error_without_values`](baukit_core::error_text::error_without_values). For JSON that does
    /// not parse it has the kind of the error and its position, because the text of `serde_json`
    /// repeats values.
    #[must_use]
    pub fn log_cause(self, cause: &(impl Error + 'static)) -> Self {
        tracing::warn!(
            error_code = error_code(&self.message),
            error = cause_without_values(cause),
            "cause of a job error"
        );
        self
    }

    /// Returns whether [`Self::stopping_worker`] was set.
    pub const fn stops_worker(&self) -> bool {
        self.stops_worker
    }

    /// Returns whether the failure may be retried. Deferrals are retryable.
    pub const fn is_retryable(&self) -> bool {
        !matches!(self.kind, JobErrorKind::Permanent)
    }

    /// Returns the provider-directed retry delay, when supplied.
    ///
    /// For a deferral this is the deferral delay.
    pub const fn retry_after(&self) -> Option<Duration> {
        match self.kind {
            JobErrorKind::Retryable { retry_after } => retry_after,
            JobErrorKind::Permanent => None,
            JobErrorKind::Deferred { delay } => Some(delay),
        }
    }

    /// Returns the deferral delay when this error came from [`Self::deferred`].
    pub const fn deferral(&self) -> Option<Duration> {
        match self.kind {
            JobErrorKind::Deferred { delay } => Some(delay),
            JobErrorKind::Retryable { .. } | JobErrorKind::Permanent => None,
        }
    }
}

fn cause_without_values(cause: &(dyn Error + 'static)) -> String {
    successors(Some(cause), |link| (*link).source())
        .find_map(|link| link.downcast_ref::<serde_json::Error>())
        .map_or_else(|| error_without_values(cause), json_error_without_values)
}

fn json_error_without_values(error: &serde_json::Error) -> String {
    let kind = match error.classify() {
        Category::Io => "JSON could not be read",
        Category::Syntax => "invalid JSON syntax",
        Category::Data => "JSON data does not match the expected type",
        Category::Eof => "JSON ended too early",
    };
    match error.line() {
        0 => kind.to_owned(),
        line => format!("{kind} at line {line} column {}", error.column()),
    }
}

/// A worker loop failure which should be surfaced to runtime supervision.
#[derive(Debug, thiserror::Error)]
pub enum RunnerError {
    /// A durable store operation failed.
    #[error(transparent)]
    Store(#[from] StoreError),
    /// A claim task or the runner's own code in an attempt task panicked, or a task was aborted.
    /// A panic of the [`crate::JobHandler`] is a failed attempt instead.
    #[error("worker task {}", baukit_runtime::join_failure(.0))]
    Task(#[from] tokio::task::JoinError),
    /// The configured worker settings are invalid.
    #[error("invalid worker configuration: {0}")]
    InvalidConfig(String),
}
