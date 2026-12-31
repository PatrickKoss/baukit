//! JobLease simulation: three worker slots and an API caller against `MemoryJobStore`, with
//! crashes, clock jumps past the lease and cancellation requests. Every store call that the
//! JobLease model names writes a trace line (`models/JobLease/README.md`), and the invariants
//! hold after every choice.

use std::{collections::BTreeMap, num::NonZeroU32, time::Duration};

use baukit_core::clock::Clock;
use baukit_jobs::{
    ClaimedJob, EnqueueOutcome, FailureDisposition, Job, JobLease, JobStatus, JobStore,
    MemoryJobStore, NewJob, QueueDepth, ReleaseReason, StoreError,
};
use baukit_sim::{
    SimConfig, SimContext, SimError, SimFailure, Simulation, Violation, ensure, run_env_seeds,
    run_seed,
};
use baukit_trace::TraceRecord;
use jiff::{SignedDuration, Timestamp};
use uuid::Uuid;

const MODEL: &str = "JobLease";
const JOB_TYPE: &str = "sim";
const JOBS: u64 = 2;
const MAX_ATTEMPTS: u32 = 3;
const LEASE: Duration = Duration::from_secs(30);
const SLOTS: [(&str, &str); 3] = [("w1", "w1/s1"), ("w1", "w1/s2"), ("w2", "w2/s3")];
const API: usize = SLOTS.len();
const DEFAULT_SEEDS: u64 = 200;
const RETRY_PERCENT: u64 = 70;
const CANCEL_PERCENT: u64 = 15;
const NOTICED_PERCENT: u64 = 50;
const STALE_BY: SignedDuration = SignedDuration::from_hours(1);

#[derive(Clone, Debug)]
struct Held {
    lease: JobLease,
    expires: Timestamp,
}

struct JobLeaseSim<S> {
    store: S,
    rows: MemoryJobStore,
    jobs: Vec<Uuid>,
    slots: [Option<Held>; SLOTS.len()],
    seen: BTreeMap<Uuid, (u32, JobStatus)>,
    /// Jobs with an accepted cancellation request, and the attempts they had then.
    cancelled: BTreeMap<Uuid, u32>,
}

impl<S: JobStore> JobLeaseSim<S> {
    fn new(store: S, rows: MemoryJobStore) -> Self {
        Self {
            store,
            rows,
            jobs: Vec::new(),
            slots: [None, None, None],
            seen: BTreeMap::new(),
            cancelled: BTreeMap::new(),
        }
    }

    fn row(&self, job: Uuid) -> Result<Job, Violation> {
        self.rows
            .jobs()
            .into_iter()
            .find(|row| row.id == job)
            .ok_or_else(|| Violation::new(format!("job {job} has no row")))
    }

    async fn claim(&mut self, slot: usize, context: &mut SimContext) -> Result<(), Violation> {
        let (worker, node) = slot_names(slot)?;
        let now = context.clock().now();
        let before = self.rows.jobs();
        let claimed = self
            .store
            .claim(worker, &[JOB_TYPE], now, LEASE)
            .await
            .map_err(|error| store_violation(&error))?;
        for row in self.rows.jobs() {
            let was_running = before
                .iter()
                .any(|old| old.id == row.id && old.status == JobStatus::Running);
            if was_running && matches!(row.status, JobStatus::Cancelled | JobStatus::Failed) {
                context.record(&owned_state(
                    TraceRecord::new(MODEL, "sweep", "Sweep").arg("job", row.id.to_string()),
                    &row,
                ))?;
            }
        }
        let Some(job) = claimed else {
            return Ok(());
        };
        let expires = job
            .locked_until
            .ok_or_else(|| Violation::new(format!("claimed job {} has no lease", job.id)))?;
        ensure(expires > now, || {
            format!("claim of {} returned a lease that is already over", job.id)
        })?;
        context.record(
            &owned_state(
                TraceRecord::new(MODEL, node, "Claim")
                    .arg("job", job.id.to_string())
                    .arg("worker", worker)
                    .arg("attempt", job.attempts)
                    .arg("claim", claim_number(job.claims)),
                &job,
            )
            .state("lease_live", true),
        )?;
        self.hold(
            slot,
            Held {
                lease: JobLease::of(&job, worker),
                expires,
            },
        );
        Ok(())
    }

    fn hold(&mut self, slot: usize, held: Held) {
        if let Some(entry) = self.slots.get_mut(slot) {
            *entry = Some(held);
        }
    }

