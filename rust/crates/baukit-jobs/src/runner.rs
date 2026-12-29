use std::{
    future::Future,
    num::NonZeroU32,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use baukit_runtime::{ShutdownToken, join_failure};
use tokio::{
    task::{JoinError, JoinSet},
    time::Instant,
};
use tokio_util::sync::CancellationToken;
use tracing::Instrument as _;
use uuid::Uuid;

use baukit_core::clock::{Clock, SystemClock};
use baukit_resilience::Rng;

use crate::{
    ClaimedJob, JobError, JobLease, JobStore, JobWakeup, PostgresJobStore, RecurringJob,
    ReleaseReason, RunnerError, StoreError, metrics,
};

mod attempt;
mod backoff;
mod claim;
mod config;

use attempt::{AttemptContext, lease_outlasts_first_renewal, process_claimed_job};
pub use backoff::StoreHealth;
use backoff::{IdleBackoff, SharedJitter, StoreBackoff};
use claim::{ClaimInFlight, ClaimTask};
use config::validate_config;

/// Product-owned dispatch and processing for static job types.
pub trait JobHandler: Send + Sync + 'static {
    /// Returns every supported static job identifier.
    ///
    /// These values become the bounded `job_kind` metric label set. They must never
    /// be derived from payload data or runtime configuration.
    fn job_types(&self) -> &'static [&'static str];

    /// Whether an attempt of `job_type` runs to its end after a cancellation request.
    ///
    /// By default the runner drops the attempt. Return `true` for work that cannot be undone, so
    /// that an effect which happened during the request is still recorded, for example with
    /// [`crate::PostgresJobStore::complete_lease_despite_cancellation_in_transaction`]. A handler
    /// that wraps another forwards this method.
    fn finishes_despite_cancellation(&self, job_type: &str) -> bool {
        let _ = job_type;
        false
    }

    /// Handles one claimed job.
    ///
    /// A panic here ends only this attempt. The runner records it like a retryable error with the
    /// text `panicked`, also while the worker shuts down. The handler serves the next jobs, so a
    /// handler that a panic can leave unusable, for example with a poisoned lock, returns
    /// [`JobError::stopping_worker`] when it finds itself in that state.
    ///
    /// The future is dropped on timeout or durable cancellation before the runner
    /// records the outcome, unless [`Self::finishes_despite_cancellation`] keeps it running.
    /// Long-running integrations can observe `cancellation` to stop their own child work.
    fn handle<'a>(
        &'a self,
        job: &'a ClaimedJob,
        cancellation: JobCancellation,
    ) -> impl Future<Output = Result<(), JobError>> + Send;
}

/// Cooperative cancellation signal scoped to one job attempt.
#[derive(Clone, Debug)]
pub struct JobCancellation {
    token: CancellationToken,
    lease: Arc<JobLease>,
    completed_in_transaction: Arc<AtomicBool>,
}

impl JobCancellation {
    /// A cancellation for `lease` that no runner drains, for calling
    /// [`JobHandler::handle`] directly in a test.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub fn detached(lease: JobLease) -> Self {
        Self::new(lease, &CancellationToken::new())
    }

    fn new(lease: JobLease, drain: &CancellationToken) -> Self {
        Self {
            token: drain.child_token(),
            lease: Arc::new(lease),
            completed_in_transaction: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Returns the lease owner required by `PostgresJobStore::complete_lease_in_transaction`.
    pub fn worker_id(&self) -> &str {
        &self.lease.worker_id
    }

    /// Returns this attempt's lease for `PostgresJobStore::complete_lease_in_transaction`.
    pub fn lease(&self) -> &JobLease {
        &self.lease
    }

    /// Reports that the handler committed its result and successful job transition together.
    ///
    /// Call this only after the transaction containing `complete_lease_in_transaction`
    /// commits successfully, and return success immediately afterward. The runner
    /// then records success without attempting a second completion transition.
    pub fn mark_completed_in_transaction(&self) {
        self.completed_in_transaction.store(true, Ordering::Release);
    }

    /// Returns whether this attempt is over without success: timeout, cancellation, a lost lease,
    /// worker shutdown, or an error or deferral the handler returned. Work the handler spawned
    /// keeps a clone to learn that it must stop.
    pub fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }

    /// Waits until [`Self::is_cancelled`] is true.
    pub async fn cancelled(&self) {
        self.token.cancelled().await;
    }

    fn cancel(&self) {
        self.token.cancel();
    }

    fn was_completed_in_transaction(&self) -> bool {
        self.completed_in_transaction.load(Ordering::Acquire)
    }
}

