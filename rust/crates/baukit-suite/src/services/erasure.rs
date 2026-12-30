use super::*;

pub struct SuiteErasureNotificationService<K, V> {
    links: Arc<K>,
    revoker: Arc<V>,
}

impl<K: SuiteErasureLinks, V: SuiteProfileRevoker> SuiteErasureNotificationService<K, V> {
    pub fn new(links: Arc<K>, revoker: Arc<V>) -> Self {
        Self { links, revoker }
    }
}

impl<K: SuiteErasureLinks, V: SuiteProfileRevoker> SuiteErasureNotifier
    for SuiteErasureNotificationService<K, V>
{
    #[tracing::instrument(skip_all)]
    async fn notify_before_erasure(&self, subject: &str) {
        match self.links.links_for_erasure(subject).await {
            Ok(links) => self.revoker.revoke_before_erasure(&links).await,
            Err(error) => {
                let error = SuiteServiceError::from(error);
                tracing::warn!(
                    code = error.code(),
                    error = error.cause_without_values(),
                    "Suite erasure link lookup failed"
                );
            }
        }
    }
}

/// Checks erasure admission, then sends bounded revokes before the product transaction.
/// Replays and rejected requests return without notifying peers.
///
/// Two concurrent first requests with the same key may both notify for the same
/// current profile, which is the profile being erased. `erase` repeats all checks
/// under its locks after notification.
///
/// # Errors
///
/// The errors of [`baukit_erasure::ErasureService::preflight`] and
/// [`baukit_erasure::ErasureService::erase`], unchanged.
pub async fn erase_with_suite<D, N, P>(
    service: &baukit_erasure::ErasureService<D>,
    notifier: &N,
    subject: &str,
    authenticated_at: Option<jiff::Timestamp>,
    key: &str,
    product: &P,
) -> Result<baukit_erasure::ErasureOutcome, baukit_erasure::ErasureError>
where
    D: baukit_erasure::IdentityAccountDeleter,
    N: SuiteErasureNotifier + ?Sized,
    P: baukit_erasure::ProductErasure + ?Sized,
{
    if let baukit_erasure::ErasurePreflight::Replay(outcome) =
        service.preflight(subject, authenticated_at, key).await?
    {
        return Ok(outcome);
    }
    notifier.notify_before_erasure(subject).await;
    service.erase(subject, authenticated_at, key, product).await
}