    /// Ends the attempt as the runner does: its poll may not have seen a cancellation request yet,
    /// and a refused write is followed by a cancel when a request is the reason.
    async fn finish(
        &self,
        slot: usize,
        held: &Held,
        context: &mut SimContext,
    ) -> Result<(), Violation> {
        let requested = self.cancellation_requested(held).await?;
        if requested && context.chance(NOTICED_PERCENT) {
            return self.cancel(slot, held, context).await;
        }
        let owned = self.record_outcome(slot, held, context).await?;
        if !owned && self.cancellation_requested(held).await? {
            return self.cancel(slot, held, context).await;
        }
        Ok(())
    }

    async fn cancellation_requested(&self, held: &Held) -> Result<bool, Violation> {
        self.store
            .cancellation_requested(held.lease.job_id)
            .await
            .map_err(|error| store_violation(&error))
    }

    async fn cancel(
        &self,
        slot: usize,
        held: &Held,
        context: &mut SimContext,
    ) -> Result<(), Violation> {
        let now = context.clock().now();
        let before = self.row(held.lease.job_id)?;
        let owned = self
            .store
            .cancel(&held.lease, now)
            .await
            .map_err(|error| store_violation(&error))?;
        self.record_write(slot, held, &before, ("Cancel", owned, None), context)
    }

    async fn record_outcome(
        &self,
        slot: usize,
        held: &Held,
        context: &mut SimContext,
    ) -> Result<bool, Violation> {
        let now = context.clock().now();
        let before = self.row(held.lease.job_id)?;
        let write = if context.chance(RETRY_PERCENT) {
            let owned = self
                .store
                .complete(&held.lease, now)
                .await
                .map_err(|error| store_violation(&error))?;
            ("Complete", owned, None)
        } else {
            let retry = context.chance(RETRY_PERCENT);
            let disposition = self
                .store
                .record_failure(&held.lease, retry, now, "simulated failure", now)
                .await
                .map_err(|error| store_violation(&error))?;
            ("Fail", disposition.is_some(), Some(retry))
        };
        self.record_write(slot, held, &before, write, context)?;
        Ok(write.1)
    }

    fn record_write(
        &self,
        slot: usize,
        held: &Held,
        before: &Job,
        (event, owned, retry): (&str, bool, Option<bool>),
        context: &mut SimContext,
    ) -> Result<(), Violation> {
        let (_, node) = slot_names(slot)?;
        let job = held.lease.job_id;
        if owned {
            check_owned_write(held, before, context.clock().now(), event)?;
        }
        let after = self.row(job)?;
        let mut record = TraceRecord::new(MODEL, node, event)
            .arg("job", job.to_string())
            .arg("worker", held.lease.worker_id.as_str())
            .arg("claim", claim_number(held.lease.claim))
            .arg("owned", owned);
        if let Some(retry) = retry {
            record = record.arg("retry", retry);
        }
        context.record(&owned_state(record, &after))
    }

    async fn request_cancellation(&mut self, context: &mut SimContext) -> Result<(), Violation> {
        let index = context.index(self.jobs.len());
        let Some(&job) = self.jobs.get(index) else {
            return Ok(());
        };
        let now = context.clock().now();
        let accepted = self
            .store
            .request_cancellation(job, now)
            .await
            .map_err(|error| store_violation(&error))?;
        if !accepted {
            return Ok(());
        }
        let row = self.row(job)?;
        self.cancelled.entry(job).or_insert(row.attempts);
        context.record(
            &owned_state(
                TraceRecord::new(MODEL, "api", "RequestCancel").arg("job", job.to_string()),
                &row,
            )
            .state("cancel_requested", row.cancel_requested_at.is_some()),
        )
    }
}

fn check_owned_write(
    held: &Held,
    before: &Job,
    now: Timestamp,
    event: &str,
) -> Result<(), Violation> {
    ensure(held.expires > now, || {
        format!(
            "{event} by claim {} of job {} was accepted after its lease ran out at {}, now {now}",
            held.lease.claim, held.lease.job_id, held.expires
        )
    })?;
    ensure(before.claims == held.lease.claim, || {
        format!(
            "{event} by claim {} of job {} was accepted while claim {} holds it",
            held.lease.claim, held.lease.job_id, before.claims
        )
    })
}

fn claim_number(claim: u64) -> i64 {
    i64::try_from(claim).unwrap_or(i64::MAX)
}

fn owned_state(record: TraceRecord, row: &Job) -> TraceRecord {
    record
        .state("status", status_name(row.status))
        .state("attempt", row.attempts)
        .state("locked_by", row.locked_by.as_deref().unwrap_or("none"))
}

const fn status_name(status: JobStatus) -> &'static str {
    match status {
        JobStatus::Pending => "pending",
        JobStatus::Running => "running",
        JobStatus::Succeeded => "succeeded",
        JobStatus::Failed => "failed",
        JobStatus::Cancelled => "cancelled",
    }
}

