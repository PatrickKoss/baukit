//! The session store of the tests that need no database.

use tokio::sync::{OwnedMutexGuard, OwnedSemaphorePermit};

use super::*;

/// Sessions in memory. One transaction runs at a time, which stands for the locks.
pub(super) struct MemoryStore {
    pub(super) rows: Arc<Mutex<BTreeMap<Uuid, SessionRow>>>,
    /// Fails that many commits of a new session row.
    pub(super) failing_commits: Arc<AtomicUsize>,
    /// Reports that many commits of a new session row as failed although they go through.
    pub(super) lost_commits: Arc<AtomicUsize>,
    /// Fails every transaction while set.
    pub(super) away: Arc<AtomicBool>,
    pub(super) connections: Arc<Semaphore>,
    pub(super) ring: MemoryKeyRingStore,
    pub(super) keys: ManagedKeys<MemoryKeyRingStore>,
}

fn is_reservation(row: &SessionRow) -> bool {
    row.rotated_to
        .is_some_and(|head| crypto::reservation_id(head) == row.id)
}

pub(super) fn connection_pool() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(CONNECTIONS as usize))
}

impl MemoryStore {
    pub(super) async fn new() -> Result<Self, TestError> {
        let (ring, keys) = memory_keys().await?;
        Ok(Self {
            rows: Arc::default(),
            failing_commits: Arc::default(),
            lost_commits: Arc::default(),
            away: Arc::default(),
            connections: connection_pool(),
            ring,
            keys,
        })
    }

    /// The rows of the sessions, without the reservations of their rotations.
    pub(super) async fn snapshot(&self) -> BTreeMap<Uuid, SessionRow> {
        let mut rows = self.rows.lock().await.clone();
        rows.retain(|_, row| !is_reservation(row));
        rows
    }

    pub(super) async fn reservations(&self) -> usize {
        let rows = self.rows.lock().await;
        rows.values().filter(|row| is_reservation(row)).count()
    }

    async fn connection(&self) -> Result<OwnedSemaphorePermit, sqlx::Error> {
        if self.away.load(Ordering::SeqCst) {
            return Err(sqlx::Error::PoolTimedOut);
        }
        Arc::clone(&self.connections)
            .acquire_owned()
            .await
            .map_err(|_| sqlx::Error::PoolClosed)
    }

    fn opened(
        &self,
        connection: OwnedSemaphorePermit,
        guard: OwnedMutexGuard<BTreeMap<Uuid, SessionRow>>,
    ) -> MemoryTransaction {
        let stored = self.ring.keys(self.keys.ring());
        MemoryTransaction {
            working: guard.clone(),
            guard,
            failing_commits: Arc::clone(&self.failing_commits),
            lost_commits: Arc::clone(&self.lost_commits),
            away: Arc::clone(&self.away),
            stores_a_session: false,
            data_keys: stored.iter().map(|key| key.version).collect(),
            _connection: connection,
        }
    }
}

pub(super) struct MemoryTransaction {
    guard: OwnedMutexGuard<BTreeMap<Uuid, SessionRow>>,
    working: BTreeMap<Uuid, SessionRow>,
    failing_commits: Arc<AtomicUsize>,
    lost_commits: Arc<AtomicUsize>,
    away: Arc<AtomicBool>,
    stores_a_session: bool,
    data_keys: Vec<i32>,
    _connection: OwnedSemaphorePermit,
}

impl SessionStore for MemoryStore {
    type Keys = MemoryKeyRingStore;
    type Transaction = MemoryTransaction;

    fn keys(&self) -> &ManagedKeys<MemoryKeyRingStore> {
        &self.keys
    }

    fn connections(&self) -> u32 {
        CONNECTIONS
    }

    async fn begin(&self, _: &SessionAccess) -> Result<MemoryTransaction, sqlx::Error> {
        let connection = self.connection().await?;
        let guard = Arc::clone(&self.rows).lock_owned().await;
        Ok(self.opened(connection, guard))
    }

    async fn try_begin(&self, _: &SessionAccess) -> Result<Option<MemoryTransaction>, sqlx::Error> {
        let connection = self.connection().await?;
        let guard = Arc::clone(&self.rows).try_lock_owned().ok();
        Ok(guard.map(|guard| self.opened(connection, guard)))
    }
}

fn clear_tokens(row: &mut SessionRow) {
    row.tokens = None;
    row.grace_expires_at = None;
    row.grace_until = None;
}

impl SessionTransaction for MemoryTransaction {
    fn lock(
        &mut self,
        id: Uuid,
    ) -> impl Future<Output = Result<Option<SessionRow>, sqlx::Error>> + Send {
        std::future::ready(Ok(self.working.get(&id).cloned()))
    }

    fn insert(
        &mut self,
        row: &SessionRow,
    ) -> impl Future<Output = Result<(), RowWriteError>> + Send {
        let version = row.tokens.as_ref().map(|tokens| tokens.key_version);
        if version.is_some_and(|version| !self.data_keys.contains(&version)) {
            return std::future::ready(Err(RowWriteError::KeyGone));
        }
        self.stores_a_session |= row.tokens.is_some();
        self.working.insert(row.id, row.clone());
        std::future::ready(Ok(()))
    }

    fn delete(
        &mut self,
        subject: &str,
        id: Uuid,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send {
        self.working
            .retain(|row_id, row| *row_id != id || row.subject != subject);
        std::future::ready(Ok(()))
    }

    fn mark_rotated(
        &mut self,
        id: Uuid,
        successor: Uuid,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send {
        if let Some(row) = self.working.get_mut(&id) {
            row.rotated_to = Some(successor);
            clear_tokens(row);
        }
        std::future::ready(Ok(()))
    }

    fn mark_presented(
        &mut self,
        id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send {
        if let Some(row) = self.working.get_mut(&id) {
            row.last_used_at = now.max(row.created_at + SignedDuration::from_micros(1));
        }
        std::future::ready(Ok(()))
    }

    fn revoke_family(
        &mut self,
        family_id: Uuid,
        now: Timestamp,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send {
        for row in self.working.values_mut() {
            if row.family_id == family_id && row.revoked_at.is_none() {
                row.revoked_at = Some(now);
                clear_tokens(row);
            }
        }
        std::future::ready(Ok(()))
    }

    fn delete_family(
        &mut self,
        family_id: Uuid,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send {
        self.working.retain(|_, row| row.family_id != family_id);
        std::future::ready(Ok(()))
    }

    fn family_head(
        &mut self,
        family_id: Uuid,
    ) -> impl Future<Output = Result<Option<SessionRow>, sqlx::Error>> + Send {
        let head = self
            .working
            .values()
            .filter(|row| row.family_id == family_id && row.rotated_to.is_none())
            .max_by_key(|row| row.created_at)
            .cloned();
        std::future::ready(Ok(head))
    }

    fn commit(mut self) -> impl Future<Output = Result<(), sqlx::Error>> + Send {
        let away = self.away.load(Ordering::SeqCst);
        if away || (self.stores_a_session && take_one(&self.failing_commits)) {
            return std::future::ready(Err(sqlx::Error::PoolTimedOut));
        }
        *self.guard = std::mem::take(&mut self.working);
        if self.stores_a_session && take_one(&self.lost_commits) {
            return std::future::ready(Err(sqlx::Error::WorkerCrashed));
        }
        std::future::ready(Ok(()))
    }
}
