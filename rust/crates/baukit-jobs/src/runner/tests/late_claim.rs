use std::num::NonZeroU32;

use baukit_test::SimClock;

use super::*;
use crate::MemoryJobStore;

const LEASE: Duration = Duration::from_secs(60);
const CALL_TIMEOUT: Duration = Duration::from_secs(5);
const FOREVER: Duration = Duration::MAX;

/// A [`MemoryJobStore`] whose claims commit late, as when PostgreSQL stalls before the commit.
/// Claims commit in the order they were sent, so a later one never overtakes a stalled one, and
/// the lease counts from the time the caller sent.
#[derive(Default)]
pub(super) struct SlowClaimStore {
    pub(super) rows: MemoryJobStore,
    claim_delays: tokio::sync::Mutex<VecDeque<Duration>>,
    commits: Mutex<Vec<(Uuid, Instant)>>,
    claims_sent: AtomicUsize,
    stall_samples: AtomicBool,
    pub(super) failing_enqueues: AtomicUsize,
}

impl SlowClaimStore {
    fn with_claim_delays(delays: impl IntoIterator<Item = Duration>) -> Self {
        Self {
            claim_delays: tokio::sync::Mutex::new(delays.into_iter().collect()),
            ..Self::default()
        }
    }

    async fn enqueue_with_one_attempt(&self, clock: &SimClock) -> Uuid {
        let job = NewJob::new_at("test.job", json!({}), 1, clock.now());
        self.rows.enqueue(job).await.expect("enqueued").job.id
    }

    fn row(&self, id: Uuid) -> Job {
        self.rows
            .jobs()
            .into_iter()
            .find(|job| job.id == id)
            .expect("job row")
    }
}

impl JobStore for SlowClaimStore {
    async fn enqueue(&self, job: NewJob) -> Result<EnqueueOutcome, StoreError> {
        if self.failing_enqueues.load(Ordering::SeqCst) > 0 {
            self.failing_enqueues.fetch_sub(1, Ordering::SeqCst);
            return Err(StoreError::Timeout(CALL_TIMEOUT));
        }
        self.rows.enqueue(job).await
    }

    async fn claim_with_key_limit<'a>(
        &'a self,
        worker_id: &'a str,
        job_types: &'a [&'a str],
        now: Timestamp,
        lease_for: Duration,
        max_per_key: Option<NonZeroU32>,
    ) -> Result<Option<ClaimedJob>, StoreError> {
        self.claims_sent.fetch_add(1, Ordering::SeqCst);
        let mut delays = self.claim_delays.lock().await;
        if let Some(delay) = delays.pop_front() {
            tokio::time::sleep(delay).await;
        }
        let claimed = self
            .rows
            .claim_with_key_limit(worker_id, job_types, now, lease_for, max_per_key)
            .await?;
        if let Some(job) = &claimed {
            lock(&self.commits).push((job.id, Instant::now()));
        }
        Ok(claimed)
    }

    async fn complete<'a>(
        &'a self,
        lease: &'a JobLease,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        self.rows.complete(lease, now).await
    }

    async fn record_failure<'a>(
        &'a self,
        lease: &'a JobLease,
        retryable: bool,
        retry_at: Timestamp,
        error: &'a str,
        now: Timestamp,
    ) -> Result<Option<FailureDisposition>, StoreError> {
        self.rows
            .record_failure(lease, retryable, retry_at, error, now)
            .await
    }

    async fn cancellation_requested(&self, job_id: Uuid) -> Result<bool, StoreError> {
        self.rows.cancellation_requested(job_id).await
    }

    async fn completed_by<'a>(&'a self, lease: &'a JobLease) -> Result<bool, StoreError> {
        self.rows.completed_by(lease).await
    }

    async fn request_cancellation(&self, job_id: Uuid, now: Timestamp) -> Result<bool, StoreError> {
        self.rows.request_cancellation(job_id, now).await
    }

    async fn cancel<'a>(&'a self, lease: &'a JobLease, now: Timestamp) -> Result<bool, StoreError> {
        self.rows.cancel(lease, now).await
    }

    async fn heartbeat<'a>(
        &'a self,
        lease: &'a JobLease,
        lease_for: Duration,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        self.rows.heartbeat(lease, lease_for, now).await
    }

    async fn release<'a>(
        &'a self,
        lease: &'a JobLease,
        run_after: Timestamp,
        reason: ReleaseReason,
        now: Timestamp,
    ) -> Result<Option<FailureDisposition>, StoreError> {
        self.rows.release(lease, run_after, reason, now).await
    }

    async fn oldest_pending_age<'a>(
        &'a self,
        job_types: &'a [&'a str],
        now: Timestamp,
    ) -> Result<Duration, StoreError> {
        if self.stall_samples.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        self.rows.oldest_pending_age(job_types, now).await
    }

    async fn queue_depth<'a>(&'a self, job_types: &'a [&'a str]) -> Result<QueueDepth, StoreError> {
        self.rows.queue_depth(job_types).await
    }

    async fn ready(&self) -> Result<(), StoreError> {
        self.rows.ready().await
    }
}

