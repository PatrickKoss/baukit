//! Handling of panics without their text, which can hold user data.

use std::{
    future::{Future, poll_fn},
    panic::{AssertUnwindSafe, catch_unwind},
    pin::Pin,
    task::Poll,
};

use thiserror::Error;
use tokio::task::JoinError;

/// The work panicked. The panic hook of `baukit-telemetry` logs and counts where.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("panicked")]
pub struct Panicked;

/// Runs `future` and turns a panic into an error, so a loop outlives one bad iteration.
///
/// State the future shares with other code stays as the panic left it.
///
/// # Errors
///
/// Returns [`Panicked`] when polling `future` panics.
///
/// ```
/// # tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
/// use std::pin::pin;
///
/// use baukit_runtime::{Panicked, catch_panic};
///
/// assert_eq!(catch_panic(pin!(async { 1 + 1 })).await, Ok(2));
/// let bug = pin!(async { panic!("a bug") });
/// assert_eq!(catch_panic(bug).await, Err::<(), _>(Panicked));
/// # });
/// ```
pub async fn catch_panic<F: Future>(mut future: Pin<&mut F>) -> Result<F::Output, Panicked> {
    poll_fn(|context| {
        catch_unwind(AssertUnwindSafe(|| future.as_mut().poll(context)))
            .map_or(Poll::Ready(Err(Panicked)), |poll| poll.map(Ok))
    })
    .await
}

/// Says how a task ended, for logs. The `Display` of a [`JoinError`] holds the text of the panic.
#[must_use]
pub fn join_failure(error: &JoinError) -> &'static str {
    if error.is_panic() {
        "panicked"
    } else {
        "cancelled"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_join_failure_leaves_out_the_panic_text() {
        let panicked = tokio::spawn(async { panic!("ada@example.org") })
            .await
            .expect_err("the task panics");
        assert_eq!(join_failure(&panicked), "panicked");

        let task = tokio::spawn(std::future::pending::<()>());
        task.abort();
        let cancelled = task.await.expect_err("the task is aborted");
        assert_eq!(join_failure(&cancelled), "cancelled");
    }
}
