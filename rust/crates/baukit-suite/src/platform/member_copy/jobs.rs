use std::{sync::Arc, time::Duration};

use baukit_core::clock::{Clock as _, SystemClock};
use baukit_jobs::{
    ClaimedJob, FixedUtcInterval, FixedUtcIntervalError, JobCancellation, JobError, JobHandler,
    JobStore as _, RecurringJob,
};
use baukit_ratelimit::RateLimitStore;
use jiff::Timestamp;
use serde::Deserialize;
use uuid::Uuid;

use super::{
    MemberCopy, MemberCopyError, MemberDirectory, MemberProjection,
    postgres::{ReadStart, Written},
};
use crate::platform::{HubError, SubjectAccounts};

pub(super) const READ_JOB: &str = "platform.members.read";
const SWEEP_JOB: &str = "platform.members.sweep";

/// The job types of [`MemberJobs`].
pub const MEMBER_JOB_TYPES: &[&str] = &[READ_JOB, SWEEP_JOB];

/// With the default backoff of the worker this is about an hour. The sweep tries again after that.
pub(super) const READ_ATTEMPTS: u32 = 20;
const SWEEP_ATTEMPTS: u32 = 3;
const SWEEP_INTERVAL: Duration = Duration::from_mins(5);
/// Only decides whether a listing is cheaper than one read per person.
const USUAL_PAGE_SIZE: usize = 50;
const PERSON_READ_TRIES: u32 = 3;
/// Spreads the jobs that wait for the same call budget.
const DEFERRAL_SPREAD_MILLIS: u32 = 2_000;

const OLDEST_REQUEST_AGE: &str = "platform_member_requests_oldest_age_seconds";
const REQUESTS_CHECKED: &str = "platform_member_requests_checked_timestamp_seconds";
const READS_TOTAL: &str = "platform_member_reads_total";

/// The recurring job that lists old organizations again and picks up requests whose job gave up.
/// Register it with [`baukit_jobs::WorkerRunner::with_recurring`].
///
/// # Errors
///
/// None in practice: the interval is a constant that [`FixedUtcInterval`] accepts.
pub fn member_sweep() -> Result<RecurringJob, FixedUtcIntervalError> {
    let interval = FixedUtcInterval::new(SWEEP_INTERVAL)?;
    Ok(RecurringJob::new(SWEEP_JOB, interval, SWEEP_ATTEMPTS))
}

/// Runs the jobs of [`MEMBER_JOB_TYPES`] in the worker of the product.
///
/// At most one read job per organization waits or runs, so two workers never read the same one. A
/// request leaves the table in the transaction that stores its answer. After a crash the lease of
/// the job ends and another worker finds the requests again.
pub struct MemberJobs<C> {
    copy: Arc<C>,
}

impl<C> MemberJobs<C> {
    pub const fn new(copy: Arc<C>) -> Self {
        Self { copy }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReadPayload {
    organization_id: Uuid,
}

impl<D, A, P, S> JobHandler for MemberJobs<MemberCopy<D, A, P, S>>
where
    D: MemberDirectory,
    A: SubjectAccounts,
    P: MemberProjection,
    S: RateLimitStore,
{
    fn job_types(&self) -> &'static [&'static str] {
        MEMBER_JOB_TYPES
    }

    async fn handle(
        &self,
        job: &ClaimedJob,
        cancellation: JobCancellation,
    ) -> Result<(), JobError> {
        match job.job_type.as_str() {
            READ_JOB => {
                let payload: ReadPayload =
                    serde_json::from_value(job.payload.clone()).map_err(|error| {
                        JobError::permanent("member_read_payload_invalid").log_cause(&error)
                    })?;
                let organization = payload.organization_id;
                self.copy
                    .read_organization(organization, &cancellation)
                    .await
                    .map_err(|error| job_error(organization, &error))?;
                self.finish(organization, &cancellation).await
            }
            SWEEP_JOB => {
                self.copy
                    .sweep()
                    .await
                    .map_err(|_| JobError::retryable("member_sweep_failed"))?;
                self.queue_next_sweep(job).await
            }
            _ => Err(JobError::permanent("unsupported_job_type")),
        }
    }
}

impl<D, A, P, S> MemberJobs<MemberCopy<D, A, P, S>> {
    /// Completes the job and queues a new one when requests are left. An event that arrives now
    /// holds the row of this job, so its request is visible after the wait.
    async fn finish(
        &self,
        organization: Uuid,
        cancellation: &JobCancellation,
    ) -> Result<(), JobError> {
        let jobs = &self.copy.jobs;
        let failed = || JobError::retryable("member_read_not_finished");
        let mut tx = jobs
            .pool()
            .begin()
            .await
            .map_err(|error| failed().log_cause(&error))?;
        let owned = jobs
            .complete_lease_in_transaction(&mut tx, cancellation.lease(), SystemClock.now())
            .await
            .map_err(|error| failed().log_cause(&error))?;
        if !owned {
            return Err(JobError::retryable("member_read_lease_lost"));
        }
        let open = MemberCopy::<D, A, P, S>::has_open_reads(&mut tx, organization)
            .await
            .map_err(|error| failed().log_cause(&error))?;
        if open {
            self.copy
                .queue_read(&mut tx, organization)
                .await
                .map_err(|_| failed())?;
        }
        tx.commit()
            .await
            .map_err(|error| failed().log_cause(&error))?;
        cancellation.mark_completed_in_transaction();
        Ok(())
    }