/// Tuning for [`WorkerRunner`].
#[derive(Clone, Debug)]
pub struct WorkerConfig {
    /// Stable identifier written into leases.
    pub worker_id: String,
    /// Static queue identifier used for telemetry.
    pub queue: &'static str,
    /// Maximum number of concurrently running attempts. Keep it below the size of the
    /// connection pool. A handler can hold a connection while it runs, and the runner needs one
    /// to renew leases.
    pub concurrency: usize,
    /// First delay after an empty claim or a store error. Empty claims double
    /// it up to [`Self::idle_poll_max`]; a claim or a wake-up resets it.
    pub poll_interval: Duration,
    /// Longest delay between claims while the queue stays empty.
    pub idle_poll_max: Duration,
    /// Duration of a claimed job lease. Running attempts renew it every third of this.
    pub lease_duration: Duration,
    /// Maximum execution time for one attempt.
    pub job_timeout: Duration,
    /// Frequency at which running attempts check durable cancellation.
    pub cancellation_poll_interval: Duration,
    /// Full-jitter retry bound for the first failed attempt; it doubles per attempt.
    pub retry_initial: Duration,
    /// Upper bound for the full-jitter retry delay.
    pub retry_max: Duration,
    /// Running jobs allowed per [`crate::NewJob::concurrency_key`]. `None`
    /// leaves keys unlimited; jobs without a key are never limited.
    pub max_per_key: Option<NonZeroU32>,
    /// Deferrals per job that do not consume an attempt; later deferrals do.
    pub max_deferrals: u32,
    /// Interval between queue age and depth samples.
    pub queue_sample_interval: Duration,
    /// Time kept before the shutdown drain deadline to release attempts still running, at most
    /// half of the drain timeout.
    pub release_reserve: Duration,
    /// Upper bound for each claim and queue sample in the runner loop. A call
    /// that takes longer counts as a store error. The claim stays in flight, and
    /// the runner starts no other claim until it has the result of that one.
    pub store_call_timeout: Duration,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            worker_id: format!("worker-{}", Uuid::now_v7()),
            queue: "default",
            concurrency: 4,
            poll_interval: Duration::from_millis(250),
            idle_poll_max: Duration::from_secs(5),
            lease_duration: Duration::from_secs(60),
            job_timeout: Duration::from_secs(10 * 60),
            cancellation_poll_interval: Duration::from_secs(2),
            retry_initial: Duration::from_secs(1),
            retry_max: Duration::from_secs(5 * 60),
            max_per_key: None,
            max_deferrals: 100,
            queue_sample_interval: Duration::from_secs(15),
            release_reserve: Duration::from_secs(5),
            store_call_timeout: Duration::from_secs(5),
        }
    }
}

/// Concurrent durable worker loop over one store and one handler.
///
/// A handler that serves several job types dispatches on
/// [`ClaimedJob::job_type`] itself, for example with an enum.
pub struct WorkerRunner<H, S = PostgresJobStore, C = SystemClock> {
    store: Arc<S>,
    clock: C,
    handler: Arc<H>,
    config: WorkerConfig,
    health: StoreHealth,
    jitter: SharedJitter,
    recurring: Vec<RecurringJob>,
    wakeup: Option<JobWakeup>,
}

impl<H, S, C: Clone> Clone for WorkerRunner<H, S, C> {
    fn clone(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            clock: self.clock.clone(),
            handler: Arc::clone(&self.handler),
            config: self.config.clone(),
            health: self.health.clone(),
            jitter: self.jitter.clone(),
            recurring: self.recurring.clone(),
            wakeup: self.wakeup.clone(),
        }
    }
}

enum ClaimError {
    Store(StoreError),
    Fatal(RunnerError),
}

