use std::{sync::Arc, time::Duration};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use super::{config::BrowserSessionConfigError, service::SessionError};

/// How long a request waits for its turn, the same as a request in `baukit-http`'s queue.
pub(crate) const QUEUE_TIMEOUT: Duration = Duration::from_secs(1);

/// The most rotated refresh tokens that wait in memory for the database at the same time.
pub(crate) const MAX_LATE_STORES: usize = 256;

/// Bounds the session requests that hold a database connection while they wait for something else.
/// Together they always leave a connection of the pool, unless it has only one.
pub(crate) struct ConnectionLimits {
    refreshes: Arc<Semaphore>,
    lock_waits: Arc<Semaphore>,
    late_stores: Arc<Semaphore>,
}

impl ConnectionLimits {
    /// Allows `configured` refreshes, or half of the pool's `connections`, and a quarter of the
    /// pool for lock waits. A pool without room for both makes lock waits take a refresh's turn.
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
        let refreshes = turns(limit);
        let spare = connections.saturating_sub(limit).saturating_sub(1);
        let lock_waits = match (connections / 4).max(1).min(spare) {
            0 => Arc::clone(&refreshes),
            waits => turns(waits),
        };
        Ok(Self {
            refreshes,
            lock_waits,
            late_stores: Arc::new(Semaphore::new(MAX_LATE_STORES)),
        })
    }

    /// Waits for a refresh's turn, which lasts until the caller drops the permit.
    pub(crate) async fn refresh(&self) -> Result<OwnedSemaphorePermit, SessionError> {
        enter(&self.refreshes).await
    }

    /// Waits for the turn of a request that has to wait for a lock.
    pub(crate) async fn lock_wait(&self) -> Result<OwnedSemaphorePermit, SessionError> {
        enter(&self.lock_waits).await
    }

    /// A place among the [`MAX_LATE_STORES`], or `None` when all are taken.
    pub(crate) fn late_store(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.late_stores).try_acquire_owned().ok()
    }
}

fn turns(limit: u32) -> Arc<Semaphore> {
    let permits = usize::try_from(limit)
        .unwrap_or(Semaphore::MAX_PERMITS)
        .min(Semaphore::MAX_PERMITS);
    Arc::new(Semaphore::new(permits))
}

async fn enter(turns: &Arc<Semaphore>) -> Result<OwnedSemaphorePermit, SessionError> {
    tokio::time::timeout(QUEUE_TIMEOUT, Arc::clone(turns).acquire_owned())
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or(SessionError::NoTurn)
}

#[cfg(test)]
mod tests {
    use super::ConnectionLimits;

    #[test]
    fn the_limits_leave_a_connection_of_every_pool() {
        for (configured, connections, refreshes, lock_waits) in [
            (None, 1, 1, None),
            (None, 2, 1, None),
            (None, 3, 1, Some(1)),
            (None, 10, 5, Some(2)),
            (Some(8), 10, 8, Some(1)),
            (Some(9), 10, 9, None),
            (Some(2), 40, 2, Some(10)),
        ] {
            let case = format!("{configured:?} of {connections}");
            let limits = ConnectionLimits::new(configured, connections).expect("limits");
            assert_eq!(limits.refreshes.available_permits(), refreshes, "{case}");
            let own = !std::sync::Arc::ptr_eq(&limits.refreshes, &limits.lock_waits);
            let waits = own.then(|| limits.lock_waits.available_permits());
            assert_eq!(waits, lock_waits, "{case}");
        }
    }
}