    async fn queue_next_sweep(&self, job: &ClaimedJob) -> Result<(), JobError> {
        let next = member_sweep()
            .map_err(|error| JobError::permanent("member_sweep_interval").log_cause(&error))?
            .next_job(job, SystemClock.now())
            .map_err(|error| JobError::permanent("member_sweep_slot").log_cause(&error))?;
        self.copy
            .jobs
            .enqueue(next)
            .await
            .map_err(|error| JobError::retryable("member_sweep_not_queued").log_cause(&error))?;
        Ok(())
    }
}

impl<D, A, P, S> MemberCopy<D, A, P, S>
where
    D: MemberDirectory,
    A: SubjectAccounts,
    P: MemberProjection,
    S: RateLimitStore,
{
    /// Asks the hub for the organizations of `subject` and stores them now. The account of the
    /// person must be committed.
    ///
    /// Call it after a sign-in that creates an account. An error leaves the person without rows,
    /// so try again, or keep the sign-in open, until it succeeds. The call shares the budget of
    /// the copy and waits up to three seconds for it.
    ///
    /// # Errors
    ///
    /// [`MemberCopyError::Hub`] and [`MemberCopyError::BudgetSpent`] when the hub gave no answer,
    /// [`MemberCopyError::Contested`] when other writes about the person overtook three reads, and
    /// [`MemberCopyError::Unavailable`] when a query fails.
    pub async fn read_person(&self, subject: &str) -> Result<(), MemberCopyError> {
        for _ in 0..PERSON_READ_TRIES {
            if self.read_person_once(subject).await? == Written::Stored {
                return Ok(());
            }
        }
        Err(MemberCopyError::Contested)
    }

    async fn read_person_once(&self, subject: &str) -> Result<Written, MemberCopyError> {
        self.counted(async {
            let read: ReadStart = self.start_read().await?;
            let organizations = self.organizations_at_hub(subject).await?;
            self.store_person(subject, read, &organizations).await
        })
        .await
    }

    async fn list_once(&self, organization: Uuid) -> Result<Written, MemberCopyError> {
        self.counted(async {
            let read = self.start_read().await?;
            let members = self.members_at_hub(organization).await?;
            self.store_listing(organization, read, &members).await
        })
        .await
    }

    async fn counted(
        &self,
        read: impl Future<Output = Result<Written, MemberCopyError>>,
    ) -> Result<Written, MemberCopyError> {
        let result = read.await;
        let outcome = ReadOutcome::of(&result);
        metrics::counter!(READS_TOTAL, "outcome" => outcome.as_label()).increment(1);
        result
    }

    /// Answers the open requests of `organization`, with one listing when that takes fewer calls
    /// than a read per person. An organization that is too large to list gets one listing an hour,
    /// and in between only the people of the events are read, so that a removal takes effect.
    async fn read_organization(
        &self,
        organization: Uuid,
        cancellation: &JobCancellation,
    ) -> Result<(), MemberCopyError> {
        let open = self.open_reads(organization).await?;
        let pages = open
            .members
            .max(open.people.len())
            .div_ceil(USUAL_PAGE_SIZE);
        let needs_listing = open.everybody || open.people.len() > pages;
        let people_first = open.too_large || !needs_listing;
        if people_first {
            self.read_people(&open.people, cancellation).await?;
        }
        if !needs_listing || open.listing_waits || cancellation.is_cancelled() {
            return Ok(());
        }
        match self.list_once(organization).await {
            Err(MemberCopyError::TooManyMembers { limit }) => {
                tracing::error!(
                    organization_id = %organization,
                    limit,
                    "an organization has more members than the copy may list"
                );
                self.postpone_listing(organization).await?;
                if people_first {
                    return Ok(());
                }
                self.read_people(&open.people, cancellation).await
            }
            listed => listed.map(|_| ()),
        }
    }

    async fn read_people(
        &self,
        people: &[String],
        cancellation: &JobCancellation,
    ) -> Result<(), MemberCopyError> {
        for person in people {
            if cancellation.is_cancelled() {
                break;
            }
            self.read_person_once(person).await?;
        }
        Ok(())
    }

    async fn sweep(&self) -> Result<(), MemberCopyError> {
        describe_metrics();
        for organization in self.organizations_to_list().await? {
            let mut tx = self.jobs.pool().begin().await?;
            self.request_organization(&mut tx, organization).await?;
            tx.commit().await?;
        }
        for organization in self.organizations_with_requests().await? {
            let mut tx = self.jobs.pool().begin().await?;
            self.queue_read(&mut tx, organization).await?;
            tx.commit().await?;
        }
        self.purge_people().await?;
        let age = self.oldest_request_age().await?;
        metrics::gauge!(OLDEST_REQUEST_AGE).set(age);
        metrics::gauge!(REQUESTS_CHECKED).set(unix_seconds(SystemClock.now()));
        Ok(())
    }
}

fn unix_seconds(time: Timestamp) -> f64 {
    time.as_duration().as_secs_f64()
}

fn describe_metrics() {
    metrics::describe_gauge!(
        OLDEST_REQUEST_AGE,
        "Age of the oldest member that the copy still has to read from the hub."
    );
    metrics::describe_gauge!(
        REQUESTS_CHECKED,
        "Unix time of the last sweep of the member copy in this process."
    );
    metrics::describe_counter!(READS_TOTAL, "Reads of members from the hub by outcome.");
}

#[derive(Clone, Copy)]
enum ReadOutcome {
    Stored,
    Outdated,
    HubUnavailable,
    Refused,
    BudgetSpent,
    TooManyMembers,
    Failed,
}

impl ReadOutcome {
    const fn of(result: &Result<Written, MemberCopyError>) -> Self {
        match result {
            Ok(Written::Stored) => Self::Stored,
            Ok(Written::Outdated) | Err(MemberCopyError::Contested) => Self::Outdated,
            Err(MemberCopyError::Hub(HubError::Unavailable | HubError::CoolingDown { .. })) => {
                Self::HubUnavailable
            }
            Err(MemberCopyError::Hub(_)) => Self::Refused,
            Err(MemberCopyError::BudgetSpent { .. }) => Self::BudgetSpent,
            Err(MemberCopyError::TooManyMembers { .. }) => Self::TooManyMembers,
            Err(MemberCopyError::Unavailable) => Self::Failed,
        }
    }