const fn is_terminal(status: JobStatus) -> bool {
    matches!(
        status,
        JobStatus::Succeeded | JobStatus::Failed | JobStatus::Cancelled
    )
}

fn slot_names(slot: usize) -> Result<(&'static str, &'static str), Violation> {
    SLOTS
        .get(slot)
        .copied()
        .ok_or_else(|| Violation::new(format!("no slot {slot}")))
}

fn store_violation(error: &StoreError) -> Violation {
    Violation::new(format!("store call failed: {error}"))
}

impl<S: JobStore> Simulation for JobLeaseSim<S> {
    fn actors(&self) -> usize {
        SLOTS.len() + 1
    }

    async fn setup(&mut self, context: &mut SimContext) -> Result<(), Violation> {
        let now = context.clock().now();
        for number in 0..JOBS {
            let mut job = NewJob::new_at(JOB_TYPE, serde_json::Value::Null, MAX_ATTEMPTS, now);
            job.id = Uuid::from_u64_pair(context.seed(), number);
            let outcome = self
                .store
                .enqueue(job)
                .await
                .map_err(|error| store_violation(&error))?;
            context.record(
                &TraceRecord::new(MODEL, "api", "Enqueue")
                    .arg("job", outcome.job.id.to_string())
                    .state("status", status_name(outcome.job.status))
                    .state("attempt", outcome.job.attempts),
            )?;
            self.jobs.push(outcome.job.id);
        }
        Ok(())
    }

    async fn step(&mut self, actor: usize, context: &mut SimContext) -> Result<(), Violation> {
        if actor == API {
            if context.chance(CANCEL_PERCENT) {
                return self.request_cancellation(context).await;
            }
            return Ok(());
        }
        match self.slots.get_mut(actor).and_then(Option::take) {
            Some(held) => self.finish(actor, &held, context).await,
            None => self.claim(actor, context).await,
        }
    }

    async fn crash(&mut self, actor: usize, _: &mut SimContext) -> Result<(), Violation> {
        if let Some(slot) = self.slots.get_mut(actor) {
            *slot = None;
        }
        Ok(())
    }

    async fn check(&mut self, context: &SimContext) -> Result<(), Violation> {
        let now = context.clock().now();
        for row in self.rows.jobs() {
            ensure(row.attempts <= row.max_attempts, || {
                format!(
                    "job {} ran {} attempts of {}",
                    row.id, row.attempts, row.max_attempts
                )
            })?;
            if let Some(&(attempts, status)) = self.seen.get(&row.id) {
                ensure(row.attempts >= attempts, || {
                    format!(
                        "job {} attempts dropped from {attempts} to {}",
                        row.id, row.attempts
                    )
                })?;
                ensure(!is_terminal(status) || row.status == status, || {
                    format!(
                        "job {} left terminal {status:?} for {:?}",
                        row.id, row.status
                    )
                })?;
            }
            if let Some(&attempts) = self.cancelled.get(&row.id) {
                ensure(
                    row.status != JobStatus::Pending && row.attempts == attempts,
                    || format!("job {} lost its cancellation request", row.id),
                )?;
            }
            let live = self
                .slots
                .iter()
                .flatten()
                .filter(|held| held.lease.job_id == row.id && held.expires > now)
                .filter(|held| {
                    row.status == JobStatus::Running
                        && row.claims == held.lease.claim
                        && row.locked_by.as_deref() == Some(held.lease.worker_id.as_str())
                })
                .count();
            ensure(live <= 1, || {
                format!("job {} has {live} live leases", row.id)
            })?;
            self.seen.insert(row.id, (row.attempts, row.status));
        }
        Ok(())
    }
}

/// A planted bug: `complete` judges the lease an hour in the past, so a lease survives its
/// expiry until another slot reclaims the job.
struct StaleLeaseStore(MemoryJobStore);

impl JobStore for StaleLeaseStore {
    async fn enqueue(&self, job: NewJob) -> Result<EnqueueOutcome, StoreError> {
        self.0.enqueue(job).await
    }