impl<H: JobHandler, S: JobStore> WorkerRunner<H, S> {
    /// Validates configuration, registers zero-valued worker metrics, and creates a runner.
    ///
    /// # Errors
    ///
    /// [`RunnerError::InvalidConfig`] for an empty worker id or queue, zero concurrency or
    /// duration, `retry_initial` above `retry_max`, a lease shorter than one second, or empty
    /// or duplicate job types.
    pub fn new(store: Arc<S>, handler: Arc<H>, config: WorkerConfig) -> Result<Self, RunnerError> {
        validate_config(&config, handler.job_types())?;
        metrics::initialize(handler.job_types(), config.queue);
        Ok(Self {
            store,
            clock: SystemClock,
            handler,
            config,
            health: StoreHealth::new(),
            jitter: SharedJitter::from_entropy(),
            recurring: Vec::new(),
            wakeup: None,
        })
    }
}

impl<H: JobHandler, S: JobStore, C: Clock + Clone> WorkerRunner<H, S, C> {
    /// Reads claim, lease, retry and recurring-slot times from `clock`.
    #[must_use]
    pub fn with_clock<D: Clock + Clone>(self, clock: D) -> WorkerRunner<H, S, D> {
        WorkerRunner {
            store: self.store,
            clock,
            handler: self.handler,
            config: self.config,
            health: self.health,
            jitter: self.jitter,
            recurring: self.recurring,
            wakeup: self.wakeup,
        }
    }

    /// Replaces the random source for retry and store-error backoff.
    #[must_use]
    pub fn with_jitter(mut self, source: impl Rng + 'static) -> Self {
        self.jitter = SharedJitter::new(source);
        self
    }

    /// Claims as soon as `wakeup` fires instead of after the idle delay.
    ///
    /// Pair it with [`crate::spawn_enqueue_listener`] for `LISTEN job_enqueued`.
    #[must_use]
    pub fn with_wakeup(mut self, wakeup: JobWakeup) -> Self {
        self.wakeup = Some(wakeup);
        self
    }

    /// Keeps the chain of `job` going whatever ends one of its slots.
    ///
    /// The runner enqueues the next slot when one fails for good. At every
    /// [`WorkerConfig::queue_sample_interval`] it also enqueues the next slot if no row of the
    /// type is pending or running, for example after a lease expired on the last attempt. To end
    /// a chain, stop registering the job.
    ///
    /// # Errors
    ///
    /// [`RunnerError::InvalidConfig`] when the handler does not declare the
    /// job type or it is already registered.
    pub fn with_recurring(mut self, job: RecurringJob) -> Result<Self, RunnerError> {
        if !self.handler.job_types().contains(&job.job_type()) {
            return Err(RunnerError::InvalidConfig(format!(
                "recurring job type `{}` is not declared by the handler",
                job.job_type()
            )));
        }
        if self
            .recurring
            .iter()
            .any(|known| known.job_type() == job.job_type())
        {
            return Err(RunnerError::InvalidConfig(format!(
                "recurring job type `{}` is registered twice",
                job.job_type()
            )));
        }
        self.recurring.push(job);
        Ok(self)
    }

    /// Probes the store's claim-query shape for operations readiness.
    ///
    /// # Errors
    ///
    /// Whatever the store's [`JobStore::ready`] returns. [`PostgresJobStore`](crate::PostgresJobStore)
    /// returns [`crate::StoreError::Database`] when the probe query fails and
    /// [`crate::StoreError::Task`] when its owned task panics or is aborted.
    pub async fn ready(&self) -> Result<(), crate::StoreError> {
        self.store.ready().await
    }

    /// Returns the store health signal [`Self::run`] updates.
    ///
    /// Take it before calling `run`, which consumes the runner.
    #[must_use]
    pub fn store_health(&self) -> StoreHealth {
        self.health.clone()
    }

