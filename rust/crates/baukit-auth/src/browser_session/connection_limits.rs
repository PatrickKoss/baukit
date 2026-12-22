use std::{sync::Arc, time::Duration};

use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore},
    time::Instant,
};

use super::{
    config::BrowserSessionConfigError,
    service::SessionError,
    store::{AnswerShare, Backend},
};

/// How long a request waits for its turn, the same as a request in `baukit-http`'s queue.
pub(crate) const QUEUE_TIMEOUT: Duration = Duration::from_secs(1);

/// The connections that one turn may use: the one of its attempt, and one that an earlier attempt
/// gave up and that the database may still work on.
const BACKENDS_PER_TURN: usize = 2;

/// The most rotated refresh tokens that wait in memory for the database at the same time.
pub(crate) const MAX_LATE_STORES: u32 = 256;

/// The answers on borrowed connections that the database works on at the same time. An outage leaves
/// at most one of them silent, so an instance still answers after two outages in 15 minutes. The kept connection
/// may be dead, so it does not count.
pub(crate) const MAX_ANSWERS: usize = 3;

/// Bounds the session requests that hold a database connection while they wait for something else.
/// Together they leave a connection free in every pool of two or more. The answers to challenges
/// keep one only where another stays free, and else borrow the free one for a second at most.
pub(crate) struct ConnectionLimits {
    refreshes: Stores,
    lock_waits: Arc<Semaphore>,
    late_stores: Stores,
    late_places: Arc<Semaphore>,
    answers: AnswerShare,
}

/// The turns of the attempts that store a rotated token.
#[derive(Clone)]
struct Stores {
    turns: Arc<Semaphore>,
    backends: Arc<Semaphore>,
}

impl Stores {
    fn new(turns: u32) -> Self {
        let turns = permits(turns);
        let backends = turns.saturating_mul(BACKENDS_PER_TURN);
        Self {
            turns: Arc::new(Semaphore::new(turns)),
            backends: Arc::new(Semaphore::new(backends.min(Semaphore::MAX_PERMITS))),
        }
    }

    async fn enter(&self) -> Option<StoreTurn> {
        let turn = Arc::clone(&self.turns).acquire_owned().await.ok()?;
        let backend = Arc::clone(&self.backends).acquire_owned().await.ok()?;
        Some(StoreTurn {
            backend: Arc::new(backend),
            _turn: turn,
        })
    }
}

/// A turn to work on a rotation. The transactions of the turn share its `backend`.
pub(crate) struct StoreTurn {
    pub(crate) backend: Backend,
    _turn: OwnedSemaphorePermit,
}

impl ConnectionLimits {
    /// Allows `configured` refreshes, or half of the pool's `connections`. Late stores get a fifth
    /// of the pool as far as one connection stays free, and lock waits a quarter as far as two do.
    /// Late stores come first, because a refresh holds its turn while a slow IdP answers and a token
    /// that waits for it costs a session. The one without room takes a refresh's turn.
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
        let refreshes = Stores::new(limit);
        let spare = connections.saturating_sub(limit).saturating_sub(1);
        let late_stores = (connections / 5).max(1).min(spare);
        let unused = spare - late_stores;
        let lock_waits = (connections / 4).max(1).min(unused.saturating_sub(1));
        let answers = AnswerShare {
            backends: Arc::new(Semaphore::new(MAX_ANSWERS)),
            keeps_connection: unused > lock_waits,
        };
        Ok(Self {
            lock_waits: match lock_waits {
                0 => Arc::clone(&refreshes.turns),
                own => turns(own),
            },
            late_stores: match late_stores {
                0 => refreshes.clone(),
                own => Stores::new(own),
            },
            refreshes,
            late_places: turns(MAX_LATE_STORES),
            answers,
        })
    }

    /// Waits for a refresh's turn, which lasts until the caller drops it.
    pub(crate) async fn refresh(&self) -> Result<StoreTurn, SessionError> {
        in_queue(self.refreshes.enter()).await
    }

    /// Waits for the turn of a request that has to wait for a lock.
    pub(crate) async fn lock_wait(&self) -> Result<OwnedSemaphorePermit, SessionError> {
        let turn = Arc::clone(&self.lock_waits).acquire_owned();
        in_queue(async { turn.await.ok() }).await
    }

    /// A place among the [`MAX_LATE_STORES`], or `None` when all are taken.
    pub(crate) fn late_place(&self) -> Option<OwnedSemaphorePermit> {
        Arc::clone(&self.late_places).try_acquire_owned().ok()
    }

    /// The share of the task that answers challenges, the same for each task of the instance.
    pub(crate) fn answers(&self) -> AnswerShare {
        self.answers.clone()
    }

    /// Waits for the turn of an attempt to store a token late. The caller keeps its place in the
    /// queue until `deadline`, and gets `None` then.
    pub(crate) async fn late_store(&self, deadline: Instant) -> Option<StoreTurn> {
        tokio::time::timeout_at(deadline, self.late_stores.enter())
            .await
            .ok()?
    }
}