    const fn as_label(self) -> &'static str {
        match self {
            Self::Stored => "stored",
            Self::Outdated => "outdated",
            Self::HubUnavailable => "hub_unavailable",
            Self::Refused => "refused",
            Self::BudgetSpent => "budget_spent",
            Self::TooManyMembers => "too_many_members",
            Self::Failed => "failed",
        }
    }
}

fn job_error(organization: Uuid, error: &MemberCopyError) -> JobError {
    match error {
        MemberCopyError::Hub(HubError::CoolingDown { retry_after }) => {
            JobError::deferred("hub_cooling_down", spread(organization, *retry_after))
        }
        MemberCopyError::BudgetSpent { retry_after } => JobError::deferred(
            "member_read_budget_spent",
            spread(organization, *retry_after),
        ),
        MemberCopyError::TooManyMembers { .. } => {
            JobError::permanent("organization_too_many_members")
        }
        MemberCopyError::Hub(HubError::Unavailable) => JobError::retryable("hub_unavailable"),
        MemberCopyError::Hub(refusal) => {
            JobError::retryable("member_read_refused").log_cause(refusal)
        }
        MemberCopyError::Contested | MemberCopyError::Unavailable => {
            JobError::retryable("member_read_failed")
        }
    }
}

fn spread(organization: Uuid, delay: Duration) -> Duration {
    let (_, _, _, tail) = organization.as_fields();
    let share = u16::from_be_bytes([tail[6], tail[7]]);
    delay + Duration::from_millis(u64::from(u32::from(share) % DEFERRAL_SPREAD_MILLIS))
}
