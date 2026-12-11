use super::*;

const WAIT: Duration = Duration::from_secs(5);

/// The first attempt waits for a second one to start, then fails with a
/// retryable error that stops the worker. Later attempts stop when cancelled.
#[derive(Default)]
struct PoisoningHandler {
    started: AtomicUsize,
    second_started: Notify,
}

impl JobHandler for PoisoningHandler {
    fn job_types(&self) -> &'static [&'static str] {
        &["test.job"]
    }

    fn handle<'a>(
        &'a self,
        _job: &'a ClaimedJob,
        cancellation: JobCancellation,
    ) -> impl Future<Output = Result<(), JobError>> + Send {
        Box::pin(async move {
            if self.started.fetch_add(1, Ordering::SeqCst) > 0 {
                self.second_started.notify_one();
                cancellation.cancelled().await;
                return Err(JobError::retryable("stopped by drain"));
            }
            self.second_started.notified().await;
            Err(JobError::retryable("native parse timed out").stopping_worker())
        })
    }
}

struct CooperativeHandler;

impl JobHandler for CooperativeHandler {
    fn job_types(&self) -> &'static [&'static str] {
        &["test.job"]
    }

    fn handle<'a>(
        &'a self,
        _job: &'a ClaimedJob,
        cancellation: JobCancellation,
    ) -> impl Future<Output = Result<(), JobError>> + Send {
        Box::pin(async move {
            cancellation.cancelled().await;
            Err(JobError::retryable("stopped by shutdown"))
        })
    }
}

/// Full jitter scales `retry_initial` by the fraction, so a fixed 1.0 gives the whole base delay.
struct FullJitter;

impl Rng for FullJitter {

    fn next_u64(&mut self) -> u64 {

        0

    }

    fn next_fraction(&mut self) -> f64 {
        1.0
    }
}

fn runner<H: JobHandler>(
    store: &Arc<FakeStore>,
    handler: Arc<H>,
    concurrency: usize,
) -> WorkerRunner<H, FakeStore> {
    WorkerRunner::new(
        Arc::<FakeStore>::clone(store),
        handler,
        WorkerConfig {
            concurrency,
            ..test_config()
        },
    )
    .expect("valid runner")
    .with_jitter(FullJitter)
}

#[test]
fn the_stop_flag_is_off_unless_set_and_kept_by_every_kind() {
    assert!(!JobError::retryable("x").stops_worker());
    assert!(JobError::retryable("x").stopping_worker().stops_worker());
    assert!(JobError::permanent("x").stopping_worker().stops_worker());
    let deferred = JobError::deferred("x", Duration::from_secs(1)).stopping_worker();
    assert!(deferred.stops_worker());
    assert_eq!(deferred.deferral(), Some(Duration::from_secs(1)));
}

#[tokio::test]
async fn a_stopping_retryable_error_is_counted_then_the_worker_drains_and_stops() {
    let store = Arc::new(FakeStore::with_jobs(3));
    let shutdown = ShutdownToken::new(Duration::from_secs(1));
    let task = tokio::spawn(
        runner(&store, Arc::new(PoisoningHandler::default()), 2).run(shutdown.clone()),
    );

    tokio::time::timeout(WAIT, task)
        .await
        .expect("the runner stops without a shutdown trigger")
        .expect("runner task")
        .expect("clean stop");

    assert!(!shutdown.is_cancelled());
    assert_eq!(
        store.retried.load(Ordering::SeqCst),
        1,
        "the attempt is counted"
    );
    let delay = lock(&store.recorded_retry_delay).expect("a retry time");
    assert!(delay > SignedDuration::ZERO, "the retry backs off");
    assert_eq!(
        store.releases(),
        vec![Release {
            reason: ReleaseReason::Shutdown,
            delay: SignedDuration::ZERO,
        }],
        "the other attempt is released as on shutdown"
    );
    assert_eq!(store.remaining(), 1, "nothing is claimed after the stop");
}

#[tokio::test]
async fn a_plain_retryable_error_during_drain_is_still_released() {
    let store = Arc::new(FakeStore::with_jobs(1));
    let shutdown = ShutdownToken::new(Duration::from_secs(1));
    let task = tokio::spawn(runner(&store, Arc::new(CooperativeHandler), 1).run(shutdown.clone()));
    tokio::time::timeout(WAIT, async {
        while store.remaining() > 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the job is claimed");

    shutdown.trigger();
    task.await.expect("runner task").expect("clean drain");

    assert_eq!(store.retried.load(Ordering::SeqCst), 0);
    assert_eq!(store.releases().len(), 1);
    assert_eq!(store.releases()[0].reason, ReleaseReason::Shutdown);
}