fn permits(limit: u32) -> usize {
    usize::try_from(limit)
        .unwrap_or(Semaphore::MAX_PERMITS)
        .min(Semaphore::MAX_PERMITS)
}

fn turns(limit: u32) -> Arc<Semaphore> {
    Arc::new(Semaphore::new(permits(limit)))
}

async fn in_queue<T>(turn: impl Future<Output = Option<T>>) -> Result<T, SessionError> {
    tokio::time::timeout(QUEUE_TIMEOUT, turn)
        .await
        .ok()
        .flatten()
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
            (None, 5, 2, Some(1), None),
            (None, 6, 3, Some(1), None),
            (None, 7, 3, Some(1), Some(1)),
            (None, 10, 5, Some(2), Some(1)),
            (None, 40, 20, Some(8), Some(10)),
            (Some(7), 10, 7, Some(2), None),
            (Some(8), 10, 8, Some(1), None),
            (Some(9), 10, 9, None, None),
            (Some(2), 40, 2, Some(8), Some(10)),
        ] {
            let case = format!("{configured:?} of {connections}");
            let limits = ConnectionLimits::new(configured, connections).expect("limits");
            let own = |turns: &Arc<Semaphore>| {
                let own = !Arc::ptr_eq(&limits.refreshes.turns, turns);
                own.then(|| turns.available_permits())
            };
            assert_eq!(
                limits.refreshes.turns.available_permits(),
                refreshes,
                "{case}"
            );
            assert_eq!(own(&limits.late_stores.turns), late_stores, "{case}");
            assert_eq!(own(&limits.lock_waits), lock_waits, "{case}");
        }
    }

    #[test]
    fn all_limits_together_leave_a_connection_free() {
        for connections in 2..=100 {
            for configured in std::iter::once(None).chain((1..connections).map(Some)) {
                let limits = ConnectionLimits::new(configured, connections).expect("limits");
                let mut used = limits.refreshes.turns.available_permits();
                for turns in [&limits.late_stores.turns, &limits.lock_waits] {
                    if !Arc::ptr_eq(&limits.refreshes.turns, turns) {
                        used += turns.available_permits();
                    }
                }
                let case = format!("{configured:?} of {connections}");
                let free = usize::try_from(connections).expect("connections") - used;
                assert!(free >= 1, "{case}");
                let keeps = limits.answers().keeps_connection;
                assert_eq!(keeps, free >= 2, "{case}");
                assert!(keeps || configured.is_some() || connections < 5, "{case}");
            }
        }
        let limits = ConnectionLimits::new(None, 1).expect("limits");
        assert!(!limits.answers().keeps_connection);
    }

    #[tokio::test(start_paused = true)]
    async fn silent_connections_take_the_place_of_later_attempts() {
        let limits = ConnectionLimits::new(None, 10).expect("limits");
        let deadline = Instant::now() + QUEUE_TIMEOUT;
        for turns in [5, 2] {
            let mut silent = Vec::new();
            let enter = async || match turns {
                5 => limits.refresh().await.ok(),
                _ => limits.late_store(deadline).await,
            };
            while let Some(turn) = enter().await {
                silent.push(Arc::clone(&turn.backend));
            }
            assert_eq!(silent.len(), BACKENDS_PER_TURN * turns);
            silent.pop();
            let answered = match turns {
                5 => limits.refresh().await.ok(),
                _ => limits.late_store(deadline + QUEUE_TIMEOUT * 9).await,
            };
            assert!(answered.is_some(), "a connection that answered makes room");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_late_store_keeps_its_place_until_the_deadline() {
        let limits = Arc::new(ConnectionLimits::new(None, 5).expect("limits"));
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