/// Succeeds at once and records the attempt number and start time of every run.
#[derive(Default)]
struct RecordingHandler {
    runs: Mutex<Vec<(u32, Instant)>>,
}

impl JobHandler for RecordingHandler {
    fn job_types(&self) -> &'static [&'static str] {
        &["test.job"]
    }

    async fn handle(
        &self,
        job: &ClaimedJob,
        _cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        lock(&self.runs).push((job.attempts, Instant::now()));
        Ok(())
    }
}

/// Returns a retryable error as soon as its attempt is cancelled.
struct StopsWhenCancelled;

impl JobHandler for StopsWhenCancelled {
    fn job_types(&self) -> &'static [&'static str] {
        &["test.job"]
    }

    async fn handle(
        &self,
        _job: &ClaimedJob,
        cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        cancellation.cancelled().await;
        Err(JobError::retryable("stopped by shutdown"))
    }
}

fn slow_store_config() -> WorkerConfig {
    WorkerConfig {
        poll_interval: Duration::from_millis(250),
        lease_duration: LEASE,
        store_call_timeout: CALL_TIMEOUT,
        queue_sample_interval: Duration::from_secs(15),
        ..test_config()
    }
}

fn slow_store_runner<H: JobHandler>(
    store: &Arc<SlowClaimStore>,
    handler: &Arc<H>,
    clock: SimClock,
    concurrency: usize,
) -> WorkerRunner<H, SlowClaimStore, SimClock> {
    WorkerRunner::new(
        Arc::<SlowClaimStore>::clone(store),
        Arc::<H>::clone(handler),
        WorkerConfig {
            concurrency,
            ..slow_store_config()
        },
    )
    .expect("valid runner")
    .with_clock(clock)
}

#[tokio::test(start_paused = true)]
async fn a_claim_that_commits_after_its_timeout_still_runs_the_last_attempt() {
    let clock = SimClock::from_seed(45);
    let store = Arc::new(SlowClaimStore::with_claim_delays([Duration::from_secs(12)]));
    let id = store.enqueue_with_one_attempt(&clock).await;
    let handler = Arc::new(RecordingHandler::default());
    let shutdown = ShutdownToken::new(Duration::from_secs(1));
    let runner = slow_store_runner(&store, &handler, clock, 1);
    let health = runner.store_health();
    let sent_at = Instant::now();
    let task = tokio::spawn(runner.run(shutdown.clone()));

    tokio::time::sleep(CALL_TIMEOUT + Duration::from_millis(1)).await;
    assert!(!health.is_healthy(), "the timeout turns the worker red");
    tokio::time::sleep(LEASE * 2).await;
    shutdown.trigger();
    task.await.expect("runner task").expect("clean shutdown");

    let commits = lock(&store.commits).clone();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0].0, id);
    assert!(
        commits[0].1 > sent_at + CALL_TIMEOUT,
        "the claim that took the job committed after its timeout"
    );
    let row = store.row(id);
    let runs = lock(&handler.runs).clone();
    assert_eq!(
        (row.status, runs.len()),
        (JobStatus::Succeeded, 1),
        "last error: {:?}",
        row.last_error
    );
    assert!(runs[0].1 < sent_at + LEASE, "ran before the lease expired");
}

#[tokio::test(start_paused = true)]
async fn a_late_claim_starts_its_job_while_queue_samples_hang() {
    let clock = SimClock::from_seed(46);
    let store = Arc::new(SlowClaimStore::with_claim_delays([Duration::from_secs(17)]));
    let id = store.enqueue_with_one_attempt(&clock).await;
    let handler = Arc::new(RecordingHandler::default());
    let shutdown = ShutdownToken::new(Duration::from_secs(1));
    let task = tokio::spawn(slow_store_runner(&store, &handler, clock, 1).run(shutdown.clone()));

    tokio::time::sleep(Duration::from_secs(1)).await;
    store.stall_samples.store(true, Ordering::SeqCst);
    tokio::time::sleep(LEASE).await;
    shutdown.trigger();
    task.await.expect("runner task").expect("clean shutdown");

    assert_eq!(store.row(id).status, JobStatus::Succeeded);
}

