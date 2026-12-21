use std::{sync::Arc, time::Duration};

use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::Instant,
};

use super::{config::BrowserSessionConfigError, service::SessionError};

/// How long a request waits for its turn, the same as a request in `baukit-http`'s queue.
pub(crate) const QUEUE_TIMEOUT: Duration = Duration::from_secs(1);

/// The most rotated refresh tokens that wait in memory for the database at the same time.
pub(crate) const MAX_LATE_STORES: u32 = 256;

/// Bounds the session requests that hold a database connection while they wait for something else.
/// Together they always leave a connection of the pool, unless it has only one.
pub(crate) struct ConnectionLimits {
    refreshes: Arc<Semaphore>,
    lock_waits: Arc<Semaphore>,
    late_stores: Arc<Semaphore>,
    late_places: Arc<Semaphore>,
}

impl ConnectionLimits {
    /// Allows `configured` refreshes, or half of the pool's `connections`. Late stores get a fifth
    /// of the pool and lock waits a quarter, as far as one connection stays free. Late stores come
    /// first, because a refresh holds its turn while a slow IdP answers and a token that waits for
    /// it costs a session. The one without room takes a refresh's turn.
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
        let own_or_shared = |limit| match limit {
            0 => Arc::clone(&refreshes),
            own => turns(own),
        };
        let spare = connections.saturating_sub(limit).saturating_sub(1);
        let late_stores = (connections / 5).max(1).min(spare);
        let lock_waits = (connections / 4).max(1).min(spare - late_stores);
        Ok(Self {
            lock_waits: own_or_shared(lock_waits),
            late_stores: own_or_shared(late_stores),
            refreshes,
            late_places: turns(MAX_LATE_STORES),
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
    pub(crate) fn late_place(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.late_places).try_acquire_owned().ok()
    }

    /// Waits for the turn of an attempt to store a token late. The caller keeps its place in the
    /// queue until `deadline`, and gets `None` then.
    pub(crate) async fn late_store(&self, deadline: Instant) -> Option<OwnedSemaphorePermit> {
        let turn = Arc::clone(&self.late_stores).acquire_owned();
        tokio::time::timeout_at(deadline, turn).await.ok()?.ok()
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
    use std::sync::Arc;

    use super::*;

    #[test]
    fn the_limits_leave_a_connection_of_every_pool() {
        for (configured, connections, refreshes, late_stores, lock_waits) in [
            (None, 1, 1, None, None),
            (None, 2, 1, None, None),
            (None, 3, 1, Some(1), None),
            (None, 4, 2, Some(1), None),
            (None, 5, 2, Some(1), Some(1)),
            (None, 10, 5, Some(2), Some(2)),
            (None, 40, 20, Some(8), Some(10)),
            (Some(8), 10, 8, Some(1), None),
            (Some(9), 10, 9, None, None),
            (Some(2), 40, 2, Some(8), Some(10)),
        ] {
            let case = format!("{configured:?} of {connections}");
            let limits = ConnectionLimits::new(configured, connections).expect("limits");
            let own = |turns: &Arc<Semaphore>| {
                let own = !Arc::ptr_eq(&limits.refreshes, turns);
                own.then(|| turns.available_permits())
            };
            assert_eq!(limits.refreshes.available_permits(), refreshes, "{case}");
            assert_eq!(own(&limits.late_stores), late_stores, "{case}");
            assert_eq!(own(&limits.lock_waits), lock_waits, "{case}");
        }
    }

    #[test]
    fn all_limits_together_leave_a_connection() {
        for connections in 2..=100 {
            for configured in std::iter::once(None).chain((1..connections).map(Some)) {
                let limits = ConnectionLimits::new(configured, connections).expect("limits");
                let mut used = limits.refreshes.available_permits();
                for turns in [&limits.late_stores, &limits.lock_waits] {
                    if !Arc::ptr_eq(&limits.refreshes, turns) {
                        used += turns.available_permits();
                    }
                }
                let free = usize::try_from(connections).expect("connections") - used;
                assert!(free >= 1, "{configured:?} of {connections}");
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_store_keeps_its_place_until_the_deadline() {
        let limits = Arc::new(ConnectionLimits::new(None, 3).expect("limits"));
        let deadline = Instant::now() + 10 * QUEUE_TIMEOUT;
        let running = limits.late_store(deadline).await.expect("a turn");
        let waiting = Arc::clone(&limits);
        let waiting = tokio::spawn(async move { waiting.late_store(deadline).await.is_some() });
        tokio::time::sleep(5 * QUEUE_TIMEOUT).await;
        drop(running);
        assert!(waiting.await.expect("the waiting store"));

        let _running = limits.late_store(deadline).await.expect("a turn");
        assert!(limits.late_store(deadline).await.is_none());
    }
}