    /// Claims and executes jobs until process shutdown begins.
    ///
    /// Every claim passes the handler's [`JobHandler::job_types`], so the runner
    /// never claims a job type its handler does not declare.
    ///
    /// Store errors inside the loop are logged, flip [`Self::store_health`] to
    /// unhealthy and are retried with jittered backoff capped at 30 s. A claim
    /// that outlives [`WorkerConfig::store_call_timeout`] stays in flight, and its
    /// job runs once it commits. A lost
    /// lease is a per-job warning. Running attempts are never aborted because
    /// of a store error.
    ///
    /// After shutdown begins the runner stops claiming, releases a claim that
    /// commits after that point, and cancels every attempt's
    /// [`JobCancellation`]. It waits for attempts until
    /// [`WorkerConfig::release_reserve`] before the [`ShutdownToken`] deadline,
    /// then drops the handlers still running and releases their jobs to pending
    /// without consuming an attempt. A retryable failure returned during drain
    /// is released the same way. A panic of the handler never ends the run, see
    /// [`JobHandler::handle`]. A handler error built with
    /// [`JobError::stopping_worker`] starts the same drain once its attempt
    /// is recorded, and `run` then returns `Ok(())`.
    ///
    /// # Errors
    ///
    /// [`RunnerError::Task`] when a claim task panics, the runner's own code in an attempt task
    /// panics or either task is aborted, and
    /// [`RunnerError::InvalidConfig`] when a retry deadline overflows the timestamp range.
    pub async fn run(self, shutdown: ShutdownToken) -> Result<(), RunnerError> {
        let context = Arc::new(AttemptContext {
            clock: self.clock.clone(),
            store: Arc::clone(&self.store),
            handler: Arc::clone(&self.handler),
            job_types: self.handler.job_types(),
            config: self.config.clone(),
            drain: CancellationToken::new(),
            release_now: CancellationToken::new(),
            jitter: self.jitter.clone(),
            recurring: self.recurring.clone(),
        });
        let mut running = JoinSet::new();
        let mut claim = ClaimInFlight::default();
        let mut backoff = StoreBackoff::new(self.config.poll_interval, self.jitter.clone());
        let mut idle = IdleBackoff::new(self.config.poll_interval, self.config.idle_poll_max);
        let mut next_sample = Instant::now();
        while !stopping(&shutdown, &context) {
            drain_finished(&mut running)?;
            let step = self
                .poll_store(
                    &mut claim,
                    &mut running,
                    &context,
                    &shutdown,
                    &mut next_sample,
                )
                .await;
            match step {
                Ok(claimed) => {
                    self.health.set(true);
                    backoff.reset();
                    if claimed {
                        idle.reset();
                    }
                    let delay = idle.next_delay();
                    if self
                        .wait_for_work(&mut claim, &mut running, &shutdown, delay)
                        .await?
                    {
                        idle.reset();
                    }
                }
                Err(ClaimError::Store(error)) => {
                    self.health.set(false);
                    let delay = backoff.next_delay();
                    tracing::error!(queue = self.config.queue, %error, retry_in_ms = delay.as_millis(), "worker store call failed");
                    self.wait_for_work(&mut claim, &mut running, &shutdown, delay)
                        .await?;
                }
                Err(ClaimError::Fatal(error)) => return Err(error),
            }
        }
        let release_at = release_deadline(&shutdown, &self.config);
        let ((), drained) = tokio::join!(
            release_late_claim(&context, claim, release_at),
            drain_attempts(running, &context, release_at),
        );
        drained
    }

    /// One round of store calls. Returns whether it claimed a job.
    ///
    /// A claim that finished since the last round goes first, because its lease is running and a
    /// queue sample can take until its timeout.
    async fn poll_store(
        &self,
        claim: &mut ClaimInFlight,
        running: &mut JoinSet<Result<(), RunnerError>>,
        context: &Arc<AttemptContext<H, S, C>>,
        shutdown: &ShutdownToken,
        next_sample: &mut Instant,
    ) -> Result<bool, ClaimError> {
        let claimed_late =
            claim.is_finished() && self.claim_one(claim, running, context, shutdown).await?;
        self.sample_queue_when_due(next_sample)
            .await
            .map_err(ClaimError::Store)?;
        let claimed = self
            .claim_available(claim, running, context, shutdown)
            .await?;
        Ok(claimed_late || claimed)
    }

    async fn sample_queue_when_due(&self, next_sample: &mut Instant) -> Result<(), StoreError> {
        if Instant::now() < *next_sample {
            return Ok(());
        }
        let job_types = self.handler.job_types();
        let limit = self.config.store_call_timeout;
        let age = bounded(
            limit,
            self.store.oldest_pending_age(job_types, self.clock.now()),
        )
        .await?;
        let depth = bounded(limit, self.store.queue_depth(job_types)).await?;
        metrics::set_queue_age(self.config.queue, age);
        metrics::set_queue_depth(self.config.queue, depth);
        *next_sample = Instant::now() + self.config.queue_sample_interval;
        self.resume_recurring().await;
        Ok(())
    }