#[tokio::test(start_paused = true)]
async fn a_late_claim_with_less_than_one_renewal_interval_left_is_claimed_again() {
    let clock = SimClock::from_seed(47);
    let left = LEASE / 4;
    let store = Arc::new(SlowClaimStore::with_claim_delays([LEASE - left]));
    let id = store.enqueue_with_one_attempt(&clock).await;
    let handler = Arc::new(RecordingHandler::default());
    let shutdown = ShutdownToken::new(Duration::from_secs(1));
    let sent_at = Instant::now();
    let task = tokio::spawn(slow_store_runner(&store, &handler, clock, 1).run(shutdown.clone()));

    tokio::time::sleep(LEASE * 2).await;
    shutdown.trigger();
    task.await.expect("runner task").expect("clean shutdown");

    assert_eq!(
        lock(&store.commits).len(),
        2,
        "the job was given back and claimed again"
    );
    let runs = lock(&handler.runs).clone();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].0, 1, "giving the job back kept its only attempt");
    assert!(runs[0].1 < sent_at + LEASE);
    assert_eq!(store.row(id).status, JobStatus::Succeeded);
}

#[tokio::test(start_paused = true)]
async fn a_claim_that_commits_during_shutdown_after_its_timeout_is_released() {
    let clock = SimClock::from_seed(48);
    let store = Arc::new(SlowClaimStore::with_claim_delays([Duration::from_secs(12)]));
    let id = store.enqueue_with_one_attempt(&clock).await;
    let handler = Arc::new(RecordingHandler::default());
    let shutdown = ShutdownToken::new(Duration::from_secs(30));
    let task = tokio::spawn(slow_store_runner(&store, &handler, clock, 1).run(shutdown.clone()));

    tokio::time::sleep(Duration::from_secs(8)).await;
    shutdown.trigger();
    task.await.expect("runner task").expect("clean shutdown");

    assert_eq!(lock(&store.commits).len(), 1, "the claim committed");
    assert!(lock(&handler.runs).is_empty());
    let row = store.row(id);
    assert_eq!((row.status, row.attempts), (JobStatus::Pending, 0));
}

#[tokio::test(start_paused = true)]
async fn a_claim_that_never_returns_blocks_neither_attempts_nor_shutdown() {
    let clock = SimClock::from_seed(49);
    let store = Arc::new(SlowClaimStore::with_claim_delays([
        Duration::ZERO,
        Duration::ZERO,
        FOREVER,
    ]));
    let finished = store.enqueue_with_one_attempt(&clock).await;
    let handler = Arc::new(BlockingHandler::default());
    let shutdown = ShutdownToken::new(Duration::from_secs(30));
    let task = tokio::spawn(slow_store_runner(&store, &handler, clock, 2).run(shutdown.clone()));

    tokio::time::sleep(LEASE / 2).await;
    handler.release.notify_one();
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert_eq!(store.row(finished).status, JobStatus::Succeeded);
    tokio::time::sleep(LEASE * 3).await;
    assert_eq!(
        store.claims_sent.load(Ordering::SeqCst),
        3,
        "no claim starts while one is in flight"
    );

    let triggered = Instant::now();
    shutdown.trigger();
    task.await.expect("runner task").expect("clean shutdown");
    assert!(triggered.elapsed() <= Duration::from_secs(30));
}

#[tokio::test(start_paused = true)]
async fn a_claim_in_flight_at_shutdown_does_not_delay_the_cancellation_of_attempts() {
    let clock = SimClock::from_seed(50);
    let store = Arc::new(SlowClaimStore::with_claim_delays([Duration::ZERO, FOREVER]));
    let id = store.enqueue_with_one_attempt(&clock).await;
    let handler = Arc::new(StopsWhenCancelled);
    let shutdown = ShutdownToken::new(Duration::from_secs(30));
    let task = tokio::spawn(slow_store_runner(&store, &handler, clock, 2).run(shutdown.clone()));

    tokio::time::sleep(CALL_TIMEOUT / 2).await;
    assert_eq!(store.row(id).status, JobStatus::Running);
    shutdown.trigger();
    tokio::time::sleep(Duration::from_millis(1)).await;
    let row = store.row(id);
    assert_eq!((row.status, row.attempts), (JobStatus::Pending, 0));
    task.await.expect("runner task").expect("clean shutdown");
}
