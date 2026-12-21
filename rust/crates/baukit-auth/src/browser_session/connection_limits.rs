use std::{sync::Arc, time::Duration};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::{config::BrowserSessionConfigError, service::SessionError};

/// How long a refresh waits for its turn, the same as a request in `baukit-http`'s queue.
const QUEUE_TIMEOUT: Duration = Duration::from_secs(1);

/// Bounds the refreshes that hold a database connection while they wait for the IdP.
pub(crate) struct RefreshLimit(Arc<Semaphore>);

impl RefreshLimit {
    /// Uses half of the pool's `connections` when nothing is `configured`.
    pub(crate) fn new(
        configured: Option<u32>,
        connections: u32,
    ) -> Result<Self, BrowserSessionConfigError> {
        let limit = match configured {
            Some(limit) if limit >= connections => {
                return Err(BrowserSessionConfigError::RefreshLimitNotBelowPool {
                    limit,
                    connections,
                });
            }
            Some(limit) => limit,
            None => (connections / 2).max(1),
        };
        let permits = usize::try_from(limit)
            .unwrap_or(Semaphore::MAX_PERMITS)
            .min(Semaphore::MAX_PERMITS);
        Ok(Self(Arc::new(Semaphore::new(permits))))
    }

    /// Waits for a turn, which lasts until the caller drops the permit.
    pub(crate) async fn enter(&self) -> Result<OwnedSemaphorePermit, SessionError> {
        tokio::time::timeout(QUEUE_TIMEOUT, Arc::clone(&self.0).acquire_owned())
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or(SessionError::TooManyRefreshes)
    }
}
