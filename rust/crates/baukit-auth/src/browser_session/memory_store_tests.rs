//! The session store of the tests that need no database.

use tokio::sync::{OwnedMutexGuard, OwnedSemaphorePermit};

use super::{
    super::store::{AnswerShare, Backend, Claim, ErasedSession, TimedRow},
    *,
};

/// Less than one attempt may take, and more than a browser waits.
pub(super) const SLOW_COMMIT: Duration = Duration::from_secs(9);

/// Nearly as long as an answer may take.
const SLOW_ANSWER: Duration = Duration::from_millis(900);

/// How long a commit whose answer got lost still takes.
const LATE_COMMIT: Duration = Duration::from_millis(5_500);

/// Sessions in memory. One transaction runs at a time, which stands for the locks.
pub(super) struct MemoryStore {
    pub(super) rows: Arc<Mutex<BTreeMap<Uuid, SessionRow>>>,
    /// What the erasures kept, by the id of the cookie.
    pub(super) erased: Arc<StdMutex<BTreeMap<Uuid, ErasedSession>>>,
    /// Fails that many commits of a new session row.
    pub(super) failing_commits: Arc<AtomicUsize>,
    /// Fails that many reads of the row of a cookie.
    pub(super) failing_reads: Arc<AtomicUsize>,
    /// Reports that many commits of a new session row as failed although they go through.
    pub(super) lost_commits: Arc<AtomicUsize>,
    /// Never answers that many commits of a new session row, and does not store them either.
    pub(super) hanging_commits: Arc<AtomicUsize>,
    /// Takes [`SLOW_COMMIT`] for that many commits of a new session row.
    pub(super) slow_commits: Arc<AtomicUsize>,
    /// Fails that many answers to challenges.
    pub(super) failing_answers: AtomicUsize,
    /// Counts the answers to challenges.
    pub(super) answers: AtomicUsize,
    /// Takes [`SLOW_ANSWER`] for each answer to challenges while set.
    pub(super) slow_answers: AtomicBool,
    /// Panics in that many answers to challenges.
    pub(super) panicking_answers: AtomicUsize,
    /// Fails that many times to take the locks for the owner of a reservation.
    pub(super) failing_holds: AtomicUsize,
    /// Loses the answers to that many commits of a reservation, which arrive after a while.
    pub(super) late_reservations: Arc<AtomicUsize>,
    /// The backends of the commits that hang.
    pub(super) silent: Arc<StdMutex<Vec<Backend>>>,
    /// Fails every transaction while set.
    pub(super) away: Arc<AtomicBool>,
    /// The clock of the database, which every instance on the same rows reads.
    pub(super) clock: Arc<FakeClock>,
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
        let (ring, _) = memory_keys().await?;
        Self::on(Arc::default(), Arc::new(FakeClock::new()), ring)
    }

    /// Another instance on the same database, with a connection and failures of its own.
    pub(super) fn peer(&self) -> Result<Self, TestError> {
        let (rows, clock) = (Arc::clone(&self.rows), Arc::clone(&self.clock));
        Self::on(rows, clock, self.ring.clone())
    }

    pub(super) fn on(
        rows: Arc<Mutex<BTreeMap<Uuid, SessionRow>>>,
        clock: Arc<FakeClock>,
        ring: MemoryKeyRingStore,
    ) -> Result<Self, TestError> {
        Ok(Self {
            rows,
            erased: Arc::default(),
            failing_commits: Arc::default(),
            failing_reads: Arc::default(),
            lost_commits: Arc::default(),
            hanging_commits: Arc::default(),
            slow_commits: Arc::default(),
            failing_answers: AtomicUsize::default(),
            answers: AtomicUsize::default(),
            slow_answers: AtomicBool::default(),
            panicking_answers: AtomicUsize::default(),
            failing_holds: AtomicUsize::default(),
            late_reservations: Arc::default(),
            silent: Arc::default(),
            away: Arc::default(),
            clock,
            connections: connection_pool(),
            keys: super::super::ring_tests::keys(ring.clone())?,
            ring,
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

    /// Ends every session as the erasure of its profile does.
    pub(super) async fn erase_profiles(&self) -> TestResult {
        let mut rows = self.rows.lock().await;
        let mut erased = self.erased.lock().map_err(|_| "a test panicked")?;
        for (id, row) in std::mem::take(&mut *rows) {
            let kept = ErasedSession {
                family_id: row.family_id,
                secret_hash: row.secret_hash,
                expires_at: row.idle_expires_at.min(row.absolute_expires_at),
            };
            erased.insert(id, kept);
        }
        Ok(())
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
            erased: Arc::clone(&self.erased),
            failing_commits: Arc::clone(&self.failing_commits),
            failing_reads: Arc::clone(&self.failing_reads),
            lost_commits: Arc::clone(&self.lost_commits),
            hanging_commits: Arc::clone(&self.hanging_commits),
            slow_commits: Arc::clone(&self.slow_commits),
            late_reservations: Arc::clone(&self.late_reservations),
            reserves: false,
            silent: Arc::clone(&self.silent),
            backend: None,
            clock: Arc::clone(&self.clock),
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
    erased: Arc<StdMutex<BTreeMap<Uuid, ErasedSession>>>,
    failing_commits: Arc<AtomicUsize>,
    failing_reads: Arc<AtomicUsize>,
    lost_commits: Arc<AtomicUsize>,
    hanging_commits: Arc<AtomicUsize>,
    slow_commits: Arc<AtomicUsize>,
    late_reservations: Arc<AtomicUsize>,
    reserves: bool,
    silent: Arc<StdMutex<Vec<Backend>>>,
    backend: Option<Backend>,
    clock: Arc<FakeClock>,
    away: Arc<AtomicBool>,
    stores_a_session: bool,
    data_keys: Vec<i32>,
    _connection: OwnedSemaphorePermit,
}

impl SessionStore for MemoryStore {
    type Keys = MemoryKeyRingStore;
    type Transaction = MemoryTransaction;
    type Answers = ();

    fn answers(&self, _: AnswerShare) {}

    async fn answer(
        &self,
        (): &mut (),
        open: &[Claim],
        released: &[Claim],
    ) -> Result<Vec<Uuid>, sqlx::Error> {
        assert!(!take_one(&self.panicking_answers), "the test asked for it");
        self.answers.fetch_add(1, Ordering::SeqCst);
        if self.slow_answers.load(Ordering::SeqCst) {
            tokio::time::sleep(SLOW_ANSWER).await;
        }
        let _connection = self.connection().await?;
        if take_one(&self.failing_answers) {
            return Err(sqlx::Error::PoolTimedOut);
        }
        let mut rows = self.rows.lock().await;
        for claim in open {
            if let Some(row) = rows.get_mut(&claim.id)
                && row.secret_hash == claim.owner
            {
                row.idle_expires_at = claim.unchallenged;
            }
        }
        let mut deleted = Vec::new();
        for claim in released {
            if rows
                .get(&claim.id)
                .is_some_and(|row| row.secret_hash == claim.owner)
            {
                rows.remove(&claim.id);
                deleted.push(claim.id);
            }
        }
        Ok(deleted)
    }

    async fn begin_bounded(
        &self,
        access: &SessionAccess,
        backend: Backend,
        _: Duration,
    ) -> Result<MemoryTransaction, sqlx::Error> {
        if take_one(&self.failing_holds) {
            return Err(sqlx::Error::PoolTimedOut);
        }
        let transaction = self.begin(access).await?;
        Ok(MemoryTransaction {
            backend: Some(backend),
            ..transaction
        })
    }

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
        std::future::ready(if take_one(&self.failing_reads) {
            Err(sqlx::Error::WorkerCrashed)
        } else {
            Ok(self.working.get(&id).cloned())
        })
    }

    fn lock_timed(
        &mut self,
        id: Uuid,
    ) -> impl Future<Output = Result<Option<TimedRow>, sqlx::Error>> + Send {
        let read_at = self.clock.now();
        let timed = self.working.get(&id).map(|row| TimedRow {
            row: row.clone(),
            read_at,
            refreshed_at: self
                .working
                .values()
                .filter(|used| used.family_id == row.family_id)
                .filter(|used| used.id == used.family_id || used.was_presented())
                .map(|used| used.last_used_at)
                .max()
                .unwrap_or(row.created_at),
        });
        std::future::ready(Ok(timed))
    }

    fn read_timed(
        &mut self,
        id: Uuid,
    ) -> impl Future<Output = Result<Option<TimedRow>, sqlx::Error>> + Send {
        let timed = self.lock_timed(id);
        async move {
            Ok(timed.await?.map(|timed| TimedRow {
                read_at: timed.read_at + SignedDuration::from_micros(1),
                ..timed
            }))
        }
    }

    fn signed_in_since(
        &mut self,
        subject: &str,
        family_id: Uuid,
        since: Timestamp,
    ) -> impl Future<Output = Result<bool, sqlx::Error>> + Send {
        std::future::ready(Ok(self.working.values().any(|row| {
            row.subject == subject
                && row.id == row.family_id
                && row.family_id != family_id
                && row.created_at >= since
                && row.revoked_at.is_none()
        })))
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
        self.reserves |= is_reservation(row);
        let mut row = row.clone();
        if row.id == row.family_id {
            row.created_at = self.clock.now();
            row.last_used_at = row.created_at;
        }
        self.working.insert(row.id, row);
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

    fn mark_presented(&mut self, id: Uuid) -> impl Future<Output = Result<(), sqlx::Error>> + Send {
        let now = self.clock.now();
        if let Some(row) = self.working.get_mut(&id) {
            row.last_used_at = if now == row.created_at {
                now + SignedDuration::from_micros(1)
            } else {
                now
            };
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

    fn erased_session(
        &mut self,
        id: Uuid,
    ) -> impl Future<Output = Result<Option<ErasedSession>, sqlx::Error>> + Send {
        let erased = self.erased.lock().ok();
        std::future::ready(Ok(erased.and_then(|erased| erased.get(&id).cloned())))
    }

    fn delete_family(
        &mut self,
        family_id: Uuid,
    ) -> impl Future<Output = Result<(), sqlx::Error>> + Send {
        self.working.retain(|_, row| row.family_id != family_id);
        if let Ok(mut erased) = self.erased.lock() {
            erased.retain(|_, row| row.family_id != family_id);
        }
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

    async fn commit(mut self) -> Result<(), sqlx::Error> {
        let away = self.away.load(Ordering::SeqCst);
        if away || (self.stores_a_session && take_one(&self.failing_commits)) {
            return Err(sqlx::Error::PoolTimedOut);
        }
        if self.stores_a_session && take_one(&self.hanging_commits) {
            if let Ok(mut silent) = self.silent.lock() {
                silent.extend(self.backend.take());
            }
            drop(self);
            return std::future::pending().await;
        }
        if self.reserves && take_one(&self.late_reservations) {
            let rows = Arc::clone(OwnedMutexGuard::mutex(&self.guard));
            let working = std::mem::take(&mut self.working);
            tokio::spawn(async move {
                tokio::time::sleep(LATE_COMMIT).await;
                *rows.lock().await = working;
            });
            return Err(sqlx::Error::WorkerCrashed);
        }
        if self.stores_a_session && take_one(&self.slow_commits) {
            tokio::time::sleep(SLOW_COMMIT).await;
        }
        *self.guard = std::mem::take(&mut self.working);
        if self.stores_a_session && take_one(&self.lost_commits) {
            return Err(sqlx::Error::WorkerCrashed);
        }
        Ok(())
    }
}
