use std::fmt::Display;

use baukit_core::refusal::ExpectedRefusal;

/// Runs `attempt` and logs its error once, in the current span.
///
/// An expected refusal writes `request refused` at INFO with the error text in the `refusal` field
/// and leaves the status of the exported span unset. Every other error writes the `error` field at
/// WARN and marks the span as failed, as `#[tracing::instrument(err(level = "warn"))]` does. Both
/// events have the target `baukit_trace::failure`.
///
/// `err(level = "warn")` fixes one level for every error of a method, so an answer such as "no free
/// slot" writes the same WARN as a lost database. A method that can refuse leaves `err` out and makes
/// this call its whole body:
///
/// ```
/// use baukit_core::refusal::ExpectedRefusal;
/// use baukit_trace::log_failure;
///
/// #[derive(Debug, thiserror::Error)]
/// enum BookingError {
///     #[error("no free slot")]
///     NoFreeSlot,
///     #[error("booking store failed")]
///     Store(#[from] std::io::Error),
/// }
///
/// impl ExpectedRefusal for BookingError {
///     fn is_expected_refusal(&self) -> bool {
///         match self {
///             Self::NoFreeSlot => true,
///             Self::Store(_) => false,
///         }
///     }
/// }
///
/// struct BookingService;
///
/// impl BookingService {
///     #[tracing::instrument(skip_all)]
///     pub async fn book(&self) -> Result<u32, BookingError> {
///         log_failure(async {
///             let free = self.free_slots().await?;
///             free.first().copied().ok_or(BookingError::NoFreeSlot)
///         })
///         .await
///     }
///
///     async fn free_slots(&self) -> Result<Vec<u32>, std::io::Error> {
///         Ok(Vec::new())
///     }
/// }
/// # let runtime = tokio::runtime::Builder::new_current_thread().build()?;
/// # assert!(runtime.block_on(BookingService.book()).is_err());
/// # Ok::<(), std::io::Error>(())
/// ```
///
/// # Errors
///
/// Returns the error of `attempt` unchanged.
pub async fn log_failure<T, E: ExpectedRefusal + Display>(
    attempt: impl Future<Output = Result<T, E>>,
) -> Result<T, E> {
    let result = attempt.await;
    if let Err(error) = &result {
        if error.is_expected_refusal() {
            tracing::info!(refusal = %error, "request refused");
        } else {
            tracing::warn!(error = %error);
        }
    }
    result
}