    async fn resume_recurring(&self) {
        for recurring in &self.recurring {
            let job_kind = recurring.job_type();
            let resumed = recurring.resume(self.store.as_ref(), self.clock.now());
            match bounded(self.config.store_call_timeout, resumed).await {
                Ok(Some(outcome)) if outcome.created => {
                    tracing::warn!(job_id = %outcome.job.id, job_kind, "recurring chain had no waiting slot; enqueued the next one");
                }
                Ok(_) => {}
                Err(error) => {
                    tracing::error!(job_kind, %error, "recurring chain was not checked; the runner tries again at the next queue sample");
                }
            }
        }
    }

    async fn claim_available(
        &self,
        claim: &mut ClaimInFlight,
        running: &mut JoinSet<Result<(), RunnerError>>,
        context: &Arc<AttemptContext<H, S, C>>,
        shutdown: &ShutdownToken,
    ) -> Result<bool, ClaimError> {
        let mut claimed_any = false;
        while running.len() < self.config.concurrency
            && !stopping(shutdown, context)
            && self.claim_one(claim, running, context, shutdown).await?
        {
            claimed_any = true;
        }
        Ok(claimed_any)
    }

    /// Waits for the claim in flight, or a new one, and starts the job it leased. Returns whether
    /// it leased one. On a timeout or at shutdown the claim stays in `claim`.
    async fn claim_one(
        &self,
        claim: &mut ClaimInFlight,
        running: &mut JoinSet<Result<(), RunnerError>>,
        context: &Arc<AttemptContext<H, S, C>>,
        shutdown: &ShutdownToken,
    ) -> Result<bool, ClaimError> {
        let limit = self.config.store_call_timeout;
        let claimed = tokio::select! {
            biased;
            result = tokio::time::timeout(limit, claim.take_or_spawn(|| self.spawn_claim())) => {
                let result = result.map_err(|_| ClaimError::Store(StoreError::Timeout(limit)))?;
                claim_result(result)?
            }
            () = shutdown.cancelled() => return Ok(false),
        };
        let Some(job) = claimed else {
            return Ok(false);
        };
        if stopping(shutdown, context)
            || !lease_outlasts_first_renewal(&self.clock, &job, self.config.lease_duration)
        {
            release_claimed(context, &job).await;
            return Ok(true);
        }
        running.spawn(process_claimed_job(Arc::clone(context), job).in_current_span());
        Ok(true)
    }