    async fn claim_with_key_limit<'a>(
        &'a self,
        worker_id: &'a str,
        job_types: &'a [&'a str],
        now: Timestamp,
        lease_for: Duration,
        max_per_key: Option<NonZeroU32>,
    ) -> Result<Option<ClaimedJob>, StoreError> {
        self.0
            .claim_with_key_limit(worker_id, job_types, now, lease_for, max_per_key)
            .await
    }

    async fn complete<'a>(
        &'a self,
        lease: &'a JobLease,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        let judged_at = now.checked_sub(STALE_BY).unwrap_or(now);
        self.0.complete(lease, judged_at).await
    }

    async fn record_failure<'a>(
        &'a self,
        lease: &'a JobLease,
        retryable: bool,
        retry_at: Timestamp,
        error: &'a str,
        now: Timestamp,
    ) -> Result<Option<FailureDisposition>, StoreError> {
        self.0
            .record_failure(lease, retryable, retry_at, error, now)
            .await
    }

    async fn cancellation_requested(&self, job_id: Uuid) -> Result<bool, StoreError> {
        self.0.cancellation_requested(job_id).await
    }

    async fn completed_by<'a>(&'a self, lease: &'a JobLease) -> Result<bool, StoreError> {
        self.0.completed_by(lease).await
    }

    async fn request_cancellation(&self, job_id: Uuid, now: Timestamp) -> Result<bool, StoreError> {
        self.0.request_cancellation(job_id, now).await
    }

    async fn cancel<'a>(&'a self, lease: &'a JobLease, now: Timestamp) -> Result<bool, StoreError> {
        self.0.cancel(lease, now).await
    }

    async fn heartbeat<'a>(
        &'a self,
        lease: &'a JobLease,
        lease_for: Duration,
        now: Timestamp,
    ) -> Result<bool, StoreError> {
        self.0.heartbeat(lease, lease_for, now).await
    }

    async fn release<'a>(
        &'a self,
        lease: &'a JobLease,
        run_after: Timestamp,
        reason: ReleaseReason,
        now: Timestamp,
    ) -> Result<Option<FailureDisposition>, StoreError> {
        self.0.release(lease, run_after, reason, now).await
    }

    async fn oldest_pending_age<'a>(
        &'a self,
        job_types: &'a [&'a str],
        now: Timestamp,
    ) -> Result<Duration, StoreError> {
        self.0.oldest_pending_age(job_types, now).await
    }

    async fn queue_depth<'a>(&'a self, job_types: &'a [&'a str]) -> Result<QueueDepth, StoreError> {
        self.0.queue_depth(job_types).await
    }

    async fn ready(&self) -> Result<(), StoreError> {
        self.0.ready().await
    }
}

fn memory_sim(_: &SimContext) -> JobLeaseSim<MemoryJobStore> {
    let store = MemoryJobStore::new();
    JobLeaseSim::new(store.clone(), store)
}

fn stale_lease_sim(_: &SimContext) -> JobLeaseSim<StaleLeaseStore> {
    let rows = MemoryJobStore::new();
    JobLeaseSim::new(StaleLeaseStore(rows.clone()), rows)
}

fn config() -> SimConfig {
    SimConfig::new("job_lease")
}

#[test]
fn job_lease_holds_on_every_seed() -> Result<(), SimError> {
    let passed = run_env_seeds(&config(), DEFAULT_SEEDS, memory_sim)?;
    assert!(passed >= 1);
    Ok(())
}

#[test]
fn one_seed_gives_the_same_trace_bytes_twice() -> Result<(), SimFailure> {
    let first = run_seed(&config(), 17, memory_sim)?;
    let second = run_seed(&config(), 17, memory_sim)?;
    assert!(first.len() > usize::try_from(JOBS).unwrap_or(0));
    assert_eq!(
        first.to_ndjson().into_bytes(),
        second.to_ndjson().into_bytes()
    );
    let other = run_seed(&config(), 18, memory_sim)?;
    assert_ne!(first.to_ndjson(), other.to_ndjson());
    Ok(())
}

#[test]
fn a_lease_that_survives_expiry_is_found_and_its_seed_replays_it() {
    let quiet = SimConfig {
        trace_dir: None,
        ..config()
    };
    let failure =
        (1..=DEFAULT_SEEDS).find_map(|seed| run_seed(&quiet, seed, stale_lease_sim).err());
    let Some(failure) = failure else {
        panic!("no seed among {DEFAULT_SEEDS} found the stale lease");
    };
    let message = failure.to_string();
    assert!(message.contains("after its lease ran out"), "{message}");
    assert!(
        message.ends_with(&format!("reproduce with BAUKIT_SIM_SEED={}", failure.seed)),
        "{message}"
    );
    let replay = run_seed(&quiet, failure.seed, stale_lease_sim).err();
    assert_eq!(replay, Some(failure));
}

#[test]
fn seed_four_matches_the_golden_trace_the_model_accepts() -> Result<(), SimFailure> {
    let golden = include_str!("../../../../models/JobLease/traces/sim_seed4.ndjson");
    let quiet = SimConfig {
        trace_dir: None,
        ..config()
    };
    assert_eq!(run_seed(&quiet, 4, memory_sim)?.to_ndjson(), golden);
    Ok(())
}
