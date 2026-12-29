use super::{ErasureReport, HubClient, HubError, PlatformError};
use baukit_resilience::Clock;
use uuid::Uuid;

const CONFLICT: u16 = 409;
/// The hub closed the erasure, or already holds the completed report of this product.
const SETTLED_CODES: [&str; 2] = ["erasure_finalized", "erasure_receipt_conflict"];

/// Reports the result of an erasure to the hub and answers what the handler of
/// `account.erasure_requested` returns.
///
/// Call it after the erasure committed and before the event is marked as handled. `Ok` means that
/// the hub holds the completed report or closed the erasure without it. A process that dies between the two gets the event again and
/// reports again, and the hub's answers `erasure_finalized` and `erasure_receipt_conflict` then
/// count as delivered.
///
/// # Errors
///
/// `PlatformError::Unavailable` when the hub did not take the report, and always for
/// [`ErasureReport::Failed`], also when the hub took it. The hub then sends the event again and the
/// product repeats the erasure.
pub async fn deliver_erasure_receipt<K: Clock>(
    hub: &HubClient<K>,
    erasure_id: Uuid,
    report: ErasureReport<'_>,
) -> Result<(), PlatformError> {
    let completed = matches!(report, ErasureReport::Completed);
    let delivered = match hub.report_erasure(erasure_id, report).await {
        Ok(_) => true,
        Err(error) if settled(&error) => true,
        Err(error @ HubError::Rejected { .. }) => {
            tracing::error!(%erasure_id, ?error, "the hub refused the erasure receipt");
            false
        }
        Err(error) => {
            tracing::warn!(%erasure_id, ?error, "the erasure receipt was not delivered");
            false
        }
    };
    if completed && delivered {
        Ok(())
    } else {
        Err(PlatformError::Unavailable)
    }
}

fn settled(error: &HubError) -> bool {
    matches!(
        error,
        HubError::Rejected { status: CONFLICT, code: Some(code) }
            if SETTLED_CODES.contains(&code.as_str())
    )
}