    /// Waits for `delay`, a finished attempt, the result of the claim in flight, shutdown or a
    /// wake-up. Returns whether a wake-up ended the wait.
    async fn wait_for_work(
        &self,
        claim: &mut ClaimInFlight,
        running: &mut JoinSet<Result<(), RunnerError>>,
        shutdown: &ShutdownToken,
        delay: Duration,
    ) -> Result<bool, RunnerError> {
        let woken = async {
            match &self.wakeup {
                Some(wakeup) => wakeup.woken().await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = woken => return Ok(true),
            () = claim.finished() => {},
            result = wait_for_attempt_or_delay(running, shutdown, delay) => result?,
        }
        Ok(false)
    }

    fn spawn_claim(&self) -> ClaimTask {
        let store = Arc::clone(&self.store);
        let worker_id = self.config.worker_id.clone();
        let job_types = self.handler.job_types();
        let lease_duration = self.config.lease_duration;
        let max_per_key = self.config.max_per_key;
        let now = self.clock.now();
        // Jobs enqueued during this loop must not be claimed before their creation time.
        tokio::spawn(
            async move {
                store
                    .claim_with_key_limit(&worker_id, job_types, now, lease_duration, max_per_key)
                    .await
            }
            .in_current_span(),
        )
    }
}

async fn bounded<T>(
    limit: Duration,
    call: impl Future<Output = Result<T, StoreError>>,
) -> Result<T, StoreError> {
    tokio::time::timeout(limit, call)
        .await
        .map_err(|_| StoreError::Timeout(limit))?
}

fn claim_result(
    result: Result<Result<Option<ClaimedJob>, StoreError>, JoinError>,
) -> Result<Option<ClaimedJob>, ClaimError> {
    result
        .map_err(|error| ClaimError::Fatal(RunnerError::Task(error)))?
        .map_err(ClaimError::Store)
}

/// A claim that commits after shutdown began goes straight back to pending.
async fn release_late_claim<H, S: JobStore, C: Clock>(
    context: &AttemptContext<H, S, C>,
    mut claim: ClaimInFlight,
    release_at: Instant,
) {
    let Ok(claimed) = tokio::time::timeout_at(release_at, claim.take()).await else {
        tracing::warn!(
            "claim in flight at shutdown outlived the drain budget; its lease expiry recovers the job"
        );
        return;
    };
    match claimed {
        Some(Ok(Ok(Some(job)))) => release_claimed(context, &job).await,
        None | Some(Ok(Ok(None))) => {}
        Some(Ok(Err(error))) => tracing::warn!(%error, "claim in flight at shutdown failed"),
        Some(Err(error)) => {
            tracing::error!(
                ended = join_failure(&error),
                "claim task in flight at shutdown failed"
            );
        }
    }
}

/// Returns a claimed job that no handler ran to pending, with its attempt.
async fn release_claimed<H, S: JobStore, C: Clock>(
    context: &AttemptContext<H, S, C>,
    job: &ClaimedJob,
) {
    let now = context.clock.now();
    let lease = JobLease::of(job, context.config.worker_id.as_str());
    let release = context
        .store
        .release(&lease, now, ReleaseReason::Shutdown, now);
    match bounded(context.config.store_call_timeout, release).await {
        Ok(Some(_)) => {}
        Ok(None) => {
            tracing::warn!(job_id = %job.id, "claimed job was no longer owned when the worker released it");
        }
        Err(error) => {
            tracing::error!(job_id = %job.id, %error, "claimed job was not released; it is reclaimed after its lease");
        }
    }
}

async fn wait_for_attempt_or_delay(
    running: &mut JoinSet<Result<(), RunnerError>>,
    shutdown: &ShutdownToken,
    delay: Duration,
) -> Result<(), RunnerError> {
    if running.is_empty() {
        tokio::select! {
            () = shutdown.cancelled() => {},
            () = tokio::time::sleep(delay) => {},
        }
        return Ok(());
    }
    tokio::select! {
        () = shutdown.cancelled() => {},
        () = tokio::time::sleep(delay) => {},
        result = running.join_next() => {
            if let Some(result) = result {
                result??;
            }
        }
    }
    Ok(())
}

/// Whether process shutdown began or a handler asked the worker to stop.
fn stopping<H, S, C>(shutdown: &ShutdownToken, context: &AttemptContext<H, S, C>) -> bool {
    shutdown.is_cancelled() || context.drain.is_cancelled()
}

fn drain_finished(running: &mut JoinSet<Result<(), RunnerError>>) -> Result<(), RunnerError> {
    while let Some(result) = running.try_join_next() {
        result??;
    }
    Ok(())
}

fn release_deadline(shutdown: &ShutdownToken, config: &WorkerConfig) -> Instant {
    shutdown
        .deadline()
        .unwrap_or_else(|| Instant::now() + shutdown.drain_timeout())
        .checked_sub(config.release_reserve.min(shutdown.drain_timeout() / 2))
        .unwrap_or_else(Instant::now)
}

async fn drain_attempts<H, S, C>(
    mut running: JoinSet<Result<(), RunnerError>>,
    context: &AttemptContext<H, S, C>,
    release_at: Instant,
) -> Result<(), RunnerError> {
    context.drain.cancel();
    let mut first_error = None;
    loop {
        let next = tokio::select! {
            next = running.join_next() => next,
            () = tokio::time::sleep_until(release_at), if !context.release_now.is_cancelled() => {
                context.release_now.cancel();
                continue;
            }
        };
        let Some(result) = next else {
            break;
        };
        if let Err(error) = result.map_err(RunnerError::from).and_then(|result| result) {
            first_error.get_or_insert(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests;
