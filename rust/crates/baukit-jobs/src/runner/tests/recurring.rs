use baukit_test::SimClock;

use super::{late_claim::SlowClaimStore, *};
use crate::{FixedUtcInterval, MemoryJobStore};

const CHAIN: &str = "recurring.job";
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
const LEASE: Duration = Duration::from_secs(60);
const SAMPLE: Duration = Duration::from_secs(15);

struct ChainHandler {
    runs: Mutex<Vec<String>>,
    succeeds: bool,
}

impl ChainHandler {
    fn new(succeeds: bool) -> Arc<Self> {
        Arc::new(Self {
            runs: Mutex::default(),
            succeeds,
        })
    }
}

impl JobHandler for ChainHandler {
    fn job_types(&self) -> &'static [&'static str] {
        &[CHAIN]
    }

    async fn handle(
        &self,
        job: &ClaimedJob,
        _cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        let slot = job.idempotency_key.clone().unwrap_or_default();
        lock(&self.runs).push(slot);
        if self.succeeds {
            Ok(())
        } else {
            Err(JobError::permanent("purge failed"))
        }
    }
}

fn noon() -> SimClock {
    SimClock::starting_at("2026-03-01T12:00:00Z".parse().expect("time"))
}

fn one_attempt_a_day() -> RecurringJob {
    RecurringJob::new(CHAIN, FixedUtcInterval::new(DAY).expect("interval"), 1)
}

fn runner<S: JobStore>(
    store: &Arc<S>,
    handler: &Arc<ChainHandler>,
    clock: SimClock,
    worker_id: &str,
) -> WorkerRunner<ChainHandler, S, SimClock> {
    let config = WorkerConfig {
        worker_id: worker_id.to_owned(),
        poll_interval: Duration::from_secs(1),
        idle_poll_max: Duration::from_secs(1),
        lease_duration: LEASE,
        queue_sample_interval: SAMPLE,
        ..test_config()
    };
    WorkerRunner::new(
        Arc::<S>::clone(store),
        Arc::<ChainHandler>::clone(handler),
        config,
    )
    .expect("valid runner")
    .with_clock(clock)
    .with_recurring(one_attempt_a_day())
    .expect("declared type")
}

async fn run_for<S: JobStore>(
    workers: impl IntoIterator<Item = WorkerRunner<ChainHandler, S, SimClock>>,
    time: Duration,
) {
    let shutdown = ShutdownToken::new(Duration::from_secs(1));
    let tasks: Vec<_> = workers
        .into_iter()
        .map(|worker| tokio::spawn(worker.run(shutdown.clone())))
        .collect();
    tokio::time::sleep(time).await;
    shutdown.trigger();
    for task in tasks {
        task.await.expect("runner task").expect("clean shutdown");
    }
}

fn rows(store: &MemoryJobStore) -> Vec<(String, JobStatus)> {
    let mut rows: Vec<_> = store
        .jobs()
        .into_iter()
        .map(|job| (job.run_after.to_string(), job.status))
        .collect();
    rows.sort_by(|left, right| left.0.cmp(&right.0));
    rows
}

fn today(status: JobStatus) -> (String, JobStatus) {
    ("2026-03-01T00:00:00Z".to_owned(), status)
}

fn tomorrow(status: JobStatus) -> (String, JobStatus) {
    ("2026-03-02T00:00:00Z".to_owned(), status)
}

async fn enqueue_today(store: &MemoryJobStore, clock: &SimClock) -> Job {
    one_attempt_a_day()
        .enqueue_initial(store, clock.now())
        .await
        .expect("enqueue")
        .job
}

#[tokio::test(start_paused = true)]
async fn the_chain_goes_on_after_a_worker_dies_on_the_last_attempt() {
    let clock = noon();
    let store = Arc::new(MemoryJobStore::new());
    enqueue_today(&store, &clock).await;
    store
        .claim("dead-worker", &[CHAIN], clock.now(), LEASE)
        .await
        .expect("claim")
        .expect("today is due");
    let restarted = enqueue_today(&store, &clock).await;
    assert_eq!(restarted.status, JobStatus::Running);
    let handler = ChainHandler::new(true);

    run_for([runner(&store, &handler, clock, "a")], LEASE + SAMPLE * 2).await;

    assert_eq!(
        rows(&store),
        [today(JobStatus::Failed), tomorrow(JobStatus::Pending)]
    );
    assert!(lock(&handler.runs).is_empty());
}

#[tokio::test(start_paused = true)]
async fn the_chain_goes_on_after_the_next_slot_was_not_stored() {
    let clock = noon();
    let store = Arc::new(SlowClaimStore::default());
    enqueue_today(&store.rows, &clock).await;
    store.failing_enqueues.store(2, Ordering::SeqCst);
    let handler = ChainHandler::new(false);

    run_for([runner(&store, &handler, clock, "a")], SAMPLE * 3).await;

    assert_eq!(
        rows(&store.rows),
        [today(JobStatus::Failed), tomorrow(JobStatus::Pending)]
    );
}

#[tokio::test(start_paused = true)]
async fn a_finished_and_purged_slot_does_not_run_again() {
    let clock = noon();
    let store = Arc::new(MemoryJobStore::new());
    let finished = enqueue_today(&store, &clock).await;
    assert!(store.delete(finished.id));
    let handler = ChainHandler::new(true);

    run_for([runner(&store, &handler, clock, "a")], SAMPLE * 2).await;

    assert!(lock(&handler.runs).is_empty());
    assert_eq!(rows(&store), [tomorrow(JobStatus::Pending)]);
}

#[tokio::test(start_paused = true)]
async fn replicas_that_resume_together_store_one_row_for_a_slot() {
    let clock = noon();
    let store = Arc::new(MemoryJobStore::new());
    let handler = ChainHandler::new(true);

    run_for(
        ["a", "b", "c"].map(|worker| runner(&store, &handler, clock, worker)),
        SAMPLE * 2,
    )
    .await;

    assert_eq!(rows(&store), [tomorrow(JobStatus::Pending)]);
}

#[tokio::test(start_paused = true)]
async fn a_cancelled_slot_does_not_end_the_chain() {
    let clock = noon();
    let store = Arc::new(MemoryJobStore::new());
    let job = enqueue_today(&store, &clock).await;
    store
        .request_cancellation(job.id, clock.now())
        .await
        .expect("cancel");
    let handler = ChainHandler::new(true);

    run_for([runner(&store, &handler, clock, "a")], SAMPLE * 2).await;

    assert!(lock(&handler.runs).is_empty());
    assert_eq!(
        rows(&store),
        [today(JobStatus::Cancelled), tomorrow(JobStatus::Pending)]
    );
}

#[tokio::test(start_paused = true)]
async fn enqueue_initial_skips_a_cancelled_slot() {
    let clock = noon();
    let store = MemoryJobStore::new();
    let job = enqueue_today(&store, &clock).await;
    store
        .request_cancellation(job.id, clock.now())
        .await
        .expect("cancel");

    let next = enqueue_today(&store, &clock).await;

    assert_eq!(next.status, JobStatus::Pending);
    assert_eq!(
        rows(&store),
        [today(JobStatus::Cancelled), tomorrow(JobStatus::Pending)]
    );
}
